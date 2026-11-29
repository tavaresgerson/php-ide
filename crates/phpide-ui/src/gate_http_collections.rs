//! Gate of Phase 19.2 — HTTP collections in the project — and its review
//! images.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{Collection, Entry, File, Format};
use phpide_http::model::{Folder, Request};

use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

/// A collection made by Bruno in the `.bru` format: a folder, two requests
/// and an environment.
fn bruno_collection(dir: &Path) {
    std::fs::create_dir_all(dir.join("users")).unwrap();
    std::fs::create_dir_all(dir.join("environments")).unwrap();
    std::fs::write(
        dir.join("bruno.json"),
        "{\n  \"version\": \"1\",\n  \"name\": \"Legacy API\",\n  \"type\": \"collection\",\n  \"ignore\": [\n    \"node_modules\",\n    \".git\"\n  ]\n}",
    )
    .unwrap();
    std::fs::write(
        dir.join("users/folder.bru"),
        "meta {\n  name: Users\n  seq: 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("users/Get user.bru"),
        "meta {\n  name: Get user\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{baseUrl}}/users/1\n  body: none\n  auth: none\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Health.bru"),
        "meta {\n  name: Health\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{baseUrl}}/health\n  body: none\n  auth: none\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("environments/Local.bru"),
        "vars {\n  baseUrl: http://localhost:8000\n}\n",
    )
    .unwrap();
}

