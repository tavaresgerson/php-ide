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
    let (id, path) = console(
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
    // A result read in part: Fetch More and the limit above it.
    h.ctx.data_mut(|d| d.insert_temp(fraction, 0.5f32));
    h.state_mut().db.sql.max_rows = 100;
    set_text(
        &mut h,
        &path,
        "SELECT id, status, total, notes, placed_at FROM orders ORDER BY id;|",
    );
    execute_at(&mut h, &path, "SELECT id");
    wait_run(&mut h, &path);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("fetch-more-{label}"));
    }
    // Closing the project with two consoles in transactions.
    let report = root.join("report.sql");
    std::fs::write(
        &report,
        "UPDATE orders SET status = 'closed' WHERE id = 9;\n",
    )
    .unwrap();
    h.state_mut().open_file_tab(&report, false);
    h.state_mut()
        .db
        .bind_sql(&report, Some(id.clone()), Some("shop".into()));
    set_text(
        &mut h,
        &path,
        "UPDATE orders SET status = 'paid' WHERE id = 7;|",
    );
    for file in [&path, &report] {
        h.state_mut().db.sql.file(file).manual = true;
        execute_at(&mut h, file, "UPDATE");
        wait_run(&mut h, file);
    }
    let ctx = h.ctx.clone();
    h.state_mut().request_close_project(&ctx);
    shoot(&mut h, ThemeId::Dark, "close-transactions-dark");
    shoot(&mut h, ThemeId::Light, "close-transactions-light");
    h.state_mut().db.sql.close_guard = None;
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

    // Under 50 ms with 500 tables, from the keypress to the items. The
    // fastest of five is what the code costs: a busy machine (the weekly
    // round of flaky tests runs four copies at once) slows some of them.
    set_text(&mut h, &script, "SELECT t.| FROM table_250 t JOIN ");
    let mut fastest = std::time::Duration::MAX;
    let mut worst = std::time::Duration::ZERO;
    for _ in 0..5 {
        let started = std::time::Instant::now();
        h.state_mut().start_sql_completion(true);
        let took = started.elapsed();
        fastest = fastest.min(took);
        worst = worst.max(took);
        assert_eq!(offered(&h).len(), 15);
    }
    eprintln!("SQL completion in the window with 500 tables: {fastest:?} (worst {worst:?})");
    assert!(
        fastest < std::time::Duration::from_millis(50),
        "{fastest:?}"
    );
    h.state_mut().db.shutdown();
}

// ---------------------------------------------------------------------------
// The gate of Phase 16.

use egui_kittest::kittest::Queryable;

/// Clicks the button `label` drawn last (a dialog's, over the toolbar's).
fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"));
    node.click();
    h.run_steps(3);
}

fn console_file<'a>(
    h: &'a Harness<'static, PhpIdeApp>,
    path: &Path,
) -> &'a crate::database::SqlFileView {
    h.state()
        .db
        .sql
        .files
        .get(path)
        .expect("the console's state")
}

fn last_log(h: &Harness<'static, PhpIdeApp>, path: &Path) -> String {
    console_file(h, path)
        .log
        .last()
        .map(|line| line.message.clone())
        .unwrap_or_default()
}

fn count(url: &str, sql: &str) -> String {
    let mut session = phpide_db::drivers::remote::connect(url).unwrap();
    match session.execute(sql, &QueryOptions::default()).unwrap() {
        phpide_db::ExecResult::Rows { rows, .. } => rows[0][0].display(),
        other => panic!("{other:?}"),
    }
}

