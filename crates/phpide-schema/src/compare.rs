//! Comparison of two schemas and the migration script (27.2, 27.3).
//!
//! The source is the schema as it should be; the target is the one the
//! script changes. Each table is only in the source (created), only in the
//! target (dropped), or in both and different (altered, with the changes
//! of [`diff_tables`]). A column that is only in the target and another
//! only in the source with the same definition are offered as a rename.
//! The user picks the changes; the script is written for the picked ones.

use crate::ddl::{alter_script, generator, Script};
use crate::diff::{diff_tables, rename_columns, Change, ColumnChange};
use crate::model::{Dialect, Table};
use crate::sql;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    OnlySource,
    OnlyTarget,
    Different,
    Same,
}

/// One table of the comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct TableComparison {
    pub name: String,
    pub status: Status,
    pub source: Option<Table>,
    pub target: Option<Table>,
    /// Columns that look renamed, `(target name, source name)`.
    pub suggested_renames: Vec<(String, String)>,
}

impl TableComparison {
    /// The changes from target to source with the renames accepted.
    pub fn changes(&self, renames: &[(String, String)]) -> Vec<Change> {
        match (&self.target, &self.source) {
            (Some(target), Some(source)) => diff_tables(target, source, renames),
            _ => Vec::new(),
        }
    }
}

/// Every table of both sides, by name.
pub fn compare(source: &[Table], target: &[Table]) -> Vec<TableComparison> {
    let mut names: Vec<&str> = source
        .iter()
        .chain(target)
        .map(|t| t.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let find = |tables: &[Table]| tables.iter().find(|t| t.name == name).cloned();
            let (source, target) = (find(source), find(target));
            let (status, suggested_renames) = match (&source, &target) {
                (Some(_), None) => (Status::OnlySource, Vec::new()),
                (None, _) => (Status::OnlyTarget, Vec::new()),
                (Some(s), Some(t)) => {
                    let renames = suggest_renames(t, s);
                    let status = if diff_tables(t, s, &renames).is_empty() {
                        Status::Same
                    } else {
                        Status::Different
                    };
                    (status, renames)
                }
            };
            TableComparison {
                name: name.to_string(),
                status,
                source,
                target,
                suggested_renames,
            }
        })
        .collect()
}

/// Pairs a column only in the target with one only in the source when
/// their definitions match.
pub fn suggest_renames(target: &Table, source: &Table) -> Vec<(String, String)> {
    let gone: Vec<_> = target
        .columns
        .iter()
        .filter(|c| source.column(&c.name).is_none())
        .collect();
    let mut new: Vec<_> = source
        .columns
        .iter()
        .filter(|c| target.column(&c.name).is_none())
        .collect();
    let mut pairs = Vec::new();
    for old in gone {
        let same = |c: &&crate::model::Column| {
            let change = ColumnChange {
                old: old.clone(),
                new: (*c).clone(),
            };
            sql::same_type(&old.data_type, &c.data_type) && !change.changes_definition()
        };
        if let Some(at) = new.iter().position(same) {
            pairs.push((old.name.clone(), new.remove(at).name.clone()));
        }
    }
    pairs
}

/// `table` with `changes` applied (some of a diff's changes, not all).
pub fn apply_changes(table: &Table, changes: &[Change]) -> Table {
    let mut result = table.clone();
    for change in changes {
        match change {
            Change::RenameTable { to, .. } => result.name = to.clone(),
            Change::DropForeignKey(key) => result.foreign_keys.retain(|k| k != key),
            Change::DropCheck(check) => result.checks.retain(|c| c != check),
            Change::DropIndex(index) => result.indexes.retain(|i| i != index),
            Change::DropPrimaryKey(_) => result.primary_key = None,
            Change::RenameColumn { from, to } => {
                result = rename_columns(&result, &[(from.clone(), to.clone())])
            }
            Change::DropColumn(column) => result.columns.retain(|c| c.name != column.name),
            Change::AddColumn(column) => result.columns.push(column.clone()),
            Change::AlterColumn(change) => {
                if let Some(column) = result.column_mut(&change.new.name) {
                    *column = change.new.clone();
                }
            }
            Change::AddPrimaryKey(key) => result.primary_key = Some(key.clone()),
            Change::AddIndex(index) => result.indexes.push(index.clone()),
            Change::AddCheck(check) => result.checks.push(check.clone()),
            Change::AddForeignKey(key) => result.foreign_keys.push(key.clone()),
            Change::SetTableComment(comment) => result.comment = comment.clone(),
        }
    }
    result
}

