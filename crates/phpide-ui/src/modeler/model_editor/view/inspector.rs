//! The Inspector (38.5): what is selected, editable in place — a table's
//! name, schema, color, columns and note; a relationship's actions; an
//! area, a note or an enum; the model itself when nothing is selected; and
//! alignment and color for several items.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;

use super::super::inspect::Field;
use super::super::state::{Item, ModelTab};
use super::super::update::{Action, Align, Canvas};
use super::fields::{committed, heading, label, multiline, swatch_row};
use super::inspector_parts;
use crate::design::components::{Button, ButtonKind, IconButton, Select};
use crate::design::tokens::space;

pub(super) fn show(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    _canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    ui.painter().vline(
        rect.min.x + 0.5,
        rect.y_range(),
        Stroke::new(1.0, p.border_subtle),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(space::S5, space::S4))),
        |ui| {
            ui.set_clip_rect(rect);
            egui::ScrollArea::vertical()
                .id_salt("model-inspector")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = space::S3;
                    body(tab, ui, actions);
                });
        },
    );
}

fn body(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if tab.live.is_some() {
        return super::live::inspector(tab, ui, actions);
    }
    if tab.selection.len() > 1 {
        return several(tab, ui, actions);
    }
    match tab.single() {
        Some(Item::Table(id)) => inspector_parts::table(tab, ui, id, actions),
        Some(Item::Relation(id)) => inspector_parts::relation(tab, ui, id, actions),
        Some(Item::ManyToMany(id)) => inspector_parts::many_to_many(tab, ui, id, actions),
        Some(Item::Area(id)) => area(tab, ui, id, actions),
        Some(Item::Note(id)) => note(tab, ui, id, actions),
        Some(Item::Enum(id)) => inspector_parts::enumeration(tab, ui, id, actions),
        None => model(tab, ui, actions),
    }
}

/// The panel's title: an icon and a name.
pub(super) fn title(ui: &mut egui::Ui, icon: IconId, text: &str, kind: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        crate::design::components::icon(ui, icon, 18.0, p.accent);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(egui::RichText::new(kind).size(11.0).color(p.text_muted));
            ui.label(
                egui::RichText::new(text)
                    .size(15.0)
                    .color(p.text_primary)
                    .family(crate::design::fonts::family(
                        crate::design::fonts::UI_SEMIBOLD,
                    )),
            );
        });
    });
    ui.add_space(space::S2);
}

fn model(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let model = tab.model();
    let name = model
        .project
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_default();
    title(ui, IconId::Modeler, &tab.title, "Model");
    ui.horizontal(|ui| {
        label(ui, "Name");
        if let Some(text) = committed(
            ui,
            "model-name",
            &name,
            "Name of the model",
            ui.available_width(),
        ) {
            actions.push(Action::Edit(Field::ModelName(text)));
        }
    });
    ui.horizontal(|ui| {
        label(ui, "Database");
        let labels: Vec<&str> = phpide_schema::Dialect::ALL
            .iter()
            .map(|d| d.label())
            .collect();
        let mut at = phpide_schema::Dialect::ALL
            .iter()
            .position(|d| *d == model.dialect)
            .unwrap_or(0);
        let before = at;
        Select::new("model-dialect", &mut at, &labels)
            .width(ui.available_width())
            .show(ui);
        if at != before {
            actions.push(Action::Edit(Field::Dialect(
                phpide_schema::Dialect::ALL[at],
            )));
        }
    });
    heading(ui, "Note");
    let note = model
        .project
        .as_ref()
        .and_then(|p| p.note.clone())
        .unwrap_or_default();
    if let Some(text) = multiline(ui, "model-note", &note, "What this model is about", actions) {
        actions.push(Action::Edit(Field::ModelNote(text)));
    }
    heading(ui, "Getting around");
    let p = crate::design::current(ui.ctx()).palette;
    for line in [
        "Drag a table to move it; drag the background to select.",
        "Drag from a column's handle to another table to relate them.",
        "Double click a name to rename it, a column to edit the table.",
        "Paste CREATE TABLE statements or DBML to add tables.",
    ] {
        ui.label(egui::RichText::new(line).size(12.0).color(p.text_secondary));
    }
}

