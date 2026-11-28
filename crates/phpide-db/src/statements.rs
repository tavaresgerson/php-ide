//! The statement splitter of `phpide-sql` (the one the editor uses too),
//! keyed by driver.

use std::ops::Range;

use crate::contracts::DriverKind;

/// Byte ranges of each statement in `sql`, without the terminator.
pub fn statement_ranges(sql: &str, kind: DriverKind) -> Vec<Range<usize>> {
    phpide_sql::statement_ranges(sql, kind.dialect())
}

/// The statements of `sql`, as text.
pub fn split_statements(sql: &str, kind: DriverKind) -> Vec<String> {
    phpide_sql::split_statements(sql, kind.dialect())
}

/// The statement under (or right before) byte offset `caret`.
pub fn statement_at(sql: &str, kind: DriverKind, caret: usize) -> Option<Range<usize>> {
    phpide_sql::statement_at(sql, kind.dialect(), caret)
}
