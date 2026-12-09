//! The tool dock floating at the foot of the canvas — Select, Hand, Table,
//! Relationship (with its kind), Area and Note, each with its key — and
//! the zoom controls in the corner.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;

use super::super::state::{Cardinality, ModelTab, Tool};
use super::super::update::{Action, Canvas};
use crate::design::components::IconButton;
use crate::design::tokens::space;

fn icon(tool: Tool) -> IconId {
    match tool {
        Tool::Select => IconId::Pointer,
        Tool::Hand => IconId::Hand,
        Tool::Table => IconId::TableAdd,
        Tool::Relation => IconId::RelationOneToMany,
        Tool::Area => IconId::Area,
        Tool::Note => IconId::StickyNote,
    }
}

fn cardinality_icon(cardinality: Cardinality) -> IconId {
    match cardinality {
        Cardinality::OneToMany => IconId::RelationOneToMany,
        Cardinality::OneToOne => IconId::RelationOneToOne,
        Cardinality::ManyToMany => IconId::RelationManyToMany,
    }
}

/// A rounded floating surface.
fn surface(ui: &egui::Ui, rect: egui::Rect) {
    let p = crate::design::current(ui.ctx()).palette;
    let shadow = rect.translate(egui::vec2(0.0, 2.0)).expand(1.0);
    ui.painter().rect_filled(
        shadow,
        CornerRadius::same(10),
        p.border_subtle.gamma_multiply(0.5),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        p.bg_elevated,
        Stroke::new(1.0, p.border_strong),
        egui::StrokeKind::Inside,
    );
}

pub(super) fn show(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    area: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    tools(tab, ui, area, actions);
    zoom(tab, ui, area, canvas, actions);
}

fn tools(tab: &ModelTab, ui: &mut egui::Ui, area: egui::Rect, actions: &mut Vec<Action>) {
    let button = 30.0;
    let relation_extra = if tab.tool == Tool::Relation {
        3.0 * (button + space::S1) + 9.0
    } else {
        0.0
    };
    let width = tab.tools().len() as f32 * (button + space::S1) + space::S3 * 2.0 + relation_extra;
    let rect = egui::Rect::from_min_size(
        egui::pos2(area.center().x - width / 2.0, area.max.y - 44.0 - space::S5),
        egui::vec2(width, 44.0),
    );
    if area.width() < width + 40.0 {
        return;
    }
    surface(ui, rect);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(space::S3, space::S3)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::S1;
            for &tool in tab.tools() {
                let tip = format!("{} ({})", tool.label(), tool.key());
                let response = IconButton::new(icon(tool), tip)
                    .selected(tab.tool == tool)
                    .size(button)
                    .show(ui);
                if response.clicked() {
                    actions.push(Action::SetTool(tool));
                }
                if tool == Tool::Relation && tab.tool == Tool::Relation {
                    kinds(tab, ui, button, actions);
                }
            }
        },
    );
    hint(tab, ui, rect);
}

/// The kinds of relationship, beside the Relationship tool.
fn kinds(tab: &ModelTab, ui: &mut egui::Ui, button: f32, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    let (line, _) = ui.allocate_exact_size(egui::vec2(9.0, 22.0), egui::Sense::hover());
    ui.painter().vline(
        line.center().x,
        line.y_range(),
        Stroke::new(1.0, p.border_subtle),
    );
    for cardinality in Cardinality::ALL {
        let response = IconButton::new(cardinality_icon(cardinality), cardinality.label())
            .selected(tab.cardinality == cardinality)
            .size(button)
            .show(ui);
        if response.clicked() {
            actions.push(Action::SetCardinality(cardinality));
        }
    }
}

/// What the tool in hand does, above the dock.
fn hint(tab: &ModelTab, ui: &egui::Ui, dock: egui::Rect) {
    let text = match tab.tool {
        Tool::Select => return,
        Tool::Hand => "Drag to move around the model.",
        Tool::Table => "Click where the new table goes.",
        Tool::Relation => match tab.cardinality {
            Cardinality::ManyToMany => {
                "Drag from one table to the other: a junction table joins them."
            }
            _ => "Drag from the table that gets the foreign key to the table it refers to.",
        },
        Tool::Area => "Drag around the tables that belong together.",
        Tool::Note => "Click where the note goes.",
    };
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter().text(
        egui::pos2(dock.center().x, dock.min.y - space::S3),
        egui::Align2::CENTER_BOTTOM,
        text,
        egui::FontId::proportional(12.0),
        p.text_secondary,
    );
}

fn zoom(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    area: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let size = egui::vec2(146.0, 36.0);
    let rect = egui::Rect::from_min_size(
        area.right_bottom() - size - egui::vec2(space::S5, space::S5),
        size,
    );
    if area.width() < 520.0 {
        return;
    }
    surface(ui, rect);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(space::S2, space::S1)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if IconButton::new(IconId::ZoomOut, "Zoom out")
                .shortcut("Ctrl+−")
                .size(28.0)
                .show(ui)
                .clicked()
            {
                actions.push(Action::ZoomTo {
                    zoom: tab.zoom / 1.25,
                    canvas,
                });
            }
            let text = format!("{:.0}%", tab.zoom * 100.0);
            let label = ui.add_sized([46.0, 28.0], egui::Button::new(text).frame(false));
            if label.on_hover_text("Back to 100%").clicked() {
                actions.push(Action::ZoomTo { zoom: 1.0, canvas });
            }
            if IconButton::new(IconId::ZoomIn, "Zoom in")
                .shortcut("Ctrl+=")
                .size(28.0)
                .show(ui)
                .clicked()
            {
                actions.push(Action::ZoomTo {
                    zoom: tab.zoom * 1.25,
                    canvas,
                });
            }
            if IconButton::new(IconId::Fit, "Fit to window")
                .shortcut("Ctrl+0")
                .size(28.0)
                .show(ui)
                .clicked()
            {
                actions.push(Action::Fit(canvas));
            }
        },
    );
}
