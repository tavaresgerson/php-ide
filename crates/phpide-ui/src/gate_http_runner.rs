//! Gate of Phase 20 — scripts, assertions, tests and the collection runner
//! — against a local API (`phpide_http::testing::TestServer::api`): a
//! login whose post-response script keeps the token that the requests
//! after it send (the collection's Bearer `{{token}}`), assertions and
//! tests in the request tab and its response, a collection run in the Run
//! tool window with one failing assertion, Rerun Failed, and the failed
//! check opening its request; a request moved by drag and drop, the
//! collection's settings, and a GraphQL query completed from the schema
//! read by introspection.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{create_collection, Collection, File, Format};
use phpide_http::model::*;
use phpide_http::ops;
use phpide_http::testing::{TestServer, ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET};
use phpide_run::config::RunKind;
use phpide_run::session::SessionState;

use crate::http_client::tabs::Outcome;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

/// Clicks a point of the screen (for a widget only partly visible).
fn click_at(h: &mut H, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Clicks a section of the request tab (its label may have a count:
/// "Assert 2").
fn section(h: &mut H, name: &str) {
    let prefix = format!("{name} ");
    h.query_all_by_label_contains(name)
        .rfind(|n| {
            n.accesskit_node()
                .label()
                .is_some_and(|l| l == name || l.starts_with(&prefix))
        })
        .unwrap_or_else(|| panic!("no section {name}"))
        .click();
    h.run_steps(3);
}

fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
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

fn assertion(expression: &str, value: &str) -> Assertion {
    Assertion {
        expression: expression.into(),
        value: value.into(),
        enabled: true,
        ..Assertion::default()
    }
}

/// The screen rectangle of the node named `label`.
fn bounds(h: &H, label: &str) -> egui::Rect {
    let b = h
        .get_by_label(label)
        .accesskit_node()
        .bounding_box()
        .unwrap_or_else(|| panic!("{label} has no bounds"));
    egui::Rect::from_min_max(
        egui::pos2(b.x0 as f32, b.y0 as f32),
        egui::pos2(b.x1 as f32, b.y1 as f32),
    )
}

/// Drags with the mouse from `from` to `to`, in small steps.
fn drag(h: &mut H, from: egui::Pos2, to: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(1);
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(
            from + (to - from) * (i as f32 / 6.0),
        ));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.run_steps(3);
}

/// Opens the request at `path` and sends it; returns its status.
fn send(h: &mut H, path: &Path) -> u16 {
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
        Some(Outcome::Done(exchange)) => exchange.response.status,
        Some(Outcome::Failed(e)) => panic!("the request failed: {e}"),
        None => unreachable!(),
    }
}

/// Waits for the selected Run session to end; returns its test tree's
/// (total, failed).
fn wait_run(h: &mut H) -> (usize, usize) {
    step_until(h, "the run", |h| {
        let rd = &h.state().rd;
        rd.selected.is_some_and(|id| {
            rd.manager.session(id).is_some_and(|s| !s.state.is_live())
                && rd.test_trees.contains_key(&id)
        })
    });
    h.run_steps(3);
    let rd = &h.state().rd;
    let id = rd.selected.unwrap();
    assert_eq!(
        rd.manager.session(id).unwrap().state,
        SessionState::Finished
    );
    let stats = rd.test_trees[&id].stats();
    (stats.total, stats.failed)
}

/// The collection: Login, Secure and a request with a failing check.
fn collection(dir: &Path, base: &str) -> (PathBuf, [PathBuf; 3]) {
    let root = dir.join("http/Shop API");
    let c = create_collection(&root, "Shop API", Format::Yaml).unwrap();
    let mut defaults = Defaults::default();
    defaults.vars_req.push(Variable::new("base", base));
    defaults.auth = Auth {
        mode: AuthMode::Bearer,
        bearer: Some("{{token}}".into()),
        ..Auth::default()
    };
    ops::set_collection_defaults(&c, &defaults).unwrap();

    let mut login = Request::new("Login", "POST", "{{base}}/token");
    login.auth.mode = AuthMode::None;
    login.body.mode = BodyMode::FormUrlEncoded;
    login.body.form_urlencoded = vec![
        KeyValue::new("grant_type", "client_credentials"),
        KeyValue::new("client_id", CLIENT_ID),
        KeyValue::new("client_secret", CLIENT_SECRET),
    ];
    login.script_res =
        "bru.setVar('token', res.body.access_token);\nconsole.log('logged in');".into();
    login.assertions.push(assertion("res.status", "eq 200"));
    login.tests =
        "test('has a token', () => expect(res.body.access_token).to.be.a('string'));".into();
    let login = ops::create_request(&c, &root, login).unwrap();

    let c = Collection::load(&root).unwrap();
    let mut secure = Request::new("Secure", "GET", "{{base}}/secure");
    secure.auth.mode = AuthMode::Inherit;
    secure.assertions.push(assertion("res.status", "eq 200"));
    secure
        .assertions
        .push(assertion("res.body.secret", "eq the data"));
    let secure = ops::create_request(&c, &root, secure).unwrap();

    let c = Collection::load(&root).unwrap();
    let mut broken = Request::new("Broken check", "GET", "{{base}}/echo");
    broken.auth.mode = AuthMode::Inherit;
    broken.assertions.push(assertion("res.status", "eq 201"));
    let broken = ops::create_request(&c, &root, broken).unwrap();
    (root, [login, secure, broken])
}

