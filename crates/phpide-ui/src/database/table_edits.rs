//! Pending edits of a table's data tab (17.2), without any UI.
//!
//! The grid shows the page's rows followed by the new rows. A cell typed in
//! becomes text and the server converts it to the column's type (SQLite by
//! its affinity, MySQL by assignment, PostgreSQL through `$n::text::type`);
//! the old values for the concurrency check are the page's own. A cell of a
//! new row that was never set is left out of the INSERT, so it gets the
//! column's default.

use std::collections::{BTreeMap, BTreeSet};

use phpide_db::contracts::{ColumnUpdate, RowDelete, RowInsert, RowUpdate};
use phpide_db::edit::RowOp;
use phpide_db::grid::GridPage;
use phpide_db::Value;

/// A row of the grid: one of the page's, or a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum RowRef {
    Page(usize),
    New(usize),
}

/// A failure the server reported for a row (after Submit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowError {
    pub row: RowRef,
    pub message: String,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct TableEdits {
    /// Edited cells of page rows: row → column → new value.
    updates: BTreeMap<usize, BTreeMap<usize, Value>>,
    deleted: BTreeSet<usize>,
    /// New rows; `None` cells take the column's default.
    inserted: Vec<Vec<Option<Value>>>,
    pub error: Option<RowError>,
}

