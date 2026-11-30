//! Gate of Phase 19 — the HTTP Client — against a local API
//! (`phpide_http::testing::TestServer::api`): a collection made in the tool
//! window, an environment with a secret variable, Bearer and OAuth 2
//! (client credentials) requests, JSON and multipart bodies, the response
//! and its headers, requests from cURL and Postman, and Copy as cURL.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{Collection, Entry, File, Format};
use phpide_http::model::{AuthMode, BodyMode, Request};
use phpide_http::testing::{TestServer, ACCESS_TOKEN, CLIENT_ID, CLIENT_SECRET};

use crate::http_client::tabs::Outcome;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

fn type_text(h: &mut H, text: &str) {
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

/// Replaces the text of the field named `label` drawn last (a dialog's,
/// over the request tab).
fn fill(h: &mut H, label: &str, text: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no field {label}"))
        .click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    type_text(h, text);
}

/// Clicks the button named `label` drawn last.
fn button(h: &mut H, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Clicks whatever is named `label` (a tab, a section, a menu item).
fn click(h: &mut H, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

/// Opens the select showing `current` and picks `choice`.
fn choose(h: &mut H, current: &str, choice: &str) {
    click(h, current);
    click(h, choice);
}

/// Opens the toolbar's New menu and picks `item`.
fn new_item(h: &mut H, item: &str) {
    button(h, "New…");
    h.get_by_label(item).click();
    // The modal settles its size and position in its first frames.
    h.run_steps(5);
}

/// Sends the request in front and waits for its outcome.
fn send(h: &mut H) {
    button(h, "Send");
    wait_outcome(h);
}

fn wait_outcome(h: &mut H) {
    step_until(h, "the response", |h| {
        h.state()
            .http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    h.run_steps(3);
}

/// Status and body of the response in front.
fn response(h: &H) -> (u16, serde_json::Value) {
    let tab = h.state().http.tabs.active_tab().expect("a request tab");
    match &tab.outcome {
        Some(Outcome::Done(exchange)) => (
            exchange.response.status,
            serde_json::from_slice(&exchange.response.body).unwrap_or(serde_json::Value::Null),
        ),
        Some(Outcome::Failed(e)) => panic!("the request failed: {e}"),
        None => panic!("no response"),
    }
}

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn gate_http_client_against_a_local_api() {
    let server = TestServer::api();
    let base = server.url("");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    std::fs::write(root.join(".gitignore"), "/vendor/\n").unwrap();
    let mut h = harness(&root, Vec::new());
    // Rows of the Project tree would share names with the collection's.
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    h.run_steps(3);

    // A collection.
    new_item(&mut h, "Collection…");
    fill(&mut h, "Name", "Shop API");
    button(&mut h, "Create");
    let shop = root.join("http/Shop API");
    assert!(shop.join("opencollection.yml").is_file());

    // An environment with a secret variable (D18).
    h.get_all_by_label("Shop API")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the collection row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Environments…");
    h.run_steps(3);
    fill(&mut h, "New environment name", "Local");
    button(&mut h, "Add Environment");
    assert_eq!(
        h.state().http.environments.get(&shop).map(String::as_str),
        Some("Local"),
        "a collection's first environment is in use"
    );
    fill(&mut h, "New variable name", "baseUrl");
    fill(&mut h, "Variable 1 value", &base);
    fill(&mut h, "New variable name", "token");
    fill(&mut h, "Variable 2 value", ACCESS_TOKEN);
    click(&mut h, "Variable 2 secret");
    // The columns line up: the row that adds one under the rows above.
    let name_1 = h.get_by_label("Variable 1 name").rect();
    let add = h.get_by_label("New variable name").rect();
    assert_eq!(
        (add.left(), add.width()),
        (name_1.left(), name_1.width()),
        "the new variable row is aligned with the others"
    );
    let value_1 = h.get_by_label("Variable 1 value").rect();
    assert!(
        value_1.left() > name_1.right(),
        "a gap between the name and the value"
    );
    // Save writes the environment and closes the dialog.
    button(&mut h, "Save");
    assert!(h.state().http.env_dialog.is_none());
    let env_file = read(&shop.join("environments/Local.yml"));
    assert!(env_file.contains("token"), "{env_file}");
    assert!(
        !env_file.contains(ACCESS_TOKEN),
        "a secret stays out: {env_file}"
    );
    let local = read(&root.join(phpide_http::secrets::LOCAL_FILE));
    assert!(local.contains(ACCESS_TOKEN), "{local}");
    assert!(read(&root.join(".gitignore")).contains(".phpide/http.local.json"));

    // A request with Bearer auth from the environment.
    new_item(&mut h, "Request…");
    fill(&mut h, "Name", "Secure data");
    fill(&mut h, "URL", "{{baseUrl}}/secure");
    button(&mut h, "Create");
    let secure = shop.join("Secure data.yml");
    assert_eq!(
        h.state().http.tabs.active_tab().map(|t| t.path.clone()),
        Some(secure.clone())
    );
    click(&mut h, "Auth");
    choose(&mut h, "No Auth", "Bearer Token");
    fill(&mut h, "Token", "{{token}}");
    send(&mut h);
    let (status, body) = response(&h);
    assert_eq!(
        (status, &body["secret"]),
        (200, &serde_json::json!("the data"))
    );
    assert!(h.query_all_by_label("200 OK").next().is_some());
    no_unnamed_controls(&h, "the request tab");

    // OAuth 2, client credentials: Send gets the token first.
    choose(&mut h, "Bearer Token", "OAuth 2.0");
    fill(&mut h, "Access token URL", "{{baseUrl}}/token");
    fill(&mut h, "Client ID", CLIENT_ID);
    fill(&mut h, "Client secret", CLIENT_SECRET);
    send(&mut h);
    let (status, _) = response(&h);
    assert_eq!(status, 200);
    assert_eq!(h.state().http.session.lock().unwrap().tokens.len(), 1);
    assert!(h
        .query_all_by_label_contains("Token: test-access-token")
        .next()
        .is_some());
    // Ctrl+S writes the request.
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(3);
    let saved = File::<Request>::open(Format::Yaml, &secure).unwrap().value;
    assert_eq!(saved.auth.mode, AuthMode::OAuth2);
    assert_eq!(
        saved.auth.oauth2.map(|o| o.access_token_url),
        Some("{{baseUrl}}/token".to_string())
    );
    assert!(!h.state().http.tabs.active_tab().unwrap().dirty());

    // A JSON body.
    new_item(&mut h, "Request…");
    fill(&mut h, "Name", "Create user");
    choose(&mut h, "GET", "POST");
    fill(&mut h, "URL", "{{baseUrl}}/echo");
    button(&mut h, "Create");
    click(&mut h, "Body");
    choose(&mut h, "No Body", "JSON");
    fill(
        &mut h,
        "JSON body",
        r#"{"name": "Ana", "role": "{{token}}"}"#,
    );
    send(&mut h);
    let (status, body) = response(&h);
    assert_eq!(status, 200);
    assert_eq!(body["method"], "POST");
    assert_eq!(
        body["json"],
        serde_json::json!({"name": "Ana", "role": ACCESS_TOKEN})
    );
    assert_eq!(body["headers"]["content-type"], "application/json");
    // The response headers.
    h.get_all_by_label_contains("Headers ")
        .last()
        .expect("the response's Headers")
        .click();
    h.run_steps(3);
    // In the data grid (14.6), which paints its cells.
    assert!(h.query_by_label("Response headers").is_some());
    let tab = h.state().http.tabs.active_tab().unwrap();
    match &tab.outcome {
        Some(Outcome::Done(exchange)) => {
            assert_eq!(exchange.response.header("x-request-id"), Some("42"))
        }
        _ => panic!("no response"),
    }

    // A multipart body with a file.
    let avatar = dir.path().join("avatar.txt");
    std::fs::write(&avatar, "hello file").unwrap();
    choose(&mut h, "JSON", "Multipart Form");
    button(&mut h, "Add File Field");
    fill(&mut h, "Field 1 name", "avatar");
    fill(&mut h, "Field 1 file", &avatar.display().to_string());
    button(&mut h, "Add Text Field");
    fill(&mut h, "Field 2 name", "note");
    fill(&mut h, "Field 2 value", "hi");
    send(&mut h);
    let (status, body) = response(&h);
    assert_eq!(status, 200);
    let sent = body["body"].as_str().unwrap_or_default();
    assert!(
        body["headers"]["content-type"]
            .as_str()
            .is_some_and(|ct| ct.starts_with("multipart/form-data; boundary=")),
        "{body}"
    );
    assert!(
        sent.contains("name=\"avatar\"; filename=\"avatar.txt\""),
        "{sent}"
    );
    assert!(
        sent.contains("hello file") && sent.contains("name=\"note\""),
        "{sent}"
    );

    // Copy as cURL: the request as it is sent.
    button(&mut h, "Request actions");
    click(&mut h, "Copy as cURL");
    assert_eq!(
        h.state().http.tabs.active_tab().map(|t| t.status.as_str()),
        Some("cURL copied")
    );
    let index = h.state().http.tabs.active.unwrap();
    let curl = crate::http_client::copy_as(
        h.state_mut(),
        index,
        crate::http_client::request_view::CopyAs::Curl,
    )
    .unwrap();
    assert!(
        curl.starts_with(&format!("curl --request POST {base}/echo")),
        "{curl}"
    );
    assert!(
        curl.contains(&format!("avatar=@{}", avatar.display())),
        "{curl}"
    );
    assert!(curl.contains("--form note=hi"), "{curl}");
    // The request was saved when its tab closed.
    crate::http_client::close_tab(h.state_mut(), index);
    h.run_steps(2);
    let create = File::<Request>::open(Format::Yaml, &shop.join("Create user.yml"))
        .unwrap()
        .value;
    assert_eq!(create.body.mode, BodyMode::MultipartForm);
    assert_eq!(create.body.multipart.len(), 2);

    // A request from a curl command; Ctrl+Enter sends it.
    new_item(&mut h, "Request from cURL…");
    fill(
        &mut h,
        "curl command",
        "curl -X PUT '{{baseUrl}}/echo?x=1' -H 'X-Test: yes' --data-raw 'plain text'",
    );
    fill(&mut h, "Request name", "Update from curl");
    button(&mut h, "Create");
    let from_curl = File::<Request>::open(Format::Yaml, &shop.join("Update from curl.yml"))
        .unwrap()
        .value;
    assert_eq!(
        (from_curl.method.as_str(), from_curl.url.as_str()),
        ("PUT", "{{baseUrl}}/echo?x=1")
    );
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Enter);
    wait_outcome(&mut h);
    let (status, body) = response(&h);
    assert_eq!(status, 200);
    assert_eq!(
        (
            &body["method"],
            &body["query"]["x"],
            &body["headers"]["x-test"],
            &body["body"]
        ),
        (
            &serde_json::json!("PUT"),
            &serde_json::json!("1"),
            &serde_json::json!("yes"),
            &serde_json::json!("plain text")
        )
    );

    // A Postman collection.
    let postman = dir.path().join("petstore.postman_collection.json");
    std::fs::write(
        &postman,
        serde_json::json!({
            "info": {
                "name": "Petstore",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
            },
            "item": [
                {"name": "Pets", "item": [
                    {"name": "List pets", "request": {"method": "GET", "url": {"raw": "{{baseUrl}}/pets?limit=10"}}}
                ]},
                {"name": "Health", "request": {"method": "GET", "url": "{{baseUrl}}/health"}}
            ],
            "variable": [{"key": "baseUrl", "value": "http://localhost:8080"}]
        })
        .to_string(),
    )
    .unwrap();
    new_item(&mut h, "Import Postman Collection…");
    fill(
        &mut h,
        "Postman collection file",
        &postman.display().to_string(),
    );
    button(&mut h, "Import");
    assert!(h.state().http.import_dialog.is_none());
    let petstore = Collection::load(&root.join("http/petstore")).expect("the imported collection");
    assert_eq!(petstore.name, "Petstore");
    let names: Vec<String> = petstore.entries.iter().map(Entry::name).collect();
    assert_eq!(names, ["Pets", "Health"]);
    assert!(h.state().http.is_collection(&root.join("http/petstore")));

    // Secrets never reach the collections' files.
    for c in [&shop, &root.join("http/petstore")] {
        for entry in walk(c) {
            assert!(!read(&entry).contains(ACCESS_TOKEN), "{}", entry.display());
        }
    }
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// Review images of a request tab (`target/snapshots/http-request-*.png`):
/// `cargo test -p phpide-ui -- --ignored http_request_screenshots`.
#[test]
#[ignore = "writes review images"]
fn http_request_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let server = TestServer::api();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let shop = root.join("http/shop");
    let c = phpide_http::collection::create_collection(&shop, "Shop API", Format::Yaml).unwrap();
    let users = phpide_http::ops::create_folder(&c, &shop, "Users").unwrap();
    let c = Collection::load(&shop).unwrap();
    let mut request = Request::new("Create user", "post", "{{baseUrl}}/echo?source=ide");
    request.body.mode = BodyMode::Json;
    request.body.json = "{\n  \"name\": \"Ana\",\n  \"roles\": [\"admin\", \"dev\"]\n}".into();
    request
        .headers
        .push(phpide_http::model::KeyValue::new("X-Trace", "{{$guid}}"));
    let create = phpide_http::ops::create_request(&c, &users, request).unwrap();
    let c = Collection::load(&shop).unwrap();
    for (name, method) in [("List users", "get"), ("Delete user", "delete")] {
        phpide_http::ops::create_request(
            &c,
            &users,
            Request::new(name, method, "{{baseUrl}}/users"),
        )
        .unwrap();
    }
    let c = Collection::load(&shop).unwrap();
    let env = phpide_http::ops::create_environment(&c, "Local").unwrap();
    let mut environment = phpide_http::model::Environment::default();
    environment
        .vars
        .push(phpide_http::model::EnvVar::new("baseUrl", server.url("")));
    phpide_http::ops::save_environment(&c, &env, &environment).unwrap();

    let mut h = harness(&root, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    h.state_mut()
        .http
        .environments
        .insert(shop.clone(), "Local".into());
    h.state_mut().http.select_revealed(&create);
    assert!(crate::http_client::open_request(h.state_mut(), &create));
    h.run_steps(3);
    click(&mut h, "Body");
    send(&mut h);
    let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    for (theme, label) in [(ThemeId::Dark, "dark"), (ThemeId::Light, "light")] {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("http-request-{label}.png")));
    }
    // The JSON tree and the timeline.
    let ctx = h.ctx.clone();
    install(&ctx, Theme::new(ThemeId::Dark, Density::Comfortable));
    click(&mut h, "Tree");
    let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
        h.state_mut().frame_ui(ui)
    });
    image.write_png(&out.join("http-request-tree-dark.png"));
    click(&mut h, "Timeline");
    let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
        h.state_mut().frame_ui(ui)
    });
    image.write_png(&out.join("http-request-timeline-dark.png"));
    // The Environments dialog.
    crate::http_client::open_environments(h.state_mut(), &shop);
    h.run_steps(5);
    let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
        h.state_mut().frame_ui(ui)
    });
    image.write_png(&out.join("http-environments-dark.png"));
}

