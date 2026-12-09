//! The editable lists of the dialog's tabs: one row per column, key,
//! index or check. Each cell compares what was typed with the state and
//! turns a difference into an action.

use eframe::egui;
use phpide_schema::FkAction;

use super::state::TableDialog;
use super::update::{join_parts, Action, CheckEdit, ColumnEdit, ForeignKeyEdit, IndexEdit};
use crate::design::components::{Button, ButtonKind, IconButton, Select, TextInput};
use phpide_icons::IconId;

/// A text cell; `Some(text)` when it changed. The field is drawn in a
/// scope of its own: it allocates twice, which a grid would read as two
/// cells.
fn text_cell(
    ui: &mut egui::Ui,
    id: (&str, usize),
    label: String,
    value: &str,
    width: f32,
) -> Option<String> {
    let mut text = value.to_string();
    ui.horizontal(|ui| {
        TextInput::new(&mut text)
            .id_salt(id)
            .label(label)
            .width(width)
            .show(ui);
    });
    (text != value).then_some(text)
}

/// A check box without text, named for assistive technology.
fn check_cell(ui: &mut egui::Ui, label: String, value: bool, enabled: bool) -> Option<bool> {
    let mut checked = value;
    let shown = ui.add_enabled(enabled, egui::Checkbox::without_text(&mut checked));
    ui.ctx()
        .accesskit_node_builder(shown.id, |node| node.set_label(label));
    (checked != value).then_some(checked)
}

fn remove_button(ui: &mut egui::Ui, label: String) -> bool {
    IconButton::new(IconId::Trash, label).show(ui).clicked()
}

fn add_button(ui: &mut egui::Ui, label: &str) -> bool {
    Button::new(label)
        .kind(ButtonKind::Ghost)
        .icon(IconId::Plus)
        .show(ui)
        .clicked()
}

fn header(ui: &mut egui::Ui, titles: &[&str]) {
    let muted = crate::design::current(ui.ctx()).palette.text_muted;
    for title in titles {
        ui.label(egui::RichText::new(*title).color(muted));
    }
    ui.end_row();
}

pub(super) fn columns(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let comments = dialog.dialect != phpide_schema::Dialect::Sqlite;
    if add_button(ui, "Add Column") {
        actions.push(Action::AddColumn);
    }
    egui::Grid::new("modeler-columns")
        .num_columns(8)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            let comment = if comments { "Comment" } else { "" };
            header(
                ui,
                &[
                    "Name", "Type", "Not null", "Auto", "Default", comment, "Key", "",
                ],
            );
            for (at, column) in dialog.table.columns.iter().enumerate() {
                let name = &column.name;
                let mut edit = |change: Option<ColumnEdit>| {
                    actions.extend(change.map(|c| Action::Column(at, c)))
                };
                edit(
                    text_cell(
                        ui,
                        ("col-name", at),
                        format!("Column {} name", at + 1),
                        name,
                        150.0,
                    )
                    .map(ColumnEdit::Name),
                );
                edit(
                    text_cell(
                        ui,
                        ("col-type", at),
                        format!("Type of {name}"),
                        &column.data_type,
                        140.0,
                    )
                    .map(ColumnEdit::Type),
                );
                edit(
                    check_cell(ui, format!("{name} not null"), !column.nullable, true)
                        .map(ColumnEdit::NotNull),
                );
                edit(
                    check_cell(
                        ui,
                        format!("{name} auto increment"),
                        column.identity.is_some(),
                        true,
                    )
                    .map(ColumnEdit::AutoIncrement),
                );
                let default = column.default.clone().unwrap_or_default();
                edit(
                    text_cell(
                        ui,
                        ("col-default", at),
                        format!("Default of {name}"),
                        &default,
                        130.0,
                    )
                    .map(ColumnEdit::Default),
                );
                let comment = column.comment.clone().unwrap_or_default();
                if comments {
                    edit(
                        text_cell(
                            ui,
                            ("col-comment", at),
                            format!("Comment of {name}"),
                            &comment,
                            150.0,
                        )
                        .map(ColumnEdit::Comment),
                    );
                } else {
                    ui.label("");
                }
                let in_key = dialog.table.in_primary_key(name);
                if check_cell(ui, format!("{name} in primary key"), in_key, true).is_some() {
                    actions.push(Action::TogglePrimary(name.clone()));
                }
                if remove_button(ui, format!("Remove column {name}")) {
                    actions.push(Action::RemoveColumn(at));
                }
                ui.end_row();
            }
        });
}