impl TableEdits {
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.deleted.is_empty() && self.inserted.is_empty()
    }

    /// Rows with a pending change.
    pub fn count(&self) -> usize {
        self.updates
            .keys()
            .filter(|row| !self.deleted.contains(row))
            .count()
            + self.deleted.len()
            + self.inserted.len()
    }

    pub fn new_rows(&self) -> usize {
        self.inserted.len()
    }

    pub fn clear(&mut self) {
        *self = TableEdits::default();
    }

    /// The grid row `row` (page rows first).
    pub fn row_ref(&self, page_rows: usize, row: usize) -> Option<RowRef> {
        if row < page_rows {
            Some(RowRef::Page(row))
        } else if row - page_rows < self.inserted.len() {
            Some(RowRef::New(row - page_rows))
        } else {
            None
        }
    }

    pub fn grid_row(&self, page_rows: usize, row: RowRef) -> usize {
        match row {
            RowRef::Page(row) => row,
            RowRef::New(index) => page_rows + index,
        }
    }

    /// The value shown in a cell: the pending one, else the page's.
    /// `None`: a new row's cell left to the default.
    pub fn value<'a>(
        &'a self,
        page: &'a GridPage,
        row: RowRef,
        column: usize,
    ) -> Option<&'a Value> {
        match row {
            RowRef::Page(row) => self
                .updates
                .get(&row)
                .and_then(|cells| cells.get(&column))
                .or_else(|| page.rows.get(row).and_then(|values| values.get(column))),
            RowRef::New(index) => self
                .inserted
                .get(index)
                .and_then(|cells| cells.get(column))
                .and_then(Option::as_ref),
        }
    }

    pub fn is_changed(&self, row: RowRef, column: usize) -> bool {
        match row {
            RowRef::Page(row) => self
                .updates
                .get(&row)
                .is_some_and(|cells| cells.contains_key(&column)),
            RowRef::New(index) => self
                .inserted
                .get(index)
                .and_then(|cells| cells.get(column))
                .is_some_and(Option::is_some),
        }
    }

    pub fn is_deleted(&self, row: RowRef) -> bool {
        matches!(row, RowRef::Page(row) if self.deleted.contains(&row))
    }

    pub fn has_error(&self, row: RowRef) -> bool {
        self.error.as_ref().is_some_and(|error| error.row == row)
    }

    /// Sets a cell. Back to the page's own value, the edit goes away.
    pub fn set(&mut self, page: &GridPage, row: RowRef, column: usize, value: Value) {
        self.error = None;
        match row {
            RowRef::Page(row) => {
                let original = page.rows.get(row).and_then(|values| values.get(column));
                let cells = self.updates.entry(row).or_default();
                if original.is_some_and(|original| same_value(original, &value)) {
                    cells.remove(&column);
                } else {
                    cells.insert(column, value);
                }
                if cells.is_empty() {
                    self.updates.remove(&row);
                }
            }
            RowRef::New(index) => {
                if let Some(cell) = self
                    .inserted
                    .get_mut(index)
                    .and_then(|cells| cells.get_mut(column))
                {
                    *cell = Some(value);
                }
            }
        }
    }

    /// A new row's cell back to the column's default.
    pub fn set_default(&mut self, row: RowRef, column: usize) {
        if let RowRef::New(index) = row {
            if let Some(cell) = self
                .inserted
                .get_mut(index)
                .and_then(|cells| cells.get_mut(column))
            {
                *cell = None;
            }
        }
    }

    /// A new, empty row (every cell at its default); its reference.
    pub fn add_row(&mut self, columns: usize) -> RowRef {
        self.error = None;
        self.inserted.push(vec![None; columns]);
        RowRef::New(self.inserted.len() - 1)
    }

    /// New rows with the values of `rows`, except the columns in `skip`
    /// (generated keys get a new value from the server).
    pub fn clone_rows(&mut self, page: &GridPage, rows: &[RowRef], skip: &[usize]) -> Vec<RowRef> {
        let columns = page.columns.len();
        let copies: Vec<Vec<Option<Value>>> = rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|column| {
                        if skip.contains(&column) {
                            None
                        } else {
                            self.value(page, *row, column).cloned()
                        }
                    })
                    .collect()
            })
            .collect();
        copies
            .into_iter()
            .map(|copy| {
                self.inserted.push(copy);
                RowRef::New(self.inserted.len() - 1)
            })
            .collect()
    }

    /// Marks page rows deleted; new rows are just dropped.
    pub fn delete_rows(&mut self, rows: &[RowRef]) {
        self.error = None;
        let mut new: Vec<usize> = Vec::new();
        for row in rows {
            match row {
                RowRef::Page(row) => {
                    self.deleted.insert(*row);
                }
                RowRef::New(index) => new.push(*index),
            }
        }
        new.sort_unstable();
        new.dedup();
        for index in new.into_iter().rev() {
            if index < self.inserted.len() {
                self.inserted.remove(index);
            }
        }
    }

    /// Drops the pending changes of `rows` (Revert Selected).
    pub fn revert_rows(&mut self, rows: &[RowRef]) {
        self.error = None;
        let mut new: Vec<usize> = Vec::new();
        for row in rows {
            match row {
                RowRef::Page(row) => {
                    self.updates.remove(row);
                    self.deleted.remove(row);
                }
                RowRef::New(index) => new.push(*index),
            }
        }
        new.sort_unstable();
        new.dedup();
        for index in new.into_iter().rev() {
            if index < self.inserted.len() {
                self.inserted.remove(index);
            }
        }
    }

    /// Pasted rows of text become new rows, the fields filling `columns` in
    /// order (display order, from the pasted position). A first row that
    /// repeats the column names is a header and is skipped; `NULL` and
    /// empty fields are NULL.
    pub fn paste(
        &mut self,
        page: &GridPage,
        columns: &[usize],
        mut rows: Vec<Vec<String>>,
    ) -> Vec<RowRef> {
        self.error = None;
        let header = rows.first().is_some_and(|first| {
            first.len() >= columns.len().min(2)
                && first.iter().zip(columns).all(|(field, column)| {
                    page.columns
                        .get(*column)
                        .is_some_and(|name| name.eq_ignore_ascii_case(field.trim()))
                })
        });
        if header {
            rows.remove(0);
        }
        let width = page.columns.len();
        rows.into_iter()
            .filter(|fields| fields.iter().any(|field| !field.is_empty()) || fields.len() > 1)
            .map(|fields| {
                let mut cells = vec![None; width];
                for (field, column) in fields.into_iter().zip(columns) {
                    if *column < width {
                        cells[*column] = Some(if field.is_empty() || field == "NULL" {
                            Value::Null
                        } else {
                            Value::Text(field)
                        });
                    }
                }
                self.inserted.push(cells);
                RowRef::New(self.inserted.len() - 1)
            })
            .collect()
    }

    /// The batch to send, and the row of each operation (to point at a
    /// failure). Deletes first, then updates, then inserts.
    pub fn ops(
        &self,
        page: &GridPage,
        schema: Option<&str>,
        table: &str,
        key: &[usize],
    ) -> (Vec<RowOp>, Vec<RowRef>) {
        let schema = schema.map(str::to_string);
        let name = |column: usize| page.columns.get(column).cloned().unwrap_or_default();
        let key_of = |row: usize| -> Vec<(String, Value)> {
            key.iter()
                .map(|column| {
                    let value = page
                        .rows
                        .get(row)
                        .and_then(|values| values.get(*column))
                        .cloned()
                        .unwrap_or(Value::Null);
                    (name(*column), value)
                })
                .collect()
        };
        let mut ops = Vec::new();
        let mut rows = Vec::new();
        for row in &self.deleted {
            ops.push(RowOp::Delete(RowDelete {
                schema: schema.clone(),
                table: table.to_string(),
                key: key_of(*row),
            }));
            rows.push(RowRef::Page(*row));
        }
        for (row, cells) in &self.updates {
            if self.deleted.contains(row) {
                continue;
            }
            let changes = cells
                .iter()
                .map(|(column, value)| ColumnUpdate {
                    column: name(*column),
                    old: page
                        .rows
                        .get(*row)
                        .and_then(|values| values.get(*column))
                        .cloned()
                        .unwrap_or(Value::Null),
                    new: value.clone(),
                })
                .collect();
            ops.push(RowOp::Update(RowUpdate {
                schema: schema.clone(),
                table: table.to_string(),
                key: key_of(*row),
                changes,
            }));
            rows.push(RowRef::Page(*row));
        }
        for (index, cells) in self.inserted.iter().enumerate() {
            let values = cells
                .iter()
                .enumerate()
                .filter_map(|(column, value)| value.clone().map(|value| (name(column), value)))
                .collect();
            ops.push(RowOp::Insert(RowInsert {
                schema: schema.clone(),
                table: table.to_string(),
                values,
            }));
            rows.push(RowRef::New(index));
        }
        (ops, rows)
    }
}

