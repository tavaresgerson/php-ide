//! Gate of Phases 26 and 41.3 (PLANO-3X) — a connected schema in the
//! model editor (D39), through the window, on SQLite: Diagram… opens it
//! laid out and saved in `.phpide/diagrams`; a box dragged is saved where
//! it was dropped and reopened there; the detail is kept; what would
//! change the tables is refused; a relationship drawn with the
//! Relationship tool opens Modify Table… with the foreign key, which runs;
//! PNG and SVG exports; a double click opens Modify Table…; Save as
//! Model… gives an editable model with the same places. Plus the review
//! images in the three themes.

use std::path::Path;

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::database::{DatabaseState, ExplorerAction, PasswordChange};
use crate::gate_modeler::{button, click_at, header_of, pointer, press, tab};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};
use phpide_schema::dbmodel::layout::ModelLayout;

/// A small shop, with `orders.coupon_id` left without its foreign key for
/// the Relationship tool to add.
const SHOP: &[&str] = &[
    "CREATE TABLE customers (id INTEGER PRIMARY KEY, email VARCHAR(120) NOT NULL UNIQUE, name VARCHAR(80) NOT NULL, created_at TIMESTAMP)",
    "CREATE TABLE addresses (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), street VARCHAR(120), city VARCHAR(60), zip VARCHAR(12))",
    "CREATE TABLE categories (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES categories(id), title VARCHAR(60) NOT NULL)",
    "CREATE TABLE products (id INTEGER PRIMARY KEY, category_id INTEGER REFERENCES categories(id), sku VARCHAR(20) NOT NULL UNIQUE, title VARCHAR(120) NOT NULL, price NUMERIC(10,2) NOT NULL)",
    "CREATE TABLE coupons (id INTEGER PRIMARY KEY, code VARCHAR(20) NOT NULL, percent INTEGER NOT NULL)",
    "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL REFERENCES customers(id), address_id INTEGER REFERENCES addresses(id), coupon_id INTEGER, status VARCHAR(12) NOT NULL DEFAULT 'new', placed_at TIMESTAMP)",
    "CREATE TABLE order_items (order_id INTEGER NOT NULL REFERENCES orders(id), line INTEGER NOT NULL, product_id INTEGER NOT NULL REFERENCES products(id), quantity INTEGER NOT NULL, unit_price NUMERIC(10,2) NOT NULL, PRIMARY KEY (order_id, line))",
    "CREATE TABLE payments (id INTEGER PRIMARY KEY, order_id INTEGER NOT NULL UNIQUE REFERENCES orders(id), method VARCHAR(20) NOT NULL, amount NUMERIC(10,2) NOT NULL, paid_at TIMESTAMP)",
];

fn shop(root: &Path) -> String {
    let url = format!("sqlite://{}", root.join("shop.sqlite").display());
    let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
    for sql in SHOP {
        session.execute(sql, &QueryOptions::default()).unwrap();
    }
    url
}

fn connect(h: &mut Harness<'static, PhpIdeApp>, root: &Path, url: &str) -> String {
    let app = h.state_mut();
    app.db = DatabaseState::with_secret_store(root, Box::<SessionOnly>::default());
    // Room for the canvas and the Inspector.
    app.tw.set_visible(ToolWindow::Project, false);
    let mut source = DataSource::new("shop", DriverKind::Sqlite);
    source.apply_url(url, root).unwrap();
    let id = source.id.clone();
    app.db.save_source(source, PasswordChange::Keep).unwrap();
    app.db.connect(&id);
    step_until(h, "the connection", |h| h.state().db.is_connected(&id));
    id
}

fn open_diagram(h: &mut Harness<'static, PhpIdeApp>, id: &str) {
    let ctx = h.ctx.clone();
    crate::database::apply_explorer(
        h.state_mut(),
        &ctx,
        ExplorerAction::Diagram(id.into(), "main".into()),
    );
    step_until(h, "the schema's tables", |h| {
        tab(h).is_some_and(|tab| tab.model().tables.len() == SHOP.len())
    });
    h.run_steps(4);
}

fn drag(h: &mut Harness<'static, PhpIdeApp>, from: egui::Pos2, to: egui::Pos2) {
    pointer(h, egui::Event::PointerMoved(from));
    press(h, from, true);
    for step in 1..=10 {
        let at = from + (to - from) * (step as f32 / 10.0);
        pointer(h, egui::Event::PointerMoved(at));
    }
    press(h, to, false);
    h.run_steps(3);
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

#[test]
fn gate_db_diagram_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let url = shop(&root);
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url);
    open_diagram(&mut h, &id);
    let live = tab(&h).unwrap().live.clone().expect("a connected schema");
    assert!(
        live.layout.starts_with(root.join(".phpide/diagrams")),
        "{}",
        live.layout.display()
    );
    let saved = |path: &Path| ModelLayout::read(path);
    assert_eq!(
        saved(&live.layout).positions.len(),
        SHOP.len(),
        "the first layout is saved"
    );
    assert_eq!(tab(&h).unwrap().relations.len(), 8);
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the diagram: {unnamed:#?}"
    );

    // Arrange, then move a box by hand: saved where it was dropped (on
    // the grid).
    button(&mut h, "Arrange");
    let before = tab(&h).unwrap().layout.positions["coupons"];
    let zoom = tab(&h).unwrap().zoom;
    let from = header_of(&h, "coupons");
    drag(&mut h, from, from + egui::vec2(60.0, 90.0));
    let after = saved(&live.layout).positions["coupons"];
    assert_eq!(after, tab(&h).unwrap().layout.positions["coupons"]);
    assert!(
        (after.x - before.x - 60.0 / zoom).abs() <= 12.0
            && (after.y - before.y - 90.0 / zoom).abs() <= 12.0,
        "{before:?} → {after:?}"
    );
    assert!(!tab(&h).unwrap().dirty, "nothing waits to be saved");

    // Closed and opened again: the same places.
    h.state_mut().db.modeler.close(0);
    h.run_steps(2);
    open_diagram(&mut h, &id);
    assert_eq!(tab(&h).unwrap().layout.positions["coupons"], after);

    // The detail is kept too.
    button(&mut h, "Keys Only");
    assert_eq!(
        saved(&live.layout).detail,
        phpide_schema::diagram::Detail::KeysOnly
    );
    button(&mut h, "All Columns");

    read_only(&mut h);
    relationship(&mut h);
    exports(&mut h, &live.layout);
    modify_on_double_click(&mut h);
    save_as_model(&mut h, &root, &live.layout);
    h.state_mut().db.shutdown();
}

