//! The menus of a model tab's toolbar: Export ▸ (40.2) and Database ▸
//! (41.1, 41.2).

use eframe::egui;
use phpide_icons::IconId;
use phpide_schema::Dialect;

use super::super::state::ModelTab;
use super::super::update::{Action, ExportKind};
use crate::design::components::{menu_item, menu_separator, menu_submenu};

/// A menu row that sends `action` and closes the menu.
fn pick(ui: &mut egui::Ui, actions: &mut Vec<Action>, icon: IconId, label: &str, action: Action) {
    if menu_item(ui, Some(icon), label, "", true).clicked() {
        actions.push(action);
        ui.close();
    }
}

/// Export ▸: files next to the model, and copies.
pub(super) fn export_menu(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.menu_button("Export", |ui| {
        ui.set_min_width(240.0);
        sql_rows(tab, ui, actions);
        menu_separator(ui);
        let png = |transparent| Action::Export(ExportKind::Png { transparent });
        pick(ui, actions, IconId::FileImage, "PNG Image", png(false));
        pick(
            ui,
            actions,
            IconId::FileImage,
            "PNG Image, Transparent",
            png(true),
        );
        let svg = Action::Export(ExportKind::Svg);
        pick(ui, actions, IconId::FileSvg, "SVG Image", svg);
        menu_separator(ui);
        let html = Action::Export(ExportKind::Html);
        pick(ui, actions, IconId::Book, "Documentation (HTML)", html);
        let markdown = Action::Export(ExportKind::Markdown);
        let label = "Documentation (Markdown)";
        pick(ui, actions, IconId::FileMarkdown, label, markdown);
    });
}

/// SQL File ▸, Copy SQL ▸ (the model's dialect first) and Copy as DBML.
fn sql_rows(tab: &ModelTab, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let own = tab.model().dialect;
    let mut dialects = vec![own];
    dialects.extend(Dialect::ALL.into_iter().filter(|d| *d != own));
    let name = |d: Dialect| {
        if d == own {
            format!("{} (the model's)", d.label())
        } else {
            d.label().to_string()
        }
    };
    menu_submenu(ui, Some(IconId::FileSql), "SQL File", true, |ui| {
        for &d in &dialects {
            let action = Action::Export(ExportKind::Sql(d));
            pick(ui, actions, IconId::FileSql, &name(d), action);
        }
    });
    menu_submenu(ui, Some(IconId::Copy), "Copy SQL", true, |ui| {
        for &d in &dialects {
            let action = Action::CopySql((d != own).then_some(d));
            pick(ui, actions, IconId::FileSql, &name(d), action);
        }
    });
    pick(ui, actions, IconId::Copy, "Copy as DBML", Action::CopyDbml);
}

/// Database ▸: the model written into a schema, or the two compared and
/// brought together.
pub(super) fn database_menu(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.menu_button("Database", |ui| {
        ui.set_min_width(240.0);
        let create = Action::OpenSync { creating: true };
        pick(
            ui,
            actions,
            IconId::DatabaseExport,
            "Create in Database…",
            create,
        );
        let sync = Action::OpenSync { creating: false };
        let label = "Synchronize with Database…";
        pick(ui, actions, IconId::Refresh, label, sync);
    });
}