/// What the user kept of one table's comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub name: String,
    /// The renames accepted (a subset of the suggested ones).
    pub renames: Vec<(String, String)>,
    /// For a table only on one side: create or drop it. For a different
    /// one: which of `changes(renames)` to run, by position.
    pub include: Vec<bool>,
}

/// The migration script of the picked changes, for the target's dialect,
/// in an order every server accepts: the changes to existing tables
/// without their new foreign keys (MySQL refuses to change a column a key
/// already points at), then the new tables (referenced before
/// referencing), then the new foreign keys of existing tables (their
/// targets may be new), then the drops (referencing before referenced).
pub fn migration(
    dialect: Dialect,
    schema: Option<&str>,
    tables: &[TableComparison],
    picked: &[Picked],
) -> Script {
    let pick = |name: &str| picked.iter().find(|p| p.name == name);
    let chosen =
        |cmp: &&TableComparison| pick(&cmp.name).is_some_and(|p| p.include.first() == Some(&true));
    let side = |status: Status| -> Vec<&Table> {
        tables
            .iter()
            .filter(|cmp| cmp.status == status)
            .filter(chosen)
            .filter_map(|cmp| {
                if status == Status::OnlySource {
                    cmp.source.as_ref()
                } else {
                    cmp.target.as_ref()
                }
            })
            .collect()
    };
    let altered: Vec<(&Table, Vec<Change>)> = tables
        .iter()
        .filter(|cmp| cmp.status == Status::Different)
        .filter_map(|cmp| Some((cmp.target.as_ref()?, kept_changes(cmp, pick(&cmp.name)?))))
        .collect();
    let mut script = Script {
        transactional: dialect.transactional_ddl(),
        ..Script::default()
    };
    let mut middle = Vec::new();
    for (target, kept) in &altered {
        let rest: Vec<Change> = kept
            .iter()
            .filter(|c| !matches!(c, Change::AddForeignKey(_)))
            .cloned()
            .collect();
        let first = apply_changes(target, &rest);
        script.extend(alter_script(
            dialect,
            schema,
            target,
            &first,
            &kept_renames(&rest),
        ));
        middle.push((first, apply_changes(target, kept)));
    }
    for table in in_dependency_order(&side(Status::OnlySource)) {
        script.extend(generator(dialect).create_table(schema, table));
    }
    for (first, wanted) in &middle {
        script.extend(alter_script(dialect, schema, first, wanted, &[]));
    }
    for table in in_dependency_order(&side(Status::OnlyTarget))
        .into_iter()
        .rev()
    {
        script.extend(generator(dialect).drop_table(schema, &table.name));
    }
    // Each SQLite rebuild brings the same PRAGMAs: once is enough.
    for list in [&mut script.before, &mut script.after, &mut script.notes] {
        let mut seen = std::collections::HashSet::new();
        list.retain(|item| seen.insert(item.clone()));
    }
    script
}

/// The changes of one table the user kept, in diff order.
fn kept_changes(cmp: &TableComparison, pick: &Picked) -> Vec<Change> {
    cmp.changes(&pick.renames)
        .into_iter()
        .enumerate()
        .filter(|(at, _)| pick.include.get(*at).copied().unwrap_or(false))
        .map(|(_, change)| change)
        .collect()
}

fn kept_renames(changes: &[Change]) -> Vec<(String, String)> {
    changes
        .iter()
        .filter_map(|change| match change {
            Change::RenameColumn { from, to } => Some((from.clone(), to.clone())),
            _ => None,
        })
        .collect()
}

/// Referenced tables before the tables that reference them (a cycle keeps
/// the given order).
fn in_dependency_order<'a>(tables: &[&'a Table]) -> Vec<&'a Table> {
    let mut ordered: Vec<&Table> = Vec::new();
    let mut left: Vec<&Table> = tables.to_vec();
    while !left.is_empty() {
        let ready = left.iter().position(|table| {
            table.foreign_keys.iter().all(|key| {
                key.referenced_table == table.name
                    || !left.iter().any(|other| other.name == key.referenced_table)
            })
        });
        ordered.push(left.remove(ready.unwrap_or(0)));
    }
    ordered
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
