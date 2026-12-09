//! Gate of Phase 27 (PLANO-3X) — the main plan's criterion for the
//! modeler: a schema created with the modeler (tables, keys, an index),
//! compared with another schema, and the migration applied to it; then
//! both schemas compare the same. SQLite (two files) always; PostgreSQL,
//! MySQL and MariaDB (two schemas of one server) with
//! `scripts/db-test-servers.sh`. Plus the review images of the comparison
//! and of the new schema's diagram in the three themes.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use crate::database::{DatabaseState, ExplorerAction, PasswordChange};
use crate::modeler::compare::state::{CompareTab, Phase, SideSpec};
use crate::modeler::compare::update::Action as CompareAction;
use crate::modeler::mvu::Router;
use crate::modeler::tabs::ModelerTab;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

fn run_sql(url: &str, statements: &[String]) {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

fn scalar(url: &str, sql: &str) -> String {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    match session.execute(sql, &QueryOptions::default()).unwrap() {
        phpide_db::ExecResult::Rows { rows, .. } => rows[0][0].display(),
        other => panic!("{other:?}"),
    }
}

/// Where the two schemas live.
struct Place {
    kind: DriverKind,
    dev: (String, String),
    prod: (String, String),
    int: &'static str,
}

fn add_source(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str, name: &str) -> String {
    let mut source = DataSource::new(
        name,
        DriverKind::from_name(url.split("://").next().unwrap()).unwrap(),
    );
    let password = source.apply_url(url, root).unwrap();
    let id = source.id.clone();
    let db = &mut h.state_mut().db;
    db.save_source(
        source,
        password.map_or(PasswordChange::Keep, PasswordChange::Set),
    )
    .unwrap();
    db.connect(&id);
    step_until(h, "the connection", |h| h.state().db.is_connected(&id));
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

fn fill(h: &mut Harness<'static, PhpIdeApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

fn execute_dialog(h: &mut Harness<'static, PhpIdeApp>, kind: DriverKind) {
    button(h, "Execute");
    if kind == DriverKind::MySql {
        button(h, "Execute Anyway");
    }
    step_until(h, "the table written", |h| {
        h.state().db.table_dialog.is_none()
    });
}

/// The new schema, through New Table…: customers, and orders with a key
/// to it and an index.
fn model_dev(h: &mut Harness<'static, PhpIdeApp>, place: &Place) {
    let (id, schema) = &place.dev;
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::NewTable(id.clone(), schema.clone()),
    );
    h.run_steps(3);
    fill(h, "Table name", "customers");
    fill(h, "Type of id", place.int);
    for (n, (name, data_type)) in [("full_name", "varchar(80)"), ("email", "varchar(120)")]
        .iter()
        .enumerate()
    {
        button(h, "Add Column");
        fill(h, &format!("Column {} name", n + 2), name);
        fill(h, &format!("Type of {name}"), data_type);
    }
    execute_dialog(h, place.kind);
    reload(h, id, schema);
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::NewTable(id.clone(), schema.clone()),
    );
    h.run_steps(3);
    fill(h, "Table name", "orders");
    fill(h, "Type of id", place.int);
    button(h, "Add Column");
    fill(h, "Column 2 name", "customer_id");
    fill(h, "Type of customer_id", place.int);
    button(h, "Foreign Keys (0)");
    button(h, "Add Foreign Key");
    fill(h, "Foreign key 1 name", "orders_customer_fk");
    fill(h, "Foreign key 1 columns", "customer_id");
    h.get_all_by_label("(choose)").last().unwrap().click();
    h.run_steps(3);
    h.get_all_by_label("customers").last().unwrap().click();
    h.run_steps(3);
    fill(h, "Foreign key 1 referenced columns", "id");
    button(h, "Indexes (0)");
    button(h, "Add Index");
    fill(h, "Index 1 name", "orders_customer_idx");
    fill(h, "Index 1 columns", "customer_id");
    execute_dialog(h, place.kind);
    reload(h, id, schema);
}

fn compare_tab<'a>(h: &'a Harness<'static, PhpIdeApp>) -> &'a CompareTab {
    let tabs = &h.state().db.modeler;
    match tabs.active.and_then(|index| tabs.tabs.get(index)) {
        Some(ModelerTab::Compare(tab)) => tab,
        _ => panic!("no comparison in front"),
    }
}

/// Compare With… on the new schema, against the old one.
fn open_comparison(h: &mut Harness<'static, PhpIdeApp>, place: &Place) {
    let ctx = h.ctx.clone();
    let (id, schema) = &place.dev;
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::Compare(id.clone(), schema.clone()),
    );
    h.run_steps(3);
    let (target, target_schema) = place.prod.clone();
    let dialect = crate::modeler::service::dialect(&h.state().db, &target).unwrap();
    let spec = SideSpec::Database {
        source: target,
        schema: target_schema.clone(),
    };
    let tabs = &mut h.state_mut().db.modeler;
    let index = tabs.active.unwrap();
    if let ModelerTab::Compare(tab) = &mut tabs.tabs[index] {
        let mut router: Router<CompareTab> = Router::default();
        router.actions(
            tab,
            [CompareAction::SetTarget(spec, target_schema, dialect)],
        );
    }
    step_until(h, "both sides compared", |h| {
        !compare_tab(h).tables.is_empty()
    });
    h.run_steps(3);
}

