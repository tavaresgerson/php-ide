//! Collection and folder runs (20.3): the requests in the order the Bruno
//! CLI runs them (the tree's, [`crate::collection::order`]), each with its
//! scripts, assertions and tests ([`crate::exec`]), sharing variables,
//! cookies and tokens; Bruno's runner controls
//! (`bru.runner.setNextRequest`, `skipRequest`, `stopExecution`), a delay
//! between requests and bail; iterations over the rows of a CSV or JSON
//! file ([`crate::run_data`], L-30) — or a number of them —, one after
//! the other or in parallel (`--parallel`); the requests chosen by their
//! tags and their folders' (`--tags`, `--exclude-tags`) or by having
//! tests (`--tests-only`).
//!
//! The run writes TeamCity service messages (the Run tool window's test
//! tree, as PHPUnit's) and readable lines: a suite per iteration (when
//! there is more than one), collection and folder, a test per request —
//! or a suite per request with a test per assertion and `test()`, each
//! with its own duration —, each at `php_qn://<request file>::<name>` so
//! the IDE opens the request from the tree. The [`Report`] it returns
//! makes Bruno's JUnit, HTML and JSON reports ([`crate::report`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::client::{CancelToken, Options};
use crate::collection::{Collection, Entry, File, Format};
use crate::cookies::CookieJar;
use crate::exec::{self, Execution, Iteration, Session, Setup};
use crate::model::{Folder, Request};
use crate::prepare::Context;
use crate::report::ReportOptions;
use crate::script::{Check, ScriptError};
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
    /// A CSV or JSON file: an iteration per row, its values as variables
    /// (Bruno's `--csv-file-path` / `--json-file-path`).
    pub data_file: Option<PathBuf>,
    /// How many times to run without a data file (`--iteration-count`);
    /// 0 is once.
    pub iterations: usize,
    /// The iterations at the same time (`--parallel`): at most
    /// [`PARALLEL`] at once.
    pub parallel: bool,
    /// Only the requests with one of these tags, their own or a folder's
    /// (`--tags`); empty = all.
    pub tags: Vec<String>,
    /// Not the requests with one of these (`--exclude-tags`).
    pub exclude_tags: Vec<String>,
    /// Only the requests with a test or an assertion (`--tests-only`).
    pub tests_only: bool,
    /// What the reports leave out and add (`--reporter-skip-*`, the
    /// details of `--sandbox developer`).
    pub reporter: ReportOptions,
}

/// How many iterations run at once with [`Plan::parallel`] (Bruno starts
/// them all; a thread each here).
pub const PARALLEL: usize = 16;

/// What every request of a run shares.
pub struct Shared<'a> {
    /// The proxy, TLS and User-Agent.
    pub options: Options,
    pub jar: &'a Mutex<CookieJar>,
    pub session: &'a Mutex<Session>,
    pub secrets: &'a Secrets,
    pub cancel: &'a CancelToken,
    /// Called from the iterations' threads too (`--parallel`).
    pub open_url: &'a (dyn Fn(&str) -> Result<(), String> + Sync),
}

/// Why a request of the run was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// `bru.runner.skipRequest()`.
    Script,
    /// An earlier request failed and the run bails.
    Bail,
    /// `bru.runner.stopExecution()` in an earlier request.
    StopExecution,
    /// The file does not read (Bruno lists such files last).
    Unreadable,
}

/// What a request sent and got, for the reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exchange {
    pub method: String,
    pub url: String,
    /// The headers really sent (Host and the defaults included).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub response: Option<Received>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Received {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    /// What the scripts and tests saw (a large body's first bytes).
    pub body: Vec<u8>,
    pub url: String,
    pub time: Duration,
    pub size: u64,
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
    /// Its iteration, from 0.
    pub iteration: usize,
    pub skip_reason: Option<SkipReason>,
    /// The whole run of the request (scripts, send, checks).
    pub duration: Duration,
    /// The request as written: its method and URL (the reports of a
    /// request that was not sent show them).
    pub method: String,
    pub url: String,
    /// The assertions as written (`res.status`, `eq 200`), in the order
    /// of `asserts`.
    pub assertions: Vec<(String, String)>,
    pub script_errors: Vec<ScriptError>,
    pub exchange: Option<Exchange>,
    /// `bru.runner.setNextRequest`.
    pub next: Option<Option<String>>,
    /// `bru.runner.stopExecution()`.
    pub stop: bool,
    /// Its place in Bruno's `results` (the order the requests ended in:
    /// with parallel iterations, not the iterations' order).
    pub order: usize,
}

impl RequestReport {
    fn new(path: &Path, name: &str, iteration: usize) -> RequestReport {
        RequestReport {
            path: path.to_path_buf(),
            name: name.to_string(),
            status: None,
            error: None,
            skipped: false,
            passed: false,
            asserts: Vec::new(),
            tests: Vec::new(),
            iteration,
            skip_reason: None,
            duration: Duration::ZERO,
            method: String::new(),
            url: String::new(),
            assertions: Vec::new(),
            script_errors: Vec::new(),
            exchange: None,
            next: None,
            stop: false,
            order: 0,
        }
    }