#[test]
fn gate_http_runner_scripts_checks_and_runs() {
    let server = TestServer::api();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    let (root, [login, secure, broken]) = collection(&project, &server.url(""));
    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    h.run_steps(3);

    // Drag and drop: Broken check goes before Secure.
    h.state_mut().http.tree.expanded.insert(root.clone());
    h.run_steps(3);
    let from = bounds(&h, "Broken check").center();
    let target = bounds(&h, "Secure");
    drag(
        &mut h,
        from,
        egui::pos2(target.center().x, target.top() + 3.0),
    );
    let order: Vec<String> = Collection::load(&root)
        .unwrap()
        .entries
        .iter()
        .map(|e| e.name())
        .collect();
    assert_eq!(
        order,
        ["Login", "Broken check", "Secure"],
        "{}",
        h.state().http.status
    );

    // Before logging in, Secure's assertions fail and the Tests section of
    // the response shows them.
    assert_eq!(send(&mut h, &secure), 401);
    {
        let tab = h.state().http.tabs.active_tab().unwrap();
        assert!(tab.results.failed());
        assert_eq!(tab.results.score(), (0, 2));
        assert_eq!(
            tab.response_section,
            crate::http_client::tabs::ResponseSection::Tests
        );
    }
    assert!(h
        .query_all_by_label_contains("expected 401 to equal 200")
        .next()
        .is_some());
    no_unnamed_controls(&h, "the response's Tests section");

    // Login: its script keeps the token; its assertion and test pass.
    assert_eq!(send(&mut h, &login), 200);
    {
        let tab = h.state().http.tabs.active_tab().unwrap();
        assert!(!tab.results.failed(), "{:#?}", tab.results);
        assert_eq!(tab.results.score(), (2, 2));
        assert_eq!(tab.results.logs[0].text, "logged in");
    }
    let runtime = h.state().http.session.lock().unwrap().runtime(&root);
    assert_eq!(runtime["token"], serde_json::json!(ACCESS_TOKEN));
    for name in ["Script", "Assert", "Tests"] {
        section(&mut h, name);
        no_unnamed_controls(&h, &format!("the {name} section"));
    }
    section(&mut h, "Script");
    assert!(h.query_by_label("Post-response script").is_some());

    // Secure now sends the token; an assertion added in the tab is saved.
    assert_eq!(send(&mut h, &secure), 200);
    assert_eq!(
        h.state().http.tabs.active_tab().unwrap().results.score(),
        (2, 2)
    );
    section(&mut h, "Assert");
    button(&mut h, "Add Assertion");
    assert!(h.query_by_label("Assertion 3 expression").is_some());
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(3);
    let saved = File::<Request>::open(Format::Yaml, &secure).unwrap().value;
    assert_eq!(saved.assertions.len(), 3);
    assert_eq!(saved.assertions[2].value, "eq 200");

    // The runtime variables can be cleared.
    section(&mut h, "Vars");
    button(&mut h, "Clear Runtime Variables");
    assert!(h
        .state()
        .http
        .session
        .lock()
        .unwrap()
        .runtime(&root)
        .is_empty());

    // The collection's settings: a pre-request script for every request.
    h.get_all_by_label("Shop API")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the collection row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Collection Settings…");
    h.run_steps(3);
    section(&mut h, "Script");
    no_unnamed_controls(&h, "the Collection Settings dialog");
    fill(
        &mut h,
        "Pre-request script",
        "bru.setVar('fromCollection', req.getName());",
    );
    // Save writes the settings and closes the dialog.
    button(&mut h, "Save");
    assert!(h.state().http.settings_dialog.is_none());
    let saved = std::fs::read_to_string(root.join("opencollection.yml")).unwrap();
    assert!(saved.contains("fromCollection"), "{saved}");

    // Run Collection from the tree: Login gets the token for the others.
    h.get_all_by_label("Shop API")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the collection row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Run Collection");
    assert!(h.state().tw.is_visible(ToolWindow::Run));
    let config = h
        .state()
        .rd
        .temporary
        .last()
        .cloned()
        .expect("a temporary configuration");
    assert!(matches!(config.kind, RunKind::HttpCollection { .. }));
    // Login: assertion + test; Broken check: 1 assertion; Secure: 3.
    assert_eq!(wait_run(&mut h), (6, 1));
    let output = {
        let rd = &h.state().rd;
        rd.manager
            .session(rd.selected.unwrap())
            .unwrap()
            .output()
            .to_string()
    };
    assert!(
        output.contains("Requests:   2 passed, 1 failed, 0 skipped, 3 total"),
        "{output}"
    );
    assert!(output.contains("[log] logged in"), "{output}");
    // The collection's script ran before each request.
    let runtime = h.state().http.session.lock().unwrap().runtime(&root);
    assert_eq!(runtime["fromCollection"], serde_json::json!("Secure"));
    h.run_steps(2);
    no_unnamed_controls(&h, "the Run tool window");

    // Rerun Failed runs Broken check alone.
    button(&mut h, "Rerun Failed Tests");
    assert_eq!(wait_run(&mut h), (1, 1));
    let rerun = {
        let rd = &h.state().rd;
        rd.manager
            .session(rd.selected.unwrap())
            .unwrap()
            .config
            .clone()
    };
    match &rerun.kind {
        RunKind::HttpCollection { requests, .. } => {
            assert_eq!(requests, &vec![PathBuf::from("Broken check.yml")])
        }
        other => panic!("{other:?}"),
    }

    // The failed check opens its request.
    click(&mut h, "res.status: eq 201");
    h.run_steps(2);
    click(&mut h, &broken.display().to_string());
    assert_eq!(
        h.state().http.tabs.active_tab().map(|t| t.path.clone()),
        Some(broken)
    );

    // GraphQL: the schema by introspection, then completion from it.
    let c = Collection::load(&root).unwrap();
    let mut query = Request::new("Users query", "POST", "{{base}}/graphql");
    query.auth.mode = AuthMode::None;
    query.kind = "graphql".into();
    query.body.mode = BodyMode::GraphQl;
    let query = ops::create_request(&c, &root, query).unwrap();
    assert!(crate::http_client::open_request(h.state_mut(), &query));
    h.run_steps(3);
    section(&mut h, "Body");
    button(&mut h, "Fetch Schema");
    step_until(&mut h, "the schema", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.schema.is_some())
    });
    h.run_steps(3);
    {
        let tab = h.state().http.tabs.active_tab().unwrap();
        assert!(
            matches!(&tab.schema, Some(Ok(_))),
            "{:?}",
            tab.schema.as_ref().map(|s| s.as_ref().err())
        );
    }
    // The Run window takes the bottom of the screen and the request pane
    // scrolls: the editor's center may be under it, so click its first line.
    let first_line = h.get_by_label("GraphQL query").rect().min + egui::vec2(24.0, 10.0);
    click_at(&mut h, first_line);
    for c in "{ us".chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.query_by_label("users: [User!]!").is_some());
    assert!(h.query_by_label("user(id: ID!): User").is_some());
    no_unnamed_controls(&h, "the GraphQL completion");
    h.key_press(egui::Key::ArrowDown);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(
        h.state()
            .http
            .tabs
            .active_tab()
            .unwrap()
            .file
            .value
            .body
            .graphql_query,
        "{ users"
    );
    assert!(
        h.query_by_label("users: [User!]!").is_none(),
        "the list closes"
    );
}

