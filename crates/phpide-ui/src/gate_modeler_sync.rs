//! Gate of Phase 41 (PLANO-3X) — the model and the database brought
//! together through the window, on SQLite always and on PostgreSQL, MySQL
//! and MariaDB when the test servers are up: Create in Database… writes a
//! model into an empty schema; then both sides change (a table pasted into
//! the model; a column and a table added in the database), Synchronize…
//! sends the model's table to the database and brings the database's
//! column and table into the model, in one undo step, and comparing again
//! finds the two the same; Compare With… takes the model as its source and
//! agrees.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

use crate::database::{DatabaseState, PasswordChange};
use crate::gate_modeler::{button, canvas_rect, click_at, ctrl, tab};
use crate::modeler::model_editor::sync::Phase;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

const MODEL: &str = "Project shop {
  database_type: 'PostgreSQL'
}

Table customers {
  id integer [pk]
  email varchar(120) [not null]
  name varchar(80)
}

Table orders {
  id integer [pk]
  customer_id integer [not null, ref: > customers.id]
  total numeric(10,2) [not null]
}
";

/// Pasted on the canvas: the model's change.
const INVOICES: &str = "Table invoices {
  id integer [pk]
  order_id integer [not null, ref: > orders.id]
}
";

/// A schema of a data source, dropped when the gate ends.
struct Place {
    url: String,
    kind: DriverKind,
    schema: String,
}

impl Place {
    fn run(&self, statements: &[String]) {
        let mut session = phpide_db::drivers::remote::connect(&self.url).unwrap();
        for sql in statements {
            session
                .execute(sql, &QueryOptions::default())
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    /// `name` in the schema, as the server's SQL writes it.
    fn table(&self, name: &str) -> String {
        match self.kind {
            DriverKind::Sqlite => name.to_string(),
            _ => format!("{}.{name}", self.schema),
        }
    }

    /// The database's change: a column of `customers` and a `logs` table.
    fn change(&self) {
        let boolean = if self.kind == DriverKind::Sqlite {
            "INTEGER"
        } else {
            "boolean"
        };
        self.run(&[
            format!(
                "ALTER TABLE {} ADD COLUMN vip {boolean}",
                self.table("customers")
            ),
            format!(
                "CREATE TABLE {} (id integer PRIMARY KEY, line varchar(200))",
                self.table("logs")
            ),
        ]);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let sql = match self.kind {
            DriverKind::PostgreSql => format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema),
            DriverKind::MySql => format!("DROP DATABASE IF EXISTS {}", self.schema),
            _ => return,
        };
        if let Ok(mut session) = phpide_db::drivers::remote::connect(&self.url) {
            let _ = session.execute(&sql, &QueryOptions::default());
        }
    }
}

fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, place: &Place) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Project, false);
    let mut source = DataSource::new("sync", place.kind);
    let password = source.apply_url(&place.url, root).unwrap();
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    step_until(h, "the connection", |h| h.state().db.is_connected(&id));
    step_until(h, "the schema list", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .and_then(|c| c.list.as_ref())
            .is_some_and(|l| l.schemas.iter().any(|s| s.name == place.schema))
    });
    id
}

fn open_model(h: &mut Harness<'static, PhpIdeApp>, root: &Path) -> PathBuf {
    let path = root.join("database/shop.dbml");
    let model = phpide_schema::dbml::parse(MODEL).unwrap().model;
    crate::modeler::model_editor::new_model::write_new(&path, model).unwrap();
    crate::modeler::model_editor::service::open(h.state_mut(), &path);
    h.run_steps(4);
    path
}

fn menu(h: &mut Harness<'static, PhpIdeApp>, path: &[&str]) {
    for label in path {
        let node = h
            .get_all_by_label(label)
            .last()
            .unwrap_or_else(|| panic!("no {label}"));
        node.click();
        h.run_steps(3);
    }
}