fn type_text(h: &mut Harness<'static, PhpIdeApp>, text: &str) {
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

/// Replaces the text of the field named `label`.
fn fill(h: &mut Harness<'static, PhpIdeApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    type_text(h, text);
}

/// Clicks the button named `label` drawn last (the dialog over the window).
fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Opens the toolbar's New menu and picks `item`.
fn new_item(h: &mut Harness<'static, PhpIdeApp>, item: &str) {
    button(h, "New…");
    h.get_by_label(item).click();
    // The modal settles its size and position in its first frames.
    h.run_steps(5);
}

/// Selects the tree row `label` and presses `key` with `modifiers`.
fn row_key(
    h: &mut Harness<'static, PhpIdeApp>,
    label: &str,
    modifiers: egui::Modifiers,
    key: egui::Key,
) {
    // Tree rows are toggles; the editor's breadcrumbs may share the name.
    h.get_all_by_label(label)
        .find(|node| node.accesskit_node().toggled().is_some())
        .unwrap_or_else(|| panic!("no tree row {label}"))
        .click();
    h.run_steps(2);
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn value_of(h: &Harness<'static, PhpIdeApp>, label: &str) -> String {
    h.get_by_label(label)
        .accesskit_node()
        .value()
        .unwrap_or_default()
        .to_string()
}

/// Closes the request tabs (their titles are the tree rows' names).
fn close_requests(h: &mut Harness<'static, PhpIdeApp>) {
    while !h.state().http.tabs.tabs.is_empty() {
        crate::http_client::close_tab(h.state_mut(), 0);
    }
    h.run_steps(2);
}

fn names(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(Entry::name).collect()
}

fn no_unnamed_controls(h: &Harness<'static, PhpIdeApp>, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

/// A Bruno collection already in the project shows up; a new YAML
/// collection, a folder and requests are made, reordered, renamed and
/// deleted through the tool window, and Bruno reads the result.
#[test]
fn gate_http_collections_through_the_ui() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    bruno_collection(&root.join("api/legacy"));
    // Dependencies are not searched.
    bruno_collection(&root.join("vendor/acme/api"));
    let mut h = harness(&root, Vec::new());
    // The Project tree follows opened files: its rows would share names
    // with the collection's.
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the collections", |h| {
        h.state().http.scanned && h.query_by_label("Legacy API").is_some()
    });
    assert_eq!(h.state().http.collections.len(), 1);
    assert_eq!(value_of(&h, "Legacy API"), "api/legacy · Bru");
    // The Project tree knows the collection and its requests.
    assert!(h.state().http.is_collection(&root.join("api/legacy")));
    assert_eq!(
        h.state()
            .http
            .request_method(&root.join("api/legacy/users/Get user.bru")),
        Some("GET")
    );

    // Folders first, then requests; the method beside each request.
    row_key(
        &mut h,
        "Legacy API",
        egui::Modifiers::NONE,
        egui::Key::ArrowRight,
    );
    assert_eq!(value_of(&h, "Health"), "GET");
    row_key(
        &mut h,
        "Users",
        egui::Modifiers::NONE,
        egui::Key::ArrowRight,
    );
    assert!(h.query_by_label("Get user").is_some());
    no_unnamed_controls(&h, "the HTTP Client");
    row_key(
        &mut h,
        "Legacy API",
        egui::Modifiers::NONE,
        egui::Key::ArrowLeft,
    );
    assert!(h.query_by_label("Health").is_none());

    // A new collection: YAML by default, in http/<name>.
    new_item(&mut h, "Collection…");
    assert!(h.query_by_label("New Collection").is_some());
    fill(&mut h, "Name", "Shop API");
    assert_eq!(value_of(&h, "Location"), "http/Shop API");
    no_unnamed_controls(&h, "the New Collection dialog");
    button(&mut h, "Create");
    let shop = root.join("http/Shop API");
    assert!(
        h.state().http.dialog.is_none(),
        "{:?}",
        h.state().http.dialog
    );
    assert_eq!(Format::detect(&shop), Some(Format::Yaml));
    assert_eq!(
        h.state().http.tree.selected.as_deref(),
        Some(shop.as_path())
    );
    // The same name again is refused, in the dialog.
    new_item(&mut h, "Collection…");
    fill(&mut h, "Name", "Shop API");
    button(&mut h, "Create");
    assert!(h
        .query_by_label_contains("is already a collection")
        .is_some());
    button(&mut h, "Cancel");
    assert!(h.state().http.dialog.is_none());

    // A folder and two requests in it.
    new_item(&mut h, "Folder…");
    fill(&mut h, "Name", "Users ");
    button(&mut h, "Create");
    let users = shop.join("Users");
    let folder = File::<Folder>::open(Format::Yaml, &users.join("folder.yml")).unwrap();
    assert_eq!(
        (folder.value.name.as_str(), folder.value.seq),
        ("Users", Some(1))
    );
    new_item(&mut h, "Request…");
    fill(&mut h, "Name", "List users");
    fill(&mut h, "URL", "{{baseUrl}}/users");
    button(&mut h, "Create");
    let list = users.join("List users.yml");
    let request = File::<Request>::open(Format::Yaml, &list).unwrap().value;
    assert_eq!(
        (request.method.as_str(), request.url.as_str(), request.seq),
        ("GET", "{{baseUrl}}/users", Some(1))
    );
    // A new request opens in a request tab.
    assert_eq!(
        h.state().http.tabs.active_tab().map(|t| t.title()),
        Some("List users".to_string())
    );
    close_requests(&mut h);
    // The next one goes to the same folder, after it, with POST.
    new_item(&mut h, "Request…");
    fill(&mut h, "Name", "Create user");
    h.get_by_label("GET").click();
    h.run_steps(2);
    h.get_by_label("POST").click();
    h.run_steps(2);
    button(&mut h, "Create");
    let create = users.join("Create user.yml");
    let request = File::<Request>::open(Format::Yaml, &create).unwrap().value;
    assert_eq!((request.method.as_str(), request.seq), ("POST", Some(2)));
    close_requests(&mut h);
    assert_eq!(value_of(&h, "Create user"), "POST");

    // Move Up (Alt+Shift+Up) writes the new order in `seq`.
    let alt_shift = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    row_key(&mut h, "Create user", alt_shift, egui::Key::ArrowUp);
    let c = Collection::load(&shop).unwrap();
    let Entry::Folder { children, .. } = &c.entries[0] else {
        panic!("{:?}", c.entries)
    };
    assert_eq!(names(children), ["Create user", "List users"]);
    assert_eq!(
        File::<Request>::open(Format::Yaml, &list)
            .unwrap()
            .value
            .seq,
        Some(2)
    );
    // The keys went to the tree, not to the open file (Move Line Up).
    assert!(h.state().ws.buffers.iter().all(|b| !b.dirty));

    // Rename (Shift+F6): the folder and the open tab follow.
    assert!(crate::http_client::open_request(h.state_mut(), &list));
    h.run_steps(2);
    row_key(&mut h, "Users", egui::Modifiers::SHIFT, egui::Key::F6);
    assert!(h.query_by_label("Rename Folder").is_some());
    assert_eq!(value_of(&h, "Name"), "Users");
    fill(&mut h, "Name", "People");
    button(&mut h, "Rename");
    let people = shop.join("People");
    assert!(people.join("List users.yml").is_file() && !users.exists());
    let folder = File::<Folder>::open(Format::Yaml, &people.join("folder.yml")).unwrap();
    assert_eq!(
        (folder.value.name.as_str(), folder.value.seq),
        ("People", Some(1))
    );
    let open: Vec<_> = h
        .state()
        .http
        .tabs
        .tabs
        .iter()
        .map(|t| t.path.clone())
        .collect();
    assert_eq!(open, [people.join("List users.yml")]);
    close_requests(&mut h);
    assert!(
        h.query_by_label("List users").is_some(),
        "People stays open"
    );
    // A request through the context menu.
    h.get_by_label("Create user").click_secondary();
    h.run_steps(2);
    h.get_by_label("Rename…").click();
    h.run_steps(5);
    fill(&mut h, "Name", "Add user");
    button(&mut h, "Rename");
    assert!(people.join("Add user.yml").is_file() && !people.join("Create user.yml").exists());
    let request = File::<Request>::open(Format::Yaml, &people.join("Add user.yml"))
        .unwrap()
        .value;
    assert_eq!(
        (request.name.as_str(), request.method.as_str()),
        ("Add user", "POST")
    );

    // Delete asks first.
    row_key(
        &mut h,
        "Legacy API",
        egui::Modifiers::NONE,
        egui::Key::ArrowRight,
    );
    row_key(&mut h, "Health", egui::Modifiers::NONE, egui::Key::Delete);
    assert!(h.query_by_label("Delete request \"Health\"?").is_some());
    no_unnamed_controls(&h, "the delete confirmation");
    button(&mut h, "Delete");
    assert!(!root.join("api/legacy/Health.bru").exists());
    assert!(h.query_by_label("Health").is_none());
    assert!(root.join("api/legacy/users/Get user.bru").exists());

    // A collection added outside the IDE shows up on Refresh.
    phpide_http::collection::create_collection(&root.join("docs/api"), "Docs", Format::Bru)
        .unwrap();
    button(&mut h, "Refresh");
    step_until(&mut h, "the new collection", |h| {
        h.query_by_label("Docs").is_some()
    });
    let names: Vec<String> = h
        .state()
        .http
        .collections
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["Docs", "Legacy API", "Shop API"]);

    // What the IDE wrote reads as Bruno writes it: the YAML collection
    // file, a folder and a request, byte for byte.
    assert_eq!(
        std::fs::read_to_string(shop.join("opencollection.yml")).unwrap(),
        "opencollection: 1.0.0\n\ninfo:\n  name: Shop API\nbundled: false\nextensions: {}\n"
    );
    assert_eq!(
        std::fs::read_to_string(people.join("folder.yml")).unwrap(),
        "info:\n  name: People\n  type: folder\n  seq: 1\n"
    );
    let text = std::fs::read_to_string(people.join("List users.yml")).unwrap();
    assert!(
        text.starts_with("info:\n  name: List users\n  type: http\n  seq: 2\n\nhttp:\n  method: GET\n  url: \"{{baseUrl}}/users\"\n"),
        "{text}"
    );
}

