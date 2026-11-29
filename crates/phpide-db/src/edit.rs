//! Pending edits of table data and how they reach the server (17.2).
//!
//! A batch is a list of [`RowOp`]s: updates by key with the old values in
//! the condition (optimistic concurrency), inserts and deletes by key.
//! [`preview_ops`] writes the statements as SQL text; [`apply_ops`] runs the
//! batch in one transaction (or inside the session's open one) and, on a
//! failure, says which operation failed so the editor can point at it. An
//! update or delete that matches other than exactly one row is a conflict:
//! the row changed meanwhile, or the key is not unique.

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::{ColumnUpdate, DbSession, DriverKind, RowDelete, RowInsert, RowUpdate};
use crate::grid::{qualified, quote_ident, sql_literal};
use crate::value::Value;

/// One change to send.
#[derive(Debug, Clone, PartialEq)]
pub enum RowOp {
    Update(RowUpdate),
    Insert(RowInsert),
    Delete(RowDelete),
}

/// Which operation of a batch failed, and why.
#[derive(Debug, Clone)]
pub struct OpFailure {
    pub index: usize,
    pub error: IdeError,
    /// The batch was undone (the IDE opened the transaction); otherwise
    /// the session's own transaction still holds the earlier operations.
    pub rolled_back: bool,
}

impl std::fmt::Display for OpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

/// The batch as SQL text, one statement per line (the Submit preview).
pub fn preview_ops(ops: &[RowOp], kind: DriverKind) -> String {
    let mut out = String::new();
    for op in ops {
        out.push_str(&statement(op, kind));
        out.push_str(";\n");
    }
    out
}

fn condition(kind: DriverKind, column: &str, value: &Value) -> String {
    let column = quote_ident(kind, column);
    if value.is_null() {
        format!("{column} IS NULL")
    } else {
        format!("{column} = {}", sql_literal(kind, value))
    }
}

