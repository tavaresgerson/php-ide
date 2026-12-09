//! Gate of Phase 38 (PLANO-3X) — the Modeler as a tool of its own,
//! through the window and with no database: a model created from scratch
//! in the Modeler tool window, two tables placed and renamed on the
//! canvas, a relationship drawn between them, undone and redone, a sticky
//! note, an area with a color, saved as the expected DBML and reopened with
//! the same places; models created from a pg_dump file and from a pasted
//! mysqldump. Plus the review images in the three themes and the frame
//! cost of a 500-table model.

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use crate::modeler::model_editor::state::{ModelTab, Tool};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

/// Ctrl as a Linux keyboard sends it: Ctrl and Command both down.
pub(crate) fn ctrl() -> egui::Modifiers {
    egui::Modifiers::CTRL | egui::Modifiers::COMMAND
}

pub(crate) fn tab<'a>(h: &'a Harness<'static, PhpIdeApp>) -> Option<&'a ModelTab> {
    let tabs = &h.state().db.modeler;
    tabs.active
        .and_then(|index| tabs.tabs.get(index))
        .and_then(|tab| tab.model())
}

pub(crate) fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(4);
}

pub(crate) fn type_text(h: &mut Harness<'static, PhpIdeApp>, text: &str) {
    for c in text.chars() {
        h.event(egui::Event::Text(c.to_string()));
    }
    h.run_steps(2);
}

/// Clears a focused field and types into it.
fn replace_text(h: &mut Harness<'static, PhpIdeApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run_steps(2);
    h.key_press_modifiers(ctrl(), egui::Key::A);
    h.run_steps(1);
    type_text(h, text);
}

pub(crate) fn canvas_rect(h: &Harness<'static, PhpIdeApp>) -> egui::Rect {
    let title = tab(h).unwrap().title.clone();
    let b = h
        .get_by_label(&format!("Model {title}"))
        .accesskit_node()
        .bounding_box()
        .unwrap();
    egui::Rect::from_min_max(
        egui::pos2(b.x0 as f32, b.y0 as f32),
        egui::pos2(b.x1 as f32, b.y1 as f32),
    )
}

/// The screen point of a plane point.
pub(crate) fn screen(
    h: &Harness<'static, PhpIdeApp>,
    plane: phpide_schema::diagram::Point,
) -> egui::Pos2 {
    let canvas = canvas_rect(h);
    let (x, y) = tab(h).unwrap().to_screen(plane);
    canvas.min + egui::vec2(x, y)
}

pub(crate) fn header_of(h: &Harness<'static, PhpIdeApp>, table: &str) -> egui::Pos2 {
    let rect = tab(h).unwrap().rect(table).unwrap();
    screen(
        h,
        phpide_schema::diagram::Point::new(rect.center().x, rect.min.y + 14.0),
    )
}

pub(crate) fn pointer(h: &mut Harness<'static, PhpIdeApp>, event: egui::Event) {
    h.event(event);
    h.run_steps(1);
}

pub(crate) fn press(h: &mut Harness<'static, PhpIdeApp>, at: egui::Pos2, pressed: bool) {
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

pub(crate) fn click_at(h: &mut Harness<'static, PhpIdeApp>, at: egui::Pos2) {
    pointer(h, egui::Event::PointerMoved(at));
    press(h, at, true);
    press(h, at, false);
    h.run_steps(3);
}

fn drag(h: &mut Harness<'static, PhpIdeApp>, from: egui::Pos2, to: egui::Pos2) {
    pointer(h, egui::Event::PointerMoved(from));
    press(h, from, true);
    for step in 1..=10 {
        pointer(
            h,
            egui::Event::PointerMoved(from + (to - from) * (step as f32 / 10.0)),
        );
    }
    press(h, to, false);
    h.run_steps(3);
}

/// Places a table with the Table tool at a screen offset of the canvas and
/// names it on the canvas itself.
pub(crate) fn place_table(h: &mut Harness<'static, PhpIdeApp>, offset: egui::Vec2, name: &str) {
    h.key_press(egui::Key::T);
    h.run_steps(2);
    assert_eq!(tab(h).unwrap().tool, Tool::Table);
    let at = canvas_rect(h).min + offset;
    click_at(h, at);
    assert!(
        tab(h).unwrap().rename.is_some(),
        "the new table's name is being edited"
    );
    type_text(h, name);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(
        tab(h).unwrap().model().table(name).is_some(),
        "{name} placed and named"
    );
}

fn open_modeler(h: &mut Harness<'static, PhpIdeApp>) {
    // Room for the canvas and the Inspector beside the tool window.
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::Modeler, true);
    step_until(h, "the scan", |h| h.state().models.scanned);
    h.run_steps(3);
}

