//! Gate of Phase 18 — export, import, dump and restore — through the
//! window: a table exported as CSV and JSON from its data tab, both files
//! imported back into new tables from the explorer (the same rows come
//! back), a bad file that stops the import; and a PostgreSQL schema dumped
//! and restored with the server's own tools. SQLite always; PostgreSQL,
//! MySQL and MariaDB with `scripts/db-test-servers.sh`.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::database::{DatabaseState, Node, PasswordChange, TransferDialog};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions, Value};

fn run_sql(url: &str, statements: &[&str]) {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

/// Every row of a query as text.
fn rows(url: &str, sql: &str) -> Vec<Vec<String>> {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    match session.execute(sql, &QueryOptions::default()).unwrap() {
        // Documents compared as JSON: MariaDB keeps a JSON column's text as
        // written, and a JSON file writes it compact.
        phpide_db::ExecResult::Rows { rows, .. } => rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|value| match value {
                        phpide_db::Value::Json(text) => {
                            serde_json::from_str::<serde_json::Value>(text)
                                .map(|json| json.to_string())
                                .unwrap_or_else(|_| text.clone())
                        }
                        other => phpide_db::formats::plain_text(other),
                    })
                    .collect()
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn setup(url: &str, kind: DriverKind) {
    let create = match kind {
        DriverKind::PostgreSql => {
            "CREATE TABLE xfer_people (id INTEGER PRIMARY KEY, name TEXT, price NUMERIC(10,2), \
             born DATE, info JSONB)"
        }
        DriverKind::MySql => {
            "CREATE TABLE xfer_people (id INT PRIMARY KEY, name TEXT, price DECIMAL(10,2), \
             born DATE, info JSON)"
        }
        DriverKind::SqlServer => {
            "CREATE TABLE xfer_people (id INT PRIMARY KEY, name NVARCHAR(MAX), \
             price DECIMAL(10,2), born DATE, info NVARCHAR(MAX))"
        }
        _ => "CREATE TABLE xfer_people (id INTEGER PRIMARY KEY, name TEXT, price NUMERIC, born DATE, info TEXT)",
    };
    let name = phpide_db::grid::sql_literal(kind, &Value::Text("Ana, \"A\"\nsecond line".into()));
    run_sql(
        url,
        &[
            "DROP TABLE IF EXISTS xfer_people",
            "DROP TABLE IF EXISTS people_csv",
            "DROP TABLE IF EXISTS people_json",
            "DROP TABLE IF EXISTS people_bad",
            create,
            &format!(
                "INSERT INTO xfer_people VALUES (1, {name}, 10.50, '1990-05-17', '{{\"a\": 1}}'), \
                 (2, 'Bob', NULL, NULL, NULL), (3, NULL, 0.25, '2000-01-01', '[1, 2]')"
            ),
        ],
    );
}

fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new("transfer gate", driver);
    let password = source.apply_url(url, root).unwrap();
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    app.db.tree.expanded.insert(Node::Source(id.clone()));
    step_until(h, "the explorer", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.list.is_some() && c.loading.is_empty())
    });
    id
}

fn schema_of(h: &Harness<'static, PhpIdeApp>, id: &str) -> String {
    h.state().db.catalogs[id]
        .list
        .as_ref()
        .and_then(|list| list.current.clone())
        .expect("the default schema")
}

fn wait_schema(h: &mut Harness<'static, PhpIdeApp>, id: &str, schema: &str) {
    step_until(h, "the schema", |h| {
        h.state()
            .db
            .catalogs
            .get(id)
            .is_some_and(|c| c.schemas.contains_key(schema) && c.loading.is_empty())
    });
}

fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"))
        .click();
    h.run_steps(3);
}

/// Replaces the text of the field labelled `label`.
fn type_into(h: &mut Harness<'static, PhpIdeApp>, label: &str, text: &str) {
    click(h, label);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.event(egui::Event::Text(text.to_string()));
    h.run_steps(3);
}

/// Chooses `option` in the select showing `current`.
fn choose(h: &mut Harness<'static, PhpIdeApp>, current: &str, option: &str) {
    click(h, current);
    click(h, option);
}

fn export<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a crate::database::ExportDialog {
    match h.state().db.transfer.as_ref() {
        Some(TransferDialog::Export(dialog)) => dialog,
        _ => panic!("the export dialog"),
    }
}

fn import<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a crate::database::ImportDialog {
    match h.state().db.transfer.as_ref() {
        Some(TransferDialog::Import(dialog)) => dialog,
        _ => panic!("the import dialog"),
    }
}