fn migrate(h: &mut Harness<'static, PhpIdeApp>, place: &Place) {
    let tab = compare_tab(h);
    assert_eq!(
        tab.counts(),
        (1, 1, 1),
        "orders new, customers changed, legacy only in prod"
    );
    let customers = tab.table("customers").unwrap().0;
    assert_eq!(
        customers.suggested_renames,
        vec![("name".to_string(), "full_name".to_string())]
    );
    // SQLite rebuilds customers here (id becomes NOT NULL): the rename is
    // the copy of the old column into the new one.
    let renamed = if place.kind == DriverKind::Sqlite {
        "SELECT \"id\", \"name\" FROM"
    } else {
        "RENAME COLUMN"
    };
    assert!(tab.text.contains(renamed), "{}", tab.text);
    let legacy = phpide_db::grid::quote_ident(place.kind, "legacy");
    assert!(
        !tab.text.contains(&legacy),
        "the drop waits for a yes:\n{}",
        tab.text
    );
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the comparison: {unnamed:#?}"
    );
    h.get_by_label("Include legacy").click();
    h.run_steps(3);
    assert!(
        compare_tab(h).text.contains(&format!("{legacy};")),
        "{}",
        compare_tab(h).text
    );
    button(h, "Execute on Target");
    if place.kind == DriverKind::MySql {
        assert_eq!(compare_tab(h).phase, Phase::Confirming);
        button(h, "Execute Anyway");
    }
    step_until(h, "the migration", |h| {
        matches!(compare_tab(h).phase, Phase::Done | Phase::Failed { .. })
    });
    assert_eq!(
        compare_tab(h).phase,
        Phase::Done,
        "{:?}\n{}",
        compare_tab(h).phase,
        compare_tab(h).text
    );
    step_until(h, "the schemas the same", |h| {
        compare_tab(h).counts() == (0, 0, 0)
    });
    assert!(h
        .query_by_label_contains("The schemas are the same.")
        .is_some());
}

fn gate(place: &Place, prod_url: &str, root: &Path, mut h: Harness<'static, PhpIdeApp>) {
    model_dev(&mut h, place);
    reload(&mut h, &place.prod.0, &place.prod.1);
    open_comparison(&mut h, place);
    migrate(&mut h, place);
    let q = |name: &str| phpide_db::grid::quote_ident(place.kind, name);
    let schema = if place.kind == DriverKind::Sqlite {
        "main".to_string()
    } else {
        place.prod.1.clone()
    };
    let kept = scalar(
        prod_url,
        &format!(
            "SELECT {} FROM {}.{}",
            q("full_name"),
            q(&schema),
            q("customers")
        ),
    );
    assert_eq!(kept, "Ana", "the rename kept the data");
    let _ = root;
    h.state_mut().db.shutdown();
}

fn prod_tables(schema: &str, int: &str) -> Vec<String> {
    vec![
        format!("CREATE TABLE {schema}customers (id {int} PRIMARY KEY, name VARCHAR(80))"),
        format!("CREATE TABLE {schema}legacy (id {int} PRIMARY KEY)"),
        format!("INSERT INTO {schema}customers (id, name) VALUES (1, 'Ana')"),
    ]
}

