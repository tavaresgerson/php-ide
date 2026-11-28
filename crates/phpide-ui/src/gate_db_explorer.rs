//! Gate of Phase 15 — the Database tool window — and its review images.

use std::path::Path;

use eframe::egui;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::database::{DatabaseState, Group, Node, ObjectKind, PasswordChange};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use phpide_db::datasource::{DataSource, SourceColor};
use phpide_db::secrets::SecretStore;
use phpide_db::{DriverKind, QueryOptions};

/// A small shop in PostgreSQL: tables with keys, foreign keys, checks and
/// indexes, a view, a materialized view, a sequence, routines and a trigger.
const SHOP: &[&str] = &[
    "DROP SCHEMA IF EXISTS shop CASCADE",
    "CREATE SCHEMA shop",
    "CREATE TABLE shop.customers (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
     email text NOT NULL UNIQUE, name varchar(80) NOT NULL, city varchar(60), \
     created_at timestamptz NOT NULL DEFAULT now())",
    "COMMENT ON TABLE shop.customers IS 'People who buy'",
    "CREATE TABLE shop.products (id serial PRIMARY KEY, sku varchar(20) NOT NULL UNIQUE, \
     title text NOT NULL, price numeric(10,2) NOT NULL CHECK (price >= 0), stock integer NOT NULL DEFAULT 0)",
    "CREATE TABLE shop.orders (id bigserial PRIMARY KEY, \
     customer_id integer NOT NULL REFERENCES shop.customers(id) ON DELETE CASCADE, \
     status varchar(12) NOT NULL DEFAULT 'new', total numeric(10,2), notes text, \
     placed_at timestamptz NOT NULL DEFAULT now())",
    "CREATE INDEX orders_customer_status ON shop.orders (customer_id, status)",
    "CREATE TABLE shop.order_items (order_id bigint REFERENCES shop.orders(id) ON DELETE CASCADE, \
     line integer, product_id integer NOT NULL REFERENCES shop.products(id), \
     quantity integer NOT NULL CHECK (quantity > 0), unit_price numeric(10,2) NOT NULL, \
     PRIMARY KEY (order_id, line))",
    "CREATE VIEW shop.open_orders AS SELECT id, customer_id, total FROM shop.orders WHERE status <> 'closed'",
    "CREATE MATERIALIZED VIEW shop.sales_by_city AS SELECT c.city, sum(o.total) AS total \
     FROM shop.orders o JOIN shop.customers c ON c.id = o.customer_id GROUP BY c.city",
    "CREATE SEQUENCE shop.invoice_numbers START 1000",
    "CREATE FUNCTION shop.order_total(order_id bigint) RETURNS numeric LANGUAGE sql AS \
     $$ SELECT sum(quantity * unit_price) FROM shop.order_items i WHERE i.order_id = order_total.order_id $$",
    "CREATE FUNCTION shop.touch_order() RETURNS trigger LANGUAGE plpgsql AS \
     $$ BEGIN NEW.placed_at := coalesce(NEW.placed_at, now()); RETURN NEW; END $$",
    "CREATE TRIGGER orders_touch BEFORE INSERT OR UPDATE ON shop.orders \
     FOR EACH ROW EXECUTE FUNCTION shop.touch_order()",
    "INSERT INTO shop.customers (email, name, city) SELECT 'customer' || n || '@example.com', \
     (ARRAY['Ana Souza','Bruno Lima','Carla Dias','Diego Alves','Elisa Rocha','Fábio Nunes','Gabriela Melo','Hugo Prado'])[1 + n % 8], \
     (ARRAY['São Paulo','Recife','Curitiba','Salvador'])[1 + n % 4] FROM generate_series(1, 40) n",
    "INSERT INTO shop.orders (customer_id, status, total, notes, placed_at) \
     SELECT 1 + n % 40, (ARRAY['new','paid','shipped','closed'])[1 + n % 4], (n * 37 % 900) + 19.90, \
     CASE WHEN n % 5 = 0 THEN NULL ELSE 'Order ' || n END, \
     timestamptz '2026-11-01 09:00:00+00' + (n || ' hours')::interval FROM generate_series(1, 120) n",
];

