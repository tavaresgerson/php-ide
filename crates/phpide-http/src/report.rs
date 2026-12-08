//! A collection run's reports in the Bruno CLI's formats (L-30): JSON
//! (`--reporter-json`: the iterations, each with its results and
//! summary), JUnit XML (`--reporter-junit`: a suite per request, a test
//! case per assertion and test) and HTML (`--reporter-html`: Bruno's run
//! dashboard, `report_template.html`, from Bruno 4.4 — MIT — with the
//! results in it). What they leave out (`--reporter-skip-all-headers`,
//! `--reporter-skip-headers`, `--reporter-skip-request-body`,
//! `--reporter-skip-response-body`) and the failed tests' details of
//! `--sandbox developer` ([`ReportOptions`]).

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::collection::Format;
use crate::runner::{Report, RequestReport, SkipReason};
use crate::script::{Check, Stage};

const HTML_TEMPLATE: &str = include_str!("report_template.html");

/// What the reports leave out and add.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReportOptions {
    /// `--reporter-skip-all-headers`.
    pub skip_all_headers: bool,
    /// `--reporter-skip-headers`: these, whatever their case.
    pub skip_headers: Vec<String>,
    /// `--reporter-skip-request-body` (`--reporter-skip-body`: both).
    pub skip_request_body: bool,
    /// `--reporter-skip-response-body`.
    pub skip_response_body: bool,
    /// A failed test's `actual`, `expected`, `stack` and `errorName`, as
    /// Bruno's developer sandbox (`--sandbox developer`) reports them. The
    /// scripts run the same either way (with `require` of npm packages and
    /// Node's modules, L-29): only the report changes.
    pub failure_details: bool,
}

impl ReportOptions {
    fn skips(&self) -> bool {
        self.skip_all_headers
            || !self.skip_headers.is_empty()
            || self.skip_request_body
            || self.skip_response_body
    }
}

/// `sanitizeResultsForReporter`, on one result.
fn sanitize(v: &mut Value, o: &ReportOptions) {
    if o.skip_all_headers {
        v["request"]["headers"] = json!({});
        v["response"]["headers"] = json!({});
    }
    if !o.skip_headers.is_empty() {
        for side in ["request", "response"] {
            if let Some(Value::Object(headers)) = v[side].get_mut("headers") {
                headers.retain(|name, _| {
                    !o.skip_headers
                        .iter()
                        .any(|skip| skip.to_lowercase() == name.to_lowercase())
                });
            }
        }
    }
    for (side, skip) in [
        ("request", o.skip_request_body),
        ("response", o.skip_response_body),
    ] {
        if let Some(part) = v[side].as_object_mut().filter(|_| skip) {
            part.shift_remove("data");
        }
    }
}

/// Whether Bruno's run cleaned `r` for the reports: it cleans the
/// results so far after each request it sends, so what comes after the
/// last one (the requests bail or stopExecution skipped, the files that
/// do not read, in the last iteration) stays as it was.
fn sanitized(report: &Report, r: &RequestReport) -> bool {
    let sent = |x: &&RequestReport| {
        !matches!(
            x.skip_reason,
            Some(SkipReason::Bail | SkipReason::StopExecution | SkipReason::Unreadable)
        )
    };
    report
        .requests
        .iter()
        .filter(sent)
        .any(|x| x.order >= r.order)
}

/// The report kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Json,
    Junit,
    Html,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Junit, Kind::Html, Kind::Json];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Json => "JSON",
            Kind::Junit => "JUnit XML",
            Kind::Html => "HTML",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Kind::Json => "json",
            Kind::Junit => "xml",
            Kind::Html => "html",
        }
    }

    /// The report as text.
    pub fn render(self, report: &Report) -> String {
        match self {
            Kind::Json => json_report(report),
            Kind::Junit => junit(report),
            Kind::Html => html(report),
        }
    }

    /// Writes the report to `path` (its folder must exist, as in Bruno).
    pub fn write(self, report: &Report, path: &Path) -> Result<(), String> {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
        if let Some(dir) = dir.filter(|d| !d.is_dir()) {
            return Err(format!("Output directory {} does not exist", dir.display()));
        }
        phpide_core::fsutil::write_atomic(path, self.render(report).as_bytes())
            .map_err(|e| format!("Could not write {}: {e}", path.display()))
    }
}