fn statement(op: &RowOp, kind: DriverKind) -> String {
    match op {
        RowOp::Update(row) => {
            let sets = row
                .changes
                .iter()
                .map(|change| {
                    format!(
                        "{} = {}",
                        quote_ident(kind, &change.column),
                        sql_literal(kind, &change.new)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let conditions = row
                .key
                .iter()
                .map(|(column, value)| condition(kind, column, value))
                .chain(
                    row.changes
                        .iter()
                        .map(|change| condition(kind, &change.column, &change.old)),
                )
                .collect::<Vec<_>>()
                .join(" AND ");
            format!(
                "UPDATE {} SET {sets} WHERE {conditions}",
                qualified(kind, row.schema.as_deref(), &row.table)
            )
        }
        RowOp::Insert(row) => {
            let table = qualified(kind, row.schema.as_deref(), &row.table);
            if row.values.is_empty() {
                return match kind {
                    DriverKind::MySql => format!("INSERT INTO {table} () VALUES ()"),
                    _ => format!("INSERT INTO {table} DEFAULT VALUES"),
                };
            }
            let columns = row
                .values
                .iter()
                .map(|(column, _)| quote_ident(kind, column))
                .collect::<Vec<_>>()
                .join(", ");
            let values = row
                .values
                .iter()
                .map(|(_, value)| sql_literal(kind, value))
                .collect::<Vec<_>>()
                .join(", ");
            format!("INSERT INTO {table} ({columns}) VALUES ({values})")
        }
        RowOp::Delete(row) => {
            let conditions = row
                .key
                .iter()
                .map(|(column, value)| condition(kind, column, value))
                .collect::<Vec<_>>()
                .join(" AND ");
            format!(
                "DELETE FROM {} WHERE {conditions}",
                qualified(kind, row.schema.as_deref(), &row.table)
            )
        }
    }
}

fn conflict(table: &str, affected: u64) -> IdeError {
    IdeError::new(
        Component::Db,
        "db.edit",
        ErrorKind::Other,
        format!("conflict in {table}: {affected} row(s) affected, expected exactly 1"),
        "the row changed in the database or the key is not unique; reload the grid before editing",
    )
}

fn run_op(session: &mut dyn DbSession, op: &RowOp) -> Result<(), IdeError> {
    match op {
        RowOp::Update(row) => match session.update_row(row)? {
            1 => Ok(()),
            affected => Err(conflict(&row.table, affected)),
        },
        RowOp::Delete(row) => match session.delete_row(row)? {
            1 => Ok(()),
            affected => Err(conflict(&row.table, affected)),
        },
        RowOp::Insert(row) => match session.insert_row(row)? {
            1 => Ok(()),
            affected => Err(IdeError::new(
                Component::Db,
                "db.edit",
                ErrorKind::Other,
                format!("insert into {}: {affected} row(s) inserted", row.table),
                "check the table's triggers and rules",
            )),
        },
    }
}

/// The error with `note` after the server's own text (`with_detail` alone
/// would replace it).
fn annotate(error: IdeError, note: String) -> IdeError {
    let detail = match error.detail.as_deref().map(str::trim) {
        Some(detail) if !detail.is_empty() => format!("{detail}\n{note}"),
        _ => note,
    };
    error.with_detail(detail)
}

/// Runs the batch in order. With no transaction open, the IDE opens one and
/// commits it at the end, or rolls everything back at the first failure;
/// inside the session's own transaction the operations stay in it. The
/// failure keeps the server's error as it came.
pub fn apply_ops(session: &mut dyn DbSession, ops: &[RowOp]) -> Result<usize, OpFailure> {
    let own = !session.in_transaction();
    let fail = |index: usize, error: IdeError, rolled_back: bool| OpFailure {
        index,
        error,
        rolled_back,
    };
    if own {
        session.begin().map_err(|error| fail(0, error, true))?;
    }
    for (index, op) in ops.iter().enumerate() {
        if let Err(error) = run_op(session, op) {
            if !own {
                return Err(fail(index, error, false));
            }
            let rolled_back = session.rollback().is_ok();
            return Err(fail(index, error, rolled_back));
        }
    }
    if own {
        if let Err(error) = session.commit() {
            let rolled_back = session.rollback().is_ok();
            return Err(fail(ops.len().saturating_sub(1), error, rolled_back));
        }
    }
    Ok(ops.len())
}

impl OpFailure {
    /// What happened to the batch, for the message under the error.
    pub fn outcome(&self) -> String {
        if self.rolled_back {
            format!(
                "Nothing was saved: the batch was rolled back at change {}.",
                self.index + 1
            )
        } else {
            format!(
                "Change {} failed in the open transaction; the earlier ones are still in it (Rollback discards them).",
                self.index + 1
            )
        }
    }
}

// --- Cell edits (the console-era API, on top of the batches) -------------

#[derive(Debug, Clone, PartialEq)]
pub struct CellChange {
    pub table: String,
    pub key: Vec<(String, Value)>,
    pub column: String,
    pub old: Value,
    pub new: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PendingChanges {
    pub changes: Vec<CellChange>,
}

impl PendingChanges {
    pub fn push(&mut self, change: CellChange) {
        if let Some(existing) = self.changes.iter_mut().find(|current| {
            current.table == change.table
                && current.key == change.key
                && current.column == change.column
        }) {
            existing.new = change.new;
        } else {
            self.changes.push(change);
        }
    }

    pub fn revert(&mut self, table: &str) {
        self.changes.retain(|change| change.table != table);
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn by_row(&self) -> Vec<RowUpdate> {
        let mut rows: Vec<RowUpdate> = Vec::new();
        for change in &self.changes {
            let column = ColumnUpdate {
                column: change.column.clone(),
                old: change.old.clone(),
                new: change.new.clone(),
            };
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row.table == change.table && row.key == change.key)
            {
                row.changes.push(column);
            } else {
                rows.push(RowUpdate {
                    schema: None,
                    table: change.table.clone(),
                    key: change.key.clone(),
                    changes: vec![column],
                });
            }
        }
        rows
    }

    fn ops(&self) -> Vec<RowOp> {
        self.by_row().into_iter().map(RowOp::Update).collect()
    }
}

pub fn preview_dml(changes: &PendingChanges, kind: DriverKind) -> String {
    preview_ops(&changes.ops(), kind)
}

pub fn apply(session: &mut dyn DbSession, changes: &PendingChanges) -> Result<usize, IdeError> {
    apply_ops(session, &changes.ops()).map_err(|failure| {
        let note = failure.outcome();
        annotate(failure.error, note)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(column: &str, old: Value, new: Value) -> CellChange {
        CellChange {
            table: "users".into(),
            key: vec![("id".into(), Value::Int(1))],
            column: column.into(),
            old,
            new,
        }
    }

    #[test]
    fn pending_preserves_original_old_and_previews_optimistic_condition() {
        let mut pending = PendingChanges::default();
        pending.push(change(
            "name",
            Value::Text("ana".into()),
            Value::Text("bia".into()),
        ));
        pending.push(change(
            "name",
            Value::Text("bia".into()),
            Value::Text("carla".into()),
        ));
        pending.push(change("age", Value::Null, Value::Int(2)));
        let rows = pending.by_row();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].changes.len(), 2);
        assert_eq!(rows[0].changes[0].old, Value::Text("ana".into()));
        let dml = preview_dml(&pending, DriverKind::Sqlite);
        assert!(
            dml.contains("\"id\" = 1 AND \"name\" = 'ana' AND \"age\" IS NULL"),
            "{dml}"
        );
        assert!(dml.contains("\"name\" = 'carla'"));
    }

    #[test]
    fn preview_quotes_mysql_identifiers_and_values() {
        let mut pending = PendingChanges::default();
        pending.push(change("n`ame", Value::Null, Value::Text("o'p".into())));
        let dml = preview_dml(&pending, DriverKind::MySql);
        assert!(dml.contains("`n``ame` = 'o''p'"), "{dml}");
        assert!(dml.contains("`n``ame` IS NULL"));
    }
}
