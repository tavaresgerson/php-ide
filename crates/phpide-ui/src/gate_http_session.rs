//! Gate of L-27 and L-29 — what the HTTP Client keeps between runs of the
//! IDE and the scripts' Node side — against a local API
//! (`phpide_http::testing::TestServer::api`): a send that gets a cookie,
//! an OAuth 2 token and a runtime variable, "Verify TLS" turned off in the
//! request tab, all of it back after the IDE starts again (a new app on
//! the same project) and cleared in the Session dialog; a global
//! environment made in its dialog feeding a request whose tests `require`
//! a package of the collection's `node_modules` and change the global
//! environment; the scripts' limits set in the Session dialog.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{create_collection, Collection, Format};
use phpide_http::model::*;
use phpide_http::ops;
use phpide_http::testing::{TestServer, ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET};

use crate::http_client::tabs::Outcome;
use crate::http_client::{apply, Action};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

/// Replaces the text of the field named `label` drawn last.
fn fill(h: &mut H, label: &str, text: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no field {label}"))
        .click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

/// Opens the request at `path` and sends it; returns the response's
/// status and body.
fn send(h: &mut H, path: &Path) -> (u16, serde_json::Value) {
    assert!(crate::http_client::open_request(h.state_mut(), path));
    h.run_steps(3);
    button(h, "Send");
    step_until(h, "the response", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    h.run_steps(3);
    match &h.state().http.tabs.active_tab().unwrap().outcome {
        Some(Outcome::Done(exchange)) => (
            exchange.response.status,
            serde_json::from_slice(&exchange.response.body).unwrap_or(serde_json::Value::Null),
        ),
        Some(Outcome::Failed(e)) => panic!("the request failed: {e}"),
        None => unreachable!(),
    }
}

/// The IDE on `project`, its collections found.
fn open(project: &Path) -> H {
    let mut h = harness(project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    h.run_steps(3);
    h
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    (dir, project)
}

#[test]
fn gate_http_session_is_kept_between_runs_of_the_ide() {
    let server = TestServer::api();
    let (_dir, project) = project();
    let root = project.join("http/Shop API");
    let c = create_collection(&root, "Shop API", Format::Bru).unwrap();
    let mut defaults = Defaults::default();
    defaults
        .vars_req
        .push(Variable::new("base", server.url("")));
    ops::set_collection_defaults(&c, &defaults).unwrap();
    // Login: an OAuth 2 token, a cookie and a runtime variable.
    let mut login = Request::new("Login", "GET", "{{base}}/cookie/set");
    login.auth = Auth {
        mode: AuthMode::OAuth2,
        oauth2: Some(OAuth2 {
            grant_type: "client_credentials".into(),
            access_token_url: "{{base}}/token".into(),
            client_id: CLIENT_ID.into(),
            client_secret: CLIENT_SECRET.into(),
            ..OAuth2::default()
        }),
        ..Auth::default()
    };
    login.script_res = "bru.setVar('user', 'ana');".into();
    let login = ops::create_request(&c, &root, login).unwrap();
    let c = Collection::load(&root).unwrap();
    let echo = ops::create_request(
        &c,
        &root,
        Request::new("Echo", "GET", "{{base}}/echo?user={{user}}"),
    )
    .unwrap();

    let mut h = open(&project);
    let (status, _) = send(&mut h, &login);
    assert_eq!(status, 200);
    // "Verify TLS" off, in the request's Settings.
    click(&mut h, "Settings");
    click(&mut h, "Verify TLS certificates");
    h.run_steps(3);
    assert!(!h.state().http.verify_tls(&root));
    no_unnamed_controls(&h, "the request's settings");
    let close = h.state().http.tabs.tabs.len();
    for i in (0..close).rev() {
        crate::http_client::close_tab(h.state_mut(), i);
    }
    drop(h);

    // The IDE starts again on the project.
    let mut h = open(&project);
    assert!(!h.state().http.verify_tls(&root), "Verify TLS is kept");
    let (status, body) = send(&mut h, &echo);
    assert_eq!(status, 200);
    assert_eq!(body["query"]["user"], "ana", "the runtime variable is kept");
    assert_eq!(
        body["headers"]["cookie"], "session=abc123",
        "the cookie is sent again"
    );
    let tokens = h.state().http.session.lock().unwrap().tokens_of(&root);
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].1.access_token, ACCESS_TOKEN);
    let local = std::fs::read_to_string(project.join(phpide_http::secrets::LOCAL_FILE)).unwrap();
    assert!(
        local.contains(ACCESS_TOKEN),
        "the token is with the secrets"
    );
    assert!(std::fs::read_to_string(project.join(".gitignore"))
        .unwrap()
        .contains(phpide_http::secrets::LOCAL_FILE));

    // The Session dialog shows and clears them.
    let ctx = h.ctx.clone();
    apply(h.state_mut(), &ctx, Action::Session(root.clone()));
    h.run_steps(5);
    assert!(h.query_by_label("Delete cookie session").is_some());
    no_unnamed_controls(&h, "the Session dialog");
    button(&mut h, "Clear Cookies");
    assert!(h.query_by_label("Delete cookie session").is_none());
    click(&mut h, "OAuth 2 Tokens");
    assert!(h.query_by_label("Delete token").is_some());
    button(&mut h, "Clear Tokens");
    click(&mut h, "Variables");
    button(&mut h, "Clear Runtime Variables");
    click(&mut h, "Settings");
    click(&mut h, "Verify TLS certificates");
    fill(&mut h, "Script time limit (s)", "12");
    fill(&mut h, "Script memory limit (MiB)", "64");
    button(&mut h, "Apply");
    no_unnamed_controls(&h, "the Session dialog's settings");
    button(&mut h, "Close");
    assert!(h.state().http.session_dialog.is_none());
    drop(h);

    let h = open(&project);
    let mut session = h.state().http.session.lock().unwrap();
    assert!(session.jar(&root).lock().unwrap().cookies().is_empty());
    assert!(session.tokens_of(&root).is_empty());
    assert!(session.runtime(&root).is_empty());
    assert!(session.verify_tls(&root));
    let limits = session.limits(&root);
    assert_eq!(limits.timeout, std::time::Duration::from_secs(12));
    assert_eq!(limits.memory, 64 << 20);
    drop(session);
    // Nothing of it went into the collection.
    let files: Vec<String> = walk(&root);
    assert!(
        files
            .iter()
            .all(|f| !f.contains("abc123") && !f.contains(ACCESS_TOKEN)),
        "{files:?}"
    );
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(std::fs::read_to_string(&p).unwrap_or_default());
        }
    }
    out
}

