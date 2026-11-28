//! SQL as a language, without any driver: what the editor (highlighting,
//! structure, completion) and the database layer (consoles, scripts) must
//! agree on. No dependencies, so the editor can use it without pulling the
//! drivers in.

pub mod statements;

pub use statements::{split_statements, statement_at, statement_ranges};

/// The SQL dialect whose lexical rules apply (quotes, comments, delimiters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    /// Standard rules (SQLite, and files not bound to a data source).
    #[default]
    Standard,
    PostgreSql,
    MySql,
}
