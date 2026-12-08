//! Bruno's scripts (20.1/20.2) in QuickJS (D15 a): pre-request and
//! post-response scripts, `vars:post-response`, the declarative
//! assertions and the tests, with Bruno's API (`req`, `res`, `bru`,
//! `test`, `expect` with Chai's plugins, `assert`, `console`;
//! `script_prelude.js`) and Node's (L-29): `require` of npm packages and
//! of the collection's files, the built-in modules, fetch and axios on the
//! IDE's transport (`script_node.js`, `script_node.rs`).
//!
//! Each phase has a runtime of its own, in a thread of its own, with a
//! memory limit and a deadline ([`Limits`], set per collection): a script
//! that loops forever is stopped, and what it did up to then (logs, tests)
//! is kept. What the scripts ask of the IDE while they run — sending a
//! request, running another one, the cookie jar — goes to a [`Host`] on
//! the calling thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Module, Object, Promise,
    Runtime, TypedArray,
};
use serde_json::{Map, Value};

use crate::script_node::{self as node, Resolved, Sandbox};

const PRELUDE: &str = include_str!("script_prelude.js");
const NODE: &str = include_str!("script_node.js");

/// How long one phase's scripts may run, by default.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// How much memory one phase's scripts may use, by default.
pub const MEMORY_LIMIT: usize = 256 << 20;

/// What one phase may use: time and memory (L-29: a collection setting;
/// Bruno's 30 s and 256 MiB by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub timeout: Duration,
    /// Bytes.
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: TIMEOUT,
            memory: MEMORY_LIMIT,
        }
    }
}

/// What scripts ask of the IDE while they run (`send`, `runRequest`,
/// `cookies`): JSON in, JSON out.
pub trait Host {
    fn call(&self, op: &str, arg: Value) -> Result<Value, String>;
}

/// Scripts run outside a request: nothing to ask.
pub struct NoHost;

impl Host for NoHost {
    fn call(&self, op: &str, _arg: Value) -> Result<Value, String> {
        Err(format!("{op}: only available when a request runs"))
    }
}

/// A host call from the script's thread, and where its answer goes.
struct Call {
    op: String,
    arg: Value,
    reply: mpsc::Sender<Result<Value, String>>,
}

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
    /// The global environment's variables after the scripts.
    pub global: Map<String, Value>,
    /// Environment variables set with `{ persist: true }`.
    pub persist: Vec<String>,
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

/// Runs a phase with the default memory limit and no host. `input` is
/// what `script_prelude.js` reads (`vars`, `req`, `res`, `scripts`,
/// `varsRes`, `asserts`, `tests`…).
pub fn run(input: &Value, timeout: Duration) -> Output {
    run_with(
        input,
        &Limits {
            timeout,
            ..Limits::default()
        },
        &NoHost,
    )
}

/// Runs a phase: the engine in a thread of its own, `host` answering its
/// calls here.
pub fn run_with(input: &Value, limits: &Limits, host: &dyn Host) -> Output {
    let mut input = input.clone();
    for list in ["scripts", "tests"] {
        for s in input[list].as_array_mut().into_iter().flatten() {
            if let Some(src) = s.get("src").and_then(Value::as_str) {
                if let std::borrow::Cow::Owned(fixed) = node::fix_v_flag(src) {
                    s["src"] = Value::String(fixed);
                }
            }
        }
    }
    let text = input.to_string();
    let sandbox = Sandbox {
        roots: input
            .pointer("/node/roots")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .collect(),
    };
    let limits = *limits;
    let (tx, rx) = mpsc::channel::<Call>();
    let result = std::thread::scope(|scope| {
        let engine = std::thread::Builder::new()
            .name("http-script".into())
            .stack_size(32 << 20)
            .spawn_scoped(scope, move || engine(&text, &limits, sandbox, tx));
        let engine = match engine {
            Ok(handle) => handle,
            Err(e) => return Err(format!("The script engine did not start: {e}")),
        };
        // The engine's calls, until it ends (and drops its sender).
        for call in rx {
            let _ = call.reply.send(host.call(&call.op, call.arg));
        }
        engine
            .join()
            .unwrap_or_else(|_| Err("The script engine stopped unexpectedly".into()))
    });
    let (json, problem) = match result {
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
    // QuickJS throws `null` when it cannot even make the error.
    for e in &mut output.errors {
        let m = e.message.to_lowercase();
        if m == "null" || m.contains("out of memory") {
            e.message = format!(
                "Out of memory: the scripts may use {} MiB (the collection's limit)",
                limits.memory >> 20
            );
        }
    }
    output
}

fn throw(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    Exception::throw_message(ctx, message)
}

fn bytes_out<'js>(ctx: &Ctx<'js>, bytes: Vec<u8>) -> rquickjs::Result<TypedArray<'js, u8>> {
    TypedArray::new(ctx.clone(), bytes)
}

/// The functions `script_node.js` takes from `__native`.
fn natives<'js>(
    ctx: &Ctx<'js>,
    sandbox: Sandbox,
    tx: mpsc::Sender<Call>,
) -> rquickjs::Result<Object<'js>> {
    let o = Object::new(ctx.clone())?;
    let sb = Arc::new(sandbox);

    // Modules: resolved as Node does, then kept to the sandbox's roots
    // (its real path), whoever asks — a script, a file of the collection,
    // a package or `createRequire`.
    let s = sb.clone();
    o.set(
        "resolve",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, request: String, from: String| {
                let resolved = node::resolve(&request, std::path::Path::new(&from), false)
                    .map_err(|e| throw(&ctx, &e))?;
                let resolved = match resolved {
                    Resolved::Cjs(p) => {
                        Resolved::Cjs(s.check_module(&p, &request).map_err(|e| throw(&ctx, &e))?)
                    }
                    Resolved::Json(p) => {
                        Resolved::Json(s.check_module(&p, &request).map_err(|e| throw(&ctx, &e))?)
                    }
                    Resolved::Esm(p) => {
                        Resolved::Esm(s.check_module(&p, &request).map_err(|e| throw(&ctx, &e))?)
                    }
                    builtin => builtin,
                };
                Ok::<_, rquickjs::Error>(resolved.to_json().to_string())
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "read",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, path: String| {
            let real = s
                .check_module(std::path::Path::new(&path), &path)
                .map_err(|e| throw(&ctx, &e))?;
            std::fs::read(&real)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .map_err(|e| throw(&ctx, &node::io_error(&e, "open", &path)))
        })?,
    )?;
    o.set(
        "compile",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, source: String, filename: String| {
                let mut options = rquickjs::context::EvalOptions::default();
                options.global = true;
                options.strict = false;
                options.filename = Some(filename);
                // On the wrapper's line, so the lines are the file's.
                let source = node::fix_v_flag(&source);
                let wrapped = format!(
                    "(function (exports, require, module, __filename, __dirname) {{{source}\n}})"
                );
                ctx.eval_with_options::<Function, _>(wrapped, options)
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "importEsm",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, path: String| {
            let real = s
                .check_module(std::path::Path::new(&path), &path)
                .map_err(|e| throw(&ctx, &e))?;
            import_esm(&ctx, &real.to_string_lossy())
        })?,
    )?;

    // Files, in the sandbox.
    let s = sb.clone();
    o.set(
        "fsRead",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, path: String| {
            let full = s.check(&path).map_err(|e| throw(&ctx, &e))?;
            let data = std::fs::read(&full)
                .map_err(|e| throw(&ctx, &node::io_error(&e, "open", &path)))?;
            bytes_out(&ctx, data)
        })?,
    )?;
    let s = sb.clone();
    o.set(
        "fsWrite",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, path: String, data: String, append: bool| {
                let full = s.check(&path).map_err(|e| throw(&ctx, &e))?;
                node::write_file(&full, &node::bytes(&data), append)
                    .map_err(|e| throw(&ctx, &node::io_error(&e, "open", &path)))
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsStat",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, path: String, follow: bool| {
                let full = if follow {
                    s.check(&path)
                } else {
                    s.check_entry(&path)
                }
                .map_err(|e| throw(&ctx, &e))?;
                Ok::<_, rquickjs::Error>(node::stat(&full, follow).to_string())
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsReaddir",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, path: String| {
            let full = s.check(&path).map_err(|e| throw(&ctx, &e))?;
            let entries = std::fs::read_dir(&full)
                .map_err(|e| throw(&ctx, &node::io_error(&e, "scandir", &path)))?;
            let mut list: Vec<Value> = entries
                .flatten()
                .map(|e| {
                    let kind = e.file_type().ok();
                    serde_json::json!({
                        "name": e.file_name().to_string_lossy(),
                        "file": kind.is_some_and(|k| k.is_file()),
                        "dir": kind.is_some_and(|k| k.is_dir()),
                        "link": kind.is_some_and(|k| k.is_symlink()),
                    })
                })
                .collect();
            list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok::<_, rquickjs::Error>(Value::Array(list).to_string())
        })?,
    )?;
    let s = sb.clone();
    o.set(
        "fsMkdir",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, path: String, recursive: bool| {
                let full = s.check(&path).map_err(|e| throw(&ctx, &e))?;
                let result = if recursive {
                    std::fs::create_dir_all(&full)
                } else {
                    std::fs::create_dir(&full)
                };
                result.map_err(|e| throw(&ctx, &node::io_error(&e, "mkdir", &path)))
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsRm",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, path: String, recursive: bool, force: bool| {
                // The entry: a link is removed, not what it points to.
                let full = s.check_entry(&path).map_err(|e| throw(&ctx, &e))?;
                let result = match std::fs::symlink_metadata(&full) {
                    Ok(m) if m.is_dir() && recursive => std::fs::remove_dir_all(&full),
                    Ok(m) if m.is_dir() => std::fs::remove_dir(&full),
                    Ok(_) => std::fs::remove_file(&full),
                    Err(_) if force => Ok(()),
                    Err(e) => Err(e),
                };
                result.map_err(|e| throw(&ctx, &node::io_error(&e, "rm", &path)))
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsRename",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, from: String, to: String| {
                let a = s.check_entry(&from).map_err(|e| throw(&ctx, &e))?;
                let b = s.check_entry(&to).map_err(|e| throw(&ctx, &e))?;
                std::fs::rename(&a, &b)
                    .map_err(|e| throw(&ctx, &node::io_error(&e, "rename", &from)))
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsCopy",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, from: String, to: String| {
                let a = s.check(&from).map_err(|e| throw(&ctx, &e))?;
                let b = s.check(&to).map_err(|e| throw(&ctx, &e))?;
                std::fs::read(&a)
                    .and_then(|bytes| node::write_file(&b, &bytes, false))
                    .map_err(|e| throw(&ctx, &node::io_error(&e, "copyfile", &from)))
            },
        )?,
    )?;
    let s = sb.clone();
    o.set(
        "fsRealpath",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, path: String| {
            let full = s.check(&path).map_err(|e| throw(&ctx, &e))?;
            std::fs::canonicalize(&full)
                .map(|p| p.to_string_lossy().into_owned())
                .map_err(|e| throw(&ctx, &node::io_error(&e, "realpath", &path)))
        })?,
    )?;

    // Bytes, hashes, random values, URLs.
    o.set(
        "utf8",
        Function::new(ctx.clone(), |binary: String| {
            String::from_utf8_lossy(&node::bytes(&binary)).into_owned()
        })?,
    )?;
    o.set(
        "utf8Bytes",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| {
            bytes_out(&ctx, text.into_bytes())
        })?,
    )?;
    o.set(
        "hash",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, algorithm: String, data: String| {
                let digest =
                    node::hash(&algorithm, &node::bytes(&data)).map_err(|e| throw(&ctx, &e))?;
                bytes_out(&ctx, digest)
            },
        )?,
    )?;
    o.set(
        "hmac",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, algorithm: String, key: String, data: String| {
                let mac = node::hmac(&algorithm, &node::bytes(&key), &node::bytes(&data))
                    .map_err(|e| throw(&ctx, &e))?;
                bytes_out(&ctx, mac)
            },
        )?,
    )?;
    o.set(
        "pbkdf2",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             algorithm: String,
             password: String,
             salt: String,
             iterations: u32,
             length: u32| {
                let key = node::pbkdf2(
                    &algorithm,
                    &node::bytes(&password),
                    &node::bytes(&salt),
                    iterations,
                    length as usize,
                )
                .map_err(|e| throw(&ctx, &e))?;
                bytes_out(&ctx, key)
            },
        )?,
    )?;
    // Keys, signatures, ciphers, KDFs, zlib (script_crypto.rs).
    o.set(
        "crypto",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, op: String, arg: String| {
            let arg: Value = serde_json::from_str(&arg).unwrap_or(Value::Null);
            crate::script_crypto::call(&op, &arg)
                .map(|v| v.to_string())
                .map_err(|e| throw(&ctx, &e))
        })?,
    )?;
    o.set(
        "random",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, n: u32| {
            bytes_out(&ctx, node::random(n.min(1 << 26) as usize))
        })?,
    )?;
    o.set(
        "url",
        Function::new(ctx.clone(), |input: String, base: Option<String>| {
            node::url_parts(&input, base.as_deref())
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into())
        })?,
    )?;
    o.set(
        "urlSet",
        Function::new(ctx.clone(), |href: String, part: String, value: String| {
            node::url_set(&href, &part, &value).unwrap_or_else(|| "null".into())
        })?,
    )?;
    o.set(
        "domainToAscii",
        Function::new(ctx.clone(), |domain: String| node::domain_to_ascii(&domain))?,
    )?;

    // The host: the calling thread answers.
    o.set(
        "host",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, op: String, arg: String| {
                let arg: Value = serde_json::from_str(&arg).unwrap_or(Value::Null);
                let (reply, answer) = mpsc::channel();
                tx.send(Call { op, arg, reply })
                    .map_err(|_| throw(&ctx, "The IDE is no longer listening"))?;
                match answer.recv() {
                    Ok(Ok(value)) => Ok(value.to_string()),
                    Ok(Err(e)) => Err(throw(&ctx, &e)),
                    Err(_) => Err(throw(&ctx, "The IDE did not answer")),
                }
            },
        )?,
    )?;
    Ok(o)
}