/// Opens a combo box, counted from the last one drawn (a dialog's are
/// last), and picks `option`.
fn pick(h: &mut Harness<'static, PhpIdeApp>, from_end: usize, option: &str) {
    let combo = h
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .nth(from_end)
        .unwrap_or_else(|| panic!("no combo box {from_end} from the end"));
    if combo.accesskit_node().label().as_deref() == Some(option) {
        return;
    }
    combo.click();
    h.run_steps(2);
    menu(h, &[option]);
}

fn phase(h: &Harness<'static, PhpIdeApp>) -> Option<Phase> {
    h.state().db.modeler.sync.as_ref().map(|d| d.phase.clone())
}

/// Picks the gate's schema and compares.
fn compare(h: &mut Harness<'static, PhpIdeApp>, place: &Place) {
    h.run_steps(3);
    let label = match phase(h) {
        Some(Phase::Choose) => {
            pick(h, 0, &place.schema);
            "Compare"
        }
        _ => "Compare Again",
    };
    press(h, label);
    step_until(h, "the comparison", |h| phase(h) == Some(Phase::Review));
}

fn summary(h: &Harness<'static, PhpIdeApp>) -> String {
    h.state().db.modeler.sync.as_ref().unwrap().summary()
}

/// A button of the dialog, through assistive technology (the dialog may
/// still be settling where a pointer would click).
fn press(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    h.run_steps(3);
    h.get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"))
        .click_accesskit();
    h.run_steps(3);
}

fn apply(h: &mut Harness<'static, PhpIdeApp>) -> String {
    press(h, "Apply");
    step_until(h, "the synchronization", |h| {
        matches!(phase(h), Some(Phase::Done(_)))
    });
    match phase(h) {
        Some(Phase::Done(Ok(text))) => text,
        other => panic!("{other:?}"),
    }
}

fn gate(h: &mut Harness<'static, PhpIdeApp>, root: &Path, place: &Place) {
    let id = connect(h, root, place);
    let path = open_model(h, root);

    // Create in Database…: both tables go to the empty schema.
    menu(h, &["Database", "Create in Database…"]);
    compare(h, place);
    assert_eq!(
        summary(h),
        "2 tables differ: 2 to change in the database, 0 in the model."
    );
    let unnamed = crate::gate_a11y::unnamed(h);
    assert!(unnamed.is_empty(), "unnamed in the dialog: {unnamed:#?}");
    assert_eq!(apply(h), format!("2 tables changed in {}.", place.schema));
    press(h, "Close");

    // Both sides change.
    let empty = canvas_rect(h).max - egui::vec2(60.0, 60.0);
    click_at(h, empty);
    h.event(egui::Event::Paste(INVOICES.into()));
    h.run_steps(3);
    assert!(tab(h).unwrap().model().table("invoices").is_some());
    place.change();

    // Synchronize…: invoices to the database; the column and logs to the
    // model.
    menu(h, &["Database", "Synchronize with Database…"]);
    compare(h, place);
    assert_eq!(
        summary(h),
        "3 tables differ: 2 to change in the database, 1 in the model."
    );
    h.run_steps(3);
    h.get_by_label("customers: change the database")
        .click_accesskit();
    h.run_steps(3);
    pick(h, 0, "Update the model");
    assert_eq!(
        summary(h),
        "3 tables differ: 1 to change in the database, 2 in the model."
    );
    let script = h.state().db.modeler.sync.as_ref().unwrap().script().text();
    assert!(
        script.contains("invoices") && !script.contains("vip"),
        "{script}"
    );
    apply(h);
    let model = tab(h).unwrap().model();
    let customers = &model.table("customers").unwrap().table;
    assert!(customers.column("vip").is_some() && model.table("logs").is_some());

    // The two are the same now.
    compare(h, place);
    assert_eq!(summary(h), "The model and the schema are the same.");
    press(h, "Close");

    // The model's side was one step.
    click_at(h, empty);
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    h.run_steps(2);
    let model = tab(h).unwrap().model();
    assert!(model.table("logs").is_none() && model.table("invoices").is_some());
    h.key_press_modifiers(ctrl() | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(2);
    assert!(tab(h).unwrap().model().table("logs").is_some());
    compare_with_model(h, &id, place, &path);
}

/// Compare With… on the schema, the model as the source: the same.
fn compare_with_model(h: &mut Harness<'static, PhpIdeApp>, id: &str, place: &Place, path: &Path) {
    button(h, "Save");
    h.state_mut().tw.set_visible(ToolWindow::Modeler, true);
    h.state_mut().models.rescan();
    step_until(h, "the models", |h| {
        h.state().models.files.iter().any(|f| f.path == path)
    });
    crate::modeler::compare::service::open(h.state_mut(), id, &place.schema);
    h.run_steps(4);
    // Source kind, model, target's data source, target's schema.
    pick(h, 3, "A model");
    h.run_steps(3);
    pick(h, 0, &place.schema);
    step_until(h, "both sides", |h| {
        let tabs = &h.state().db.modeler;
        let index = tabs.active.unwrap();
        matches!(&tabs.tabs[index], crate::modeler::tabs::ModelerTab::Compare(c) if c.ready())
    });
    button(h, "Compare");
    h.run_steps(3);
    assert!(
        h.query_by_label("The schemas are the same.").is_some(),
        "the model and the schema agree"
    );
    h.state_mut().db.shutdown();
}

#[test]
fn gate_modeler_sync_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let url = format!("sqlite://{}", root.join("sync.sqlite").display());
    let place = Place {
        url,
        kind: DriverKind::Sqlite,
        schema: "main".into(),
    };
    place.run(&[]);
    let mut h = harness(&root, Vec::new());
    gate(&mut h, &root, &place);
}

