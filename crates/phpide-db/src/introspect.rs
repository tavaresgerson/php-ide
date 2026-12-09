//! Catalog introspection (Phase 15.2): schemas; tables and views with their
//! columns, keys, indexes, checks and triggers; routines and sequences; and
//! the DDL of each object.
//!
//! Everything runs as SQL through [`DbSession::execute`], the same path as
//! the console, so it works over TLS and SSH tunnels without driver changes.
//! A schema is read on its own (the explorer loads schemas on demand) with a
//! handful of catalog queries — never one query per table. A failing catalog
//! query (an old server without a view, a missing privilege) is recorded in
//! [`Schema::errors`] and the rest of the schema is still returned.

use std::collections::BTreeMap;

use phpide_core::{Component, ErrorKind, IdeError};
use serde::{Deserialize, Serialize};

use crate::contracts::{DbSession, DriverKind, ExecResult, QueryOptions};
use crate::grid::quote_ident;
use crate::value::Value;

/// A schema (PostgreSQL schema, MySQL database, SQLite attached database).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaEntry {
    pub name: String,
    /// Belongs to the server itself (`pg_catalog`, `mysql`, `temp`…).
    pub system: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaList {
    pub schemas: Vec<SchemaEntry>,
    /// The session's default schema (`current_schema()`, `DATABASE()`, `main`).
    pub current: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    pub name: String,
    pub tables: Vec<Table>,
    #[serde(default)]
    pub routines: Vec<Routine>,
    #[serde(default)]
    pub sequences: Vec<Sequence>,
    /// Catalog queries that failed; everything else was read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|table| table.name == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableKind {
    Table,
    View,
    MaterializedView,
}

