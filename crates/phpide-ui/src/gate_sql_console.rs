//! Gate of Phase 16 — SQL consoles — and its review images.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::database::{DatabaseState, Node, PasswordChange};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use egui_kittest::Harness;
use phpide_db::datasource::{DataSource, SourceColor};
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

/// A small shop in PostgreSQL, with a schema of its own.
const SHOP: &[&str] = &[
    "DROP SCHEMA IF EXISTS shop CASCADE",
    "CREATE SCHEMA shop",
    "CREATE TABLE shop.customers (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
     email text NOT NULL UNIQUE, name varchar(80) NOT NULL, city varchar(60))",
    "CREATE TABLE shop.orders (id bigserial PRIMARY KEY, \
     customer_id integer NOT NULL REFERENCES shop.customers(id), \
     status varchar(12) NOT NULL DEFAULT 'new', total numeric(10,2), notes text, \
     placed_at timestamptz NOT NULL DEFAULT now())",
    "INSERT INTO shop.customers (email, name, city) SELECT 'customer' || n || '@example.com', \
     (ARRAY['Ana Souza','Bruno Lima','Carla Dias','Diego Alves','Elisa Rocha','Fábio Nunes'])[1 + n % 6], \
     (ARRAY['São Paulo','Recife','Curitiba','Salvador','Belo Horizonte'])[1 + n % 5] \
     FROM generate_series(1, 40) n",
    "INSERT INTO shop.orders (customer_id, status, total, notes, placed_at) \
     SELECT 1 + n % 40, (ARRAY['new','paid','shipped','closed'])[1 + n % 4], (n * 37 % 900) + 19.90, \
     CASE WHEN n % 5 = 0 THEN NULL ELSE 'Order ' || n END, \
     timestamptz '2026-11-01 09:00:00+00' + (n || ' hours')::interval FROM generate_series(1, 120) n",
];

pub(crate) const CONSOLE_TEXT: &str = "\
-- Open orders by city
SELECT c.city, count(*) AS orders, sum(o.total) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status <> 'closed'
GROUP BY c.city
ORDER BY total DESC;

SELECT id, status, total, notes, placed_at
FROM orders
WHERE customer_id = :customer
ORDER BY placed_at DESC;

UPDATE orders SET status = 'paid' WHERE id = 7;
";

fn setup(url: &str, statements: &[&str]) {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

/// A data source for `url`, its explorer connected and its console open
/// (in `schema`) with `text`; returns its id and the console's path.
fn console(
    h: &mut Harness<'static, PhpIdeApp>,
    root: &Path,
    url: &str,
    name: &str,
    schema: Option<&str>,
    text: &str,
) -> (String, PathBuf) {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new(name, driver);
    let password = source.apply_url(url, root).unwrap();
    source.color = Some(SourceColor::Blue);
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    app.db.connect(&id);
    app.db.tree.expanded.insert(Node::Source(id.clone()));
    app.db.open_console(&id, schema);
    let path = app.db.take_open_requests().remove(0);
    std::fs::write(&path, text).unwrap();
    app.open_file_tab(&path, false);
    let explorer_ready = |h: &Harness<'static, PhpIdeApp>| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.list.is_some() && c.loading.is_empty())
    };
    step_until(h, "the explorer", explorer_ready);
    (id, path)
}

/// Puts the caret at the start of `needle`'s line and runs Execute.
fn execute_at(h: &mut Harness<'static, PhpIdeApp>, path: &Path, needle: &str) {
    let app = h.state_mut();
    let index = app
        .ws
        .buffers
        .iter()
        .position(|b| b.path.as_deref() == Some(path))
        .unwrap();
    app.ws.active = index;
    let text = app.ws.buffers[index].document.rope().to_string();
    let byte = text.find(needle).unwrap();
    let char = text[..byte].chars().count();
    app.editors.set_caret(&mut app.ws, char);
    app.execute_sql();
}

/// Explain Plan (or Analyze) with the caret on `needle`'s statement.
fn explain_at(h: &mut Harness<'static, PhpIdeApp>, path: &Path, needle: &str, analyze: bool) {
    let app = h.state_mut();
    let index = app
        .ws
        .buffers
        .iter()
        .position(|b| b.path.as_deref() == Some(path))
        .unwrap();
    app.ws.active = index;
    let text = app.ws.buffers[index].document.rope().to_string();
    let char = text[..text.find(needle).unwrap()].chars().count();
    app.editors.set_caret(&mut app.ws, char);
    app.explain_sql(analyze);
    if !analyze {
        wait_plan(h, path);
    }
}

fn wait_plan(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    let path = path.to_path_buf();
    step_until(h, "the plan", move |h| {
        let file = &h.state().db.sql.files[&path];
        !file.is_running()
            && matches!(file.view, crate::database::ResultView::Result(id)
                if file.result(id).is_some_and(|tab| tab.plan.is_some()))
    });
}