fn shop_schema(url: &str) {
    let mut setup = phpide_db::drivers::remote::connect(url).unwrap();
    for sql in SHOP {
        setup
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

/// A keyring in memory that the test can look into.
#[derive(Clone, Default)]
struct FakeKeyring(Arc<Mutex<BTreeMap<String, String>>>);

impl SecretStore for FakeKeyring {
    fn backend_name(&self) -> &'static str {
        "test keyring"
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), phpide_core::IdeError> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Option<String>, phpide_core::IdeError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&mut self, key: &str) -> Result<(), phpide_core::IdeError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Puts a Database controller with `keyring` in the app and shows the tool
/// window.
fn database(app: &mut crate::PhpIdeApp, root: &Path, keyring: &FakeKeyring) {
    app.db = DatabaseState::with_secret_store(root, Box::new(keyring.clone()));
    app.tw.set_visible(ToolWindow::Database, true);
}

/// A data source for `url` in the app's Database tool window.
fn add_source(app: &mut crate::PhpIdeApp, root: &Path, url: &str, name: &str) -> String {
    database(app, root, &FakeKeyring::default());
    app.tw.set_visible(ToolWindow::Database, true);
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new(name, driver);
    let password = source.apply_url(url, root).unwrap();
    source.color = Some(SourceColor::Green);
    let id = source.id.clone();
    app.db
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    id
}

/// Review images of the Database tool window
/// (`target/snapshots/database-*.png`), against the PostgreSQL of
/// `scripts/db-test-servers.sh`:
/// `cargo test -p phpide-ui -- --ignored database_screenshots`.
#[test]
#[ignore = "writes review images"]
fn database_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; no Database screenshots");
        return;
    };
    shop_schema(&url);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    std::fs::write(
        root.join(".env"),
        "APP_NAME=Shop\nDB_CONNECTION=mysql\nDB_HOST=127.0.0.1\nDB_PORT=3306\n\
         DB_DATABASE=shop\nDB_USERNAME=shop\nDB_PASSWORD=secret\n",
    )
    .unwrap();
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&out).unwrap();

    let mut h = harness(&root, Vec::new());
    let id = add_source(h.state_mut(), &root, &url, "shop (local)");
    {
        let db = &mut h.state_mut().db;
        let mut source = db.source(&id).unwrap().clone();
        source.schemas = vec!["shop".into(), "public".into()];
        db.save_source(source, PasswordChange::Keep).unwrap();
        db.connect(&id);
    }
    step_until(&mut h, "the shop schema", |h| {
        h.state()
            .db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.schemas.contains_key("shop") && c.loading.is_empty())
    });
    {
        let db = &mut h.state_mut().db;
        let expanded = &mut db.tree.expanded;
        expanded.insert(Node::Source(id.clone()));
        expanded.insert(Node::Schema(id.clone(), "shop".into()));
        for group in [
            Group::Tables,
            Group::Views,
            Group::MaterializedViews,
            Group::Routines,
        ] {
            expanded.insert(Node::Group(id.clone(), "shop".into(), group));
        }
        let orders = Node::Object(
            id.clone(),
            "shop".into(),
            ObjectKind::Table,
            "orders".into(),
        );
        expanded.insert(orders.clone());
        for folder in [
            crate::database::Folder::Columns,
            crate::database::Folder::ForeignKeys,
            crate::database::Folder::Indexes,
            crate::database::Folder::Triggers,
        ] {
            expanded.insert(Node::Folder(
                id.clone(),
                "shop".into(),
                "orders".into(),
                folder,
            ));
        }
        db.tree.selected = Some(orders);
        db.tree.active = true;
        db.detected.clear();
        db.open_data(&id, "shop", "orders", None);
    }
    step_until(&mut h, "the orders data", |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.data.is_some())
    });

    let themes = [
        (ThemeId::Dark, "dark"),
        (ThemeId::Light, "light"),
        (ThemeId::HighContrast, "high-contrast"),
    ];
    for (theme, label) in themes {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("database-explorer-{label}.png")));
    }

    // The data source dialog, filled from the project's .env.
    {
        let db = &mut h.state_mut().db;
        db.detected = phpide_db::env_detect::detect(&root);
        db.add_detected(0);
    }
    for (theme, label) in themes {
        let ctx = h.ctx.clone();
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(3);
        let image = snapshot::render(&ctx, egui::vec2(1440.0, 860.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("database-dialog-{label}.png")));
    }
    h.state_mut().db.shutdown();
}

// ---------------------------------------------------------------------------
// The gate: everything through the window (clicks, typing and keys).

use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use crate::PhpIdeApp;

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

/// Clicks the button named `label` drawn last (the dialog over the window).
fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Selects the tree row `label` and presses `key` on it.
fn row_key(h: &mut Harness<'static, PhpIdeApp>, label: &str, key: egui::Key) {
    h.get_by_label(label).click();
    h.run_steps(2);
    h.key_press(key);
    h.run_steps(3);
}

fn value_of(h: &Harness<'static, PhpIdeApp>, label: &str) -> String {
    h.get_by_label(label)
        .accesskit_node()
        .value()
        .unwrap_or_default()
        .to_string()
}

