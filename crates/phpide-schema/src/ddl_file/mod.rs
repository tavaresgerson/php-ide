//! Tables read from a DDL file (27.1): `CREATE TABLE`, `CREATE INDEX`,
//! `ALTER TABLE … ADD CONSTRAINT` and `ALTER COLUMN … ADD GENERATED`
//! (how `pg_dump` writes keys and identities), `COMMENT ON` — enough for
//! the files `pg_dump --schema-only`, `mysqldump --no-data`, SQLite's
//! `.schema` and the modeler itself write. Everything else is skipped and
//! counted. The tables come out normalized like the ones read from a
//! server, so the comparison sees the same differences either way.

mod table;
mod tokens;

use table::{constraint, elements, parts, unquote, Cursor};
use tokens::{join, statements, Tok};

use crate::model::{Dialect, Identity, Index, Table};
use crate::sql;

/// What a DDL file holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DdlFile {
    pub tables: Vec<Table>,
    /// `CREATE TYPE name AS ENUM (…)`: the name and the values.
    pub enums: Vec<(String, Vec<String>)>,
    /// Statements that are not about tables (views, functions, data…).
    pub skipped: usize,
}

/// Reads the tables of a DDL file written for `dialect`.
pub fn parse(text: &str, dialect: Dialect) -> DdlFile {
    let mut file = DdlFile::default();
    for statement in statements(text) {
        let mut cursor = Cursor::new(&statement);
        let understood = if cursor.eat(&["CREATE", "TYPE"]) {
            enum_type(&mut file.enums, &mut cursor)
        } else if cursor.eat(&["CREATE"]) {
            create(&mut file.tables, &mut cursor)
        } else if cursor.eat(&["ALTER", "TABLE"]) {
            alter(&mut file.tables, &mut cursor)
        } else if cursor.eat(&["COMMENT", "ON"]) {
            comment(&mut file.tables, &mut cursor)
        } else {
            false
        };
        if !understood {
            file.skipped += 1;
        }
    }
    for table in &mut file.tables {
        normalize(table, dialect);
    }
    file
}

fn create(tables: &mut Vec<Table>, cursor: &mut Cursor) -> bool {
    cursor.eat(&["OR", "REPLACE"]);
    let _ = cursor.eat(&["TEMPORARY"]) || cursor.eat(&["TEMP"]) || cursor.eat(&["UNLOGGED"]);
    if cursor.eat(&["TABLE"]) {
        cursor.eat(&["IF", "NOT", "EXISTS"]);
        let Some(name) = cursor.name() else {
            return false;
        };
        let Some(body) = cursor.group() else {
            return false;
        };
        let mut table = Table::named(name);
        elements(&mut table, body);
        table_options(&mut table, cursor.rest());
        tables.retain(|other| other.name != table.name);
        tables.push(table);
        return true;
    }
    let unique = cursor.eat(&["UNIQUE"]);
    if !cursor.eat(&["INDEX"]) {
        return false;
    }
    cursor.eat(&["CONCURRENTLY"]);
    cursor.eat(&["IF", "NOT", "EXISTS"]);
    let name = cursor.name();
    if !cursor.eat(&["ON"]) {
        return false;
    }
    cursor.eat(&["ONLY"]);
    let table_name = cursor.name().unwrap_or_default();
    if cursor.eat(&["USING"]) {
        cursor.next();
    }
    let index_parts = parts(cursor.group().unwrap_or_default());
    let predicate = cursor
        .eat(&["WHERE"])
        .then(|| sql::strip_outer_parens(&join(cursor.rest())).to_string());
    let Some(table) = tables.iter_mut().find(|t| t.name == table_name) else {
        return false;
    };
    table.indexes.push(Index {
        name,
        parts: index_parts,
        unique,
        constraint: false,
        predicate,
    });
    true
}

/// `CREATE TYPE [schema.]name AS ENUM ('a', 'b')` (PostgreSQL).
fn enum_type(enums: &mut Vec<(String, Vec<String>)>, cursor: &mut Cursor) -> bool {
    let Some(name) = cursor.name() else {
        return false;
    };
    if !cursor.eat(&["AS", "ENUM"]) {
        return false;
    }
    let values = tokens::split_list(cursor.group().unwrap_or_default())
        .iter()
        .map(|value| unquote(&join(value)))
        .collect();
    enums.retain(|(other, _)| *other != name);
    enums.push((name, values));
    true
}

