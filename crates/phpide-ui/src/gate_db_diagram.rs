//! Gate of Phase 26 (PLANO-3X) — schema diagrams through the window, on
//! SQLite: generated from a schema, arranged, a box dragged, saved and
//! reopened the same; detail and search; a foreign key created with Link
//! Tables; PNG and SVG exports. Plus the review images in the three themes
//! and the frame cost of a 500-table schema.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use crate::database::{DatabaseState, ExplorerAction, PasswordChange};
use crate::modeler::diagram::state::DiagramTab;
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;
use phpide_db::datasource::DataSource;
use phpide_db::secrets::SessionOnly;
use phpide_db::{DriverKind, QueryOptions};

/// A small shop, with `orders.coupon_id` left without its foreign key for
/// Link Tables to add.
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
    app.tw.set_visible(ToolWindow::Database, true);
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
    step_until(h, "the diagram's tables", |h| {
        tab(h).is_some_and(|tab| tab.tables.len() == SHOP.len())
    });
    h.run_steps(4);
}

fn tab<'a>(h: &'a Harness<'static, PhpIdeApp>) -> Option<&'a DiagramTab> {
    let tabs = &h.state().db.modeler;
    tabs.active
        .and_then(|index| tabs.tabs.get(index))
        .and_then(|tab| tab.diagram())
}

fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(4);
}

/// The screen point of a plane point, through the canvas's accessible node.
fn screen(h: &Harness<'static, PhpIdeApp>, plane: phpide_schema::diagram::Point) -> egui::Pos2 {
    let canvas = h
        .get_by_label("Diagram of main diagram")
        .accesskit_node()
        .bounding_box()
        .unwrap();
    let tab = tab(h).unwrap();
    egui::pos2(
        canvas.x0 as f32 + (plane.x - tab.pan.x) * tab.zoom,
        canvas.y0 as f32 + (plane.y - tab.pan.y) * tab.zoom,
    )
}

/// The middle of a table's header on screen.
fn header_of(h: &Harness<'static, PhpIdeApp>, table: &str) -> egui::Pos2 {
    let rect = tab(h).unwrap().rect(table).unwrap();
    screen(
        h,
        phpide_schema::diagram::Point::new(rect.center().x, rect.min.y + 14.0),
    )
}

fn pointer(h: &mut Harness<'static, PhpIdeApp>, event: egui::Event) {
    h.event(event);
    h.run_steps(1);
}

fn press(h: &mut Harness<'static, PhpIdeApp>, at: egui::Pos2, pressed: bool) {
    pointer(
        h,
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    );
}

fn click_at(h: &mut Harness<'static, PhpIdeApp>, at: egui::Pos2) {
    pointer(h, egui::Event::PointerMoved(at));
    press(h, at, true);
    press(h, at, false);
    h.run_steps(3);
}

fn drag(h: &mut Harness<'static, PhpIdeApp>, from: egui::Pos2, by: egui::Vec2) {
    pointer(h, egui::Event::PointerMoved(from));
    press(h, from, true);
    for step in 1..=10 {
        pointer(
            h,
            egui::Event::PointerMoved(from + by * (step as f32 / 10.0)),
        );
    }
    press(h, from + by, false);
    h.run_steps(3);
}