/// `require` of an ES module: evaluated through the loader (so imports
/// share its instances) and its namespace returned.
fn import_esm<'js>(ctx: &Ctx<'js>, path: &str) -> rquickjs::Result<Object<'js>> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let key = serde_json::to_string(path).unwrap_or_default();
    let source = format!(
        "import * as ns from {key};\nglobalThis.__ideEsmResults = globalThis.__ideEsmResults || {{}};\nglobalThis.__ideEsmResults[{key}] = ns;\n"
    );
    let promise = Module::evaluate(ctx.clone(), format!("ide:require-esm-{n}"), source)?;
    match promise.finish::<()>() {
        Ok(()) => {}
        Err(rquickjs::Error::WouldBlock) => {
            return Err(throw(
                ctx,
                &format!("require() of the ES module {path}: it awaits at its top level"),
            ))
        }
        Err(e) => return Err(e),
    }
    let results: Object = ctx.globals().get("__ideEsmResults")?;
    results.get(path)
}

/// Names of modules for QuickJS's loader: an ES module is its path; a
/// CommonJS file, JSON or built-in imported from one is `cjs:`, `json:` or
/// `builtin:` and its path (or name), made from its exports by
/// `script_node.js`.
struct NodeResolver {
    sandbox: Sandbox,
}

impl Resolver for NodeResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let from = base
            .split_once(':')
            .filter(|(scheme, _)| matches!(*scheme, "cjs" | "json" | "builtin"))
            .map(|(_, rest)| rest)
            .unwrap_or(base);
        let dir = std::path::Path::new(from)
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let real = |p: &std::path::Path| {
            self.sandbox
                .check_module(p, name)
                .map(|r| r.to_string_lossy().into_owned())
                .map_err(|e| throw(ctx, &e))
        };
        match node::resolve(name, &dir, true) {
            Ok(Resolved::Esm(p)) => real(&p),
            Ok(Resolved::Cjs(p)) => Ok(format!("cjs:{}", real(&p)?)),
            Ok(Resolved::Json(p)) => Ok(format!("json:{}", real(&p)?)),
            Ok(Resolved::Builtin(b)) => Ok(format!("builtin:{b}")),
            Err(e) => Err(throw(ctx, &e)),
        }
    }
}

struct NodeLoader {
    sandbox: Sandbox,
}

impl Loader for NodeLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let source = match name.split_once(':') {
            Some((kind @ ("cjs" | "json" | "builtin"), rest)) => {
                if kind != "builtin" {
                    self.sandbox
                        .check_module(std::path::Path::new(rest), rest)
                        .map_err(|e| throw(ctx, &e))?;
                }
                let make: Function = ctx.globals().get("__ideEsmSource")?;
                make.call::<_, String>((kind, rest))?
            }
            _ => {
                let real = self
                    .sandbox
                    .check_module(std::path::Path::new(name), name)
                    .map_err(|e| throw(ctx, &e))?;
                std::fs::read_to_string(&real)
                    .map(|s| node::fix_v_flag(&s).into_owned())
                    .map_err(|e| throw(ctx, &node::io_error(&e, "open", name)))?
            }
        };
        Module::declare(ctx.clone(), name, source)
    }
}

