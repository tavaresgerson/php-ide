//! Gate of Phase 40 (PLANO-3X) — import and export through the window: a
//! data source's schema imported into an open model (choosing its tables,
//! keeping the model's own), pasted SQL imported and undone in one step;
//! the model's SQL exported for another database and run there (SQLite
//! always, PostgreSQL and MySQL/MariaDB when the test servers are up); the
//! documentation as HTML and as Markdown, and the diagram as PNG and SVG.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

use crate::database::{DatabaseState, PasswordChange};
use crate::gate_modeler::{button, ctrl, tab};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

const SHOP: &[&str] = &[
    "CREATE TABLE customers (id INTEGER PRIMARY KEY, email VARCHAR(120) NOT NULL)",
    "CREATE TABLE addresses (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), city VARCHAR(60))",
    "CREATE TABLE coupons (id INTEGER PRIMARY KEY, code VARCHAR(20) NOT NULL)",
    "CREATE TABLE payments (id INTEGER PRIMARY KEY, amount NUMERIC(10,2) NOT NULL)",
];

/// A SQLite data source with the tables above, read by the explorer.
fn data_source(h: &mut Harness<'static, PhpIdeApp>, root: &Path) -> String {
    let url = format!("sqlite://{}", root.join("shop.sqlite").display());
    let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
    for sql in SHOP {
        session.execute(sql, &QueryOptions::default()).unwrap();
    }
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    let mut source = DataSource::new("shop", DriverKind::Sqlite);
    source.apply_url(&url, root).unwrap();
    let id = source.id.clone();
    app.db.save_source(source, PasswordChange::Keep).unwrap();
    app.db.connect(&id);
    step_until(h, "the connection", |h| h.state().db.is_connected(&id));
    h.state_mut().db.load_schema(&id, "main");
    step_until(h, "the schema", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.contains_key("main"))
    });
    id
}

fn open_example(h: &mut Harness<'static, PhpIdeApp>, root: &Path) -> PathBuf {
    let path = root.join("database/shop.dbml");
    let model = phpide_schema::dbml::parse(crate::modeler::model_editor::new_model::EXAMPLE)
        .unwrap()
        .model;
    crate::modeler::model_editor::new_model::write_new(&path, model).unwrap();
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    crate::modeler::model_editor::service::open(h.state_mut(), &path);
    h.run_steps(4);
    path
}

fn radio(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
}

fn menu(h: &mut Harness<'static, PhpIdeApp>, path: &[&str]) {
    for label in path {
        let node = h
            .get_all_by_label(label)
            .last()
            .unwrap_or_else(|| panic!("no {label}"));
        node.click();
        h.run_steps(2);
    }
    h.run_steps(2);
}

fn has(h: &Harness<'static, PhpIdeApp>, table: &str) -> bool {
    tab(h).unwrap().model().table(table).is_some()
}

#[test]
fn gate_modeler_import_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut h = harness(&root, Vec::new());
    data_source(&mut h, &root);
    let path = open_example(&mut h, &root);

    // A schema, three of its four tables, the model's own tables kept.
    button(&mut h, "Import…");
    radio(&mut h, "Database schema");
    // The list of tables appears; the dialog settles around it.
    h.run_steps(3);
    h.get_by_label("payments").click();
    h.run_steps(2);
    radio(&mut h, "Keep the model's table");
    h.run_steps(2);
    assert!(
        h.query_by_label_contains("Already in the model: customers")
            .is_some(),
        "the preview names the tables the model has"
    );
    button(&mut h, "Import");
    assert!(has(&h, "addresses") && has(&h, "coupons"));
    assert!(!has(&h, "payments"), "left unchecked");
    let customers = tab(&h).unwrap().model().table("customers").unwrap();
    assert!(
        customers.table.column("email").is_some(),
        "the model's own, kept"
    );
    assert!(h.query_by_label_contains("2 tables imported").is_some());

    // Pasted SQL, in one step.
    button(&mut h, "Import…");
    radio(&mut h, "Pasted SQL");
    let text = h
        .get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .last()
        .unwrap();
    text.click();
    h.run_steps(1);
    h.event(egui::Event::Paste(
        "CREATE TABLE invoices (id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id));"
            .into(),
    ));
    h.run_steps(3);
    button(&mut h, "Import");
    assert!(has(&h, "invoices"));
    h.key_press(egui::Key::Escape);
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    h.run_steps(2);
    assert!(!has(&h, "invoices"), "one undo step");

    exports(&mut h, &path);
}