/// Review images (not a test of behaviour): the collection run in the Run
/// tool window, the request's Tests and Script sections, the Collection
/// Settings dialog and the GraphQL completion.
#[test]
#[ignore = "writes review images"]
fn http_runner_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let server = TestServer::api();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    let (root, [login, secure, _broken]) = collection(&project, &server.url(""));
    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    h.state_mut().http.tree.expanded.insert(root.clone());
    send(&mut h, &login);
    send(&mut h, &secure);
    crate::http_client::run::run_path(h.state_mut(), &root);
    wait_run(&mut h);
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let shot = |h: &mut H, name: &str| {
        let ctx = h.ctx.clone();
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 900.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("{name}.png")));
    };
    for (theme, label) in [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ] {
        install(&h.ctx.clone(), Theme::new(theme, Density::Comfortable));
        shot(&mut h, &format!("http-run-{label}"));
    }
    install(
        &h.ctx.clone(),
        Theme::new(ThemeId::Dark, Density::Comfortable),
    );
    // Secure again: an assertion fails (no token after Clear).
    h.state_mut()
        .http
        .session
        .lock()
        .unwrap()
        .clear_runtime(&root);
    send(&mut h, &secure);
    shot(&mut h, "http-request-tests-dark");
    section(&mut h, "Assert");
    shot(&mut h, "http-request-assert-dark");
    assert!(crate::http_client::open_request(h.state_mut(), &login));
    h.run_steps(3);
    section(&mut h, "Script");
    shot(&mut h, "http-request-script-dark");
    crate::http_client::settings::open(h.state_mut(), &root);
    h.run_steps(5);
    section(&mut h, "Auth");
    shot(&mut h, "http-collection-settings-dark");
}