const EXPECTED: &str = "Project shop {
  database_type: 'PostgreSQL'
}

Table customers {
  id integer [pk, increment]
}

Table orders {
  id integer [pk, increment]
  customer_id integer [not null]
}

Ref: orders.customer_id > customers.id

TableGroup sales [color: #4C8DF0] {
  customers
  orders
}

Note note_1 {
  'One shipping address per order'
}
";

#[test]
fn gate_modeler_from_scratch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut h = harness(&root, Vec::new());
    open_modeler(&mut h);
    assert!(h.query_by_label_contains("No models yet").is_some());
    button(&mut h, "New Model");
    replace_text(&mut h, "Model name", "shop");
    h.run_steps(2);
    button(&mut h, "Create");
    let path = root.join("database/shop.dbml");
    step_until(&mut h, "the model's tab", |h| tab(h).is_some());
    assert!(path.exists() && phpide_schema::dbmodel::layout::layout_path(&path).exists());
    h.run_steps(4);
    let unnamed = crate::gate_a11y::unnamed(&h);
    assert!(
        unnamed.is_empty(),
        "controls without a name in the model tab: {unnamed:#?}"
    );
    place_table(&mut h, egui::vec2(90.0, 110.0), "customers");
    place_table(&mut h, egui::vec2(390.0, 260.0), "orders");
    // A relationship: from the table that gets the key to the one it
    // refers to.
    h.key_press(egui::Key::R);
    h.run_steps(2);
    assert_eq!(tab(&h).unwrap().tool, Tool::Relation);
    let (from, to) = (header_of(&h, "orders"), header_of(&h, "customers"));
    drag(&mut h, from, to);
    let has_key = |h: &Harness<'static, PhpIdeApp>| {
        tab(h)
            .unwrap()
            .model()
            .table("orders")
            .unwrap()
            .table
            .foreign_keys
            .len()
            == 1
    };
    assert!(has_key(&h), "orders.customer_id → customers.id");
    h.key_press(egui::Key::Escape);
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    h.run_steps(2);
    assert!(!has_key(&h), "undone");
    h.key_press_modifiers(ctrl() | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(2);
    assert!(has_key(&h), "redone");
    note(&mut h);
    area(&mut h);
    h.key_press_modifiers(ctrl(), egui::Key::S);
    h.run_steps(3);
    assert!(!tab(&h).unwrap().dirty);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), EXPECTED);
    // Closed and opened again from the tool window: the same places.
    let places = tab(&h).unwrap().layout.positions.clone();
    h.state_mut().db.modeler.close(0);
    h.run_steps(3);
    h.get_by_label("shop.dbml").click();
    h.run_steps(4);
    assert_eq!(tab(&h).unwrap().layout.positions, places);
}

fn note(h: &mut Harness<'static, PhpIdeApp>) {
    h.key_press(egui::Key::N);
    h.run_steps(2);
    let at = canvas_rect(h).min + egui::vec2(90.0, 360.0);
    click_at(h, at);
    assert_eq!(tab(h).unwrap().model().notes.len(), 1);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    h.run_steps(2);
    type_text(h, "One shipping address per order");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(
        tab(h).unwrap().model().notes[0].text,
        "One shipping address per order"
    );
}

