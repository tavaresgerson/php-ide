//! Collection and folder runs (20.3): the requests in the order the tree
//! shows them, each with its scripts, assertions and tests
//! ([`crate::exec`]), sharing variables, cookies and tokens; Bruno's
//! runner controls (`bru.runner.setNextRequest`, `skipRequest`,
//! `stopExecution`), a delay between requests and bail.
//!
//! The run writes TeamCity service messages (the Run tool window's test
//! tree, as PHPUnit's) and readable lines: a suite per collection and
//! folder, a test per request — or a suite per request with a test per
//! assertion and `test()` —, each at `php_qn://<request file>::<name>` so
//! the IDE opens the request from the tree.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::client::{CancelToken, Options};
use crate::collection::{Collection, Entry, File};
use crate::cookies::CookieJar;
use crate::exec::{self, Execution, Session, Setup};
use crate::model::Request;
use crate::prepare::Context;
use crate::script::Check;
use crate::secrets::Secrets;

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// The collection's folder.
    pub collection: PathBuf,
    /// One of its folders; `None` = all of it.
    pub folder: Option<PathBuf>,
    pub environment: Option<String>,
    /// Between requests.
    pub delay: Duration,
    /// Stop at the first request that fails.
    pub bail: bool,
    /// Only these request files (Rerun Failed); empty = all.
    pub only: Vec<PathBuf>,
}

/// What every request of a run shares.
pub struct Shared<'a> {
    /// The proxy, TLS and User-Agent.
    pub options: Options,
    pub jar: &'a Mutex<CookieJar>,
    pub session: &'a Mutex<Session>,
    pub secrets: &'a Secrets,
    pub cancel: &'a CancelToken,
    pub open_url: &'a dyn Fn(&str) -> Result<(), String>,
}

/// How one request of the run went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestReport {
    pub path: PathBuf,
    pub name: String,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub skipped: bool,
    pub passed: bool,
    pub asserts: Vec<Check>,
    pub tests: Vec<Check>,
}

/// How the run went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub requests: Vec<RequestReport>,
    /// Stopped by the user (or the run's controls) before the end.
    pub stopped: bool,
    pub duration: Duration,
}

impl Report {
    pub fn failed(&self) -> usize {
        self.requests
            .iter()
            .filter(|r| !r.skipped && !r.passed)
            .count()
    }

    /// Passed and failed assertions and tests.
    pub fn counts(&self) -> [(usize, usize); 2] {
        let count = |pick: fn(&RequestReport) -> &Vec<Check>| {
            let all = self.requests.iter().flat_map(pick);
            let (pass, fail): (Vec<&Check>, Vec<&Check>) = all.partition(|c| c.passed);
            (pass.len(), fail.len())
        };
        [count(|r| &r.asserts), count(|r| &r.tests)]
    }
}

/// The requests of `plan`, in the order they run (the tree's: folders
/// first, each by `seq` and name).
pub fn requests(collection: &Collection, plan: &Plan) -> Vec<(PathBuf, String)> {
    fn walk(entries: &[Entry], out: &mut Vec<(PathBuf, String)>) {
        for entry in entries {
            match entry {
                Entry::Folder { children, .. } => walk(children, out),
                Entry::Request { path, name, .. } => out.push((path.clone(), name.clone())),
                Entry::Broken { path, .. } => out.push((path.clone(), entry.name())),
            }
        }
    }
    let dir = plan.folder.as_deref().unwrap_or(&collection.root);
    let mut out = Vec::new();
    if let Some(entries) = collection.children_of(dir) {
        walk(entries, &mut out);
    }
    if !plan.only.is_empty() {
        out.retain(|(path, _)| plan.only.contains(path));
    }
    out
}

/// A value in a TeamCity message.
fn tc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '|' => out.push_str("||"),
            '\'' => out.push_str("|'"),
            '\n' => out.push_str("|n"),
            '\r' => out.push_str("|r"),
            '[' => out.push_str("|["),
            ']' => out.push_str("|]"),
            c => out.push(c),
        }
    }
    out
}