pub(super) fn keys(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let key = dialog.table.primary_key.as_ref();
    let names = key
        .map(|key| key.columns.join(", "))
        .unwrap_or_else(|| "none".into());
    ui.label(format!("Primary key: {names}"));
    egui::Grid::new("modeler-keys")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            header(ui, &["Column", "In primary key"]);
            for column in &dialog.table.columns {
                ui.label(&column.name);
                let in_key = dialog.table.in_primary_key(&column.name);
                if check_cell(ui, format!("{} in primary key", column.name), in_key, true).is_some()
                {
                    actions.push(Action::TogglePrimary(column.name.clone()));
                }
                ui.end_row();
            }
        });
}

/// `NO ACTION`, … for the action selects.
const ACTIONS: [&str; 5] = [
    "NO ACTION",
    "RESTRICT",
    "CASCADE",
    "SET NULL",
    "SET DEFAULT",
];

fn action_cell(ui: &mut egui::Ui, id: (&str, usize), value: FkAction) -> Option<FkAction> {
    let mut selected = FkAction::ALL
        .iter()
        .position(|action| *action == value)
        .unwrap_or(0);
    ui.horizontal(|ui| {
        Select::new(id, &mut selected, &ACTIONS)
            .width(120.0)
            .show(ui)
    });
    let chosen = FkAction::ALL[selected.min(FkAction::ALL.len() - 1)];
    (chosen != value).then_some(chosen)
}

pub(super) fn foreign_keys(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if add_button(ui, "Add Foreign Key") {
        actions.push(Action::AddForeignKey);
    }
    egui::Grid::new("modeler-foreign-keys")
        .num_columns(7)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            header(
                ui,
                &[
                    "Name",
                    "Columns",
                    "Table",
                    "Columns there",
                    "On delete",
                    "On update",
                    "",
                ],
            );
            for (at, key) in dialog.table.foreign_keys.iter().enumerate() {
                let n = at + 1;
                let mut edit = |change: Option<ForeignKeyEdit>| {
                    actions.extend(change.map(|c| Action::ForeignKey(at, c)))
                };
                let name = key.name.clone().unwrap_or_default();
                edit(
                    text_cell(
                        ui,
                        ("fk-name", at),
                        format!("Foreign key {n} name"),
                        &name,
                        150.0,
                    )
                    .map(ForeignKeyEdit::Name),
                );
                let columns = key.columns.join(", ");
                edit(
                    text_cell(
                        ui,
                        ("fk-columns", at),
                        format!("Foreign key {n} columns"),
                        &columns,
                        130.0,
                    )
                    .map(ForeignKeyEdit::Columns),
                );
                edit(table_cell(dialog, ui, at, &key.referenced_table).map(ForeignKeyEdit::Table));
                let there = key.referenced_columns.join(", ");
                edit(
                    text_cell(
                        ui,
                        ("fk-ref", at),
                        format!("Foreign key {n} referenced columns"),
                        &there,
                        120.0,
                    )
                    .map(ForeignKeyEdit::ReferencedColumns),
                );
                edit(
                    action_cell(ui, ("fk-delete", at), key.on_delete).map(ForeignKeyEdit::OnDelete),
                );
                edit(
                    action_cell(ui, ("fk-update", at), key.on_update).map(ForeignKeyEdit::OnUpdate),
                );
                if remove_button(ui, format!("Remove foreign key {n}")) {
                    actions.push(Action::RemoveForeignKey(at));
                }
                ui.end_row();
            }
        });
}