/// Bruno's ids (`nanoid`, 21 characters).
fn uid() -> String {
    const ALPHABET: &[u8] = b"useandom-26T198340PX75pxJACKVERYMINDBUSHWOLF_GQZbfghjklqvwyzrict";
    let mut bytes = [0u8; 21];
    let _ = getrandom::fill(&mut bytes);
    bytes
        .iter()
        .map(|b| ALPHABET[(*b & 63) as usize] as char)
        .collect()
}

fn relative(report: &Report, path: &Path) -> String {
    path.strip_prefix(&report.collection)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// `stripExtension`.
fn strip_extension(path: &str) -> String {
    match path.rfind('.') {
        Some(dot) if !path[dot..].contains('/') => path[..dot].to_string(),
        _ => path.to_string(),
    }
}

/// Headers as Node gives them: an object, names in lower case for the
/// response, a list for a name given twice.
fn headers(list: &[(String, String)], lower: bool) -> Value {
    let mut map = Map::new();
    for (name, value) in list {
        let name = if lower {
            name.to_ascii_lowercase()
        } else {
            name.clone()
        };
        match map.get_mut(&name) {
            Some(Value::Array(values)) => values.push(Value::String(value.clone())),
            Some(first) => {
                let first = first.take();
                map.insert(name, json!([first, value]));
            }
            None => {
                map.insert(name, Value::String(value.clone()));
            }
        }
    }
    Value::Object(map)
}

/// A body as Bruno keeps it: parsed when it is JSON, else the text.
fn body_value(body: &[u8]) -> Value {
    let text = String::from_utf8_lossy(body);
    serde_json::from_str::<Value>(&text).unwrap_or_else(|_| Value::String(text.into_owned()))
}

fn check_json(c: &Check, details: bool) -> Value {
    let mut v = json!({"description": c.name, "status": if c.passed { "pass" } else { "fail" }});
    if !c.passed {
        v["error"] = Value::String(c.error.clone().unwrap_or_default());
        if let Some(f) = c.failure.as_ref().filter(|_| details) {
            if let Some(actual) = &f.actual {
                v["actual"] = actual.clone();
            }
            if let Some(expected) = &f.expected {
                v["expected"] = expected.clone();
            }
            v["stack"] = json!(f.stack);
            v["errorName"] = json!(f.name);
        }
    }
    v["uid"] = Value::String(uid());
    v
}

fn tests_of(r: &RequestReport, stage: Stage, details: bool) -> Vec<Value> {
    let mut list: Vec<Value> = r
        .tests
        .iter()
        .filter(|c| c.stage == stage)
        .map(|c| check_json(c, details))
        .collect();
    // A script that failed, as Bruno lists it.
    let (prefix, description) = match stage {
        Stage::PostResponse => ("Post-response script", "Post-Response Script Error"),
        Stage::Tests => ("Tests", "Test Script Error"),
        Stage::PreRequest => return list,
    };
    for e in r
        .script_errors
        .iter()
        .filter(|e| e.label.starts_with(prefix))
    {
        list.push(json!({
            "status": "fail",
            "description": description,
            "error": e.message,
            "isScriptError": true,
        }));
    }
    list
}

fn assertions_of(r: &RequestReport) -> Vec<Value> {
    r.asserts
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (lhs, rhs) = r.assertions.get(i).cloned().unwrap_or_else(|| {
                let (lhs, rhs) = c.name.split_once(": ").unwrap_or((&c.name, ""));
                (lhs.to_string(), rhs.to_string())
            });
            let assertion = crate::model::Assertion {
                expression: lhs.clone(),
                value: rhs.clone(),
                enabled: true,
                ..crate::model::Assertion::default()
            };
            let (operator, operand) = assertion.operator();
            let mut v = json!({
                "uid": uid(),
                "lhsExpr": lhs,
                "rhsExpr": rhs,
                "rhsOperand": operand.unwrap_or_default(),
                "operator": operator,
                "status": if c.passed { "pass" } else { "fail" },
            });
            if !c.passed {
                v["error"] = Value::String(c.error.clone().unwrap_or_default());
            }
            v
        })
        .collect()
}