/// Phase 16 on one database, through the window: Open Console from the
/// explorer, a query typed with table and column completion, Execute of a
/// statement and of a selection, Cancel of a long query, Explain Plan, and
/// a manual transaction rolled back (from the toolbar and when closing).
fn console_gate(url: &str, long_query: &str) {
    setup(
        url,
        &[
            "DROP TABLE IF EXISTS gate_orders",
            "DROP TABLE IF EXISTS gate_customers",
            "CREATE TABLE gate_customers (id INTEGER PRIMARY KEY, name VARCHAR(40) NOT NULL)",
            "CREATE TABLE gate_orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, \
             total INTEGER, FOREIGN KEY (customer_id) REFERENCES gate_customers(id))",
            "INSERT INTO gate_customers VALUES (1, 'Ana'), (2, 'Bia')",
            "INSERT INTO gate_orders VALUES (1, 1, 5), (2, 1, 15), (3, 2, 25)",
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let id = {
        let app = h.state_mut();
        app.db = DatabaseState::with_secret_store(&root, Box::<SessionOnly>::default());
        app.tw.set_visible(ToolWindow::Database, true);
        let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
        let mut source = DataSource::new("console gate", driver);
        let password = source.apply_url(url, &root).unwrap();
        let id = source.id.clone();
        app.db
            .save_source(
                source,
                password.map_or(PasswordChange::Keep, PasswordChange::Set),
            )
            .unwrap();
        id
    };
    h.run_steps(3);

    // Open Console from the explorer's toolbar.
    // The explorer's row (a label with the same text can show up too).
    h.get_by_role_and_label(egui::accesskit::Role::Button, "console gate")
        .click();
    h.run_steps(2);
    click(&mut h, "Open Console");
    step_until(&mut h, "the console tab", |h| {
        h.state()
            .ws
            .active_buffer()
            .is_some_and(|b| b.name() == "console gate.sql")
    });
    let path = h.state().ws.active_buffer().unwrap().path.clone().unwrap();
    // The console reads the catalog for its completion.
    step_until(&mut h, "the catalog", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.values().any(|s| s.table("gate_orders").is_some()))
    });

    // Typing with completion of a table, then of a column through its alias.
    set_text(&mut h, &path, "|");
    type_text(&mut h, "SELECT o.total FROM gate_o");
    assert_eq!(offered(&h).first().map(String::as_str), Some("gate_orders"));
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    type_text(&mut h, " o WHERE o.");
    assert_eq!(offered(&h), ["id", "customer_id", "total"]);
    type_text(&mut h, "to");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    type_text(&mut h, " > 10;");
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Escape);
    assert_eq!(
        text_of(&h, &path),
        "SELECT o.total FROM gate_orders o WHERE o.total > 10;"
    );

    // Execute (Ctrl+Enter): the statement under the caret.
    h.state_mut().editors.request_focus();
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    {
        let file = console_file(&h, &path);
        assert_eq!(file.results.len(), 1, "{:?}", file.log.last());
        assert_eq!(file.results[0].title, "gate_orders");
        assert_eq!(file.results[0].rows.len(), 2);
    }
    assert!(h.query_by_label("Result gate_orders").is_some(), "the grid");

    // Execute a selection: two statements, two result tabs.
    let text = "SELECT 1 AS one;\nSELECT count(*) AS n FROM gate_customers;\nSELECT 2 AS two;";
    set_text(&mut h, &path, &format!("{text}|"));
    let from = text.find("SELECT count").unwrap();
    {
        let app = h.state_mut();
        app.editors.select(&mut app.ws, from, text.chars().count());
        app.editors.request_focus();
    }
    h.run_steps(2);
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    {
        let file = console_file(&h, &path);
        let titles: Vec<&str> = file.results.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["gate_customers", "Result 2"]);
        assert_eq!(file.results[0].rows[0][0].display(), "2");
    }

    // Cancel (Ctrl+F2) of a long query: the server stops it.
    set_text(&mut h, &path, &format!("{long_query}|"));
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    step_until(&mut h, "the long query", |h| {
        h.state().db.sql.files[&path].is_running()
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    let started = std::time::Instant::now();
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::F2);
    wait_run(&mut h, &path);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(last_log(&h, &path), "Cancelled");

    // Explain Plan from the toolbar's menu.
    set_text(
        &mut h,
        &path,
        "SELECT c.name, o.total FROM gate_orders o JOIN gate_customers c ON c.id = o.customer_id|",
    );
    click(&mut h, "Explain Plan");
    click(&mut h, "Explain Plan");
    wait_plan(&mut h, &path);
    let plan_nodes = {
        let file = console_file(&h, &path);
        let crate::database::ResultView::Result(shown) = file.view else {
            panic!("the plan is not shown");
        };
        file.result(shown)
            .unwrap()
            .plan
            .as_ref()
            .unwrap()
            .root
            .walk()
            .len()
    };
    assert!(plan_nodes >= 2, "{plan_nodes}");

    // Manual commit: the DELETE waits in a transaction; Rollback undoes it.
    h.get_by_label("Auto-commit").click();
    h.run_steps(2);
    click(&mut h, "Manual commit");
    assert!(console_file(&h, &path).manual);
    set_text(&mut h, &path, "DELETE FROM gate_orders WHERE id = 1|");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    assert!(
        console_file(&h, &path).in_transaction,
        "{}",
        last_log(&h, &path)
    );
    h.run_steps(2);
    assert!(h.query_by_label("Transaction open").is_some());
    assert_eq!(count(url, "SELECT count(*) FROM gate_orders"), "3");
    click(&mut h, "Rollback");
    step_until(&mut h, "the rollback", |h| {
        !h.state().db.sql.files[&path].in_transaction
    });
    assert_eq!(last_log(&h, &path), "Rolled back");
    assert_eq!(count(url, "SELECT count(*) FROM gate_orders"), "3");

    // Closing with a transaction open asks; Rollback, then the tab closes.
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    assert!(console_file(&h, &path).in_transaction);
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(unnamed.is_empty(), "unnamed controls: {unnamed:?}");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::F4);
    assert!(h.state().db.sql.close_guard.is_some(), "the question");
    assert!(h
        .query_by_label_contains("has changes in a transaction that is not committed")
        .is_some());
    click(&mut h, "Rollback");
    let closed = |path: PathBuf| {
        move |h: &Harness<'static, PhpIdeApp>| {
            !h.state()
                .ws
                .buffers
                .iter()
                .any(|b| b.path.as_deref() == Some(path.as_path()))
        }
    };
    step_until(&mut h, "the tab to close", closed(path.clone()));
    assert_eq!(count(url, "SELECT count(*) FROM gate_orders"), "3");

    // Close All Tabs asks too; Commit, then every tab closes.
    // The explorer's row (a label with the same text can show up too).
    h.get_by_role_and_label(egui::accesskit::Role::Button, "console gate")
        .click();
    h.run_steps(2);
    click(&mut h, "Open Console");
    step_until(&mut h, "the console again", |h| {
        h.state()
            .ws
            .active_buffer()
            .is_some_and(|b| b.name() == "console gate.sql")
    });
    h.get_by_label("Auto-commit").click();
    h.run_steps(2);
    click(&mut h, "Manual commit");
    set_text(&mut h, &path, "DELETE FROM gate_orders WHERE id = 1|");
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    assert!(console_file(&h, &path).in_transaction);
    h.state_mut().request_close_all(false);
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("console gate.sql has changes in a transaction")
        .is_some());
    click(&mut h, "Commit");
    step_until(&mut h, "Close All to finish", closed(path.clone()));
    assert!(h.state().ws.buffers.is_empty());
    assert_eq!(count(url, "SELECT count(*) FROM gate_orders"), "2");
    h.state_mut().db.shutdown();
    setup(
        url,
        &["DROP TABLE gate_orders", "DROP TABLE gate_customers"],
    );
}