fn dump<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a crate::database::DumpDialog {
    match h.state().db.transfer.as_ref() {
        Some(TransferDialog::Dump(dialog)) => dialog,
        _ => panic!("the dump dialog"),
    }
}

/// Phase 18 on one database, through the window.
fn transfer_gate(url: &str) {
    let kind = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    setup(url, kind);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, url);
    let schema = schema_of(&h, &id);
    wait_schema_loaded(&mut h, &id, &schema);
    let original = rows(url, "SELECT * FROM xfer_people ORDER BY id");

    // 18.1 — the table's data tab: Export Data… as CSV, then as JSON.
    h.state_mut()
        .db
        .open_data(&id, &schema, "xfer_people", None);
    step_until(&mut h, "the page", |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| !tab.loading && tab.data.is_some())
    });
    h.run_steps(3);
    for (format, file) in [("CSV", "people.csv"), ("JSON", "people.json")] {
        click(&mut h, "Export Data…");
        assert_eq!(export(&h).scope, crate::database::ExportScope::All);
        if format == "JSON" {
            choose(&mut h, "CSV", "JSON");
        }
        type_into(&mut h, "Export file", file);
        click(&mut h, "Export");
        step_until(&mut h, "the export", |h| {
            match h.state().db.transfer.as_ref() {
                Some(TransferDialog::Export(dialog)) => dialog.outcome.is_some(),
                _ => false,
            }
        });
        let outcome = export(&h).outcome.clone().unwrap();
        assert_eq!(
            outcome,
            Ok(format!("3 row(s) written to {file}")),
            "{format}"
        );
        click(&mut h, "Close");
        assert!(h.state().db.transfer.is_none());
    }
    let csv = std::fs::read_to_string(root.join("people.csv")).unwrap();
    assert!(csv.starts_with("id,name,price,born,info\n"), "{csv}");
    assert!(csv.contains("\"Ana, \"\"A\"\"\nsecond line\""), "{csv}");

    // 18.2 — both files imported back, into new tables, from the explorer's
    // Import Data… of the schema.
    for (file, table) in [("people.csv", "people_csv"), ("people.json", "people_json")] {
        explorer_action(
            &mut h,
            crate::database::ExplorerAction::Import(Node::Schema(id.clone(), schema.clone())),
        );
        assert!(import(&h).data.is_none());
        type_into(&mut h, "File to import", file);
        step_until(&mut h, "the file", |h| import(h).data.is_some());
        h.run_steps(2);
        assert_eq!(import(&h).data.as_ref().unwrap().rows.len(), 3);
        // A new table: the types come from the values.
        choose(&mut h, "Existing table", "New table");
        type_into(&mut h, "New table", table);
        h.run_steps(3);
        assert!(import(&h).columns.iter().all(|column| column.include));
        click(&mut h, "Import");
        step_until(&mut h, "the import", |h| {
            import(h).report.is_some() || import(h).error.is_some()
        });
        let dialog = import(&h);
        assert_eq!(dialog.error, None, "{file}");
        let report = dialog.report.clone().unwrap();
        assert!(
            report.committed && report.inserted == 3,
            "{file}: {report:?}"
        );
        assert!(
            h.query_by_label_contains("3 row(s) imported").is_some(),
            "the report is shown"
        );
        click(&mut h, "Close");
        assert_eq!(
            rows(url, &format!("SELECT * FROM {table} ORDER BY id")),
            original,
            "{file}"
        );
    }
    // The new tables are in the explorer.
    wait_schema(&mut h, &id, &schema);
    assert!(h.state().db.catalogs[&id].schemas[&schema]
        .table("people_json")
        .is_some());

    // A file with a bad row (a key already there) into an existing table:
    // nothing is kept, the row is named.
    std::fs::write(root.join("bad.csv"), "id,name\n10,x\n1,repeated\n").unwrap();
    explorer_action(
        &mut h,
        crate::database::ExplorerAction::Import(Node::Object(
            id.clone(),
            schema.clone(),
            crate::database::ObjectKind::Table,
            "xfer_people".into(),
        )),
    );
    type_into(&mut h, "File to import", "bad.csv");
    step_until(&mut h, "the file", |h| import(h).data.is_some());
    h.run_steps(3);
    assert!(!import(&h).new_table, "into the table it was opened from");
    click(&mut h, "Import");
    step_until(&mut h, "the import", |h| import(h).report.is_some());
    let report = import(&h).report.clone().unwrap();
    assert!(!report.committed, "{report:?}");
    assert_eq!(report.failed[0].row, 1, "the repeated key");
    assert!(h.query_by_label_contains("Row 2:").is_some());
    click(&mut h, "Close");
    assert_eq!(
        rows(url, "SELECT COUNT(*) FROM xfer_people WHERE id = 10"),
        [["0"]]
    );

    // 18.3 — PostgreSQL: dump of a schema and restore, with the server's
    // tools; the version is checked and the command line shown.
    if kind == DriverKind::PostgreSql {
        dump_and_restore(&mut h, url, &id, &root);
    }

    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(unnamed.is_empty(), "controls without a name: {unnamed:#?}");
    h.state_mut().db.shutdown();
    run_sql(
        url,
        &[
            "DROP TABLE IF EXISTS xfer_people",
            "DROP TABLE IF EXISTS people_csv",
            "DROP TABLE IF EXISTS people_json",
        ],
    );
}

