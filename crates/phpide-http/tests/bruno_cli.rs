//! Bruno runs what the IDE writes (Phase 19 gate): collections made with
//! the IDE's operations, in both formats, run by the Bruno CLI against the
//! test API — an environment with a secret, Bearer and OAuth 2 (client
//! credentials), JSON and form bodies, each request with an assertion.
//!
//! And the IDE runs scripts, assertions and tests as Bruno does (Phase 20
//! gate): the same collection run by the IDE's runner and by the Bruno CLI
//! gives the same statuses, assertion results and test results.
//!
//! Bruno runs when `PHPIDE_BRUNO_CLI` names the `bru` command (CI installs
//! `@usebruno/cli`); without it the tests print BLOCKED for Bruno's part.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use phpide_http::client::{CancelToken, Options};
use phpide_http::collection::{create_collection, Collection, Format};
use phpide_http::model::{
    Assertion, Auth, AuthMode, BodyMode, EnvVar, Environment, KeyValue, OAuth2, Request, Variable,
};
use phpide_http::ops;
use phpide_http::runner::{self, Plan, Shared};
use phpide_http::secrets::Secrets;
use phpide_http::testing::{TestServer, ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET};

fn assert_that(request: &mut Request, expression: &str, value: &str) {
    request.assertions.push(Assertion {
        expression: expression.into(),
        value: value.into(),
        enabled: true,
        ..Assertion::default()
    });
}

/// The collection: four requests at the root, run in `seq` order.
fn write_collection(root: &Path, format: Format, base: &str) -> Collection {
    let c = create_collection(root, "IDE API", format).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let c = Collection::load(root).unwrap();
    let mut environment = Environment::default();
    environment.vars.push(EnvVar::new("baseUrl", base));
    environment.vars.push(EnvVar {
        secret: true,
        ..EnvVar::new("token", "")
    });
    ops::save_environment(&c, &env, &environment).unwrap();

    let mut bearer = Request::new("Bearer", "get", "{{baseUrl}}/secure");
    bearer.auth = Auth {
        mode: AuthMode::Bearer,
        bearer: Some("{{token}}".into()),
        ..Auth::default()
    };
    assert_that(&mut bearer, "res.status", "eq 200");
    assert_that(&mut bearer, "res.body.secret", "eq the data");
    ops::create_request(&c, root, bearer).unwrap();

    let c = Collection::load(root).unwrap();
    let mut json = Request::new("JSON body", "post", "{{baseUrl}}/echo?page=2");
    json.query = vec![KeyValue::new("page", "2")];
    json.headers.push(KeyValue::new("X-Trace", "ide"));
    json.body.mode = BodyMode::Json;
    json.body.json = "{\n  \"name\": \"Ana\"\n}".into();
    assert_that(&mut json, "res.status", "eq 200");
    assert_that(&mut json, "res.body.json.name", "eq Ana");
    assert_that(&mut json, "res.body.path", "eq /echo");
    ops::create_request(&c, root, json).unwrap();

    let c = Collection::load(root).unwrap();
    let mut form = Request::new("Form body", "post", "{{baseUrl}}/echo");
    form.body.mode = BodyMode::FormUrlEncoded;
    form.body.form_urlencoded = vec![KeyValue::new("a", "1"), KeyValue::new("b", "x-y")];
    assert_that(&mut form, "res.status", "eq 200");
    assert_that(&mut form, "res.body.body", "eq a=1&b=x-y");
    ops::create_request(&c, root, form).unwrap();

    let c = Collection::load(root).unwrap();
    let mut oauth = Request::new("OAuth 2", "get", "{{baseUrl}}/secure");
    oauth.auth = Auth {
        mode: AuthMode::OAuth2,
        oauth2: Some(OAuth2 {
            grant_type: "client_credentials".into(),
            access_token_url: "{{baseUrl}}/token".into(),
            client_id: CLIENT_ID.into(),
            client_secret: CLIENT_SECRET.into(),
            credentials_placement: "body".into(),
            token_placement: "header".into(),
            token_header_prefix: "Bearer".into(),
            auto_fetch_token: true,
            auto_refresh_token: true,
            ..OAuth2::default()
        }),
        ..Auth::default()
    };
    assert_that(&mut oauth, "res.status", "eq 200");
    ops::create_request(&c, root, oauth).unwrap();
    Collection::load(root).unwrap()
}