fn new_harness(root: &Path) -> Harness<'static, PhpIdeApp> {
    let mut h = harness(root, Vec::new());
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    h
}

#[test]
fn gate_db_modeling_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let (dev_url, prod_url) = (
        format!("sqlite://{}", root.join("dev.sqlite").display()),
        format!("sqlite://{}", root.join("prod.sqlite").display()),
    );
    run_sql(&dev_url, &[]);
    run_sql(&prod_url, &prod_tables("", "INTEGER"));
    let mut h = new_harness(&root);
    let dev = add_source(&mut h, &root, &dev_url, "dev");
    let prod = add_source(&mut h, &root, &prod_url, "prod");
    reload(&mut h, &dev, "main");
    let place = Place {
        kind: DriverKind::Sqlite,
        dev: (dev, "main".into()),
        prod: (prod, "main".into()),
        int: "INTEGER",
    };
    gate(&place, &prod_url, &root, h);
}

#[test]
fn gate_db_modeling_servers() {
    for (variable, kind, int) in [
        (
            "PHPIDE_TEST_POSTGRES_URL",
            DriverKind::PostgreSql,
            "integer",
        ),
        ("PHPIDE_TEST_MYSQL_URL", DriverKind::MySql, "int"),
        ("PHPIDE_TEST_MARIADB_URL", DriverKind::MySql, "int"),
    ] {
        let Ok(url) = std::env::var(variable) else {
            eprintln!("BLOCKED: {variable} missing; the modeling gate is not checked there");
            continue;
        };
        let (drop, create) = if kind == DriverKind::PostgreSql {
            ("DROP SCHEMA IF EXISTS {} CASCADE", "CREATE SCHEMA {}")
        } else {
            ("DROP DATABASE IF EXISTS {}", "CREATE DATABASE {}")
        };
        let mut setup = Vec::new();
        for schema in ["gate_dev", "gate_prod"] {
            setup.push(drop.replace("{}", schema));
            setup.push(create.replace("{}", schema));
        }
        setup.extend(prod_tables("gate_prod.", int));
        run_sql(&url, &setup);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join("index.php"), "<?php\n").unwrap();
        let mut h = new_harness(&root);
        let id = add_source(&mut h, &root, &url, "server");
        reload(&mut h, &id, "gate_dev");
        let place = Place {
            kind,
            dev: (id.clone(), "gate_dev".into()),
            prod: (id, "gate_prod".into()),
            int,
        };
        gate(&place, &url, &root, h);
    }
}

/// Review images (`target/snapshots/modeler-compare-*.png` and
/// `modeler-modeled-diagram-*.png`):
/// `cargo test -p phpide-ui -- --ignored modeling_screenshots`.
#[test]
#[ignore = "writes review images"]
fn modeling_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let (dev_url, prod_url) = (
        format!("sqlite://{}", root.join("dev.sqlite").display()),
        format!("sqlite://{}", root.join("prod.sqlite").display()),
    );
    run_sql(&dev_url, &[]);
    run_sql(&prod_url, &prod_tables("", "INTEGER"));
    let mut h = new_harness(&root);
    let dev = add_source(&mut h, &root, &dev_url, "dev");
    let prod = add_source(&mut h, &root, &prod_url, "prod");
    reload(&mut h, &dev, "main");
    let place = Place {
        kind: DriverKind::Sqlite,
        dev: (dev.clone(), "main".into()),
        prod: (prod.clone(), "main".into()),
        int: "INTEGER",
    };
    model_dev(&mut h, &place);
    reload(&mut h, &prod, "main");
    open_comparison(&mut h, &place);
    let ctx = h.ctx.clone();
    let tabs = &mut h.state_mut().db.modeler;
    let index = tabs.active.unwrap();
    if let ModelerTab::Compare(tab) = &mut tabs.tabs[index] {
        tab.expanded.insert("customers".into());
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    for (theme, label) in themes {
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("modeler-compare-{label}.png")));
    }
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::Diagram(dev, "main".into()),
    );
    h.run_steps(6);
    for (theme, label) in themes {
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("modeler-modeled-diagram-{label}.png")));
    }
    h.state_mut().db.shutdown();
}