impl TableKind {
    pub fn label(self) -> &'static str {
        match self {
            TableKind::Table => "table",
            TableKind::View => "view",
            TableKind::MaterializedView => "materialized view",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    pub name: String,
    pub kind: TableKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub columns: Vec<Column>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_key: Option<PrimaryKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign_keys: Vec<ForeignKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<Index>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Trigger>,
}

impl Table {
    fn new(name: String, kind: TableKind, comment: Option<String>) -> Self {
        Table {
            name,
            kind,
            comment,
            columns: Vec::new(),
            primary_key: None,
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
            checks: Vec::new(),
            triggers: Vec::new(),
        }
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// Whether `column` is part of the primary key.
    pub fn is_key_column(&self, column: &str) -> bool {
        self.primary_key
            .as_ref()
            .is_some_and(|key| key.columns.iter().any(|name| name == column))
    }

    /// The columns that find one row for an edit (17.2): the primary key,
    /// else a unique index over columns that cannot be NULL. Otherwise the
    /// reason the data is read-only.
    pub fn row_key(&self) -> Result<Vec<String>, String> {
        if self.kind != TableKind::Table {
            return Err(format!("a {} is read-only here", self.kind.label()));
        }
        if let Some(key) = self
            .primary_key
            .as_ref()
            .filter(|key| !key.columns.is_empty())
        {
            return Ok(key.columns.clone());
        }
        self.indexes
            .iter()
            .filter(|index| index.unique && !index.columns.is_empty())
            .find(|index| {
                index.columns.iter().all(|name| {
                    self.column(name)
                        .is_some_and(|column| !column.nullable)
                })
            })
            .map(|index| index.columns.clone())
            .ok_or_else(|| {
                "the table has no primary key or unique index over NOT NULL columns, so a row cannot be found again".to_string()
            })
    }
}

impl Schema {
    /// Foreign keys of this schema's tables that point at `table`.
    pub fn referencing<'a>(
        &'a self,
        table: &'a str,
    ) -> impl Iterator<Item = (&'a Table, &'a ForeignKey)> + 'a {
        let schema = self.name.as_str();
        self.tables.iter().flat_map(move |source| {
            source
                .foreign_keys
                .iter()
                .filter(move |key| {
                    key.referenced_table == table
                        && key
                            .referenced_schema
                            .as_deref()
                            .is_none_or(|name| name == schema)
                })
                .map(move |key| (source, key))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    /// The type as the server writes it (`numeric(10,2)`, `varchar(80)`).
    pub type_name: String,
    pub nullable: bool,
    /// Default expression as the server writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Filled by the server: identity, serial, `AUTO_INCREMENT`, rowid alias.
    #[serde(default)]
    pub auto_increment: bool,
    /// Identity or generated column clause (`ALWAYS AS IDENTITY`,
    /// `ALWAYS AS (price * 2) STORED`, MySQL's `VIRTUAL GENERATED`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryKey {
    /// `None` where the server does not name it (SQLite).
    pub name: Option<String>,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
    /// `None` for the same schema in SQLite.
    pub referenced_schema: Option<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
    /// `None` is the default (`NO ACTION`).
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
    /// The server's own text of the constraint (PostgreSQL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub name: String,
    /// Column names, or the expression for expression indexes.
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    /// Created by a constraint (primary key, unique): the DDL writes the
    /// constraint, not a `CREATE INDEX`.
    #[serde(default)]
    pub constraint: bool,
    /// The server's own `CREATE INDEX` (PostgreSQL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: Option<String>,
    /// The condition in parentheses, as the server writes it.
    pub expression: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    pub name: String,
    /// `BEFORE`, `AFTER` or `INSTEAD OF`.
    pub timing: String,
    /// `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`.
    pub events: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutineKind {
    Function,
    Procedure,
    /// An Oracle package (its specification and body).
    Package,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub name: String,
    pub kind: RoutineKind,
    /// Argument list as the server writes it (`customer integer`).
    pub arguments: String,
    pub returns: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sequence {
    pub name: String,
}

/// An object whose DDL can be generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectRef {
    Table(String),
    View(String),
    MaterializedView(String),
    Routine {
        name: String,
        kind: RoutineKind,
        arguments: String,
    },
    Sequence(String),
}

/// The schemas of the server, and the session's default one.
pub fn list_schemas(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
    match session.kind() {
        DriverKind::Sqlite => sqlite::list(session),
        DriverKind::PostgreSql => postgres::list(session),
        DriverKind::MySql => mysql::list(session),
        DriverKind::SqlServer => sqlserver::list(session),
        DriverKind::ClickHouse => clickhouse::list(session),
        DriverKind::Oracle => oracle::list(session),
        DriverKind::Fake => Ok(SchemaList {
            schemas: vec![SchemaEntry {
                name: "main".into(),
                system: false,
            }],
            current: Some("main".into()),
        }),
        kind @ (DriverKind::Redis | DriverKind::MongoDb) => Err(unsupported("schemas", kind)),
    }
}

/// Everything in `schema`.
pub fn read_schema(session: &mut dyn DbSession, schema: &str) -> Result<Schema, IdeError> {
    read(session, schema, None)
}

/// One table or view of `schema` (a node refresh, the DDL); `None` if it
/// does not exist. Routines and sequences are not read.
pub fn read_table(
    session: &mut dyn DbSession,
    schema: &str,
    table: &str,
) -> Result<Option<Table>, IdeError> {
    let schema = read(session, schema, Some(table))?;
    Ok(schema.tables.into_iter().find(|item| item.name == table))
}

fn read(session: &mut dyn DbSession, schema: &str, only: Option<&str>) -> Result<Schema, IdeError> {
    match session.kind() {
        DriverKind::Sqlite => sqlite::read(session, schema, only),
        DriverKind::PostgreSql => postgres::read(session, schema, only),
        DriverKind::MySql => mysql::read(session, schema, only),
        DriverKind::SqlServer => sqlserver::read(session, schema, only),
        DriverKind::ClickHouse => clickhouse::read(session, schema, only),
        DriverKind::Oracle => oracle::read(session, schema, only),
        DriverKind::Fake => fake(session, schema, only),
        kind @ (DriverKind::Redis | DriverKind::MongoDb) => Err(unsupported("schemas", kind)),
    }
}

/// The `CREATE` statements of `object`, ready to run (each ends with `;`).
pub fn ddl(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    match session.kind() {
        DriverKind::Sqlite => sqlite::ddl(session, schema, object),
        DriverKind::PostgreSql => postgres::ddl(session, schema, object),
        DriverKind::MySql => mysql::ddl(session, schema, object),
        DriverKind::SqlServer => sqlserver::ddl(session, schema, object),
        DriverKind::ClickHouse => clickhouse::ddl(session, schema, object),
        DriverKind::Oracle => oracle::ddl(session, schema, object),
        kind @ (DriverKind::Fake | DriverKind::Redis | DriverKind::MongoDb) => {
            Err(unsupported("DDL", kind))
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers.

fn rows(session: &mut dyn DbSession, sql: &str) -> Result<Vec<Vec<Value>>, IdeError> {
    match session.execute(sql, &QueryOptions::default())? {
        ExecResult::Rows { rows, .. } => Ok(rows),
        ExecResult::Affected { .. } => Ok(Vec::new()),
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        other => Some(other.display()),
    }
}

fn string(row: &[Value], index: usize) -> String {
    text(row.get(index)).unwrap_or_default()
}

/// The value, with NULL and the empty string as `None`.
fn optional(row: &[Value], index: usize) -> Option<String> {
    text(row.get(index)).filter(|value| !value.is_empty())
}

fn flag(row: &[Value], index: usize) -> bool {
    match row.get(index) {
        Some(Value::Bool(value)) => *value,
        Some(Value::Int(value)) => *value != 0,
        value => matches!(
            text(value)
                .map(|text| text.trim().to_ascii_lowercase())
                .as_deref(),
            Some("t" | "true" | "yes" | "y" | "1")
        ),
    }
}

fn integer(row: &[Value], index: usize) -> i64 {
    match row.get(index) {
        Some(Value::Int(value)) => *value,
        value => text(value)
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0),
    }
}

/// A string literal for `kind` (MySQL also escapes backslashes).
fn literal(kind: DriverKind, value: &str) -> String {
    let escaped = value.replace('\'', "''");
    if kind == DriverKind::MySql {
        format!("'{}'", escaped.replace('\\', "\\\\"))
    } else {
        format!("'{escaped}'")
    }
}

fn qualified(kind: DriverKind, schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(kind, schema), quote_ident(kind, name))
}

/// Runs one catalog query; a failure is recorded instead of failing the schema.
fn partial(
    errors: &mut Vec<String>,
    what: &str,
    result: Result<Vec<Vec<Value>>, IdeError>,
) -> Vec<Vec<Value>> {
    result.unwrap_or_else(|error| {
        errors.push(format!("{what}: {}", error.message));
        Vec::new()
    })
}

/// `NO ACTION` (the default) as `None`.
fn rule(value: Option<String>) -> Option<String> {
    value.filter(|rule| !rule.eq_ignore_ascii_case("NO ACTION"))
}

fn unsupported(what: &str, kind: DriverKind) -> IdeError {
    IdeError::new(
        Component::Db,
        "introspect.ddl",
        ErrorKind::InvalidInput,
        format!("{what} is not available for {}", kind.name()),
        "choose another object",
    )
}

fn not_found(object: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "introspect.ddl",
        ErrorKind::NotFound,
        format!("{object} was not found"),
        "refresh the schema; the object may have been dropped",
    )
}

/// Tables by name, for the queries that fill them.
struct Tables {
    list: Vec<Table>,
    index: BTreeMap<String, usize>,
}

impl Tables {
    fn new(list: Vec<Table>) -> Self {
        let index = list
            .iter()
            .enumerate()
            .map(|(position, table)| (table.name.clone(), position))
            .collect();
        Tables { list, index }
    }

    fn get(&mut self, name: &str) -> Option<&mut Table> {
        let position = *self.index.get(name)?;
        self.list.get_mut(position)
    }
}

/// Ends `statement` with exactly one `;`.
fn terminated(statement: &str) -> String {
    format!("{};", statement.trim().trim_end_matches(';').trim_end())
}

fn fake(session: &mut dyn DbSession, schema: &str, only: Option<&str>) -> Result<Schema, IdeError> {
    let meta = session.schema()?;
    let tables = meta
        .tables
        .into_iter()
        .filter(|table| only.is_none_or(|name| table.name == name))
        .map(|meta| {
            let kind = if meta.kind == "view" {
                TableKind::View
            } else {
                TableKind::Table
            };
            let mut table = Table::new(meta.name, kind, None);
            let key: Vec<String> = meta
                .columns
                .iter()
                .filter(|column| column.primary_key)
                .map(|column| column.name.clone())
                .collect();
            if !key.is_empty() {
                table.primary_key = Some(PrimaryKey {
                    name: None,
                    columns: key,
                });
            }
            table.columns = meta
                .columns
                .into_iter()
                .map(|column| Column {
                    name: column.name,
                    type_name: column.type_name,
                    nullable: column.nullable,
                    default: None,
                    comment: None,
                    auto_increment: false,
                    generated: None,
                })
                .collect();
            table
        })
        .collect();
    Ok(Schema {
        name: schema.to_string(),
        tables,
        routines: Vec::new(),
        sequences: Vec::new(),
        errors: meta.partial_errors,
    })
}

// The Phase 21 dialects, each in its own file.
mod clickhouse;
mod oracle;
mod sqlserver;

// ---------------------------------------------------------------------------
// SQLite: attached databases are the schemas; pragma table functions give
// columns, keys and indexes; checks and triggers come from the stored SQL.

mod sqlite {
    use super::*;

    const KIND: DriverKind = DriverKind::Sqlite;

    pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
        let schemas = rows(
            session,
            "SELECT name FROM pragma_database_list ORDER BY seq",
        )?
        .iter()
        .map(|row| {
            let name = string(row, 0);
            SchemaEntry {
                system: name == "temp",
                name,
            }
        })
        .collect();
        Ok(SchemaList {
            schemas,
            current: Some("main".into()),
        })
    }

    pub(super) fn read(
        session: &mut dyn DbSession,
        schema: &str,
        only: Option<&str>,
    ) -> Result<Schema, IdeError> {
        let master = format!("{}.sqlite_master", quote_ident(KIND, schema));
        let arg = literal(KIND, schema);
        let filter = |column: &str| {
            only.map(|name| format!(" AND {column} = {}", literal(KIND, name)))
                .unwrap_or_default()
        };
        let user = "m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\'";

        let objects = rows(
            session,
            &format!(
                "SELECT m.name, m.type, m.sql FROM {master} m \
                 WHERE m.type IN ('table', 'view') AND {user}{} ORDER BY m.name",
                filter("m.name")
            ),
        )?;
        let mut sql_of = BTreeMap::new();
        let mut tables = Tables::new(
            objects
                .iter()
                .map(|row| {
                    let name = string(row, 0);
                    sql_of.insert(name.clone(), string(row, 2));
                    let kind = if string(row, 1) == "view" {
                        TableKind::View
                    } else {
                        TableKind::Table
                    };
                    Table::new(name, kind, None)
                })
                .collect(),
        );
        let mut errors = Vec::new();

        let columns = partial(
            &mut errors,
            "columns",
            rows(
                session,
                &format!(
                    "SELECT m.name, p.name, p.type, p.\"notnull\", p.dflt_value, p.pk \
                     FROM {master} m JOIN pragma_table_info(m.name, {arg}) p \
                     WHERE m.type IN ('table', 'view') AND {user}{} ORDER BY m.name, p.cid",
                    filter("m.name")
                ),
            ),
        );
        let mut keys: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
        for row in &columns {
            let table_name = string(row, 0);
            let Some(table) = tables.get(&table_name) else {
                continue;
            };
            let name = string(row, 1);
            let position = integer(row, 5);
            if position > 0 {
                keys.entry(table_name)
                    .or_default()
                    .push((position, name.clone()));
            }
            table.columns.push(Column {
                name,
                type_name: string(row, 2),
                nullable: !flag(row, 3),
                default: optional(row, 4),
                comment: None,
                auto_increment: false,
                generated: None,
            });
        }
        for (table_name, mut key) in keys {
            let Some(table) = tables.get(&table_name) else {
                continue;
            };
            key.sort();
            let columns: Vec<String> = key.into_iter().map(|(_, name)| name).collect();
            // A lone INTEGER PRIMARY KEY is the rowid: SQLite fills it.
            if let [only] = columns.as_slice() {
                if let Some(column) = table.columns.iter_mut().find(|c| &c.name == only) {
                    column.auto_increment = column.type_name.eq_ignore_ascii_case("INTEGER");
                }
            }
            table.primary_key = Some(PrimaryKey {
                name: None,
                columns,
            });
        }

        let foreign = partial(
            &mut errors,
            "foreign keys",
            rows(
                session,
                &format!(
                    "SELECT m.name, f.id, f.\"table\", f.\"from\", f.\"to\", f.on_update, f.on_delete \
                     FROM {master} m JOIN pragma_foreign_key_list(m.name, {arg}) f \
                     WHERE m.type = 'table' AND {user}{} ORDER BY m.name, f.id, f.seq",
                    filter("m.name")
                ),
            ),
        );
        let mut last: Option<(String, i64)> = None;
        for row in &foreign {
            let table_name = string(row, 0);
            let id = integer(row, 1);
            let Some(table) = tables.get(&table_name) else {
                continue;
            };
            let same = last.as_ref() == Some(&(table_name.clone(), id));
            if !same {
                table.foreign_keys.push(ForeignKey {
                    name: None,
                    columns: Vec::new(),
                    referenced_schema: None,
                    referenced_table: string(row, 2),
                    referenced_columns: Vec::new(),
                    on_update: rule(optional(row, 5)),
                    on_delete: rule(optional(row, 6)),
                    definition: None,
                });
                last = Some((table_name, id));
            }
            if let Some(key) = table.foreign_keys.last_mut() {
                key.columns.push(string(row, 3));
                if let Some(to) = optional(row, 4) {
                    key.referenced_columns.push(to);
                }
            }
        }

        let indexes = partial(
            &mut errors,
            "indexes",
            rows(
                session,
                &format!(
                    "SELECT m.name, il.name, il.\"unique\", il.origin, ii.name, \
                            (SELECT x.sql FROM {master} x WHERE x.type = 'index' AND x.name = il.name) \
                     FROM {master} m JOIN pragma_index_list(m.name, {arg}) il \
                     JOIN pragma_index_info(il.name, {arg}) ii \
                     WHERE m.type = 'table' AND {user}{} ORDER BY m.name, il.name, ii.seqno",
                    filter("m.name")
                ),
            ),
        );
        for row in &indexes {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let name = string(row, 1);
            let column = optional(row, 4).unwrap_or_else(|| "(expression)".into());
            if let Some(index) = table.indexes.iter_mut().find(|index| index.name == name) {
                index.columns.push(column);
                continue;
            }
            let origin = string(row, 3);
            table.indexes.push(Index {
                name,
                columns: vec![column],
                unique: flag(row, 2),
                primary: origin == "pk",
                constraint: origin != "c",
                // The `CREATE INDEX` of an index made by one (partial and
                // expression indexes), for the modeler (PLANO-3X, 24.1).
                definition: optional(row, 5),
            });
        }

        let triggers = partial(
            &mut errors,
            "triggers",
            rows(
                session,
                &format!(
                    "SELECT m.tbl_name, m.name, m.sql FROM {master} m \
                     WHERE m.type = 'trigger'{} ORDER BY m.tbl_name, m.name",
                    filter("m.tbl_name")
                ),
            ),
        );
        for row in &triggers {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let sql = string(row, 2);
            let (timing, events) = trigger_shape(&sql);
            table.triggers.push(Trigger {
                name: string(row, 1),
                timing,
                events,
                definition: Some(sql),
            });
        }

        for table in &mut tables.list {
            if table.kind == TableKind::Table {
                if let Some(sql) = sql_of.get(&table.name) {
                    table.checks = checks(sql);
                }
            }
        }

        Ok(Schema {
            name: schema.to_string(),
            tables: tables.list,
            routines: Vec::new(),
            sequences: Vec::new(),
            errors,
        })
    }

    pub(super) fn ddl(
        session: &mut dyn DbSession,
        schema: &str,
        object: &ObjectRef,
    ) -> Result<String, IdeError> {
        let name = match object {
            ObjectRef::Table(name) | ObjectRef::View(name) => name,
            _ => return Err(unsupported("This object", KIND)),
        };
        let statements = rows(
            session,
            &format!(
                "SELECT sql FROM {}.sqlite_master WHERE tbl_name = {} AND sql IS NOT NULL \
                 ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, name",
                quote_ident(KIND, schema),
                literal(KIND, name)
            ),
        )?;
        if statements.is_empty() {
            return Err(not_found(name));
        }
        Ok(statements
            .iter()
            .map(|row| terminated(&string(row, 0)))
            .collect::<Vec<_>>()
            .join("\n\n"))
    }

    /// Timing and events of a `CREATE TRIGGER` (SQLite stores only the SQL).
    pub(super) fn trigger_shape(sql: &str) -> (String, Vec<String>) {
        let upper = sql.to_ascii_uppercase();
        let words: Vec<&str> = upper
            .split(|c: char| c.is_whitespace() || c == '(')
            .filter(|word| !word.is_empty())
            .collect();
        let start = words
            .iter()
            .position(|word| *word == "TRIGGER")
            .unwrap_or(0);
        let mut timing = "BEFORE".to_string();
        let mut events = Vec::new();
        for (position, word) in words.iter().enumerate().skip(start) {
            match *word {
                "BEFORE" | "AFTER" if events.is_empty() => timing = word.to_string(),
                "INSTEAD" if words.get(position + 1) == Some(&"OF") => timing = "INSTEAD OF".into(),
                "INSERT" | "UPDATE" | "DELETE" => {
                    events.push(word.to_string());
                    break;
                }
                _ => {}
            }
        }
        (timing, events)
    }

    /// `CHECK (…)` clauses of a `CREATE TABLE`, with their constraint names.
    /// Quoted text (string literals, quoted names) is skipped.
    pub(super) fn checks(sql: &str) -> Vec<Check> {
        let bytes = sql.as_bytes();
        let upper = sql.to_ascii_uppercase();
        let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
        let mut found = Vec::new();
        let mut quote: Option<u8> = None;
        let mut at = 0;
        while at < bytes.len() {
            let byte = bytes[at];
            if let Some(open) = quote {
                if byte == open {
                    quote = None;
                }
                at += 1;
                continue;
            }
            if matches!(byte, b'\'' | b'"' | b'`') {
                quote = Some(byte);
                at += 1;
                continue;
            }
            let keyword = upper.as_bytes()[at..].starts_with(b"CHECK")
                && (at == 0 || !is_word(bytes[at - 1]))
                && !bytes.get(at + 5).is_some_and(|next| is_word(*next));
            if keyword {
                let mut begin = at + 5;
                while bytes.get(begin).is_some_and(|b| b.is_ascii_whitespace()) {
                    begin += 1;
                }
                if let Some(end) = closing_paren(bytes, begin) {
                    let before: Vec<&str> = sql[..at].split_whitespace().rev().take(2).collect();
                    let name = match before.as_slice() {
                        [name, keyword] if keyword.eq_ignore_ascii_case("CONSTRAINT") => Some(
                            name.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'))
                                .to_string(),
                        ),
                        _ => None,
                    };
                    found.push(Check {
                        name,
                        expression: sql[begin..end].to_string(),
                    });
                    at = end;
                    continue;
                }
            }
            at += 1;
        }
        found
    }

    /// End (exclusive) of the parenthesized group opening at `begin`.
    fn closing_paren(bytes: &[u8], begin: usize) -> Option<usize> {
        if bytes.get(begin) != Some(&b'(') {
            return None;
        }
        let mut depth = 0usize;
        let mut quote: Option<u8> = None;
        for (offset, &byte) in bytes[begin..].iter().enumerate() {
            match quote {
                Some(open) if byte == open => quote = None,
                Some(_) => {}
                None => match byte {
                    b'\'' | b'"' | b'`' => quote = Some(byte),
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(begin + offset + 1);
                        }
                    }
                    _ => {}
                },
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// PostgreSQL: pg_catalog, with the server's own text for defaults,
// constraints, indexes, triggers and routines.

mod postgres {
    use super::*;

    const KIND: DriverKind = DriverKind::PostgreSql;
    const RELATIONS: &str = "('r', 'p', 'v', 'm', 'f')";

    pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
        let schemas = rows(
            session,
            "SELECT nspname FROM pg_namespace \
             WHERE left(nspname, 8) NOT IN ('pg_toast', 'pg_temp_') ORDER BY nspname",
        )?
        .iter()
        .map(|row| {
            let name = string(row, 0);
            SchemaEntry {
                system: name == "pg_catalog" || name == "information_schema",
                name,
            }
        })
        .collect();
        let current = rows(session, "SELECT current_schema()")?
            .first()
            .and_then(|row| optional(row, 0));
        Ok(SchemaList { schemas, current })
    }

    pub(super) fn read(
        session: &mut dyn DbSession,
        schema: &str,
        only: Option<&str>,
    ) -> Result<Schema, IdeError> {
        let s = literal(KIND, schema);
        let filter = |alias: &str| {
            only.map(|name| format!(" AND {alias}.relname = {}", literal(KIND, name)))
                .unwrap_or_default()
        };

        let objects = rows(
            session,
            &format!(
                "SELECT c.relname, c.relkind::text, obj_description(c.oid, 'pg_class') \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {s} AND c.relkind IN {RELATIONS}{} ORDER BY c.relname",
                filter("c")
            ),
        )?;
        let mut tables = Tables::new(
            objects
                .iter()
                .map(|row| {
                    let kind = match string(row, 1).as_str() {
                        "v" => TableKind::View,
                        "m" => TableKind::MaterializedView,
                        _ => TableKind::Table,
                    };
                    Table::new(string(row, 0), kind, optional(row, 2))
                })
                .collect(),
        );
        let mut errors = Vec::new();

        let columns = partial(
            &mut errors,
            "columns",
            rows(
                session,
                &format!(
                    "SELECT c.relname, a.attname, format_type(a.atttypid, a.atttypmod), \
                            NOT a.attnotnull, pg_get_expr(d.adbin, d.adrelid), \
                            col_description(c.oid, a.attnum), a.attidentity::text, a.attgenerated::text \
                     FROM pg_attribute a \
                     JOIN pg_class c ON c.oid = a.attrelid \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                     WHERE n.nspname = {s} AND c.relkind IN {RELATIONS} \
                       AND a.attnum > 0 AND NOT a.attisdropped{} \
                     ORDER BY c.relname, a.attnum",
                    filter("c")
                ),
            ),
        );
        for row in &columns {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let mut default = optional(row, 4);
            let generated = match (string(row, 6).as_str(), string(row, 7).as_str()) {
                ("a", _) => Some("ALWAYS AS IDENTITY".to_string()),
                ("d", _) => Some("BY DEFAULT AS IDENTITY".to_string()),
                (_, "s") => default
                    .take()
                    .map(|expression| format!("ALWAYS AS ({expression}) STORED")),
                _ => None,
            };
            let serial = default
                .as_deref()
                .is_some_and(|value| value.starts_with("nextval("));
            table.columns.push(Column {
                name: string(row, 1),
                type_name: string(row, 2),
                nullable: flag(row, 3),
                auto_increment: serial
                    || generated
                        .as_deref()
                        .is_some_and(|clause| clause.ends_with("IDENTITY")),
                default,
                comment: optional(row, 5),
                generated,
            });
        }

        let constraints = partial(
            &mut errors,
            "constraints",
            rows(
                session,
                &format!(
                    "SELECT cl.relname, co.conname, co.contype::text, a.attname, fn.nspname, \
                            fc.relname, fa.attname, co.confupdtype::text, co.confdeltype::text, \
                            pg_get_constraintdef(co.oid, true) \
                     FROM pg_constraint co \
                     JOIN pg_class cl ON cl.oid = co.conrelid \
                     JOIN pg_namespace n ON n.oid = cl.relnamespace \
                     LEFT JOIN LATERAL unnest(co.conkey) WITH ORDINALITY AS k(attnum, ord) ON true \
                     LEFT JOIN pg_attribute a ON a.attrelid = co.conrelid AND a.attnum = k.attnum \
                     LEFT JOIN pg_class fc ON fc.oid = co.confrelid \
                     LEFT JOIN pg_namespace fn ON fn.oid = fc.relnamespace \
                     LEFT JOIN pg_attribute fa ON fa.attrelid = co.confrelid AND fa.attnum = co.confkey[k.ord::int] \
                     WHERE n.nspname = {s} AND co.contype IN ('p', 'f', 'c'){} \
                     ORDER BY cl.relname, co.conname, k.ord",
                    filter("cl")
                ),
            ),
        );
        for row in &constraints {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let name = string(row, 1);
            let column = optional(row, 3);
            match string(row, 2).as_str() {
                "p" => {
                    let key = table.primary_key.get_or_insert_with(|| PrimaryKey {
                        name: Some(name.clone()),
                        columns: Vec::new(),
                    });
                    key.columns.extend(column);
                }
                "f" => {
                    let continues = table
                        .foreign_keys
                        .last()
                        .is_some_and(|key| key.name.as_deref() == Some(name.as_str()));
                    if !continues {
                        table.foreign_keys.push(ForeignKey {
                            name: Some(name),
                            columns: Vec::new(),
                            referenced_schema: optional(row, 4),
                            referenced_table: string(row, 5),
                            referenced_columns: Vec::new(),
                            on_update: action(&string(row, 7)),
                            on_delete: action(&string(row, 8)),
                            definition: optional(row, 9),
                        });
                    }
                    if let Some(key) = table.foreign_keys.last_mut() {
                        key.columns.extend(column);
                        key.referenced_columns.extend(optional(row, 6));
                    }
                }
                _ => {
                    if table
                        .checks
                        .iter()
                        .all(|check| check.name.as_deref() != Some(&name))
                    {
                        let definition = string(row, 9);
                        let expression = definition
                            .strip_prefix("CHECK ")
                            .unwrap_or(&definition)
                            .to_string();
                        table.checks.push(Check {
                            name: Some(name),
                            expression,
                        });
                    }
                }
            }
        }

        let indexes = partial(
            &mut errors,
            "indexes",
            rows(
                session,
                &format!(
                    "SELECT t.relname, i.relname, ix.indisunique, ix.indisprimary, \
                            pg_get_indexdef(ix.indexrelid, k.ord, true), pg_get_indexdef(ix.indexrelid), \
                            EXISTS (SELECT 1 FROM pg_constraint co WHERE co.conindid = ix.indexrelid \
                                    AND co.contype IN ('p', 'u', 'x')) \
                     FROM pg_index ix \
                     JOIN pg_class t ON t.oid = ix.indrelid \
                     JOIN pg_class i ON i.oid = ix.indexrelid \
                     JOIN pg_namespace n ON n.oid = t.relnamespace \
                     CROSS JOIN LATERAL generate_series(1, ix.indnkeyatts::int) AS k(ord) \
                     WHERE n.nspname = {s}{} ORDER BY t.relname, i.relname, k.ord",
                    filter("t")
                ),
            ),
        );
        for row in &indexes {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let name = string(row, 1);
            let column = string(row, 4);
            if let Some(index) = table.indexes.iter_mut().find(|index| index.name == name) {
                index.columns.push(column);
                continue;
            }
            table.indexes.push(Index {
                name,
                columns: vec![column],
                unique: flag(row, 2),
                primary: flag(row, 3),
                constraint: flag(row, 6),
                definition: optional(row, 5),
            });
        }

        let triggers = partial(
            &mut errors,
            "triggers",
            rows(
                session,
                &format!(
                    "SELECT c.relname, t.tgname, t.tgtype::int, pg_get_triggerdef(t.oid, true) \
                     FROM pg_trigger t \
                     JOIN pg_class c ON c.oid = t.tgrelid \
                     JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = {s} AND NOT t.tgisinternal{} ORDER BY c.relname, t.tgname",
                    filter("c")
                ),
            ),
        );
        for row in &triggers {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let (timing, events) = trigger_type(integer(row, 2));
            table.triggers.push(Trigger {
                name: string(row, 1),
                timing,
                events,
                definition: optional(row, 3),
            });
        }

        let mut routines = Vec::new();
        let mut sequences = Vec::new();
        if only.is_none() {
            let found = partial(
                &mut errors,
                "routines",
                rows(
                    session,
                    &format!(
                        "SELECT p.proname, p.prokind::text, pg_get_function_identity_arguments(p.oid), \
                                pg_get_function_result(p.oid) \
                         FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                         WHERE n.nspname = {s} AND p.prokind IN ('f', 'p') \
                           AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_proc'::regclass \
                                           AND d.objid = p.oid AND d.deptype = 'e') \
                         ORDER BY p.proname, 3"
                    ),
                ),
            );
            routines = found
                .iter()
                .map(|row| Routine {
                    name: string(row, 0),
                    kind: if string(row, 1) == "p" {
                        RoutineKind::Procedure
                    } else {
                        RoutineKind::Function
                    },
                    arguments: string(row, 2),
                    returns: optional(row, 3),
                })
                .collect();
            let found = partial(
                &mut errors,
                "sequences",
                rows(
                    session,
                    &format!(
                        "SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                         WHERE n.nspname = {s} AND c.relkind = 'S' ORDER BY c.relname"
                    ),
                ),
            );
            sequences = found
                .iter()
                .map(|row| Sequence {
                    name: string(row, 0),
                })
                .collect();
        }

        Ok(Schema {
            name: schema.to_string(),
            tables: tables.list,
            routines,
            sequences,
            errors,
        })
    }

    fn action(code: &str) -> Option<String> {
        match code {
            "r" => Some("RESTRICT".into()),
            "c" => Some("CASCADE".into()),
            "n" => Some("SET NULL".into()),
            "d" => Some("SET DEFAULT".into()),
            _ => None,
        }
    }

    /// Decodes `pg_trigger.tgtype`.
    pub(super) fn trigger_type(bits: i64) -> (String, Vec<String>) {
        let timing = if bits & 64 != 0 {
            "INSTEAD OF"
        } else if bits & 2 != 0 {
            "BEFORE"
        } else {
            "AFTER"
        };
        let events = [
            (4, "INSERT"),
            (16, "UPDATE"),
            (8, "DELETE"),
            (32, "TRUNCATE"),
        ]
        .into_iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|(_, event)| event.to_string())
        .collect();
        (timing.to_string(), events)
    }

    pub(super) fn ddl(
        session: &mut dyn DbSession,
        schema: &str,
        object: &ObjectRef,
    ) -> Result<String, IdeError> {
        let s = literal(KIND, schema);
        match object {
            ObjectRef::Table(name) => {
                let table = read_table(session, schema, name)?.ok_or_else(|| not_found(name))?;
                Ok(table_ddl(schema, &table))
            }
            ObjectRef::View(name) | ObjectRef::MaterializedView(name) => {
                let found = rows(
                    session,
                    &format!(
                        "SELECT pg_get_viewdef(c.oid, true), c.relkind::text \
                         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                         WHERE n.nspname = {s} AND c.relname = {}",
                        literal(KIND, name)
                    ),
                )?;
                let row = found.first().ok_or_else(|| not_found(name))?;
                let create = if string(row, 1) == "m" {
                    "CREATE MATERIALIZED VIEW"
                } else {
                    "CREATE OR REPLACE VIEW"
                };
                Ok(terminated(&format!(
                    "{create} {} AS\n{}",
                    qualified(KIND, schema, name),
                    string(row, 0).trim_end()
                )))
            }
            ObjectRef::Routine {
                name, arguments, ..
            } => {
                let found = rows(
                    session,
                    &format!(
                        "SELECT pg_get_functiondef(p.oid) FROM pg_proc p \
                         JOIN pg_namespace n ON n.oid = p.pronamespace \
                         WHERE n.nspname = {s} AND p.proname = {} \
                           AND pg_get_function_identity_arguments(p.oid) = {}",
                        literal(KIND, name),
                        literal(KIND, arguments)
                    ),
                )?;
                let row = found.first().ok_or_else(|| not_found(name))?;
                Ok(terminated(&string(row, 0)))
            }
            ObjectRef::Sequence(name) => {
                let found = rows(
                    session,
                    &format!(
                        "SELECT data_type::text, increment_by, min_value, max_value, start_value, \
                                cache_size, cycle \
                         FROM pg_sequences WHERE schemaname = {s} AND sequencename = {}",
                        literal(KIND, name)
                    ),
                )?;
                let row = found.first().ok_or_else(|| not_found(name))?;
                Ok(format!(
                    "CREATE SEQUENCE {} AS {} INCREMENT BY {} MINVALUE {} MAXVALUE {} START WITH {} CACHE {}{};",
                    qualified(KIND, schema, name),
                    string(row, 0),
                    string(row, 1),
                    string(row, 2),
                    string(row, 3),
                    string(row, 4),
                    string(row, 5),
                    if flag(row, 6) { " CYCLE" } else { "" }
                ))
            }
        }
    }

    /// `serial`, `bigserial` or `smallserial` when the column's default is
    /// the sequence PostgreSQL creates for those (`<table>_<column>_seq`).
    fn serial_type(table: &str, column: &Column) -> Option<&'static str> {
        let default = column.default.as_deref()?;
        let sequence = format!("{table}_{}_seq'", column.name);
        if !default.starts_with("nextval('") || !default.contains(&sequence) {
            return None;
        }
        match column.type_name.as_str() {
            "integer" => Some("serial"),
            "bigint" => Some("bigserial"),
            "smallint" => Some("smallserial"),
            _ => None,
        }
    }

    /// `CREATE TABLE` with its constraints, then comments, indexes and triggers.
    pub(super) fn table_ddl(schema: &str, table: &Table) -> String {
        let quote = |name: &str| quote_ident(KIND, name);
        let mut lines: Vec<String> = table
            .columns
            .iter()
            .map(|column| {
                // A serial column's sequence is created with it; writing
                // `nextval(…)` would refer to a sequence the script lacks.
                let serial = serial_type(&table.name, column);
                let type_name = serial.unwrap_or(column.type_name.as_str());
                let mut line = format!("    {} {type_name}", quote(&column.name));
                if let Some(generated) = &column.generated {
                    line.push_str(&format!(" GENERATED {generated}"));
                }
                if let (Some(default), None) = (&column.default, serial) {
                    line.push_str(&format!(" DEFAULT {default}"));
                }
                if !column.nullable {
                    line.push_str(" NOT NULL");
                }
                line
            })
            .collect();
        let constraint = |name: &Option<String>| {
            name.as_deref()
                .map(|name| format!("CONSTRAINT {} ", quote(name)))
                .unwrap_or_default()
        };
        let list = |columns: &[String]| {
            columns
                .iter()
                .map(|column| quote(column))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(key) = &table.primary_key {
            lines.push(format!(
                "    {}PRIMARY KEY ({})",
                constraint(&key.name),
                list(&key.columns)
            ));
        }
        for index in &table.indexes {
            if index.constraint && index.unique && !index.primary {
                lines.push(format!(
                    "    CONSTRAINT {} UNIQUE ({})",
                    quote(&index.name),
                    list(&index.columns)
                ));
            }
        }
        for key in &table.foreign_keys {
            let body = key.definition.clone().unwrap_or_else(|| {
                format!(
                    "FOREIGN KEY ({}) REFERENCES {} ({})",
                    list(&key.columns),
                    key.referenced_schema.as_deref().map_or_else(
                        || quote(&key.referenced_table),
                        |other| qualified(KIND, other, &key.referenced_table)
                    ),
                    list(&key.referenced_columns)
                )
            });
            lines.push(format!("    {}{body}", constraint(&key.name)));
        }
        for check in &table.checks {
            lines.push(format!(
                "    {}CHECK {}",
                constraint(&check.name),
                check.expression
            ));
        }
        let name = qualified(KIND, schema, &table.name);
        let mut out = format!("CREATE TABLE {name} (\n{}\n);", lines.join(",\n"));
        let comment = |text: &str| literal(KIND, text);
        if let Some(text) = &table.comment {
            out.push_str(&format!(
                "\n\nCOMMENT ON TABLE {name} IS {};",
                comment(text)
            ));
        }
        for column in &table.columns {
            if let Some(text) = &column.comment {
                out.push_str(&format!(
                    "\nCOMMENT ON COLUMN {name}.{} IS {};",
                    quote(&column.name),
                    comment(text)
                ));
            }
        }
        let mut separated = false;
        for index in table.indexes.iter().filter(|index| !index.constraint) {
            if let Some(definition) = &index.definition {
                if !separated {
                    out.push('\n');
                    separated = true;
                }
                out.push_str(&format!("\n{}", terminated(definition)));
            }
        }
        for trigger in &table.triggers {
            if let Some(definition) = &trigger.definition {
                out.push_str(&format!("\n\n{}", terminated(definition)));
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// MySQL and MariaDB: information_schema, and SHOW CREATE for the DDL.

mod mysql {
    use super::*;

    const KIND: DriverKind = DriverKind::MySql;
    const SYSTEM: [&str; 4] = ["information_schema", "mysql", "performance_schema", "sys"];

    pub(super) fn list(session: &mut dyn DbSession) -> Result<SchemaList, IdeError> {
        let schemas = rows(
            session,
            "SELECT schema_name FROM information_schema.schemata ORDER BY schema_name",
        )?
        .iter()
        .map(|row| {
            let name = string(row, 0);
            SchemaEntry {
                system: SYSTEM.contains(&name.as_str()),
                name,
            }
        })
        .collect();
        let current = rows(session, "SELECT DATABASE()")?
            .first()
            .and_then(|row| optional(row, 0));
        Ok(SchemaList { schemas, current })
    }

    /// MariaDB writes a column's default as an expression (`'anon'`,
    /// `NULL`, `current_timestamp()`), MySQL as the value (`anon`, no
    /// default, `CURRENT_TIMESTAMP`): both end up in MySQL's form.
    pub(super) fn mariadb_default(default: Option<String>) -> Option<String> {
        let default = default?;
        if default == "NULL" {
            return None;
        }
        match default
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
        {
            Some(inner) => Some(inner.replace("''", "'")),
            None => Some(default),
        }
    }

    pub(super) fn read(
        session: &mut dyn DbSession,
        schema: &str,
        only: Option<&str>,
    ) -> Result<Schema, IdeError> {
        let s = literal(KIND, schema);
        let mariadb = rows(session, "SELECT VERSION()")?
            .first()
            .and_then(|row| optional(row, 0))
            .is_some_and(|version| version.contains("MariaDB"));
        let filter = |column: &str| {
            only.map(|name| format!(" AND {column} = {}", literal(KIND, name)))
                .unwrap_or_default()
        };

        let objects = rows(
            session,
            &format!(
                "SELECT table_name, table_type, table_comment FROM information_schema.tables \
                 WHERE table_schema = {s}{} ORDER BY table_name",
                filter("table_name")
            ),
        )?;
        let mut sequences = Vec::new();
        let mut list = Vec::new();
        for row in &objects {
            let name = string(row, 0);
            match string(row, 1).as_str() {
                "SEQUENCE" => sequences.push(Sequence { name }),
                "VIEW" | "SYSTEM VIEW" => list.push(Table::new(name, TableKind::View, None)),
                _ => list.push(Table::new(name, TableKind::Table, optional(row, 2))),
            }
        }
        let mut tables = Tables::new(list);
        let mut errors = Vec::new();

        let columns = partial(
            &mut errors,
            "columns",
            rows(
                session,
                &format!(
                    "SELECT table_name, column_name, column_type, is_nullable, column_default, \
                            column_comment, extra \
                     FROM information_schema.columns WHERE table_schema = {s}{} \
                     ORDER BY table_name, ordinal_position",
                    filter("table_name")
                ),
            ),
        );
        for row in &columns {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let extra = string(row, 6);
            let generated = (extra.contains("GENERATED") && !extra.contains("DEFAULT_GENERATED"))
                .then(|| extra.clone());
            table.columns.push(Column {
                name: string(row, 1),
                type_name: string(row, 2),
                nullable: flag(row, 3),
                default: if mariadb {
                    mariadb_default(text(row.get(4)))
                } else {
                    text(row.get(4))
                },
                comment: optional(row, 5),
                auto_increment: extra.to_ascii_lowercase().contains("auto_increment"),
                generated,
            });
        }

        let statistics = partial(
            &mut errors,
            "indexes",
            rows(
                session,
                &format!(
                    "SELECT table_name, index_name, non_unique, column_name \
                     FROM information_schema.statistics WHERE table_schema = {s}{} \
                     ORDER BY table_name, index_name, seq_in_index",
                    filter("table_name")
                ),
            ),
        );
        for row in &statistics {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let name = string(row, 1);
            let column = optional(row, 3).unwrap_or_else(|| "(expression)".into());
            let primary = name == "PRIMARY";
            if primary {
                table
                    .primary_key
                    .get_or_insert_with(|| PrimaryKey {
                        name: Some(name.clone()),
                        columns: Vec::new(),
                    })
                    .columns
                    .push(column.clone());
            }
            if let Some(index) = table.indexes.iter_mut().find(|index| index.name == name) {
                index.columns.push(column);
                continue;
            }
            table.indexes.push(Index {
                name,
                columns: vec![column],
                unique: !flag(row, 2),
                primary,
                constraint: primary,
                definition: None,
            });
        }

        let foreign = partial(
            &mut errors,
            "foreign keys",
            rows(
                session,
                &format!(
                    "SELECT k.table_name, k.constraint_name, k.column_name, k.referenced_table_schema, \
                            k.referenced_table_name, k.referenced_column_name, r.update_rule, r.delete_rule \
                     FROM information_schema.key_column_usage k \
                     JOIN information_schema.referential_constraints r \
                       ON r.constraint_schema = k.constraint_schema \
                      AND r.constraint_name = k.constraint_name AND r.table_name = k.table_name \
                     WHERE k.table_schema = {s} AND k.referenced_table_name IS NOT NULL{} \
                     ORDER BY k.table_name, k.constraint_name, k.ordinal_position",
                    filter("k.table_name")
                ),
            ),
        );
        for row in &foreign {
            let Some(table) = tables.get(&string(row, 0)) else {
                continue;
            };
            let name = string(row, 1);
            let continues = table
                .foreign_keys
                .last()
                .is_some_and(|key| key.name.as_deref() == Some(name.as_str()));
            if !continues {
                table.foreign_keys.push(ForeignKey {
                    name: Some(name),
                    columns: Vec::new(),
                    referenced_schema: optional(row, 3),
                    referenced_table: string(row, 4),
                    referenced_columns: Vec::new(),
                    on_update: rule(optional(row, 6)),
                    on_delete: rule(optional(row, 7)),
                    definition: None,
                });
            }
            if let Some(key) = table.foreign_keys.last_mut() {
                key.columns.push(string(row, 2));
                key.referenced_columns.push(string(row, 5));
            }
        }

        // CHECK constraints exist from MySQL 8.0.16 and MariaDB 10.2.
        let checks = partial(
            &mut errors,
            "checks",
            rows(
                session,
                &format!(
                    "SELECT tc.table_name, cc.constraint_name, cc.check_clause \
                     FROM information_schema.table_constraints tc \
                     JOIN information_schema.check_constraints cc \
                       ON cc.constraint_schema = tc.constraint_schema \
                      AND cc.constraint_name = tc.constraint_name \
                     WHERE tc.table_schema = {s} AND tc.constraint_type = 'CHECK'{} \
                     ORDER BY tc.table_name, cc.constraint_name",
                    filter("tc.table_name")
                ),
            ),
        );
        for row in &checks {
            if let Some(table) = tables.get(&string(row, 0)) {
                let expression = string(row, 2);
                let expression = if expression.starts_with('(') {
                    expression
                } else {
                    format!("({expression})")
                };
                table.checks.push(Check {
                    name: optional(row, 1),
                    expression,
                });
            }
        }

        let triggers = partial(
            &mut errors,
            "triggers",
            rows(
                session,
                &format!(
                    "SELECT event_object_table, trigger_name, action_timing, event_manipulation \
                     FROM information_schema.triggers WHERE trigger_schema = {s}{} \
                     ORDER BY event_object_table, trigger_name",
                    filter("event_object_table")
                ),
            ),
        );
        for row in &triggers {
            if let Some(table) = tables.get(&string(row, 0)) {
                table.triggers.push(Trigger {
                    name: string(row, 1),
                    timing: string(row, 2),
                    events: vec![string(row, 3)],
                    definition: None,
                });
            }
        }

        let mut routines = Vec::new();
        if only.is_none() {
            let found = partial(
                &mut errors,
                "routines",
                rows(
                    session,
                    &format!(
                        "SELECT routine_name, routine_type, dtd_identifier \
                         FROM information_schema.routines WHERE routine_schema = {s} \
                         ORDER BY routine_name"
                    ),
                ),
            );
            let parameters = partial(
                &mut errors,
                "routine parameters",
                rows(
                    session,
                    &format!(
                        "SELECT specific_name, parameter_mode, parameter_name, dtd_identifier \
                         FROM information_schema.parameters \
                         WHERE specific_schema = {s} AND ordinal_position > 0 \
                         ORDER BY specific_name, ordinal_position"
                    ),
                ),
            );
            // (mode, name, type) per routine; functions only take inputs, so
            // their mode (`IN`, reported by MySQL 8) is left out.
            type Parameter = (Option<String>, Option<String>, Option<String>);
            let mut parameters_of: BTreeMap<String, Vec<Parameter>> = BTreeMap::new();
            for row in &parameters {
                parameters_of.entry(string(row, 0)).or_default().push((
                    optional(row, 1),
                    optional(row, 2),
                    optional(row, 3),
                ));
            }
            routines = found
                .iter()
                .map(|row| {
                    let name = string(row, 0);
                    let procedure = string(row, 1) == "PROCEDURE";
                    let arguments = parameters_of
                        .get(&name)
                        .map(|list| {
                            list.iter()
                                .map(|(mode, name, type_name)| {
                                    [
                                        mode.clone().filter(|_| procedure),
                                        name.clone(),
                                        type_name.clone(),
                                    ]
                                    .into_iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .join(" ")
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    Routine {
                        arguments,
                        name,
                        kind: if procedure {
                            RoutineKind::Procedure
                        } else {
                            RoutineKind::Function
                        },
                        returns: if procedure { None } else { optional(row, 2) },
                    }
                })
                .collect();
        }

        Ok(Schema {
            name: schema.to_string(),
            tables: tables.list,
            routines,
            sequences,
            errors,
        })
    }

    /// `SHOW CREATE <what>`; the statement is in column `column`.
    fn show(
        session: &mut dyn DbSession,
        schema: &str,
        what: &str,
        name: &str,
        column: usize,
    ) -> Result<String, IdeError> {
        let found = rows(
            session,
            &format!("SHOW CREATE {what} {}", qualified(KIND, schema, name)),
        )?;
        found
            .first()
            .and_then(|row| optional(row, column))
            .map(|sql| terminated(&sql))
            .ok_or_else(|| not_found(name))
    }

    pub(super) fn ddl(
        session: &mut dyn DbSession,
        schema: &str,
        object: &ObjectRef,
    ) -> Result<String, IdeError> {
        match object {
            ObjectRef::Table(name) => {
                let mut out = show(session, schema, "TABLE", name, 1)?;
                let triggers = rows(
                    session,
                    &format!(
                        "SELECT trigger_name FROM information_schema.triggers \
                         WHERE trigger_schema = {} AND event_object_table = {} ORDER BY trigger_name",
                        literal(KIND, schema),
                        literal(KIND, name)
                    ),
                )?;
                for row in &triggers {
                    out.push_str("\n\n");
                    out.push_str(&show(session, schema, "TRIGGER", &string(row, 0), 2)?);
                }
                Ok(out)
            }
            ObjectRef::View(name) | ObjectRef::MaterializedView(name) => {
                show(session, schema, "VIEW", name, 1)
            }
            ObjectRef::Routine { name, kind, .. } => {
                let what = match kind {
                    RoutineKind::Function => "FUNCTION",
                    RoutineKind::Procedure => "PROCEDURE",
                    RoutineKind::Package => return Err(unsupported("packages", KIND)),
                };
                show(session, schema, what, name, 2)
            }
            ObjectRef::Sequence(name) => show(session, schema, "SEQUENCE", name, 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::remote::driver_for;

    fn run(session: &mut dyn DbSession, statements: &[&str]) {
        for sql in statements {
            session
                .execute(sql, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
        }
    }

    fn table<'a>(schema: &'a Schema, name: &str) -> &'a Table {
        schema
            .table(name)
            .unwrap_or_else(|| panic!("no table {name} in {schema:#?}"))
    }

    fn index<'a>(table: &'a Table, name: &str) -> &'a Index {
        table
            .indexes
            .iter()
            .find(|index| index.name == name)
            .unwrap_or_else(|| panic!("no index {name} in {:#?}", table.indexes))
    }

    /// The row key the data editor edits by, and who references a table.
    #[test]
    fn row_keys_and_references() {
        let driver = crate::drivers::sqlite::SqliteDriver;
        let mut session = crate::Driver::connect(&driver, "sqlite://:memory:").unwrap();
        run(
            &mut *session,
            &[
                "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL)",
                "CREATE TABLE tags (code TEXT NOT NULL, label TEXT, UNIQUE (code))",
                "CREATE TABLE notes (body TEXT, maybe TEXT UNIQUE)",
                "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id))",
                "CREATE TABLE invoices (id INTEGER PRIMARY KEY, buyer INTEGER REFERENCES customers(id))",
                "CREATE VIEW recent AS SELECT * FROM orders",
            ],
        );
        let schema = read_schema(&mut *session, "main").unwrap();
        assert_eq!(table(&schema, "customers").row_key().unwrap(), ["id"]);
        assert_eq!(table(&schema, "tags").row_key().unwrap(), ["code"]);
        let notes = table(&schema, "notes").row_key().unwrap_err();
        assert!(notes.contains("no primary key"), "{notes}");
        let view = table(&schema, "recent").row_key().unwrap_err();
        assert!(view.contains("view is read-only"), "{view}");
        let mut referencing: Vec<String> = schema
            .referencing("customers")
            .map(|(table, key)| format!("{}.{}", table.name, key.columns.join(",")))
            .collect();
        referencing.sort();
        assert_eq!(referencing, ["invoices.buyer", "orders.customer_id"]);
        assert_eq!(schema.referencing("orders").count(), 0);
    }

    #[test]
    fn sqlite_reads_keys_indexes_checks_triggers_and_ddl() {
        let driver = crate::drivers::sqlite::SqliteDriver;
        let mut session = crate::Driver::connect(&driver, "sqlite://:memory:").unwrap();
        run(
            &mut *session,
            &[
                "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, name TEXT DEFAULT 'anon')",
                "CREATE TABLE orders (id INTEGER NOT NULL, line INTEGER NOT NULL, \
                 customer_id INTEGER NOT NULL REFERENCES customers(id) ON DELETE CASCADE, \
                 total REAL CONSTRAINT total_positive CHECK (total > 0), note TEXT CHECK (length(note) < 200), \
                 PRIMARY KEY (id, line))",
                "CREATE INDEX orders_customer ON orders (customer_id, total)",
                "CREATE VIEW big_orders AS SELECT id, total FROM orders WHERE total > 100",
                "CREATE TRIGGER orders_touch AFTER UPDATE OF total ON orders BEGIN SELECT 1; END",
            ],
        );

        let list = list_schemas(&mut *session).unwrap();
        assert_eq!(list.current.as_deref(), Some("main"));
        assert!(list
            .schemas
            .iter()
            .any(|entry| entry.name == "main" && !entry.system));

        let schema = read_schema(&mut *session, "main").unwrap();
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let names: Vec<_> = schema
            .tables
            .iter()
            .map(|t| (t.name.as_str(), t.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("big_orders", TableKind::View),
                ("customers", TableKind::Table),
                ("orders", TableKind::Table)
            ]
        );

        let customers = table(&schema, "customers");
        assert_eq!(customers.primary_key.as_ref().unwrap().columns, ["id"]);
        assert!(customers.column("id").unwrap().auto_increment);
        assert_eq!(
            customers.column("name").unwrap().default.as_deref(),
            Some("'anon'")
        );
        assert!(!customers.column("email").unwrap().nullable);
        let unique = customers.indexes.iter().find(|index| index.unique).unwrap();
        assert_eq!(
            (unique.columns.as_slice(), unique.constraint),
            (&["email".to_string()][..], true)
        );

        let orders = table(&schema, "orders");
        assert_eq!(orders.primary_key.as_ref().unwrap().columns, ["id", "line"]);
        assert!(!orders.column("id").unwrap().auto_increment);
        let key = &orders.foreign_keys[0];
        assert_eq!(key.columns, ["customer_id"]);
        assert_eq!(key.referenced_table, "customers");
        assert_eq!(key.referenced_columns, ["id"]);
        assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
        assert_eq!(key.on_update, None);
        assert_eq!(
            orders.checks,
            [
                Check {
                    name: Some("total_positive".into()),
                    expression: "(total > 0)".into()
                },
                Check {
                    name: None,
                    expression: "(length(note) < 200)".into()
                }
            ]
        );
        let by_customer = index(orders, "orders_customer");
        assert_eq!(by_customer.columns, ["customer_id", "total"]);
        assert!(!by_customer.unique && !by_customer.constraint);
        assert_eq!(orders.triggers[0].name, "orders_touch");
        assert_eq!(
            (
                orders.triggers[0].timing.as_str(),
                orders.triggers[0].events.as_slice()
            ),
            ("AFTER", &["UPDATE".to_string()][..])
        );
        assert_eq!(table(&schema, "big_orders").columns.len(), 2);

        let only = read_table(&mut *session, "main", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(&only, orders);
        assert!(read_table(&mut *session, "main", "missing")
            .unwrap()
            .is_none());

        let ddl = ddl(&mut *session, "main", &ObjectRef::Table("orders".into())).unwrap();
        assert!(ddl.starts_with("CREATE TABLE orders"), "{ddl}");
        assert!(ddl.contains("CREATE INDEX orders_customer"), "{ddl}");
        assert!(ddl.contains("CREATE TRIGGER orders_touch"), "{ddl}");
        assert!(ddl.ends_with("END;"), "{ddl}");
        // The DDL runs as is.
        let mut copy = crate::Driver::connect(&driver, "sqlite://:memory:").unwrap();
        let customers_ddl =
            super::ddl(&mut *session, "main", &ObjectRef::Table("customers".into())).unwrap();
        // Statements are separated by a blank line (a trigger body has `;`).
        for statement in format!("{customers_ddl}\n\n{ddl}").split("\n\n") {
            copy.execute(statement, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{statement}: {error:?}"));
        }
        assert_eq!(read_schema(&mut *copy, "main").unwrap().tables.len(), 2);
    }

    #[test]
    fn sqlite_trigger_and_check_parsing() {
        use super::sqlite::{checks, trigger_shape};
        assert_eq!(
            trigger_shape("CREATE TRIGGER after_insert INSTEAD OF DELETE ON v BEGIN SELECT 1; END"),
            ("INSTEAD OF".to_string(), vec!["DELETE".to_string()])
        );
        assert_eq!(
            trigger_shape("create trigger t insert on x begin select 1; end"),
            ("BEFORE".to_string(), vec!["INSERT".to_string()])
        );
        let found = checks(
            "CREATE TABLE t (a TEXT DEFAULT 'CHECK (x)', b INT, CONSTRAINT \"b_ok\" CHECK (b IN (1, 2)), rechecked INT)",
        );
        assert_eq!(
            found,
            [Check {
                name: Some("b_ok".into()),
                expression: "(b IN (1, 2))".into()
            }]
        );
    }

    #[test]
    fn postgres_trigger_bits_decode() {
        use super::postgres::trigger_type;
        assert_eq!(
            trigger_type(1 | 2 | 4 | 16),
            (
                "BEFORE".to_string(),
                vec!["INSERT".to_string(), "UPDATE".to_string()]
            )
        );
        assert_eq!(
            trigger_type(8),
            ("AFTER".to_string(), vec!["DELETE".to_string()])
        );
        assert_eq!(trigger_type(64 | 4).0, "INSTEAD OF");
    }

    #[test]
    fn fake_driver_schema_is_converted() {
        let driver = crate::drivers::fake::FakeDriver::boxed();
        let mut session = driver.connect("fake://local").unwrap();
        assert_eq!(
            list_schemas(&mut *session).unwrap().current.as_deref(),
            Some("main")
        );
        let schema = read_schema(&mut *session, "main").unwrap();
        let users = table(&schema, "users");
        assert_eq!(users.primary_key.as_ref().unwrap().columns, ["id"]);
        assert_eq!(users.columns.len(), 2);
    }

    #[test]
    fn postgres_catalog_when_configured() {
        let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
            eprintln!(
                "BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; PostgreSQL introspection not checked"
            );
            return;
        };
        let driver = driver_for(&url).unwrap();
        let mut session = driver.connect(&url).unwrap();
        run(
            &mut *session,
            &[
                "DROP SCHEMA IF EXISTS phpide_intro CASCADE",
                "DROP SCHEMA IF EXISTS phpide_intro2 CASCADE",
                "CREATE SCHEMA phpide_intro",
                "CREATE TABLE phpide_intro.customers (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
                 email text NOT NULL CONSTRAINT customers_email_key UNIQUE, name varchar(80) DEFAULT 'anon', \
                 created_at timestamptz NOT NULL DEFAULT now(), \
                 email_lower text GENERATED ALWAYS AS (lower(email)) STORED)",
                "COMMENT ON TABLE phpide_intro.customers IS 'People who buy'",
                "COMMENT ON COLUMN phpide_intro.customers.email IS 'Login e-mail'",
                "CREATE TABLE phpide_intro.orders (id bigserial, line integer NOT NULL, customer_id integer NOT NULL, \
                 total numeric(10,2) CONSTRAINT total_positive CHECK (total > 0), meta jsonb, \
                 CONSTRAINT orders_pkey PRIMARY KEY (id, line), \
                 CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) \
                 REFERENCES phpide_intro.customers (id) ON DELETE CASCADE)",
                "CREATE INDEX orders_kind ON phpide_intro.orders (customer_id, (meta->>'kind'))",
                "CREATE VIEW phpide_intro.big_orders AS SELECT id, total FROM phpide_intro.orders WHERE total > 100",
                "CREATE MATERIALIZED VIEW phpide_intro.order_totals AS \
                 SELECT customer_id, sum(total) AS total FROM phpide_intro.orders GROUP BY customer_id",
                "CREATE SEQUENCE phpide_intro.invoice_numbers START 1000",
                "CREATE FUNCTION phpide_intro.order_count(customer integer) RETURNS bigint LANGUAGE sql \
                 AS $$ SELECT count(*) FROM phpide_intro.orders WHERE customer_id = customer $$",
                "CREATE PROCEDURE phpide_intro.purge(days integer) LANGUAGE sql \
                 AS $$ DELETE FROM phpide_intro.orders WHERE false $$",
                "CREATE FUNCTION phpide_intro.touch() RETURNS trigger LANGUAGE plpgsql \
                 AS $$ BEGIN RETURN NEW; END $$",
                "CREATE TRIGGER orders_touch BEFORE INSERT OR UPDATE ON phpide_intro.orders \
                 FOR EACH ROW EXECUTE FUNCTION phpide_intro.touch()",
            ],
        );

        let list = list_schemas(&mut *session).unwrap();
        assert_eq!(list.current.as_deref(), Some("public"));
        assert!(list
            .schemas
            .iter()
            .any(|e| e.name == "phpide_intro" && !e.system));
        assert!(list
            .schemas
            .iter()
            .any(|e| e.name == "pg_catalog" && e.system));
        assert!(!list.schemas.iter().any(|e| e.name.starts_with("pg_toast")));

        let started = std::time::Instant::now();
        let schema = read_schema(&mut *session, "phpide_intro").unwrap();
        eprintln!("phpide_intro read in {:?}", started.elapsed());
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let kinds: Vec<_> = schema
            .tables
            .iter()
            .map(|t| (t.name.as_str(), t.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("big_orders", TableKind::View),
                ("customers", TableKind::Table),
                ("order_totals", TableKind::MaterializedView),
                ("orders", TableKind::Table)
            ]
        );

        let customers = table(&schema, "customers");
        assert_eq!(customers.comment.as_deref(), Some("People who buy"));
        let id = customers.column("id").unwrap();
        assert_eq!(id.generated.as_deref(), Some("ALWAYS AS IDENTITY"));
        assert!(id.auto_increment && !id.nullable);
        assert_eq!(
            customers.column("email").unwrap().comment.as_deref(),
            Some("Login e-mail")
        );
        assert_eq!(
            customers.column("name").unwrap().default.as_deref(),
            Some("'anon'::character varying")
        );
        let lower = customers.column("email_lower").unwrap();
        assert_eq!(
            lower.generated.as_deref(),
            Some("ALWAYS AS (lower(email)) STORED")
        );
        assert_eq!(lower.default, None);
        assert_eq!(customers.primary_key.as_ref().unwrap().columns, ["id"]);
        let unique = index(customers, "customers_email_key");
        assert!(unique.unique && unique.constraint && !unique.primary);

        let orders = table(&schema, "orders");
        let key = orders.primary_key.as_ref().unwrap();
        assert_eq!(
            (key.name.as_deref(), key.columns.as_slice()),
            (
                Some("orders_pkey"),
                &["id".to_string(), "line".to_string()][..]
            )
        );
        let id = orders.column("id").unwrap();
        assert!(id.auto_increment && id.default.as_deref().unwrap().starts_with("nextval("));
        assert_eq!(orders.column("total").unwrap().type_name, "numeric(10,2)");
        let fk = &orders.foreign_keys[0];
        assert_eq!(fk.name.as_deref(), Some("orders_customer_fk"));
        assert_eq!(
            (fk.columns.as_slice(), fk.referenced_columns.as_slice()),
            (&["customer_id".to_string()][..], &["id".to_string()][..])
        );
        assert_eq!(
            (
                fk.referenced_schema.as_deref(),
                fk.referenced_table.as_str()
            ),
            (Some("phpide_intro"), "customers")
        );
        assert_eq!(
            (fk.on_delete.as_deref(), fk.on_update.as_deref()),
            (Some("CASCADE"), None)
        );
        assert_eq!(orders.checks[0].name.as_deref(), Some("total_positive"));
        assert!(
            orders.checks[0].expression.contains("total > "),
            "{:?}",
            orders.checks
        );
        let kind = index(orders, "orders_kind");
        assert_eq!(kind.columns[0], "customer_id");
        assert!(kind.columns[1].contains("kind"), "{:?}", kind.columns);
        assert!(!kind.unique && !kind.constraint);
        assert!(index(orders, "orders_pkey").primary);
        let trigger = &orders.triggers[0];
        assert_eq!(
            (
                trigger.name.as_str(),
                trigger.timing.as_str(),
                trigger.events.as_slice()
            ),
            (
                "orders_touch",
                "BEFORE",
                &["INSERT".to_string(), "UPDATE".to_string()][..]
            )
        );

        let routines: Vec<_> = schema
            .routines
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.kind,
                    r.arguments.as_str(),
                    r.returns.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            routines,
            [
                (
                    "order_count",
                    RoutineKind::Function,
                    "customer integer",
                    Some("bigint")
                ),
                ("purge", RoutineKind::Procedure, "IN days integer", None),
                ("touch", RoutineKind::Function, "", Some("trigger"))
            ]
        );
        let sequences: Vec<_> = schema.sequences.iter().map(|s| s.name.as_str()).collect();
        assert!(
            sequences.contains(&"invoice_numbers") && sequences.contains(&"orders_id_seq"),
            "{sequences:?}"
        );

        assert!(
            read_table(&mut *session, "phpide_intro", "orders")
                .unwrap()
                .unwrap()
                .triggers
                .len()
                == 1
        );

        // The generated DDL recreates the objects in another schema.
        let customers_ddl = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Table("customers".into()),
        )
        .unwrap();
        assert!(
            customers_ddl.contains("COMMENT ON COLUMN"),
            "{customers_ddl}"
        );
        let touch_ddl = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Routine {
                name: "touch".into(),
                kind: RoutineKind::Function,
                arguments: String::new(),
            },
        )
        .unwrap();
        let orders_ddl = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Table("orders".into()),
        )
        .unwrap();
        for piece in [
            "CREATE TABLE \"phpide_intro\".\"orders\" (",
            "CONSTRAINT \"orders_pkey\" PRIMARY KEY (\"id\", \"line\")",
            "CONSTRAINT \"orders_customer_fk\" FOREIGN KEY (customer_id)",
            "ON DELETE CASCADE",
            "CONSTRAINT \"total_positive\" CHECK",
            "CREATE INDEX orders_kind",
            "CREATE TRIGGER orders_touch",
        ] {
            assert!(
                orders_ddl.contains(piece),
                "{piece} missing in\n{orders_ddl}"
            );
        }
        session
            .execute("CREATE SCHEMA phpide_intro2", &QueryOptions::default())
            .unwrap();
        let script = format!("{customers_ddl}\n{touch_ddl}\n{orders_ddl}")
            .replace("phpide_intro", "phpide_intro2");
        for statement in crate::split_statements(&script, DriverKind::PostgreSql) {
            session
                .execute(&statement, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{statement}: {error:?}"));
        }
        let copy = read_schema(&mut *session, "phpide_intro2").unwrap();
        let copied = table(&copy, "orders");
        assert_eq!(
            copied.foreign_keys[0].referenced_schema.as_deref(),
            Some("phpide_intro2")
        );
        assert_eq!(
            (
                copied.indexes.len(),
                copied.triggers.len(),
                copied.checks.len()
            ),
            (2, 1, 1)
        );
        assert_eq!(
            table(&copy, "customers")
                .column("email")
                .unwrap()
                .comment
                .as_deref(),
            Some("Login e-mail")
        );

        let view = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::View("big_orders".into()),
        )
        .unwrap();
        assert!(
            view.starts_with("CREATE OR REPLACE VIEW \"phpide_intro\".\"big_orders\" AS"),
            "{view}"
        );
        assert!(
            view.contains("100") && view.ends_with(';') && !view.ends_with(";;"),
            "{view}"
        );
        let matview = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::MaterializedView("order_totals".into()),
        )
        .unwrap();
        assert!(matview.starts_with("CREATE MATERIALIZED VIEW"), "{matview}");
        let sequence = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Sequence("invoice_numbers".into()),
        )
        .unwrap();
        assert!(sequence.contains("START WITH 1000"), "{sequence}");
        assert!(ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Table("missing".into())
        )
        .is_err());

        run(
            &mut *session,
            &[
                "DROP SCHEMA phpide_intro2 CASCADE",
                "DROP SCHEMA phpide_intro CASCADE",
            ],
        );
    }

    /// Read time of a 500-table schema (each table with a key, a foreign key,
    /// an index and a comment). Run:
    /// `cargo test --release -p phpide-db --lib introspection_time -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement against a real server"]
    fn introspection_time_of_a_500_table_schema() {
        for (variable, kind) in [
            ("PHPIDE_TEST_POSTGRES_URL", DriverKind::PostgreSql),
            ("PHPIDE_TEST_MYSQL_URL", DriverKind::MySql),
        ] {
            let Ok(url) = std::env::var(variable) else {
                eprintln!("BLOCKED: {variable} missing");
                continue;
            };
            let mut session = driver_for(&url).unwrap().connect(&url).unwrap();
            let (drop, create) = if kind == DriverKind::MySql {
                (
                    "DROP DATABASE IF EXISTS phpide_big",
                    "CREATE DATABASE phpide_big",
                )
            } else {
                (
                    "DROP SCHEMA IF EXISTS phpide_big CASCADE",
                    "CREATE SCHEMA phpide_big",
                )
            };
            run(&mut *session, &[drop, create]);
            let mut script = vec![
                "CREATE TABLE phpide_big.t0 (id INT PRIMARY KEY, name VARCHAR(40))".to_string(),
            ];
            for n in 1..500 {
                script.push(format!(
                    "CREATE TABLE phpide_big.t{n} (id INT PRIMARY KEY, parent_id INT NOT NULL, name VARCHAR(40), \
                     created_at TIMESTAMP, CONSTRAINT t{n}_parent FOREIGN KEY (parent_id) REFERENCES phpide_big.t{}(id))",
                    n - 1
                ));
                script.push(format!("CREATE INDEX t{n}_name ON phpide_big.t{n} (name)"));
            }
            for sql in &script {
                session.execute(sql, &QueryOptions::default()).unwrap();
            }
            let mut times = Vec::new();
            for _ in 0..5 {
                let started = std::time::Instant::now();
                let schema = read_schema(&mut *session, "phpide_big").unwrap();
                times.push(started.elapsed());
                assert_eq!(schema.tables.len(), 500);
                assert!(schema.errors.is_empty(), "{:?}", schema.errors);
                assert_eq!(schema.table("t499").unwrap().foreign_keys.len(), 1);
            }
            times.sort();
            eprintln!(
                "{}: 500 tables read in median {:?}, worst {:?}",
                kind.name(),
                times[2],
                times[4]
            );
            run(&mut *session, &[drop]);
        }
    }

    #[test]
    fn mariadb_defaults_read_like_mysql_ones() {
        let read = |text: Option<&str>| mysql::mariadb_default(text.map(str::to_string));
        assert_eq!(read(Some("'anon'")).as_deref(), Some("anon"));
        assert_eq!(read(Some("'it''s'")).as_deref(), Some("it's"));
        assert_eq!(read(Some("''")).as_deref(), Some(""));
        assert_eq!(read(Some("NULL")), None, "DEFAULT NULL");
        assert_eq!(read(None), None, "no default");
        assert_eq!(read(Some("0")).as_deref(), Some("0"));
        assert_eq!(
            read(Some("current_timestamp()")).as_deref(),
            Some("current_timestamp()")
        );
    }

    #[test]
    fn mysql_catalog_when_configured() {
        for url in crate::test_servers::mysql_family("the introspection") {
            mysql_catalog(url);
        }
    }

    fn mysql_catalog(url: String) {
        let driver = driver_for(&url).unwrap();
        let mut session = driver.connect(&url).unwrap();
        // MariaDB keeps the display width of integers (MySQL 8 dropped it).
        let mariadb = driver.test(&url).unwrap().starts_with("MariaDB");
        let int = if mariadb { "int(11)" } else { "int" };
        run(
            &mut *session,
            &[
                "DROP DATABASE IF EXISTS phpide_intro",
                "CREATE DATABASE phpide_intro",
                "CREATE TABLE phpide_intro.customers (id INT AUTO_INCREMENT PRIMARY KEY, \
                 email VARCHAR(120) NOT NULL, name VARCHAR(80) DEFAULT 'anon', \
                 UNIQUE KEY customers_email (email)) COMMENT='People who buy'",
                "CREATE TABLE phpide_intro.orders (id INT NOT NULL, line INT NOT NULL, customer_id INT NOT NULL, \
                 total DECIMAL(10,2) COMMENT 'Gross', PRIMARY KEY (id, line), KEY orders_customer (customer_id, total), \
                 CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) REFERENCES phpide_intro.customers (id) \
                 ON DELETE CASCADE, CONSTRAINT total_positive CHECK (total > 0))",
                "CREATE VIEW phpide_intro.big_orders AS SELECT id, total FROM phpide_intro.orders WHERE total > 100",
                "CREATE FUNCTION phpide_intro.order_count(customer INT) RETURNS INT DETERMINISTIC READS SQL DATA \
                 RETURN (SELECT COUNT(*) FROM phpide_intro.orders WHERE customer_id = customer)",
                "CREATE PROCEDURE phpide_intro.purge(IN days INT) BEGIN DELETE FROM phpide_intro.orders WHERE days < 0; END",
                "CREATE TRIGGER phpide_intro.orders_touch BEFORE INSERT ON phpide_intro.orders \
                 FOR EACH ROW SET NEW.total = NEW.total",
            ],
        );

        let list = list_schemas(&mut *session).unwrap();
        assert_eq!(list.current.as_deref(), Some("phpide"));
        assert!(list
            .schemas
            .iter()
            .any(|e| e.name == "phpide_intro" && !e.system));
        assert!(list.schemas.iter().any(|e| e.name == "mysql" && e.system));

        let schema = read_schema(&mut *session, "phpide_intro").unwrap();
        assert!(schema.errors.is_empty(), "{:?}", schema.errors);
        let kinds: Vec<_> = schema
            .tables
            .iter()
            .map(|t| (t.name.as_str(), t.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("big_orders", TableKind::View),
                ("customers", TableKind::Table),
                ("orders", TableKind::Table)
            ]
        );
        let customers = table(&schema, "customers");
        assert_eq!(customers.comment.as_deref(), Some("People who buy"));
        assert!(customers.column("id").unwrap().auto_increment);
        assert_eq!(
            customers.column("name").unwrap().default.as_deref(),
            Some("anon")
        );
        assert_eq!(customers.primary_key.as_ref().unwrap().columns, ["id"]);
        assert!(index(customers, "customers_email").unique);

        let orders = table(&schema, "orders");
        assert_eq!(orders.primary_key.as_ref().unwrap().columns, ["id", "line"]);
        let total = orders.column("total").unwrap();
        assert_eq!(
            (total.type_name.as_str(), total.comment.as_deref()),
            ("decimal(10,2)", Some("Gross"))
        );
        let fk = &orders.foreign_keys[0];
        assert_eq!(fk.name.as_deref(), Some("orders_customer_fk"));
        assert_eq!(
            (
                fk.referenced_schema.as_deref(),
                fk.referenced_table.as_str()
            ),
            (Some("phpide_intro"), "customers")
        );
        assert_eq!(
            (fk.columns.as_slice(), fk.referenced_columns.as_slice()),
            (&["customer_id".to_string()][..], &["id".to_string()][..])
        );
        assert_eq!(fk.on_delete.as_deref(), Some("CASCADE"));
        assert_eq!(orders.checks[0].name.as_deref(), Some("total_positive"));
        assert!(
            orders.checks[0].expression.contains("total"),
            "{:?}",
            orders.checks
        );
        assert_eq!(
            index(orders, "orders_customer").columns,
            ["customer_id", "total"]
        );
        let trigger = &orders.triggers[0];
        assert_eq!(
            (
                trigger.name.as_str(),
                trigger.timing.as_str(),
                trigger.events.as_slice()
            ),
            ("orders_touch", "BEFORE", &["INSERT".to_string()][..])
        );
        let routines: Vec<_> = schema
            .routines
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.kind,
                    r.arguments.as_str(),
                    r.returns.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            routines,
            [
                (
                    "order_count",
                    RoutineKind::Function,
                    format!("customer {int}").as_str(),
                    Some(int)
                ),
                (
                    "purge",
                    RoutineKind::Procedure,
                    format!("IN days {int}").as_str(),
                    None
                )
            ]
        );

        let orders_ddl = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Table("orders".into()),
        )
        .unwrap();
        assert!(
            orders_ddl.starts_with("CREATE TABLE `orders`"),
            "{orders_ddl}"
        );
        assert!(
            orders_ddl.contains("CONSTRAINT `orders_customer_fk` FOREIGN KEY"),
            "{orders_ddl}"
        );
        // MariaDB keeps the trigger's statement as it was typed.
        let trigger = if mariadb {
            "TRIGGER phpide_intro.orders_touch"
        } else {
            "TRIGGER `orders_touch`"
        };
        assert!(orders_ddl.contains(trigger), "{orders_ddl}");
        let view = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::View("big_orders".into()),
        )
        .unwrap();
        assert!(
            view.contains("VIEW `phpide_intro`.`big_orders` AS"),
            "{view}"
        );
        let purge = ddl(
            &mut *session,
            "phpide_intro",
            &ObjectRef::Routine {
                name: "purge".into(),
                kind: RoutineKind::Procedure,
                arguments: String::new(),
            },
        )
        .unwrap();
        assert!(purge.contains("PROCEDURE `purge`"), "{purge}");

        run(&mut *session, &["DROP DATABASE phpide_intro"]);
    }
}