fn ms(d: Duration) -> u64 {
    d.as_millis() as u64
}

/// One request's result, as `bru run` writes it (with what the report
/// leaves out, left out).
pub fn result(report: &Report, r: &RequestReport) -> Value {
    let mut v = raw_result(report, r);
    if report.options.skips() && sanitized(report, r) {
        sanitize(&mut v, &report.options);
    }
    v
}

fn raw_result(report: &Report, r: &RequestReport) -> Value {
    let rel = relative(report, &r.path);
    let suitename = strip_extension(&r.path.to_string_lossy());
    let format = Format::detect(&report.collection).unwrap_or(Format::Bru);
    let path = match format {
        // `path.relative(…).replace('.bru', '')`.
        Format::Bru => rel.replacen(".bru", "", 1),
        Format::Yaml => rel.clone(),
    };
    let run_duration = r.duration.as_secs_f64();
    match r.skip_reason {
        Some(SkipReason::Unreadable) => {
            let error = r.error.clone().unwrap_or_default();
            return json!({
                "test": {"filename": rel},
                "request": {"method": null, "url": null, "headers": null, "data": null},
                "response": {"status": "skipped", "statusText": error, "data": null, "responseTime": 0},
                "error": error,
                "status": "skipped",
                "skipped": true,
                "assertionResults": [],
                "testResults": [],
                "preRequestTestResults": [],
                "postResponseTestResults": [],
                "runDuration": 0,
                "suitename": strip_extension(&rel),
                "name": r.path.file_name().unwrap_or_default().to_string_lossy(),
                "path": rel,
            });
        }
        Some(reason @ (SkipReason::Bail | SkipReason::StopExecution)) => {
            return json!({
                "test": {"filename": rel},
                "request": {"method": r.method, "url": r.url, "headers": null, "data": null},
                "response": {"status": "skipped", "statusText": null, "data": null, "responseTime": 0},
                "status": "skipped",
                "skipped": true,
                "skipReason": if reason == SkipReason::Bail { "bail" } else { "stopExecution" },
                "assertionResults": [],
                "testResults": [],
                "preRequestTestResults": [],
                "postResponseTestResults": [],
                "runDuration": 0,
                "suitename": suitename,
                "name": r.name,
                "path": rel,
                "iterationIndex": r.iteration,
            });
        }
        _ => {}
    }
    let mut request = Map::new();
    match &r.exchange {
        Some(e) => {
            request.insert("method".into(), json!(e.method));
            request.insert("url".into(), json!(e.url));
            request.insert("headers".into(), headers(&e.headers, false));
            if !e.body.is_empty() {
                request.insert("data".into(), body_value(&e.body));
            }
        }
        None => {
            request.insert("method".into(), json!(r.method));
            request.insert("url".into(), json!(r.url));
            request.insert("headers".into(), json!({}));
        }
    }
    let received = r.exchange.as_ref().and_then(|e| e.response.as_ref());
    let mut out = Map::new();
    out.insert("test".into(), json!({"filename": rel}));
    out.insert("request".into(), Value::Object(request));
    if r.skipped {
        out.insert(
            "response".into(),
            json!({"status": "skipped", "statusText": "request skipped via pre-request script", "data": null, "responseTime": 0, "duration": 0, "size": 0}),
        );
        out.insert("error".into(), Value::Null);
        out.insert("status".into(), json!("skipped"));
        out.insert("skipped".into(), json!(true));
    } else if let (Some(res), None) = (received, &r.error) {
        out.insert(
            "response".into(),
            json!({
                "status": res.status,
                "statusText": res.reason,
                "headers": headers(&res.headers, true),
                "data": body_value(&res.body),
                "url": res.url,
                "responseTime": ms(res.time),
                "duration": ms(res.time),
                "size": res.size,
            }),
        );
        out.insert("error".into(), Value::Null);
        out.insert("status".into(), json!("pass"));
    } else {
        out.insert(
            "response".into(),
            json!({"status": "error", "statusText": null, "headers": null, "data": null, "url": null, "responseTime": 0, "duration": 0, "size": 0}),
        );
        out.insert(
            "error".into(),
            json!(r.error.clone().unwrap_or_else(|| "Request Failed!".into())),
        );
        out.insert("status".into(), json!("error"));
    }
    out.insert("assertionResults".into(), Value::Array(assertions_of(r)));
    let details = report.options.failure_details;
    out.insert(
        "testResults".into(),
        Value::Array(tests_of(r, Stage::Tests, details)),
    );
    out.insert(
        "preRequestTestResults".into(),
        Value::Array(tests_of(r, Stage::PreRequest, details)),
    );
    out.insert(
        "postResponseTestResults".into(),
        Value::Array(tests_of(r, Stage::PostResponse, details)),
    );
    if let Some(next) = &r.next {
        out.insert("nextRequestName".into(), json!(next));
    }
    out.insert("shouldStopRunnerExecution".into(), json!(r.stop));
    out.insert("runDuration".into(), json!(run_duration));
    out.insert("name".into(), json!(r.name));
    out.insert("suitename".into(), json!(suitename));
    out.insert("path".into(), json!(path));
    out.insert("iterationIndex".into(), json!(r.iteration));
    Value::Object(out)
}