    /// A request the run did not get to (bail, stopExecution).
    fn placeholder(
        format: Format,
        (path, name): &(PathBuf, String),
        iteration: usize,
        reason: SkipReason,
    ) -> Self {
        let request = File::<Request>::open(format, path)
            .map(|f| f.value)
            .unwrap_or_default();
        RequestReport {
            skipped: true,
            passed: true,
            skip_reason: Some(reason),
            method: request.method.to_uppercase(),
            url: request.url,
            ..RequestReport::new(path, name, iteration)
        }
    }
}

/// How the run went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Every iteration's, in order.
    pub requests: Vec<RequestReport>,
    /// Stopped by the user (or the run's controls) before the end.
    pub stopped: bool,
    pub duration: Duration,
    /// How many iterations the run was to make.
    pub iterations: usize,
    /// The collection, the environment, and when the run ended (for the
    /// reports).
    pub collection: PathBuf,
    pub environment: Option<String>,
    pub finished: Option<std::time::SystemTime>,
    /// The plan's [`Plan::reporter`].
    pub options: ReportOptions,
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
/// first, each by Bruno's order); files that do not read are not in it
/// (see [`unreadable`]).
pub fn requests(collection: &Collection, plan: &Plan) -> Vec<(PathBuf, String)> {
    fn walk(entries: &[Entry], out: &mut Vec<(PathBuf, String)>) {
        for entry in entries {
            match entry {
                Entry::Folder { children, .. } => walk(children, out),
                Entry::Request { path, name, .. } => out.push((path.clone(), name.clone())),
                Entry::Broken { .. } => {}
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
    let by_tags = !plan.tags.is_empty() || !plan.exclude_tags.is_empty();
    if plan.tests_only || by_tags {
        let mut folders = HashMap::new();
        out.retain(|(path, _)| {
            let Ok(request) = File::<Request>::open(collection.format, path).map(|f| f.value)
            else {
                return true;
            };
            if plan.tests_only && !has_tests(&request) {
                return false;
            }
            !by_tags || {
                let tags = effective_tags(collection, path, &request.tags, &mut folders);
                tags_included(&tags, &plan.tags, &plan.exclude_tags)
            }
        })
    }
    out
}

/// `normalizeTags`: trimmed, no empty ones, each once.
fn normalize_tags<'a>(tags: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if !tag.is_empty() && !out.iter().any(|t| t == tag) {
            out.push(tag.to_string());
        }
    }
    out
}