/// A collection with `Users/Create user` (POST JSON to the test API) and a
/// `Local` environment with `baseUrl`, open in a request tab.
fn shop_with_create_user(server: &TestServer) -> (tempfile::TempDir, std::path::PathBuf, H) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let shop = root.join("http/shop");
    let c = phpide_http::collection::create_collection(&shop, "Shop API", Format::Yaml).unwrap();
    let users = phpide_http::ops::create_folder(&c, &shop, "Users").unwrap();
    let c = Collection::load(&shop).unwrap();
    let mut request = Request::new("Create user", "post", "{{baseUrl}}/echo");
    request.body.mode = BodyMode::Json;
    request.body.json = "{\"name\": \"Ana\"}".into();
    request.docs = "Creates a **user**.".into();
    let create = phpide_http::ops::create_request(&c, &users, request).unwrap();
    let c = Collection::load(&shop).unwrap();
    let env = phpide_http::ops::create_environment(&c, "Local").unwrap();
    let mut environment = phpide_http::model::Environment::default();
    environment
        .vars
        .push(phpide_http::model::EnvVar::new("baseUrl", server.url("")));
    phpide_http::ops::save_environment(&c, &env, &environment).unwrap();
    let mut h = harness(&root, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| h.state().http.scanned);
    h.state_mut()
        .http
        .environments
        .insert(shop.clone(), "Local".into());
    h.state_mut().http.select_revealed(&create);
    assert!(crate::http_client::open_request(h.state_mut(), &create));
    h.run_steps(3);
    (dir, create, h)
}