/// `getRunnerSummary` of `@usebruno/common`.
pub fn summary(results: &[Value]) -> Value {
    let mut n = [0u64; 18];
    let (
        total_requests,
        passed_requests,
        failed_requests,
        error_requests,
        skipped_requests,
        skipped_by_bail,
        total_assertions,
        passed_assertions,
        failed_assertions,
        total_tests,
        passed_tests,
        failed_tests,
        total_pre,
        passed_pre,
        failed_pre,
        total_post,
        passed_post,
        failed_post,
    ) = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17);
    let list = |r: &Value, key: &str| r[key].as_array().cloned().unwrap_or_default();
    let not_script = |l: &[Value]| l.iter().filter(|t| t["isScriptError"] != true).count() as u64;
    for r in results {
        let tests = list(r, "testResults");
        let asserts = list(r, "assertionResults");
        let pre = list(r, "preRequestTestResults");
        let post = list(r, "postResponseTestResults");
        n[total_requests] += 1;
        n[total_tests] += not_script(&tests);
        n[total_assertions] += asserts.len() as u64;
        n[total_pre] += not_script(&pre);
        n[total_post] += not_script(&post);
        if r["status"] == "skipped" {
            n[skipped_requests] += 1;
            if r["skipReason"] == "bail" {
                n[skipped_by_bail] += 1;
            }
            continue;
        }
        let mut any_failed = false;
        for (items, passed, failed) in [
            (&tests, passed_tests, failed_tests),
            (&pre, passed_pre, failed_pre),
            (&post, passed_post, failed_post),
        ] {
            for t in items {
                if t["isScriptError"] == true {
                    any_failed = true;
                } else if t["status"] == "pass" {
                    n[passed] += 1;
                } else {
                    any_failed = true;
                    n[failed] += 1;
                }
            }
        }
        for a in &asserts {
            if a["status"] == "pass" {
                n[passed_assertions] += 1;
            } else {
                any_failed = true;
                n[failed_assertions] += 1;
            }
        }
        if !any_failed && r["status"] != "error" {
            n[passed_requests] += 1;
        } else if any_failed {
            n[failed_requests] += 1;
        } else {
            n[error_requests] += 1;
        }
    }
    json!({
        "totalRequests": n[total_requests],
        "passedRequests": n[passed_requests],
        "failedRequests": n[failed_requests],
        "errorRequests": n[error_requests],
        "skippedRequests": n[skipped_requests],
        "skippedByBail": n[skipped_by_bail],
        "totalAssertions": n[total_assertions],
        "passedAssertions": n[passed_assertions],
        "failedAssertions": n[failed_assertions],
        "totalTests": n[total_tests],
        "passedTests": n[passed_tests],
        "failedTests": n[failed_tests],
        "totalPreRequestTests": n[total_pre],
        "passedPreRequestTests": n[passed_pre],
        "failedPreRequestTests": n[failed_pre],
        "totalPostResponseTests": n[total_post],
        "passedPostResponseTests": n[passed_post],
        "failedPostResponseTests": n[failed_post],
    })
}