fn saved(path: &Path) -> phpide_schema::diagram::DiagramFile {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn gate_db_diagram_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let url = shop(&root);
    let mut h = harness(&root, Vec::new());
    let id = connect(&mut h, &root, &url);
    open_diagram(&mut h, &id);
    let path: PathBuf = tab(&h).unwrap().path.clone();
    assert!(
        path.starts_with(root.join(".phpide/diagrams")),
        "{}",
        path.display()
    );
    assert_eq!(
        saved(&path).positions.len(),
        SHOP.len(),
        "the first layout is saved"
    );
    assert_eq!(tab(&h).unwrap().relations.len(), 8);
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the diagram: {unnamed:#?}"
    );

    // Arrange, then move a box by hand: saved where it was dropped.
    button(&mut h, "Arrange");
    let before = tab(&h).unwrap().file.positions["coupons"];
    let zoom = tab(&h).unwrap().zoom;
    let from = header_of(&h, "coupons");
    drag(&mut h, from, egui::vec2(60.0, 90.0));
    let after = saved(&path).positions["coupons"];
    assert!(
        (after.x - before.x - 60.0 / zoom).abs() < 2.0
            && (after.y - before.y - 90.0 / zoom).abs() < 2.0,
        "{before:?} → {after:?}"
    );

    // Closed and opened again: the same places.
    h.state_mut().db.modeler.close(0);
    h.run_steps(2);
    open_diagram(&mut h, &id);
    assert_eq!(tab(&h).unwrap().file.positions["coupons"], after);

    // Keys only, and the search.
    button(&mut h, "Keys Only");
    assert_eq!(
        saved(&path).detail,
        phpide_schema::diagram::Detail::KeysOnly
    );
    h.get_by_label("Find a table").click();
    h.run_steps(2);
    for c in "pay".chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(3);
    assert_eq!(tab(&h).unwrap().selected.as_deref(), Some("payments"));
    button(&mut h, "All Columns");

    link_tables(&mut h, &id);
    exports(&mut h, &path);

    // Double click: Modify Table….
    button(&mut h, "Dismiss");
    assert!(tab(&h).unwrap().notice.is_none());
    let at = header_of(&h, "customers");
    // Far enough from the last click that egui does not count a triple.
    h.run_steps(45);
    pointer(&mut h, egui::Event::PointerMoved(at));
    for _ in 0..2 {
        press(&mut h, at, true);
        press(&mut h, at, false);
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
    button(&mut h, "Cancel");
    h.state_mut().db.shutdown();
}

/// Link Tables: orders → coupons through the table dialog.
fn link_tables(h: &mut Harness<'static, PhpIdeApp>, id: &str) {
    button(h, "Fit to window");
    button(h, "Link Tables");
    assert!(h
        .query_by_label_contains("Click the table that will hold the foreign key")
        .is_some());
    let orders = header_of(h, "orders");
    click_at(h, orders);
    let coupons = header_of(h, "coupons");
    click_at(h, coupons);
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
    let _ = id;
}

fn exports(h: &mut Harness<'static, PhpIdeApp>, path: &Path) {
    for (item, extension) in [("PNG Image", "png"), ("SVG Drawing", "svg")] {
        button(h, "Export");
        h.get_all_by_label(item).last().unwrap().click();
        h.run_steps(4);
        let file = path.with_extension(extension);
        assert!(
            file.exists(),
            "{} was not written: {:?}",
            file.display(),
            tab(h).unwrap().notice
        );
        assert!(tab(h)
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.starts_with("Exported to")));
    }
    let png = image::open(path.with_extension("png")).unwrap();
    assert!(
        png.width() > 600 && png.height() > 300,
        "{}×{}",
        png.width(),
        png.height()
    );
    let svg = std::fs::read_to_string(path.with_extension("svg")).unwrap();
    assert_eq!(svg.matches("<polyline").count(), 9);
    assert!(svg.contains(">payments</text>"));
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

/// Frame cost of a 500-table schema (each with a key, a foreign key and
/// four more columns), fitted and then panned and zoomed: the hard limit is
/// the 16.6 ms frame budget, as for the data grid.
///
/// Run: `cargo test --release -p phpide-ui diagram_frame_cost -- --ignored --nocapture`
#[test]
#[ignore = "measurement; run in release"]
fn diagram_frame_cost_with_500_tables() {
    use crate::modeler::diagram::update::{Action, Canvas, Event};
    use crate::modeler::mvu::{Component, Msg};
    use std::time::{Duration, Instant};

    let tables: Vec<phpide_schema::Table> = (0..500).map(big_table).collect();
    let file = phpide_schema::diagram::DiagramFile::new("db", "big");
    let mut tab = DiagramTab::new(
        "db",
        "big",
        phpide_schema::Dialect::PostgreSql,
        "big diagram".into(),
        file,
        PathBuf::from("/dev/null"),
    );
    let started = Instant::now();
    tab.update(Msg::Event(Event::Tables {
        tables,
        revision: 1,
    }));
    eprintln!("layout of 500 tables: {:?}", started.elapsed());
    tab.update(Msg::Action(Action::Fit(Canvas {
        width: 1280.0,
        height: 760.0,
    })));
    let ctx = egui::Context::default();
    crate::design::install(&ctx, crate::design::Theme::default());
    let mut time = 0.0;
    let mut frame = |tab: &mut DiagramTab, events: Vec<egui::Event>| -> Duration {
        time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                actions = crate::modeler::diagram::view::show(tab, ui)
            });
        });
        for action in actions {
            tab.update(Msg::Action(action));
        }
        let primitives = ctx.tessellate(std::mem::take(&mut full.shapes), full.pixels_per_point);
        std::hint::black_box(primitives.len());
        t0.elapsed()
    };
    for _ in 0..5 {
        frame(
            &mut tab,
            vec![egui::Event::PointerMoved(egui::pos2(640.0, 400.0))],
        );
    }
    let report = |name: &str, mut samples: Vec<Duration>| {
        samples.sort();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let (median, worst) = (ms(samples[samples.len() / 2]), ms(*samples.last().unwrap()));
        eprintln!("{name:<28} median {median:>6.3} ms   worst {worst:>6.3} ms");
        assert!(
            worst < 16.6,
            "{name}: worst frame {worst:.2} ms over budget"
        );
    };
    let wheel = |dx: f32| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(dx, -40.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    };
    report(
        "whole schema, panning",
        (0..300)
            .map(|n| frame(&mut tab, vec![wheel(if n % 2 == 0 { -30.0 } else { 0.0 })]))
            .collect(),
    );
    tab.update(Msg::Action(Action::ZoomBy {
        factor: 8.0,
        anchor: phpide_schema::diagram::Point::new(640.0, 400.0),
    }));
    report(
        "at 100%, panning",
        (0..300)
            .map(|_| frame(&mut tab, vec![wheel(-25.0)]))
            .collect(),
    );
}

fn big_table(n: usize) -> phpide_schema::Table {
    use phpide_schema::{Column, ForeignKey, PrimaryKey, Table};
    let mut table = Table::named(format!("table_{n:03}"));
    table.columns.push(Column::new("id", "integer").not_null());
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    if n > 0 {
        table
            .columns
            .push(Column::new("parent_id", "integer").not_null());
        table.foreign_keys.push(ForeignKey {
            columns: vec!["parent_id".into()],
            referenced_table: format!("table_{:03}", (n - 1) / 3),
            referenced_columns: vec!["id".into()],
            ..ForeignKey::default()
        });
    }
    for column in ["name", "status", "created_at", "notes"] {
        table.columns.push(Column::new(column, "text"));
    }
    table
}