/// The same cell value, also when one side is the typed text of the other
/// (`42` typed over the integer 42 is no change).
fn same_value(original: &Value, typed: &Value) -> bool {
    match (original, typed) {
        (a, b) if a == b => true,
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::Bytes(_), _) | (_, Value::Bytes(_)) => false,
        (original, Value::Text(text)) => original.display() == *text,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phpide_db::DriverKind;

    fn page() -> GridPage {
        GridPage {
            columns: vec!["id".into(), "name".into(), "price".into()],
            rows: vec![
                vec![
                    Value::Int(1),
                    Value::Text("ana".into()),
                    Value::Decimal("1.50".into()),
                ],
                vec![Value::Int(2), Value::Null, Value::Decimal("2.00".into())],
            ],
            offset: 0,
            total: None,
        }
    }

    #[test]
    fn typing_the_same_value_is_no_change() {
        let page = page();
        let mut edits = TableEdits::default();
        edits.set(&page, RowRef::Page(0), 2, Value::Text("1.50".into()));
        assert!(edits.is_empty(), "same text as the decimal");
        edits.set(&page, RowRef::Page(0), 1, Value::Text("bia".into()));
        assert!(edits.is_changed(RowRef::Page(0), 1));
        assert_eq!(
            edits.value(&page, RowRef::Page(0), 1).unwrap().display(),
            "bia"
        );
        edits.set(&page, RowRef::Page(0), 1, Value::Text("ana".into()));
        assert!(edits.is_empty(), "typed back");
        // NULL and an empty text are different.
        edits.set(&page, RowRef::Page(1), 1, Value::Text(String::new()));
        assert_eq!(edits.count(), 1);
    }

    #[test]
    fn a_batch_deletes_updates_and_inserts_with_their_rows() {
        let page = page();
        let mut edits = TableEdits::default();
        edits.set(&page, RowRef::Page(0), 1, Value::Text("bia".into()));
        edits.delete_rows(&[RowRef::Page(1)]);
        let new = edits.add_row(3);
        edits.set(&page, new, 1, Value::Text("carla".into()));
        assert_eq!(edits.value(&page, new, 0), None, "default");
        let (ops, rows) = edits.ops(&page, Some("app"), "items", &[0]);
        assert_eq!(rows, vec![RowRef::Page(1), RowRef::Page(0), RowRef::New(0)]);
        let preview = phpide_db::edit::preview_ops(&ops, DriverKind::PostgreSql);
        assert_eq!(
            preview,
            "DELETE FROM \"app\".\"items\" WHERE \"id\" = 2;\n\
             UPDATE \"app\".\"items\" SET \"name\" = 'bia' WHERE \"id\" = 1 AND \"name\" = 'ana';\n\
             INSERT INTO \"app\".\"items\" (\"name\") VALUES ('carla');\n"
        );
        // An edit of a deleted row is not sent.
        edits.set(&page, RowRef::Page(1), 1, Value::Text("x".into()));
        assert_eq!(edits.ops(&page, None, "items", &[0]).0.len(), 3);
    }

    #[test]
    fn clone_delete_and_revert_new_rows() {
        let page = page();
        let mut edits = TableEdits::default();
        let copies = edits.clone_rows(&page, &[RowRef::Page(0), RowRef::Page(1)], &[0]);
        assert_eq!(copies, vec![RowRef::New(0), RowRef::New(1)]);
        assert_eq!(
            edits.value(&page, RowRef::New(0), 0),
            None,
            "key left to the server"
        );
        assert_eq!(
            edits.value(&page, RowRef::New(0), 1),
            Some(&Value::Text("ana".into()))
        );
        assert_eq!(edits.row_ref(2, 3), Some(RowRef::New(1)));
        assert_eq!(edits.row_ref(2, 4), None);
        edits.delete_rows(&[RowRef::New(0)]);
        assert_eq!(edits.new_rows(), 1);
        assert_eq!(
            edits.value(&page, RowRef::New(0), 1),
            Some(&Value::Null),
            "the second copy moved up"
        );
        edits.set(&page, RowRef::Page(0), 2, Value::Text("9".into()));
        edits.revert_rows(&[RowRef::Page(0), RowRef::New(0)]);
        assert!(edits.is_empty());
    }

    #[test]
    fn pasted_rows_skip_a_header_and_fill_columns_in_order() {
        let page = page();
        let mut edits = TableEdits::default();
        let rows = phpide_db::formats::parse_delimited("name\tprice\nzé\t3.5\nNULL\t\n");
        let added = edits.paste(&page, &[1, 2], rows);
        assert_eq!(added.len(), 2);
        assert_eq!(
            edits.value(&page, RowRef::New(0), 1),
            Some(&Value::Text("zé".into()))
        );
        assert_eq!(edits.value(&page, RowRef::New(1), 1), Some(&Value::Null));
        assert_eq!(edits.value(&page, RowRef::New(1), 2), Some(&Value::Null));
        assert_eq!(edits.value(&page, RowRef::New(0), 0), None, "id: default");
    }
}