/// The iterations: `{iterationIndex, results, summary}` each.
pub fn iterations(report: &Report) -> Vec<Value> {
    let count = report.iterations.max(1);
    (0..count)
        .filter_map(|index| {
            let results: Vec<Value> = report
                .requests
                .iter()
                .filter(|r| r.iteration == index)
                .map(|r| result(report, r))
                .collect();
            if results.is_empty() && index > 0 {
                // Stopped before this iteration.
                return None;
            }
            Some(json!({
                "iterationIndex": index,
                "results": results,
                "summary": summary(&results),
            }))
        })
        .collect()
}

/// `--reporter-json`: `JSON.stringify(results, null, 2)`.
pub fn json_report(report: &Report) -> String {
    serde_json::to_string_pretty(&Value::Array(iterations(report))).unwrap_or_default()
}

/// XML text for an attribute, as `xmlbuilder` escapes it.
fn attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// `new Date().toISOString().split('Z')[0]`.
fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    iso_time(now).trim_end_matches('Z').to_string()
}

/// `2026-12-08T15:40:01.372Z` for a time since the epoch.
pub fn iso_time(since_epoch: Duration) -> String {
    let secs = since_epoch.as_secs() as i64;
    let millis = since_epoch.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|h| h.trim().to_string())
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .unwrap_or_else(|| "localhost".into())
}

/// `--reporter-junit`: every iteration's results, a suite each, in the
/// order they ended (with parallel iterations, mixed).
pub fn junit(report: &Report) -> String {
    let mut requests: Vec<&RequestReport> = report.requests.iter().collect();
    requests.sort_by_key(|r| r.order);
    let results: Vec<Value> = requests.into_iter().map(|r| result(report, r)).collect();
    let host = hostname();
    let stamp = timestamp();
    let mut out = String::from("<?xml version=\"1.0\"?>\n");
    if results.is_empty() {
        out.push_str("<testsuites/>");
        return out;
    }
    out.push_str("<testsuites>\n");
    for r in &results {
        let list = |key: &str| r[key].as_array().cloned().unwrap_or_default();
        let (asserts, pre, tests, post) = (
            list("assertionResults"),
            list("preRequestTestResults"),
            list("testResults"),
            list("postResponseTestResults"),
        );
        let total = asserts.len() + pre.len() + tests.len() + post.len();
        let classname = strip_extension(r["path"].as_str().unwrap_or_default());
        let run = r["runDuration"].as_f64().unwrap_or(0.0);
        let each = format!("{:.3}", run / total.max(1) as f64);
        let text = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Null => "null".into(),
            other => other.to_string(),
        };
        let mut cases: Vec<(String, String, Option<String>)> = Vec::new();
        for a in &asserts {
            let name = format!("{} {}", text(&a["lhsExpr"]), text(&a["rhsExpr"]));
            cases.push((name, text(&a["status"]), a.get("error").map(text)));
        }
        for t in pre.iter().chain(&tests).chain(&post) {
            cases.push((
                text(&t["description"]),
                text(&t["status"]),
                t.get("error").map(text),
            ));
        }
        let failures = cases.iter().filter(|c| c.1 == "fail").count();
        let skipped = r["skipped"] == true;
        let error = r["error"]
            .as_str()
            .filter(|_| !skipped && r["error"] != Value::Null);
        let (errors, tests_count, failures) = if error.is_some() {
            (1, 1, failures)
        } else {
            (0, total, failures)
        };
        let suite_attrs = format!(
            "name=\"{}\" file=\"{}\" errors=\"{errors}\" failures=\"{failures}\" skipped=\"{}\" tests=\"{tests_count}\" timestamp=\"{stamp}\" hostname=\"{}\" time=\"{run:.3}\"",
            attr(&text(&r["name"])),
            attr(&text(&r["test"]["filename"])),
            u8::from(skipped),
            attr(&host),
        );
        let mut body = String::new();
        if let Some(error) = error {
            body.push_str(&format!(
                "    <testcase name=\"Test suite has no errors\" status=\"fail\" classname=\"{}\" time=\"{run:.3}\">\n      <error type=\"error\" message=\"{}\"/>\n    </testcase>\n",
                attr(&classname),
                attr(error)
            ));
        } else {
            for (name, status, error) in &cases {
                let head = format!(
                    "    <testcase name=\"{}\" status=\"{}\" classname=\"{}\" time=\"{each}\"",
                    attr(name),
                    attr(status),
                    attr(&classname)
                );
                if status == "fail" {
                    body.push_str(&format!(
                        "{head}>\n      <failure type=\"failure\" message=\"{}\"/>\n    </testcase>\n",
                        attr(error.as_deref().unwrap_or("undefined"))
                    ));
                } else {
                    body.push_str(&format!("{head}/>\n"));
                }
            }
            if skipped {
                let message = if r["skipReason"] == "bail" {
                    "Request skipped due to bail"
                } else {
                    "Request Skipped"
                };
                body.push_str(&format!("    <skipped message=\"{message}\"/>\n"));
            }
        }
        if body.is_empty() {
            out.push_str(&format!("  <testsuite {suite_attrs}/>\n"));
        } else {
            out.push_str(&format!(
                "  <testsuite {suite_attrs}>\n{body}  </testsuite>\n"
            ));
        }
    }
    out.push_str("</testsuites>");
    out
}