/// MySQL's `COMMENT='…'` after the column list.
fn table_options(table: &mut Table, rest: &[Tok]) {
    let mut cursor = Cursor::new(rest);
    while let Some(token) = cursor.next() {
        if token.is("COMMENT") {
            if cursor.peek() == Some(&Tok::Sym('=')) {
                cursor.next();
            }
            table.comment = cursor.next().map(|t| unquote(&t.raw()));
        }
    }
}

/// `ALTER TABLE [ONLY] t ADD [CONSTRAINT n] …` and the identity of a
/// column; other changes are not part of a schema file.
fn alter(tables: &mut [Table], cursor: &mut Cursor) -> bool {
    cursor.eat(&["IF", "EXISTS"]);
    cursor.eat(&["ONLY"]);
    let Some(name) = cursor.name() else {
        return false;
    };
    let Some(table) = tables.iter_mut().find(|t| t.name == name) else {
        return false;
    };
    if cursor.eat(&["ADD"]) {
        let constraint_name = if cursor.eat(&["CONSTRAINT"]) {
            cursor.name()
        } else {
            None
        };
        return constraint(table, cursor, constraint_name);
    }
    if cursor.eat(&["ALTER", "COLUMN"]) || cursor.eat(&["ALTER"]) {
        let column = cursor.name().unwrap_or_default();
        let identity = if cursor.eat(&["ADD", "GENERATED", "ALWAYS"]) {
            Some(Identity::Always)
        } else if cursor.eat(&["ADD", "GENERATED", "BY", "DEFAULT"])
            || (cursor.eat(&["SET", "DEFAULT"]) && join(cursor.rest()).starts_with("nextval"))
        {
            Some(Identity::ByDefault)
        } else {
            None
        };
        if let (Some(identity), Some(column)) = (identity, table.column_mut(&column)) {
            column.identity = Some(identity);
            return true;
        }
    }
    false
}

/// `COMMENT ON TABLE t IS '…'` and `COMMENT ON COLUMN t.c IS '…'`.
fn comment(tables: &mut [Table], cursor: &mut Cursor) -> bool {
    let on_table = cursor.eat(&["TABLE"]);
    if !on_table && !cursor.eat(&["COLUMN"]) {
        return false;
    }
    let mut path = vec![cursor
        .next()
        .and_then(Tok::name)
        .unwrap_or_default()
        .to_string()];
    while cursor.peek() == Some(&Tok::Sym('.')) {
        cursor.next();
        path.push(
            cursor
                .next()
                .and_then(Tok::name)
                .unwrap_or_default()
                .to_string(),
        );
    }
    if !cursor.eat(&["IS"]) {
        return false;
    }
    let text = cursor
        .next()
        .filter(|t| !t.is("NULL"))
        .map(|t| unquote(&t.raw()));
    let (table_name, column) = if on_table {
        (path.last().cloned().unwrap_or_default(), None)
    } else {
        let column = path.pop();
        (path.pop().unwrap_or_default(), column)
    };
    let Some(table) = tables.iter_mut().find(|t| t.name == table_name) else {
        return false;
    };
    match column {
        None => table.comment = text,
        Some(name) => {
            if let Some(column) = table.column_mut(&name) {
                column.comment = text;
            }
        }
    }
    true
}

/// The same forms the catalog gives (see `catalog`).
fn normalize(table: &mut Table, dialect: Dialect) {
    let single_integer_key = table
        .primary_key
        .as_ref()
        .filter(|key| key.columns.len() == 1)
        .map(|key| key.columns[0].clone());
    for column in &mut table.columns {
        if column
            .default
            .as_deref()
            .is_some_and(|d| d.starts_with("nextval"))
        {
            column.default = None;
            column.identity = Some(Identity::ByDefault);
        }
        if dialect.is_mysql_family() {
            column.data_type = sql::drop_display_width(&column.data_type);
        }
        if dialect == Dialect::Sqlite
            && single_integer_key.as_deref() == Some(column.name.as_str())
            && column.data_type.eq_ignore_ascii_case("INTEGER")
        {
            column.identity = Some(Identity::ByDefault);
        }
    }
    if dialect.is_mysql_family() {
        if let Some(key) = &mut table.primary_key {
            key.name = None;
        }
        for index in &mut table.indexes {
            index.constraint = false;
        }
    }
    if dialect == Dialect::Sqlite {
        if let Some(key) = &mut table.primary_key {
            key.name = None;
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
