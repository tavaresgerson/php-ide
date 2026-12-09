//! The Inspector's longer sections: a table with its columns, a
//! relationship, a many-to-many relation and an enum.

use eframe::egui;
use phpide_icons::IconId;
use phpide_schema::FkAction;

use super::super::inspect::Field;
use super::super::state::{Item, ModelTab};
use super::super::update::Action;
use super::fields::{committed, heading, label, multiline, swatch_row};
use super::inspector::title;
use crate::design::components::{
    menu_check_item, menu_item, menu_separator, Button, ButtonKind, IconButton, Select,
};
use crate::design::tokens::space;

/// Name and schema of a table.
fn names(
    ui: &mut egui::Ui,
    id: u32,
    found: &phpide_schema::dbmodel::ModelTable,
    actions: &mut Vec<Action>,
) {
    ui.horizontal(|ui| {
        label(ui, "Name");
        if let Some(name) = committed(
            ui,
            ("table-name", id),
            &found.table.name,
            "Table name",
            ui.available_width(),
        ) {
            actions.push(Action::Edit(Field::TableName { id, name }));
        }
    });
    ui.horizontal(|ui| {
        label(ui, "Schema");
        let schema = found.schema.clone().unwrap_or_default();
        if let Some(schema) = committed(
            ui,
            ("table-schema", id),
            &schema,
            "Schema",
            ui.available_width(),
        ) {
            actions.push(Action::Edit(Field::TableSchema { id, schema }));
        }
    });
}

/// Add Column and the table dialog.
fn table_buttons(ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        if Button::new("Add Column")
            .kind(ButtonKind::Ghost)
            .icon(IconId::Plus)
            .show(ui)
            .clicked()
        {
            actions.push(Action::AddColumn(id));
        }
        if Button::new("Edit Table…")
            .kind(ButtonKind::Secondary)
            .icon(IconId::Edit)
            .show(ui)
            .on_hover_text("Keys, indexes, checks and defaults, with the SQL")
            .clicked()
        {
            actions.push(Action::OpenTable(Some(id)));
        }
    });
}

/// Moving and removing a column (its menu).
fn column_moves(
    ui: &mut egui::Ui,
    (id, at, count): (u32, usize, usize),
    actions: &mut Vec<Action>,
) {
    if menu_item(ui, Some(IconId::ChevronUp), "Move Up", "", at > 0).clicked() {
        actions.push(Action::Edit(Field::MoveColumn {
            id,
            from: at,
            to: at - 1,
        }));
        ui.close();
    }
    if menu_item(
        ui,
        Some(IconId::ChevronDown),
        "Move Down",
        "",
        at + 1 < count,
    )
    .clicked()
    {
        actions.push(Action::Edit(Field::MoveColumn {
            id,
            from: at,
            to: at + 1,
        }));
        ui.close();
    }
    if menu_item(ui, Some(IconId::Trash), "Remove Column", "", true).clicked() {
        actions.push(Action::Edit(Field::RemoveColumn { id, at }));
        ui.close();
    }
}

pub(super) fn table(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(found) = tab.table(id) else {
        return;
    };
    title(ui, IconId::Table, &found.qualified(), "Table");
    names(ui, id, found, actions);
    heading(ui, "Color");
    if let Some(color) = swatch_row(ui, found.color.as_deref()) {
        actions.push(Action::Color(color));
    }
    heading(ui, "Columns");
    for at in 0..found.table.columns.len() {
        column_row(tab, ui, id, at, actions);
    }
    table_buttons(ui, id, actions);
    heading(ui, "Note");
    let note = found.table.comment.clone().unwrap_or_default();
    if let Some(text) = multiline(
        ui,
        ("table-note", id),
        &note,
        "What a row of this table is",
        actions,
    ) {
        actions.push(Action::Edit(Field::TableNote { id, text }));
    }
    relations_of(tab, ui, &found.qualified(), actions);
}