/// `--reporter-html`: Bruno's run dashboard with the results in it (it
/// loads Vue and Naive UI from unpkg.com, as Bruno's does).
pub fn html(report: &Report) -> String {
    use base64::Engine;
    let iterations: Vec<Value> = iterations(report)
        .into_iter()
        .map(|mut iteration| {
            if let Some(results) = iteration["results"].as_array_mut() {
                for r in results {
                    for side in ["request", "response"] {
                        let content_type = r[side]["headers"]
                            .as_object()
                            .and_then(|h| {
                                h.iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                                    .and_then(|(_, v)| v.as_str().map(str::to_string))
                            })
                            .unwrap_or_default();
                        if let Some(part) = r[side].as_object_mut() {
                            if content_type.contains("image")
                                && part.get("data").is_some_and(|d| !d.is_null() && d != "")
                            {
                                part.insert(
                                    "data".into(),
                                    json!("Response content redacted (image data)"),
                                );
                            }
                            part.insert("isHtml".into(), json!(content_type.contains("html")));
                        }
                    }
                }
            }
            iteration
        })
        .collect();
    let finished = report
        .finished
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(iso_time)
        .unwrap_or_default();
    let data = json!({
        "results": iterations,
        "version": format!("PHP IDE {}", env!("CARGO_PKG_VERSION")),
        "environment": report.environment,
        "runCompletionTime": finished,
    });
    let encoded = base64::engine::general_purpose::STANDARD
        .encode(serde_json::to_string(&data).unwrap_or_default());
    HTML_TEMPLATE.replacen("__RESULTS_BASE64__", &encoded, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_as_javascript_writes_them() {
        assert_eq!(
            iso_time(Duration::from_millis(0)),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            iso_time(Duration::from_millis(1_796_744_401_372)),
            "2026-12-08T15:40:01.372Z"
        );
        assert_eq!(
            iso_time(Duration::from_millis(951_782_400_000)),
            "2000-02-29T00:00:00.000Z"
        );
        assert_eq!(strip_extension("/a/b.c/d.bru"), "/a/b.c/d");
        assert_eq!(strip_extension("/a/b.c/d"), "/a/b.c/d");
        assert_eq!(attr("a\"<&>\n"), "a&quot;&lt;&amp;>&#xA;");
        assert_eq!(uid().len(), 21);
    }
}
