//! The servers of the round trips (24.3, 37.5): SQLite in memory always,
//! PostgreSQL, MySQL and MariaDB when `scripts/db-test-servers.sh` set
//! their variables.
#![allow(dead_code)]

use phpide_db::drivers::{remote::driver_for, sqlite::SqliteDriver};
use phpide_db::{introspect, DbSession, Driver, QueryOptions};
use phpide_schema::catalog::table_from_catalog;
use phpide_schema::{diff_tables, Dialect, Script, Table};

pub struct Target {
    pub dialect: Dialect,
    pub session: Box<dyn DbSession>,
    pub schema: String,
}

/// SQLite in memory and the servers configured, each with `schema` empty
/// (one schema per test: the tests run in parallel).
pub fn targets(schema: &str) -> Vec<Target> {
    let mut found = vec![Target {
        dialect: Dialect::Sqlite,
        session: SqliteDriver.connect("sqlite://:memory:").unwrap(),
        schema: "main".into(),
    }];
    for variable in [
        "PHPIDE_TEST_POSTGRES_URL",
        "PHPIDE_TEST_MYSQL_URL",
        "PHPIDE_TEST_MARIADB_URL",
    ] {
        let Ok(url) = std::env::var(variable) else {
            eprintln!("BLOCKED: {variable} missing; the round trip is not checked there");
            continue;
        };
        let driver = driver_for(&url).unwrap();
        let dialect = match variable {
            "PHPIDE_TEST_POSTGRES_URL" => Dialect::PostgreSql,
            _ if driver.test(&url).unwrap().starts_with("MariaDB") => Dialect::MariaDb,
            _ => Dialect::MySql,
        };
        let mut session = driver.connect(&url).unwrap();
        let (drop, create) = if dialect == Dialect::PostgreSql {
            (
                format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
                format!("CREATE SCHEMA {schema}"),
            )
        } else {
            (
                format!("DROP DATABASE IF EXISTS {schema}"),
                format!("CREATE DATABASE {schema}"),
            )
        };
        sql(&mut *session, &drop);
        sql(&mut *session, &create);
        found.push(Target {
            dialect,
            session,
            schema: schema.into(),
        });
    }
    found
}

impl Drop for Target {
    /// Leaves the server as it was: the gates of the IDE list its schemas,
    /// and a long list pushes their rows out of sight.
    fn drop(&mut self) {
        let statement = match self.dialect {
            Dialect::Sqlite => return,
            Dialect::PostgreSql => format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema),
            Dialect::MySql | Dialect::MariaDb => format!("DROP DATABASE IF EXISTS {}", self.schema),
        };
        let _ = self.session.execute(&statement, &QueryOptions::default());
    }
}

pub fn sql(session: &mut dyn DbSession, statement: &str) {
    session
        .execute(statement, &QueryOptions::default())
        .unwrap_or_else(|error| panic!("{statement}: {error:?}"));
}

impl Target {
    /// Runs a script the way D23 says: a transaction where DDL is
    /// transactional, PRAGMAs outside it.
    pub fn run(&mut self, script: &Script) {
        let session = &mut *self.session;
        script
            .before
            .iter()
            .for_each(|statement| sql(session, statement));
        if script.transactional {
            session.begin().unwrap();
        }
        for statement in &script.body {
            if let Err(error) = session.execute(statement, &QueryOptions::default()) {
                panic!(
                    "{}: {statement}\n{error:?}\n\n{}",
                    self.dialect.label(),
                    script.text()
                );
            }
        }
        if script.transactional {
            session.commit().unwrap();
        }
        script
            .after
            .iter()
            .for_each(|statement| sql(session, statement));
    }

    pub fn read(&mut self, name: &str) -> Table {
        let table = introspect::read_table(&mut *self.session, &self.schema, name)
            .unwrap()
            .unwrap_or_else(|| panic!("{}: no table {name}", self.dialect.label()));
        table_from_catalog(self.dialect, &self.schema, &table)
    }

    pub fn schema(&self) -> Option<&str> {
        Some(&self.schema)
    }

    pub fn count(&mut self, table: &str) -> String {
        let query = format!(
            "SELECT COUNT(*) FROM {}.{}",
            self.dialect.quote(&self.schema),
            self.dialect.quote(table)
        );
        match self
            .session
            .execute(&query, &QueryOptions::default())
            .unwrap()
        {
            phpide_db::ExecResult::Rows { rows, .. } => format!("{:?}", rows[0][0]),
            other => panic!("{other:?}"),
        }
    }

    /// The table read back must be the expected model.
    pub fn assert_reads_as(&mut self, expected: &Table, step: &str) -> Table {
        let actual = self.read(&expected.name);
        let changes = diff_tables(expected, &actual, &[]);
        assert!(
            changes.is_empty(),
            "{} after {step}: {changes:#?}\nexpected {expected:#?}\nread {actual:#?}",
            self.dialect.label()
        );
        actual
    }
}