fn exports(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    let dir = path.parent().unwrap();
    menu(h, &["Export", "SQL File", "SQLite"]);
    let sqlite = dir.join("shop.sqlite.sql");
    assert!(sqlite.exists(), "{:?}", h.query_by_label_contains("export"));
    let tables: Vec<String> = tab(h)
        .unwrap()
        .model()
        .tables
        .iter()
        .map(|t| t.qualified())
        .collect();
    run_sqlite(&std::fs::read_to_string(&sqlite).unwrap(), dir, &tables);
    menu(h, &["Export", "SQL File", "PostgreSQL (the model's)"]);
    run_on_servers(h, dir);
    menu(h, &["Export", "Documentation (HTML)"]);
    let page = std::fs::read_to_string(dir.join("shop.html")).unwrap();
    for text in [
        "<svg",
        "id=\"addresses\"",
        "FK → customers.id",
        "order_status",
    ] {
        assert!(page.contains(text), "{text} in the page");
    }
    menu(h, &["Export", "Documentation (Markdown)"]);
    let markdown = std::fs::read_to_string(dir.join("shop.md")).unwrap();
    assert!(markdown.contains("![The diagram of shop](shop.svg)"));
    assert!(dir.join("shop.svg").exists());
    menu(h, &["Export", "PNG Image, Transparent"]);
    let png = std::fs::read(dir.join("shop.png")).unwrap();
    assert_eq!(&png[1..4], b"PNG");
}

/// The exported SQLite script creates the model in a new database.
fn run_sqlite(script: &str, dir: &Path, tables: &[String]) {
    let url = format!("sqlite://{}", dir.join("exported.sqlite").display());
    let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
    run(&mut *session, script, phpide_sql::Dialect::Standard);
    let found = session
        .execute(
            "SELECT name FROM sqlite_master WHERE type = 'table'",
            &QueryOptions::default(),
        )
        .unwrap();
    let found = format!("{found:?}");
    for table in tables {
        assert!(
            found.contains(&format!("\"{table}\"")),
            "{table} in {found}"
        );
    }
}

fn run(session: &mut dyn phpide_db::DbSession, script: &str, dialect: phpide_sql::Dialect) {
    for range in phpide_sql::statement_ranges(script, dialect) {
        let statement = script[range].trim();
        if !statement.is_empty() {
            session
                .execute(statement, &QueryOptions::default())
                .unwrap_or_else(|e| panic!("{statement}: {e:?}"));
        }
    }
}

/// The exports for PostgreSQL and MySQL/MariaDB, run on the test servers.
fn run_on_servers(h: &mut Harness<'static, PhpIdeApp>, dir: &Path) {
    if let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") {
        let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
        for sql in [
            "DROP SCHEMA IF EXISTS gate_export CASCADE",
            "CREATE SCHEMA gate_export",
            "SET search_path TO gate_export",
        ] {
            session.execute(sql, &QueryOptions::default()).unwrap();
        }
        let script = std::fs::read_to_string(dir.join("shop.sql")).unwrap();
        run(&mut *session, &script, phpide_sql::Dialect::PostgreSql);
        let _ = session.execute("DROP SCHEMA gate_export CASCADE", &QueryOptions::default());
    } else {
        eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; the PostgreSQL export did not run");
    }
    for variable in ["PHPIDE_TEST_MYSQL_URL", "PHPIDE_TEST_MARIADB_URL"] {
        let Ok(url) = std::env::var(variable) else {
            eprintln!("BLOCKED: {variable} missing; that export did not run");
            continue;
        };
        let label = if variable.contains("MARIADB") {
            "MariaDB"
        } else {
            "MySQL"
        };
        menu(h, &["Export", "SQL File", label]);
        let file = dir.join(format!("shop.{}.sql", label.to_lowercase()));
        let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
        for sql in [
            "DROP DATABASE IF EXISTS gate_export",
            "CREATE DATABASE gate_export",
            "USE gate_export",
        ] {
            session.execute(sql, &QueryOptions::default()).unwrap();
        }
        run(
            &mut *session,
            &std::fs::read_to_string(file).unwrap(),
            phpide_sql::Dialect::MySql,
        );
        let _ = session.execute("DROP DATABASE gate_export", &QueryOptions::default());
    }
}

/// Review images (`target/snapshots/modeler-import-*.png`, the Import
/// dialog on a schema with a name the model has, and
/// `modeler-export-*.png`, the Export menu):
/// `cargo test -p phpide-ui -- --ignored io_screenshots`.
#[test]
#[ignore = "writes review images"]
fn io_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut h = harness(&root, Vec::new());
    data_source(&mut h, &root);
    open_example(&mut h, &root);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    let shoot = |h: &mut Harness<'static, PhpIdeApp>, name: &str| {
        for (theme, label) in themes {
            let ctx = h.ctx.clone();
            install(&ctx, Theme::new(theme, Density::Comfortable));
            h.run_steps(3);
            let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
                h.state_mut().frame_ui(ui)
            });
            image.write_png(&out.join(format!("modeler-{name}-{label}.png")));
        }
    };
    button(&mut h, "Import…");
    radio(&mut h, "Database schema");
    h.run_steps(3);
    shoot(&mut h, "import");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    button(&mut h, "Export");
    h.get_all_by_label("SQL File").last().unwrap().hover();
    h.run_steps(3);
    shoot(&mut h, "export");
}
