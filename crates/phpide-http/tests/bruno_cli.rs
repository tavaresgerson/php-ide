//! Bruno runs what the IDE writes (Phase 19 gate): collections made with
//! the IDE's operations, in both formats, run by the Bruno CLI against the
//! test API — an environment with a secret, Bearer and OAuth 2 (client
//! credentials), JSON and form bodies, each request with an assertion.
//!
//! And the IDE runs scripts, assertions and tests as Bruno does (Phase 20
//! gate): the same collection run by the IDE's runner and by the Bruno CLI
//! gives the same statuses, assertion results and test results.
//!
//! And in the same order, iterations and reports (L-30): nested folders
//! with and without `seq` run in Bruno's order, a CSV and a JSON data file
//! give the same iterations, and the JSON, JUnit and HTML reports are
//! Bruno's (the same results, summaries and keys; the same XML but for
//! times and host; the same page). And `bru run`'s options: the same
//! requests by tags (folders' too) and with tests, the same reports
//! without headers and bodies (bail included), the failed tests' details
//! of `--sandbox developer`, and parallel iterations.
//!
//! Bruno runs when `PHPIDE_BRUNO_CLI` names the `bru` command (CI installs
//! `@usebruno/cli`); without it the tests print BLOCKED for Bruno's part.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use phpide_http::client::{CancelToken, Options};
use phpide_http::collection::{create_collection, Collection, Format};
use phpide_http::model::{
    Assertion, Auth, AuthMode, AwsV4, BodyMode, Credentials, EdgeGrid, EnvVar, Environment,
    KeyValue, Ntlm, OAuth1, OAuth2, Request, Variable,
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

/// The auth modes that sign (L-25), as the IDE writes them: every request
/// verified by the test server (WSSE, OAuth 1, AWS v4, EdgeGrid) or by the
/// NTLM server that authenticates connections.
fn write_signing_collection(root: &Path, format: Format, base: &str, ntlm: &str) -> Collection {
    use phpide_http::testing::auth::*;
    let c = create_collection(root, "Signing", format).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let c = Collection::load(root).unwrap();
    let mut environment = Environment::default();
    environment.vars.push(EnvVar::new("baseUrl", base));
    environment.vars.push(EnvVar::new("ntlmUrl", ntlm));
    environment
        .vars
        .push(EnvVar::new("oauthSecret", OAUTH1_CONSUMER_SECRET));
    ops::save_environment(&c, &env, &environment).unwrap();
    let c = Collection::load(root).unwrap();
    let add = |name: &str,
               method: &str,
               url: &str,
               auth: Auth,
               body: Option<(BodyMode, &str)>,
               headers: &[(&str, &str)]| {
        let mut r = Request::new(name, method, url);
        r.auth = auth;
        if let Some((mode, text)) = body {
            match mode {
                BodyMode::FormUrlEncoded => {
                    r.body.form_urlencoded = text
                        .split('&')
                        .filter_map(|p| p.split_once('='))
                        .map(|(k, v)| KeyValue::new(k, v))
                        .collect();
                }
                _ => r.body.json = text.into(),
            }
            r.body.mode = mode;
        }
        for (n, v) in headers {
            r.headers.push(KeyValue::new(*n, *v));
        }
        assert_that(&mut r, "res.status", "eq 200");
        ops::create_request(&c, root, r).unwrap();
    };
    add(
        "WSSE",
        "POST",
        "{{baseUrl}}/auth/wsse",
        Auth {
            mode: AuthMode::Wsse,
            wsse: Some(Credentials {
                username: WSSE_USER.into(),
                password: WSSE_PASSWORD.into(),
            }),
            ..Auth::default()
        },
        None,
        &[],
    );
    let oauth1 = |method: &str, placement: &str, body_hash: bool| Auth {
        mode: AuthMode::OAuth1,
        oauth1: Some(OAuth1 {
            consumer_key: "ck".into(),
            consumer_secret: "{{oauthSecret}}".into(),
            access_token: "tok".into(),
            token_secret: OAUTH1_TOKEN_SECRET.into(),
            signature_method: method.into(),
            version: "1.0".into(),
            placement: placement.into(),
            realm: "Photos".into(),
            include_body_hash: body_hash,
            ..OAuth1::default()
        }),
        ..Auth::default()
    };
    add(
        "OAuth1 SHA1 header",
        "GET",
        "{{baseUrl}}/auth/oauth1?a=1&b=two",
        oauth1("HMAC-SHA1", "header", false),
        None,
        &[],
    );
    add(
        "OAuth1 SHA256 query",
        "POST",
        "{{baseUrl}}/auth/oauth1?a=1",
        oauth1("HMAC-SHA256", "query", false),
        Some((BodyMode::Json, "{\"q\": 1}")),
        &[],
    );
    add(
        "OAuth1 PLAINTEXT body",
        "POST",
        "{{baseUrl}}/auth/oauth1",
        oauth1("PLAINTEXT", "body", false),
        Some((BodyMode::FormUrlEncoded, "name=ana&city=S%C3%A3o")),
        &[],
    );
    add(
        "OAuth1 SHA512 body hash",
        "PUT",
        "{{baseUrl}}/auth/oauth1",
        oauth1("HMAC-SHA512", "header", true),
        Some((BodyMode::Json, "{\"h\": true}")),
        &[],
    );
    let aws = |service: &str| Auth {
        mode: AuthMode::AwsV4,
        awsv4: Some(AwsV4 {
            access_key_id: AWS_ACCESS_KEY.into(),
            secret_access_key: AWS_SECRET_KEY.into(),
            service: service.into(),
            region: "eu-west-1".into(),
            ..AwsV4::default()
        }),
        ..Auth::default()
    };
    add(
        "AWS s3",
        "PUT",
        "{{baseUrl}}/auth/aws/key-one?x=1",
        aws("s3"),
        Some((BodyMode::Json, "{\"put\": 1}")),
        &[],
    );
    add(
        "AWS api",
        "GET",
        "{{baseUrl}}/auth/aws/items?b=2&a=1",
        aws("execute-api"),
        None,
        &[],
    );
    add(
        "EdgeGrid",
        "POST",
        "{{baseUrl}}/auth/edgegrid?x=1",
        Auth {
            mode: AuthMode::EdgeGrid,
            edgegrid: Some(EdgeGrid {
                access_token: "akab-access".into(),
                client_token: "akab-client".into(),
                client_secret: EDGEGRID_CLIENT_SECRET.into(),
                headers_to_sign: "X-Sig".into(),
                ..EdgeGrid::default()
            }),
            ..Auth::default()
        },
        Some((BodyMode::Json, "{\"edge\": 1}")),
        &[
            ("X-Sig", "  signed   value "),
            ("X-Test-Headers-To-Sign", "X-Sig"),
        ],
    );
    add(
        "NTLM",
        "GET",
        "{{ntlmUrl}}/ntlm",
        Auth {
            mode: AuthMode::Ntlm,
            ntlm: Some(Ntlm {
                username: NTLM_USER.into(),
                password: NTLM_PASSWORD.into(),
                domain: NTLM_DOMAIN.into(),
            }),
            ..Auth::default()
        },
        None,
        &[],
    );
    Collection::load(root).unwrap()
}

#[test]
fn the_signing_auth_modes_pass_in_the_ide_and_in_bruno() {
    let server = TestServer::api();
    let ntlm = phpide_http::testing::auth::NtlmServer::start(false);
    let bru = std::env::var("PHPIDE_BRUNO_CLI").ok();
    if bru.is_none() {
        eprintln!("BLOCKED: set PHPIDE_BRUNO_CLI=bru to compare with Bruno (the IDE's part runs)");
    }
    for format in [Format::Yaml, Format::Bru] {
        let dir = std::env::temp_dir().join(format!(
            "phpide-bruno-signing-{format:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        write_signing_collection(&root, format, &server.url(""), &ntlm.url(""));
        let ide = ide_run(&root);
        assert_eq!(ide.len(), 9, "{format:?}");
        for (i, (status, asserts, _)) in ide.iter().enumerate() {
            assert_eq!(*status, 200, "{format:?} request {i}: {ide:?}");
            assert!(asserts.iter().all(|(_, ok)| *ok), "{format:?} {i}");
        }
        if let Some(bru) = &bru {
            let bruno = bruno_run(bru, &root, &dir.join("results.json"));
            let statuses: Vec<u16> = bruno.iter().map(|o| o.0).collect();
            assert_eq!(statuses, vec![200; 9], "{format:?}: Bruno {bruno:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A collection with nested folders in an order only Bruno's rules give
/// (folders with and without `seq`, names that sort by ICU's rules,
/// requests with the same `seq`), whose requests use the data file's
/// `{{user}}` (L-30).
fn write_nested_collection(root: &Path, format: Format, base: &str) -> Collection {
    use phpide_http::collection::File;
    use phpide_http::model::Folder;
    let c = create_collection(root, "Nested API", format).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let c = Collection::load(root).unwrap();
    let mut environment = Environment::default();
    environment.vars.push(EnvVar::new("baseUrl", base));
    ops::save_environment(&c, &env, &environment).unwrap();
    for (dir, name, seq) in [
        ("b-folder", "Zeta", Some(1)),
        ("A-folder", "Alpha", Some(3)),
        ("_under", "", None),
        ("10x", "", None),
        ("b-folder/inner", "Inner", Some(1)),
    ] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        if seq.is_some() {
            File::new(
                format,
                Folder {
                    name: name.into(),
                    seq,
                    ..Folder::default()
                },
            )
            .save(&root.join(dir).join(format.folder_file()))
            .unwrap();
        }
    }
    for (file, name, seq) in [
        ("root1", "R1", 2),
        ("root2", "R2", 1),
        ("A-folder/a2", "A2", 2),
        ("A-folder/a1", "A1", 2),
        ("b-folder/b1", "B1", 1),
        ("b-folder/inner/i1", "I1", 1),
        ("_under/u1", "U1", 1),
        ("10x/t1", "T1", 1),
    ] {
        let mut r = Request::new(
            name,
            "get",
            format!("{{{{baseUrl}}}}/echo?user={{{{user}}}}&r={name}"),
        );
        r.seq = Some(seq);
        r.query = vec![KeyValue::new("user", "{{user}}"), KeyValue::new("r", name)];
        assert_that(&mut r, "res.status", "eq 200");
        assert_that(&mut r, "res.body.query.user", "eq {{user}}");
        assert_that(&mut r, "res.body.query.r", "isString");
        if name == "A2" {
            // Fails, in both.
            assert_that(&mut r, "res.status", "eq 201");
        }
        if name == "R2" {
            r.script_req =
                "test('pre R2', () => expect(bru.runner.iterationIndex).to.be.a('number'));".into();
        }
        r.script_res = format!("test('post {name}', () => expect(res.status).to.equal(200));");
        r.tests = format!(
            "test('{name} user', () => expect(res.body.query.user).to.equal(bru.runner.iterationData.get('user')));"
        );
        File::new(format, r)
            .save(&root.join(format!("{file}.{}", format.ext())))
            .unwrap();
    }
    Collection::load(root).unwrap()
}

/// What two runs must agree on, result by result: the iteration, the
/// file, the status, the assertions and the three kinds of tests.
fn outcomes(iterations: &serde_json::Value) -> Vec<serde_json::Value> {
    let pick = |list: &serde_json::Value, keys: &[&str]| -> serde_json::Value {
        list.as_array()
            .into_iter()
            .flatten()
            .map(|item| serde_json::Value::Array(keys.iter().map(|k| item[*k].clone()).collect()))
            .collect()
    };
    iterations
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|it| it["results"].as_array().cloned().unwrap_or_default())
        .map(|r| {
            serde_json::json!([
                r["iterationIndex"],
                r["test"]["filename"],
                r["path"],
                r["name"],
                r["status"],
                r["response"]["status"],
                pick(
                    &r["assertionResults"],
                    &["lhsExpr", "rhsExpr", "rhsOperand", "operator", "status"]
                ),
                pick(&r["preRequestTestResults"], &["description", "status"]),
                pick(&r["postResponseTestResults"], &["description", "status"]),
                pick(&r["testResults"], &["description", "status"]),
            ])
        })
        .collect()
}

/// The keys of every object, by where it is (`results.response`…).
fn shape(value: &serde_json::Value, at: &str, out: &mut std::collections::BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                // Headers and bodies are the servers' and the clients'.
                if matches!(k.as_str(), "headers" | "data" | "query" | "json") {
                    out.insert(format!("{at}.{k}"));
                    continue;
                }
                let at = format!("{at}.{k}");
                out.insert(at.clone());
                shape(v, &at, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                shape(item, &format!("{at}[]"), out);
            }
        }
        _ => {}
    }
}

/// JUnit XML without what differs run to run: times, the timestamp, the
/// host.
fn junit_stable(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    loop {
        let next = [" time=\"", " timestamp=\"", " hostname=\""]
            .iter()
            .filter_map(|a| rest.find(a).map(|i| (i, a.len())))
            .min();
        let Some((i, len)) = next else {
            break;
        };
        out.push_str(&rest[..i]);
        let after = &rest[i + len..];
        let end = after.find('"').map_or(after.len(), |e| e + 1);
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn ide_report(root: &Path, data_file: &Path, bail: bool) -> runner::Report {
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
        data_file: Some(data_file.to_path_buf()),
        bail,
        ..Plan::default()
    };
    runner::run(&plan, &shared, &mut |_| {}).unwrap()
}

#[test]
fn nested_folders_data_files_and_reports_as_bruno_does() {
    use phpide_http::report::Kind;
    let server = TestServer::api();
    let base = server.url("");
    let bru = std::env::var("PHPIDE_BRUNO_CLI").ok();
    if bru.is_none() {
        eprintln!("BLOCKED: set PHPIDE_BRUNO_CLI=bru to compare with Bruno (the IDE's part runs)");
    }
    let order = [
        "b-folder/inner/i1",
        "b-folder/b1",
        "_under/u1",
        "A-folder/a1",
        "A-folder/a2",
        "10x/t1",
        "root2",
        "root1",
    ];
    for format in [Format::Yaml, Format::Bru] {
        let dir = std::env::temp_dir().join(format!(
            "phpide-bruno-nested-{format:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        write_nested_collection(&root, format, &base);
        let csv = dir.join("users.csv");
        std::fs::write(&csv, "user,other\nana, x\nbob,y\n").unwrap();
        let json = dir.join("users.json");
        std::fs::write(&json, "[{\"user\": \"cy\"}, {\"user\": \"di\", \"n\": 2}]").unwrap();
        for (data, users) in [(&csv, ["ana", "bob"]), (&json, ["cy", "di"])] {
            let report = ide_report(&root, data, false);
            // The IDE's run: two iterations in Bruno's order, the data's
            // user in each.
            assert_eq!(report.iterations, 2);
            let ran: Vec<(usize, String)> = report
                .requests
                .iter()
                .map(|r| {
                    let rel = r.path.strip_prefix(&root).unwrap().with_extension("");
                    (r.iteration, rel.to_string_lossy().into_owned())
                })
                .collect();
            let expected: Vec<(usize, String)> = (0..2)
                .flat_map(|i| order.iter().map(move |p| (i, p.to_string())))
                .collect();
            assert_eq!(ran, expected, "{format:?}");
            for r in &report.requests {
                let user = users[r.iteration];
                let tests: Vec<(&str, bool)> = r
                    .tests
                    .iter()
                    .map(|c| (c.name.as_str(), c.passed))
                    .collect();
                assert!(
                    tests.contains(&(&format!("{} user", r.name)[..], true)),
                    "{user}: {tests:?}"
                );
                assert!(r.asserts[1].passed, "{:?}", r.asserts);
                assert!(r.asserts.iter().all(|c| c.duration.is_some()));
                assert!(r.tests.iter().all(|c| c.duration.is_some()));
            }
            let ide_json: serde_json::Value =
                serde_json::from_str(&Kind::Json.render(&report)).unwrap();
            let ide_junit = Kind::Junit.render(&report);
            let ide_html = Kind::Html.render(&report);
            assert!(ide_junit.contains("<testcase name=\"res.status eq 201\" status=\"fail\""));
            let Some(bru) = &bru else {
                continue;
            };
            let reports = dir.join(format!(
                "bruno-{}",
                data.extension().unwrap().to_string_lossy()
            ));
            std::fs::create_dir_all(&reports).unwrap();
            let flag = if data == &csv {
                "--csv-file-path"
            } else {
                "--json-file-path"
            };
            let output = Command::new(bru)
                .arg("run")
                .args(["--env", "Local"])
                .args([flag, &data.to_string_lossy()])
                .arg("--reporter-json")
                .arg(reports.join("r.json"))
                .arg("--reporter-junit")
                .arg(reports.join("r.xml"))
                .arg("--reporter-html")
                .arg(reports.join("r.html"))
                .current_dir(&root)
                .output()
                .unwrap_or_else(|e| panic!("could not run {bru}: {e}"));
            let stdout = String::from_utf8_lossy(&output.stdout);
            let read = |name: &str| {
                std::fs::read_to_string(reports.join(name)).unwrap_or_else(|e| {
                    panic!(
                        "no {name} ({e}):\n{stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    )
                })
            };
            let bruno_json: serde_json::Value = serde_json::from_str(&read("r.json")).unwrap();
            // The same requests in the same order, with the same results.
            assert_eq!(
                outcomes(&ide_json),
                outcomes(&bruno_json),
                "{format:?} {}:\n{stdout}",
                data.display()
            );
            // The same summaries, iteration by iteration.
            let summaries = |v: &serde_json::Value| -> Vec<serde_json::Value> {
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|i| serde_json::json!([i["iterationIndex"], i["summary"]]))
                    .collect()
            };
            assert_eq!(summaries(&ide_json), summaries(&bruno_json));
            // The same keys everywhere.
            let (mut ours, mut theirs) = (Default::default(), Default::default());
            shape(&ide_json, "", &mut ours);
            shape(&bruno_json, "", &mut theirs);
            assert_eq!(ours, theirs, "{format:?}: the JSON reports' keys");
            // JUnit: the same XML but for times, timestamp and host.
            assert_eq!(junit_stable(&ide_junit), junit_stable(&read("r.xml")));
            // HTML: Bruno's page, the results in it.
            let bruno_html = read("r.html");
            let split = |html: &str| -> (String, String, serde_json::Value) {
                use base64::Engine;
                let start = html.find("decodeBase64('").unwrap() + "decodeBase64('".len();
                let end = start + html[start..].find('\'').unwrap();
                let data = base64::engine::general_purpose::STANDARD
                    .decode(&html[start..end])
                    .unwrap();
                (
                    html[..start].to_string(),
                    html[end..].to_string(),
                    serde_json::from_slice(&data).unwrap(),
                )
            };
            let (a_head, a_tail, a_data) = split(&ide_html);
            let (b_head, b_tail, b_data) = split(&bruno_html);
            assert_eq!(a_head, b_head);
            assert_eq!(a_tail, b_tail);
            assert_eq!(a_data["environment"], b_data["environment"]);
            assert_eq!(
                outcomes(&a_data["results"]),
                outcomes(&b_data["results"]),
                "the HTML reports' results"
            );
            let (mut ours, mut theirs) = (Default::default(), Default::default());
            shape(&a_data, "", &mut ours);
            shape(&b_data, "", &mut theirs);
            ours.remove(".version");
            theirs.remove(".version");
            assert_eq!(ours, theirs, "{format:?}: the HTML reports' keys");
        }
        // Bail: the first failure (A2's assertion) ends the run; Bruno
        // lists the requests and the iteration it did not get to.
        let report = ide_report(&root, &csv, true);
        let skipped = report.requests.iter().filter(|r| r.skipped).count();
        assert_eq!((report.requests.len(), skipped), (16, 11), "{format:?}");
        if let Some(bru) = &bru {
            let out = dir.join("bail.json");
            let output = Command::new(bru)
                .arg("run")
                .args(["--env", "Local", "--bail"])
                .args(["--csv-file-path", &csv.to_string_lossy()])
                .arg("--reporter-json")
                .arg(&out)
                .current_dir(&root)
                .output()
                .unwrap();
            let text = std::fs::read_to_string(&out).unwrap_or_else(|e| {
                panic!(
                    "no report ({e}): {}",
                    String::from_utf8_lossy(&output.stdout)
                )
            });
            let bruno: serde_json::Value = serde_json::from_str(&text).unwrap();
            let ours: serde_json::Value =
                serde_json::from_str(&Kind::Json.render(&report)).unwrap();
            assert_eq!(outcomes(&ours), outcomes(&bruno), "{format:?}: bail");
            let summaries = |v: &serde_json::Value| -> Vec<serde_json::Value> {
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["summary"].clone())
                    .collect()
            };
            assert_eq!(summaries(&ours), summaries(&bruno), "{format:?}: bail");
            let (mut a, mut b) = (Default::default(), Default::default());
            shape(&ours, "", &mut a);
            shape(&bruno, "", &mut b);
            assert_eq!(a, b, "{format:?}: the bail report's keys");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A collection for `bru run`'s options (L-30): requests with their own
/// tags and a folder's (`f`, tag `ftag`), with tests or without (a
/// `test(` in a comment or a method call does not count), a failed
/// assertion, deep and thrown errors in tests, and bodies and headers
/// for the reports to leave out.
fn write_options_collection(root: &Path, format: Format, base: &str) -> Collection {
    use phpide_http::collection::File;
    use phpide_http::model::Folder;
    let c = create_collection(root, "Options API", format).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let c = Collection::load(root).unwrap();
    let mut environment = Environment::default();
    environment.vars.push(EnvVar::new("baseUrl", base));
    ops::save_environment(&c, &env, &environment).unwrap();
    std::fs::create_dir_all(root.join("f")).unwrap();
    File::new(
        format,
        Folder {
            name: "F".into(),
            seq: Some(1),
            tags: vec!["ftag".into()],
            ..Folder::default()
        },
    )
    .save(&root.join("f").join(format.folder_file()))
    .unwrap();
    let request = |name: &str, seq: i64, tags: &[&str]| {
        let mut r = Request::new(name, "post", format!("{{{{baseUrl}}}}/echo?r={name}"));
        r.query = vec![KeyValue::new("r", name)];
        r.seq = Some(seq);
        r.tags = tags.iter().map(|t| t.to_string()).collect();
        r.headers.push(KeyValue::new("X-Trace", name));
        r.body.mode = BodyMode::Json;
        r.body.json = format!("{{\"name\": \"{name}\"}}");
        r
    };
    let mut requests = Vec::new();
    // In the folder: its tag, and one of its own.
    let mut i1 = request("I1", 1, &[]);
    i1.tests = "test('i1', () => expect(res.status).to.equal(200));".into();
    requests.push(("f/i1", i1));
    let mut i2 = request("I2", 2, &["skip"]);
    assert_that(&mut i2, "res.status", "eq 200");
    requests.push(("f/i2", i2));
    // The failures: a test of a post-response script, deep, thrown.
    let mut p4 = request("P4", 1, &["api"]);
    p4.script_res = "test ('spaced', () => expect(res.status).to.equal(201));".into();
    p4.tests = [
        "test('deep', () => expect(res.body.query).to.eql({ r: 'x' }));",
        "test('thrown', () => { const n = null; return n.x; });",
        "test('ok', () => expect(res.status).to.equal(200));",
        "test('assert', () => { assert.equal(res.status, 202); });",
    ]
    .join("\n");
    requests.push(("p4", p4));
    // No tests at all.
    requests.push(("p1", request("P1", 2, &[])));
    // An assertion.
    let mut p2 = request("P2", 3, &["api"]);
    assert_that(&mut p2, "res.body.json.name", "eq P2");
    requests.push(("p2", p2));
    // `test(` that is not a test, and a disabled assertion.
    let mut p3 = request("P3", 4, &["api", "slow"]);
    p3.tests = "// test('commented', () => {});\n/* test('block') */\nconst o = { test: () => 1 };\no.test();\nconst s = \"test()\" + 'test(' + `test()`;".into();
    assert_that(&mut p3, "res.status", "eq 200");
    p3.assertions[0].enabled = false;
    requests.push(("p3", p3));
    for (file, r) in requests {
        File::new(format, r)
            .save(&root.join(format!("{file}.{}", format.ext())))
            .unwrap();
    }
    Collection::load(root).unwrap()
}

fn ide_report_with(plan: Plan) -> runner::Report {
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
    runner::run(&plan, &shared, &mut |_| {}).unwrap()
}

/// `bru run` with `args`, its JSON report (and JUnit XML).
fn bruno_report(bru: &str, root: &Path, args: &[&str]) -> (serde_json::Value, String) {
    let json = root.join("../bruno.json.out");
    let xml = root.join("../bruno.xml.out");
    let output = Command::new(bru)
        .arg("run")
        .args(["--env", "Local"])
        .args(args)
        .arg("--reporter-json")
        .arg(&json)
        .arg("--reporter-junit")
        .arg(&xml)
        .current_dir(root)
        .output()
        .unwrap_or_else(|e| panic!("could not run {bru}: {e}"));
    let text = std::fs::read_to_string(&json).unwrap_or_else(|e| {
        panic!(
            "no report for {args:?} ({e}):\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let _ = std::fs::remove_file(&json);
    let junit = std::fs::read_to_string(&xml).unwrap_or_default();
    let _ = std::fs::remove_file(&xml);
    (serde_json::from_str(&text).unwrap(), junit)
}

/// The names of the results, in order.
fn names(iterations: &serde_json::Value) -> Vec<String> {
    iterations
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|it| it["results"].as_array().cloned().unwrap_or_default())
        .map(|r| r["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// What the reports kept of each result's headers and bodies: whether
/// there are headers (and which of Content-Type and X-Trace), and a body.
fn kept(iterations: &serde_json::Value) -> Vec<serde_json::Value> {
    let headers = |v: Option<&serde_json::Value>| -> serde_json::Value {
        match v {
            None => "absent".into(),
            Some(serde_json::Value::Null) => "null".into(),
            Some(serde_json::Value::Object(map)) => {
                let mut names: Vec<String> = map
                    .keys()
                    .map(|k| k.to_lowercase())
                    .filter(|k| k == "content-type" || k == "x-trace")
                    .collect();
                names.sort();
                serde_json::json!(names)
            }
            Some(other) => other.clone(),
        }
    };
    iterations
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|it| it["results"].as_array().cloned().unwrap_or_default())
        .map(|r| {
            serde_json::json!([
                r["name"],
                headers(r["request"].get("headers")),
                r["request"].get("data").is_some(),
                headers(r["response"].get("headers")),
                r["response"].get("data").is_some(),
            ])
        })
        .collect()
}

/// The failed tests' details as `--sandbox developer` reports them: the
/// keys in order, `actual`, `expected`, the error's name and whether
/// there is a stack.
fn details(iterations: &serde_json::Value) -> Vec<serde_json::Value> {
    iterations
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|it| it["results"].as_array().cloned().unwrap_or_default())
        .flat_map(|r| {
            [
                "preRequestTestResults",
                "postResponseTestResults",
                "testResults",
            ]
            .iter()
            .flat_map(|k| r[*k].as_array().cloned().unwrap_or_default())
            .filter(|t| t["status"] == "fail")
            .map(|t| {
                let keys: Vec<&String> = t.as_object().unwrap().keys().collect();
                serde_json::json!([
                    t["description"],
                    keys,
                    t.get("actual"),
                    t.get("expected"),
                    t["errorName"],
                    t["stack"].is_string(),
                ])
            })
            .collect::<Vec<_>>()
        })
        .collect()
}

/// The JUnit XML's suites, stable and sorted (parallel iterations end in
/// any order).
fn junit_suites(xml: &str) -> Vec<String> {
    let stable = junit_stable(xml);
    let mut suites: Vec<String> = stable
        .split("<testsuite ")
        .skip(1)
        .map(|s| s.to_string())
        .collect();
    suites.sort();
    suites
}

#[test]
fn run_options_as_bruno_does() {
    use phpide_http::report::{Kind, ReportOptions};
    let server = TestServer::api();
    let base = server.url("");
    let bru = std::env::var("PHPIDE_BRUNO_CLI").ok();
    if bru.is_none() {
        eprintln!("BLOCKED: set PHPIDE_BRUNO_CLI=bru to compare with Bruno (the IDE's part runs)");
    }
    let json_of = |report: &runner::Report| -> serde_json::Value {
        serde_json::from_str(&Kind::Json.render(report)).unwrap()
    };
    let words = |list: &[&str]| list.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    for format in [Format::Yaml, Format::Bru] {
        let dir = std::env::temp_dir().join(format!(
            "phpide-bruno-options-{format:?}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("api");
        write_options_collection(&root, format, &base);
        let csv = dir.join("rows.csv");
        std::fs::write(&csv, "k\n1\n2\n3\n").unwrap();
        let plan = Plan {
            collection: root.clone(),
            environment: Some("Local".into()),
            ..Plan::default()
        };

        // --tags, --exclude-tags (a folder's tags count), --tests-only.
        let cases: Vec<(Plan, Vec<&str>, Vec<&str>)> = vec![
            (
                Plan {
                    tags: words(&["api", "ftag"]),
                    exclude_tags: words(&["skip"]),
                    ..plan.clone()
                },
                vec!["--tags=api,ftag", "--exclude-tags=skip"],
                vec!["I1", "P4", "P2", "P3"],
            ),
            (
                Plan {
                    tags: words(&["ftag"]),
                    ..plan.clone()
                },
                vec!["--tags=ftag"],
                vec!["I1", "I2"],
            ),
            (
                Plan {
                    exclude_tags: words(&["api"]),
                    ..plan.clone()
                },
                vec!["--exclude-tags=api"],
                vec!["I1", "I2", "P1"],
            ),
            (
                Plan {
                    tests_only: true,
                    ..plan.clone()
                },
                vec!["--tests-only"],
                vec!["I1", "I2", "P4", "P2"],
            ),
        ];
        for (plan, args, expected) in &cases {
            let ours = json_of(&ide_report_with(plan.clone()));
            assert_eq!(names(&ours), *expected, "{format:?} {args:?}");
            if let Some(bru) = &bru {
                let (theirs, _) = bruno_report(bru, &root, args);
                assert_eq!(outcomes(&ours), outcomes(&theirs), "{format:?} {args:?}");
            }
        }

        // The reports without headers and bodies: Bruno cleans the results
        // after each request it sends, so what bail skipped after the last
        // one keeps its `null`s.
        let skips: Vec<(ReportOptions, bool, Vec<&str>)> = vec![
            (
                ReportOptions {
                    skip_all_headers: true,
                    skip_response_body: true,
                    ..ReportOptions::default()
                },
                false,
                vec![
                    "--reporter-skip-all-headers",
                    "--reporter-skip-response-body",
                ],
            ),
            (
                ReportOptions {
                    skip_headers: words(&["X-Trace", "content-type"]),
                    skip_request_body: true,
                    ..ReportOptions::default()
                },
                true,
                vec![
                    "--bail",
                    "--reporter-skip-headers",
                    "X-Trace",
                    "content-type",
                    "--reporter-skip-request-body",
                ],
            ),
            (
                ReportOptions {
                    skip_request_body: true,
                    skip_response_body: true,
                    skip_all_headers: true,
                    ..ReportOptions::default()
                },
                true,
                vec![
                    "--bail",
                    "--reporter-skip-all-headers",
                    "--reporter-skip-body",
                ],
            ),
        ];
        for (reporter, bail, args) in &skips {
            let report = ide_report_with(Plan {
                reporter: reporter.clone(),
                bail: *bail,
                ..plan.clone()
            });
            let ours = json_of(&report);
            if *bail {
                // P4 fails: P1, P2 and P3 are skipped, as they were.
                assert_eq!(kept(&ours)[3][1], "null", "{format:?} {args:?}");
            } else {
                assert_eq!(kept(&ours)[0][1], serde_json::json!([]));
            }
            if let Some(bru) = &bru {
                let (theirs, _) = bruno_report(bru, &root, args);
                assert_eq!(kept(&ours), kept(&theirs), "{format:?} {args:?}");
                assert_eq!(outcomes(&ours), outcomes(&theirs), "{format:?} {args:?}");
            }
        }

        // Failed tests with actual, expected and the stack, as
        // `--sandbox developer` reports them; without, as the safe one.
        let report = ide_report_with(Plan {
            reporter: ReportOptions {
                failure_details: true,
                ..ReportOptions::default()
            },
            ..plan.clone()
        });
        let ours = json_of(&report);
        let found = details(&ours);
        assert_eq!(found.len(), 4, "{found:#?}");
        assert_eq!(found[0][2], 200);
        assert_eq!(found[0][3], 201);
        assert_eq!(found[2][4], "TypeError");
        let plain = details(&json_of(&ide_report_with(plan.clone())));
        assert_eq!(
            plain[0][1],
            serde_json::json!(["description", "status", "error", "uid"])
        );
        if let Some(bru) = &bru {
            let (theirs, _) = bruno_report(bru, &root, &["--sandbox", "developer"]);
            assert_eq!(found, details(&theirs), "{format:?}: --sandbox developer");
            let (theirs, _) = bruno_report(bru, &root, &[]);
            assert_eq!(
                plain,
                details(&theirs),
                "{format:?}: the safe sandbox's details"
            );
        }

        // Parallel iterations: the same results, iteration by iteration;
        // JUnit's suites in the order they ended.
        let report = ide_report_with(Plan {
            data_file: Some(csv.clone()),
            parallel: true,
            ..plan.clone()
        });
        assert_eq!(report.iterations, 3);
        let ours = json_of(&report);
        assert_eq!(names(&ours).len(), 18);
        let sequential = json_of(&ide_report_with(Plan {
            data_file: Some(csv.clone()),
            ..plan.clone()
        }));
        assert_eq!(outcomes(&ours), outcomes(&sequential));
        let ide_junit = Kind::Junit.render(&report);
        if let Some(bru) = &bru {
            let csv = csv.to_string_lossy();
            let (theirs, junit) =
                bruno_report(bru, &root, &["--parallel", "--csv-file-path", &csv]);
            assert_eq!(outcomes(&ours), outcomes(&theirs), "{format:?}: --parallel");
            assert_eq!(junit_suites(&ide_junit), junit_suites(&junit));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