fn area(h: &mut Harness<'static, PhpIdeApp>) {
    // Both tables, by a click and a Shift+click, grouped with Ctrl+G.
    let customers = header_of(h, "customers");
    click_at(h, customers);
    let orders = header_of(h, "orders");
    pointer(h, egui::Event::PointerMoved(orders));
    for pressed in [true, false] {
        let button = egui::Event::PointerButton {
            pos: orders,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        h.event_modifiers(button, egui::Modifiers::SHIFT);
        h.run_steps(1);
    }
    h.run_steps(2);
    assert_eq!(tab(h).unwrap().selected_tables().len(), 2);
    h.key_press_modifiers(ctrl(), egui::Key::G);
    h.run_steps(3);
    assert!(
        tab(h).unwrap().rename.is_some(),
        "the area's name is being edited"
    );
    h.key_press_modifiers(ctrl(), egui::Key::A);
    type_text(h, "sales");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(tab(h).unwrap().model().groups[0].name, "sales");
    h.get_by_label("Blue").click();
    h.run_steps(3);
    assert_eq!(
        tab(h).unwrap().model().groups[0].color.as_deref(),
        Some("#4C8DF0")
    );
}

const PG_DUMP: &str = "--\n-- PostgreSQL database dump\n--\nSET statement_timeout = 0;\nCREATE TYPE public.mood AS ENUM ('happy', 'sad');\nCREATE TABLE public.people (id integer NOT NULL, mood public.mood, team_id integer);\nCREATE TABLE public.teams (id integer NOT NULL, title character varying(80));\nALTER TABLE ONLY public.people ADD CONSTRAINT people_pkey PRIMARY KEY (id);\nALTER TABLE ONLY public.teams ADD CONSTRAINT teams_pkey PRIMARY KEY (id);\nALTER TABLE ONLY public.people ADD CONSTRAINT people_team_fkey FOREIGN KEY (team_id) REFERENCES public.teams(id);\nCREATE VIEW public.names AS SELECT 1;\n";

const MYSQL_DUMP: &str = "-- MySQL dump 10.13\nCREATE TABLE `teams` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB;\nCREATE TABLE `people` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `mood` enum('happy','sad') NOT NULL,\n  `team_id` int DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  CONSTRAINT `people_ibfk_1` FOREIGN KEY (`team_id`) REFERENCES `teams` (`id`)\n) ENGINE=InnoDB;\n";

#[test]
fn gate_modeler_from_sql_dumps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let dump = root.join("schema.sql");
    std::fs::write(&dump, PG_DUMP).unwrap();
    let mut h = harness(&root, Vec::new());
    open_modeler(&mut h);
    // A pg_dump file.
    button(&mut h, "Import SQL…");
    replace_text(&mut h, "Model name", "people");
    replace_text(&mut h, "Path of the SQL file", &dump.display().to_string());
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("PostgreSQL (detected): 2 tables, 1 enums")
            .is_some(),
        "the preview says what the file holds"
    );
    button(&mut h, "Create");
    step_until(&mut h, "the model's tab", |h| tab(h).is_some());
    let model = tab(&h).unwrap().model().clone();
    assert_eq!(model.tables.len(), 2);
    assert_eq!(model.enums[0].name, "mood");
    assert_eq!(tab(&h).unwrap().relations.len(), 1);
    let text = std::fs::read_to_string(root.join("database/people.dbml")).unwrap();
    assert!(
        text.contains("Ref people_team_fkey: people.team_id > teams.id"),
        "{text}"
    );
    // A pasted mysqldump.
    button(&mut h, "New Model…");
    replace_text(&mut h, "Model name", "people_mysql");
    h.get_by_label("Pasted SQL").click();
    h.run_steps(2);
    // The dialog's text area, drawn over the open model's Inspector.
    h.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .last()
        .unwrap()
        .click();
    h.run_steps(1);
    h.event(egui::Event::Paste(MYSQL_DUMP.into()));
    h.run_steps(3);
    assert!(h
        .query_by_label_contains("MySQL (detected): 2 tables, 1 enums")
        .is_some());
    button(&mut h, "Create");
    step_until(&mut h, "the second model", |h| {
        tab(h).is_some_and(|t| t.title == "people_mysql.dbml")
    });
    let model = tab(&h).unwrap().model();
    assert_eq!(model.dialect, phpide_schema::Dialect::MySql);
    assert_eq!(
        model
            .table("people")
            .unwrap()
            .table
            .column("mood")
            .unwrap()
            .data_type,
        "people_mood"
    );
    assert_eq!(h.state().models.files.len(), 2, "both models are listed");
}