/// Review images of Phase 21 (`target/snapshots/phase21-*.png`): a SQL
/// Server console with its showplan, a ClickHouse console with its plan
/// (Auto-commit only) and the data source dialog of Oracle, against the
/// servers of `scripts/db-test-servers.sh`:
/// `cargo test -p phpide-ui -- --ignored phase21_screenshots`.
#[test]
#[ignore = "writes review images"]
fn phase21_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let (Ok(sqlserver), Ok(clickhouse)) = (
        std::env::var("PHPIDE_TEST_SQLSERVER_URL"),
        std::env::var("PHPIDE_TEST_CLICKHOUSE_URL"),
    ) else {
        eprintln!("BLOCKED: SQL Server or ClickHouse missing; no Phase 21 screenshots");
        return;
    };
    setup(
        &sqlserver,
        &[
            "DROP TABLE IF EXISTS shots_orders",
            "CREATE TABLE shots_orders (id INT IDENTITY PRIMARY KEY, city NVARCHAR(40), \
             total DECIMAL(10,2))",
            "INSERT INTO shots_orders (city, total) SELECT TOP 200 \
             CHOOSE(1 + ABS(CHECKSUM(NEWID())) % 4, N'Recife', N'Natal', N'Belém', N'São Paulo'), \
             ABS(CHECKSUM(NEWID())) % 90000 / 100.0 FROM sys.all_objects",
        ],
    );
    setup(
        &clickhouse,
        &[
            "DROP TABLE IF EXISTS shots_events",
            "CREATE TABLE shots_events (day Date, kind LowCardinality(String), amount Decimal(10, 2), \
             INDEX kind_idx kind TYPE set(10) GRANULARITY 2) ENGINE = MergeTree ORDER BY (day, kind)",
            "INSERT INTO shots_events SELECT toDate('2026-11-01') + number % 30, \
             ['view', 'click', 'buy'][number % 3 + 1], number % 500 / 4 FROM numbers(100000)",
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();
    let mut h = harness(&root, Vec::new());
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
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("phase21-{name}.png")));
    };

    // SQL Server: a T-SQL batch, its result and the XML showplan as a tree.
    let text = "-- Totals by city\nSELECT city, COUNT(*) AS orders, SUM(total) AS total\n\
                FROM shots_orders\nGROUP BY city\nORDER BY total DESC;\nGO\n";
    let (_, path) = console(&mut h, &root, &sqlserver, "orders (SQL Server)", None, text);
    execute_at(&mut h, &path, "SELECT city");
    wait_run(&mut h, &path);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("sqlserver-result-{label}"));
    }
    let fraction = egui::Id::new(("sql-results-fraction", &path));
    h.ctx.data_mut(|d| d.insert_temp(fraction, 0.62f32));
    explain_at(&mut h, &path, "SELECT city", false);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("sqlserver-plan-{label}"));
    }
    h.state_mut().db.shutdown();

    // ClickHouse: a result and the plan with the indexes read.
    let text = "SELECT kind, count() AS events, sum(amount) AS amount\nFROM shots_events\n\
                WHERE day >= '2026-11-15'\nGROUP BY kind\nORDER BY events DESC;\n";
    let (_, path) = console(
        &mut h,
        &root,
        &clickhouse,
        "events (ClickHouse)",
        None,
        text,
    );
    execute_at(&mut h, &path, "SELECT kind");
    wait_run(&mut h, &path);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("clickhouse-result-{label}"));
    }
    let fraction = egui::Id::new(("sql-results-fraction", &path));
    h.ctx.data_mut(|d| d.insert_temp(fraction, 0.62f32));
    explain_at(&mut h, &path, "SELECT kind", false);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("clickhouse-plan-{label}"));
    }
    h.state_mut().db.shutdown();

    // The data source dialog of Oracle: service, role and wallet.
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        crate::database::ExplorerAction::New(DriverKind::Oracle),
    );
    h.run_steps(3);
    for (theme, label) in themes {
        shoot(&mut h, theme, &format!("oracle-dialog-{label}"));
    }
    setup(&sqlserver, &["DROP TABLE shots_orders"]);
    setup(&clickhouse, &["DROP TABLE shots_events"]);
}

