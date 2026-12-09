//! The smallest list of changes between two versions of a table (24.2).
//!
//! Column renames are given, not guessed: the table dialog knows them, and
//! the schema comparison (27.3) offers them to the user before asking for
//! the script. Differences of form only — case, spaces, quotes, `int` and
//! `integer` — are not changes.
//!
//! The changes come in the order they must run: the table is renamed first,
//! then what goes away (foreign keys before the indexes they may need),
//! then columns, then what is added (foreign keys last).

use crate::model::{Check, Column, ForeignKey, Index, IndexPart, PrimaryKey, Table};
use crate::sql;

/// One step from the old table to the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    RenameTable { from: String, to: String },
    DropForeignKey(ForeignKey),
    DropCheck(Check),
    DropIndex(Index),
    DropPrimaryKey(PrimaryKey),
    RenameColumn { from: String, to: String },
    DropColumn(Column),
    AddColumn(Column),
    AlterColumn(ColumnChange),
    AddPrimaryKey(PrimaryKey),
    AddIndex(Index),
    AddCheck(Check),
    AddForeignKey(ForeignKey),
    SetTableComment(Option<String>),
}

/// A column that exists on both sides (under its new name) and differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnChange {
    pub old: Column,
    pub new: Column,
}

impl ColumnChange {
    pub fn type_changed(&self) -> bool {
        !sql::same_type(&self.old.data_type, &self.new.data_type)
    }

    pub fn nullable_changed(&self) -> bool {
        self.old.nullable != self.new.nullable
    }

    pub fn default_changed(&self) -> bool {
        !same_optional(self.old.default.as_deref(), self.new.default.as_deref())
    }

    pub fn comment_changed(&self) -> bool {
        self.old.comment != self.new.comment
    }

    pub fn identity_changed(&self) -> bool {
        self.old.identity != self.new.identity
    }

    pub fn generated_changed(&self) -> bool {
        !same_optional(self.old.generated.as_deref(), self.new.generated.as_deref())
    }

    /// Whether anything but the comment changed.
    pub fn changes_definition(&self) -> bool {
        self.type_changed()
            || self.nullable_changed()
            || self.default_changed()
            || self.identity_changed()
            || self.generated_changed()
    }
}

fn same_optional(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => sql::same_expression(a, b),
        _ => false,
    }
}

/// The changes that turn `old` into `new`. `renames` pairs old column names
/// with new ones.
pub fn diff_tables(old: &Table, new: &Table, renames: &[(String, String)]) -> Vec<Change> {
    let renamed = rename_columns(old, renames);
    let mut changes = Vec::new();
    if old.name != new.name {
        changes.push(Change::RenameTable {
            from: old.name.clone(),
            to: new.name.clone(),
        });
    }
    let keys = matched(
        &renamed.foreign_keys,
        &new.foreign_keys,
        |k| k.name.as_deref(),
        same_foreign_key,
    );
    let checks = matched(
        &renamed.checks,
        &new.checks,
        |c| c.name.as_deref(),
        same_check,
    );
    let indexes = matched(
        &renamed.indexes,
        &new.indexes,
        |i| i.name.as_deref(),
        same_index,
    );
    let primary = !same_primary_key(renamed.primary_key.as_ref(), new.primary_key.as_ref());

    changes.extend(keys.removed.into_iter().map(Change::DropForeignKey));
    changes.extend(checks.removed.into_iter().map(Change::DropCheck));
    changes.extend(indexes.removed.into_iter().map(Change::DropIndex));
    if primary {
        changes.extend(old.primary_key.clone().map(Change::DropPrimaryKey));
    }
    column_changes(old, &renamed, new, renames, &mut changes);
    if primary {
        changes.extend(new.primary_key.clone().map(Change::AddPrimaryKey));
    }
    changes.extend(indexes.added.into_iter().map(Change::AddIndex));
    changes.extend(checks.added.into_iter().map(Change::AddCheck));
    changes.extend(keys.added.into_iter().map(Change::AddForeignKey));
    if old.comment != new.comment {
        changes.push(Change::SetTableComment(new.comment.clone()));
    }
    changes
}

