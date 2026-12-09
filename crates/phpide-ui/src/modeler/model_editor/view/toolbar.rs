//! The toolbar of a model tab: the side panels, undo and redo, arranging
//! and aligning, the detail of the boxes, and on the right the model's
//! SQL, saving and its state.

use eframe::egui::{self, CornerRadius, Stroke};
use phpide_icons::IconId;
use phpide_schema::diagram::Detail;
use phpide_schema::Dialect;

use super::super::state::ModelTab;
use super::super::update::{Action, Align, Canvas};
use crate::design::components::{menu_item, menu_separator, Button, ButtonKind, IconButton};
use crate::design::tokens::space;

/// Below this width the toolbar shows icons only.
const COMPACT_BELOW: f32 = 980.0;

pub(super) fn show(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    bar: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(bar, CornerRadius::ZERO, p.bg_panel);
    ui.painter().line_segment(
        [bar.left_bottom(), bar.right_bottom()],
        Stroke::new(1.0, p.border_subtle),
    );
    let compact = bar.width() < COMPACT_BELOW;
    let inner = bar.shrink2(egui::vec2(space::S4, space::S2));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::S2;
            left(tab, ui, compact, canvas, actions);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                right(tab, ui, compact, actions);
            });
        },
    );
}

/// Side panels, undo and redo, new table, arranging and the detail.
fn left(
    tab: &ModelTab,
    ui: &mut egui::Ui,
    compact: bool,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    if IconButton::new(IconId::SidebarLeft, "Outline")
        .selected(tab.outline_open)
        .show(ui)
        .clicked()
    {
        actions.push(Action::ToggleOutline);
    }
    if IconButton::new(IconId::Code, "DBML")
        .selected(tab.text.open)
        .show(ui)
        .clicked()
    {
        actions.push(Action::ToggleText);
    }
    separator(ui);
    let undo = IconButton::new(IconId::Undo, "Undo")
        .shortcut("Ctrl+Z")
        .enabled(tab.history.can_undo());
    if undo.show(ui).clicked() {
        actions.push(Action::Undo);
    }
    let redo = IconButton::new(IconId::Redo, "Redo")
        .shortcut("Ctrl+Shift+Z")
        .enabled(tab.history.can_redo());
    if redo.show(ui).clicked() {
        actions.push(Action::Redo);
    }
    separator(ui);
    if tool(ui, compact, IconId::TableAdd, "New Table", false) {
        actions.push(Action::OpenTable(None));
    }
    if tool(ui, compact, IconId::Arrange, "Arrange", false) {
        actions.push(Action::Arrange(canvas));
    }
    align_menu(tab, ui, actions);
    separator(ui);
    for (detail, icon, label) in [
        (Detail::AllColumns, IconId::Column, "All Columns"),
        (Detail::KeysOnly, IconId::Key, "Keys Only"),
    ] {
        if tool(ui, compact, icon, label, tab.layout.detail == detail) {
            actions.push(Action::SetDetail(detail));
        }
    }
}

fn right(tab: &ModelTab, ui: &mut egui::Ui, compact: bool, actions: &mut Vec<Action>) {
    if IconButton::new(IconId::SidebarRight, "Inspector")
        .selected(tab.inspector_open)
        .show(ui)
        .clicked()
    {
        actions.push(Action::ToggleInspector);
    }
    separator(ui);
    let save = Button::new("Save")
        .kind(if tab.dirty {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        })
        .icon(IconId::Save)
        .enabled(tab.dirty);
    if save.show(ui).on_hover_text("Ctrl+S").clicked() {
        actions.push(Action::Save);
    }
    let label = if compact { "SQL" } else { "Copy SQL" };
    ui.menu_button(label, |ui| {
        ui.set_min_width(220.0);
        let own = tab.model().dialect;
        if menu_item(
            ui,
            Some(IconId::FileSql),
            &format!("{} (the model's)", own.label()),
            "",
            true,
        )
        .clicked()
        {
            actions.push(Action::CopySql(None));
            ui.close();
        }
        menu_separator(ui);
        for dialect in Dialect::ALL.into_iter().filter(|d| *d != own) {
            if menu_item(ui, Some(IconId::FileSql), dialect.label(), "", true).clicked() {
                actions.push(Action::CopySql(Some(dialect)));
                ui.close();
            }
        }
    });
}

fn align_menu(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let enabled = tab.selected_tables().len() >= 2;
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button("Align", |ui| {
            ui.set_min_width(220.0);
            for (align, icon, label) in [
                (Align::Left, IconId::AlignLeft, "Left Edges"),
                (Align::Top, IconId::AlignTop, "Top Edges"),
                (Align::Right, IconId::AlignLeft, "Right Edges"),
                (Align::Bottom, IconId::AlignTop, "Bottom Edges"),
                (
                    Align::DistributeHorizontally,
                    IconId::DistributeHorizontal,
                    "Distribute Horizontally",
                ),
                (
                    Align::DistributeVertically,
                    IconId::DistributeVertical,
                    "Distribute Vertically",
                ),
            ] {
                if menu_item(ui, Some(icon), label, "", true).clicked() {
                    actions.push(Action::Align(align));
                    ui.close();
                }
            }
        })
        .response
        .on_disabled_hover_text("Select two tables or more");
    });
}

/// A toolbar action: icon and label, or the icon alone (with the label as
/// its tooltip and name) when the toolbar is narrow.
fn tool(ui: &mut egui::Ui, compact: bool, icon: IconId, label: &str, on: bool) -> bool {
    if compact {
        IconButton::new(icon, label).selected(on).show(ui).clicked()
    } else {
        let kind = if on {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        Button::new(label).kind(kind).icon(icon).show(ui).clicked()
    }
}

fn separator(ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 20.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.border_subtle);
}