#[test]
fn gate_modeler_sync_servers() {
    for variable in [
        "PHPIDE_TEST_POSTGRES_URL",
        "PHPIDE_TEST_MYSQL_URL",
        "PHPIDE_TEST_MARIADB_URL",
    ] {
        let Ok(url) = std::env::var(variable) else {
            eprintln!("BLOCKED: {variable} missing; the synchronization is not checked there");
            continue;
        };
        let kind = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
        let place = Place {
            url,
            kind,
            schema: "gate_sync".into(),
        };
        let (drop, create) = if kind == DriverKind::PostgreSql {
            (
                "DROP SCHEMA IF EXISTS gate_sync CASCADE",
                "CREATE SCHEMA gate_sync",
            )
        } else {
            (
                "DROP DATABASE IF EXISTS gate_sync",
                "CREATE DATABASE gate_sync",
            )
        };
        place.run(&[drop.to_string(), create.to_string()]);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut h = harness(&root, Vec::new());
        gate(&mut h, &root, &place);
    }
}

/// Review images (`target/snapshots/modeler-sync-*.png`):
/// `cargo test -p phpide-ui -- --ignored sync_screenshots`.
#[test]
#[ignore = "writes review images"]
fn sync_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let place = Place {
        url: format!("sqlite://{}", root.join("sync.sqlite").display()),
        kind: DriverKind::Sqlite,
        schema: "main".into(),
    };
    place.run(&[]);
    let mut h = harness(&root, Vec::new());
    connect(&mut h, &root, &place);
    open_model(&mut h, &root);
    menu(&mut h, &["Database", "Create in Database…"]);
    compare(&mut h, &place);
    apply(&mut h);
    press(&mut h, "Close");
    let empty = canvas_rect(&h).max - egui::vec2(60.0, 60.0);
    click_at(&mut h, empty);
    h.event(egui::Event::Paste(INVOICES.into()));
    h.run_steps(3);
    place.change();
    menu(&mut h, &["Database", "Synchronize with Database…"]);
    compare(&mut h, &place);
    h.run_steps(3);
    h.get_by_label("customers: change the database")
        .click_accesskit();
    h.run_steps(3);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    for (theme, label) in [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ] {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("modeler-sync-{label}.png")));
    }
    h.state_mut().db.shutdown();
}