fn message(kind: &str, attrs: &[(&str, &str)]) -> String {
    let attrs: Vec<String> = attrs
        .iter()
        .map(|(k, v)| format!("{k}='{}'", tc(v)))
        .collect();
    format!("##teamcity[{kind} {}]", attrs.join(" "))
}

/// A test that passed, failed or was skipped.
fn test(
    out: &mut dyn FnMut(&str),
    name: &str,
    location: &str,
    failure: Option<&str>,
    duration: Option<Duration>,
) {
    out(&message(
        "testStarted",
        &[("name", name), ("locationHint", location)],
    ));
    if let Some(failure) = failure {
        out(&message(
            "testFailed",
            &[("name", name), ("message", failure)],
        ));
    }
    let ms = duration
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default();
    if ms.is_empty() {
        out(&message("testFinished", &[("name", name)]));
    } else {
        out(&message(
            "testFinished",
            &[("name", name), ("duration", &ms)],
        ));
    }
}

/// The folders between the collection's root and `path`, outermost first.
fn folders_of(root: &Path, path: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root) && *d != root)
        .map(Path::to_path_buf)
        .collect();
    dirs.reverse();
    dirs
}

/// Runs `plan`; `out` gets the output's lines.
pub fn run(plan: &Plan, shared: &Shared, out: &mut dyn FnMut(&str)) -> Result<Report, String> {
    let started = Instant::now();
    let collection = Collection::load(&plan.collection)
        .ok_or_else(|| format!("{} is not an HTTP collection", plan.collection.display()))?;
    let flow = exec::script_flow(&collection.root, collection.format);
    let list = requests(&collection, plan);
    let mut report = Report::default();
    let folder_name = |dir: &Path| {
        collection.entry(dir).map(Entry::name).unwrap_or_else(|| {
            dir.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
    };
    if let Some(env) = &plan.environment {
        out(&format!("Environment: {env}"));
    }
    out(&message("testSuiteStarted", &[("name", &collection.name)]));
    let mut open: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    while i < list.len() {
        if shared.cancel.is_cancelled() {
            report.stopped = true;
            break;
        }
        let (path, name) = &list[i];
        // The folder suites this request is in.
        let dirs = folders_of(&collection.root, path);
        let common = open.iter().zip(&dirs).take_while(|(a, b)| a == b).count();
        while open.len() > common {
            let dir = open.pop().unwrap_or_default();
            out(&message(
                "testSuiteFinished",
                &[("name", &folder_name(&dir))],
            ));
        }
        for dir in &dirs[common..] {
            out(&message("testSuiteStarted", &[("name", &folder_name(dir))]));
            open.push(dir.clone());
        }

        let location = format!("php_qn://{}::{name}", path.display());
        let request = match File::<Request>::open(collection.format, path) {
            Ok(file) => file.value,
            Err(e) => {
                let error = format!("Could not read the request: {e}");
                out(&format!("{name}: {error}"));
                test(out, name, &location, Some(&error), None);
                report.requests.push(RequestReport {
                    path: path.clone(),
                    name: name.clone(),
                    status: None,
                    error: Some(error),
                    skipped: false,
                    passed: false,
                    asserts: Vec::new(),
                    tests: Vec::new(),
                });
                if plan.bail {
                    break;
                }
                i += 1;
                continue;
            }
        };
        let ctx = Context::load(
            &collection,
            path,
            plan.environment.as_deref(),
            shared.secrets,
        );
        let setup = Setup {
            collection: &collection,
            environment: plan.environment.as_deref(),
            flow,
            options: shared.options.clone(),
            jar: shared.jar,
            session: shared.session,
            cancel: shared.cancel,
            open_url: shared.open_url,
            runner: true,
        };
        let execution = exec::execute(&request, path, &ctx, &setup);
        write(out, &request, name, &location, &execution);
        report.requests.push(RequestReport {
            path: path.clone(),
            name: name.clone(),
            status: execution.response.as_ref().map(|r| r.status),
            error: execution.error.clone(),
            skipped: execution.skipped,
            passed: execution.passed(),
            asserts: execution.asserts.clone(),
            tests: execution.tests.clone(),
        });
        if shared.cancel.is_cancelled() {
            report.stopped = true;
            break;
        }
        if execution.stop {
            out("Stopped by bru.runner.stopExecution()");
            report.stopped = true;
            break;
        }
        if plan.bail && !execution.skipped && !execution.passed() {
            out("Stopped at the first failure (bail)");
            report.stopped = true;
            break;
        }
        i = match &execution.next {
            Some(None) => break,
            Some(Some(next)) => match list.iter().position(|(_, n)| n == next) {
                Some(index) => index,
                None => {
                    out(&format!(
                        "setNextRequest: there is no request named \"{next}\""
                    ));
                    i + 1
                }
            },
            None => i + 1,
        };
        if i < list.len() && !plan.delay.is_zero() {
            let until = Instant::now() + plan.delay;
            while Instant::now() < until && !shared.cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(20).min(until - Instant::now()));
            }
        }
    }
    while let Some(dir) = open.pop() {
        out(&message(
            "testSuiteFinished",
            &[("name", &folder_name(&dir))],
        ));
    }
    out(&message("testSuiteFinished", &[("name", &collection.name)]));
    report.duration = started.elapsed();
    summary(out, &report);
    Ok(report)
}