#[test]
fn gate_http_global_environments_and_npm_packages_in_scripts() {
    let server = TestServer::api();
    let (_dir, project) = project();
    let root = project.join("http/Shop API");
    let c = create_collection(&root, "Shop API", Format::Yaml).unwrap();
    // A package of the collection's node_modules (as `npm install` leaves
    // it), with a dependency of its own.
    let nm = root.join("node_modules");
    for (file, text) in [
        ("slugify/package.json", r#"{"name": "slugify", "main": "./lib/index.js", "dependencies": {"lower": "1"}}"#),
        ("slugify/lib/index.js", "const lower = require('lower');\nmodule.exports = (s) => lower(s).trim().replace(/[^a-z0-9]+/g, '-');"),
        ("lower/package.json", r#"{"name": "lower", "exports": {".": {"require": "./cjs.js", "import": "./esm.mjs"}}}"#),
        ("lower/cjs.js", "module.exports = (s) => String(s).toLowerCase();"),
        ("lower/esm.mjs", "export default (s) => String(s).toLowerCase();"),
    ] {
        let path = nm.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut r = Request::new("Global", "GET", "{{gbase}}/echo?region={{region}}");
    r.tests = r#"
const slugify = require('slugify');
const crypto = require('crypto');
test('npm package', () => expect(slugify('Olá Mundo Novo')).to.equal('ol-mundo-novo'));
test('global variable', () => expect(res.body.query.region).to.equal('eu'));
test('node crypto', () => expect(crypto.createHash('sha1').update('x').digest('hex')).to.equal('11f6ad8ec52a2984abaafd7c3b516503785c2072'));
const r = await bru.sendRequest({ url: bru.interpolate('{{gbase}}/echo'), params: { from: 'script' } });
test('sendRequest', () => expect(r.data.query.from).to.equal('script'));
bru.setGlobalEnvVar('region', 'us');
"#
    .into();
    let request = ops::create_request(&c, &root, r).unwrap();

    let mut h = open(&project);
    assert!(crate::http_client::open_request(h.state_mut(), &request));
    h.run_steps(3);
    // A global environment, made in its dialog (the request tab's button).
    button(&mut h, "Global Environments…");
    fill(&mut h, "New global environment name", "Shared");
    button(&mut h, "Add Global Environment");
    fill(&mut h, "New variable name", "gbase");
    fill(&mut h, "Variable 1 value", &server.url(""));
    fill(&mut h, "New variable name", "region");
    fill(&mut h, "Variable 2 value", "eu");
    no_unnamed_controls(&h, "the Global Environments dialog");
    button(&mut h, "Save");
    assert!(h.state().http.globals_dialog.is_none());
    {
        let session = h.state().http.session.lock().unwrap();
        assert_eq!(session.globals.active.as_deref(), Some("Shared"));
        assert_eq!(
            session.globals.vars().get("region"),
            Some(&serde_json::json!("eu"))
        );
    }

    let (status, body) = send(&mut h, &request);
    assert_eq!(status, 200);
    assert_eq!(body["query"]["region"], "eu");
    let tab = h.state().http.tabs.active_tab().unwrap();
    let results: Vec<(String, bool, Option<String>)> = tab
        .results
        .tests
        .iter()
        .map(|t| (t.name.clone(), t.passed, t.error.clone()))
        .collect();
    assert!(tab.results.errors.is_empty(), "{:?}", tab.results.errors);
    assert_eq!(results.len(), 4, "{results:?}");
    assert!(results.iter().all(|t| t.1), "{results:?}");
    // The script's change is saved with the global environments.
    let file = h
        .state()
        .http
        .session
        .lock()
        .unwrap()
        .store()
        .unwrap()
        .globals_file()
        .to_path_buf();
    let saved = phpide_http::globals::GlobalEnvironments::load(&file);
    assert_eq!(saved.vars().get("region"), Some(&serde_json::json!("us")));
    // The global environment picker of the request tab.
    assert!(h.query_by_label("Global environment").is_some());
}