/// The result limit (kept in Settings) and Fetch More, through the window.
#[test]
fn fetch_more_and_the_result_limit_through_the_ui() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let url = format!("sqlite://{}", root.join("big.db").display());
    setup(
        &url,
        &[
            "CREATE TABLE big (x INTEGER)",
            "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM c WHERE x < 250) \
             INSERT INTO big SELECT x FROM c",
        ],
    );
    let mut h = harness(&root, Vec::new());
    let (_, path) = console(&mut h, &root, &url, "big", None, "SELECT x FROM big;\n");
    execute_at(&mut h, &path, "SELECT");
    wait_run(&mut h, &path);
    h.run_steps(2);
    assert!(h.query_by_label_contains("250 rows").is_some());
    assert!(
        h.query_by_label("Fetch More").is_none(),
        "every row was read"
    );

    // A smaller limit, from the result's header; it is kept in Settings.
    h.get_by_label("Limit 500").click();
    h.run_steps(2);
    click(&mut h, "Limit 100");
    assert_eq!(h.state().settings.sql_result_rows, 100);
    assert_eq!(h.state().db.sql.max_rows, 100);
    execute_at(&mut h, &path, "SELECT");
    wait_run(&mut h, &path);
    h.run_steps(2);
    assert!(h.query_by_label_contains("First 100 rows").is_some());

    // Fetch More: 100 rows more in the same tab, until every row was read.
    for (fetched, label) in [(200, "First 200 rows"), (250, "250 rows")] {
        h.get_by_label("Fetch More").click();
        let target = path.clone();
        step_until(&mut h, "Fetch More", move |h| {
            let file = &h.state().db.sql.files[&target];
            !file.is_running()
                && file
                    .results
                    .first()
                    .is_some_and(|tab| tab.rows.len() == fetched)
        });
        h.run_steps(2);
        assert!(h.query_by_label_contains(label).is_some(), "{label}");
        assert_eq!(console_file(&h, &path).results.len(), 1);
    }
    assert!(h.query_by_label("Fetch More").is_none());
    h.state_mut().db.shutdown();
}

