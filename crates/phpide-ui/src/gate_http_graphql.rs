//! Gate of L-31 — GraphQL beyond fields: a schema loaded from an SDL file
//! (and kept for the next session), completion of arguments, enum values
//! and the declared variables in the variables' JSON, and the query's
//! problems against the schema under the editor.

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_http::collection::{create_collection, Format};
use phpide_http::model::*;
use phpide_http::ops;

use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

type H = Harness<'static, PhpIdeApp>;

const SDL: &str = r#"
type Query {
  user(id: ID!): User
  users(role: Role, first: Int = 10): [User!]!
}
type User { id: ID! name: String role: Role! }
enum Role { ADMIN EDITOR VIEWER }
"#;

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

fn tab_body(h: &H) -> Body {
    h.state()
        .http
        .tabs
        .active_tab()
        .unwrap()
        .file
        .value
        .body
        .clone()
}

/// Clicks the start of the editor named `label` and types `text` a
/// character at a time.
fn type_in(h: &mut H, label: &str, text: &str) {
    let pos = h.get_by_label(label).rect().min + egui::vec2(24.0, 10.0);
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
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn open(project: &std::path::Path, request: &std::path::Path) -> H {
    let mut h = harness(project, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    step_until(&mut h, "the scan", |h| {
        h.state().http.scanned && !h.state().http.collections.is_empty()
    });
    assert!(crate::http_client::open_request(h.state_mut(), request));
    h.run_steps(3);
    section(&mut h, "Body");
    h
}

#[test]
fn gate_http_graphql_schema_file_completion_and_problems() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.php"), "<?php\n").unwrap();
    std::fs::write(project.join("schema.graphql"), SDL).unwrap();
    let root = project.join("http/gql");
    let c = create_collection(&root, "GQL", Format::Yaml).unwrap();
    let mut query = Request::new("Users", "POST", "http://127.0.0.1:9/graphql");
    query.kind = "graphql".into();
    query.body.mode = BodyMode::GraphQl;
    let request = ops::create_request(&c, &root, query).unwrap();
    let mut h = open(&project, &request);
    assert!(h.query_by_label("Load Schema from File…").is_some());

    // The schema from an SDL file.
    let index = h.state().http.tabs.active.unwrap();
    crate::http_client::load_schema_file(h.state_mut(), index, &project.join("schema.graphql"));
    h.run_steps(3);
    {
        let tab = h.state().http.tabs.active_tab().unwrap();
        assert!(
            matches!(&tab.schema, Some(Ok(_))),
            "{:?}",
            tab.schema.as_ref().map(|s| s.as_ref().err())
        );
        assert_eq!(tab.schema_origin, "file schema.graphql");
    }
    assert!(h.query_by_label("Refresh Schema").is_some());

    // Arguments complete inside the parentheses, with their types…
    type_in(&mut h, "GraphQL query", "{ users(");
    assert!(h.query_by_label("role: Role").is_some());
    assert!(h.query_by_label("first: Int").is_some());
    no_unnamed_controls(&h, "the argument completion");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(tab_body(&h).graphql_query, "{ users(role: ");
    // …and the enum's values where its value goes.
    for c in "ED".chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.query_by_label("EDITOR  Role").is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(tab_body(&h).graphql_query, "{ users(role: EDITOR");

    // The query's problems, as graphql-js words them, under the editor.
    for c in ") { nme } }".chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.query_all_by_label_contains(
            "Cannot query field \"nme\" on type \"User\". Did you mean \"name\"?"
        )
        .next()
        .is_some(),
        "{:?}",
        tab_body(&h).graphql_query
    );

    // The variables' JSON completes the declared variables.
    {
        let tab = h.state_mut().http.tabs.active_tab_mut().unwrap();
        tab.file.value.body.graphql_query = "query One($id: ID!) { user(id: $id) { id } }".into();
        tab.file.value.body.graphql_variables = String::new();
    }
    h.run_steps(3);
    assert!(h
        .query_all_by_label_contains("Cannot query field")
        .next()
        .is_none());
    type_in(&mut h, "GraphQL variables", "{\"");
    assert!(h.query_by_label("id: ID!").is_some());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(tab_body(&h).graphql_variables, "{\"id\": ");
    // A value of the wrong type, as graphql-js's coerceVariableValues
    // words it, under the variables.
    for c in "true}".chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.query_all_by_label_contains(
            "Variable \"$id\" got invalid value true; ID cannot represent value: true"
        )
        .next()
        .is_some(),
        "{:?}",
        tab_body(&h).graphql_variables
    );
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::S);
    h.run_steps(3);
    drop(h);

    // The next session keeps the schema for this collection and endpoint.
    let h = open(&project, &request);
    let tab = h.state().http.tabs.active_tab().unwrap();
    assert!(matches!(&tab.schema, Some(Ok(_))));
    assert!(
        tab.schema_origin
            .starts_with("file schema.graphql, kept since"),
        "{}",
        tab.schema_origin
    );
}
