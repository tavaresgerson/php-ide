//! Dump and restore made by the IDE (L-40), for the servers whose own tools
//! it does not run (SQL Server, Oracle, ClickHouse): an SQL script with the
//! structure (the `CREATE` statements of the catalog, as Generate DDL writes
//! them) and the data (`INSERT`s), read back statement by statement.
//!
//! - Sequences first, then the tables (each after the tables its foreign
//!   keys point at), views and routines; the data of each table in the same
//!   order. "Drop objects first" writes the `DROP`s, in the reverse order.
//! - SQL Server: statements end with `GO`; an identity column gets its
//!   values with `SET IDENTITY_INSERT`. Oracle: an `ALWAYS` identity column
//!   takes the values `BY DEFAULT` while the rows go in, and every identity
//!   goes on after the highest value. Computed columns are left out.
//! - The restore runs the statements in order, in one transaction where the
//!   server has them (Oracle commits each `CREATE`; ClickHouse has none).

use std::io::Write;

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::{DbSession, DriverKind, ExecResult, QueryOptions};
use crate::grid::{qualified, quote_ident, sql_literal};
use crate::introspect::{self, ObjectRef, Table, TableKind};
use crate::tools::Content;
use crate::value::Value;

/// Whether the IDE makes the dumps of `kind` itself.
pub fn supported(kind: DriverKind) -> bool {
    matches!(
        kind,
        DriverKind::SqlServer | DriverKind::Oracle | DriverKind::ClickHouse
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpOptions {
    /// The schema (SQL Server, Oracle) or database (ClickHouse); `None`:
    /// the session's own.
    pub schema: Option<String>,
    /// Tables (all when empty).
    pub tables: Vec<String>,
    pub content: Content,
    /// `DROP` before the `CREATE`s.
    pub clean: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DumpReport {
    pub objects: usize,
    pub tables: usize,
    pub rows: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub statements: usize,
}

fn dump_error(message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "db.dump",
        ErrorKind::Other,
        message.into(),
        action.to_string(),
    )
}

fn cancelled() -> IdeError {
    IdeError::new(
        Component::Db,
        "db.dump",
        ErrorKind::Cancelled,
        "stopped",
        "run it again",
    )
}

/// Writes a statement and the end the dialect reads it by.
fn statement(out: &mut dyn Write, kind: DriverKind, sql: &str) -> std::io::Result<()> {
    let sql = sql.trim_end();
    match kind {
        DriverKind::SqlServer => {
            let sql = sql.trim_end_matches(';').trim_end();
            writeln!(out, "{sql}\nGO")
        }
        // A PL/SQL unit ends with `/` (Generate DDL writes it already).
        DriverKind::Oracle if sql.ends_with('/') => writeln!(out, "{sql}"),
        DriverKind::Oracle if plsql(sql) => writeln!(out, "{sql}\n/"),
        _ if sql.ends_with(';') => writeln!(out, "{sql}"),
        _ => writeln!(out, "{sql};"),
    }
}

/// An Oracle PL/SQL unit (it runs to a `/` line).
fn plsql(sql: &str) -> bool {
    let upper = sql.trim_start().to_ascii_uppercase();
    let words: Vec<&str> = upper.split_whitespace().take(5).collect();
    let after_create = match words.as_slice() {
        ["CREATE", "OR", "REPLACE", rest @ ..] => rest.to_vec(),
        ["CREATE", rest @ ..] => rest.to_vec(),
        ["BEGIN", ..] | ["DECLARE", ..] => return true,
        _ => return false,
    };
    let after = match after_create.as_slice() {
        ["EDITIONABLE" | "NONEDITIONABLE", rest @ ..] => rest.to_vec(),
        rest => rest.to_vec(),
    };
    matches!(
        after.first(),
        Some(&("FUNCTION" | "PROCEDURE" | "PACKAGE" | "TRIGGER" | "TYPE"))
    )
}

/// The tables, each after the ones its foreign keys point at (a cycle
/// keeps the catalog's order).
fn ordered<'a>(tables: &[&'a Table]) -> Vec<&'a Table> {
    let mut left: Vec<&Table> = tables.to_vec();
    let mut out: Vec<&Table> = Vec::new();
    while !left.is_empty() {
        let ready = left.iter().position(|table| {
            table.foreign_keys.iter().all(|key| {
                key.referenced_table == table.name
                    || out.iter().any(|done| done.name == key.referenced_table)
                    || !left.iter().any(|other| other.name == key.referenced_table)
            })
        });
        out.push(left.remove(ready.unwrap_or(0)));
    }
    out
}