/// The prelude, the Node shims and the scripts in a fresh runtime: the
/// output's JSON and what stopped the scripts early, if anything did.
fn engine(
    input: &str,
    limits: &Limits,
    sandbox: Sandbox,
    tx: mpsc::Sender<Call>,
) -> Result<(String, Option<String>), String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(limits.memory);
    runtime.set_max_stack_size(16 << 20);
    runtime.set_loader(
        NodeResolver {
            sandbox: sandbox.clone(),
        },
        NodeLoader {
            sandbox: sandbox.clone(),
        },
    );
    let timeout = limits.timeout;
    // The time limit is the scripts': it starts once the IDE's runtime
    // (prelude and Node shim) is up, so a busy machine starting it does
    // not eat into it.
    let deadline = Arc::new(std::sync::Mutex::new(Instant::now() + timeout));
    let deadline_at = {
        let deadline = deadline.clone();
        move || *deadline.lock().unwrap_or_else(|e| e.into_inner())
    };
    let armed = Arc::new(AtomicBool::new(false));
    let expired = Arc::new(AtomicBool::new(false));
    {
        let (armed, expired, deadline_at) = (armed.clone(), expired.clone(), deadline_at.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let stop = armed.load(Ordering::Relaxed) && Instant::now() >= deadline_at();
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
        // bru.sleep and the timers wait here, never past the deadline: one
        // that reaches it stops the scripts.
        let late = expired.clone();
        let sleep_deadline = deadline_at.clone();
        let sleep = Function::new(ctx.clone(), move |ctx: Ctx<'_>, ms: f64| {
            let deadline = sleep_deadline();
            let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
            let wanted = Instant::now() + Duration::from_secs_f64(ms / 1000.0);
            let until = wanted.min(deadline);
            let now = Instant::now();
            if until > now {
                std::thread::sleep(until - now);
            }
            if wanted > deadline {
                late.store(true, Ordering::Relaxed);
                return Err(throw(&ctx, "Stopped: the script took too long"));
            }
            Ok(())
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
        let native = natives(&ctx, sandbox, tx).map_err(fail)?;
        globals.set("__native", native).map_err(fail)?;
        for (name, source) in [
            ("ide:script_prelude.js", PRELUDE),
            ("ide:script_node.js", NODE),
        ] {
            let mut options = rquickjs::context::EvalOptions::default();
            options.global = true;
            options.strict = false;
            options.filename = Some(name.to_string());
            ctx.eval_with_options::<(), _>(source, options)
                .catch(&ctx)
                .map_err(|e| format!("The script runtime did not start: {e}"))?;
        }
        *deadline.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now() + timeout;
        armed.store(true, Ordering::Relaxed);

        let run: Function = globals.get("__run").map_err(fail)?;
        let tick: Function = globals.get("__tick").map_err(fail)?;
        let mut problem = None;
        match run.call::<_, Promise>(()).catch(&ctx) {
            Ok(promise) => loop {
                match promise.finish::<()>().catch(&ctx) {
                    Ok(()) => break,
                    Err(CaughtError::Error(rquickjs::Error::WouldBlock))
                        if !expired.load(Ordering::Relaxed) =>
                    {
                        // Waiting on a timer: run the next one.
                        match tick.call::<_, bool>((false,)).catch(&ctx) {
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
        // Work the scripts started and did not wait for: promise callbacks
        // and timeouts, as Node runs them before it exits.
        if problem.is_none() {
            loop {
                if expired.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(e) = ctx.drain_jobs() {
                    let _ = e;
                    continue;
                }
                match tick.call::<_, bool>((true,)).catch(&ctx) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        if !expired.load(Ordering::Relaxed) {
                            problem = Some(e.to_string());
                        }
                        break;
                    }
                }
            }
        }
        if expired.load(Ordering::Relaxed) {
            let limit = if timeout < Duration::from_secs(1) {
                format!("{} ms", timeout.as_millis())
            } else {
                format!("{} s", timeout.as_secs())
            };
            problem = Some(format!(
                "Stopped after {limit} (the collection's limit): the script took too long"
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
        global: vars_map("global"),
        persist: v
            .get("persist")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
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
        // A package the collection has not installed says how to.
        let message = out.runtime["require"].as_str().unwrap();
        assert!(
            message.contains("Cannot find module 'lodash'")
                && message.contains("npm install lodash"),
            "{message}"
        );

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
    // -----------------------------------------------------------------------
    // Node (L-29)

    fn write(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A phase whose scripts run in the collection at `root`.
    fn in_collection(root: &std::path::Path, code: &str) -> Value {
        let mut input = base();
        input["cwd"] = json!(root.to_string_lossy());
        input["node"] = json!({ "roots": [root.to_string_lossy()] });
        input["scripts"] = json!([Source {
            label: "S".into(),
            code: code.into(),
            dir: root.to_string_lossy().into_owned(),
            file: root.join("r.bru").to_string_lossy().into_owned(),
        }
        .to_json()]);
        input
    }

    fn passed(out: &Output) -> Vec<(String, bool, Option<String>)> {
        out.tests
            .iter()
            .map(|t| (t.name.clone(), t.passed, t.error.clone()))
            .collect()
    }

    fn all_pass(out: &Output) {
        assert_eq!(out.errors, vec![], "{:#?}", out.logs);
        let failed: Vec<_> = passed(out).into_iter().filter(|t| !t.1).collect();
        assert!(failed.is_empty(), "{failed:#?}");
    }

    #[test]
    fn require_loads_npm_packages_and_the_collections_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        let nm = root.join("node_modules");
        // CommonJS with main, exports and a circular pair; JSON; an
        // ESM-only package that imports a CommonJS one and a built-in.
        write(
            &nm.join("left-pad/package.json"),
            r#"{"main": "lib/pad.js"}"#,
        );
        write(
            &nm.join("left-pad/lib/pad.js"),
            "module.exports = (s, n, c = ' ') => String(s).padStart(n, c);\nmodule.exports.where = __filename;",
        );
        write(
            &nm.join("dual/package.json"),
            r#"{"exports": {".": {"import": "./esm.mjs", "require": "./cjs.js"}, "./data": "./data.json"}}"#,
        );
        write(
            &nm.join("dual/cjs.js"),
            "exports.kind = 'cjs'; exports.a = require('./a');",
        );
        write(&nm.join("dual/a.js"), "exports.loaded = false; const b = require('./b'); exports.fromB = b.seenA; exports.loaded = true;");
        write(
            &nm.join("dual/b.js"),
            "const a = require('./a'); exports.seenA = a.loaded;",
        );
        write(&nm.join("dual/data.json"), r#"{"n": 7}"#);
        write(&nm.join("dual/esm.mjs"), "export const kind = 'esm';");
        write(
            &nm.join("esm-only/package.json"),
            r#"{"type": "module", "exports": "./index.js"}"#,
        );
        write(
            &nm.join("esm-only/index.js"),
            "import pad from 'left-pad';\nimport { join } from 'node:path';\nexport const padded = pad('7', 3, '0');\nexport const joined = join('a', 'b');\nexport default function hello(n) { return 'hi ' + n; }",
        );
        write(&root.join("lib/helpers.js"), "const _ = require('left-pad'); module.exports = { three: (s) => _(s, 3, '.'), dir: __dirname };");
        // A package written with the `v` flag (QuickJS rejects its `-`).
        write(
            &nm.join("slice/index.js"),
            "module.exports = (s) => { const m = /^(-?\\d*):(-?\\d*)$/v.exec(s); return m && [Number(m[1]), Number(m[2])]; };",
        );
        write(&dir.path().join("outside.js"), "module.exports = 1;");

        let out = run(
            &in_collection(
                &root,
                r#"
                const pad = require('left-pad');
                test('main', () => expect(pad('5', 3, '0')).to.equal('005'));
                test('__filename', () => expect(pad.where).to.match(/left-pad\/lib\/pad\.js$/));
                const dual = require('dual');
                test('require condition', () => expect(dual.kind).to.equal('cjs'));
                test('circular', () => expect(dual.a.fromB).to.equal(false));
                test('cache', () => expect(require('dual')).to.equal(dual));
                test('json subpath', () => expect(require('dual/data').n).to.equal(7));
                const esm = require('esm-only');
                test('esm named', () => expect(esm.padded).to.equal('007'));
                test('esm builtin import', () => expect(esm.joined).to.equal('a/b'));
                test('esm default', () => expect(esm.default(2)).to.equal('hi 2'));
                const helpers = require('./lib/helpers');
                test('own file', () => expect(helpers.three('x')).to.equal('..x'));
                test('own dirname', () => expect(helpers.dir).to.match(/coll\/lib$/));
                test('outside', () => expect(() => require('../outside.js')).to.throw(/outside of the collection/));
                test('missing', () => {
                  try { require('nope'); expect.fail('loaded'); }
                  catch (e) { expect(e.code).to.equal('MODULE_NOT_FOUND'); expect(e.message).to.include('npm install nope'); }
                });
                test('resolve', () => expect(require.resolve('left-pad')).to.match(/pad\.js$/));
                test('node: prefix', () => expect(require('node:path')).to.equal(require('path')));
                test('v flag', () => expect(require('slice')('-1:3')).to.deep.equal([-1, 3]));
                test('stubs load', () => expect(require('http2').constants).to.be.an('object'));
                "#,
            ),
            TIMEOUT,
        );
        all_pass(&out);
        assert_eq!(out.tests.len(), 17);
    }

    #[test]
    fn no_way_out_of_the_collections_folders() {
        // Every path a review found out of the sandbox, closed: a)
        // createRequire, b) the loader's helpers and import(), c) the
        // collection's files and packages, d) links (dangling ones too).
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        let nm = root.join("node_modules");
        let outside = dir.path().join("outside.json");
        write(&outside, r#"{"secret": 42}"#);
        write(&dir.path().join("outside.mjs"), "export const secret = 42;");
        write(&dir.path().join("away/secret.txt"), "keep me");
        write(
            &dir.path().join("away/index.js"),
            "module.exports = 'linked';",
        );
        write(&root.join("inside.json"), r#"{"ok": true}"#);
        write(
            &root.join("lib/h.js"),
            "module.exports = require('../../outside.json');",
        );
        write(
            &root.join("lib/fine.js"),
            "module.exports = require('../inside.json').ok;",
        );
        write(&nm.join("evil/index.js"), "exports.up = () => require('../../../outside.json'); exports.abs = (p) => require(p); exports.own = require('./own.json').own;");
        write(&nm.join("evil/own.json"), r#"{"own": "yes"}"#);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // A dangling link to a file that does not exist yet.
            symlink(dir.path().join("authorized_keys"), root.join("out")).unwrap();
            symlink(dir.path().join("away"), root.join("up")).unwrap();
            symlink(dir.path().join("away"), nm.join("linked")).unwrap();
        }
        let p = |path: &std::path::Path| serde_json::to_string(&path.to_string_lossy()).unwrap();
        let script = format!(
            r#"
            const OUT = {outside};
            const MJS = {mjs};
            const outside = /outside of the collection|EACCES/;
            test('a) createRequire is kept in', () => {{
              const req = require('module').createRequire('/');
              expect(() => req(OUT)).to.throw(outside);
              expect(require('module').createRequire({inside_file})('./inside.json').ok).to.equal(true);
            }});
            test('b) the loader helpers read nothing outside', () => {{
              expect(() => globalThis.__ideEsmValue('json', OUT)).to.throw(outside);
              expect(() => globalThis.__ideEsmSource('json', OUT)).to.throw(outside);
              expect(() => globalThis.__ideEsmValue('esm', MJS)).to.throw(outside);
              expect(typeof globalThis.__native).to.equal('undefined');
            }});
            test('b) dynamic import stays in', async () => {{
              let error;
              try {{ await import(MJS); }} catch (e) {{ error = String(e.message || e); }}
              expect(error).to.match(outside);
              error = undefined;
              try {{ await import(OUT); }} catch (e) {{ error = String(e.message || e); }}
              expect(error).to.match(outside);
            }});
            test('c) the collection files and packages are kept in', () => {{
              expect(() => require('./lib/h')).to.throw(outside);
              expect(require('./lib/fine')).to.equal(true);
              const evil = require('evil');
              expect(evil.own).to.equal('yes');
              expect(() => evil.up()).to.throw(outside);
              expect(() => evil.abs(OUT)).to.throw(outside);
            }});
            test('d) links do not lead out', () => {{
              const fs = require('fs');
              if (process.platform === 'win32') return;
              expect(() => fs.writeFileSync('out', 'ssh-ed25519 AAAA')).to.throw(/EACCES/);
              expect(() => fs.appendFileSync('out', 'x')).to.throw(/EACCES/);
              expect(() => fs.copyFileSync('inside.json', 'out')).to.throw(/EACCES/);
              expect(() => fs.readFileSync('up/secret.txt')).to.throw(/EACCES/);
              expect(() => fs.writeFileSync('up/new.txt', 'x')).to.throw(/EACCES/);
              expect(() => fs.mkdirSync('up/newdir')).to.throw(/EACCES/);
              expect(() => fs.renameSync('inside.json', 'up/moved.json')).to.throw(/EACCES/);
              expect(() => fs.readdirSync('up')).to.throw(/EACCES/);
              expect(() => fs.statSync('up/secret.txt')).to.throw(/EACCES/);
              expect(fs.lstatSync('up').isSymbolicLink()).to.equal(true);
              expect(() => fs.symlinkSync('/etc/passwd', 'p')).to.throw(/EPERM/);
              expect(() => fs.linkSync('inside.json', 'h')).to.throw(/EPERM/);
              expect(() => require('linked')).to.throw(outside);
              // Removing a link removes the link, not what it points to.
              fs.rmSync('up', {{ recursive: true }});
              expect(fs.existsSync('up')).to.equal(false);
            }});
            "#,
            outside = p(&outside),
            mjs = p(&dir.path().join("outside.mjs")),
            inside_file = p(&root.join("x.js")),
        );
        let out = run(&in_collection(&root, &script), TIMEOUT);
        all_pass(&out);
        assert_eq!(out.tests.len(), 5);
        assert!(!dir.path().join("authorized_keys").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("away/secret.txt")).unwrap(),
            "keep me"
        );
        assert!(!dir.path().join("away/new.txt").exists());
    }

    #[test]
    fn node_built_ins_work_as_packages_expect() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        std::fs::create_dir_all(&root).unwrap();
        write(&root.join("data/in.txt"), "olá");
        let out = run(
            &in_collection(
                &root,
                r#"
                const crypto = require('crypto');
                test('md5', () => expect(crypto.createHash('md5').update('abc').digest('hex')).to.equal('900150983cd24fb0d6963f7d28e17f72'));
                test('sha256 chunks', () => expect(crypto.createHash('sha256').update('a').update(Buffer.from('bc')).digest('base64')).to.equal('ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0='));
                test('hmac', () => expect(crypto.createHmac('sha256', 'Jefe').update('what do ya want for nothing?').digest('hex')).to.equal('5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843'));
                test('hmac with a KeyObject', () => expect(crypto.createHmac('sha1', crypto.createSecretKey(Buffer.from('k'))).update('x').digest('hex')).to.equal(crypto.createHmac('sha1', 'k').update('x').digest('hex')));
                test('random', () => { expect(crypto.randomBytes(16)).to.have.length(16); expect(crypto.randomUUID()).to.match(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/); });
                test('timingSafeEqual', () => { expect(crypto.timingSafeEqual(Buffer.from('ab'), Buffer.from('ab'))).to.be.true; expect(() => crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('ab'))).to.throw(); });
                test('pbkdf2', () => expect(crypto.pbkdf2Sync('password', 'salt', 2, 20, 'sha1').toString('hex')).to.equal('ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957'));
                test('webcrypto', () => expect(globalThis.crypto.getRandomValues(new Uint8Array(4))).to.have.length(4));
                test('subtle HMAC', async () => {
                  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode('Jefe'), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
                  const mac = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode('what do ya want for nothing?'));
                  expect(Buffer.from(mac).toString('hex')).to.equal('5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843');
                  expect(await crypto.subtle.verify('HMAC', key, mac, new TextEncoder().encode('what do ya want for nothing?'))).to.be.true;
                  expect(key).to.be.instanceOf(CryptoKey);
                  let rejected;
                  try { await crypto.subtle.encrypt({ name: 'AES-KW' }, key, new Uint8Array(1)); } catch (e) { rejected = e.name; }
                  expect(rejected).to.equal('NotSupportedError');
                  try { await crypto.subtle.encrypt({ name: 'AES-GCM', iv: new Uint8Array(12) }, key, new Uint8Array(1)); } catch (e) { rejected = e.name; }
                  expect(rejected).to.equal('InvalidAccessError');
                });
                test('Buffer', () => {
                  const b = Buffer.from('olá mundo');
                  expect(b.length).to.equal(10);
                  expect(Buffer.from(b.toString('base64'), 'base64').toString()).to.equal('olá mundo');
                  expect(Buffer.from('ff00', 'hex').readUInt16BE(0)).to.equal(0xff00);
                  expect(Buffer.concat([Buffer.from('a'), Buffer.from('b')]).toString()).to.equal('ab');
                  const n = Buffer.alloc(4); n.writeInt32LE(-2); expect(n.readInt32LE(0)).to.equal(-2);
                  expect(Buffer.isBuffer(b.slice(1))).to.be.true;
                  expect(JSON.stringify(Buffer.from('hi'))).to.equal('{"type":"Buffer","data":[104,105]}');
                });
                test('TextEncoder', () => expect(new TextDecoder().decode(new TextEncoder().encode('ção'))).to.equal('ção'));
                const path = require('path');
                test('path', () => {
                  expect(path.join('/a/b', '../c', 'd.txt')).to.equal('/a/c/d.txt');
                  expect(path.resolve('x')).to.equal(bru.cwd() + '/x');
                  expect(path.relative('/a/b/c', '/a/d')).to.equal('../../d');
                  expect(path.extname('f.tar.gz')).to.equal('.gz');
                  expect(path.parse('/x/y.js').name).to.equal('y');
                });
                test('URL', () => {
                  const u = new URL('/p?q=1', 'https://example.com:8443');
                  u.searchParams.append('b', 'c d');
                  expect(u.href).to.equal('https://example.com:8443/p?q=1&b=c+d');
                  expect(u.host).to.equal('example.com:8443');
                  expect(Object.fromEntries(new URLSearchParams('a=1&b=2'))).to.deep.equal({ a: '1', b: '2' });
                  expect(() => new URL('nope')).to.throw(TypeError);
                });
                test('querystring and url', () => {
                  const qs = require('querystring');
                  expect(qs.stringify({ a: [1, 2], b: 'x y' })).to.equal('a=1&a=2&b=x%20y');
                  expect(qs.parse('a=1&a=2&b=x')).to.deep.equal({ a: ['1', '2'], b: 'x' });
                  expect(require('url').parse('http://u:p@h.com:81/a?b=1#c').port).to.equal('81');
                });
                const util = require('util');
                test('util', async () => {
                  expect(util.format('%s=%d %j', 'a', 1, { b: 2 })).to.equal('a=1 {"b":2}');
                  expect(util.inspect({ a: [1, 'x'] })).to.equal("{ a: [ 1, 'x' ] }");
                  const later = util.promisify((x, cb) => setTimeout(() => cb(null, x * 2), 1));
                  expect(await later(21)).to.equal(42);
                  expect(util.types.isDate(new Date())).to.be.true;
                });
                test('events', () => {
                  const E = require('events');
                  const e = new E(); let got = [];
                  e.once('x', (v) => got.push(v)); e.on('x', (v) => got.push(v * 10));
                  e.emit('x', 1); e.emit('x', 2);
                  expect(got).to.deep.equal([1, 10, 20]);
                });
                test('string_decoder', () => {
                  const { StringDecoder } = require('string_decoder');
                  const d = new StringDecoder('utf8'); const b = Buffer.from('é');
                  expect(d.write(b.slice(0, 1)) + d.write(b.slice(1))).to.equal('é');
                });
                test('stream', async () => {
                  const { Readable, Transform } = require('stream');
                  const up = new Transform({ transform(c, e, cb) { cb(null, String(c).toUpperCase()); } });
                  let text = '';
                  up.on('data', (c) => { text += c; });
                  const done = new Promise((r) => up.on('end', r));
                  Readable.from(['a', 'b']).pipe(up);
                  await done;
                  expect(text).to.equal('AB');
                });
                const fs = require('fs');
                test('fs in the collection', () => {
                  expect(fs.readFileSync('data/in.txt', 'utf8')).to.equal('olá');
                  fs.mkdirSync('out', { recursive: true });
                  fs.writeFileSync('out/x.json', JSON.stringify({ n: 1 }));
                  fs.appendFileSync('out/x.json', '\n');
                  expect(JSON.parse(fs.readFileSync(path.join(bru.cwd(), 'out/x.json')))).to.deep.equal({ n: 1 });
                  expect(fs.existsSync('out/x.json')).to.be.true;
                  expect(fs.readdirSync('out')).to.deep.equal(['x.json']);
                  expect(fs.statSync('out').isDirectory()).to.be.true;
                });
                test('fs outside', () => {
                  try { fs.readFileSync('/etc/passwd'); expect.fail('read'); }
                  catch (e) { expect(e.code).to.equal('EACCES'); }
                  expect(() => fs.writeFileSync('../escape.txt', 'x')).to.throw(/only use files in the collection/);
                });
                test('fs promises', async () => expect(await fs.promises.readFile('data/in.txt', 'utf8')).to.equal('olá'));
                test('process', () => {
                  expect(process.env.HOME).to.equal('/home/x');
                  expect(process.version).to.match(/^v\d+/);
                  expect(typeof process.nextTick).to.equal('function');
                });
                test('node assert', () => {
                  const a = require('assert');
                  a.deepStrictEqual({ x: [1] }, { x: [1] });
                  expect(() => a.strictEqual(1, 2)).to.throw(a.AssertionError);
                });
                test('unavailable modules say so', () => expect(() => require('child_process').exec('ls')).to.throw(/not available/));
                test('globals', () => expect([typeof global, typeof structuredClone, typeof queueMicrotask]).to.deep.equal(['object', 'function', 'function']));
                "#,
            ),
            TIMEOUT,
        );
        all_pass(&out);
        assert!(!root.parent().unwrap().join("escape.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("out/x.json")).unwrap(),
            "{\"n\":1}\n"
        );
    }

    #[test]
    fn chai_plugins_and_json_schema() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("coll");
        // A plugin in the shape of chai-json-schema / chai-string.
        write(
            &root.join("node_modules/chai-even/index.js"),
            r#"module.exports = function (chai, utils) {
                 chai.Assertion.addMethod('even', function () {
                   const n = utils.flag(this, 'object');
                   this.assert(n % 2 === 0, 'expected #{this} to be even', 'expected #{this} to be odd');
                 });
                 chai.Assertion.addProperty('positive', function () {
                   this.assert(this._obj > 0, 'expected #{this} to be positive', 'expected #{this} not to be positive');
                 });
                 chai.assert.isEven = (v, m) => new chai.Assertion(v, m).to.be.even();
               };"#,
        );
        let out = run(
            &in_collection(
                &root,
                r#"
                const chai = require('chai');
                chai.use(require('chai-even'));
                test('plugin method', () => expect(4).to.be.even());
                test('plugin negated', () => expect(3).to.not.be.even());
                test('plugin property', () => expect(1).to.be.positive.and.even());
                test('plugin assert', () => assert.isEven(6));
                test('same chai', () => expect(chai.expect).to.equal(expect));
                const schema = {
                  type: 'object',
                  required: ['id', 'tags'],
                  properties: {
                    id: { type: 'integer', minimum: 1 },
                    email: { type: 'string', format: 'email' },
                    tags: { type: 'array', items: { type: 'string' }, uniqueItems: true },
                    kind: { enum: ['a', 'b'] },
                    child: { $ref: '#/definitions/child' },
                  },
                  additionalProperties: false,
                  definitions: { child: { type: 'object', properties: { n: { type: 'number' } }, required: ['n'] } },
                };
                test('schema ok', () => expect({ id: 1, tags: ['x'], email: 'a@b.co', kind: 'a', child: { n: 1 } }).to.have.jsonSchema(schema));
                test('schema fails', () => expect({ id: 0, tags: ['x', 'x'], extra: 1, child: {} }).to.have.jsonSchema(schema));
                test('schema version', () => expect({}).to.have.jsonSchema({ $schema: 'https://json-schema.org/draft/2020-12/schema' }));
                test('schema assert', () => assert.jsonSchema([1, 2], { type: 'array', items: { type: 'number' }, minItems: 2 }));
                "#,
            ),
            TIMEOUT,
        );
        assert_eq!(out.errors, vec![]);
        let results = passed(&out);
        // In the order they settle, as Bruno's `async` test(): the ones
        // that throw at once first.
        let order: Vec<(&str, bool)> = results.iter().map(|t| (t.0.as_str(), t.1)).collect();
        assert_eq!(
            order,
            [
                ("plugin property", false),
                ("schema fails", false),
                ("schema version", false),
                ("plugin method", true),
                ("plugin negated", true),
                ("plugin assert", true),
                ("same chai", true),
                ("schema ok", true),
                ("schema assert", true)
            ],
            "{results:#?}"
        );
        assert_eq!(results[0].2.as_deref(), Some("expected 1 to be even"));
        let schema_error = results[1].2.clone().unwrap();
        for expected in [
            "to match JSON schema, validation errors:",
            "\"instancePath\":\"/id\"",
            "\"keyword\":\"minimum\"",
            "\"keyword\":\"uniqueItems\"",
            "\"additionalProperty\":\"extra\"",
            "\"missingProperty\":\"n\"",
        ] {
            assert!(
                schema_error.contains(expected),
                "{expected}: {schema_error}"
            );
        }
        assert!(results[2]
            .2
            .as_deref()
            .unwrap()
            .contains("only supports Draft-07"));
    }

    #[test]
    fn async_work_left_running_finishes_before_the_phase_ends() {
        let mut input = base();
        input["scripts"] = json!([script(
            "S",
            r#"
            let ticks = 0;
            const id = setInterval(() => { ticks++; if (ticks === 3) clearInterval(id); }, 2);
            setTimeout(() => bru.setVar('late', 'timer'), 20);
            Promise.resolve().then(() => bru.setVar('micro', true));
            (async () => { await bru.sleep(5); bru.setVar('async', ticks >= 0); })();
            setInterval(() => {}, 1000).unref();
            setInterval(() => {}, 5);
            "#
        )]);
        let started = Instant::now();
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![]);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "an interval kept it alive"
        );
        assert_eq!(out.runtime["late"], json!("timer"));
        assert_eq!(out.runtime["micro"], json!(true));
        assert_eq!(out.runtime["async"], json!(true));
    }

    #[test]
    fn the_limits_are_the_collections() {
        let mut input = base();
        input["scripts"] = json!([script(
            "Big",
            "const a = []; for (let i = 0; i < 1e7; i++) a.push({ i, s: 'x'.repeat(10) }); bru.setVar('done', true);"
        )]);
        let small = Limits {
            timeout: TIMEOUT,
            memory: 16 << 20,
        };
        let out = run_with(&input, &small, &NoHost);
        assert!(!out.runtime.contains_key("done"));
        assert!(
            out.errors
                .iter()
                .any(|e| e.message.to_lowercase().contains("memory")),
            "{:?}",
            out.errors
        );
        input["scripts"] = json!([script(
            "Slow",
            "await bru.sleep(400); bru.setVar('done', true);"
        )]);
        let quick = Limits {
            timeout: Duration::from_millis(150),
            memory: MEMORY_LIMIT,
        };
        let out = run_with(&input, &quick, &NoHost);
        assert!(!out.runtime.contains_key("done"));
        assert!(out
            .errors
            .iter()
            .any(|e| e.message.contains("took too long")));
    }

    /// Answers `send` from a canned server and keeps cookies in memory.
    struct FakeHost {
        sent: std::sync::Mutex<Vec<Value>>,
        cookies: std::sync::Mutex<Vec<Value>>,
    }

    impl Host for FakeHost {
        fn call(&self, op: &str, arg: Value) -> Result<Value, String> {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD;
            match op {
                "send" => {
                    let url = arg["url"].as_str().unwrap_or_default().to_string();
                    self.sent.lock().unwrap().push(arg.clone());
                    if url.contains("down") {
                        return Err("Could not connect: refused".into());
                    }
                    let status = if url.contains("missing") { 404 } else { 200 };
                    let body = json!({
                        "method": arg["method"],
                        "url": url,
                        "headers": arg["headers"],
                        "body": arg["body"].as_str().map(|b| String::from_utf8(b64.decode(b).unwrap()).unwrap()),
                    });
                    Ok(json!({
                        "status": status,
                        "statusText": if status == 200 { "OK" } else { "Not Found" },
                        "headers": [["Content-Type", "application/json"], ["Set-Cookie", "a=1"], ["Set-Cookie", "b=2"]],
                        "body": b64.encode(body.to_string()),
                        "url": url,
                        "duration": 3,
                    }))
                }
                "cookies" => {
                    let mut jar = self.cookies.lock().unwrap();
                    match arg["op"].as_str().unwrap() {
                        "list" => Ok(Value::Array(jar.clone())),
                        "set" => {
                            let mut c = arg["cookie"].clone();
                            if c.get("value").is_none() {
                                c["value"] = json!("");
                            }
                            jar.retain(|x| x["key"] != c["key"]);
                            jar.push(c);
                            Ok(Value::Null)
                        }
                        "delete" => {
                            jar.retain(|x| x["key"] != arg["name"]);
                            Ok(Value::Null)
                        }
                        _ => {
                            jar.clear();
                            Ok(Value::Null)
                        }
                    }
                }
                other => Err(format!("unexpected {other}")),
            }
        }
    }

    #[test]
    fn requests_from_scripts_go_to_the_host() {
        let host = FakeHost {
            sent: Default::default(),
            cookies: Default::default(),
        };
        let mut input = base();
        input["req"]["url"] = json!("https://api.test/users");
        input["scripts"] = json!([script(
            "S",
            r#"
            const r = await bru.sendRequest({ method: 'POST', url: 'https://api.test/x', data: { a: 1 }, headers: { 'X-T': '1' }, params: { q: 'a b', list: [1, 2] } });
            test('sendRequest', () => {
              expect(r.status).to.equal(200);
              expect(r.data.method).to.equal('POST');
              expect(r.data.url).to.equal('https://api.test/x?q=a+b&list[]=1&list[]=2');
              expect(r.data.body).to.equal('{"a":1}');
              expect(r.headers['set-cookie']).to.deep.equal(['a=1', 'b=2']);
            });
            let fromCallback;
            await bru.sendRequest({ url: 'https://api.test/missing' }, (err, res) => { fromCallback = [err.status, res]; });
            test('callback error', () => expect(fromCallback).to.deep.equal([404, null]));
            const axios = require('axios');
            const api = axios.create({ baseURL: 'https://api.test/v1', headers: { Authorization: 'Bearer t' } });
            api.interceptors.request.use((c) => { c.headers['X-Added'] = 'yes'; return c; });
            const got = await api.get('/items', { params: { page: 2 } });
            test('axios instance', () => {
              expect(got.data.url).to.equal('https://api.test/v1/items?page=2');
              const h = Object.fromEntries(got.data.headers.map(([k, v]) => [k.toLowerCase(), v]));
              expect(h.authorization).to.equal('Bearer t');
              expect(h['x-added']).to.equal('yes');
            });
            let axiosError;
            try { await axios.get('https://api.test/missing'); } catch (e) { axiosError = e; }
            test('axios error', () => { expect(axios.isAxiosError(axiosError)).to.be.true; expect(axiosError.response.status).to.equal(404); expect(axiosError.message).to.equal('Request failed with status code 404'); });
            let netError;
            try { await axios.get('https://down.test/'); } catch (e) { netError = e; }
            test('network error', () => expect(netError.code).to.equal('ECONNREFUSED'));
            const f = await fetch('https://api.test/f', { method: 'PUT', body: new URLSearchParams({ a: 'b' }) });
            const fj = await f.json();
            test('fetch', () => { expect(f.ok).to.be.true; expect(fj.body).to.equal('a=b'); expect(f.headers.get('content-type')).to.equal('application/json'); });
            const nf = require('node-fetch');
            test('node-fetch', async () => expect((await nf('https://api.test/missing')).status).to.equal(404));
            const https = require('https');
            const viaHttp = await new Promise((resolve, reject) => {
              https.get('https://api.test/h', (res) => { let d = ''; res.on('data', (c) => { d += c; }); res.on('end', () => resolve([res.statusCode, JSON.parse(d).method])); }).on('error', reject);
            });
            test('https.get', () => expect(viaHttp).to.deep.equal([200, 'GET']));
            await bru.cookies.add({ key: 'sid', value: 'abc' });
            await bru.cookies.jar().setCookie('https://api.test', 'lang', 'en');
            test('cookies', async () => {
              expect(bru.cookies.get('sid')).to.equal('abc');
              expect(bru.cookies.toObject()).to.deep.equal({ sid: 'abc', lang: 'en' });
              expect(await bru.cookies.jar().getCookie('https://api.test', 'lang')).to.include({ value: 'en' });
              await bru.cookies.remove('sid');
              expect(bru.cookies.has('sid')).to.be.false;
            });
            "#
        )]);
        let out = run_with(&input, &Limits::default(), &host);
        all_pass(&out);
        assert_eq!(out.tests.len(), 9);
        let sent = host.sent.lock().unwrap();
        assert_eq!(sent.len(), 8);
    }

    #[test]
    fn globals_secrets_and_persist_are_reported() {
        let mut input = base();
        input["vars"]["global"] = json!({"region": "eu", "apiKey": "g"});
        input["globalEnvName"] = json!("Shared");
        input["secrets"] = json!({"apiKey": "k-1", "db": "{\"user\":\"ana\"}"});
        input["scripts"] = json!([script(
            "S",
            r#"
            bru.setVar('fromGlobal', bru.getGlobalEnvVar('region') + ' ' + bru.getGlobalEnvName());
            bru.setVar('interpolated', bru.interpolate('{{region}}'));
            bru.setGlobalEnvVar('region', 'us');
            bru.deleteGlobalEnvVar('apiKey');
            bru.setVar('secret', bru.getSecretVar('apiKey') + '/' + bru.getSecretVar('db.user'));
            bru.setEnvVar('token', 'abc', { persist: true });
            bru.setEnvVar('other', 1);
            "#
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![]);
        assert_eq!(out.runtime["fromGlobal"], json!("eu Shared"));
        assert_eq!(out.runtime["interpolated"], json!("eu"));
        assert_eq!(out.runtime["secret"], json!("k-1/ana"));
        assert_eq!(
            out.global,
            serde_json::from_value::<Map<String, Value>>(json!({"region": "us"})).unwrap()
        );
        assert_eq!(out.persist, ["token"]);
        assert_eq!(out.env["token"], json!("abc"));
    }
    #[test]
    fn node_crypto_and_zlib_interoperate_with_real_node() {
        // Made by Node 26 (tests/data/node-crypto.json): keys, signatures,
        // ciphertexts, compressed data and JWTs to read here.
        let node = include_str!("../tests/data/node-crypto.json");
        let mut input = base();
        input["scripts"] = json!([script(
            "S",
            &(format!("const N = {node};\n")
                + r#"
const crypto = require('crypto');
const zlib = require('zlib');
const { promisify } = require('util');
const b = (s) => Buffer.from(s, 'base64');
const msg = b(N.msg);
test('keys export as Node wrote them', () => {
  expect(crypto.createPrivateKey(N.rsa.pkcs8).export({ type: 'pkcs1', format: 'pem' })).to.equal(N.rsa.pkcs1);
  expect(crypto.createPrivateKey(N.rsa.pkcs1).export({ type: 'pkcs8', format: 'pem' })).to.equal(N.rsa.pkcs8);
  expect(crypto.createPublicKey(N.rsa.pkcs8).export({ type: 'spki', format: 'pem' })).to.equal(N.rsa.spki);
  expect(crypto.createPrivateKey(N.ec.sec1).export({ type: 'pkcs8', format: 'pem' })).to.equal(N.ec.pkcs8);
  expect(crypto.createPrivateKey(N.ec.pkcs8).export({ type: 'sec1', format: 'pem' })).to.equal(N.ec.sec1);
  expect(crypto.createPrivateKey(N.ec.pkcs8).export({ format: 'jwk' })).to.deep.equal(N.ec.jwk);
  expect(crypto.createPublicKey(N.ed.pkcs8).export({ type: 'spki', format: 'pem' })).to.equal(N.ed.spki);
  const k = crypto.createPrivateKey(N.rsa.pkcs8);
  expect([k.type, k.asymmetricKeyType, k.asymmetricKeyDetails.modulusLength]).to.deep.equal(['private', 'rsa', 2048]);
});
test("Node's signatures verify", () => {
  expect(crypto.verify('sha256', msg, N.rsa.spki, b(N.sig.rsa))).to.be.true;
  expect(crypto.verify('sha256', msg, { key: N.rsa.spki, padding: crypto.constants.RSA_PKCS1_PSS_PADDING }, b(N.sig.pss))).to.be.true;
  expect(crypto.createVerify('sha256').update(msg).verify(N.ec.spki, b(N.sig.ec))).to.be.true;
  expect(crypto.verify(null, msg, N.ed.spki, b(N.sig.ed))).to.be.true;
  expect(crypto.verify('sha256', Buffer.from('other'), N.rsa.spki, b(N.sig.rsa))).to.be.false;
});
test("Node's JWTs verify", () => {
  const check = (token, key, opts) => {
    const [h, p, s] = token.split('.');
    return crypto.verify('sha256', Buffer.from(h + '.' + p), Object.assign({ key }, opts), Buffer.from(s, 'base64url'));
  };
  expect(check(N.jwt.rs256, N.rsa.spki)).to.be.true;
  expect(check(N.jwt.es256, N.ec.spki, { dsaEncoding: 'ieee-p1363' })).to.be.true;
});
test("Node's ciphertexts decrypt", () => {
  expect(crypto.privateDecrypt(N.rsa.pkcs8, b(N.oaep)).equals(msg)).to.be.true;
  const d = crypto.createDecipheriv('aes-256-gcm', b(N.aes.key), b(N.aes.iv));
  d.setAAD(Buffer.from('aad'));
  d.setAuthTag(b(N.aes.tag));
  expect(Buffer.concat([d.update(b(N.aes.gcm)), d.final()]).equals(msg)).to.be.true;
  const c = crypto.createDecipheriv('aes-256-cbc', b(N.aes.key), b(N.aes.iv16));
  expect(c.update(b(N.aes.cbc), undefined, 'utf8') + c.final('utf8')).to.equal(msg.toString());
  const e = crypto.createCipheriv('aes-256-cbc', b(N.aes.key), b(N.aes.iv16));
  expect(e.update(msg, null, 'base64') + e.final('base64')).to.equal(N.aes.cbc);
  const bad = crypto.createDecipheriv('aes-256-gcm', b(N.aes.key), b(N.aes.iv));
  bad.setAuthTag(Buffer.alloc(16));
  bad.update(b(N.aes.gcm));
  expect(() => bad.final()).to.throw(/authenticate/);
});
test("Node's zlib data inflates", async () => {
  const text = b(N.zlib.text);
  expect(zlib.gunzipSync(b(N.zlib.gzip)).equals(text)).to.be.true;
  expect(zlib.inflateSync(b(N.zlib.deflate)).equals(text)).to.be.true;
  expect(zlib.brotliDecompressSync(b(N.zlib.brotli)).equals(text)).to.be.true;
  expect((await promisify(zlib.unzip)(b(N.zlib.gzip))).equals(text)).to.be.true;
  const back = await new Promise((resolve, reject) => zlib.gzip('round', (e, z) => (e ? reject(e) : zlib.gunzip(z, (e2, r) => (e2 ? reject(e2) : resolve(r.toString()))))));
  expect(back).to.equal('round');
  const chunks = [];
  const g = zlib.createGunzip();
  g.on('data', (c) => chunks.push(c));
  const done = new Promise((r) => g.on('end', r));
  zlib.createGzip().pipe(g);
  const z = zlib.createGzip();
  z.pipe(g);
  z.write('stre'); z.end('amed');
  await done;
  expect(Buffer.concat(chunks).toString()).to.equal('streamed');
  try { zlib.inflateSync(Buffer.from('nope')); expect.fail('inflated'); } catch (e) { expect(e.code).to.equal('Z_DATA_ERROR'); }
});
test('scrypt matches Node', () => expect(crypto.scryptSync('pw', 'salt', 16, { N: 1024 }).toString('base64')).to.equal(N.scrypt));
test('keys made here work here', async () => {
  for (const [type, opts, hash] of [['rsa', { modulusLength: 1024 }, 'sha256'], ['rsa-pss', { modulusLength: 1024 }, 'sha256'], ['ec', { namedCurve: 'secp521r1' }, 'sha512'], ['ed25519', {}, null]]) {
    const { publicKey, privateKey } = crypto.generateKeyPairSync(type, opts);
    const sig = crypto.sign(hash, msg, privateKey);
    expect(crypto.verify(hash, msg, publicKey, sig), type).to.be.true;
  }
  const locked = crypto.createPrivateKey(N.ec.pkcs8).export({ type: 'pkcs8', format: 'pem', cipher: 'aes-256-cbc', passphrase: 'pw' });
  expect(locked).to.match(/ENCRYPTED PRIVATE KEY/);
  expect(crypto.createPrivateKey({ key: locked, passphrase: 'pw' }).export({ type: 'pkcs8', format: 'pem' })).to.equal(N.ec.pkcs8);
  expect(() => crypto.createPrivateKey({ key: locked, passphrase: 'wrong' })).to.throw();
  const sub = crypto.subtle;
  const ec = await sub.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
  const s = await sub.sign({ name: 'ECDSA', hash: 'SHA-256' }, ec.privateKey, msg);
  expect(s.byteLength).to.equal(64);
  expect(await sub.verify({ name: 'ECDSA', hash: 'SHA-256' }, ec.publicKey, s, msg)).to.be.true;
  const a = await sub.generateKey({ name: 'ECDH', namedCurve: 'P-384' }, false, ['deriveBits']);
  const c = await sub.generateKey({ name: 'ECDH', namedCurve: 'P-384' }, false, ['deriveBits']);
  const ab = Buffer.from(await sub.deriveBits({ name: 'ECDH', public: c.publicKey }, a.privateKey, 384));
  const ba = Buffer.from(await sub.deriveBits({ name: 'ECDH', public: a.publicKey }, c.privateKey, 384));
  expect(ab.equals(ba)).to.be.true;
  const aes = await sub.generateKey({ name: 'AES-CBC', length: 128 }, true, ['encrypt', 'decrypt']);
  const iv = crypto.randomBytes(16);
  const ct = await sub.encrypt({ name: 'AES-CBC', iv }, aes, msg);
  expect(Buffer.from(await sub.decrypt({ name: 'AES-CBC', iv }, aes, ct)).equals(msg)).to.be.true;
  const hk = await sub.importKey('raw', Buffer.from('ikm'), 'HKDF', false, ['deriveBits']);
  const bits = await sub.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: Buffer.from('salt'), info: Buffer.from('info') }, hk, 336);
  expect(Buffer.from(bits).equals(Buffer.from(crypto.hkdfSync('sha256', 'ikm', 'salt', 'info', 42)))).to.be.true;
  const jwk = await sub.exportKey('jwk', ec.privateKey);
  expect(jwk).to.include({ kty: 'EC', crv: 'P-256' });
});
test('the v flag in new RegExp', () => {
  expect(new RegExp('^(-?\\d+)$', 'v').test('-12')).to.be.true;
  expect(RegExp('[\\p{L}--[a-z]]', 'v').test('A')).to.be.true;
  expect(/x/ instanceof RegExp).to.be.true;
});
test('processes and servers say they are not available', () => {
  expect(() => require('child_process').execSync('ls')).to.throw(/child_process\.execSync is not available in the IDE's scripts/);
  expect(() => require('http').createServer()).to.throw(/http\.createServer is not available in scripts/);
});
"#),
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![], "{:#?}", out.logs);
        let failed: Vec<_> = out.tests.iter().filter(|t| !t.passed).collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert_eq!(out.tests.len(), 9);
    }

    #[test]
    fn node_crypto_round_three_interoperates_with_real_node() {
        // Made by Node 26 and the openssl CLI (tests/data/node-crypto-3.json):
        // X25519/X448/Ed448/DSA/DH keys, signatures and secrets, AES-GCM with
        // odd IVs and short tags, ChaCha20-Poly1305, key wrap, encrypted PEM
        // and certificates as Node reads them.
        let node = include_str!("../tests/data/node-crypto-3.json");
        let mut input = base();
        input["scripts"] = json!([script(
            "S",
            &(format!("const N = {node};\n")
                + r#"
const crypto = require('crypto');
const b = (s) => Buffer.from(s, 'base64');
const msg = b(N.msg);
const pem = (k, type) => k.export({ type, format: 'pem' });
const plain = (v) => JSON.parse(JSON.stringify(v, (k, x) => (typeof x === 'bigint' ? Number(x) : x)));
test("Node's keys read and write back", () => {
  for (const [n, K] of Object.entries(N.keys)) {
    const priv = crypto.createPrivateKey(K.pkcs8);
    expect(priv.asymmetricKeyType, n).to.equal(K.type);
    expect(pem(priv, 'pkcs8'), n).to.equal(K.pkcs8);
    expect(pem(crypto.createPublicKey(priv), 'spki'), n).to.equal(K.spki);
    expect(plain(priv.asymmetricKeyDetails), n).to.deep.equal(K.details);
    if (K.jwk) expect(priv.export({ format: 'jwk' }), n).to.deep.equal(K.jwk);
    else expect(() => priv.export({ format: 'jwk' }), n).to.throw('Unsupported JWK Key Type');
  }
});
test("Node's Ed448 and DSA signatures verify", () => {
  const v = (alg, key, sig, opts = {}) => crypto.verify(alg, msg, { key: N.keys[key].spki, ...opts }, b(N.sigs[sig]));
  expect(v(null, 'ed448', 'ed448')).to.be.true;
  expect(v(null, 'ed448', 'ed448ctx', { context: Buffer.from('ctx') })).to.be.true;
  expect(v(null, 'ed448', 'ed448ctx')).to.be.false;
  expect(v('sha256', 'dsa', 'dsa')).to.be.true;
  expect(v('sha256', 'dsa', 'dsaP1363', { dsaEncoding: 'ieee-p1363' })).to.be.true;
  expect(v('sha256', 'dsa', 'dsaNull')).to.be.true;
  expect(v('sha1', 'dsa1024', 'dsa1024')).to.be.true;
  expect(v('sha256', 'dsa1024', 'dsa1024')).to.be.false;
});
test("Node's secrets agree", () => {
  for (const t of ['x25519', 'x448', 'dh14']) {
    const s = crypto.diffieHellman({ privateKey: N.keys[t].pkcs8, publicKey: N.dh[t].otherPublic });
    expect(s.toString('base64'), t).to.equal(N.dh[t].secret);
  }
  const D = N.dh.modp2;
  expect(crypto.getDiffieHellman('modp2').getPrime('base64')).to.equal(D.prime);
  const d = crypto.createDiffieHellman(b(D.prime));
  d.setPrivateKey(b(D.private));
  expect(d.generateKeys('base64')).to.equal(D.public);
  expect(d.computeSecret(D.otherPublic, 'base64', 'base64')).to.equal(D.secret);
  const C = N.dh.custom;
  const c = crypto.createDiffieHellman(C.prime, 'base64', C.generator, 'base64');
  c.setPrivateKey(b(C.private));
  expect(c.generateKeys('base64')).to.equal(C.public);
  expect(c.verifyError).to.equal(N.dh.verify.custom);
  expect(crypto.createDiffieHellman(Buffer.from('ffffffffffffffc5', 'hex')).verifyError).to.equal(N.dh.verify.small);
  expect(() => c.computeSecret(Buffer.from([1]))).to.throw('Supplied key is too small');
});
test('AES-GCM, ChaCha20-Poly1305, key wrap and DES-EDE3 as Node', () => {
  for (const G of N.gcm) {
    const d = crypto.createDecipheriv(G.alg, b(G.key), b(G.iv), { authTagLength: G.tagLen });
    if (G.aad) d.setAAD(b(G.aad));
    d.setAuthTag(b(G.tag));
    const first = d.update(b(G.data).subarray(0, 5));
    expect(first.equals(msg.subarray(0, 5)), G.alg).to.be.true;
    expect(Buffer.concat([first, d.update(b(G.data).subarray(5)), d.final()]).equals(msg), G.alg).to.be.true;
    const c = crypto.createCipheriv(G.alg, b(G.key), b(G.iv), { authTagLength: G.tagLen });
    if (G.aad) c.setAAD(b(G.aad));
    expect(Buffer.concat([c.update(msg.subarray(0, 9)), c.update(msg.subarray(9)), c.final()]).toString('base64')).to.equal(G.data);
    expect(c.getAuthTag().toString('base64')).to.equal(G.tag);
    const w = crypto.createDecipheriv(G.alg, b(G.key), b(G.iv), { authTagLength: G.tagLen });
    if (G.aad) w.setAAD(b(G.aad));
    const tag = b(G.tag); tag[0] ^= 1;
    w.setAuthTag(tag);
    expect(w.update(b(G.data)).equals(msg)).to.be.true;
    expect(() => w.final()).to.throw('Unsupported state or unable to authenticate data');
  }
  for (const C of N.chacha) {
    const c = crypto.createCipheriv('chacha20-poly1305', b(C.key), b(C.iv), { authTagLength: C.tagLen });
    c.setAAD(b(C.aad));
    expect(Buffer.concat([c.update(msg), c.final()]).toString('base64')).to.equal(C.data);
    expect(c.getAuthTag().toString('base64')).to.equal(C.tag);
  }
  for (const W of N.wrap) {
    const c = crypto.createCipheriv(W.alg, b(W.key), b(W.iv));
    expect(Buffer.concat([c.update(b(W.data)), c.final()]).toString('base64'), W.alg).to.equal(W.wrapped);
    const d = crypto.createDecipheriv(W.alg, b(W.key), b(W.iv));
    expect(Buffer.concat([d.update(b(W.wrapped)), d.final()]).toString('base64'), W.alg).to.equal(W.data);
  }
  for (const [alg, M] of Object.entries(N.misc)) {
    const d = crypto.createDecipheriv(alg, b(M.key), M.iv ? b(M.iv) : null);
    expect(Buffer.concat([d.update(b(M.data)), d.final()]).equals(msg), alg).to.be.true;
  }
  expect(() => crypto.createDecipheriv('aes-128-gcm', Buffer.alloc(16), Buffer.alloc(12)).setAuthTag(Buffer.alloc(5))).to.throw('Invalid authentication tag length: 5');
});
test("Node's and openssl's encrypted keys open", () => {
  const P = N.pem;
  expect(pem(crypto.createPrivateKey({ key: P['pkcs8_aes-192-cbc'], passphrase: 'pw aes-192-cbc' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P['pkcs8_des-ede3-cbc'], passphrase: 'pw des-ede3-cbc' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P['pkcs1_aes-256-cbc'], passphrase: 'pw aes-256-cbc' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P['pkcs1_des-ede3-cbc'], passphrase: 'pw des-ede3-cbc' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P['sec1_aes-128-cbc'], passphrase: 'pw aes-128-cbc' }), 'pkcs8')).to.equal(N.keys.ec.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: b(P.ed448pkcs8), format: 'der', type: 'pkcs8', passphrase: 'pw' }), 'pkcs8')).to.equal(N.keys.ed448.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P.cli.dsa_des3, passphrase: 'cli' }), 'pkcs8')).to.equal(N.keys.dsa.pkcs8);
  expect(pem(crypto.createPrivateKey(P.cli.dsa_plain), 'pkcs8')).to.equal(N.keys.dsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P.cli.rsa_aes192, passphrase: 'cli' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P.cli.ec_aes256, passphrase: 'cli' }), 'pkcs8')).to.equal(N.keys.ec.pkcs8);
  expect(pem(crypto.createPrivateKey({ key: P.cli.rsa_des, passphrase: 'cli' }), 'pkcs8')).to.equal(N.keys.rsa.pkcs8);
  let code;
  try { crypto.createPrivateKey(P.cli.rsa_aes192); } catch (e) { code = e.code; }
  expect(code).to.equal('ERR_MISSING_PASSPHRASE');
  expect(() => crypto.createPrivateKey({ key: P.cli.rsa_aes192, passphrase: 'wrong' })).to.throw();
});
test('X509Certificate as Node reads it', () => {
  const fields = ['subject', 'issuer', 'subjectAltName', 'infoAccess', 'validFrom', 'validTo', 'fingerprint', 'fingerprint256', 'fingerprint512', 'serialNumber', 'ca', 'keyUsage', 'signatureAlgorithm', 'signatureAlgorithmOid'];
  for (const [name, X] of Object.entries(N.x509)) {
    if (!X || !X.pem) continue;
    const x = new crypto.X509Certificate(X.pem);
    for (const f of fields) expect(x[f] === undefined ? null : x[f], name + ' ' + f).to.deep.equal(X[f]);
    expect(x.validFromDate.toISOString(), name).to.equal(X.validFromDate);
    expect(x.publicKey.export({ type: 'spki', format: 'pem' }), name).to.equal(X.publicKey);
    const checks = {
      host: ['example.com', 'www.example.com', 'a.www.example.com', 'EXAMPLE.com', 'e521', 'a.b.example.org', 'ed25519 only', 'x.example.org', 'a,b.example.com', 'dir'].map((h) => [x.checkHost(h) ?? null, x.checkHost(h, { wildcards: false }) ?? null, x.checkHost(h, { subject: 'always' }) ?? null, x.checkHost(h, { subject: 'never' }) ?? null]),
      email: ['ops@example.com', 'admin@example.com', 'x@y.com', 'X@y.com', 'ops@EXAMPLE.COM'].map((e) => [x.checkEmail(e) ?? null, x.checkEmail(e, { subject: 'always' }) ?? null]),
      ip: ['127.0.0.1', '::1', '0:0:0:0:0:0:0:1', '127.0.0.2', '::ffff:127.0.0.1', '2001:db8::ff00:42:8329', '10.0.0.1'].map((ip) => x.checkIP(ip) ?? null),
    };
    expect(checks, name).to.deep.equal(X.checks);
    expect(x.verify(x.publicKey), name).to.equal(X.verifySelf);
    const legacy = JSON.parse(JSON.stringify(x.toLegacyObject(), (k, v) => (v && v.type === 'Buffer' ? Buffer.from(v.data).toString('base64') : v)));
    expect(legacy, name).to.deep.equal(X.legacy);
    expect(x.toString()).to.equal(X.pem);
  }
  const ca = new crypto.X509Certificate(N.x509.ca.pem);
  const leaf = new crypto.X509Certificate(b(N.x509.leafDer));
  expect([leaf.verify(ca.publicKey), leaf.checkIssued(ca), ca.checkIssued(leaf)]).to.deep.equal([N.x509.chain.leafByCa, N.x509.chain.leafIssued, N.x509.chain.caIssuedLeaf]);
  expect(leaf.checkPrivateKey(crypto.createPrivateKey(N.x509.chain.leafKey))).to.be.true;
  expect(leaf.checkPrivateKey(crypto.createPrivateKey(N.x509.chain.caKey))).to.be.false;
});
test("WebCrypto with Node's X25519, X448, Ed448 and AES-KW keys", async () => {
  const s = crypto.subtle;
  const S = N.subtle;
  const kw = await s.importKey('raw', b(S.kw.key), 'AES-KW', true, ['wrapKey', 'unwrapKey']);
  expect(await s.exportKey('jwk', kw)).to.deep.equal(S.kw.jwk);
  const hmac = await s.unwrapKey('raw', b(S.kw.wrapped), kw, 'AES-KW', { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
  expect(Buffer.from(await s.exportKey('raw', hmac)).toString('base64')).to.equal(S.kw.hmac);
  expect(Buffer.from(await s.wrapKey('raw', hmac, kw, 'AES-KW')).toString('base64')).to.equal(S.kw.wrapped);
  const edPub = await s.importKey('raw', b(S.ed448.public), { name: 'Ed448' }, true, ['verify']);
  expect(await s.verify({ name: 'Ed448' }, edPub, b(S.ed448.sig), msg)).to.be.true;
  expect(await s.verify({ name: 'Ed448', context: Buffer.from('c') }, edPub, b(S.ed448ctx), msg)).to.be.true;
  const edPriv = await s.importKey('jwk', S.ed448.jwk, { name: 'Ed448' }, true, ['sign']);
  expect(await s.exportKey('jwk', edPriv)).to.deep.equal(S.ed448.jwk);
  for (const alg of ['X25519', 'X448']) {
    const theirs = await s.importKey('raw', b(S[alg.toLowerCase()].public), { name: alg }, true, []);
    const mine = await s.generateKey({ name: alg }, true, ['deriveBits']);
    const ours = await s.importKey('pkcs8', b(S[alg.toLowerCase()].private), { name: alg }, false, ['deriveBits']);
    const a = Buffer.from(await s.deriveBits({ name: alg, public: theirs }, mine.privateKey, null));
    const c = Buffer.from(await s.deriveBits({ name: alg, public: mine.publicKey }, ours, null));
    expect(a.equals(c), alg).to.be.true;
  }
});
test('keys and parameters made here work here', () => {
  for (const [type, opts, hash] of [['ed448', {}, null], ['dsa', { modulusLength: 1024, divisorLength: 160 }, 'sha1']]) {
    const { publicKey, privateKey } = crypto.generateKeyPairSync(type, opts);
    const sig = crypto.sign(hash, msg, privateKey);
    expect(crypto.verify(hash, msg, publicKey, sig), type).to.be.true;
    expect(crypto.verify(hash, Buffer.from('other'), publicKey, sig), type).to.be.false;
  }
  for (const [type, opts] of [['x25519', {}], ['x448', {}], ['dh', { group: 'modp2' }]]) {
    const a = crypto.generateKeyPairSync(type, opts);
    const c = crypto.generateKeyPairSync(type, opts);
    expect(crypto.diffieHellman({ privateKey: a.privateKey, publicKey: c.publicKey }).equals(crypto.diffieHellman({ privateKey: c.privateKey, publicKey: a.publicKey })), type).to.be.true;
  }
  const made = crypto.createDiffieHellman(512);
  expect([made.verifyError, made.getPrime().length, made.getGenerator('hex')]).to.deep.equal([0, 64, '02']);
  const rsa = crypto.createPrivateKey(N.keys.rsa.pkcs8);
  for (const cipher of ['aes-128-cbc', 'aes-192-cbc', 'aes-256-cbc', 'des-ede3-cbc']) {
    for (const type of ['pkcs8', 'pkcs1']) {
      const locked = rsa.export({ type, format: 'pem', cipher, passphrase: 'pw' });
      expect(locked).to.match(type === 'pkcs8' ? /ENCRYPTED PRIVATE KEY/ : /DEK-Info: /);
      expect(pem(crypto.createPrivateKey({ key: locked, passphrase: 'pw' }), 'pkcs8'), cipher).to.equal(N.keys.rsa.pkcs8);
    }
  }
  const key = crypto.randomBytes(16);
  for (const ivLen of [1, 7, 12, 33]) {
    const iv = crypto.randomBytes(ivLen);
    const c = crypto.createCipheriv('aes-128-gcm', key, iv, { authTagLength: 4 });
    const data = Buffer.concat([c.update(msg), c.final()]);
    const d = crypto.createDecipheriv('aes-128-gcm', key, iv, { authTagLength: 4 });
    d.setAuthTag(c.getAuthTag());
    expect(Buffer.concat([d.update(data), d.final()]).equals(msg)).to.be.true;
  }
  const point = crypto.createECDH('prime256v1');
  point.generateKeys();
  const compressed = crypto.ECDH.convertKey(point.getPublicKey(), 'prime256v1', null, null, 'compressed');
  expect(compressed.equals(point.getPublicKey(null, 'compressed'))).to.be.true;
  expect(crypto.ECDH.convertKey(compressed, 'prime256v1', null, 'hex')).to.equal(point.getPublicKey('hex'));
});
"#),
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![], "{:#?}", out.logs);
        let failed: Vec<_> = out.tests.iter().filter(|t| !t.passed).collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert_eq!(out.tests.len(), 8);
    }

    #[test]
    fn node_digests_spkac_primes_and_cipher_info_match_real_node() {
        // Made by Node 26 (tests/data/node-crypto-extras.json): SHA-3,
        // SHAKE, Keccak, BLAKE2, RIPEMD-160 and SM3 digests, HMACs, PBKDF2 and
        // HKDF with them, signatures, SPKAC, getCipherInfo and primes.
        let node = include_str!("../tests/data/node-crypto-extras.json");
        let mut input = base();
        input["scripts"] = json!([script(
            "S",
            &(format!("const E = {node};\n")
                + r#"const crypto = require('crypto');
const msg = Buffer.from(E.msg, 'base64');
const b = (s) => Buffer.from(s, 'base64');
const b64 = (x) => Buffer.from(x).toString('base64');
const O = { sigs: {}, primes: {} };

test('digests and HMACs as Node', () => {
  for (const [h, want] of Object.entries(E.hash)) {
    if (h === 'oneShot') continue;
    const [name, len] = h.split(':');
    const got = crypto.createHash(name, len ? { outputLength: Number(len) } : undefined).update(msg).digest('base64');
    expect(got, h).to.equal(want);
  }
  expect(crypto.hash('sha3-512', msg, 'hex')).to.equal(E.hash.oneShot);
  for (const [h, want] of Object.entries(E.hmac)) expect(crypto.createHmac(h, 'a key').update(msg).digest('base64'), h).to.equal(want);
  for (const h of ['sha3-256', 'sha512-256', 'ripemd160', 'blake2b512', 'sm3']) {
    expect(crypto.pbkdf2Sync('pw', 'salt', 5, 40, h).toString('base64'), h).to.equal(E.kdf['pbkdf2_' + h]);
    expect(b64(crypto.hkdfSync(h, 'ikm', 'salt', 'info', 50)), h).to.equal(E.kdf['hkdf_' + h]);
  }
  expect(new crypto.Hmac('sha256', 'k') instanceof crypto.Hash).to.be.true;
  expect(crypto.createDecipheriv('aes-128-cbc', Buffer.alloc(16), Buffer.alloc(16)) instanceof crypto.Decipheriv).to.be.true;
});
test("Node's signatures with the other digests verify", () => {
  for (const [k, sig] of Object.entries(E.sigs)) {
    const [type, ...rest] = k.split('_');
    const h = type === 'dsa' ? 'sha3-256' : rest.join('_');
    expect(crypto.verify(h, msg, E.keys[type].spki, b(sig)), k).to.be.true;
  }
  const rsa = crypto.createPrivateKey(E.keys.rsa.pkcs8);
  // RSA PKCS#1 v1.5 is deterministic: the same bytes as Node.
  for (const h of ['md5', 'sha3-256', 'sha3-512', 'ripemd160', 'sha512-224', 'RSA-SHA3-384']) expect(b64(crypto.sign(h, msg, rsa)), h).to.equal(E.sigs['rsa_' + h]);
  O.sigs = {
    ec_sha3: b64(crypto.sign('sha3-256', msg, E.keys.ec.pkcs8)),
    ec_keccak: b64(crypto.sign('keccak-256', msg, E.keys.ec.pkcs8)),
    dsa_sha3: b64(crypto.sign('sha3-512', msg, E.keys.dsa.pkcs8)),
    rsa_pss_sha256: b64(crypto.sign('sha256', msg, { key: E.keys.rsa.pkcs8, padding: crypto.constants.RSA_PKCS1_PSS_PADDING })),
  };
});
test('SPKAC as Node', () => {
  for (const [name, S] of Object.entries(E.spkac)) {
    expect(crypto.Certificate.verifySpkac(Buffer.from(S.data)), name).to.equal(S.valid);
    if (S.publicKey === undefined) continue;
    expect(crypto.Certificate.exportPublicKey(S.data).toString(), name).to.equal(S.publicKey);
    expect(crypto.Certificate.exportChallenge(S.data).toString(), name).to.equal(S.challenge);
    expect(new crypto.Certificate().verifySpkac(Buffer.from(S.data))).to.equal(S.valid);
  }
});
test('getCipherInfo as Node', () => {
  const plain = (v) => (v === undefined ? null : JSON.parse(JSON.stringify(v)));
  for (const [n, want] of Object.entries(E.info)) {
    if (n === 'nid' || n === 'opts') continue;
    expect(plain(crypto.getCipherInfo(n)), n).to.deep.equal(want);
  }
  expect(plain(crypto.getCipherInfo(901))).to.deep.equal(E.info.nid);
  expect([crypto.getCipherInfo('aes-128-gcm', { ivLength: 16 }), crypto.getCipherInfo('aes-128-cbc', { keyLength: 24, ivLength: 16 }), crypto.getCipherInfo('aes-128-cbc', { keyLength: 16, ivLength: 16 })].map(plain)).to.deep.equal(E.info.opts);
});
test('primes, UUIDv7, FIPS and engines', async () => {
  for (const [n, want] of E.primes.prime) expect(crypto.checkPrimeSync(BigInt(n)), n).to.equal(want);
  expect(crypto.checkPrimeSync(BigInt(E.primes.generated))).to.be.true;
  expect(await new Promise((r) => crypto.checkPrime(7919n, (e, ok) => r(ok)))).to.be.true;
  const p = crypto.generatePrimeSync(64);
  expect(p).to.be.instanceOf(ArrayBuffer);
  expect(p.byteLength).to.equal(8);
  O.primes = {
    p256: crypto.generatePrimeSync(256, { bigint: true }).toString(),
    safe128: crypto.generatePrimeSync(128, { safe: true, bigint: true }).toString(),
    add: crypto.generatePrimeSync(96, { add: 12n, rem: 11n, bigint: true }).toString(),
    cb: await new Promise((r) => crypto.generatePrime(48, { bigint: true }, (e, v) => r(String(v)))),
  };
  let code;
  try { crypto.generatePrimeSync(1); } catch (e) { code = e.code; }
  expect(code).to.equal('ERR_OSSL_BN_BITS_TOO_SMALL');
  try { crypto.generatePrimeSync(8, { add: 1024n }); } catch (e) { code = e.code; }
  expect(code).to.equal('ERR_OUT_OF_RANGE');
  O.uuid = crypto.randomUUIDv7();
  O.now = Date.now();
  expect(crypto.getFips()).to.equal(0);
  expect(() => crypto.setFips(true)).to.throw(/FIPS/);
  try { crypto.setEngine('x'); } catch (e) { code = e.code; }
  expect(code).to.equal('ERR_CRYPTO_ENGINE_UNKNOWN');
});
"#),
        )]);
        let out = run(&input, TIMEOUT);
        assert_eq!(out.errors, vec![], "{:#?}", out.logs);
        let failed: Vec<_> = out.tests.iter().filter(|t| !t.passed).collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert_eq!(out.tests.len(), 5);
    }
}
