//! Each change of the comparison in words, for the list the user picks
//! from, and whether it loses data.

use phpide_schema::{Change, ForeignKey, Index, IndexPart};

/// What a change does, in plain words.
pub(crate) fn describe(change: &Change) -> String {
    match change {
        Change::RenameTable { from, to } => format!("Rename table {from} to {to}"),
        Change::DropForeignKey(key) => format!("Drop foreign key {}", key_label(key)),
        Change::DropCheck(check) => format!(
            "Drop check {}",
            check.name.as_deref().unwrap_or(&check.expression)
        ),
        Change::DropIndex(index) => format!("Drop index {}", index_label(index)),
        Change::DropPrimaryKey(key) => format!("Drop primary key ({})", key.columns.join(", ")),
        Change::RenameColumn { from, to } => format!("Rename column {from} to {to}"),
        Change::DropColumn(column) => format!("Drop column {}", column.name),
        Change::AddColumn(column) => format!("Add column {} {}", column.name, column.data_type),
        Change::AlterColumn(change) => {
            let mut parts = Vec::new();
            if change.type_changed() {
                parts.push(format!(
                    "type {} to {}",
                    change.old.data_type, change.new.data_type
                ));
            }
            if change.nullable_changed() {
                parts.push(if change.new.nullable {
                    "allow NULL".into()
                } else {
                    "NOT NULL".into()
                });
            }
            if change.default_changed() {
                parts.push(match &change.new.default {
                    Some(default) => format!("default {default}"),
                    None => "no default".into(),
                });
            }
            if change.identity_changed() {
                parts.push(if change.new.identity.is_some() {
                    "auto increment".into()
                } else {
                    "no auto increment".into()
                });
            }
            if change.generated_changed() {
                parts.push("generated expression".into());
            }
            if change.comment_changed() {
                parts.push("comment".into());
            }
            format!("Change column {}: {}", change.new.name, parts.join(", "))
        }
        Change::AddPrimaryKey(key) => format!("Set primary key ({})", key.columns.join(", ")),
        Change::AddIndex(index) => format!(
            "Add {}index {}",
            if index.unique { "unique " } else { "" },
            index_label(index)
        ),
        Change::AddCheck(check) => format!(
            "Add check {}",
            check.name.as_deref().unwrap_or(&check.expression)
        ),
        Change::AddForeignKey(key) => format!("Add foreign key {}", key_label(key)),
        Change::SetTableComment(_) => "Change the table comment".into(),
    }
}

/// Drops of columns and type changes can lose data.
pub(crate) fn destructive(change: &Change) -> bool {
    match change {
        Change::DropColumn(_) => true,
        Change::AlterColumn(change) => change.type_changed(),
        _ => false,
    }
}

fn key_label(key: &ForeignKey) -> String {
    let target = format!("({}) to {}", key.columns.join(", "), key.referenced_table);
    match &key.name {
        Some(name) => format!("{name} {target}"),
        None => target,
    }
}

fn index_label(index: &Index) -> String {
    let parts: Vec<String> = index
        .parts
        .iter()
        .map(|part| match part {
            IndexPart::Column(name) => name.clone(),
            IndexPart::Expression(text) => format!("({text})"),
        })
        .collect();
    match &index.name {
        Some(name) => format!("{name} ({})", parts.join(", ")),
        None => format!("({})", parts.join(", ")),
    }
}