/// Close Project, opening another project and quitting ask about every
/// console with a transaction open (16.5), and go on once they ended.
#[test]
fn closing_the_project_or_quitting_asks_about_open_transactions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let names = ["one", "two"];
    let urls: Vec<String> = names
        .iter()
        .map(|name| {
            let url = format!("sqlite://{}", root.join(format!("{name}.db")).display());
            setup(
                &url,
                &[
                    "CREATE TABLE t (id INTEGER PRIMARY KEY)",
                    "INSERT INTO t VALUES (1), (2)",
                ],
            );
            url
        })
        .collect();
    let mut h = harness(&root, Vec::new());
    let mut paths = Vec::new();
    {
        let app = h.state_mut();
        app.db = DatabaseState::with_secret_store(&root, Box::<SessionOnly>::default());
        for (url, name) in urls.iter().zip(names) {
            let mut source = DataSource::new(name, DriverKind::Sqlite);
            source.apply_url(url, &root).unwrap();
            let id = source.id.clone();
            app.db.save_source(source, PasswordChange::Keep).unwrap();
            app.db.open_console(&id, None);
            let path = app.db.take_open_requests().remove(0);
            std::fs::write(&path, "DELETE FROM t WHERE id > 0;\n").unwrap();
            app.open_file_tab(&path, false);
            app.db.sql.file(&path).manual = true;
            paths.push(path);
        }
    }
    let delete = |h: &mut Harness<'static, PhpIdeApp>, path: &Path| {
        execute_at(h, path, "DELETE");
        wait_run(h, path);
        assert!(
            console_file(h, path).in_transaction,
            "{}",
            last_log(h, path)
        );
    };
    for path in &paths {
        delete(&mut h, path);
    }
    let ctx = h.ctx.clone();
    let then = |h: &Harness<'static, PhpIdeApp>| {
        h.state()
            .db
            .sql
            .close_guard
            .as_ref()
            .map(|guard| guard.then.clone())
    };

    // Close Project lists both consoles; Cancel keeps everything open.
    h.state_mut().request_close_project(&ctx);
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("2 consoles have changes in transactions that are not committed")
        .is_some());
    assert_eq!(
        h.state().db.sql.close_guard.as_ref().unwrap().paths.len(),
        2
    );
    assert!(h.query_by_label("Rollback All").is_some());
    click(&mut h, "Cancel");
    assert_eq!(then(&h), None);
    assert!(!h.state().welcome_open);
    assert_eq!(h.state().ws.buffers.len(), 2);

    // Opening another project asks the same.
    let other = tempfile::tempdir().unwrap();
    h.state_mut()
        .request_load_project(other.path().to_path_buf(), &ctx);
    h.run_steps(2);
    assert_eq!(
        then(&h),
        Some(crate::database::GuardedClose::Project(
            other.path().to_path_buf()
        ))
    );
    click(&mut h, "Cancel");

    // Quitting: the close is cancelled until both are rolled back, then
    // the window is closed again.
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.step();
    let sent = |h: &Harness<'static, PhpIdeApp>, command: &egui::ViewportCommand| {
        h.output()
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|out| out.commands.contains(command))
    };
    assert!(sent(&h, &egui::ViewportCommand::CancelClose));
    assert_eq!(then(&h), Some(crate::database::GuardedClose::Exit));
    h.run_steps(2);
    assert!(h.query_by_label_contains("before quitting").is_some());
    h.get_by_label("Rollback All").click();
    step_until(&mut h, "the window to close", |h| {
        sent(h, &egui::ViewportCommand::Close)
    });
    for (url, path) in urls.iter().zip(&paths) {
        assert!(!console_file(&h, path).in_transaction);
        assert_eq!(count(url, "SELECT count(*) FROM t"), "2");
    }

    // Close Project with one transaction: Commit, then the Home screen.
    delete(&mut h, &paths[0]);
    h.state_mut().request_close_project(&ctx);
    h.run_steps(2);
    assert!(h
        .query_by_label_contains("one.sql has changes in a transaction")
        .is_some());
    click(&mut h, "Commit");
    step_until(&mut h, "the Home screen", |h| h.state().welcome_open);
    assert_eq!(count(&urls[0], "SELECT count(*) FROM t"), "0");
    assert_eq!(count(&urls[1], "SELECT count(*) FROM t"), "2");
}