/// Review images of the HTTP Client (`target/snapshots/http-client-*.png`):
/// `cargo test -p phpide-ui -- --ignored http_client_screenshots`.
#[test]
#[ignore = "writes review images"]
fn http_client_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    bruno_collection(&root.join("api/legacy"));
    let shop = root.join("http/shop");
    let c = phpide_http::collection::create_collection(&shop, "Shop API", Format::Yaml).unwrap();
    let users = phpide_http::ops::create_folder(&c, &shop, "Users").unwrap();
    for (name, method) in [
        ("List users", "get"),
        ("Create user", "post"),
        ("Replace user", "put"),
        ("Update user", "patch"),
        ("Delete user", "delete"),
    ] {
        let c = Collection::load(&shop).unwrap();
        let request = Request::new(name, method, "{{baseUrl}}/users");
        phpide_http::ops::create_request(&c, &users, request).unwrap();
    }
    let c = Collection::load(&shop).unwrap();
    phpide_http::ops::create_folder(&c, &shop, "Orders").unwrap();
    let c = Collection::load(&shop).unwrap();
    phpide_http::ops::create_request(&c, &shop, Request::new("Health", "get", "/health")).unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();

    let mut h = harness(&root, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the collections", |h| h.state().http.scanned);
    {
        let http = &mut h.state_mut().http;
        http.tree.expanded.insert(shop.clone());
        http.tree.expanded.insert(root.join("api/legacy"));
        http.select_revealed(&users.join("Create user.yml"));
        http.tree.active = true;
    }
    {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.files
            .reveal(&app.jobs, &ctx, &users.join("List users.yml"));
    }
    h.run_steps(5);
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    for (theme, label) in themes {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("http-client-{label}.png")));
    }
    // The New Request dialog.
    let ctx = h.ctx.clone();
    install(&ctx, Theme::new(ThemeId::Dark, Density::Comfortable));
    crate::http_client::apply(
        h.state_mut(),
        &ctx,
        crate::http_client::Action::Dialog(crate::http_client::DialogKind::NewRequest(users)),
    );
    h.run_steps(5);
    let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
        h.state_mut().frame_ui(ui)
    });
    image.write_png(&out.join("http-client-new-request-dark.png"));
}
