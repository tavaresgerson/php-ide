//! SQL as a language, without any driver: what the editor (highlighting,
//! structure, completion) and the database layer (consoles, scripts) must
//! agree on. No dependencies, so the editor can use it without pulling the
//! drivers in.

pub mod analysis;
pub mod catalog;
pub mod complete;
pub mod lexer;
pub mod params;
pub mod scope;
pub mod statements;

pub use statements::{caret_target, split_statements, statement_at, statement_ranges, CaretTarget};

/// The SQL dialect whose lexical rules apply (quotes, comments, delimiters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    /// Standard rules (SQLite, and files not bound to a data source).
    #[default]
    Standard,
    PostgreSql,
    MySql,
    /// Microsoft SQL Server (T-SQL): `[name]`, `N'…'`, `GO` between batches,
    /// `BEGIN … END` blocks.
    SqlServer,
    /// Oracle: `q'[…]'` strings, PL/SQL blocks ended by a `/` line.
    Oracle,
    /// ClickHouse: backslash escapes in strings.
    ClickHouse,
}

impl Dialect {
    /// `"name"`, or `` `name` `` in MySQL.
    pub fn quote_ident(self, name: &str) -> String {
        match self {
            Dialect::MySql => format!("`{}`", name.replace('`', "``")),
            Dialect::SqlServer => format!("[{}]", name.replace(']', "]]")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// The statement that makes `schema` the default one in a session, if
    /// the dialect has schemas to switch (SQLite's attached databases are
    /// named in each query instead).
    pub fn use_schema(self, schema: &str) -> Option<String> {
        match self {
            Dialect::PostgreSql if schema == "public" => {
                Some("SET search_path TO public".to_string())
            }
            Dialect::PostgreSql => Some(format!(
                "SET search_path TO {}, public",
                self.quote_ident(schema)
            )),
            Dialect::MySql | Dialect::ClickHouse => {
                Some(format!("USE {}", self.quote_ident(schema)))
            }
            Dialect::Oracle => Some(format!(
                "ALTER SESSION SET CURRENT_SCHEMA = {}",
                self.quote_ident(schema)
            )),
            // A SQL Server user's default schema cannot be switched in a
            // session: names are qualified instead, as in SQLite.
            Dialect::Standard | Dialect::SqlServer => None,
        }
    }
}
