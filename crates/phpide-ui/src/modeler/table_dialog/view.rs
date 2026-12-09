//! View of the table dialog: draws the state and returns actions; no I/O
//! and no service (D33). The tab grids are in `grids.rs`.

use eframe::egui;

use super::grids;
use super::state::{Phase, Tab, TableDialog};
use super::update::Action;
use crate::design::components::{Button, ButtonKind, Dialog, TextInput};
use crate::design::tokens::space;

/// Draws the dialog as a modal; the actions of this frame.
pub(crate) fn show(dialog: &TableDialog, ctx: &egui::Context) -> Vec<Action> {
    let mut footer_actions = Vec::new();
    let response = Dialog::new("modeler-table-dialog", dialog.title())
        .width(940.0)
        .show(
            ctx,
            |ui| body(dialog, ui),
            |ui| footer(dialog, ui, &mut footer_actions),
        );
    let mut actions = response.inner;
    actions.extend(footer_actions);
    if response.dismissed {
        actions.push(Action::Cancel);
    }
    actions
}

/// The body inside any `ui` (the modal, or a test's panel).
pub(crate) fn body(dialog: &TableDialog, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    header(dialog, ui, &mut actions);
    ui.add_space(space::S5);
    tabs(dialog, ui, &mut actions);
    ui.add_space(space::S3);
    egui::ScrollArea::vertical()
        .id_salt("modeler-table-tab")
        .max_height(230.0)
        .auto_shrink([false, true])
        .show(ui, |ui| match dialog.tab {
            Tab::Columns => grids::columns(dialog, ui, &mut actions),
            Tab::Keys => grids::keys(dialog, ui, &mut actions),
            Tab::ForeignKeys => grids::foreign_keys(dialog, ui, &mut actions),
            Tab::Indexes => grids::indexes(dialog, ui, &mut actions),
            Tab::Checks => grids::checks(dialog, ui, &mut actions),
        });
    ui.add_space(space::S5);
    preview(dialog, ui);
    messages(dialog, ui);
    actions
}

fn header(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.label("Name");
        let mut name = dialog.table.name.clone();
        TextInput::new(&mut name)
            .id_salt("modeler-table-name")
            .label("Table name")
            .width(260.0)
            .show(ui);
        if name != dialog.table.name {
            actions.push(Action::SetName(name));
        }
        if dialog.dialect != phpide_schema::Dialect::Sqlite {
            ui.add_space(space::S6);
            ui.label("Comment");
            let current = dialog.table.comment.clone().unwrap_or_default();
            let mut comment = current.clone();
            TextInput::new(&mut comment)
                .id_salt("modeler-table-comment")
                .label("Table comment")
                .show(ui);
            if comment != current {
                actions.push(Action::SetComment(comment));
            }
        }
    });
}

fn tabs(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        for tab in Tab::ALL {
            let count = match tab {
                Tab::Columns => dialog.table.columns.len(),
                Tab::Keys => dialog
                    .table
                    .primary_key
                    .as_ref()
                    .map_or(0, |key| key.columns.len()),
                Tab::ForeignKeys => dialog.table.foreign_keys.len(),
                Tab::Indexes => dialog.table.indexes.len(),
                Tab::Checks => dialog.table.checks.len(),
            };
            let label = format!("{} ({count})", tab.label());
            let kind = if dialog.tab == tab {
                ButtonKind::Secondary
            } else {
                ButtonKind::Ghost
            };
            if Button::new(label).kind(kind).show(ui).clicked() {
                actions.push(Action::SetTab(tab));
            }
        }
    });
}

/// The DDL, always visible and current (D23).
fn preview(dialog: &TableDialog, ui: &mut egui::Ui) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    ui.label(egui::RichText::new("DDL preview").color(p.text_secondary));
    let text = if dialog.preview.is_empty() {
        "-- No changes".to_string()
    } else {
        dialog.preview.text()
    };
    egui::Frame::new()
        .fill(p.bg_inset)
        .stroke(egui::Stroke::new(1.0, p.border_subtle))
        .inner_margin(egui::Margin::same(space::S4 as i8))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("modeler-ddl-preview")
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let label = egui::Label::new(
                        egui::RichText::new(&text)
                            .font(theme.editor_font())
                            .color(p.text_primary),
                    )
                    .selectable(true);
                    let shown = ui.add(label);
                    ui.ctx().accesskit_node_builder(shown.id, |node| {
                        node.set_label("DDL preview".to_string())
                    });
                });
        });
}

fn messages(dialog: &TableDialog, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    for problem in &dialog.problems {
        ui.colored_label(p.warning, problem);
    }
    match &dialog.phase {
        Phase::Confirming => {
            ui.colored_label(
                p.warning,
                format!(
                    "{} commits each DDL statement on its own: if one fails, the ones before it stay. \
                     Execute anyway?",
                    dialog.dialect.label()
                ),
            );
        }
        Phase::Running => {
            ui.colored_label(p.text_secondary, "Running…");
        }
        Phase::Failed { statement, message } => {
            let at = statement
                .map(|n| format!("Statement {} failed: ", n + 1))
                .unwrap_or_default();
            ui.colored_label(p.error, format!("{at}{message}"));
        }
        Phase::Editing => {}
    }
    if dialog.read_only {
        ui.colored_label(
            p.warning,
            "The data source is read-only: the DDL can only be opened in a console.",
        );
    }
}

fn footer(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let (label, action) = match dialog.phase {
        _ if dialog.model.is_some() => ("Apply", Action::Execute),
        Phase::Confirming => ("Execute Anyway", Action::ConfirmExecute),
        _ => ("Execute", Action::Execute),
    };
    if Button::primary(label)
        .enabled(dialog.can_execute())
        .show(ui)
        .clicked()
    {
        actions.push(action);
    }
    if Button::new("Cancel").show(ui).clicked() {
        actions.push(Action::Cancel);
    }
    if dialog.model.is_some() {
        return;
    }
    let console = Button::new("Open in Console").kind(ButtonKind::Secondary);
    if console
        .enabled(!dialog.preview.is_empty())
        .show(ui)
        .clicked()
    {
        actions.push(Action::OpenInConsole);
    }
}