/// Saving a response keeps it in the request file (Bruno's examples), not
/// in a file the user has to choose; the examples are renamed and deleted
/// in the request tab; the collection or a folder exports as documentation.
#[test]
fn gate_http_examples_and_documentation() {
    let server = TestServer::api();
    let (_dir, create, mut h) = shop_with_create_user(&server);
    let shop = create.parent().unwrap().parent().unwrap().to_path_buf();
    let root = shop.parent().unwrap().parent().unwrap().to_path_buf();
    // An edit not saved yet: saving the example does not save it.
    fill(&mut h, "URL", "{{baseUrl}}/echo?draft=1");
    send(&mut h);
    button(&mut h, "Save as Example");
    let saved = read(&create);
    assert!(saved.contains("examples:\n  - name: 200 OK\n"), "{saved}");
    assert!(saved.contains("statusText: OK"), "{saved}");
    assert!(
        !saved.contains("draft=1\n"),
        "the URL edit is not saved: {saved}"
    );
    let tab = h.state().http.tabs.active_tab().unwrap();
    assert!(tab.dirty(), "the URL edit is still pending");
    assert_eq!(tab.file.value.examples.len(), 1);
    // The Examples section of the request.
    click(&mut h, "Examples 1");
    assert!(h.query_by_label("Example response body").is_some());
    no_unnamed_controls(&h, "the Examples section");
    // Renamed when the field is left.
    fill(&mut h, "Example name", "Created Ana");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(read(&create).contains("- name: Created Ana\n"));
    // A second one is numbered; then the first is deleted after asking.
    button(&mut h, "Save as Example");
    assert!(read(&create).contains("- name: 200 OK\n"));
    click(&mut h, "Created Ana");
    button(&mut h, "Delete");
    assert!(h
        .query_by_label("Delete the example \"Created Ana\"?")
        .is_some());
    button(&mut h, "Delete");
    let saved = read(&create);
    assert!(!saved.contains("Created Ana"), "{saved}");
    assert!(saved.contains("- name: 200 OK\n"), "{saved}");

    // Duplicate (Bruno's Clone): the copy keeps the saved example.
    h.get_all_by_label("Create user")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .expect("the request row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Duplicate");
    let copy = create.with_file_name("Create user copy.yml");
    let text = read(&copy);
    assert!(text.contains("name: Create user copy"), "{text}");
    assert!(text.contains("- name: 200 OK\n"), "{text}");
    assert_eq!(
        h.state().http.tabs.active_tab().map(|t| t.path.clone()),
        Some(copy)
    );

    // Export Documentation of the collection: one HTML page.
    h.get_all_by_label("Shop API")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the collection row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Export Documentation…");
    h.run_steps(3);
    no_unnamed_controls(&h, "the Export Documentation dialog");
    let page = root.join("docs/shop-api.html");
    fill(&mut h, "Documentation file", &page.display().to_string());
    button(&mut h, "Export");
    assert!(h.state().http.export_dialog.is_none());
    let html = read(&page);
    assert!(html.contains("<title>Shop API</title>"), "{html}");
    assert!(html.contains("Create user"), "{html}");
    assert!(html.contains("<strong>user</strong>"), "{html}");
    assert!(html.contains("200 OK"), "the saved example: {html}");
    // The folder, as Markdown: it opens in the editor.
    h.get_all_by_label("Users")
        .find(|node| node.accesskit_node().toggled().is_some())
        .expect("the folder row")
        .click_secondary();
    h.run_steps(2);
    click(&mut h, "Export Documentation…");
    h.run_steps(3);
    choose(&mut h, "Documentation format", "Markdown");
    let md = root.join("docs/shop-api-users.md");
    assert_eq!(
        h.get_by_label("Documentation file")
            .accesskit_node()
            .value()
            .unwrap_or_default(),
        md.display().to_string(),
        "the file follows the format"
    );
    button(&mut h, "Export");
    let text = read(&md);
    assert!(text.starts_with("# Shop API › Users\n"), "{text}");
    assert!(text.contains("**Example: 200 OK**"), "{text}");
    assert_eq!(
        h.state().ws.active_buffer().and_then(|b| b.path.clone()),
        Some(md)
    );
}

/// Review images of the saved examples and of Export Documentation
/// (`target/snapshots/http-examples-*.png`, `http-export-docs-dark.png`):
/// `cargo test -p phpide-ui -- --ignored http_examples_screenshots`.
#[test]
#[ignore = "writes review images"]
fn http_examples_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let server = TestServer::api();
    let (_dir, create, mut h) = shop_with_create_user(&server);
    send(&mut h);
    button(&mut h, "Save as Example");
    click(&mut h, "Examples 1");
    let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let shot = |h: &mut H, name: &str| {
        let ctx = h.ctx.clone();
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("{name}.png")));
    };
    for (theme, label) in [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ] {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        shot(&mut h, &format!("http-examples-{label}"));
    }
    let ctx = h.ctx.clone();
    install(&ctx, Theme::new(ThemeId::Dark, Density::Comfortable));
    crate::http_client::dialogs::open_export_docs(h.state_mut(), create.parent().unwrap());
    h.run_steps(5);
    shot(&mut h, "http-export-docs-dark");
}