/// The referenced table: one of the schema's (the table itself included).
fn table_cell(dialog: &TableDialog, ui: &mut egui::Ui, at: usize, value: &str) -> Option<String> {
    let mut names: Vec<&str> = dialog.tables.iter().map(String::as_str).collect();
    if !names.contains(&dialog.table.name.as_str()) {
        names.push(&dialog.table.name);
    }
    // The first option reads "(choose)" so the control always has a name.
    let mut options = vec!["(choose)"];
    options.extend(names);
    let mut selected = options
        .iter()
        .skip(1)
        .position(|name| *name == value)
        .map_or(0, |n| n + 1);
    ui.horizontal(|ui| {
        Select::new(("fk-table", at), &mut selected, &options)
            .width(150.0)
            .show(ui)
    });
    let chosen = if selected == 0 {
        ""
    } else {
        options.get(selected).copied().unwrap_or_default()
    };
    (chosen != value).then(|| chosen.to_string())
}

pub(super) fn indexes(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let partial = dialog.dialect != phpide_schema::Dialect::MySql
        && dialog.dialect != phpide_schema::Dialect::MariaDb;
    if add_button(ui, "Add Index") {
        actions.push(Action::AddIndex);
    }
    egui::Grid::new("modeler-indexes")
        .num_columns(5)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            header(
                ui,
                &["Name", "Columns or expressions", "Unique", "Where", ""],
            );
            for (at, index) in dialog.table.indexes.iter().enumerate() {
                let n = at + 1;
                let mut edit = |change: Option<IndexEdit>| {
                    actions.extend(change.map(|c| Action::Index(at, c)))
                };
                let name = index.name.clone().unwrap_or_default();
                edit(
                    text_cell(ui, ("ix-name", at), format!("Index {n} name"), &name, 180.0)
                        .map(IndexEdit::Name),
                );
                let parts = join_parts(&index.parts);
                edit(
                    text_cell(
                        ui,
                        ("ix-parts", at),
                        format!("Index {n} columns"),
                        &parts,
                        220.0,
                    )
                    .map(IndexEdit::Parts),
                );
                edit(
                    check_cell(ui, format!("Index {n} unique"), index.unique, true)
                        .map(IndexEdit::Unique),
                );
                let predicate = index.predicate.clone().unwrap_or_default();
                if partial {
                    edit(
                        text_cell(
                            ui,
                            ("ix-where", at),
                            format!("Index {n} condition"),
                            &predicate,
                            200.0,
                        )
                        .map(IndexEdit::Predicate),
                    );
                } else {
                    ui.label("");
                }
                if remove_button(ui, format!("Remove index {n}")) {
                    actions.push(Action::RemoveIndex(at));
                }
                ui.end_row();
            }
        });
}

pub(super) fn checks(dialog: &TableDialog, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    if add_button(ui, "Add Check") {
        actions.push(Action::AddCheck);
    }
    egui::Grid::new("modeler-checks")
        .num_columns(3)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            header(ui, &["Name", "Condition", ""]);
            for (at, check) in dialog.table.checks.iter().enumerate() {
                let n = at + 1;
                let mut edit = |change: Option<CheckEdit>| {
                    actions.extend(change.map(|c| Action::Check(at, c)))
                };
                let name = check.name.clone().unwrap_or_default();
                edit(
                    text_cell(ui, ("ck-name", at), format!("Check {n} name"), &name, 180.0)
                        .map(CheckEdit::Name),
                );
                edit(
                    text_cell(
                        ui,
                        ("ck-expr", at),
                        format!("Check {n} condition"),
                        &check.expression,
                        420.0,
                    )
                    .map(CheckEdit::Expression),
                );
                if remove_button(ui, format!("Remove check {n}")) {
                    actions.push(Action::RemoveCheck(at));
                }
                ui.end_row();
            }
        });
}