#[test]
fn gate_sql_console_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("gate.db").display());
    console_gate(
        &url,
        "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM c) SELECT sum(x) FROM c",
    );
}

#[test]
fn gate_sql_console_postgres() {
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; the PostgreSQL console gate did not run"
        );
        return;
    };
    console_gate(&url, "SELECT pg_sleep(30)");
}

#[test]
fn gate_sql_console_mysql() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MYSQL_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_MYSQL_URL missing; the MySQL console gate did not run");
        return;
    };
    console_gate(&url, "SELECT SLEEP(30)");
}

#[test]
fn gate_sql_console_sqlserver() {
    let Ok(url) = std::env::var("PHPIDE_TEST_SQLSERVER_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_SQLSERVER_URL missing; the SQL Server console gate did not run"
        );
        return;
    };
    console_gate(&url, "WAITFOR DELAY '00:00:30'");
}

/// ClickHouse (Phase 21) through the window: a console with completion,
/// Execute, Explain Plan and Cancel; Auto-commit only (no transactions);
/// and its tables read in the data editor, which does not change rows in
/// place there.
#[test]
fn gate_sql_console_clickhouse() {
    let Ok(url) = std::env::var("PHPIDE_TEST_CLICKHOUSE_URL") else {
        eprintln!(
            "BLOCKED: PHPIDE_TEST_CLICKHOUSE_URL missing; the ClickHouse console gate did not run"
        );
        return;
    };
    setup(
        &url,
        &[
            "DROP TABLE IF EXISTS gate_events",
            "CREATE TABLE gate_events (id UInt32, kind LowCardinality(String), \
             amount Decimal(10, 2)) ENGINE = MergeTree ORDER BY id",
            "INSERT INTO gate_events SELECT number, ['a', 'b', 'c'][number % 3 + 1], number / 4 \
             FROM numbers(1, 30)",
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let mut h = harness(&root, Vec::new());
    let (id, path) = console(&mut h, &root, &url, "clickhouse gate", None, "");
    step_until(&mut h, "the catalog", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.values().any(|s| s.table("gate_events").is_some()))
    });

    // Completion of the table, then of its columns through an alias.
    set_text(&mut h, &path, "|");
    type_text(&mut h, "SELECT e.amount FROM gate_e");
    assert_eq!(offered(&h).first().map(String::as_str), Some("gate_events"));
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    type_text(&mut h, " e WHERE e.");
    assert_eq!(offered(&h), ["id", "kind", "amount"]);
    keys(&mut h, egui::Modifiers::NONE, egui::Key::Escape);

    // Execute.
    set_text(
        &mut h,
        &path,
        "SELECT kind, count() AS n FROM gate_events GROUP BY kind ORDER BY kind|",
    );
    h.state_mut().editors.request_focus();
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    wait_run(&mut h, &path);
    {
        let file = console_file(&h, &path);
        assert_eq!(file.results.len(), 1, "{:?}", file.log.last());
        let rows = &file.results[0].rows;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0][0].display(), "a");
        assert_eq!(rows[0][1].display(), "10");
    }

    // Explain Plan: the steps, with the table read.
    click(&mut h, "Explain Plan");
    click(&mut h, "Explain Plan");
    wait_plan(&mut h, &path);
    {
        let file = console_file(&h, &path);
        let crate::database::ResultView::Result(shown) = file.view else {
            panic!("the plan is not shown");
        };
        let plan = file.result(shown).unwrap().plan.as_ref().unwrap();
        assert!(
            plan.root
                .walk()
                .iter()
                .any(|(_, node)| node.operation.contains("gate_events")),
            "{plan:?}"
        );
    }

    // Cancel (Ctrl+F2) of a long query: the server stops it.
    set_text(
        &mut h,
        &path,
        "SELECT sleepEachRow(0.5) FROM numbers(60) SETTINGS max_block_size = 1|",
    );
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::Enter);
    step_until(&mut h, "the long query", |h| {
        h.state().db.sql.files[&path].is_running()
    });
    std::thread::sleep(std::time::Duration::from_millis(400));
    let started = std::time::Instant::now();
    keys(&mut h, egui::Modifiers::CTRL, egui::Key::F2);
    wait_run(&mut h, &path);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(last_log(&h, &path), "Cancelled");

    // Auto-commit only: the mode cannot be changed.
    h.get_by_label("Auto-commit").click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Manual commit").is_none(),
        "no menu opened"
    );
    assert!(!console_file(&h, &path).manual);

    // The data editor reads the table, and may change its rows.
    let schema = h.state().db.catalogs[&id]
        .list
        .as_ref()
        .and_then(|list| list.current.clone())
        .expect("the default database");
    // Over the console, as the explorer opens it.
    let console = h.state().ws.active_buffer().map(|buffer| buffer.id);
    h.state_mut()
        .db
        .open_data(&id, &schema, "gate_events", console);
    step_until(&mut h, "the data", |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.error.is_some() || (!tab.loading && tab.data.is_some()))
    });
    assert_eq!(h.state().db.tabs.active_tab().unwrap().error, None);
    h.run_steps(3);
    assert_eq!(h.state().db.tabs.active_tab().unwrap().page_rows(), 30);
    // The rows are edited too (L-36): found by their values.
    assert!(
        h.query_by_label_contains("Read-only").is_none(),
        "the table is editable"
    );
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(unnamed.is_empty(), "unnamed controls: {unnamed:?}");
    h.state_mut().db.shutdown();
    setup(&url, &["DROP TABLE gate_events"]);
}

#[test]
fn gate_sql_console_mariadb() {
    let Ok(url) = std::env::var("PHPIDE_TEST_MARIADB_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_MARIADB_URL missing; the MariaDB console gate did not run");
        return;
    };
    console_gate(&url, "SELECT SLEEP(30)");
}
