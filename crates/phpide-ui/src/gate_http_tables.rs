//! Gate of L-32 — the request's key/value tables as grids: rows pasted
//! from text (`Name: Value` lines and TSV) into the headers, rows chosen
//! by their numbers (click, Shift+click) and copied as TSV, Space and
//! Delete on them, ↑↓ between the rows of a column, Bulk Edit as Bruno
//! writes it, and the same grid in the query parameters; and in the
//! tables with more columns — the assertions, the multipart form and an
//! environment's variables (secret ones not copied).

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{create_collection, File, Format};
use phpide_http::model::*;
use phpide_http::ops;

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

/// Clicks the node named `label` with `modifiers` held.
fn click_with(h: &mut H, label: &str, modifiers: egui::Modifiers) {
    let b = h
        .get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .accesskit_node()
        .bounding_box()
        .unwrap();
    let pos = egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
    // Held, as the desktop reports them each frame.
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        });
        h.run_steps(1);
    }
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(2);
}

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

fn no_unnamed_controls(h: &H, place: &str) {
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in {place}: {unnamed:#?}"
    );
}

fn headers(h: &H) -> Vec<(String, String, bool)> {
    h.state()
        .http
        .tabs
        .active_tab()
        .unwrap()
        .file
        .value
        .headers
        .iter()
        .map(|kv| (kv.name.clone(), kv.value.clone(), kv.enabled))
        .collect()
}

fn row(name: &str, value: &str, enabled: bool) -> (String, String, bool) {
    (name.into(), value.into(), enabled)
}

/// What the last frames copied to the clipboard.
fn copied(h: &mut H) -> Option<String> {
    h.step();
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
}

#[test]
fn gate_http_tables_as_grids() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    let root = project.join("http/api");
    let c = create_collection(&root, "API", Format::Yaml).unwrap();
    let request = ops::create_request(&c, &root, Request::new("Grid", "get", "/x")).unwrap();
    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    assert!(crate::http_client::open_request(h.state_mut(), &request));
    h.run_steps(3);
    section(&mut h, "Headers");

    // Rows pasted into the empty row: devtools' `Name: Value` lines, a
    // disabled one (Bruno's `//`), a TSV line.
    click(&mut h, "New header name");
    h.event(egui::Event::Paste(
        "Accept: application/json\n//X-Off: 1\nX-Id\t42\n".into(),
    ));
    h.run_steps(3);
    assert_eq!(
        headers(&h),
        [
            row("Accept", "application/json", true),
            row("X-Off", "1", false),
            row("X-Id", "42", true)
        ]
    );
    no_unnamed_controls(&h, "the headers grid");

    // Rows chosen by their numbers and copied as TSV.
    click(&mut h, "Select header 1");
    click_with(&mut h, "Select header 3", egui::Modifiers::SHIFT);
    h.event(egui::Event::Copy);
    assert_eq!(
        copied(&mut h).as_deref(),
        Some("Accept\tapplication/json\nX-Off\t1\nX-Id\t42")
    );
    // Space turns them all on (one was off); Delete removes the chosen.
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(headers(&h).iter().all(|r| r.2));
    click(&mut h, "Select header 2");
    h.key_press(egui::Key::Delete);
    h.run_steps(2);
    assert_eq!(
        headers(&h),
        [
            row("Accept", "application/json", true),
            row("X-Id", "42", true)
        ]
    );
    // ↓ goes to the same column of the next row.
    click(&mut h, "header 1 value");
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text("0".into()));
    h.run_steps(2);
    assert_eq!(headers(&h)[1], row("X-Id", "420", true));
    // Ctrl+C in the cell, nothing selected in it: the whole value.
    h.event(egui::Event::Copy);
    assert_eq!(copied(&mut h).as_deref(), Some("420"));
    // Pasting rows while editing one puts them after it.
    h.event(egui::Event::Paste("A\t1\nB\t2".into()));
    h.run_steps(3);
    let names: Vec<String> = headers(&h).into_iter().map(|r| r.0).collect();
    assert_eq!(names, ["Accept", "X-Id", "A", "B"]);

    // Bulk Edit: the rows as Bruno writes them; edited as text.
    click(&mut h, "Bulk Edit (headers)");
    let text = h
        .get_by_label("headers as text")
        .value()
        .unwrap_or_default();
    assert_eq!(text, "Accept:application/json\nX-Id:420\nA:1\nB:2");
    no_unnamed_controls(&h, "Bulk Edit");
    h.get_by_label("headers as text").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    for line in ["Accept: text/html", "//X-Debug: yes"] {
        for c in line.chars() {
            h.event(egui::Event::Text(c.to_string()));
        }
        h.run_steps(1);
        if line.starts_with("Accept") {
            h.key_press(egui::Key::Enter);
            h.run_steps(1);
        }
    }
    h.run_steps(3);
    assert_eq!(
        headers(&h),
        [
            row("Accept", "text/html", true),
            row("X-Debug", "yes", false)
        ]
    );
    click(&mut h, "Key/Value Edit (headers)");
    assert!(h.query_by_label("header 2 name").is_some());

    // The same grid in the query parameters: TSV pasted becomes the URL's.
    section(&mut h, "Params");
    click(&mut h, "New query parameter name");
    h.event(egui::Event::Paste("page\t2\nsort\tname".into()));
    h.run_steps(3);
    let url = h
        .state()
        .http
        .tabs
        .active_tab()
        .unwrap()
        .file
        .value
        .url
        .clone();
    assert_eq!(url, "/x?page=2&sort=name");

    // Saved as usual.
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(3);
    let saved = File::<Request>::open(Format::Yaml, &request).unwrap().value;
    assert_eq!(saved.headers.len(), 2);
    assert!(!saved.headers[1].enabled);
    assert_eq!(saved.query.len(), 2);
}