/// Answers the EXPLAIN ANALYZE question with "Run and Explain".
fn confirm_analyze(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    let prompt = h.state_mut().db.sql.file(path).prompt.take();
    let Some(crate::database::SqlPrompt::Analyze { mut pending }) = prompt else {
        panic!("EXPLAIN ANALYZE was not asked: {prompt:?}");
    };
    pending.confirmed = true;
    h.state_mut().db.run_sql(path, pending);
    wait_plan(h, path);
}

fn set_diagram(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    let file = h.state_mut().db.sql.file(path);
    if let crate::database::ResultView::Result(id) = file.view {
        if let Some(tab) = file.results.iter_mut().find(|tab| tab.id == id) {
            tab.diagram = true;
        }
    }
}

fn wait_run(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    let path = path.to_path_buf();
    step_until(h, "the run", move |h| {
        h.state()
            .db
            .sql
            .files
            .get(&path)
            .is_some_and(|file| !file.is_running() && !file.log.is_empty())
    });
}

/// Review images of a console (`target/snapshots/sql-console-*.png`),
/// against the PostgreSQL of `scripts/db-test-servers.sh`:
/// `cargo test -p phpide-ui -- --ignored sql_console_screenshots`.
#[test]
#[ignore = "writes review images"]
fn sql_console_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; no console screenshots");
        return;
    };
    setup(&url, SHOP);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let mut h = harness(&root, Vec::new());
    let (_, path) = console(
        &mut h,
        &root,
        &url,
        "shop (local)",
        Some("shop"),
        CONSOLE_TEXT,
    );
    execute_at(&mut h, &path, "UPDATE orders");
    wait_run(&mut h, &path);
    execute_at(&mut h, &path, "SELECT c.city");
    wait_run(&mut h, &path);
    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    let shoot = |h: &mut Harness<'static, PhpIdeApp>, theme: ThemeId, name: &str| {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        // A fresh font atlas: the editor lays its lines out again.
        h.state_mut().editors.clear_layouts();
        h.run_steps(3);
        h.state_mut().editors.clear_layouts();
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("sql-console-{name}.png")));
    };
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("result-{label}"));
    }
    // The execution log.
    h.state_mut().db.sql.file(&path).view = crate::database::ResultView::Output;
    shoot(&mut h, ThemeId::Dark, "output-dark");
    // Parameters asked before the run.
    execute_at(&mut h, &path, "SELECT id, status");
    shoot(&mut h, ThemeId::Dark, "parameters-dark");
    h.state_mut().db.sql.file(&path).prompt = None;
    // The query history.
    h.state_mut().open_sql_history(&path);
    shoot(&mut h, ThemeId::Dark, "history-dark");
    h.state_mut().db.sql.history = None;
    // Plans: the tree, the diagram, then EXPLAIN ANALYZE (asked first),
    // in a taller results panel.
    let fraction = egui::Id::new(("sql-results-fraction", &path));
    h.ctx.data_mut(|d| d.insert_temp(fraction, 0.62f32));
    explain_at(&mut h, &path, "SELECT c.city", false);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("plan-tree-{label}"));
    }
    set_diagram(&mut h, &path);
    shoot(&mut h, ThemeId::Dark, "plan-diagram-dark");
    explain_at(&mut h, &path, "SELECT c.city", true);
    shoot(&mut h, ThemeId::Dark, "analyze-confirm-dark");
    confirm_analyze(&mut h, &path);
    set_diagram(&mut h, &path);
    shoot(&mut h, ThemeId::Dark, "plan-analyzed-dark");
    shoot(&mut h, ThemeId::Light, "plan-analyzed-light");
    h.state_mut().db.shutdown();
    setup(&url, &["DROP SCHEMA shop CASCADE"]);
}

// ---------------------------------------------------------------------------
// Through the window.

fn text_of(h: &Harness<'static, PhpIdeApp>, path: &Path) -> String {
    let buffer = h
        .state()
        .ws
        .buffers
        .iter()
        .find(|b| b.path.as_deref() == Some(path))
        .unwrap();
    buffer.document.rope().to_string()
}

/// Replaces the text of `path`'s buffer and puts the caret at `|`.
fn set_text(h: &mut Harness<'static, PhpIdeApp>, path: &Path, with_caret: &str) {
    let caret = with_caret.find('|').expect("caret");
    let text = with_caret.replace('|', "");
    let app = h.state_mut();
    let index = app
        .ws
        .buffers
        .iter()
        .position(|b| b.path.as_deref() == Some(path))
        .unwrap();
    app.ws.active = index;
    let buffer = &mut app.ws.buffers[index];
    let len = buffer.document.len_chars();
    buffer.edit(
        phpide_core::ChangeSet::single(0, len, text.clone()),
        phpide_core::EditKind::Other,
        Vec::new(),
        Vec::new(),
    );
    let at = text[..caret].chars().count();
    app.editors.set_caret(&mut app.ws, at);
    app.cursor_char = at;
    app.editors.request_focus();
    h.run_steps(3);
}

fn type_text(h: &mut Harness<'static, PhpIdeApp>, typed: &str) {
    for c in typed.chars() {
        h.event(egui::Event::Text(c.to_string()));
        h.run_steps(1);
    }
    h.run_steps(1);
}