fn several(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let count = tab.selection.len();
    title(ui, IconId::Pointer, &format!("{count} items"), "Selection");
    let tables = tab.selected_tables().len();
    if tables >= 2 {
        heading(ui, "Align");
        ui.horizontal(|ui| {
            for (align, icon, tip) in [
                (Align::Left, IconId::AlignLeft, "Align left edges"),
                (Align::Top, IconId::AlignTop, "Align top edges"),
                (
                    Align::DistributeHorizontally,
                    IconId::DistributeHorizontal,
                    "Distribute horizontally",
                ),
                (
                    Align::DistributeVertically,
                    IconId::DistributeVertical,
                    "Distribute vertically",
                ),
            ] {
                if IconButton::new(icon, tip).show(ui).clicked() {
                    actions.push(Action::Align(align));
                }
            }
        });
    }
    heading(ui, "Color");
    if let Some(color) = swatch_row(ui, None) {
        actions.push(Action::Color(color));
    }
    ui.add_space(space::S4);
    if tables >= 1
        && Button::new("Group into Area")
            .icon(IconId::Area)
            .show(ui)
            .clicked()
    {
        actions.push(Action::GroupSelection);
    }
    if Button::new("Delete")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .clicked()
    {
        actions.push(Action::Delete);
    }
}

/// The tables of an area, each with a way out of it.
fn area_tables(ui: &mut egui::Ui, id: u32, tables: &[String], actions: &mut Vec<Action>) {
    heading(ui, "Tables");
    for table in tables {
        ui.horizontal(|ui| {
            ui.label(table);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if IconButton::new(IconId::Close, "Take out of the area")
                    .size(22.0)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Edit(Field::AreaRemoveTable {
                        id,
                        table: table.clone(),
                    }));
                }
            });
        });
    }
}

fn area(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(group) = tab.model().groups.iter().find(|g| g.id == id) else {
        return;
    };
    title(ui, IconId::Area, &group.name, "Area");
    ui.horizontal(|ui| {
        label(ui, "Name");
        if let Some(text) = committed(
            ui,
            ("area-name", id),
            &group.name,
            "Area name",
            ui.available_width(),
        ) {
            actions.push(Action::StartRename(Item::Area(id)));
            actions.push(Action::RenameText(text));
            actions.push(Action::CommitRename);
        }
    });
    heading(ui, "Color");
    if let Some(color) = swatch_row(ui, group.color.as_deref()) {
        actions.push(Action::Color(color));
    }
    area_tables(ui, id, &group.tables, actions);
    heading(ui, "Note");
    let note = group.note.clone().unwrap_or_default();
    if let Some(text) = multiline(
        ui,
        ("area-note", id),
        &note,
        "What these tables are for",
        actions,
    ) {
        actions.push(Action::Edit(Field::AreaNote { id, text }));
    }
    ui.add_space(space::S4);
    if Button::new("Remove Area")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .on_hover_text("The tables stay")
        .clicked()
    {
        actions.push(Action::Delete);
    }
}

fn note(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(note) = tab.model().notes.iter().find(|n| n.id == id) else {
        return;
    };
    title(ui, IconId::StickyNote, &note.name, "Note");
    if let Some(text) = multiline(ui, ("note-text", id), &note.text, "Write the note", actions) {
        actions.push(Action::Edit(Field::NoteText { id, text }));
    }
    heading(ui, "Color");
    if let Some(color) = swatch_row(ui, note.color.as_deref()) {
        actions.push(Action::Color(color));
    }
    ui.add_space(space::S4);
    if Button::new("Delete Note")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .clicked()
    {
        actions.push(Action::Delete);
    }
}