/// A request's lines: what was sent and got, its logs and checks, and
/// its TeamCity messages.
fn write(out: &mut dyn FnMut(&str), request: &Request, name: &str, location: &str, e: &Execution) {
    let duration = e.response.as_ref().map(|r| r.total);
    let method = e
        .sent
        .as_ref()
        .map(|w| w.method.clone())
        .unwrap_or_else(|| request.method.clone());
    let url = e.sent.as_ref().map(|w| w.url.as_str()).unwrap_or("");
    let result = match (&e.response, &e.error) {
        _ if e.skipped => "skipped".to_string(),
        (Some(r), _) => format!("{} {} ({} ms)", r.status, r.reason, r.total.as_millis()),
        (None, Some(error)) => error.clone(),
        (None, None) => String::new(),
    };
    out(&format!("{method} {name} {url} → {result}").replace("  ", " "));
    for log in &e.logs {
        out(&format!("  [{}] {}", log.level, log.text));
    }
    for w in &e.warnings {
        out(&format!("  warning: {w}"));
    }
    for c in e.checks() {
        match &c.error {
            None if c.passed => out(&format!("  ✓ {}", c.name)),
            error => out(&format!(
                "  ✗ {}{}",
                c.name,
                error
                    .as_deref()
                    .map(|e| format!(" — {e}"))
                    .unwrap_or_default()
            )),
        }
    }
    for s in &e.script_errors {
        out(&format!("  ✗ {s}"));
    }

    if e.skipped {
        out(&message(
            "testStarted",
            &[("name", name), ("locationHint", location)],
        ));
        out(&message(
            "testIgnored",
            &[("name", name), ("message", "Skipped by a script")],
        ));
        out(&message("testFinished", &[("name", name)]));
        return;
    }
    // A pre-request script's failure is the request's error too.
    let error = e
        .error
        .as_deref()
        .filter(|_| e.sent.is_some() || e.script_errors.is_empty());
    let checks: Vec<&Check> = e.checks().collect();
    if checks.is_empty() && e.script_errors.is_empty() {
        test(out, name, location, error, duration);
        return;
    }
    out(&message("testSuiteStarted", &[("name", name)]));
    let mut duration = duration;
    if let Some(error) = error {
        test(out, "Request", location, Some(error), duration.take());
    }
    for s in &e.script_errors {
        let failure = match s.line {
            Some(line) => format!("{} (line {line})", s.message),
            None => s.message.clone(),
        };
        test(out, &s.label, location, Some(&failure), duration.take());
    }
    for c in checks {
        let failure = (!c.passed).then(|| c.error.clone().unwrap_or_else(|| "failed".into()));
        test(out, &c.name, location, failure.as_deref(), duration.take());
    }
    out(&message("testSuiteFinished", &[("name", name)]));
}