fn column_row(tab: &ModelTab, ui: &mut egui::Ui, id: u32, at: usize, actions: &mut Vec<Action>) {
    let Some(found) = tab.table(id) else {
        return;
    };
    let column = &found.table.columns[at];
    let p = crate::design::current(ui.ctx()).palette;
    let inherited = found.inherited.contains(&column.name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S2;
        let key = found.table.in_primary_key(&column.name);
        let tint = if key { p.warning } else { p.text_disabled };
        let toggle = IconButton::new(
            IconId::Key,
            if key {
                "In the primary key"
            } else {
                "Add to the primary key"
            },
        )
        .tint(tint)
        .size(24.0)
        .enabled(!inherited);
        if toggle.show(ui).clicked() {
            actions.push(Action::Edit(Field::ColumnKey { id, at }));
        }
        let type_width = 96.0;
        let name_width = (ui.available_width() - type_width - 32.0).max(60.0);
        if let Some(name) = committed(
            ui,
            ("column-name", id, at),
            &column.name,
            "Column name",
            name_width,
        ) {
            actions.push(Action::Edit(Field::ColumnName { id, at, name }));
        }
        if let Some(text) = committed(
            ui,
            ("column-type", id, at),
            &column.data_type,
            "Column type",
            type_width,
        ) {
            actions.push(Action::Edit(Field::ColumnType { id, at, text }));
        }
        column_menu(tab, ui, id, at, actions);
    });
}

fn column_menu(tab: &ModelTab, ui: &mut egui::Ui, id: u32, at: usize, actions: &mut Vec<Action>) {
    let Some(found) = tab.table(id) else {
        return;
    };
    let column = found.table.columns[at].clone();
    let count = found.table.columns.len();
    let unique = found.table.indexes.iter().any(|i| {
        i.unique && i.parts.len() == 1 && i.parts[0].column() == Some(column.name.as_str())
    });
    let response = IconButton::new(IconId::More, "Column options")
        .size(24.0)
        .show(ui);
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(220.0);
        if menu_check_item(ui, None, "Allows NULL", "", column.nullable).clicked() {
            actions.push(Action::Edit(Field::ColumnNullable {
                id,
                at,
                nullable: !column.nullable,
            }));
            ui.close();
        }
        if menu_check_item(ui, None, "Unique", "", unique).clicked() {
            actions.push(Action::Edit(Field::ColumnUnique { id, at }));
            ui.close();
        }
        menu_separator(ui);
        ui.horizontal(|ui| {
            ui.label("Default");
            if let Some(text) = committed(
                ui,
                ("column-default", id, at),
                column.default.as_deref().unwrap_or(""),
                "Default value",
                130.0,
            ) {
                actions.push(Action::Edit(Field::ColumnDefault { id, at, text }));
            }
        });
        menu_separator(ui);
        column_moves(ui, (id, at, count), actions);
    });
}

/// The relationships of a table, each a link to select it.
fn relations_of(tab: &ModelTab, ui: &mut egui::Ui, name: &str, actions: &mut Vec<Action>) {
    let lines: Vec<_> = tab
        .relations
        .iter()
        .filter(|l| l.relation.child == name || l.relation.parent == name)
        .collect();
    if lines.is_empty() {
        return;
    }
    heading(ui, "Relationships");
    for line in lines {
        let r = &line.relation;
        let text = if r.child == name {
            format!("{} → {}", r.child_columns.join(", "), r.parent)
        } else {
            format!(
                "{} ← {}.{}",
                r.parent_columns.join(", "),
                r.child,
                r.child_columns.join(", ")
            )
        };
        if ui.link(text).clicked() {
            actions.push(Action::Select {
                item: Some(line.item),
                additive: false,
            });
        }
    }
}

const ACTIONS: [&str; 5] = [
    "No action",
    "Restrict",
    "Cascade",
    "Set null",
    "Set default",
];

/// What a relationship joins, read only.
fn facts(ui: &mut egui::Ui, r: &phpide_schema::diagram::Relation) {
    let p = crate::design::current(ui.ctx()).palette;
    let kind = if r.one_to_one {
        "One to one"
    } else {
        "Many to one"
    };
    for (caption, value) in [
        (
            "From",
            format!("{}.{}", r.child, r.child_columns.join(", ")),
        ),
        (
            "To",
            format!("{}.{}", r.parent, r.parent_columns.join(", ")),
        ),
        ("Kind", kind.to_string()),
    ] {
        ui.horizontal(|ui| {
            label(ui, caption);
            ui.label(egui::RichText::new(value).color(p.text_primary));
        });
    }
}

