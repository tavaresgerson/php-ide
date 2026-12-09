//! Gate of Phase 25 (PLANO-3X) — New Table… and Modify Table… through the
//! window: a table with a key, a foreign key, an index and a check; then a
//! new column, a type change and a rename (SQLite rebuilds); the preview
//! checked before Execute; the server's error shown in the dialog. SQLite
//! always; PostgreSQL, MySQL and MariaDB with `scripts/db-test-servers.sh`.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use crate::database::{DatabaseState, ExplorerAction, Group, Node, ObjectKind, PasswordChange};
use crate::modeler::table_dialog::state::Phase;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

fn run_sql(url: &str, statements: &[&str]) {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

/// The types each server is given: (integer, money, wider money).
fn types(kind: DriverKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        DriverKind::PostgreSql => ("integer", "numeric(10,2)", "numeric(12,2)"),
        DriverKind::MySql => ("int", "decimal(10,2)", "decimal(12,2)"),
        _ => ("INTEGER", "NUMERIC(10,2)", "REAL"),
    }
}

fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str, schema: &str) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new("modeler gate", driver);
    let password = source.apply_url(url, root).unwrap();
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    step_until(h, "the connection", |h| h.state().db.is_connected(&id));
    reload(h, &id, schema);
    id
}

fn reload(h: &mut Harness<'static, PhpIdeApp>, id: &str, schema: &str) {
    h.state_mut().db.load_schema(id, schema);
    step_until(h, "the schema", |h| {
        h.state()
            .db
            .catalogs
            .get(id)
            .is_some_and(|c| c.schemas.contains_key(schema) && c.loading.is_empty())
    });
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

/// Clicks the last control named `label` (the dialog is drawn last).
fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"))
        .click();
    h.run_steps(3);
}

fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

fn preview(h: &Harness<'static, PhpIdeApp>) -> String {
    h.state()
        .db
        .table_dialog
        .as_ref()
        .expect("the dialog")
        .preview
        .text()
}

fn execute(h: &mut Harness<'static, PhpIdeApp>, kind: DriverKind) {
    button(h, "Execute");
    if kind == DriverKind::MySql {
        let phase = h.state().db.table_dialog.as_ref().map(|d| d.phase.clone());
        assert_eq!(
            phase,
            Some(Phase::Confirming),
            "MySQL and MariaDB ask first (D23)"
        );
        button(h, "Execute Anyway");
    }
}

fn read_table(
    h: &Harness<'static, PhpIdeApp>,
    id: &str,
    schema: &str,
    name: &str,
) -> phpide_db::introspect::Table {
    h.state().db.catalogs[id].schemas[schema]
        .table(name)
        .unwrap_or_else(|| panic!("no {name} in {schema}"))
        .clone()
}

/// New Table…: columns, a foreign key, an index and a check, then Execute.
fn create(h: &mut Harness<'static, PhpIdeApp>, id: &str, schema: &str, kind: DriverKind) {
    let (int, money, _) = types(kind);
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::NewTable(id.into(), schema.into()),
    );
    h.run_steps(3);
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the dialog: {unnamed:#?}"
    );
    fill(h, "Table name", "gate_orders");
    fill(h, "Type of id", int);
    button(h, "Add Column");
    fill(h, "Column 2 name", "customer_id");
    fill(h, "Type of customer_id", int);
    click(h, "customer_id not null");
    button(h, "Add Column");
    fill(h, "Column 3 name", "total");
    fill(h, "Type of total", money);
    button(h, "Foreign Keys (0)");
    button(h, "Add Foreign Key");
    fill(h, "Foreign key 1 name", "gate_orders_customer");
    fill(h, "Foreign key 1 columns", "customer_id");
    click(h, "(choose)");
    click(h, "gate_customers");
    fill(h, "Foreign key 1 referenced columns", "id");
    button(h, "Indexes (0)");
    button(h, "Add Index");
    fill(h, "Index 1 name", "gate_orders_customer_idx");
    fill(h, "Index 1 columns", "customer_id");
    button(h, "Checks (0)");
    button(h, "Add Check");
    fill(h, "Check 1 name", "gate_total_positive");
    fill(h, "Check 1 condition", "total >= 0");
    let ddl = preview(h);
    assert!(ddl.contains("CREATE TABLE"), "{ddl}");
    assert!(
        ddl.contains("FOREIGN KEY") && ddl.contains("gate_customers"),
        "{ddl}"
    );
    assert!(ddl.contains("CHECK (total >= 0)"), "{ddl}");
    assert!(ddl.contains("gate_orders_customer_idx"), "{ddl}");
    assert!(h
        .state()
        .db
        .table_dialog
        .as_ref()
        .unwrap()
        .problems
        .is_empty());
    execute(h, kind);
    step_until(h, "the table written", |h| {
        h.state().db.table_dialog.is_none()
    });
    reload(h, id, schema);
    let table = read_table(h, id, schema, "gate_orders");
    assert_eq!(table.columns.len(), 3);
    assert_eq!(table.foreign_keys.len(), 1);
    assert_eq!(table.foreign_keys[0].referenced_table, "gate_customers");
    assert!(table
        .indexes
        .iter()
        .any(|index| index.name == "gate_orders_customer_idx"));
    assert_eq!(table.checks.len(), 1, "{:?}", table.checks);
}

