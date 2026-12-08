//! Bruno's scripts (20.1/20.2) in QuickJS (D15 a): pre-request and
//! post-response scripts, `vars:post-response`, the declarative
//! assertions and the tests, with the part of Bruno's API that needs no
//! Node (`req`, `res`, `bru`, `test`, `expect`, `assert`, `console`;
//! `script_prelude.js`).
//!
//! Each run has a runtime of its own, a memory limit and a deadline: a
//! script that loops forever is stopped, and what it did up to then
//! (logs, tests) is kept.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt, CaughtError, Context, Function, Promise, Runtime};
use serde_json::{Map, Value};

const PRELUDE: &str = include_str!("script_prelude.js");

/// How long one phase's scripts may run.
pub const TIMEOUT: Duration = Duration::from_secs(30);

const MEMORY_LIMIT: usize = 256 << 20;

/// A script to run: where it comes from (for errors) and its source.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    /// `Pre-request script (collection)`, `Tests (request)`…
    pub label: String,
    pub code: String,
    /// `__dirname` and `__filename`.
    pub dir: String,
    pub file: String,
}

impl Source {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "label": self.label,
            "src": self.code,
            "dir": self.dir,
            "file": self.file,
        })
    }
}

/// A test or an assertion and how it went.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
    /// How long it took (L-30): the assertion's evaluation, the `test()`
    /// body (until its promise settled).
    pub duration: Option<Duration>,
    /// Where a `test()` was: in a pre-request or post-response script, or
    /// in the tests (Bruno reports the three apart).
    pub stage: Stage,
    /// A failed `test()`'s details, as Bruno's developer sandbox records
    /// them.
    pub failure: Option<Failure>,
}

/// What a failed `test()` threw: Chai's `actual` and `expected` (when it
/// was an assertion that has them), the stack (QuickJS's, under the
/// error's name and message as Node writes it) and the error's name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Failure {
    pub actual: Option<Value>,
    pub expected: Option<Value>,
    pub stack: Option<String>,
    pub name: String,
}

/// The scripts a `test()` ran in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    PreRequest,
    PostResponse,
    #[default]
    Tests,
}

/// A line written with `console`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// `log`, `info`, `warn`, `error` or `debug`.
    pub level: String,
    pub text: String,
}

/// A script that failed: which one, why and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    pub label: String,
    pub message: String,
    /// The line in the script, when the engine tells it.
    pub line: Option<u32>,
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "{} (line {line}): {}", self.label, self.message),
            None => write!(f, "{}: {}", self.label, self.message),
        }
    }
}

/// What the scripts of a phase did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub logs: Vec<LogLine>,
    pub tests: Vec<Check>,
    pub asserts: Vec<Check>,
    pub errors: Vec<ScriptError>,
    /// `bru.setNextRequest` / `bru.runner.setNextRequest`: `Some(None)`
    /// ends the run.
    pub next: Option<Option<String>>,
    /// `bru.runner.skipRequest()`.
    pub skip: bool,
    /// `bru.runner.stopExecution()`.
    pub stop: bool,
    /// `res.setBody(…)`.
    pub response_body: Option<Value>,
    /// The request as the scripts left it (`url`, `method`, `headers`,
    /// `body`, `bodySet`, `timeout`, `maxRedirects`).
    pub request: Value,
    /// The runtime variables after the scripts.
    pub runtime: Map<String, Value>,
    /// The environment's variables after the scripts.
    pub env: Map<String, Value>,
    /// `bru.runner.iterationData` after the scripts, when they changed it.
    pub iteration_data: Option<Map<String, Value>>,
    /// The scripts ran (the variables above are theirs): false when the
    /// engine could not start.
    pub ran: bool,
}

impl Output {
    fn failed(label: &str, message: String) -> Output {
        Output {
            errors: vec![ScriptError {
                label: label.to_string(),
                message,
                line: None,
            }],
            ..Output::default()
        }
    }
}