fn ddl_text(
    session: &mut dyn DbSession,
    schema: &str,
    object: &ObjectRef,
) -> Result<String, IdeError> {
    introspect::ddl(session, schema, object)
}

/// Writes the dump of `options` to `out`; `progress` hears what is being
/// done, and stops it by answering `false`.
pub fn dump(
    session: &mut dyn DbSession,
    options: &DumpOptions,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(&str) -> bool,
) -> Result<DumpReport, IdeError> {
    let kind = session.kind();
    if !supported(kind) {
        return Err(dump_error(
            format!("{kind:?} is dumped with its own tools"),
            "use Dump with the server's tools",
        ));
    }
    let io = |error: std::io::Error| {
        dump_error(
            "the dump file could not be written",
            "check the file and the disk",
        )
        .with_detail(error.to_string())
    };
    let schema_name = match &options.schema {
        Some(schema) => schema.clone(),
        None => introspect::list_schemas(session)?
            .current
            .ok_or_else(|| dump_error("the session has no default schema", "choose a schema"))?,
    };
    let schema = introspect::read_schema(session, &schema_name)?;
    let only = |name: &str| options.tables.is_empty() || options.tables.iter().any(|t| t == name);
    let tables: Vec<&Table> = schema
        .tables
        .iter()
        .filter(|table| table.kind == TableKind::Table && only(&table.name))
        .collect();
    let tables = ordered(&tables);
    let whole = options.tables.is_empty();
    let views: Vec<&Table> = if whole {
        schema
            .tables
            .iter()
            .filter(|table| table.kind != TableKind::Table)
            .collect()
    } else {
        Vec::new()
    };
    let structure = options.content != Content::DataOnly;
    let data = options.content != Content::SchemaOnly;
    let mut report = DumpReport::default();
    let target = |name: &str| qualified(kind, Some(&schema_name), name);
    writeln!(
        out,
        "-- {} dump of {schema_name}, made by PHP IDE\n",
        match kind {
            DriverKind::SqlServer => "SQL Server",
            DriverKind::Oracle => "Oracle",
            _ => "ClickHouse",
        }
    )
    .map_err(io)?;
    // Objects made for columns (Oracle's identity sequences) are not the
    // user's.
    let sequences: Vec<&str> = if whole {
        schema
            .sequences
            .iter()
            .map(|sequence| sequence.name.as_str())
            .filter(|name| !name.starts_with("ISEQ$$"))
            .collect()
    } else {
        Vec::new()
    };

    if structure && options.clean {
        for view in views.iter().rev() {
            let what = if view.kind == TableKind::MaterializedView && kind == DriverKind::Oracle {
                "MATERIALIZED VIEW"
            } else {
                "VIEW"
            };
            statement(out, kind, &drop(kind, what, &target(&view.name))).map_err(io)?;
        }
        for table in tables.iter().rev() {
            let sql = match kind {
                DriverKind::Oracle => format!(
                    "BEGIN EXECUTE IMMEDIATE 'DROP TABLE {} CASCADE CONSTRAINTS PURGE'; \
                     EXCEPTION WHEN OTHERS THEN IF SQLCODE != -942 THEN RAISE; END IF; END;",
                    target(&table.name).replace('\'', "''")
                ),
                _ => drop(kind, "TABLE", &target(&table.name)),
            };
            statement(out, kind, &sql).map_err(io)?;
        }
        for name in sequences.iter().rev() {
            if kind == DriverKind::Oracle {
                let sql = format!(
                    "BEGIN EXECUTE IMMEDIATE 'DROP SEQUENCE {}'; \
                     EXCEPTION WHEN OTHERS THEN IF SQLCODE != -2289 THEN RAISE; END IF; END;",
                    target(name).replace('\'', "''")
                );
                statement(out, kind, &sql).map_err(io)?;
            } else {
                statement(out, kind, &drop(kind, "SEQUENCE", &target(name))).map_err(io)?;
            }
        }
        writeln!(out).map_err(io)?;
    }
    if structure {
        for name in &sequences {
            if !progress(&format!("sequence {name}")) {
                return Err(cancelled());
            }
            let sql = ddl_text(
                session,
                &schema_name,
                &ObjectRef::Sequence(name.to_string()),
            )?;
            write_ddl(out, kind, &sql).map_err(io)?;
            report.objects += 1;
        }
        for table in &tables {
            if !progress(&format!("table {}", table.name)) {
                return Err(cancelled());
            }
            let sql = ddl_text(session, &schema_name, &ObjectRef::Table(table.name.clone()))?;
            write_ddl(out, kind, &sql).map_err(io)?;
            report.objects += 1;
        }
    }
    if data {
        for table in &tables {
            if !progress(&format!("data of {}", table.name)) {
                return Err(cancelled());
            }
            report.rows += table_data(session, kind, &target(&table.name), table, out, progress)?;
            report.tables += 1;
        }
    }
    if structure {
        for view in &views {
            if !progress(&format!("view {}", view.name)) {
                return Err(cancelled());
            }
            let object = if view.kind == TableKind::MaterializedView {
                ObjectRef::MaterializedView(view.name.clone())
            } else {
                ObjectRef::View(view.name.clone())
            };
            let sql = ddl_text(session, &schema_name, &object)?;
            write_ddl(out, kind, &sql).map_err(io)?;
            report.objects += 1;
        }
        if whole {
            for routine in &schema.routines {
                if !progress(&format!("routine {}", routine.name)) {
                    return Err(cancelled());
                }
                let object = ObjectRef::Routine {
                    name: routine.name.clone(),
                    kind: routine.kind,
                    arguments: routine.arguments.clone(),
                };
                let sql = ddl_text(session, &schema_name, &object)?;
                write_ddl(out, kind, &sql).map_err(io)?;
                report.objects += 1;
            }
        }
    }
    out.flush().map_err(io)?;
    Ok(report)
}