fn keys(h: &mut Harness<'static, PhpIdeApp>, modifiers: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(2);
}

fn offered(h: &Harness<'static, PhpIdeApp>) -> Vec<String> {
    h.state()
        .completion
        .visible()
        .into_iter()
        .map(|item| item.label.clone())
        .collect()
}

/// 16.3 through the window, against SQLite: typing completes tables and
/// columns (aliases resolved, joins from foreign keys), unknown names are
/// underlined, Ctrl+B shows the table in the explorer and Ctrl+Q its
/// columns; completion answers in under 50 ms with 500 tables.
#[test]
fn sql_completion_checks_and_navigation_through_the_ui() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let url = format!("sqlite://{}", root.join("app.db").display());
    let mut statements = vec![
        "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, city TEXT)"
            .to_string(),
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL \
         REFERENCES customers(id), total REAL)"
            .to_string(),
    ];
    for n in 0..500 {
        let columns: Vec<String> = (0..15).map(|c| format!("column_{c:02} INTEGER")).collect();
        statements.push(format!(
            "CREATE TABLE table_{n:03} ({})",
            columns.join(", ")
        ));
    }
    let statements: Vec<&str> = statements.iter().map(String::as_str).collect();
    setup(&url, &statements);
    let script = root.join("report.sql");
    std::fs::write(&script, "").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = {
        let app = h.state_mut();
        app.db = DatabaseState::with_secret_store(&root, Box::<SessionOnly>::default());
        let mut source = DataSource::new("app", DriverKind::Sqlite);
        source.database = "app.db".into();
        let id = source.id.clone();
        app.db.save_source(source, PasswordChange::Keep).unwrap();
        app.db.bind_sql(&script, Some(id.clone()), None);
        app.open_file_tab(&script, false);
        id
    };
    // The file asks for the catalog by itself.
    step_until(&mut h, "the catalog", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.get("main").is_some_and(|m| m.tables.len() == 502))
    });

    // A table: the first letter opens the popup, typing filters, Enter takes it.
    set_text(&mut h, &script, "SELECT * FROM |");
    type_text(&mut h, "ord");
    assert!(h.state().completion.open);
    assert_eq!(offered(&h)[0], "orders");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(text_of(&h, &script), "SELECT * FROM orders");

    // Columns through an alias defined after the caret.
    set_text(&mut h, &script, "SELECT o.| FROM orders o");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Space);
    assert_eq!(offered(&h), ["id", "customer_id", "total"]);
    type_text(&mut h, "tot");
    assert_eq!(offered(&h), ["total"]);
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(text_of(&h, &script), "SELECT o.total FROM orders o");

    // `.` opens it too.
    set_text(&mut h, &script, "SELECT c| FROM customers c");
    type_text(&mut h, ".");
    assert_eq!(offered(&h), ["id", "name", "city"]);
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Escape);

    // A join from the foreign key.
    set_text(&mut h, &script, "SELECT * FROM orders o JOIN |");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Space);
    assert_eq!(offered(&h)[0], "customers c ON c.id = o.customer_id");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(
        text_of(&h, &script),
        "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id"
    );

    // Unknown names are underlined.
    set_text(
        &mut h,
        &script,
        "SELECT o.totl FROM orders o JOIN custmers c ON true|",
    );
    h.run_steps(3);
    let warnings: Vec<String> = h
        .state()
        .ws
        .diagnostics_for(&script)
        .map(|d| d.message.clone())
        .collect();
    assert_eq!(
        warnings,
        ["Unknown column totl in orders", "Unknown table custmers"]
    );

    // Ctrl+B: the table in the explorer.
    set_text(&mut h, &script, "SELECT o.total FROM ord|ers o");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::B);
    assert_eq!(
        h.state().db.tree.selected,
        Some(Node::Object(
            id.clone(),
            "main".into(),
            crate::database::ObjectKind::Table,
            "orders".into()
        ))
    );
    assert!(h.state().tw.is_visible(ToolWindow::Database));

    // Ctrl+Q: the column and the table's columns.
    set_text(&mut h, &script, "SELECT o.tot|al FROM orders o");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Q);
    let doc = h
        .state()
        .intel
        .hover
        .shown
        .as_ref()
        .and_then(|popup| popup.text.clone())
        .expect("documentation");
    assert!(doc.starts_with("**orders.total** — REAL"), "{doc}");
    assert!(
        doc.contains("customer_id  INTEGER  → customers.id"),
        "{doc}"
    );
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Escape);

    // Under 50 ms with 500 tables, from the keypress to the items.
    set_text(&mut h, &script, "SELECT t.| FROM table_250 t JOIN ");
    let mut worst = std::time::Duration::ZERO;
    for _ in 0..3 {
        let started = std::time::Instant::now();
        h.state_mut().start_sql_completion(true);
        worst = worst.max(started.elapsed());
        assert_eq!(offered(&h).len(), 15);
    }
    eprintln!("SQL completion in the window with 500 tables: worst {worst:?}");
    assert!(worst < std::time::Duration::from_millis(50), "{worst:?}");
    h.state_mut().db.shutdown();
}