fn tab_request(h: &H) -> Request {
    h.state().http.tabs.active_tab().unwrap().file.value.clone()
}

/// The grid with more columns: the assertions (expression, operator,
/// value), the multipart form (name, text or file, value) and an
/// environment's variables (with secret).
#[test]
fn gate_http_grids_with_more_columns() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    let root = project.join("http/api");
    let c = create_collection(&root, "API", Format::Yaml).unwrap();
    ops::create_environment(&c, "Local").unwrap();
    let request = ops::create_request(&c, &root, Request::new("Grid", "post", "/x")).unwrap();
    let mut h = harness(&project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    assert!(crate::http_client::open_request(h.state_mut(), &request));
    h.run_steps(3);

    // Assertions: `.bru` lines and TSV pasted after the row being edited.
    section(&mut h, "Assert");
    click(&mut h, "Add Assertion");
    click(&mut h, "Assertion 1 expression");
    h.event(egui::Event::Paste(
        "res.body.id\tneq\t0\n~res.headers['x-id']: isDefined\n".into(),
    ));
    h.run_steps(3);
    let asserts = |h: &H| -> Vec<(String, String, bool)> {
        tab_request(h)
            .assertions
            .iter()
            .map(|a| (a.expression.clone(), a.value.clone(), a.enabled))
            .collect()
    };
    assert_eq!(
        asserts(&h),
        [
            row("res.status", "eq 200", true),
            row("res.body.id", "neq 0", true),
            row("res.headers['x-id']", "isDefined", false)
        ]
    );
    no_unnamed_controls(&h, "the assertions grid");
    click(&mut h, "Select assertion 1");
    click_with(&mut h, "Select assertion 3", egui::Modifiers::SHIFT);
    h.event(egui::Event::Copy);
    assert_eq!(
        copied(&mut h).as_deref(),
        Some("res.status\teq\t200\nres.body.id\tneq\t0\nres.headers['x-id']\tisDefined\t")
    );
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    assert!(asserts(&h).iter().all(|a| a.2));
    click(&mut h, "Select assertion 1");
    h.key_press(egui::Key::Delete);
    h.run_steps(2);
    assert_eq!(asserts(&h).len(), 2);
    // ↓ from an expression to the next one.
    click(&mut h, "Assertion 1 expression");
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.event(egui::Event::Copy);
    assert_eq!(copied(&mut h).as_deref(), Some("res.headers['x-id']"));

    // The multipart form: a text field and a file field pasted.
    {
        let tab = h.state_mut().http.tabs.active_tab_mut().unwrap();
        tab.file.value.body.mode = BodyMode::MultipartForm;
    }
    section(&mut h, "Body");
    click(&mut h, "Add Text Field");
    click(&mut h, "Field 1 name");
    h.event(egui::Event::Paste(
        "name\ttext\tAna\nphoto\tfile\ta.png|b.png".into(),
    ));
    h.run_steps(3);
    let fields: Vec<(String, bool, String, Vec<String>)> = tab_request(&h)
        .body
        .multipart
        .iter()
        .map(|f| (f.name.clone(), f.is_file, f.value.clone(), f.files.clone()))
        .collect();
    assert_eq!(
        fields,
        [
            ("name".to_string(), false, "Ana".to_string(), vec![]),
            (
                "photo".to_string(),
                true,
                String::new(),
                vec!["a.png".to_string(), "b.png".to_string()]
            )
        ]
    );
    assert!(h.query_by_label("Field 2 file").is_some());
    no_unnamed_controls(&h, "the multipart grid");
    click(&mut h, "Select field 1");
    click_with(&mut h, "Select field 2", egui::Modifiers::SHIFT);
    h.event(egui::Event::Copy);
    assert_eq!(
        copied(&mut h).as_deref(),
        Some("name\ttext\tAna\nphoto\tfile\ta.png|b.png")
    );
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert!(tab_request(&h).body.multipart.is_empty());

    // An environment's variables: a secret pasted stays secret, and its
    // value is not copied.
    crate::http_client::open_environments(h.state_mut(), &root);
    h.run_steps(3);
    click(&mut h, "New variable name");
    h.event(egui::Event::Paste(
        "host\tlocalhost\ntoken\tabc\tsecret\n".into(),
    ));
    h.run_steps(3);
    let vars = |h: &H| -> Vec<(String, String, bool)> {
        h.state()
            .http
            .env_dialog
            .as_ref()
            .unwrap()
            .vars()
            .iter()
            .map(|v| (v.name.clone(), v.value.clone(), v.secret))
            .collect()
    };
    assert_eq!(
        vars(&h),
        [row("host", "localhost", false), row("token", "abc", true)]
    );
    no_unnamed_controls(&h, "the environment's grid");
    click(&mut h, "Select variable 1");
    click_with(&mut h, "Select variable 2", egui::Modifiers::SHIFT);
    h.event(egui::Event::Copy);
    assert_eq!(
        copied(&mut h).as_deref(),
        Some("host\tlocalhost\ntoken\t\tsecret")
    );
    click(&mut h, "Variable 2 value");
    h.event(egui::Event::Copy);
    assert_eq!(copied(&mut h), None, "a secret's value is not copied");
    click(&mut h, "Select variable 1");
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    let enabled: Vec<bool> = h
        .state()
        .http
        .env_dialog
        .as_ref()
        .unwrap()
        .vars()
        .iter()
        .map(|v| v.enabled)
        .collect();
    assert_eq!(enabled, [false, true]);
}
