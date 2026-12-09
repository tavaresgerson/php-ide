//! The Outline (38.3): every table, relationship, enum, area and note of
//! the model, filtered by name; a click selects the item and brings it
//! into view, a double click on a table opens it.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;

use super::super::state::{Item, Line, ModelTab};
use super::super::update::{Action, Canvas};
use super::paint::model_color;
use crate::design::components::{IconButton, TextInput, TreeRow};
use crate::design::tokens::space;

/// One row: the item, its icon, its label and a detail.
struct Row {
    item: Item,
    icon: IconId,
    label: String,
    detail: String,
    color: Option<egui::Color32>,
}

pub(super) fn show(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    ui.painter().vline(
        rect.max.x - 0.5,
        rect.y_range(),
        Stroke::new(1.0, p.border_subtle),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(space::S4, space::S4))),
        |ui| {
            ui.set_clip_rect(rect);
            let mut filter = tab.filter.clone();
            ui.horizontal(|ui| {
                TextInput::search(&mut filter)
                    .hint("Filter")
                    .label("Filter the model")
                    .width(ui.available_width() - 30.0)
                    .show(ui);
                if IconButton::new(IconId::Enum, "New enum").show(ui).clicked() {
                    actions.push(Action::AddEnum);
                }
            });
            if filter != tab.filter {
                actions.push(Action::SetFilter(filter));
            }
            ui.add_space(space::S3);
            egui::ScrollArea::vertical()
                .id_salt("model-outline")
                .auto_shrink([false, false])
                .show(ui, |ui| sections(tab, ui, canvas, actions));
        },
    );
}

fn sections(tab: &ModelTab, ui: &mut egui::Ui, canvas: Canvas, actions: &mut Vec<Action>) {
    let needle = tab.filter.trim().to_lowercase();
    let keep = |text: &str| needle.is_empty() || text.to_lowercase().contains(&needle);
    let model = tab.model();
    let tables: Vec<Row> = model
        .tables
        .iter()
        .filter(|t| keep(&t.qualified()))
        .map(table_row)
        .collect();
    let relations: Vec<Row> = tab
        .relations
        .iter()
        .map(relation_row)
        .filter(|row| keep(&row.label))
        .collect();
    let enums: Vec<Row> = model
        .enums
        .iter()
        .filter(|e| keep(&e.qualified()))
        .map(enum_row)
        .collect();
    let areas: Vec<Row> = model
        .groups
        .iter()
        .filter(|g| keep(&g.name))
        .map(area_row)
        .collect();
    let notes: Vec<Row> = model
        .notes
        .iter()
        .filter(|n| keep(&n.name) || keep(&n.text))
        .map(note_row)
        .collect();
    for (title, rows) in [
        ("Tables", tables),
        ("Relationships", relations),
        ("Enums", enums),
        ("Areas", areas),
        ("Notes", notes),
    ] {
        section(tab, ui, title, rows, canvas, actions);
    }
}

fn table_row(t: &phpide_schema::dbmodel::ModelTable) -> Row {
    Row {
        item: Item::Table(t.id),
        icon: IconId::Table,
        label: t.qualified(),
        detail: t.table.columns.len().to_string(),
        color: model_color(t.header_color()),
    }
}

fn enum_row(e: &phpide_schema::dbmodel::Enum) -> Row {
    Row {
        item: Item::Enum(e.id),
        icon: IconId::Enum,
        label: e.qualified(),
        detail: e.values.len().to_string(),
        color: None,
    }
}

fn area_row(g: &phpide_schema::dbmodel::Group) -> Row {
    Row {
        item: Item::Area(g.id),
        icon: IconId::Area,
        label: g.name.clone(),
        detail: g.tables.len().to_string(),
        color: model_color(g.color.as_deref()),
    }
}

fn relation_row(line: &Line) -> Row {
    let r = &line.relation;
    let icon = if matches!(line.item, Item::ManyToMany(_)) {
        IconId::RelationManyToMany
    } else if r.one_to_one {
        IconId::RelationOneToOne
    } else {
        IconId::RelationOneToMany
    };
    Row {
        item: line.item,
        icon,
        label: format!("{}.{} → {}", r.child, r.child_columns.join(", "), r.parent),
        detail: String::new(),
        color: None,
    }
}

/// A note by its first line, or its name while it has no text.
fn note_row(note: &phpide_schema::dbmodel::StickyNote) -> Row {
    Row {
        item: Item::Note(note.id),
        icon: IconId::StickyNote,
        label: note
            .text
            .lines()
            .next()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(&note.name)
            .to_string(),
        detail: String::new(),
        color: model_color(note.color.as_deref()),
    }
}

fn section(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    title: &str,
    rows: Vec<Row>,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    if rows.is_empty() && title != "Tables" {
        return;
    }
    let key = ui.id().with(("outline-section", title));
    let open = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(true);
    let p = crate::design::current(ui.ctx()).palette;
    let header = TreeRow::new(title)
        .expanded(Some(open))
        .detail(rows.len().to_string())
        .label_color(p.text_secondary)
        .show(ui);
    if header.toggled || header.response.clicked() {
        ui.data_mut(|d| d.insert_temp(key, !open));
    }
    if !open {
        return;
    }
    for row in rows {
        let selected = tab.selection.contains(&row.item);
        let tint = row.color.unwrap_or(p.text_muted);
        let response = TreeRow::new(&row.label)
            .depth(1)
            .icon(row.icon, tint)
            .detail(row.detail)
            .selected(selected)
            .show(ui)
            .response;
        if response.double_clicked() {
            if let Item::Table(id) = row.item {
                actions.push(Action::OpenTable(Some(id)));
            }
        } else if response.clicked() {
            if ui.input(|i| i.modifiers.shift || i.modifiers.command) {
                actions.push(Action::Select {
                    item: Some(row.item),
                    additive: true,
                });
            } else {
                actions.push(Action::Reveal {
                    item: row.item,
                    canvas,
                });
            }
        }
    }
    ui.add_space(space::S3);
}