#[test]
fn bruno_cli_runs_collections_written_by_the_ide() {
    let Ok(bru) = std::env::var("PHPIDE_BRUNO_CLI") else {
        eprintln!("BLOCKED: set PHPIDE_BRUNO_CLI=bru (npm install -g @usebruno/cli) to run Bruno");
        return;
    };
    let server = TestServer::api();
    let base = server.url("");
    for format in [Format::Yaml, Format::Bru] {
        let dir = std::env::temp_dir().join(format!(
            "phpide-bruno-cli-{format:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        let c = write_collection(&root, format, &base);
        assert_eq!(c.entries.len(), 4);
        let report = dir.join("results.json");
        let output = Command::new(&bru)
            .arg("run")
            .args(["--env", "Local"])
            .args(["--env-var", &format!("token={ACCESS_TOKEN}")])
            .arg("--reporter-json")
            .arg(&report)
            .current_dir(&root)
            .output()
            .unwrap_or_else(|e| panic!("could not run {bru}: {e}"));
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "Bruno failed on the {format:?} collection:\n{stdout}\n{stderr}"
        );
        // Every request ran and passed its assertions.
        let results: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
        let summary = results
            .as_array()
            .and_then(|runs| runs.first())
            .map(|run| run["summary"].clone())
            .unwrap_or_else(|| results["summary"].clone());
        assert_eq!(
            summary["totalRequests"], 4,
            "{format:?}: {summary}\n{stdout}"
        );
        assert_eq!(
            summary["failedRequests"], 0,
            "{format:?}: {summary}\n{stdout}"
        );
        assert_eq!(
            summary["failedAssertions"], 0,
            "{format:?}: {summary}\n{stdout}"
        );
        assert!(
            summary["passedAssertions"].as_u64().unwrap_or(0) >= 8,
            "{format:?}: {summary}\n{stdout}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A collection with scripts, `vars:post-response`, assertions (two of
/// them fail) and tests (one fails), every request at the root.
fn write_scripted_collection(root: &Path, format: Format, base: &str) -> Collection {
    let c = create_collection(root, "Scripted API", format).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let c = Collection::load(root).unwrap();
    let mut environment = Environment::default();
    environment.vars.push(EnvVar::new("baseUrl", base));
    ops::save_environment(&c, &env, &environment).unwrap();

    let c = Collection::load(root).unwrap();
    let mut login = Request::new("Login", "post", "{{baseUrl}}/token");
    login.body.mode = BodyMode::FormUrlEncoded;
    login.body.form_urlencoded = vec![
        KeyValue::new("grant_type", "client_credentials"),
        KeyValue::new("client_id", CLIENT_ID),
        KeyValue::new("client_secret", CLIENT_SECRET),
    ];
    login
        .vars_res
        .push(Variable::new("tokenType", "res.body.token_type"));
    login.script_res = "bru.setVar('token', res.body.access_token);\ntest('post-response test', () => expect(res.status).to.equal(200));".into();
    assert_that(&mut login, "res.status", "eq 200");
    assert_that(&mut login, "res.body.token_type", "eq Bearer");
    assert_that(&mut login, "res.body.expires_in", "gt 100");
    assert_that(&mut login, "res.body.scope", "isString");
    assert_that(&mut login, "res.body.access_token", "isNotEmpty");
    login.tests = "test('token kept', () => expect(bru.getVar('token')).to.equal('test-access-token'));\ntest('type var', () => expect(bru.getVar('tokenType')).to.equal('Bearer'));".into();
    ops::create_request(&c, root, login).unwrap();

    let c = Collection::load(root).unwrap();
    let mut secure = Request::new("Secure", "get", "{{baseUrl}}/secure");
    secure.auth = Auth {
        mode: AuthMode::Bearer,
        bearer: Some("{{token}}".into()),
        ..Auth::default()
    };
    secure.script_req = "req.setHeader('X-Trace', 'ide');".into();
    assert_that(&mut secure, "res.status", "eq 200");
    assert_that(&mut secure, "res.body.secret", "eq \"the data\"");
    assert_that(&mut secure, "res.body.secret", "contains data");
    assert_that(&mut secure, "res.headers['content-type']", "contains json");
    assert_that(&mut secure, "res.body.secret", "matches ^the");
    secure.tests =
        "test('fails on purpose', () => expect(res.body.secret).to.equal('other'));".into();
    ops::create_request(&c, root, secure).unwrap();

    let c = Collection::load(root).unwrap();
    let mut echo = Request::new("Echo JSON", "post", "{{baseUrl}}/echo");
    echo.vars_req.push(Variable::new("name", "Ana"));
    echo.body.mode = BodyMode::Json;
    echo.body.json = "{\n  \"items\": [1, 2, 3],\n  \"name\": \"{{name}}\"\n}".into();
    echo.script_req = "const body = req.getBody();\nbody.added = true;\nreq.setBody(body);".into();
    assert_that(&mut echo, "res.body.json.items", "length 3");
    assert_that(&mut echo, "res.body.json.name", "eq Ana");
    assert_that(&mut echo, "res.body.json.added", "eq true");
    assert_that(&mut echo, "res.body.json.items[0]", "in [1, 2]");
    assert_that(&mut echo, "res.status", "neq 404");
    assert_that(&mut echo, "res.body.method", "eq POST");
    echo.tests = "test('echo', () => {\n  expect(res.body.json).to.have.property('added', true);\n  expect(res.getHeader('x-request-id')).to.equal('42');\n});".into();
    ops::create_request(&c, root, echo).unwrap();

    let c = Collection::load(root).unwrap();
    let mut missing = Request::new("Status 404", "get", "{{baseUrl}}/status/404");
    assert_that(&mut missing, "res.status", "eq 404");
    assert_that(&mut missing, "res.status", "between 400, 499");
    assert_that(&mut missing, "res.body", "isString");
    assert_that(&mut missing, "res.status", "lt 300");
    ops::create_request(&c, root, missing).unwrap();
    Collection::load(root).unwrap()
}

/// What a run says of one request: its status, its assertions (the
/// expression and pass) in order, and its tests (name and pass), sorted.
type Outcome = (u16, Vec<(String, bool)>, Vec<(String, bool)>);

fn ide_run(root: &Path) -> Vec<Outcome> {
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
        collection: root.to_path_buf(),
        environment: Some("Local".into()),
        ..Plan::default()
    };
    let report = runner::run(&plan, &shared, &mut |_| {}).unwrap();
    report
        .requests
        .iter()
        .map(|r| {
            let asserts = r
                .asserts
                .iter()
                .map(|c| {
                    let lhs = c.name.split(": ").next().unwrap_or_default().to_string();
                    (lhs, c.passed)
                })
                .collect();
            let mut tests: Vec<(String, bool)> =
                r.tests.iter().map(|c| (c.name.clone(), c.passed)).collect();
            tests.sort();
            (r.status.unwrap_or(0), asserts, tests)
        })
        .collect()
}

fn bruno_run(bru: &str, root: &Path, report: &Path) -> Vec<Outcome> {
    let output = Command::new(bru)
        .arg("run")
        .args(["--env", "Local"])
        .arg("--reporter-json")
        .arg(report)
        .current_dir(root)
        .output()
        .unwrap_or_else(|e| panic!("could not run {bru}: {e}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = std::fs::read_to_string(report).unwrap_or_else(|e| {
        panic!(
            "no report ({e}):\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let run = json
        .as_array()
        .and_then(|runs| runs.first())
        .cloned()
        .unwrap_or(json);
    let pass = |v: &serde_json::Value| v["status"].as_str() == Some("pass");
    run["results"]
        .as_array()
        .unwrap_or_else(|| panic!("no results: {run}"))
        .iter()
        .map(|r| {
            let asserts = r["assertionResults"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    (
                        a["lhsExpr"].as_str().unwrap_or_default().to_string(),
                        pass(a),
                    )
                })
                .collect();
            let mut tests: Vec<(String, bool)> = [
                "preRequestTestResults",
                "postResponseTestResults",
                "testResults",
            ]
            .iter()
            .flat_map(|key| r[*key].as_array().cloned().unwrap_or_default())
            .map(|t| {
                (
                    t["description"].as_str().unwrap_or_default().to_string(),
                    pass(&t),
                )
            })
            .collect();
            tests.sort();
            let status = r["response"]["status"].as_u64().unwrap_or(0) as u16;
            (status, asserts, tests)
        })
        .collect()
}

#[test]
fn the_ide_runs_scripts_assertions_and_tests_as_bruno_does() {
    let server = TestServer::api();
    let base = server.url("");
    let bru = std::env::var("PHPIDE_BRUNO_CLI").ok();
    if bru.is_none() {
        eprintln!("BLOCKED: set PHPIDE_BRUNO_CLI=bru to compare with Bruno (the IDE's part runs)");
    }
    let s = |v: &str| v.to_string();
    let all = |names: &[&str]| names.iter().map(|n| (s(n), true)).collect::<Vec<_>>();
    let expected: Vec<Outcome> = vec![
        (
            200,
            all(&[
                "res.status",
                "res.body.token_type",
                "res.body.expires_in",
                "res.body.scope",
                "res.body.access_token",
            ]),
            all(&["post-response test", "token kept", "type var"]),
        ),
        (
            200,
            all(&[
                "res.status",
                "res.body.secret",
                "res.body.secret",
                "res.headers['content-type']",
                "res.body.secret",
            ]),
            vec![(s("fails on purpose"), false)],
        ),
        (
            200,
            all(&[
                "res.body.json.items",
                "res.body.json.name",
                "res.body.json.added",
                "res.body.json.items[0]",
                "res.status",
                "res.body.method",
            ]),
            all(&["echo"]),
        ),
        (
            404,
            vec![
                (s("res.status"), true),
                (s("res.status"), true),
                (s("res.body"), true),
                (s("res.status"), false),
            ],
            vec![],
        ),
    ];
    for format in [Format::Yaml, Format::Bru] {
        let dir = std::env::temp_dir().join(format!(
            "phpide-bruno-scripts-{format:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        write_scripted_collection(&root, format, &base);
        let ide = ide_run(&root);
        assert_eq!(ide, expected, "the IDE's run of the {format:?} collection");
        if let Some(bru) = &bru {
            let bruno = bruno_run(bru, &root, &dir.join("results.json"));
            assert_eq!(bruno, ide, "Bruno and the IDE on the {format:?} collection");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