fn summary(out: &mut dyn FnMut(&str), report: &Report) {
    let skipped = report.requests.iter().filter(|r| r.skipped).count();
    let failed = report.failed();
    let passed = report.requests.len() - skipped - failed;
    let [(ap, af), (tp, tf)] = report.counts();
    out("");
    out(&format!(
        "Requests:   {passed} passed, {failed} failed, {skipped} skipped, {} total",
        report.requests.len()
    ));
    out(&format!(
        "Assertions: {ap} passed, {af} failed, {} total",
        ap + af
    ));
    out(&format!(
        "Tests:      {tp} passed, {tf} failed, {} total",
        tp + tf
    ));
    out(&format!(
        "{} in {} ms",
        if report.stopped { "Stopped" } else { "Ran" },
        report.duration.as_millis()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{create_collection, Format};
    use crate::model::*;
    use crate::ops;
    use crate::testing::TestServer;

    fn assertion(expression: &str, value: &str) -> Assertion {
        Assertion {
            expression: expression.into(),
            value: value.into(),
            enabled: true,
            ..Assertion::default()
        }
    }

    #[test]
    fn a_collection_runs_in_order_with_its_controls() {
        let server = TestServer::api();
        let dir = std::env::temp_dir().join(format!("phpide-http-runner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        let c = create_collection(&root, "Shop API", Format::Yaml).unwrap();
        let mut defaults = Defaults::default();
        defaults
            .vars_req
            .push(Variable::new("base", server.url("")));
        defaults.auth = Auth {
            mode: AuthMode::Bearer,
            bearer: Some("{{token}}".into()),
            ..Auth::default()
        };
        ops::set_collection_defaults(&c, &defaults).unwrap();
        let users = ops::create_folder(&c, &root, "Users").unwrap();
        let c = Collection::load(&root).unwrap();

        // Users/Login (first: folders run before the root's requests).
        let mut login = Request::new("Login", "POST", "{{base}}/token");
        login.auth.mode = AuthMode::None;
        login.body.mode = BodyMode::FormUrlEncoded;
        login.body.form_urlencoded = vec![
            KeyValue::new("grant_type", "client_credentials"),
            KeyValue::new("client_id", crate::testing::CLIENT_ID),
            KeyValue::new("client_secret", crate::testing::CLIENT_SECRET),
        ];
        login.script_res = "bru.setVar('token', res.body.access_token);".into();
        login.assertions.push(assertion("res.status", "eq 200"));
        let login = ops::create_request(&c, &users, login).unwrap();
        // Users/Skipped: skips itself.
        let mut skipped = Request::new("Skipped", "GET", "{{base}}/echo");
        skipped.auth.mode = AuthMode::Inherit;
        skipped.script_req = "bru.runner.skipRequest();".into();
        ops::create_request(&c, &users, skipped).unwrap();
        // Secure: uses the token; one assertion fails.
        let mut secure = Request::new("Secure", "GET", "{{base}}/secure");
        secure.auth.mode = AuthMode::Inherit;
        secure.assertions.push(assertion("res.status", "eq 200"));
        secure
            .assertions
            .push(assertion("res.body.secret", "eq other"));
        secure.tests =
            "test('has a secret', () => expect(res.body.secret).to.be.a('string'));".into();
        let secure = ops::create_request(&c, &root, secure).unwrap();
        let c = Collection::load(&root).unwrap();
        // Last: jumps back to Secure once, then ends the run.
        let mut last = Request::new("Last", "GET", "{{base}}/echo");
        last.auth.mode = AuthMode::Inherit;
        last.script_res = "if (!bru.getVar('again')) { bru.setVar('again', true); bru.runner.setNextRequest('Secure'); } else { bru.runner.setNextRequest(null); }".into();
        ops::create_request(&c, &root, last).unwrap();
        let c = Collection::load(&root).unwrap();
        // Never: after the end.
        ops::create_request(&c, &root, Request::new("Never", "GET", "{{base}}/echo")).unwrap();
        let c = Collection::load(&root).unwrap();

        let plan = Plan {
            collection: root.clone(),
            ..Plan::default()
        };
        let names: Vec<String> = requests(&c, &plan).into_iter().map(|(_, n)| n).collect();
        assert_eq!(names, ["Login", "Skipped", "Secure", "Last", "Never"]);

        let jar = Mutex::default();
        let session = Mutex::default();
        let cancel = CancelToken::new();
        let secrets = Secrets::default();
        let open = |_: &str| Err::<(), String>("no browser".into());
        let shared = Shared {
            options: Options::default(),
            jar: &jar,
            session: &session,
            secrets: &secrets,
            cancel: &cancel,
            open_url: &open,
        };
        let mut lines = Vec::new();
        let report = run(&plan, &shared, &mut |l| lines.push(l.to_string())).unwrap();
        let ran: Vec<(&str, bool, bool)> = report
            .requests
            .iter()
            .map(|r| (r.name.as_str(), r.skipped, r.passed))
            .collect();
        assert_eq!(
            ran,
            [
                ("Login", false, true),
                ("Skipped", true, true),
                ("Secure", false, false),
                ("Last", false, true),
                ("Secure", false, false),
                ("Last", false, true),
            ],
            "{}",
            lines.join("\n")
        );
        assert_eq!(report.failed(), 2);
        assert_eq!(report.counts(), [(3, 2), (2, 0)]);
        assert_eq!(
            report.requests[2].asserts[1].error.as_deref(),
            Some("expected 'the data' to equal 'other'")
        );
        assert!(
            lines.contains(&"Requests:   3 passed, 2 failed, 1 skipped, 6 total".to_string()),
            "{}",
            lines.join("\n")
        );

        // The TeamCity messages make the test tree.
        let messages: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with("##teamcity"))
            .collect();
        assert_eq!(
            messages[0].as_str(),
            "##teamcity[testSuiteStarted name='Shop API']"
        );
        assert_eq!(
            messages[1].as_str(),
            "##teamcity[testSuiteStarted name='Users']"
        );
        assert!(messages[2].starts_with("##teamcity[testSuiteStarted name='Login']"));
        assert_eq!(
            messages[3].as_str(),
            format!(
                "##teamcity[testStarted name='res.status: eq 200' locationHint='php_qn://{}::Login']",
                login.display()
            )
        );
        assert!(lines
            .iter()
            .any(|l| l.contains("testIgnored name='Skipped'")));
        assert!(lines.iter().any(|l| l
            == "##teamcity[testFailed name='res.body.secret: eq other' message='expected |'the data|' to equal |'other|'']"));
        assert!(lines
            .iter()
            .any(|l| l.contains(&format!("php_qn://{}::Secure", secure.display()))));
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.contains("testSuiteStarted"))
                .count(),
            lines
                .iter()
                .filter(|l| l.contains("testSuiteFinished"))
                .count()
        );

        // Rerun Failed: only Secure.
        let plan = Plan {
            collection: root.clone(),
            only: vec![secure.clone()],
            bail: true,
            ..Plan::default()
        };
        let report = run(&plan, &shared, &mut |_| {}).unwrap();
        assert_eq!(report.requests.len(), 1);
        assert_eq!(report.requests[0].status, Some(200));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
