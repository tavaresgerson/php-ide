//! Gate of Phase 39 (PLANO-3X) — the DBML panel beside the canvas, through
//! the window: a `.dbml` opened from the Project lands in the Modeler; a
//! table typed in the text appears on the canvas; a syntax error does not
//! take the canvas down and is undone from the text; a table placed on the
//! canvas appears in the text and is undone from the canvas; selecting on
//! the canvas takes the caret to the block; Ctrl+S saves what was typed.

use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::gate_modeler::{canvas_rect, click_at, ctrl, header_of, place_table, tab};
use crate::toolwindows::ToolWindow;
use crate::ui_tests::{harness, step_until};
use crate::PhpIdeApp;

const START: &str = "Project shop {
  database_type: 'PostgreSQL'
}

// Who buys.
Table customers {
  id integer [pk, increment]
  email varchar(255) [not null]
}
";

const TYPED: &str = "
Table orders {
  id integer [pk, increment]
  customer_id integer [ref: > customers.id]
}
";

fn editor(h: &mut Harness<'static, PhpIdeApp>) {
    let node = h
        .get_all_by_label("Editor")
        .last()
        .expect("the DBML editor");
    node.click();
    h.run_steps(2);
}

fn text(h: &Harness<'static, PhpIdeApp>) -> String {
    tab(h).unwrap().text.dbml.clone()
}

/// Clicks an empty corner of the canvas (the canvas takes the keyboard)
/// and fits the model in it.
fn canvas_focus(h: &mut Harness<'static, PhpIdeApp>) {
    let corner = canvas_rect(h).min + egui::vec2(24.0, 24.0);
    click_at(h, corner);
    h.key_press_modifiers(ctrl(), egui::Key::Num0);
    h.run_steps(3);
}

#[test]
fn gate_modeler_dbml_side_by_side() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let path = root.join("database/shop.dbml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, START).unwrap();
    let mut h = harness(&root, Vec::new());
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.run_steps(2);
    // 39.2: the file opened from the Project is a model.
    h.state_mut().open_file_from_tree(&path, false);
    h.run_steps(4);
    assert!(tab(&h).is_some(), "the model tab");
    h.get_by_label("DBML").click();
    h.run_steps(3);
    assert_eq!(text(&h), START, "the file as it is, in the panel");

    // Typed in the text: on the canvas after a pause.
    editor(&mut h);
    h.key_press_modifiers(ctrl(), egui::Key::End);
    h.event(egui::Event::Paste(TYPED.into()));
    step_until(&mut h, "the typed table on the canvas", |h| {
        tab(h).unwrap().model().table("orders").is_some()
    });
    assert_eq!(tab(&h).unwrap().relations.len(), 1, "with its reference");
    assert!(text(&h).contains("// Who buys."), "the text as typed");

    // A syntax error: the canvas keeps its model; undone from the text.
    h.event(egui::Event::Paste(
        "\nTable broken {\n  id integer\n".into(),
    ));
    step_until(&mut h, "the error under the text", |h| {
        h.query_by_label_contains("Line ").is_some()
    });
    assert!(tab(&h).unwrap().model().table("orders").is_some());
    assert!(tab(&h).unwrap().model().table("broken").is_none());
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    step_until(&mut h, "the error gone", |h| {
        tab(h).unwrap().text.error.is_none() && h.query_by_label_contains("Line ").is_none()
    });

    // From the canvas: a table placed there is in the text, and undone.
    canvas_focus(&mut h);
    place_table(&mut h, egui::vec2(40.0, 40.0), "invoices");
    assert!(text(&h).contains("Table invoices {"), "{}", text(&h));
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    h.key_press_modifiers(ctrl(), egui::Key::Z);
    h.run_steps(3);
    assert!(tab(&h).unwrap().model().table("invoices").is_none());
    assert!(!text(&h).contains("invoices"), "gone from the text too");

    // Selecting on the canvas takes the caret to the block.
    canvas_focus(&mut h);
    let orders = header_of(&h, "orders");
    click_at(&mut h, orders);
    h.run_steps(3);
    let line = text(&h).lines().position(|l| l.starts_with("Table orders"));
    let caret = h.state().models.texts.caret_line(&path);
    assert_eq!(caret, line, "the caret at the table's block");

    // Ctrl+S saves the text as typed.
    h.key_press_modifiers(ctrl(), egui::Key::S);
    h.run_steps(3);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert_eq!(saved, text(&h));
    assert!(saved.starts_with(START) && saved.contains("Table orders {"));
}
