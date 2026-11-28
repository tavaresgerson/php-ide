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
/// `cargo test -p phpide-ui --features experimental -- --ignored database_screenshots`.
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