/// What the explorer's context menu does.
fn explorer_action(h: &mut Harness<'static, PhpIdeApp>, action: crate::database::ExplorerAction) {
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(h.state_mut(), &ctx, action);
    h.run_steps(3);
}

fn wait_schema_loaded(h: &mut Harness<'static, PhpIdeApp>, id: &str, schema: &str) {
    h.state_mut().db.load_schema(id, schema);
    wait_schema(h, id, schema);
}

fn dump_and_restore(h: &mut Harness<'static, PhpIdeApp>, url: &str, id: &str, root: &Path) {
    let Ok(tools) = std::env::var("PHPIDE_TEST_PG_TOOLS") else {
        eprintln!("BLOCKED: PHPIDE_TEST_PG_TOOLS missing; dump and restore not checked");
        return;
    };
    run_sql(
        url,
        &[
            "DROP SCHEMA IF EXISTS gate_dump CASCADE",
            "CREATE SCHEMA gate_dump",
            "CREATE TABLE gate_dump.items (id INT PRIMARY KEY, name TEXT)",
            "INSERT INTO gate_dump.items VALUES (1, 'one'), (2, 'two')",
        ],
    );
    let schema_node = Node::Schema(id.to_string(), "gate_dump".into());
    explorer_action(
        h,
        crate::database::ExplorerAction::Dump(schema_node.clone(), false),
    );
    type_into(h, "Tools folder", &tools);
    type_into(h, "To file", "gate_dump.sql");
    step_until(h, "the tool", |h| {
        dump(h).found.is_some() && dump(h).server.is_some()
    });
    h.run_steps(3);
    let dialog = dump(h);
    assert!(
        dialog.command.contains("--schema=gate_dump"),
        "{}",
        dialog.command
    );
    assert!(
        !dialog.command.contains("gate@"),
        "no password: {}",
        dialog.command
    );
    assert!(
        h.query_by_label_contains("cannot dump").is_none(),
        "the server's own tools fit"
    );
    click(h, "Dump");
    step_until(h, "the dump", |h| dump(h).exit.is_some());
    assert_eq!(dump(h).exit, Some(Ok(0)), "{:?}", dump(h).output);
    assert!(h.query_by_label_contains("the file is written").is_some());
    click(h, "Close");
    let script = std::fs::read_to_string(root.join("gate_dump.sql")).unwrap();
    assert!(script.contains("CREATE TABLE gate_dump.items"), "{script}");
    run_sql(url, &["DROP SCHEMA gate_dump CASCADE"]);

    // Restore into the data source.
    explorer_action(
        h,
        crate::database::ExplorerAction::Dump(Node::Source(id.to_string()), true),
    );
    assert_eq!(dump(h).folder, tools, "the tools folder is remembered");
    type_into(h, "From file", "gate_dump.sql");
    step_until(h, "psql", |h| dump(h).found.is_some());
    h.run_steps(3);
    assert!(dump(h).command.contains("psql"), "{}", dump(h).command);
    click(h, "Restore");
    step_until(h, "the restore", |h| dump(h).exit.is_some());
    assert_eq!(dump(h).exit, Some(Ok(0)), "{:?}", dump(h).output);
    click(h, "Close");
    assert_eq!(
        rows(url, "SELECT name FROM gate_dump.items ORDER BY id"),
        [["one"], ["two"]]
    );
    run_sql(url, &["DROP SCHEMA gate_dump CASCADE"]);
}