/// Runs a phase. `input` is what `script_prelude.js` reads (`vars`,
/// `req`, `res`, `scripts`, `varsRes`, `asserts`, `tests`…).
pub fn run(input: &Value, timeout: Duration) -> Output {
    let (json, problem) = match engine(&input.to_string(), timeout) {
        Ok(result) => result,
        Err(e) => return Output::failed("Script engine", e),
    };
    let mut output = match serde_json::from_str::<Value>(&json) {
        Ok(value) => parse_output(&value),
        Err(e) => Output::failed("Script engine", format!("Unreadable output: {e}")),
    };
    if let Some(problem) = problem {
        output.errors.push(ScriptError {
            label: "Script".into(),
            message: problem,
            line: None,
        });
    }
    output
}

/// The prelude and the scripts in a fresh runtime: the output's JSON and
/// what stopped the scripts early, if anything did.
fn engine(input: &str, timeout: Duration) -> Result<(String, Option<String>), String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    let deadline = Instant::now() + timeout;
    let armed = Arc::new(AtomicBool::new(true));
    let expired = Arc::new(AtomicBool::new(false));
    {
        let (armed, expired) = (armed.clone(), expired.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let stop = armed.load(Ordering::Relaxed) && Instant::now() >= deadline;
            if stop {
                expired.store(true, Ordering::Relaxed);
            }
            stop
        })));
    }
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx| {
        let fail = |e: rquickjs::Error| e.to_string();
        let globals = ctx.globals();
        globals.set("__input", input).map_err(fail)?;
        // bru.sleep and the timers wait here, never past the deadline.
        let sleep = Function::new(ctx.clone(), move |ms: f64| {
            let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
            let until = (Instant::now() + Duration::from_secs_f64(ms / 1000.0)).min(deadline);
            let now = Instant::now();
            if until > now {
                std::thread::sleep(until - now);
            }
        })
        .map_err(fail)?;
        globals.set("__sleep", sleep).map_err(fail)?;
        // A clock in milliseconds, finer than `Date.now()`.
        let started = Instant::now();
        let now = Function::new(ctx.clone(), move || {
            started.elapsed().as_secs_f64() * 1000.0
        })
        .map_err(fail)?;
        globals.set("__now", now).map_err(fail)?;
        ctx.eval::<(), _>(PRELUDE)
            .catch(&ctx)
            .map_err(|e| format!("The script runtime did not start: {e}"))?;

        let run: Function = globals.get("__run").map_err(fail)?;
        let mut problem = None;
        match run.call::<_, Promise>(()).catch(&ctx) {
            Ok(promise) => loop {
                match promise.finish::<()>().catch(&ctx) {
                    Ok(()) => break,
                    Err(CaughtError::Error(rquickjs::Error::WouldBlock))
                        if !expired.load(Ordering::Relaxed) =>
                    {
                        // Waiting on a timer: run the next one.
                        let tick: Function = globals.get("__tick").map_err(fail)?;
                        match tick.call::<_, bool>(()).catch(&ctx) {
                            Ok(true) => {}
                            Ok(false) => {
                                problem = Some(
                                    "The script waits on a promise that never settles".to_string(),
                                );
                                break;
                            }
                            Err(e) => {
                                problem = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        if !expired.load(Ordering::Relaxed) {
                            problem = Some(e.to_string());
                        }
                        break;
                    }
                }
            },
            Err(e) => problem = Some(e.to_string()),
        }
        if expired.load(Ordering::Relaxed) {
            problem = Some(format!(
                "Stopped after {} s: the script took too long",
                timeout.as_secs()
            ));
        }
        armed.store(false, Ordering::Relaxed);
        let output: Function = globals.get("__output").map_err(fail)?;
        let json = output
            .call::<_, String>(())
            .catch(&ctx)
            .map_err(|e| format!("The script's output could not be read: {e}"))?;
        Ok((json, problem))
    })
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn checks(value: &Value, name: impl Fn(&Value) -> String) -> Vec<Check> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Check {
            name: name(c),
            passed: c.get("status").and_then(Value::as_str) == Some("pass"),
            error: c.get("error").and_then(Value::as_str).map(str::to_string),
            duration: c
                .get("ms")
                .and_then(Value::as_f64)
                .filter(|ms| ms.is_finite() && *ms >= 0.0)
                .map(|ms| Duration::from_secs_f64(ms / 1000.0)),
            // A pre-request phase says so itself (exec).
            stage: match c.get("stage").and_then(Value::as_str) {
                Some("script") => Stage::PostResponse,
                _ => Stage::Tests,
            },
            failure: c
                .get("errorName")
                .and_then(Value::as_str)
                .map(|name| Failure {
                    actual: c.get("actual").cloned(),
                    expected: c.get("expected").cloned(),
                    stack: c.get("stack").and_then(Value::as_str).map(str::to_string),
                    name: name.to_string(),
                }),
        })
        .collect()
}

