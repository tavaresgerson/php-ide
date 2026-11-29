//! Bruno runs what the IDE writes (Phase 19 gate): collections made with
//! the IDE's operations, in both formats, run by the Bruno CLI against the
//! test API — an environment with a secret, Bearer and OAuth 2 (client
//! credentials), JSON and form bodies, each request with an assertion.
//!
//! Runs when `PHPIDE_BRUNO_CLI` names the `bru` command (CI installs
//! `@usebruno/cli`); prints BLOCKED and passes otherwise.

use std::path::Path;
use std::process::Command;

use phpide_http::collection::{create_collection, Collection, Format};
use phpide_http::model::{
    Assertion, Auth, AuthMode, BodyMode, EnvVar, Environment, KeyValue, OAuth2, Request,
};
use phpide_http::ops;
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