/// Review images of the transfer dialogs (`target/snapshots/db-transfer-*.png`):
/// export and import on SQLite, dump on the PostgreSQL of
/// `scripts/db-test-servers.sh` when it is there:
/// `cargo test -p phpide-ui -- --ignored db_transfer_screenshots`.
#[test]
#[ignore = "writes review images"]
fn db_transfer_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("shots.db").display());
    setup(&url, DriverKind::Sqlite);
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    std::fs::write(
        root.join("customers.csv"),
        "id,name,city,joined,balance\n1,Ana,Recife,2024-01-05,10.50\n2,Bruno,Natal,2023-11-30,0\n3,Carla,,2024-02-29,-3.25\n",
    )
    .unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url);
    wait_schema_loaded(&mut h, &id, "main");
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    let shoot = |h: &mut Harness<'static, PhpIdeApp>, theme: ThemeId, name: &str| {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.state_mut().editors.clear_layouts();
        h.run_steps(3);
        h.state_mut().editors.clear_layouts();
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 900.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("db-transfer-{name}.png")));
    };
    // Export of a table.
    explorer_action(
        &mut h,
        crate::database::ExplorerAction::Export(Node::Object(
            id.clone(),
            "main".into(),
            crate::database::ObjectKind::Table,
            "xfer_people".into(),
        )),
    );
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("export-{label}"));
    }
    click(&mut h, "Close");
    // Import of a CSV file into a new table.
    explorer_action(
        &mut h,
        crate::database::ExplorerAction::Import(Node::Schema(id.clone(), "main".into())),
    );
    type_into(&mut h, "File to import", "customers.csv");
    step_until(&mut h, "the file", |h| import(h).data.is_some());
    choose(&mut h, "Existing table", "New table");
    h.run_steps(3);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("import-{label}"));
    }
    click(&mut h, "Import");
    step_until(&mut h, "the import", |h| import(h).report.is_some());
    shoot(&mut h, ThemeId::Dark, "import-done-dark");
    click(&mut h, "Close");
    h.state_mut().db.shutdown();

    // Dump of a PostgreSQL schema, with its output.
    let (Ok(url), Ok(tools)) = (
        std::env::var("PHPIDE_TEST_POSTGRES_URL"),
        std::env::var("PHPIDE_TEST_PG_TOOLS"),
    ) else {
        eprintln!("BLOCKED: no PostgreSQL; no dump screenshots");
        return;
    };
    run_sql(
        &url,
        &[
            "DROP SCHEMA IF EXISTS shots_dump CASCADE",
            "CREATE SCHEMA shots_dump",
            "CREATE TABLE shots_dump.items (id INT PRIMARY KEY, name TEXT)",
        ],
    );
    let id = connect(&mut h, &root, &url);
    explorer_action(
        &mut h,
        crate::database::ExplorerAction::Dump(Node::Schema(id.clone(), "shots_dump".into()), false),
    );
    type_into(&mut h, "Tools folder", &tools);
    step_until(&mut h, "the tool", |h| dump(h).found.is_some());
    h.run_steps(3);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("dump-{label}"));
    }
    click(&mut h, "Dump");
    step_until(&mut h, "the dump", |h| dump(h).exit.is_some());
    shoot(&mut h, ThemeId::Dark, "dump-done-dark");
    shoot(&mut h, ThemeId::Light, "dump-done-light");
    click(&mut h, "Close");
    h.state_mut().db.shutdown();
    run_sql(&url, &["DROP SCHEMA shots_dump CASCADE"]);
}

#[test]
fn gate_db_transfer_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("gate.db").display());
    transfer_gate(&url);
}

#[test]
fn gate_db_transfer_postgres() {
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; the PostgreSQL transfer gate did not run"
        );
        return;
    };
    transfer_gate(&url);
}

#[test]
fn gate_db_transfer_mysql() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MYSQL_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_MYSQL_URL missing; the MySQL transfer gate did not run");
        return;
    };
    transfer_gate(&url);
}

#[test]
fn gate_db_transfer_mariadb() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MARIADB_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_MARIADB_URL missing; the MariaDB transfer gate did not run"
        );
        return;
    };
    transfer_gate(&url);
}

#[test]
fn gate_db_transfer_sqlserver() {
    let Ok(url) = std::env::var("PHPIDE_TEST_SQLSERVER_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_SQLSERVER_URL missing; the SQL Server transfer gate did not run"
        );
        return;
    };
    transfer_gate(&url);
}