/// Modify Table… (Ctrl+F6): a new column, a type, a rename.
fn modify(
    h: &mut Harness<'static, PhpIdeApp>,
    id: &str,
    schema: &str,
    kind: DriverKind,
    url: &str,
) {
    let (_, _, wider) = types(kind);
    {
        let expanded = &mut h.state_mut().db.tree.expanded;
        expanded.insert(Node::Source(id.into()));
        expanded.insert(Node::Schema(id.into(), schema.into()));
        expanded.insert(Node::Group(id.into(), schema.into(), Group::Tables));
    }
    h.run_steps(3);
    click(h, "gate_orders");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F6);
    h.run_steps(3);
    assert!(
        h.state().db.table_dialog.is_some(),
        "Ctrl+F6 opens Modify Table…"
    );
    assert!(
        preview(h).is_empty(),
        "a table read back has nothing to change: {}",
        preview(h)
    );
    assert!(h.query_by_label("DDL preview").is_some());
    button(h, "Add Column");
    fill(h, "Column 4 name", "note");
    fill(h, "Type of total", wider);
    fill(h, "Column 2 name", "buyer_id");
    let ddl = preview(h);
    if kind == DriverKind::Sqlite {
        assert!(ddl.contains("SQLite cannot make this change"), "{ddl}");
        assert!(
            ddl.contains("SELECT \"id\", \"customer_id\", \"total\" FROM"),
            "{ddl}"
        );
    } else {
        assert!(ddl.contains("RENAME COLUMN"), "{ddl}");
    }
    execute(h, kind);
    step_until(h, "the change written", |h| {
        h.state().db.table_dialog.is_none()
    });
    reload(h, id, schema);
    let table = read_table(h, id, schema, "gate_orders");
    let names: Vec<&str> = table.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "buyer_id", "total", "note"]);
    assert_eq!(table.foreign_keys[0].columns, ["buyer_id"]);
    let quoted = |name: &str| phpide_db::grid::quote_ident(kind, name);
    let count = format!(
        "SELECT COUNT(*) FROM {}.{}",
        quoted(schema),
        quoted("gate_orders")
    );
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    let rows = session.execute(&count, &QueryOptions::default()).unwrap();
    assert!(
        format!("{rows:?}").contains("Int(1)"),
        "the row survived: {rows:?}"
    );
}

