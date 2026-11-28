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
    h.state_mut().db.shutdown();
    setup(&url, &["DROP SCHEMA shop CASCADE"]);
}
