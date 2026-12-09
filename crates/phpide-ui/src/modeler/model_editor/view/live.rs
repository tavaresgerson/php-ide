//! What a tab on a connected schema draws its own way (41.3): the
//! Inspector, the context menus and the right of the toolbar. The tables
//! are read only here; they change through the table dialog (D39).

use eframe::egui::{self, RichText};
use phpide_icons::IconId;

use super::super::live::{Live, LiveEffect};
use super::super::state::{Item, ModelTab};
use super::super::update::Action;
use super::fields::heading;
use crate::design::components::{menu_item, menu_separator, Button, ButtonKind};
use crate::design::tokens::space;

pub(super) fn inspector(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let Some(live) = &tab.live else {
        return;
    };
    match tab.single() {
        Some(Item::Table(id)) => table(tab, ui, id, actions),
        _ => schema(tab, live, ui, actions),
    }
}

fn schema(tab: &ModelTab, live: &Live, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    super::inspector::title(ui, IconId::Schema, &live.schema, "Schema");
    let (tables, relations) = tab.model().summary();
    let line = format!(
        "{} in {}: {tables} tables, {relations} relationships",
        live.dialect.label(),
        live.source_name
    );
    ui.label(RichText::new(line).color(p.text_secondary));
    let words = "The tables are read from the database. Double click one to change it with Modify Table…; where each box goes is kept in the project.";
    ui.add(egui::Label::new(RichText::new(words).color(p.text_muted)).wrap());
    ui.add_space(space::S3);
    ui.horizontal(|ui| {
        let save = Button::new("Save as Model…")
            .kind(ButtonKind::Secondary)
            .icon(IconId::Modeler);
        if save.show(ui).clicked() {
            actions.push(Action::Live(LiveEffect::SaveAsModel));
        }
        let refresh = Button::new("Refresh")
            .kind(ButtonKind::Ghost)
            .icon(IconId::Refresh);
        if refresh.show(ui).clicked() {
            actions.push(Action::Reload);
        }
    });
}

fn table(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    let Some(found) = tab.table(id) else {
        return;
    };
    let table = &found.table;
    super::inspector::title(ui, IconId::Table, &table.name, "Table");
    if let Some(comment) = &table.comment {
        ui.add(egui::Label::new(RichText::new(comment).color(p.text_secondary)).wrap());
    }
    ui.horizontal(|ui| {
        if Button::primary("Modify Table…")
            .icon(IconId::Edit)
            .show(ui)
            .clicked()
        {
            actions.push(Action::OpenTable(Some(id)));
        }
        let data = Button::new("Open Data")
            .kind(ButtonKind::Secondary)
            .icon(IconId::Table);
        if data.show(ui).clicked() {
            actions.push(Action::Live(LiveEffect::OpenData(table.name.clone())));
        }
    });
    ui.add_space(space::S3);
    heading(ui, "Columns");
    for column in &table.columns {
        column_row(table, column, ui);
    }
    if !table.foreign_keys.is_empty() {
        ui.add_space(space::S3);
        heading(ui, "References");
        for key in &table.foreign_keys {
            let line = format!(
                "{} → {}({})",
                key.columns.join(", "),
                key.referenced_table,
                key.referenced_columns.join(", ")
            );
            ui.add(egui::Label::new(RichText::new(line).color(p.text_secondary)).truncate());
        }
    }
}

/// A column: its key, name and type.
fn column_row(table: &phpide_schema::Table, column: &phpide_schema::Column, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    let primary = table
        .primary_key
        .as_ref()
        .is_some_and(|key| key.columns.contains(&column.name));
    let foreign = table
        .foreign_keys
        .iter()
        .any(|key| key.columns.contains(&column.name));
    ui.horizontal(|ui| {
        let (icon, color) = match (primary, foreign) {
            (true, _) => (IconId::Key, p.warning),
            (false, true) => (IconId::Link, p.info),
            _ => (IconId::Column, p.text_muted),
        };
        crate::design::components::icon(ui, icon, 14.0, color);
        ui.label(RichText::new(&column.name).color(p.text_primary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let kind = if column.nullable {
                column.data_type.clone()
            } else {
                format!("{} not null", column.data_type)
            };
            ui.add(egui::Label::new(RichText::new(kind).color(p.text_muted).small()).truncate());
        });
    });
}

fn item(ui: &mut egui::Ui, icon: IconId, label: &str, action: Action, actions: &mut Vec<Action>) {
    if menu_item(ui, Some(icon), label, "", true).clicked() {
        actions.push(action);
        ui.close();
    }
}

/// A table's context menu.
pub(super) fn table_menu(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(name) = tab.name_of(id) else {
        return;
    };
    let modify = Action::OpenTable(Some(id));
    item(ui, IconId::Edit, "Modify Table…", modify, actions);
    let data = Action::Live(LiveEffect::OpenData(name.clone()));
    item(ui, IconId::Table, "Open Data", data, actions);
    menu_separator(ui);
    let fold = if tab.layout.collapsed.contains(&name) {
        "Show Columns"
    } else {
        "Hide Columns"
    };
    item(
        ui,
        IconId::CollapseAll,
        fold,
        Action::ToggleCollapse(id),
        actions,
    );
    item(ui, IconId::Copy, "Copy as DBML", Action::Copy, actions);
}

/// The empty canvas's context menu.
pub(super) fn canvas_menu(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    item(
        ui,
        IconId::TableAdd,
        "New Table…",
        Action::OpenTable(None),
        actions,
    );
    item(ui, IconId::Refresh, "Refresh", Action::Reload, actions);
    menu_separator(ui);
    let save = Action::Live(LiveEffect::SaveAsModel);
    item(ui, IconId::Modeler, "Save as Model…", save, actions);
}

/// The right of the toolbar: Refresh and Save as Model… in place of
/// saving, Database ▸ and Import….
pub(super) fn toolbar_right(ui: &mut egui::Ui, compact: bool, actions: &mut Vec<Action>) {
    if compact {
        let save = crate::design::components::IconButton::new(IconId::Modeler, "Save as Model…");
        if save.show(ui).clicked() {
            actions.push(Action::Live(LiveEffect::SaveAsModel));
        }
    } else {
        let save = Button::new("Save as Model…")
            .kind(ButtonKind::Ghost)
            .icon(IconId::Modeler);
        if save.show(ui).clicked() {
            actions.push(Action::Live(LiveEffect::SaveAsModel));
        }
    }
    let refresh = crate::design::components::IconButton::new(IconId::Refresh, "Refresh");
    if refresh.show(ui).clicked() {
        actions.push(Action::Reload);
    }
}