/// Review images (`target/snapshots/modeler-model-*.png`):
/// `cargo test -p phpide-ui -- --ignored model_screenshots`.
#[test]
#[ignore = "writes review images"]
fn model_screenshots() {
    use crate::design::{install, snapshot, Density, Theme, ThemeId};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let path = root.join("database/shop.dbml");
    let model = phpide_schema::dbml::parse(crate::modeler::model_editor::new_model::EXAMPLE)
        .unwrap()
        .model;
    crate::modeler::model_editor::new_model::write_new(&path, model).unwrap();
    let mut h = harness(&root, Vec::new());
    open_modeler(&mut h);
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    crate::modeler::model_editor::service::open(h.state_mut(), &path);
    h.run_steps(6);
    let orders = header_of(&h, "orders");
    click_at(&mut h, orders);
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
        image.write_png(&out.join(format!("modeler-model-{label}.png")));
    }
    // Up close: the canvas alone at 100%, the relationship tool in hand.
    h.state_mut().tw.set_visible(ToolWindow::Modeler, false);
    h.key_press(egui::Key::R);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    install(&ctx, Theme::new(ThemeId::Dark, Density::Comfortable));
    if let Some(tab) = h.state_mut().db.modeler.tabs[0].model_mut() {
        tab.zoom = 1.0;
        let rect = tab.rect("orders").unwrap();
        tab.pan = phpide_schema::diagram::Point::new(rect.min.x - 380.0, rect.min.y - 160.0);
    }
    h.run_steps(3);
    let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
        h.state_mut().frame_ui(ui)
    });
    image.write_png(&out.join("modeler-model-detail-dark.png"));
    // The DBML panel (39.1), completing the columns of a table.
    h.key_press(egui::Key::Escape);
    h.get_by_label("DBML").click();
    h.run_steps(3);
    if let Some(tab) = h.state_mut().db.modeler.tabs[0].model_mut() {
        tab.zoom = 0.8;
        let rect = tab.rect("orders").unwrap();
        tab.pan = phpide_schema::diagram::Point::new(rect.min.x - 60.0, rect.min.y - 120.0);
    }
    h.get_all_by_label("Editor").last().unwrap().click();
    h.run_steps(2);
    h.key_press_modifiers(ctrl(), egui::Key::End);
    h.key_press(egui::Key::Enter);
    type_text(&mut h, "Ref: orders.");
    h.run_steps(2);
    for (theme, label) in [(ThemeId::Dark, "dark"), (ThemeId::Light, "light")] {
        install(&ctx, Theme::new(theme, Density::Comfortable));
        h.run_steps(2);
        let image = snapshot::render(&ctx, egui::vec2(1280.0, 800.0), 8, |ui| {
            h.state_mut().frame_ui(ui)
        });
        image.write_png(&out.join(format!("modeler-model-dbml-{label}.png")));
    }
}

/// Frame cost of a 500-table model, fitted and then panned and zoomed.
///
/// Run: `cargo test --release -p phpide-ui model_frame_cost -- --ignored --nocapture`
#[test]
#[ignore = "measurement; run in release"]
fn model_frame_cost_with_500_tables() {
    use crate::modeler::model_editor::update::{Action, Canvas};
    use crate::modeler::mvu::{Component, Msg};
    use std::time::{Duration, Instant};
    let mut text = String::from("Project big {\n  database_type: 'PostgreSQL'\n}\n");
    for n in 0..500 {
        text.push_str(&format!(
            "\nTable t{n} {{\n  id integer [pk, increment]\n  parent_id integer [ref: > t{}.id]\n  name varchar(80) [not null]\n  note text\n  created_at timestamp\n  amount numeric(10,2)\n}}\n",
            n / 3
        ));
    }
    let started = Instant::now();
    let doc = phpide_schema::dbml::parse(&text).unwrap();
    eprintln!(
        "MEASURE modeler, 500 tables: DBML read in {:?}",
        started.elapsed()
    );
    let started = Instant::now();
    let mut tab = ModelTab::new(PathBuf::from("/dev/null"), doc, Default::default());
    eprintln!(
        "MEASURE modeler, 500 tables: laid out in {:?}",
        started.elapsed()
    );
    tab.update(Msg::Action(Action::Fit(Canvas {
        width: 900.0,
        height: 760.0,
    })));
    let ctx = egui::Context::default();
    crate::design::install(&ctx, crate::design::Theme::default());
    let mut time = 0.0;
    let mut texts = crate::modeler::model_editor::view::text_panel::TextEditors::default();
    let mut frame = |tab: &mut ModelTab, events: Vec<egui::Event>| -> Duration {
        time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let t0 = Instant::now();
        let mut actions = Vec::new();
        let full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                actions = crate::modeler::model_editor::view::show(tab, &mut texts, ui)
            });
        });
        let _ = ctx.tessellate(full.shapes, full.pixels_per_point);
        for action in actions {
            tab.update(Msg::Action(action));
        }
        t0.elapsed()
    };
    let mut times = Vec::new();
    for step in 0..120 {
        let events = vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(if step % 2 == 0 { 30.0 } else { -12.0 }, 18.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        }];
        times.push(frame(&mut tab, events));
    }
    tab.update(Msg::Action(Action::ZoomTo {
        zoom: 1.0,
        canvas: Canvas {
            width: 900.0,
            height: 760.0,
        },
    }));
    for _ in 0..60 {
        times.push(frame(&mut tab, Vec::new()));
    }
    times.sort();
    let median = times[times.len() / 2];
    let worst = *times.last().unwrap();
    eprintln!("MEASURE modeler, 500 tables: frames median {median:?}, worst {worst:?}");
    assert!(median < Duration::from_micros(16_600), "median {median:?}");
}
