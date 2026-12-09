//! DDL per dialect (24.2), one generator per dialect behind [`DdlDialect`]
//! (Strategy). The generators only write text; running it is the caller's
//! job, with the rules of D23 (a transaction where DDL is transactional,
//! statement by statement and stopping at the first error elsewhere).

mod common;
mod mysql;
mod postgres;
mod sqlite;

use crate::diff::{diff_tables, Change};
use crate::model::{Dialect, Table};

pub use common::index_name;

/// The statements of one change, in order. Statements carry no `;`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Script {
    /// Run before the body and outside any transaction (SQLite's PRAGMAs).
    pub before: Vec<String>,
    pub body: Vec<String>,
    /// Run after the body, outside any transaction.
    pub after: Vec<String>,
    /// The body may run in one transaction (D23).
    pub transactional: bool,
    /// SQLite's rebuild switches foreign keys off in `before`; the executor
    /// restores the value it read before running the script.
    pub foreign_keys_off: bool,
    /// What the reader should know (a rebuild, an unsupported part).
    pub notes: Vec<String>,
}

impl Script {
    fn new(dialect: Dialect) -> Self {
        Script {
            transactional: dialect.transactional_ddl(),
            ..Script::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.body.is_empty() && self.after.is_empty()
    }

    /// Every statement in running order.
    pub fn statements(&self) -> impl Iterator<Item = &String> {
        self.before.iter().chain(&self.body).chain(&self.after)
    }

    /// The script as the preview shows it: notes as comments, one
    /// statement per paragraph, each ended by `;`.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for note in &self.notes {
            out.push_str(&format!("-- {note}\n"));
        }
        if !self.notes.is_empty() {
            out.push('\n');
        }
        let statements: Vec<String> = self.statements().map(|sql| format!("{sql};")).collect();
        out.push_str(&statements.join("\n\n"));
        if !statements.is_empty() {
            out.push('\n');
        }
        out
    }

    /// Appends another script (its notes and statements).
    pub fn extend(&mut self, other: Script) {
        self.before.extend(other.before);
        self.body.extend(other.body);
        self.after.extend(other.after);
        self.foreign_keys_off |= other.foreign_keys_off;
        self.notes.extend(other.notes);
    }
}

/// A dialect's DDL. `schema` qualifies names; `None` uses the session's
/// default schema.
pub trait DdlDialect: Sync {
    fn dialect(&self) -> Dialect;

    /// `CREATE TABLE` with its keys, checks, indexes and comments.
    fn create_table(&self, schema: Option<&str>, table: &Table) -> Script;

    /// `DROP TABLE`.
    fn drop_table(&self, schema: Option<&str>, table: &str) -> Script;

    /// The statements of `changes`, computed by [`diff_tables`] from `old`
    /// to `new`.
    fn alter_table(
        &self,
        schema: Option<&str>,
        old: &Table,
        new: &Table,
        changes: &[Change],
    ) -> Script;
}

/// The generator of `dialect`.
pub fn generator(dialect: Dialect) -> &'static dyn DdlDialect {
    match dialect {
        Dialect::Sqlite => &sqlite::Sqlite,
        Dialect::PostgreSql => &postgres::Postgres,
        Dialect::MySql => &mysql::MySql { mariadb: false },
        Dialect::MariaDb => &mysql::MySql { mariadb: true },
    }
}

/// The script that turns `old` into `new` (empty when nothing changed).
pub fn alter_script(
    dialect: Dialect,
    schema: Option<&str>,
    old: &Table,
    new: &Table,
    renames: &[(String, String)],
) -> Script {
    let changes = diff_tables(old, new, renames);
    if changes.is_empty() {
        return Script::new(dialect);
    }
    generator(dialect).alter_table(schema, old, new, &changes)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