fn active_text(app: &PhpIdeApp) -> Option<(String, String)> {
    let buffer = app.ws.active_buffer()?;
    Some((buffer.name(), buffer.document.rope().to_string()))
}

/// SQLite from the project's `.env`: the offer, Test Connection, Save, the
/// tree down to a column and a foreign key, DDL (Ctrl+B) and data (F4).
#[test]
fn gate_database_sqlite_from_env_through_the_ui() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("database")).unwrap();
    let file = root.join("database/database.sqlite");
    let mut setup =
        phpide_db::drivers::remote::connect(&format!("sqlite://{}", file.display())).unwrap();
    for sql in [
        "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, name TEXT)",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), \
         total REAL CHECK (total >= 0))",
        "CREATE INDEX orders_customer ON orders (customer_id)",
        "INSERT INTO customers VALUES (1, 'ana@example.com', 'Ana'), (2, 'bia@example.com', NULL)",
        "INSERT INTO orders VALUES (1, 1, 10.5), (2, 1, 20), (3, 2, 7.25)",
    ] {
        setup.execute(sql, &QueryOptions::default()).unwrap();
    }
    drop(setup);
    std::fs::write(root.join(".env"), "APP_NAME=Shop\nDB_CONNECTION=sqlite\n").unwrap();
    let keyring = FakeKeyring::default();
    let mut h = harness(&root, Vec::new());
    database(h.state_mut(), &root, &keyring);

    // The .env offer opens the dialog filled in.
    step_until(&mut h, "the .env offer", |h| {
        h.query_by_label_contains("found in .env (Laravel)")
            .is_some()
    });
    button(&mut h, "Add Data Source");
    assert!(h
        .query_by_label_contains("Settings read from .env (Laravel)")
        .is_some());
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the dialog: {unnamed:#?}"
    );
    button(&mut h, "Test Connection");
    step_until(&mut h, "the connection test", |h| {
        h.query_by_label_contains("Connected: SQLite 3.").is_some()
    });
    button(&mut h, "Save");
    assert!(h.state().db.dialog.is_none(), "{}", h.state().db.status);
    assert!(
        h.query_by_label_contains("found in .env").is_none(),
        "the offer goes away"
    );
    let shared = std::fs::read_to_string(root.join(".phpide/datasources.json")).unwrap();
    assert!(
        shared.contains("\"database\": \"database/database.sqlite\""),
        "{shared}"
    );

    // Down to a column and a foreign key, with the keyboard.
    row_key(&mut h, "database.sqlite", egui::Key::ArrowRight);
    step_until(&mut h, "the tables", |h| {
        h.query_by_label("tables").is_some()
    });
    row_key(&mut h, "tables", egui::Key::ArrowRight);
    row_key(&mut h, "orders", egui::Key::ArrowRight);
    row_key(&mut h, "columns", egui::Key::ArrowRight);
    assert!(value_of(&h, "customer_id").contains("INTEGER · not null"));
    row_key(&mut h, "foreign keys", egui::Key::ArrowRight);
    assert_eq!(
        value_of(&h, "foreign key 1"),
        "(customer_id) → customers(id)"
    );
    row_key(&mut h, "checks", egui::Key::ArrowRight);
    assert_eq!(value_of(&h, "check 1"), "(total >= 0)");

    // Generate DDL (Ctrl+B) opens the statements in the editor.
    h.get_by_label("orders").click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    step_until(&mut h, "the DDL tab", |h| {
        active_text(h.state()).is_some_and(|(name, _)| name == "main.orders.sql")
    });
    let (_, ddl) = active_text(h.state()).unwrap();
    assert!(ddl.contains("CREATE TABLE orders"), "{ddl}");
    assert!(ddl.contains("CREATE INDEX orders_customer"), "{ddl}");

    // Open Data (F4): a tab with the rows in the grid.
    row_key(&mut h, "orders", egui::Key::F4);
    step_until(&mut h, "the data tab", |h| {
        h.state()
            .db
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.data.is_some())
    });
    assert!(h.query_by_label("Data of orders").is_some());
    assert!(h.query_by_label("orders [database.sqlite]").is_some());
    assert_eq!(
        h.state()
            .db
            .tabs
            .active_tab()
            .unwrap()
            .data
            .as_ref()
            .unwrap()
            .rows
            .len(),
        3
    );
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the tree and data tab: {unnamed:#?}"
    );
    // Ctrl+F4 closes the data tab and the editor is back.
    let ctx = h.ctx.clone();
    h.state_mut()
        .dispatch_command(crate::commands::Command::CloseTab, &ctx);
    h.run_steps(2);
    assert!(h.state().db.tabs.active.is_none());
    h.state_mut().db.shutdown();
}

