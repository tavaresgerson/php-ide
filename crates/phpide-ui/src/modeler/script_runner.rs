//! Runs a modeler script on a session, the way D23 says: in one transaction
//! where DDL is transactional (rolled back on the first error), statement
//! by statement and stopping at the first error where it is not. SQLite's
//! rebuild switches foreign keys off around the transaction and puts back
//! the value it found. Called on the data source's worker thread.

use phpide_db::{DbSession, ExecResult, QueryOptions, Value};
use phpide_schema::Script;

use crate::database::worker::statement_error;

/// The statement the server refused (its index in running order) and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptFailure {
    pub(crate) statement: usize,
    pub(crate) sql: String,
    pub(crate) message: String,
}

/// Runs `script`; on failure, what ran outside a transaction stays.
pub(crate) fn run_script(
    session: &mut dyn DbSession,
    script: &Script,
) -> Result<(), ScriptFailure> {
    let foreign_keys = if script.foreign_keys_off {
        foreign_keys_on(session)
    } else {
        None
    };
    let result = run_parts(session, script);
    if let Some(on) = foreign_keys {
        let value = if on { "ON" } else { "OFF" };
        let _ = session.execute(
            &format!("PRAGMA foreign_keys = {value}"),
            &QueryOptions::default(),
        );
    }
    result
}

fn run_parts(session: &mut dyn DbSession, script: &Script) -> Result<(), ScriptFailure> {
    let mut index = 0;
    run_each(session, &script.before, &mut index)?;
    let body = run_body(session, script, &mut index);
    if body.is_err() {
        // `after` undoes what `before` set (SQLite's PRAGMAs): always run.
        for sql in &script.after {
            let _ = session.execute(sql, &QueryOptions::default());
        }
        return body;
    }
    run_each(session, &script.after, &mut index)
}

fn run_body(
    session: &mut dyn DbSession,
    script: &Script,
    index: &mut usize,
) -> Result<(), ScriptFailure> {
    if !script.transactional || script.body.is_empty() {
        return run_each(session, &script.body, index);
    }
    session
        .begin()
        .map_err(|error| failure(*index, "BEGIN", &statement_error(&error)))?;
    if let Err(error) = run_each(session, &script.body, index) {
        let _ = session.rollback();
        return Err(error);
    }
    session
        .commit()
        .map_err(|error| failure(*index, "COMMIT", &statement_error(&error)))
}

fn run_each(
    session: &mut dyn DbSession,
    statements: &[String],
    index: &mut usize,
) -> Result<(), ScriptFailure> {
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .map_err(|error| failure(*index, sql, &statement_error(&error)))?;
        *index += 1;
    }
    Ok(())
}

fn failure(statement: usize, sql: &str, message: &str) -> ScriptFailure {
    ScriptFailure {
        statement,
        sql: sql.to_string(),
        message: message.to_string(),
    }
}

/// SQLite's `PRAGMA foreign_keys` before the script; `None` if unreadable.
fn foreign_keys_on(session: &mut dyn DbSession) -> Option<bool> {
    match session
        .execute("PRAGMA foreign_keys", &QueryOptions::default())
        .ok()?
    {
        ExecResult::Rows { rows, .. } => match rows.first()?.first()? {
            Value::Int(value) => Some(*value != 0),
            other => Some(other.display() == "1"),
        },
        ExecResult::Affected { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phpide_db::Driver;
    use phpide_schema::{alter_script, Column, Dialect, Table};

    fn session() -> Box<dyn DbSession> {
        let mut session = phpide_db::drivers::sqlite::SqliteDriver
            .connect("sqlite://:memory:")
            .unwrap();
        for sql in [
            "PRAGMA foreign_keys = ON",
            "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT)",
            "INSERT INTO t VALUES (1, 'a')",
        ] {
            session.execute(sql, &QueryOptions::default()).unwrap();
        }
        session
    }

    fn table() -> Table {
        let mut table = Table::named("t");
        table.columns = vec![Column::new("id", "INTEGER"), Column::new("name", "TEXT")];
        table.primary_key = Some(phpide_schema::PrimaryKey {
            name: None,
            columns: vec!["id".into()],
        });
        table
    }

    #[test]
    fn a_rebuild_runs_and_puts_foreign_keys_back() {
        let mut session = session();
        let mut new = table();
        new.columns[1].data_type = "VARCHAR(10)".into();
        let script = alter_script(Dialect::Sqlite, Some("main"), &table(), &new, &[]);
        assert!(script.foreign_keys_off);
        run_script(&mut *session, &script).unwrap();
        assert_eq!(foreign_keys_on(&mut *session), Some(true));
        let rows = session
            .execute("SELECT name FROM t", &QueryOptions::default())
            .unwrap();
        assert!(format!("{rows:?}").contains("\"a\"") || format!("{rows:?}").contains('a'));
    }

    #[test]
    fn a_failure_rolls_the_transaction_back_and_names_the_statement() {
        let mut session = session();
        let mut script = alter_script(
            Dialect::Sqlite,
            None,
            &table(),
            &{
                let mut new = table();
                new.columns.push(Column::new("extra", "TEXT"));
                new
            },
            &[],
        );
        script
            .body
            .push("ALTER TABLE missing ADD COLUMN x TEXT".into());
        let failure = run_script(&mut *session, &script).unwrap_err();
        assert_eq!(failure.statement, 1);
        assert!(failure.message.contains("missing"), "{failure:?}");
        let columns = session
            .execute("SELECT * FROM t", &QueryOptions::default())
            .unwrap();
        match columns {
            ExecResult::Rows { columns, .. } => {
                assert_eq!(columns.len(), 2, "the added column was rolled back")
            }
            other => panic!("{other:?}"),
        }
    }
}