fn column_changes(
    old: &Table,
    renamed: &Table,
    new: &Table,
    renames: &[(String, String)],
    changes: &mut Vec<Change>,
) {
    for (from, to) in renames {
        if from != to && old.column(from).is_some() && new.column(to).is_some() {
            changes.push(Change::RenameColumn {
                from: from.clone(),
                to: to.clone(),
            });
        }
    }
    for column in &renamed.columns {
        if new.column(&column.name).is_none() {
            changes.push(Change::DropColumn(column.clone()));
        }
    }
    for column in &new.columns {
        match renamed.column(&column.name) {
            None => changes.push(Change::AddColumn(column.clone())),
            Some(before) => {
                let change = ColumnChange {
                    old: before.clone(),
                    new: column.clone(),
                };
                if change.changes_definition() || change.comment_changed() {
                    changes.push(Change::AlterColumn(change));
                }
            }
        }
    }
}

/// `old` with the renamed columns under their new names, everywhere they
/// appear, so keys and indexes over them are not seen as changed.
pub fn rename_columns(old: &Table, renames: &[(String, String)]) -> Table {
    let new_name = |name: &String| -> String {
        renames
            .iter()
            .find(|(from, _)| from == name)
            .map(|(_, to)| to.clone())
            .unwrap_or_else(|| name.clone())
    };
    let mut table = old.clone();
    for column in &mut table.columns {
        column.name = new_name(&column.name);
    }
    if let Some(key) = &mut table.primary_key {
        key.columns = key.columns.iter().map(new_name).collect();
    }
    for key in &mut table.foreign_keys {
        key.columns = key.columns.iter().map(new_name).collect();
    }
    for index in &mut table.indexes {
        for part in &mut index.parts {
            if let IndexPart::Column(name) = part {
                *name = new_name(name);
            }
        }
    }
    table
}

struct Matched<T> {
    removed: Vec<T>,
    added: Vec<T>,
}

/// Pairs items by name when both sides name them, else by content; a named
/// pair whose content differs is dropped and added again.
fn matched<T: Clone>(
    old: &[T],
    new: &[T],
    name: impl Fn(&T) -> Option<&str>,
    same: impl Fn(&T, &T) -> bool,
) -> Matched<T> {
    let pairs = |item: &T, other: &T| match (name(item), name(other)) {
        (Some(a), Some(b)) => a == b && same(item, other),
        _ => same(item, other),
    };
    Matched {
        removed: old
            .iter()
            .filter(|item| !new.iter().any(|other| pairs(item, other)))
            .cloned()
            .collect(),
        added: new
            .iter()
            .filter(|item| !old.iter().any(|other| pairs(other, item)))
            .cloned()
            .collect(),
    }
}

fn same_names(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

pub(crate) fn same_foreign_key(a: &ForeignKey, b: &ForeignKey) -> bool {
    same_names(&a.columns, &b.columns)
        && a.referenced_table.eq_ignore_ascii_case(&b.referenced_table)
        && same_names(&a.referenced_columns, &b.referenced_columns)
        && a.referenced_schema == b.referenced_schema
        && a.on_delete == b.on_delete
        && a.on_update == b.on_update
}

pub(crate) fn same_check(a: &Check, b: &Check) -> bool {
    sql::same_expression(&a.expression, &b.expression)
}

pub(crate) fn same_index(a: &Index, b: &Index) -> bool {
    let parts = a.parts.len() == b.parts.len()
        && a.parts.iter().zip(&b.parts).all(|pair| match pair {
            (IndexPart::Column(x), IndexPart::Column(y)) => x.eq_ignore_ascii_case(y),
            (IndexPart::Expression(x), IndexPart::Expression(y)) => sql::same_expression(x, y),
            _ => false,
        });
    parts
        && a.unique == b.unique
        && a.constraint == b.constraint
        && same_optional(a.predicate.as_deref(), b.predicate.as_deref())
}

fn same_primary_key(a: Option<&PrimaryKey>, b: Option<&PrimaryKey>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let names = match (&a.name, &b.name) {
                (Some(x), Some(y)) => x == y,
                _ => true,
            };
            names && same_names(&a.columns, &b.columns)
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "diff_tests.rs"]
mod tests;