/// PostgreSQL typed as a URL: the password moves to the keyring and never
/// reaches the files; Test Connection; browse; drop with confirmation.
#[test]
fn gate_database_postgres_through_the_ui() {
    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; the PostgreSQL gate did not run");
        return;
    };
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    for sql in [
        "DROP TABLE IF EXISTS phpide_gate_orders",
        "DROP TABLE IF EXISTS phpide_gate_customers",
        "CREATE TABLE phpide_gate_customers (id integer PRIMARY KEY, email text NOT NULL)",
        "CREATE TABLE phpide_gate_orders (id integer PRIMARY KEY, \
         customer_id integer NOT NULL REFERENCES phpide_gate_customers(id) ON DELETE CASCADE, total numeric(10,2))",
    ] {
        setup.execute(sql, &QueryOptions::default()).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("index.php"), "<?php\n").unwrap();
    let keyring = FakeKeyring::default();
    let mut h = harness(&root, Vec::new());
    database(h.state_mut(), &root, &keyring);
    h.run_steps(3);

    // New data source from the empty state; the URL fills the fields.
    button(&mut h, "New Data Source…");
    assert!(h
        .query_by_label_contains("New PostgreSQL Data Source")
        .is_some());
    // The modal settles its size and position in its first frames.
    h.run_steps(5);
    fill(&mut h, "URL", &url);
    fill(&mut h, "Name", "main pg");
    let (_, rest) = url.split_once("://").unwrap();
    let (userinfo, _) = rest.split_once('@').unwrap();
    let (user, password) = userinfo.split_once(':').unwrap();
    {
        let dialog = h.state().db.dialog.as_ref().unwrap();
        assert_eq!(dialog.source.user, user);
        assert_eq!(
            dialog.password, password,
            "the URL's password goes to the field"
        );
        assert!(
            !dialog.url.contains(password),
            "and leaves the URL: {}",
            dialog.url
        );
    }
    button(&mut h, "Test Connection");
    step_until(&mut h, "the connection test", |h| {
        h.query_by_label_contains("Connected: PostgreSQL").is_some()
    });
    button(&mut h, "Save");
    assert!(h.state().db.dialog.is_none(), "{}", h.state().db.status);
    let id = h.state().db.store.list[0].id.clone();
    step_until(&mut h, "the password in the keyring", |_| {
        keyring
            .get(&phpide_db::datasource::password_key(&id))
            .unwrap()
            .as_deref()
            == Some(password)
    });
    let shared = std::fs::read_to_string(root.join(".phpide/datasources.json")).unwrap();
    // Neither the password nor the user (which lives in the local file).
    assert!(!shared.contains(password), "{shared}");
    assert!(
        !shared.contains("\"user\"") && !shared.contains(&format!("{user}@")),
        "{shared}"
    );
    let local = std::fs::read_to_string(root.join(".phpide/datasources.local.json")).unwrap();
    assert!(local.contains(user) && !local.contains(password), "{local}");
    let ignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(
        ignore.contains("/.phpide/datasources.local.json"),
        "{ignore}"
    );

    // Browse: the default schema opens on connect.
    row_key(&mut h, "main pg", egui::Key::ArrowRight);
    step_until(&mut h, "the public tables", |h| {
        h.query_by_label("tables").is_some()
    });
    let version = value_of(&h, "main pg");
    assert!(
        version.starts_with("PostgreSQL 1"),
        "the server version: {version}"
    );
    row_key(&mut h, "tables", egui::Key::ArrowRight);
    row_key(&mut h, "phpide_gate_orders", egui::Key::ArrowRight);
    row_key(&mut h, "columns", egui::Key::ArrowRight);
    assert!(value_of(&h, "customer_id").starts_with("integer · not null"));
    row_key(&mut h, "foreign keys", egui::Key::ArrowRight);
    assert_eq!(
        value_of(&h, "phpide_gate_orders_customer_id_fkey"),
        "(customer_id) → phpide_gate_customers(id) · on delete cascade"
    );

    // Drop with confirmation (Delete).
    row_key(&mut h, "phpide_gate_orders", egui::Key::Delete);
    assert!(h
        .query_by_label_contains("Drop table \"phpide_gate_orders\"?")
        .is_some());
    assert!(h
        .query_by_label_contains("DROP TABLE \"public\".\"phpide_gate_orders\"")
        .is_some());
    button(&mut h, "Drop");
    step_until(&mut h, "the table gone", |h| {
        h.query_by_label("phpide_gate_orders").is_none()
    });
    h.state_mut().db.shutdown();
    setup
        .execute("DROP TABLE phpide_gate_customers", &QueryOptions::default())
        .unwrap();
}