/// ON DELETE and ON UPDATE of a foreign key.
fn key_actions(
    ui: &mut egui::Ui,
    id: u32,
    key: &phpide_schema::ForeignKey,
    actions: &mut Vec<Action>,
) {
    for (caption, current, delete) in [
        ("On delete", key.on_delete, true),
        ("On update", key.on_update, false),
    ] {
        ui.horizontal(|ui| {
            label(ui, caption);
            let mut at = FkAction::ALL
                .iter()
                .position(|a| *a == current)
                .unwrap_or(0);
            let before = at;
            Select::new(("fk-action", id, delete), &mut at, &ACTIONS)
                .width(ui.available_width())
                .show(ui);
            if at != before {
                let action = FkAction::ALL[at];
                actions.push(Action::Edit(if delete {
                    Field::OnDelete { id, action }
                } else {
                    Field::OnUpdate { id, action }
                }));
            }
        });
    }
}

pub(super) fn relation(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(line) = tab.relations.iter().find(|l| l.item == Item::Relation(id)) else {
        return;
    };
    let r = &line.relation;
    let Some(key) = tab.model().table(&r.child).and_then(|t| {
        t.table
            .foreign_keys
            .iter()
            .find(|k| k.columns == r.child_columns)
    }) else {
        return;
    };
    title(
        ui,
        IconId::RelationOneToMany,
        &format!("{} → {}", r.child, r.parent),
        "Relationship",
    );
    facts(ui, r);
    key_actions(ui, id, key, actions);
    ui.horizontal(|ui| {
        label(ui, "Name");
        let name = key.name.clone().unwrap_or_default();
        if let Some(name) = committed(
            ui,
            ("fk-name", id),
            &name,
            "Constraint name",
            ui.available_width(),
        ) {
            actions.push(Action::Edit(Field::RelationName { id, name }));
        }
    });
    heading(ui, "Color");
    let color = tab
        .model()
        .refs
        .iter()
        .find(|s| s.id == id)
        .and_then(|s| s.color.clone());
    if let Some(color) = swatch_row(ui, color.as_deref()) {
        actions.push(Action::Color(color));
    }
    ui.add_space(space::S4);
    if Button::new("Delete Relationship")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .clicked()
    {
        actions.push(Action::Delete);
    }
}

pub(super) fn many_to_many(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(found) = tab.model().many_to_many.iter().find(|m| m.id == id) else {
        return;
    };
    title(
        ui,
        IconId::RelationManyToMany,
        &format!("{} ↔ {}", found.left, found.right),
        "Many to many",
    );
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        egui::RichText::new("Written as <> in the model; the SQL gets a junction table for it.")
            .size(12.0)
            .color(p.text_secondary),
    );
    ui.add_space(space::S4);
    if Button::new("Delete Relationship")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .clicked()
    {
        actions.push(Action::Delete);
    }
}

pub(super) fn enumeration(tab: &ModelTab, ui: &mut egui::Ui, id: u32, actions: &mut Vec<Action>) {
    let Some(found) = tab.model().enums.iter().find(|e| e.id == id) else {
        return;
    };
    title(ui, IconId::Enum, &found.qualified(), "Enum");
    ui.horizontal(|ui| {
        label(ui, "Name");
        if let Some(name) = committed(
            ui,
            ("enum-name", id),
            &found.name,
            "Enum name",
            ui.available_width(),
        ) {
            actions.push(Action::Edit(Field::EnumName { id, name }));
        }
    });
    heading(ui, "Values, one per line");
    let text: Vec<&str> = found.values.iter().map(|v| v.name.as_str()).collect();
    if let Some(text) = multiline(ui, ("enum-values", id), &text.join("\n"), "active", actions) {
        actions.push(Action::Edit(Field::EnumValues { id, text }));
    }
    let users: Vec<String> = tab
        .model()
        .tables
        .iter()
        .flat_map(|t| {
            t.table
                .columns
                .iter()
                .filter(|c| found.is_type(&c.data_type))
                .map(move |c| format!("{}.{}", t.qualified(), c.name))
        })
        .collect();
    heading(ui, "Used by");
    let p = crate::design::current(ui.ctx()).palette;
    if users.is_empty() {
        ui.label(
            egui::RichText::new(format!(
                "No column yet: give a column the type {}.",
                found.name
            ))
            .size(12.0)
            .color(p.text_secondary),
        );
    }
    for user in users {
        ui.label(user);
    }
    ui.add_space(space::S4);
    if Button::new("Delete Enum")
        .kind(ButtonKind::Danger)
        .icon(IconId::Trash)
        .show(ui)
        .clicked()
    {
        actions.push(Action::Delete);
    }
}