/// Delete is refused: the tables change through DDL only.
fn read_only(h: &mut Harness<'static, PhpIdeApp>) {
    let at = header_of(h, "payments");
    click_at(h, at);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    let tab = tab(h).unwrap();
    assert!(tab.model().table("payments").is_some());
    assert!(
        tab.notice
            .as_ref()
            .is_some_and(|n| n.text.contains("the database's own tables")),
        "{:?}",
        tab.notice
    );
    button(h, "Dismiss");
}

/// The Relationship tool from orders to coupons: Modify Table… of orders
/// with the foreign key, executed.
fn relationship(h: &mut Harness<'static, PhpIdeApp>) {
    button(h, "Fit to window");
    h.key_press(egui::Key::R);
    h.run_steps(2);
    let (orders, coupons) = (header_of(h, "orders"), header_of(h, "coupons"));
    drag(h, orders, coupons);
    let dialog = h
        .state()
        .db
        .table_dialog
        .as_ref()
        .expect("the table dialog");
    let key = dialog.table.foreign_keys.last().unwrap();
    assert_eq!(
        (key.columns.clone(), key.referenced_table.as_str()),
        (vec!["coupon_id".to_string()], "coupons")
    );
    assert!(
        dialog.preview.text().contains("REFERENCES \"coupons\""),
        "{}",
        dialog.preview.text()
    );
    button(h, "Execute");
    step_until(h, "the foreign key", |h| {
        h.state().db.table_dialog.is_none() && tab(h).is_some_and(|tab| tab.relations.len() == 9)
    });
    h.key_press(egui::Key::V);
    h.run_steps(2);
}

fn exports(h: &mut Harness<'static, PhpIdeApp>, layout: &Path) {
    // Named after the layout file: `shop.main.png`.
    let base = layout;
    for (item, extension) in [("PNG Image", "png"), ("SVG Image", "svg")] {
        menu(h, &["Export", item]);
        let file = base.with_extension(extension);
        assert!(
            file.exists(),
            "{} was not written: {:?}",
            file.display(),
            tab(h).unwrap().notice
        );
    }
    let png = image::open(base.with_extension("png")).unwrap();
    assert!(
        png.width() > 600 && png.height() > 300,
        "{}×{}",
        png.width(),
        png.height()
    );
    let svg = std::fs::read_to_string(base.with_extension("svg")).unwrap();
    assert!(svg.contains(">payments</text>"));
    button(h, "Dismiss");
}

/// A double click on a table's header: Modify Table….
fn modify_on_double_click(h: &mut Harness<'static, PhpIdeApp>) {
    let at = header_of(h, "customers");
    // Far enough from the last click that egui does not count a triple.
    h.run_steps(45);
    pointer(h, egui::Event::PointerMoved(at));
    for _ in 0..2 {
        press(h, at, true);
        press(h, at, false);
    }
    h.run_steps(3);
    assert!(
        h.state()
            .db
            .table_dialog
            .as_ref()
            .is_some_and(|d| d.table.name == "customers"),
        "double click opens Modify Table…"
    );
    button(h, "Cancel");
}

/// Save as Model…: `database/main.dbml` with the same places, open as a
/// model that edits like any other.
fn save_as_model(h: &mut Harness<'static, PhpIdeApp>, root: &Path, layout: &Path) {
    let places = ModelLayout::read(layout).positions;
    button(h, "Save as Model…");
    let path = root.join("database/main.dbml");
    step_until(h, "the model's tab", |h| {
        tab(h).is_some_and(|t| t.path == path)
    });
    let model = tab(h).unwrap();
    assert!(model.live.is_none());
    assert_eq!(model.model().tables.len(), SHOP.len());
    assert_eq!(model.layout.positions, places);
    assert!(model
        .notice
        .as_ref()
        .is_some_and(|n| n.text == "main in shop saved as database/main.dbml"));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("Table orders") && text.contains("Ref"),
        "{text}"
    );
}

/// Review images (`target/snapshots/modeler-diagram-*.png`):
/// `cargo test -p phpide-ui -- --ignored diagram_screenshots`.
#[test]
#[ignore = "writes review images"]
fn diagram_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let url = shop(&root);
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url);
    open_diagram(&mut h, &id);
    button(&mut h, "Arrange");
    let at = header_of(&h, "orders");
    click_at(&mut h, at);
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
        image.write_png(&out.join(format!("modeler-diagram-{label}.png")));
    }
    h.state_mut().db.shutdown();
}