fn drop(kind: DriverKind, what: &str, name: &str) -> String {
    match kind {
        DriverKind::SqlServer | DriverKind::ClickHouse => format!("DROP {what} IF EXISTS {name}"),
        _ => format!("DROP {what} {name}"),
    }
}

/// Generate DDL's text, statement by statement in the dialect's ends.
fn write_ddl(out: &mut dyn Write, kind: DriverKind, sql: &str) -> std::io::Result<()> {
    for part in phpide_sql::split_statements(sql, kind.dialect()) {
        let part = part.trim();
        if !part.is_empty() {
            statement(out, kind, part)?;
        }
    }
    writeln!(out)
}

/// The rows of a table as `INSERT`s; how many.
fn table_data(
    session: &mut dyn DbSession,
    kind: DriverKind,
    name: &str,
    table: &Table,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(&str) -> bool,
) -> Result<u64, IdeError> {
    let computed =
        |column: &introspect::Column| column.generated.is_some() && !column.auto_increment;
    let columns: Vec<&introspect::Column> = table
        .columns
        .iter()
        .filter(|column| !computed(column))
        .collect();
    if columns.is_empty() {
        return Ok(0);
    }
    let list = columns
        .iter()
        .map(|column| quote_ident(kind, &column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let identity: Vec<&introspect::Column> = columns
        .iter()
        .copied()
        .filter(|column| column.auto_increment)
        .collect();
    let mut written = 0u64;
    let mut failure = None;
    let mut stopped = false;
    let per_statement = match kind {
        DriverKind::Oracle => 1,
        // SQL Server takes up to 1000 rows in one VALUES.
        _ => 500,
    };
    let mut pending: Vec<String> = Vec::new();
    let flush = |pending: &mut Vec<String>, out: &mut dyn Write| -> std::io::Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "INSERT INTO {name} ({list}) VALUES {}",
            pending.join(",\n  ")
        );
        pending.clear();
        statement(out, kind, &sql)
    };
    let io = |error: std::io::Error| {
        dump_error(
            "the dump file could not be written",
            "check the file and the disk",
        )
        .with_detail(error.to_string())
    };
    let before = |out: &mut dyn Write| -> std::io::Result<()> {
        match kind {
            DriverKind::SqlServer if !identity.is_empty() => {
                statement(out, kind, &format!("SET IDENTITY_INSERT {name} ON"))
            }
            DriverKind::Oracle => {
                for column in &identity {
                    if column
                        .generated
                        .as_deref()
                        .is_some_and(|g| g.contains("ALWAYS"))
                    {
                        statement(
                            out,
                            kind,
                            &format!(
                                "ALTER TABLE {name} MODIFY ({} GENERATED BY DEFAULT AS IDENTITY)",
                                quote_ident(kind, &column.name)
                            ),
                        )?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    };
    let after = |out: &mut dyn Write| -> std::io::Result<()> {
        match kind {
            DriverKind::SqlServer if !identity.is_empty() => {
                statement(out, kind, &format!("SET IDENTITY_INSERT {name} OFF"))
            }
            DriverKind::Oracle => {
                for column in &identity {
                    let how = if column
                        .generated
                        .as_deref()
                        .is_some_and(|g| g.contains("ALWAYS"))
                    {
                        "ALWAYS"
                    } else if column
                        .generated
                        .as_deref()
                        .is_some_and(|g| g.contains("ON NULL"))
                    {
                        "BY DEFAULT ON NULL"
                    } else {
                        "BY DEFAULT"
                    };
                    statement(
                        out,
                        kind,
                        &format!(
                            "ALTER TABLE {name} MODIFY ({} GENERATED {how} AS IDENTITY \
                             (START WITH LIMIT VALUE))",
                            quote_ident(kind, &column.name)
                        ),
                    )?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    };
    before(out).map_err(io)?;
    // ClickHouse writes each row as its own `VALUES` literal (arrays, maps,
    // tuples and all).
    let select = if kind == DriverKind::ClickHouse {
        format!("SELECT formatRow('Values', {list}) FROM {name}")
    } else {
        format!("SELECT {list} FROM {name}")
    };
    session.stream(&select, 500, &mut |_, rows| {
        for row in rows {
            let tuple = if kind == DriverKind::ClickHouse {
                row.first()
                    .map(|value| value.display().trim_end().to_string())
                    .unwrap_or_default()
            } else {
                let values = row
                    .iter()
                    .map(|value| literal(kind, value))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({values})")
            };
            pending.push(tuple);
            written += 1;
            if pending.len() >= per_statement {
                if let Err(error) = flush(&mut pending, out) {
                    failure = Some(error);
                    return false;
                }
            }
        }
        if !progress(&format!("data of {}: {written} row(s)", table.name)) {
            stopped = true;
            return false;
        }
        true
    })?;
    if let Some(error) = failure {
        return Err(io(error));
    }
    if stopped {
        return Err(cancelled());
    }
    flush(&mut pending, out).map_err(io)?;
    after(out).map_err(io)?;
    writeln!(out).map_err(io)?;
    Ok(written)
}

/// A value as a literal; Oracle's long texts in pieces (a string literal
/// takes 4000 bytes at most).
fn literal(kind: DriverKind, value: &Value) -> String {
    match value {
        Value::Text(text) if kind == DriverKind::Oracle && text.len() > 1000 => {
            let mut pieces = Vec::new();
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let mut cut = rest.len().min(1000);
                while !rest.is_char_boundary(cut) {
                    cut -= 1;
                }
                let (piece, after) = rest.split_at(cut);
                pieces.push(format!("TO_CLOB('{}')", piece.replace('\'', "''")));
                rest = after;
            }
            pieces.join(" || ")
        }
        other => sql_literal(kind, other),
    }
}

/// Runs a dump script: its statements in order, in one transaction where
/// the server has them (`all_or_nothing`); `progress` hears each one and
/// stops the restore by answering `false`.
pub fn restore(
    session: &mut dyn DbSession,
    script: &str,
    all_or_nothing: bool,
    progress: &mut dyn FnMut(usize, usize, &str) -> bool,
) -> Result<RestoreReport, IdeError> {
    let kind = session.kind();
    let statements: Vec<String> = phpide_sql::split_statements(script, kind.dialect())
        .into_iter()
        .map(|sql| sql.trim().to_string())
        .filter(|sql| !sql.is_empty() && !only_comments(sql))
        .collect();
    let transaction = all_or_nothing && kind != DriverKind::ClickHouse && !session.in_transaction();
    if transaction {
        session.begin()?;
    }
    let mut report = RestoreReport::default();
    let total = statements.len();
    for (index, sql) in statements.iter().enumerate() {
        let first_line = sql.lines().next().unwrap_or_default();
        if !progress(index + 1, total, first_line) {
            if transaction {
                let _ = session.rollback();
            }
            return Err(cancelled());
        }
        if let Err(error) = session.execute(sql, &QueryOptions::default()) {
            if transaction {
                let _ = session.rollback();
            }
            let mut error = error;
            error.message = format!(
                "statement {} of {total} failed: {}",
                index + 1,
                error.message
            );
            return Err(error);
        }
        report.statements += 1;
    }
    if transaction && session.in_transaction() {
        session.commit()?;
    }
    Ok(report)
}

fn only_comments(sql: &str) -> bool {
    sql.lines()
        .map(str::trim)
        .all(|line| line.is_empty() || line.starts_with("--"))
}

/// What a query answered, as rows (tests and callers that read).
#[allow(dead_code)]
fn rows(session: &mut dyn DbSession, sql: &str) -> Result<Vec<Vec<Value>>, IdeError> {
    match session.execute(sql, &QueryOptions::default())? {
        ExecResult::Rows { rows, .. } => Ok(rows),
        ExecResult::Affected { .. } => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::remote;

    #[test]
    fn plsql_units_end_with_a_slash() {
        let mut out = Vec::new();
        statement(
            &mut out,
            DriverKind::Oracle,
            "CREATE OR REPLACE PROCEDURE p AS BEGIN NULL; END;",
        )
        .unwrap();
        statement(&mut out, DriverKind::Oracle, "CREATE TABLE t (a NUMBER);").unwrap();
        statement(&mut out, DriverKind::SqlServer, "CREATE TABLE t (a int);").unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "CREATE OR REPLACE PROCEDURE p AS BEGIN NULL; END;\n/\nCREATE TABLE t (a NUMBER);\nCREATE TABLE t (a int)\nGO\n"
        );
        assert!(plsql("CREATE OR REPLACE EDITIONABLE TRIGGER x"));
        assert!(!plsql("CREATE VIEW v AS SELECT 1 FROM dual"));
    }

    #[test]
    fn long_oracle_texts_go_in_pieces() {
        let text = format!("{}'é", "x".repeat(1500));
        let sql = literal(DriverKind::Oracle, &Value::Text(text));
        assert!(sql.starts_with("TO_CLOB('xxx"));
        assert!(sql.ends_with("''é')"), "{sql}");
        assert_eq!(sql.matches("TO_CLOB(").count(), 2);
        assert_eq!(
            literal(DriverKind::Oracle, &Value::Text("a'b".into())),
            "'a''b'"
        );
    }

    #[test]
    fn tables_come_after_the_ones_they_point_at() {
        let table = |name: &str, points_at: &[&str]| Table {
            name: name.into(),
            kind: TableKind::Table,
            comment: None,
            columns: Vec::new(),
            primary_key: None,
            foreign_keys: points_at
                .iter()
                .map(|target| introspect::ForeignKey {
                    name: None,
                    columns: vec!["x".into()],
                    referenced_schema: None,
                    referenced_table: target.to_string(),
                    referenced_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: None,
                    definition: None,
                })
                .collect(),
            indexes: Vec::new(),
            checks: Vec::new(),
            triggers: Vec::new(),
        };
        let (lines, orders, customers, tree) = (
            table("lines", &["orders"]),
            table("orders", &["customers"]),
            table("customers", &[]),
            table("tree", &["tree"]),
        );
        let names: Vec<&str> = ordered(&[&lines, &orders, &tree, &customers])
            .iter()
            .map(|table| table.name.as_str())
            .collect();
        assert_eq!(names, ["tree", "customers", "orders", "lines"]);
    }

    /// Dump, drop, restore on a real server: the same rows come back.
    fn round_trip(url: &str, setup: &[&str], tables: &[&str], order_by: &str) {
        let mut s = remote::connect(url).unwrap();
        let run = |s: &mut Box<dyn DbSession>, sql: &str| {
            s.execute(sql, &QueryOptions::default())
                .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        };
        for sql in setup.iter().filter(|sql| !sql.starts_with("-- next:")) {
            run(&mut s, sql);
        }
        let read = |s: &mut Box<dyn DbSession>| -> Vec<Vec<Vec<String>>> {
            tables
                .iter()
                .map(|table| {
                    rows(
                        &mut **s,
                        &format!("SELECT * FROM {table} ORDER BY {order_by}"),
                    )
                    .unwrap()
                    .iter()
                    .map(|row| row.iter().map(Value::display).collect())
                    .collect()
                })
                .collect()
        };
        let before = read(&mut s);
        let options = DumpOptions {
            schema: None,
            tables: tables.iter().map(|t| t.to_string()).collect(),
            content: Content::All,
            clean: true,
        };
        let mut script = Vec::new();
        let report = dump(&mut *s, &options, &mut script, &mut |_| true)
            .unwrap_or_else(|e| panic!("{url}: {e:?}"));
        assert_eq!(report.tables, tables.len(), "{url}");
        let script = String::from_utf8(script).unwrap();
        // The rows go away; the restore brings the tables and rows back.
        run(
            &mut s,
            &format!("DELETE FROM {} WHERE 1 = 1", tables[tables.len() - 1]),
        );
        let restored = restore(&mut *s, &script, true, &mut |_, _, _| true)
            .unwrap_or_else(|e| panic!("{url}: {e:?}\n{script}"));
        assert!(restored.statements > 0);
        assert_eq!(read(&mut s), before, "{url}\n{script}");
        // An identity goes on after the rows restored.
        if let Some(insert) = setup.iter().find(|sql| sql.starts_with("-- next:")) {
            run(&mut s, insert.trim_start_matches("-- next:"));
        }
    }

    #[test]
    fn real_sqlserver_dump_and_restore() {
        let Ok(url) = std::env::var("PHPIDE_TEST_SQLSERVER_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_SQLSERVER_URL missing; dump not checked");
            return;
        };
        round_trip(
            &url,
            &[
                "DROP TABLE IF EXISTS dump_line",
                "DROP TABLE IF EXISTS dump_order",
                "CREATE TABLE dump_order (id INT IDENTITY(1,1) PRIMARY KEY, \
                 name NVARCHAR(40), price DECIMAL(10,2), at DATETIME2, \
                 doubled AS price * 2, data VARBINARY(10))",
                "CREATE TABLE dump_line (id INT PRIMARY KEY, \
                 order_id INT REFERENCES dump_order(id), note NVARCHAR(MAX))",
                "INSERT INTO dump_order (name, price, at, data) VALUES \
                 (N'Ana ''A'' é', 10.5, '2024-01-02 03:04:05', 0x00FF), (NULL, NULL, NULL, NULL)",
                "INSERT INTO dump_line VALUES (1, 1, N'first'), (2, 2, NULL)",
                "-- next:INSERT INTO dump_order (name) VALUES (N'after')",
            ],
            &["dump_order", "dump_line"],
            "1",
        );
    }

    #[test]
    fn real_clickhouse_dump_and_restore() {
        let Ok(url) = std::env::var("PHPIDE_TEST_CLICKHOUSE_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_CLICKHOUSE_URL missing; dump not checked");
            return;
        };
        round_trip(
            &url,
            &[
                "DROP TABLE IF EXISTS dump_events",
                "CREATE TABLE dump_events (id UInt32, name String, at DateTime, \
                 tags Array(String), ok Bool, amount Nullable(Decimal(10,2))) \
                 ENGINE = MergeTree ORDER BY id",
                "INSERT INTO dump_events VALUES (1, 'Ana \\'A\\' é', '2024-01-02 03:04:05', \
                 ['a','b'], true, 10.5), (2, '', '2000-01-01 00:00:00', [], false, NULL)",
            ],
            &["dump_events"],
            "id",
        );
    }

    #[test]
    fn real_oracle_dump_and_restore() {
        let Ok(url) = std::env::var("PHPIDE_TEST_ORACLE_URL") else {
            eprintln!("SKIPPED: PHPIDE_TEST_ORACLE_URL missing; dump not checked");
            return;
        };
        round_trip(
            &url,
            &[
                "BEGIN EXECUTE IMMEDIATE 'DROP TABLE dump_line PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;",
                "BEGIN EXECUTE IMMEDIATE 'DROP TABLE dump_order PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;",
                "CREATE TABLE dump_order (id NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
                 name VARCHAR2(40), price NUMBER(10,2), at DATE, data RAW(10))",
                "CREATE TABLE dump_line (id NUMBER PRIMARY KEY, \
                 order_id NUMBER REFERENCES dump_order(id), note CLOB)",
                "INSERT INTO dump_order (name, price, at, data) VALUES \
                 ('Ana ''A'' é', 10.5, DATE '2024-01-02', HEXTORAW('00FF'))",
                "INSERT INTO dump_order (name) VALUES (NULL)",
                "INSERT INTO dump_line VALUES (1, 1, 'first')",
                "INSERT INTO dump_line VALUES (2, 2, NULL)",
                "COMMIT",
                "-- next:INSERT INTO dump_order (name) VALUES ('after')",
            ],
            &["DUMP_ORDER", "DUMP_LINE"],
            "1",
        );
    }
}