fn parse_output(v: &Value) -> Output {
    let vars = v.get("vars").cloned().unwrap_or(Value::Null);
    let vars_map = |key: &str| {
        vars.get(key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    Output {
        logs: v
            .get("logs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|l| LogLine {
                level: text(l.get("level")),
                text: text(l.get("text")),
            })
            .collect(),
        tests: checks(&v["tests"], |c| text(c.get("description"))),
        asserts: checks(&v["asserts"], |c| {
            let rhs = text(c.get("rhs"));
            let op = text(c.get("op"));
            let lhs = text(c.get("lhs"));
            if rhs.is_empty() {
                format!("{lhs}: {op}")
            } else {
                format!("{lhs}: {op} {rhs}")
            }
        }),
        errors: v
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|e| ScriptError {
                label: text(e.get("label")),
                message: text(e.get("message")),
                line: e.get("line").and_then(Value::as_u64).map(|n| n as u32),
            })
            .collect(),
        next: v
            .get("next")
            .and_then(Value::as_object)
            .map(|n| n.get("name").and_then(Value::as_str).map(str::to_string)),
        skip: v.get("skip").and_then(Value::as_bool).unwrap_or(false),
        stop: v.get("stop").and_then(Value::as_bool).unwrap_or(false),
        response_body: v
            .get("resBodySet")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            .then(|| v.get("resBody").cloned().unwrap_or(Value::Null)),
        request: v.get("req").cloned().unwrap_or(Value::Null),
        runtime: vars_map("runtime"),
        env: vars_map("env"),
        iteration_data: v.get("iterationData").and_then(Value::as_object).cloned(),
        ran: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn script(label: &str, code: &str) -> Value {
        Source {
            label: label.into(),
            code: code.into(),
            dir: "/c".into(),
            file: "/c/r.bru".into(),
        }
        .to_json()
    }

    fn base() -> Value {
        json!({
            "vars": {
                "runtime": {"counter": 1},
                "request": {"id": "7"},
                "env": {"baseUrl": "http://localhost:1", "user": "{{name}}"},
                "collection": {"name": "Ana"},
                "process": {"HOME": "/home/x"},
            },
            "req": {
                "url": "{{baseUrl}}/users/:id",
                "method": "GET",
                "headers": [["Accept", "application/json"]],
                "body": null,
                "name": "Get user",
            },
            "envName": "Local",
            "collectionName": "Shop API",
        })
    }

    #[test]
    fn pre_request_scripts_change_the_request_and_the_variables() {
        let mut input = base();
        input["scripts"] = json!([
            script(
                "Pre-request script (collection)",
                "bru.setVar('fromCollection', bru.getEnvVar('user'));"
            ),
            script(
                "Pre-request script (request)",
                r#"
                req.setHeader("X-Trace", "abc");
                req.setMethod("post");
                req.setUrl(req.getUrl() + "?q=1");
                req.setBody({ n: bru.getVar("counter") + 1 });
                bru.setVar("counter", bru.getVar("counter") + 1);
                bru.setEnvVar("token", "t-1");
                console.log("sending", req.getMethod(), { a: 1 });
                await bru.sleep(5);
                "#,
            ),
        ]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![]);
        assert_eq!(out.runtime["fromCollection"], json!("Ana"));
        assert_eq!(out.runtime["counter"], json!(2));
        assert_eq!(out.env["token"], json!("t-1"));
        assert_eq!(out.request["method"], json!("POST"));
        assert_eq!(out.request["url"], json!("{{baseUrl}}/users/:id?q=1"));
        assert_eq!(out.request["body"], json!({"n": 2}));
        assert_eq!(out.request["bodySet"], json!(true));
        assert_eq!(
            out.request["headers"],
            json!([["Accept", "application/json"], ["X-Trace", "abc"]])
        );
        assert_eq!(
            out.logs,
            vec![LogLine {
                level: "log".into(),
                text: "sending POST { a: 1 }".into()
            }]
        );
    }

    #[test]
    fn post_response_vars_assertions_and_tests() {
        let mut input = base();
        input["res"] = json!({
            "status": 201,
            "statusText": "Created",
            "headers": {"content-type": "application/json", "set-cookie": ["a=1", "b=2"]},
            "body": {"id": 9, "name": "Ana", "tags": ["x", "y"], "data": {"items": [{"sku": "A"}]}},
            "responseTime": 12,
            "url": "http://localhost:1/users/7",
        });
        input["varsRes"] = json!([{"name": "userId", "expr": "res.body.id"}]);
        input["asserts"] = json!([
            {"lhs": "res.status", "op": "eq", "rhs": "201"},
            {"lhs": "res.status", "op": "in", "rhs": "[200, 201]"},
            {"lhs": "res.body.name", "op": "eq", "rhs": "{{name}}"},
            {"lhs": "res.body.name", "op": "eq", "rhs": "'Ana'"},
            {"lhs": "res.body.tags", "op": "length", "rhs": "2"},
            {"lhs": "res('data.items[0].sku')", "op": "startsWith", "rhs": "A"},
            {"lhs": "res.body", "op": "isJson", "rhs": ""},
            {"lhs": "res.responseTime", "op": "between", "rhs": "0, 1000"},
            {"lhs": "res.headers['content-type']", "op": "matches", "rhs": "/json$/"},
            {"lhs": "res.body.missing", "op": "isDefined", "rhs": ""},
            {"lhs": "res.status", "op": "lt", "rhs": "200"},
        ]);
        input["scripts"] = json!([script(
            "Post-response script (request)",
            "bru.setVar('seen', res.getStatus());"
        )]);
        input["tests"] = json!([script(
            "Tests (request)",
            r#"
            test("status is 201", () => expect(res.status).to.equal(201));
            test("has the id", function () {
              expect(res.body).to.have.property("id", 9);
              expect(res.body.tags).to.be.an("array").that.includes("x");
              expect(res.body.tags).to.have.length(2);
              expect(res.body.tags).to.have.lengthOf.at.least(2);
              expect(res.getHeader("set-cookie")).to.deep.equal(["a=1", "b=2"]);
              expect(bru.getVar("userId")).to.equal(9);
            });
            test("fails", () => expect(res.status, "status").to.equal(200));
            test("async", async () => { await bru.sleep(1); expect(1).to.be.ok; });
            res.setBody({ replaced: true });
            "#
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![]);
        assert_eq!(out.runtime["userId"], json!(9));
        assert_eq!(out.runtime["seen"], json!(201));
        assert_eq!(out.response_body, Some(json!({"replaced": true})));
        let passed: Vec<bool> = out.asserts.iter().map(|a| a.passed).collect();
        assert_eq!(
            passed,
            vec![true, true, true, true, true, true, true, true, true, false, false],
            "{:#?}",
            out.asserts
        );
        assert_eq!(out.asserts[0].name, "res.status: eq 201");
        assert_eq!(out.asserts[9].name, "res.body.missing: isDefined");
        assert_eq!(
            out.asserts[10].error.as_deref(),
            Some("expected 201 to be below 200")
        );
        let tests: Vec<(&str, bool)> = out
            .tests
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        // In the order they settle, as Bruno's `async` test(): what throws
        // at once first.
        assert_eq!(
            tests,
            vec![
                ("fails", false),
                ("status is 201", true),
                ("has the id", true),
                ("async", true)
            ],
            "{:#?}",
            out.tests
        );
        assert_eq!(
            out.tests[0].error.as_deref(),
            Some("status: expected 201 to equal 200")
        );
        // Chai's actual and expected, for the developer sandbox's report.
        let failure = out.tests[0].failure.as_ref().unwrap();
        assert_eq!(
            (&failure.actual, &failure.expected, failure.name.as_str()),
            (&Some(json!(201)), &Some(json!(200)), "AssertionError")
        );
        assert!(failure
            .stack
            .as_deref()
            .is_some_and(|s| s.starts_with("AssertionError: status: expected 201")));
        assert_eq!(out.tests[1].failure, None);
    }

    #[test]
    fn errors_name_the_script_and_the_line_and_stop_the_ones_after() {
        let mut input = base();
        input["scripts"] = json!([
            script(
                "Pre-request script (collection)",
                "const a = 1;\n\nnotDefined();"
            ),
            script("Pre-request script (request)", "bru.setVar('ran', true);"),
        ]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
        assert_eq!(out.errors[0].label, "Pre-request script (collection)");
        assert!(
            out.errors[0].message.contains("notDefined"),
            "{:?}",
            out.errors
        );
        assert_eq!(out.errors[0].line, Some(3));
        assert!(!out.runtime.contains_key("ran"));

        // A syntax error, and the same const in two scripts (each has its
        // own scope).
        input["scripts"] = json!([
            script("A", "const x = 1; bru.setVar('a', x);"),
            script("B", "const x = 2; bru.setVar('b', x);"),
            script("C", "let = ;"),
        ]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.runtime["a"], json!(1));
        assert_eq!(out.runtime["b"], json!(2));
        assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
        assert_eq!(out.errors[0].label, "C");
        assert!(
            out.errors[0].message.to_lowercase().contains("syntax")
                || out.errors[0].message.contains("unexpected"),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn runner_controls_timers_and_missing_node() {
        let mut input = base();
        input["scripts"] = json!([script(
            "S",
            r#"
            bru.runner.setNextRequest("Login");
            bru.runner.skipRequest();
            let fired = false;
            setTimeout(() => { fired = true; }, 10);
            await new Promise((resolve) => setTimeout(resolve, 20));
            bru.setVar("fired", fired);
            bru.setVar("b64", btoa("user:pass"));
            bru.setVar("plain", atob("dXNlcjpwYXNz"));
            try { require("lodash"); } catch (e) { bru.setVar("require", e.message); }
            "#
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![]);
        assert_eq!(out.next, Some(Some("Login".into())));
        assert!(out.skip);
        assert_eq!(out.runtime["fired"], json!(true));
        assert_eq!(out.runtime["b64"], json!("dXNlcjpwYXNz"));
        assert_eq!(out.runtime["plain"], json!("user:pass"));
        assert!(out.runtime["require"]
            .as_str()
            .unwrap()
            .contains("without Node.js"));

        input["scripts"] = json!([script("S", "bru.setNextRequest(null);")]);
        assert_eq!(run(&input, TIMEOUT).next, Some(None));
    }

    #[test]
    fn a_script_that_never_ends_is_stopped_and_keeps_what_it_did() {
        let mut input = base();
        input["scripts"] = json!([script(
            "Loop",
            "console.log('before'); bru.setVar('x', 1); while (true) {}"
        )]);
        let started = Instant::now();
        let out = run(&input, Duration::from_millis(300));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(out.logs.len(), 1);
        assert_eq!(out.runtime["x"], json!(1));
        assert!(
            out.errors
                .iter()
                .any(|e| e.message.contains("took too long")),
            "{:?}",
            out.errors
        );

        input["scripts"] = json!([script("Never", "await new Promise(() => {});")]);
        let out = run(&input, TIMEOUT);
        assert!(
            out.errors
                .iter()
                .any(|e| e.message.contains("never settles")),
            "{:?}",
            out.errors
        );
    }
}