/// A request's tags and those of the folders it is in (`getEffectiveTags`).
fn effective_tags(
    collection: &Collection,
    path: &Path,
    own: &[String],
    folders: &mut HashMap<PathBuf, Vec<String>>,
) -> Vec<String> {
    let mut tags = normalize_tags(own);
    for dir in folders_of(&collection.root, path).iter().rev() {
        let folder_tags = folders.entry(dir.clone()).or_insert_with(|| {
            let file = dir.join(collection.format.folder_file());
            File::<Folder>::open(collection.format, &file)
                .map(|f| normalize_tags(&f.value.tags))
                .unwrap_or_default()
        });
        for tag in folder_tags.iter() {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    tags
}

/// `isRequestTagsIncluded`.
fn tags_included(tags: &[String], include: &[String], exclude: &[String]) -> bool {
    let included = include.is_empty() || tags.iter().any(|t| include.contains(t));
    let excluded = tags.iter().any(|t| exclude.contains(t));
    included && !excluded
}

/// A request `--tests-only` runs: with an enabled assertion, or a
/// `test(` in its tests or scripts.
fn has_tests(request: &Request) -> bool {
    request.assertions.iter().any(|a| a.enabled)
        || [&request.tests, &request.script_req, &request.script_res]
            .into_iter()
            .any(|s| has_executable_test(s))
}

/// Bruno's `hasExecutableTestInScript`: a `test(` that is not a method
/// call, once comments and strings are out (the same regular
/// expressions, one after the other).
pub fn has_executable_test(script: &str) -> bool {
    let line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    // `//.*$` (multiline): to the end of the line.
    let mut text = String::with_capacity(script.len());
    let mut rest = script;
    while let Some(at) = rest.find("//") {
        text.push_str(&rest[..at]);
        let after = &rest[at..];
        let end = after.find(line_end).unwrap_or(after.len());
        rest = &after[end..];
    }
    text.push_str(rest);
    // `/\*[\s\S]*?\*/`.
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("/*") {
        match rest[at + 2..].find("*/") {
            Some(close) => {
                out.push_str(&rest[..at]);
                rest = &rest[at + 2 + close + 2..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    // `"(?:[^"\\]|\\.)*"` and the same for `'` and `` ` ``.
    for quote in ['"', '\'', '`'] {
        let chars: Vec<char> = out.chars().collect();
        let mut next = String::with_capacity(out.len());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == quote {
                let mut j = i + 1;
                let close = loop {
                    match chars.get(j) {
                        None => break None,
                        Some(c) if *c == quote => break Some(j),
                        Some('\\') => match chars.get(j + 1) {
                            Some(c) if !line_end(*c) => j += 2,
                            _ => break None,
                        },
                        Some(_) => j += 1,
                    }
                };
                if let Some(j) = close {
                    next.push(quote);
                    next.push(quote);
                    i = j + 1;
                    continue;
                }
            }
            next.push(chars[i]);
            i += 1;
        }
        out = next;
    }
    let mut from = 0;
    while let Some(at) = out[from..].find("test").map(|a| a + from) {
        let call = out[at + 4..].trim_start().starts_with('(');
        if call && !out[..at].ends_with('.') {
            return true;
        }
        from = at + 1;
    }
    false
}

/// The files of `plan` that do not read, and why: Bruno reports them as
/// skipped at the end of each iteration.
pub fn unreadable(collection: &Collection, plan: &Plan) -> Vec<(PathBuf, String)> {
    fn walk(entries: &[Entry], out: &mut Vec<(PathBuf, String)>) {
        for entry in entries {
            match entry {
                Entry::Folder { children, .. } => walk(children, out),
                Entry::Broken { path, error } => out.push((path.clone(), error.clone())),
                Entry::Request { .. } => {}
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
    match duration {
        Some(d) => out(&message(
            "testFinished",
            &[("name", name), ("duration", &d.as_millis().to_string())],
        )),
        None => out(&message("testFinished", &[("name", name)])),
    }
}

/// A test that did not run.
fn ignored(out: &mut dyn FnMut(&str), name: &str, location: &str, why: &str) {
    out(&message(
        "testStarted",
        &[("name", name), ("locationHint", location)],
    ));
    out(&message("testIgnored", &[("name", name), ("message", why)]));
    out(&message("testFinished", &[("name", name)]));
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

/// The test tree's open suites: the folders of the request run last.
struct Suites<'a> {
    open: Vec<PathBuf>,
    collection: &'a Collection,
}

impl Suites<'_> {
    fn name(&self, dir: &Path) -> String {
        self.collection
            .entry(dir)
            .map(Entry::name)
            .unwrap_or_else(|| {
                dir.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
    }

    /// Opens and closes folder suites for a request at `path`.
    fn enter(&mut self, out: &mut dyn FnMut(&str), path: &Path) {
        let dirs = folders_of(&self.collection.root, path);
        let common = self
            .open
            .iter()
            .zip(&dirs)
            .take_while(|(a, b)| a == b)
            .count();
        while self.open.len() > common {
            let dir = self.open.pop().unwrap_or_default();
            out(&message("testSuiteFinished", &[("name", &self.name(&dir))]));
        }
        for dir in &dirs[common..] {
            out(&message("testSuiteStarted", &[("name", &self.name(dir))]));
            self.open.push(dir.clone());
        }
    }

    fn close(&mut self, out: &mut dyn FnMut(&str)) {
        while let Some(dir) = self.open.pop() {
            out(&message("testSuiteFinished", &[("name", &self.name(&dir))]));
        }
    }
}

/// The iterations of `plan`: its data file's rows, or `iterations` empty
/// ones.
fn iterations(plan: &Plan) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
    match &plan.data_file {
        Some(file) => {
            let file = if file.is_absolute() {
                file.clone()
            } else {
                plan.collection.join(file)
            };
            let rows = crate::run_data::read(&file)?;
            if rows.is_empty() {
                return Err(format!("The data file {} has no rows", file.display()));
            }
            Ok(rows)
        }
        None => Ok(vec![serde_json::Map::new(); plan.iterations.max(1)]),
    }
}

/// What the iterations of a run share (those run in parallel too).
struct Runner<'a> {
    plan: &'a Plan,
    shared: &'a Shared<'a>,
    collection: &'a Collection,
    flow: exec::Flow,
    list: &'a [(PathBuf, String)],
    broken: &'a [(PathBuf, String)],
    total: usize,
    many: bool,
    /// What halted the run (bail, stopExecution): the first one.
    halt: Mutex<Option<SkipReason>>,
    /// The next place in Bruno's `results`.
    order: AtomicUsize,
}

/// An iteration's requests, and whether it stopped before the end.
struct Outcome {
    requests: Vec<RequestReport>,
    stopped: bool,
}

impl Runner<'_> {
    fn halted(&self) -> Option<SkipReason> {
        self.halt.lock().ok().and_then(|h| *h)
    }

    fn halt(&self, reason: SkipReason) {
        if let Ok(mut h) = self.halt.lock() {
            h.get_or_insert(reason);
        }
    }

    fn push(&self, requests: &mut Vec<RequestReport>, mut r: RequestReport) {
        r.order = self.order.fetch_add(1, Ordering::SeqCst);
        requests.push(r);
    }

    /// Placeholders for the requests an iteration will not get to.
    fn skip(
        &self,
        requests: &mut Vec<RequestReport>,
        rest: &[(PathBuf, String)],
        iteration: usize,
        reason: SkipReason,
    ) {
        for item in rest {
            let r = RequestReport::placeholder(self.collection.format, item, iteration, reason);
            self.push(requests, r);
        }
    }

    /// Runs iteration `index`; `cancel` stops its request in flight.
    fn iteration(
        &self,
        index: usize,
        data: serde_json::Map<String, serde_json::Value>,
        cancel: &CancelToken,
        out: &mut dyn FnMut(&str),
    ) -> Outcome {
        let (plan, shared, collection, list) = (self.plan, self.shared, self.collection, self.list);
        let mut requests = Vec::new();
        let mut stopped = false;
        let iteration_name = format!("Iteration {}", index + 1);
        if self.many {
            out("");
            out(&format!("{iteration_name}{}", describe(&data)));
            out(&message("testSuiteStarted", &[("name", &iteration_name)]));
        }
        let iteration = Mutex::new(Iteration {
            index,
            total: self.total,
            data,
        });
        let mut suites = Suites {
            open: Vec::new(),
            collection,
        };
        let mut i = 0;
        let mut jumps = 0;
        while i < list.len() {
            if shared.cancel.is_cancelled() {
                stopped = true;
                break;
            }
            // Another iteration halted the run (in parallel).
            if let Some(reason) = self.halted() {
                self.skip(&mut requests, &list[i..], index, reason);
                stopped = true;
                break;
            }
            let (path, name) = &list[i];
            suites.enter(out, path);
            let location = format!("php_qn://{}::{name}", path.display());
            let request = match File::<Request>::open(collection.format, path) {
                Ok(file) => file.value,
                Err(e) => {
                    // Changed since the collection was read.
                    let error = format!("Could not read the request: {e}");
                    out(&format!("{name}: {error}"));
                    test(out, name, &location, Some(&error), None);
                    let mut r = RequestReport::new(path, name, index);
                    r.error = Some(error);
                    self.push(&mut requests, r);
                    if plan.bail {
                        self.halt(SkipReason::Bail);
                        self.skip(&mut requests, &list[i + 1..], index, SkipReason::Bail);
                        stopped = true;
                        break;
                    }
                    i += 1;
                    continue;
                }
            };
            let ctx = Context::load(
                collection,
                path,
                plan.environment.as_deref(),
                shared.secrets,
            );
            let setup = Setup {
                collection,
                environment: plan.environment.as_deref(),
                flow: self.flow,
                options: shared.options.clone(),
                jar: shared.jar,
                session: shared.session,
                cancel,
                open_url: shared.open_url,
                runner: true,
                iteration: Some(&iteration),
            };
            let request_started = Instant::now();
            let execution = exec::execute(&request, path, &ctx, &setup);
            let duration = request_started.elapsed();
            write(out, &request, name, &location, &execution);
            let r = request_report(path, name, index, &request, execution, duration);
            let (next, stop, failed) = (r.next.clone(), r.stop, !r.skipped && !r.passed);
            self.push(&mut requests, r);
            if shared.cancel.is_cancelled() {
                stopped = true;
                break;
            }
            if stop {
                out("Stopped by bru.runner.stopExecution()");
                self.halt(SkipReason::StopExecution);
                self.skip(
                    &mut requests,
                    &list[i + 1..],
                    index,
                    SkipReason::StopExecution,
                );
                stopped = true;
                break;
            }
            if plan.bail && failed {
                out("Stopped at the first failure (bail)");
                self.halt(SkipReason::Bail);
                self.skip(&mut requests, &list[i + 1..], index, SkipReason::Bail);
                stopped = true;
                break;
            }
            i = match &next {
                Some(None) => break,
                Some(Some(next)) => {
                    jumps += 1;
                    if jumps > 10_000 {
                        out("setNextRequest: too many jumps, possible infinite loop");
                        stopped = true;
                        break;
                    }
                    match list.iter().position(|(_, n)| n == next) {
                        Some(index) => index,
                        None => {
                            out(&format!(
                                "setNextRequest: there is no request named \"{next}\""
                            ));
                            i + 1
                        }
                    }
                }
                None => i + 1,
            };
            if i < list.len() && !plan.delay.is_zero() {
                let until = Instant::now() + plan.delay;
                while Instant::now() < until && !shared.cancel.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(20).min(until - Instant::now()));
                }
            }
        }
        // Files that do not read: skipped, at the end of each iteration.
        for (path, error) in self.broken {
            suites.enter(out, path);
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let location = format!("php_qn://{}::{name}", path.display());
            out(&format!("{name}: skipped, the file does not read: {error}"));
            ignored(
                out,
                &name,
                &location,
                &format!("The file does not read: {error}"),
            );
            let mut r = RequestReport::new(path, &name, index);
            r.skipped = true;
            r.passed = true;
            r.skip_reason = Some(SkipReason::Unreadable);
            r.error = Some(error.clone());
            self.push(&mut requests, r);
        }
        suites.close(out);
        if self.many {
            out(&message("testSuiteFinished", &[("name", &iteration_name)]));
        }
        Outcome { requests, stopped }
    }

    /// The iterations one after the other: after one halted by bail,
    /// the others' requests are listed as skipped; after
    /// stopExecution, the run ends.
    fn sequential(
        &self,
        rows: Vec<serde_json::Map<String, serde_json::Value>>,
        report: &mut Report,
        out: &mut dyn FnMut(&str),
    ) {
        for (index, data) in rows.into_iter().enumerate() {
            match self.halted() {
                Some(SkipReason::Bail) => {
                    // Bruno lists the iterations bail did not get to.
                    self.skip(&mut report.requests, self.list, index, SkipReason::Bail);
                    continue;
                }
                Some(_) => break,
                None => {}
            }
            if self.shared.cancel.is_cancelled() {
                report.stopped = true;
                break;
            }
            let outcome = self.iteration(index, data, self.shared.cancel, out);
            report.requests.extend(outcome.requests);
            if outcome.stopped {
                report.stopped = true;
                if self.halted().is_none() {
                    break;
                }
            }
        }
    }

    /// The iterations at the same time (`--parallel`), [`PARALLEL`] at
    /// most: each one's lines come out when it ends; a halt (bail,
    /// stopExecution) stops the others' requests in flight, and they
    /// list the rest as skipped.
    fn parallel(
        &self,
        rows: Vec<serde_json::Map<String, serde_json::Value>>,
        report: &mut Report,
        out: &mut dyn FnMut(&str),
    ) {
        out(&format!(
            "Executing {} iterations in parallel{}",
            rows.len(),
            if self.plan.bail {
                " (bail: the first failure halts the whole run)"
            } else {
                ""
            }
        ));
        let workers = rows.len().min(PARALLEL);
        let tokens: Vec<CancelToken> = (0..workers).map(|_| CancelToken::new()).collect();
        let next = AtomicUsize::new(0);
        // The MFA prompt of the run's thread asks for the iterations too
        // (one question per role and device: the others wait for it).
        let mfa = crate::aws::mfa_prompt();
        let mut outcomes: Vec<Option<Outcome>> = (0..rows.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel::<(usize, Vec<String>, Outcome)>();
            for token in &tokens {
                let (tx, next, rows, mfa) = (tx.clone(), &next, &rows, mfa.clone());
                scope.spawn(move || {
                    let work = || loop {
                        let index = next.fetch_add(1, Ordering::SeqCst);
                        let Some(data) = rows.get(index) else {
                            break;
                        };
                        let mut lines = Vec::new();
                        let outcome = self.iteration(index, data.clone(), token, &mut |line| {
                            lines.push(line.to_string());
                        });
                        if tx.send((index, lines, outcome)).is_err() {
                            break;
                        }
                    };
                    match mfa {
                        Some(prompt) => crate::aws::with_mfa_prompt(prompt, work),
                        None => work(),
                    }
                });
            }
            drop(tx);
            loop {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok((index, lines, outcome)) => {
                        for line in &lines {
                            out(line);
                        }
                        outcomes[index] = Some(outcome);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
                if self.shared.cancel.is_cancelled() || self.halted().is_some() {
                    for token in &tokens {
                        token.cancel();
                    }
                }
            }
        });
        for outcome in outcomes.into_iter().flatten() {
            report.stopped |= outcome.stopped;
            report.requests.extend(outcome.requests);
        }
    }
}

/// Runs `plan`; `out` gets the output's lines.
pub fn run(plan: &Plan, shared: &Shared, out: &mut dyn FnMut(&str)) -> Result<Report, String> {
    let started = Instant::now();
    let collection = Collection::load(&plan.collection)
        .ok_or_else(|| format!("{} is not an HTTP collection", plan.collection.display()))?;
    let rows = iterations(plan)?;
    let list = requests(&collection, plan);
    let broken = unreadable(&collection, plan);
    let total = rows.len();
    let mut report = Report {
        iterations: total,
        collection: collection.root.clone(),
        environment: plan.environment.clone(),
        options: plan.reporter.clone(),
        ..Report::default()
    };
    if let Some(env) = &plan.environment {
        out(&format!("Environment: {env}"));
    }
    if let Some(file) = &plan.data_file {
        out(&format!(
            "Data file: {} ({total} iterations)",
            file.display()
        ));
    }
    let runner = Runner {
        plan,
        shared,
        collection: &collection,
        flow: exec::script_flow(&collection.root, collection.format),
        list: &list,
        broken: &broken,
        total,
        many: total > 1 || plan.data_file.is_some(),
        halt: Mutex::new(None),
        order: AtomicUsize::new(0),
    };
    out(&message("testSuiteStarted", &[("name", &collection.name)]));
    if plan.parallel && total > 1 {
        runner.parallel(rows, &mut report, out);
    } else {
        runner.sequential(rows, &mut report, out);
    }
    out(&message("testSuiteFinished", &[("name", &collection.name)]));
    report.duration = started.elapsed();
    report.finished = Some(std::time::SystemTime::now());
    summary(out, &report);
    Ok(report)
}

/// ` — user=ana, age=30`: an iteration's data on its heading line.
fn describe(data: &serde_json::Map<String, serde_json::Value>) -> String {
    if data.is_empty() {
        return String::new();
    }
    let values: Vec<String> = data
        .iter()
        .map(|(k, v)| format!("{k}={}", exec::var_text(v)))
        .collect();
    format!(" — {}", values.join(", "))
}

fn request_report(
    path: &Path,
    name: &str,
    iteration: usize,
    request: &Request,
    e: Execution,
    duration: Duration,
) -> RequestReport {
    let passed = e.passed();
    let exchange = e.sent.map(|sent| {
        let response = e.response.as_ref();
        Exchange {
            method: sent.method.clone(),
            url: sent.url.clone(),
            headers: match response {
                Some(r) if !r.sent_headers.is_empty() => r
                    .sent_headers
                    .iter()
                    .filter(|(n, _)| !n.starts_with(':'))
                    .cloned()
                    .collect(),
                _ => sent.headers.clone(),
            },
            body: sent.body,
            response: response.map(|r| Received {
                status: r.status,
                reason: r.reason.clone(),
                headers: r.headers.clone(),
                body: r.body.clone(),
                url: r.url.clone(),
                time: r.total,
                size: r.body_size(),
            }),
        }
    });
    RequestReport {
        path: path.to_path_buf(),
        name: name.to_string(),
        status: e.response.as_ref().map(|r| r.status),
        error: e.error,
        skipped: e.skipped,
        passed,
        asserts: e.asserts,
        tests: e.tests,
        iteration,
        skip_reason: e.skipped.then_some(SkipReason::Script),
        duration,
        method: request.method.to_uppercase(),
        url: request.url.clone(),
        assertions: request
            .assertions
            .iter()
            .filter(|a| a.enabled && !a.expression.trim().is_empty())
            .map(|a| (a.expression.trim().to_string(), a.value.clone()))
            .collect(),
        script_errors: e.script_errors,
        exchange,
        next: e.next,
        stop: e.stop,
        order: 0,
    }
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
    let ms = |c: &Check| {
        c.duration
            .map(|d| format!(" ({:.1} ms)", d.as_secs_f64() * 1000.0))
            .unwrap_or_default()
    };
    for c in e.checks() {
        match &c.error {
            None if c.passed => out(&format!("  ✓ {}{}", c.name, ms(c))),
            error => out(&format!(
                "  ✗ {}{}{}",
                c.name,
                error
                    .as_deref()
                    .map(|e| format!(" — {e}"))
                    .unwrap_or_default(),
                ms(c)
            )),
        }
    }
    for s in &e.script_errors {
        out(&format!("  ✗ {s}"));
    }

    if e.skipped {
        ignored(out, name, location, "Skipped by a script");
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
    // The request's own time goes to "Request" when it failed; each
    // assertion and test has its own (L-30).
    if let Some(error) = error {
        test(out, "Request", location, Some(error), duration);
    }
    for s in &e.script_errors {
        let failure = match s.line {
            Some(line) => format!("{} (line {line})", s.message),
            None => s.message.clone(),
        };
        test(out, &s.label, location, Some(&failure), None);
    }
    for c in checks {
        let failure = (!c.passed).then(|| c.error.clone().unwrap_or_else(|| "failed".into()));
        test(
            out,
            &c.name,
            location,
            failure.as_deref(),
            Some(c.duration.unwrap_or_default()),
        );
    }
    out(&message("testSuiteFinished", &[("name", name)]));
}

fn summary(out: &mut dyn FnMut(&str), report: &Report) {
    let skipped = report.requests.iter().filter(|r| r.skipped).count();
    let failed = report.failed();
    let passed = report.requests.len() - skipped - failed;
    let [(ap, af), (tp, tf)] = report.counts();
    out("");
    if report.iterations > 1 {
        out(&format!("Iterations: {}", report.iterations));
    }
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

    #[test]
    fn tests_only_finds_tests_as_bruno_does() {
        for (script, has) in [
            ("test('a', () => {})", true),
            ("  test ('a', fn)", true),
            ("x.test('a')", false),
            ("// test('a')", false),
            ("/* test('a') */", false),
            ("/* test('a')", true),
            (
                "const s = \"test()\"; const t = 'test('; const u = `test()`;",
                false,
            ),
            ("const a = \"// x\"; test('b', f)", false),
            ("contest(1)", true),
            ("testing()", false),
            ("", false),
        ] {
            assert_eq!(has_executable_test(script), has, "{script}");
        }
        assert!(tags_included(&["a".into()], &[], &[]));
        assert!(tags_included(&["a".into()], &["a".into(), "b".into()], &[]));
        assert!(!tags_included(&[], &["a".into()], &[]));
        assert!(!tags_included(
            &["a".into(), "c".into()],
            &[],
            &["c".into()]
        ));
        assert_eq!(
            normalize_tags(&[" a ".to_string(), "".into(), "a".into(), "b".into()]),
            ["a", "b"]
        );
    }

    #[test]
    fn folder_tags_are_read_and_written() {
        for format in [Format::Bru, Format::Yaml] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join(format.folder_file());
            let folder = Folder {
                name: "F".into(),
                seq: Some(2),
                tags: vec!["smoke".into(), "api".into()],
                ..Folder::default()
            };
            File::new(format, folder.clone()).save(&file).unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("smoke"), "{format:?}: {text}");
            assert_eq!(File::<Folder>::open(format, &file).unwrap().value, folder);
        }
    }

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

    #[test]
    fn require_of_npm_and_node_modules_in_a_collection_run() {
        let server = TestServer::api();
        let dir =
            std::env::temp_dir().join(format!("phpide-http-runner-req-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        let c = create_collection(&root, "Require API", Format::Bru).unwrap();
        let write = |path: &Path, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            &root.join("node_modules/left-pad/package.json"),
            "{\"name\": \"left-pad\", \"main\": \"index.js\"}",
        );
        write(
            &root.join("node_modules/left-pad/index.js"),
            "module.exports = (s, n, c) => String(s).padStart(n, c);",
        );
        write(
            &root.join("lib/helpers.js"),
            "const pad = require('left-pad'); module.exports = { three: (s) => pad(s, 3, '.') };",
        );
        let mut r = Request::new("Echo", "GET", server.url("/echo?n={{n}}"));
        r.query = vec![KeyValue::new("n", "{{n}}")];
        r.script_req =
            "const pad = require('left-pad'); bru.setVar('padded', pad(bru.runner.iterationData.get('n'), 3, '0'));"
                .into();
        r.tests = [
            "const helpers = require('./lib/helpers');",
            "const path = require('node:path');",
            "test('npm', () => expect(res.body.query.n.padStart(3, '0')).to.equal(bru.getVar('padded')));",
            "test('local', () => expect(helpers.three('a')).to.equal('..a'));",
            "test('node', () => expect(path.basename('/x/y.js')).to.equal('y.js'));",
            "test('fails', () => expect(require('left-pad')('1', 2, '0')).to.equal('1'));",
        ]
        .join("\n");
        ops::create_request(&c, &root, r).unwrap();
        std::fs::write(dir.join("data.csv"), "n\n7\n42\n").unwrap();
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
        for parallel in [false, true] {
            let plan = Plan {
                collection: root.clone(),
                data_file: Some(dir.join("data.csv")),
                parallel,
                reporter: ReportOptions {
                    failure_details: true,
                    ..ReportOptions::default()
                },
                ..Plan::default()
            };
            let mut lines = Vec::new();
            let report = run(&plan, &shared, &mut |l| lines.push(l.to_string())).unwrap();
            let text = lines.join("\n");
            assert_eq!(report.requests.len(), 2, "{text}");
            for r in &report.requests {
                assert!(r.script_errors.is_empty(), "{:?}\n{text}", r.script_errors);
                let tests: Vec<(&str, bool)> = r
                    .tests
                    .iter()
                    .map(|c| (c.name.as_str(), c.passed))
                    .collect();
                assert_eq!(
                    tests,
                    [
                        ("fails", false),
                        ("npm", true),
                        ("local", true),
                        ("node", true)
                    ],
                    "parallel {parallel}: {text}"
                );
            }
            // The developer sandbox's details in the report.
            let json: serde_json::Value =
                serde_json::from_str(&crate::report::json_report(&report)).unwrap();
            let failed = &json[1]["results"][0]["testResults"][0];
            assert_eq!(
                (&failed["actual"], &failed["expected"], &failed["errorName"]),
                (
                    &serde_json::json!("01"),
                    &serde_json::json!("1"),
                    &serde_json::json!("AssertionError")
                ),
                "{failed}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_iterations_ask_one_mfa_code_and_all_sign() {
        use crate::testing::auth::{AWS_ACCESS_KEY, AWS_SECRET_KEY};
        use std::sync::Arc;
        // STS: AssumeRole with the device's code (slow, so the iterations
        // meet while it is asked).
        let codes = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = codes.clone();
        let sts = TestServer::start(move |req| {
            let form = req.form();
            let f = |k: &str| {
                form.iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            seen.lock().unwrap().push(f("TokenCode"));
            if f("SerialNumber") != "arn:aws:iam::1:mfa/parallel" || f("TokenCode") != "123456" {
                return crate::testing::Reply::text(403, "<Error><Message>no</Message></Error>");
            }
            crate::testing::Reply::text(
                200,
                &format!(
                    "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>{AWS_ACCESS_KEY}</AccessKeyId><SecretAccessKey>{AWS_SECRET_KEY}</SecretAccessKey><SessionToken>parallel-session</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"
                ),
            )
        });
        let server = TestServer::api();
        let dir =
            std::env::temp_dir().join(format!("phpide-http-runner-mfa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // No role_session_name: the generated one changes, the keys are
        // the same role's.
        std::fs::write(
            dir.join("aws-config"),
            "[profile par-source]\naws_access_key_id = AKIDPARALLEL\naws_secret_access_key = parallel-secret\n\n\
             [profile par-mfa]\nrole_arn = arn:aws:iam::1:role/Parallel\nsource_profile = par-source\nmfa_serial = arn:aws:iam::1:mfa/parallel\n",
        )
        .unwrap();
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::aws::override_profiles(None);
            }
        }
        crate::aws::override_profiles(Some(crate::aws::Profiles {
            credentials: None,
            config: Some(dir.join("aws-config")),
            sso_cache: None,
            sts_endpoint: Some(sts.url("")),
            sso_endpoint: None,
            oidc_endpoint: None,
            environment: Some(Default::default()),
        }));
        let _restore = Restore;
        let root = dir.join("api");
        let c = create_collection(&root, "MFA API", Format::Yaml).unwrap();
        let mut r = Request::new("Signed", "GET", server.url("/auth/aws/mfa?n={{n}}"));
        r.auth = Auth {
            mode: AuthMode::AwsV4,
            awsv4: Some(AwsV4 {
                service: "s3".into(),
                region: "eu-west-1".into(),
                profile_name: "par-mfa".into(),
                ..AwsV4::default()
            }),
            ..Auth::default()
        };
        r.assertions.push(assertion("res.status", "eq 200"));
        ops::create_request(&c, &root, r).unwrap();
        std::fs::write(dir.join("rows.csv"), "n\n1\n2\n3\n4\n5\n6\n").unwrap();

        // The dialog: slow to answer, counting its questions.
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let prompt: Arc<crate::aws::MfaPrompt> = {
            let asked = asked.clone();
            Arc::new(move |text: &str| {
                asked.lock().unwrap().push(text.to_string());
                std::thread::sleep(Duration::from_millis(300));
                Some("123456".to_string())
            })
        };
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
        let plan = Plan {
            collection: root.clone(),
            data_file: Some(dir.join("rows.csv")),
            parallel: true,
            ..Plan::default()
        };
        let mut lines = Vec::new();
        let report = crate::aws::with_mfa_prompt(prompt, || {
            run(&plan, &shared, &mut |l| lines.push(l.to_string())).unwrap()
        });
        let text = lines.join("\n");
        // One question, one code to STS, every iteration signed.
        assert_eq!(asked.lock().unwrap().len(), 1, "{text}");
        assert!(asked.lock().unwrap()[0].contains("arn:aws:iam::1:mfa/parallel"));
        assert_eq!(codes.lock().unwrap().clone(), ["123456"], "{text}");
        assert_eq!(report.requests.len(), 6);
        for r in &report.requests {
            assert_eq!(r.status, Some(200), "{:?}\n{text}", r.error);
            assert!(r.passed, "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn iterations_unreadable_files_and_durations() {
        let server = TestServer::api();
        let dir =
            std::env::temp_dir().join(format!("phpide-http-runner-it-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        let c = create_collection(&root, "Data API", Format::Bru).unwrap();
        let mut echo = Request::new("Echo", "GET", server.url("/echo?n={{n}}"));
        echo.query = vec![KeyValue::new("n", "{{n}}")];
        echo.assertions
            .push(assertion("res.body.query.n", "eq {{n}}"));
        echo.tests = "test('index', () => { bru.runner.iterationData.set('seen', true); expect(bru.runner.totalIterations).to.equal(2); });".into();
        ops::create_request(&c, &root, echo).unwrap();
        let c = Collection::load(&root).unwrap();
        let mut second = Request::new("Second", "GET", server.url("/echo"));
        second.tests = "test('kept for the iteration', () => expect(bru.runner.iterationData.get('seen')).to.equal(true));".into();
        ops::create_request(&c, &root, second).unwrap();
        std::fs::write(root.join("broken.bru"), "meta {").unwrap();
        std::fs::write(
            dir.join("data.json"),
            "[{\"n\": \"one\"}, {\"n\": \"two\"}]",
        )
        .unwrap();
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
        let plan = Plan {
            collection: root.clone(),
            data_file: Some(dir.join("data.json")),
            ..Plan::default()
        };
        let mut lines = Vec::new();
        let report = run(&plan, &shared, &mut |l| lines.push(l.to_string())).unwrap();
        let text = lines.join("\n");
        let ran: Vec<(usize, &str, bool, Option<SkipReason>)> = report
            .requests
            .iter()
            .map(|r| (r.iteration, r.name.as_str(), r.passed, r.skip_reason))
            .collect();
        assert_eq!(
            ran,
            [
                (0, "Echo", true, None),
                (0, "Second", true, None),
                (0, "broken.bru", true, Some(SkipReason::Unreadable)),
                (1, "Echo", true, None),
                (1, "Second", true, None),
                (1, "broken.bru", true, Some(SkipReason::Unreadable)),
            ],
            "{text}"
        );
        // The data's values are the iteration's variables.
        let sent = |i: usize| report.requests[i].exchange.as_ref().unwrap().url.clone();
        assert!(sent(0).ends_with("/echo?n=one"), "{}", sent(0));
        assert!(sent(3).ends_with("/echo?n=two"), "{}", sent(3));
        // A suite per iteration; the unreadable file is ignored; each
        // assertion and test has its own duration.
        assert!(
            text.contains("##teamcity[testSuiteStarted name='Iteration 2']"),
            "{text}"
        );
        assert!(text.contains("Iteration 1 — n=one"), "{text}");
        assert!(text.contains("testIgnored name='broken.bru'"), "{text}");
        assert!(
            lines.iter().any(|l| l.starts_with(
                "##teamcity[testFinished name='res.body.query.n: eq {{n}}' duration="
            )),
            "{text}"
        );
        assert!(report.requests[0].asserts[0].duration.is_some());
        assert!(text.contains("Iterations: 2"), "{text}");
        // A number of iterations without a data file.
        let plan = Plan {
            collection: root.clone(),
            iterations: 3,
            only: vec![root.join("Second.bru")],
            ..Plan::default()
        };
        let report = run(&plan, &shared, &mut |_| {}).unwrap();
        assert_eq!(report.requests.len(), 3);
        // Second's test fails without the first request's iterationData.
        assert!(report.requests.iter().all(|r| !r.passed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