/// A check the existing row breaks: the server's error stays in the dialog.
fn refused(h: &mut Harness<'static, PhpIdeApp>, id: &str, schema: &str, kind: DriverKind) {
    let ctx = h.ctx.clone();
    let node = Node::Object(
        id.into(),
        schema.into(),
        ObjectKind::Table,
        "gate_orders".into(),
    );
    crate::database::apply_explorer(h.state_mut(), &ctx, ExplorerAction::ModifyTable(node));
    h.run_steps(3);
    button(h, "Checks (1)");
    button(h, "Add Check");
    fill(h, "Check 2 name", "gate_total_huge");
    fill(h, "Check 2 condition", "total > 1000000");
    execute(h, kind);
    step_until(h, "the server's answer", |h| {
        matches!(
            h.state().db.table_dialog.as_ref().map(|d| &d.phase),
            Some(Phase::Failed { .. })
        )
    });
    assert!(
        h.query_by_label_contains("failed:").is_some(),
        "the error is shown"
    );
    button(h, "Cancel");
    assert!(h.state().db.table_dialog.is_none());
}

fn gate(url: &str, kind: DriverKind, schema: &str, setup: &[&str]) {
    run_sql(url, setup);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, url, schema);
    create(&mut h, &id, schema, kind);
    let insert = format!("INSERT INTO {schema}.gate_orders (customer_id, total) VALUES (1, 10)");
    run_sql(url, &[&insert]);
    modify(&mut h, &id, schema, kind, url);
    refused(&mut h, &id, schema, kind);
    h.state_mut().db.shutdown();
}

#[test]
fn gate_db_table_editor_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("shop.sqlite").display());
    gate(
        &url,
        DriverKind::Sqlite,
        "main",
        &[
            "CREATE TABLE gate_customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL)",
            "INSERT INTO gate_customers VALUES (1, 'a@b.c')",
        ],
    );
}

#[test]
fn gate_db_table_editor_servers() {
    let servers = [
        (
            "PHPIDE_TEST_POSTGRES_URL",
            DriverKind::PostgreSql,
            "gate_model",
            "integer",
        ),
        ("PHPIDE_TEST_MYSQL_URL", DriverKind::MySql, "phpide", "int"),
        (
            "PHPIDE_TEST_MARIADB_URL",
            DriverKind::MySql,
            "phpide",
            "int",
        ),
    ];
    for (variable, kind, schema, int) in servers {
        let Ok(url) = std::env::var(variable) else {
            eprintln!("BLOCKED: {variable} missing; the table editor is not checked there");
            continue;
        };
        let create_schema = if kind == DriverKind::PostgreSql {
            vec![
                format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
                format!("CREATE SCHEMA {schema}"),
            ]
        } else {
            vec![
                format!("DROP TABLE IF EXISTS {schema}.gate_orders"),
                format!("DROP TABLE IF EXISTS {schema}.gate_customers"),
            ]
        };
        let customers = format!("CREATE TABLE {schema}.gate_customers (id {int} PRIMARY KEY, email VARCHAR(80) NOT NULL)");
        let row = format!("INSERT INTO {schema}.gate_customers VALUES (1, 'a@b.c')");
        let mut setup: Vec<&str> = create_schema.iter().map(String::as_str).collect();
        setup.push(&customers);
        setup.push(&row);
        gate(&url, kind, schema, &setup);
    }
}

/// Review images of the dialog in the three themes
/// (`target/snapshots/modeler-table-dialog-*.png`):
/// `cargo test -p phpide-ui -- --ignored modeler_screenshots`.
#[test]
#[ignore = "writes review images"]
fn modeler_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("shop.sqlite").display());
    run_sql(
        &url,
        &["CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE)"],
    );
    let root = dir.path().to_path_buf();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url, "main");
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::NewTable(id, "main".into()),
    );
    h.run_steps(3);
    fill(&mut h, "Table name", "orders");
    button(&mut h, "Add Column");
    fill(&mut h, "Column 2 name", "customer_id");
    fill(&mut h, "Type of customer_id", "INTEGER");
    click(&mut h, "customer_id not null");
    button(&mut h, "Add Column");
    fill(&mut h, "Column 3 name", "total");
    fill(&mut h, "Type of total", "NUMERIC(10,2)");
    fill(&mut h, "Default of total", "0");
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    for (theme, label) in [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ] {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 900.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("modeler-table-dialog-{label}.png")));
    }
    h.state_mut().db.shutdown();
}
