//! phpide-db — Database Tools (REQUISITOS §10): drivers, segredos, data
//! sources, introspection, console, grade e edição transacional.
//!
//! Ondas 1 e 2: modelo e UI com SQLite, PostgreSQL e MariaDB reais. Onda 3
//! (administração avançada e outros SGBDs) permanece fora do recorte.

pub mod catalog_cache;
pub mod console;
pub mod console_store;
pub mod contracts;
pub mod datasource;
pub mod edit;
pub mod env_detect;
pub mod formats;
pub mod grid;
pub mod introspect;
pub mod plan;
pub mod secrets;
pub mod statements;
pub mod tls;
pub mod tunnel;
pub mod value;

pub mod drivers {
    pub mod fake;
    pub mod mysql;
    pub mod postgres;
    pub mod remote;
    pub mod sqlite;
}

pub use console::{ConsoleSession, History};
pub use contracts::*;
pub use datasource::{DataSource, DataSourceStore};
pub use edit::{preview_dml, PendingChanges};
pub use grid::{paginate, GridPage};
pub use statements::{split_statements, statement_at, statement_ranges};
pub use value::Value;

/// The servers of the tests that need real ones (`scripts/db-test-servers.sh`).
#[cfg(test)]
pub(crate) mod test_servers {
    /// MySQL and MariaDB, the ones configured; the others are reported.
    pub(crate) fn mysql_family(what: &str) -> Vec<String> {
        ["PHPIDE_TEST_MYSQL_URL", "PHPIDE_TEST_MARIADB_URL"]
            .into_iter()
            .filter_map(|variable| match std::env::var(variable) {
                Ok(url) => Some(url),
                Err(_) => {
                    eprintln!("BLOCKED: {variable} missing; {what} not checked there");
                    None
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    //! Gates de modelo e integração dos três drivers reais e do fake.

    use super::drivers::fake::FakeDriver;
    use super::*;

    fn sqlite_memory_with_data() -> Box<dyn DbSession> {
        let d = drivers::sqlite::SqliteDriver::boxed();
        let mut s = d.connect("sqlite://:memory:").unwrap();
        s.execute(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, saldo REAL, blob BLOB, criado_em TEXT)",
            &QueryOptions::default(),
        )
        .unwrap();
        s.execute(
            "INSERT INTO users VALUES (1, 'ana', 10.5, X'CAFE', '2024-01-01'), (2, NULL, NULL, NULL, NULL)",
            &QueryOptions::default(),
        )
        .unwrap();
        s
    }

    #[test]
    fn gate_explorer_console_grid_sqlite_real() {
        let mut s = sqlite_memory_with_data();

        // Explorer/introspection (DB-003-01) + tipos preservados (DB-001-02).
        let meta = s.schema().unwrap();
        let users = meta.tables.iter().find(|t| t.name == "users").unwrap();
        assert_eq!(users.columns[0].name, "id");
        assert!(users.columns[0].primary_key);
        assert!(users.columns[1].nullable);

        // Console (DB-004-03) com identificação de statements (DB-004-02).
        let stmts = split_statements(
            "select id from users; select name from users;",
            DriverKind::Sqlite,
        );
        assert_eq!(stmts.len(), 2);
        let mut session = ConsoleSession::new(s);
        let r = session
            .run("SELECT id, name, saldo, blob, criado_em FROM users ORDER BY id")
            .unwrap();
        let ExecResult::Rows { columns, rows, .. } = r else {
            panic!("rows")
        };
        assert_eq!(columns.len(), 5);
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[1][1], Value::Null), "NULL preservado");
        assert!(matches!(rows[0][2], Value::Float(_)), "REAL preservado");
        assert!(matches!(rows[0][3], Value::Bytes(_)), "binário preservado");
        assert_eq!(rows[0][4].display(), "2024-01-01");
        assert_eq!(session.history.len(), 1);

        // Grade paginada read-only (DB-005-01/03): server-side LIMIT/ORDER.
        let mut raw = session.session;
        let page = paginate(
            &mut *raw,
            "users",
            0,
            1,
            &QueryOptions {
                order_by: Some(("name".into(), true)),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page.rows.len(), 1, "LIMIT 1 server-side");
        assert_eq!(page.offset, 0);
    }

    #[test]
    fn gate_fake_covers_contract_and_driver_swap() {
        // Aceite DB-001: driver fake cobre o contrato da UI sem banco.
        let d = FakeDriver::boxed();
        assert_eq!(d.kind(), DriverKind::Fake);
        let ping = d.test("fake://local").unwrap();
        assert!(ping.contains("ok"));
        let mut s = d.connect("fake://local").unwrap();
        let meta = s.schema().unwrap();
        assert_eq!(meta.tables[0].name, "users");
        let ExecResult::Rows { rows, .. } = s
            .execute("SELECT * FROM users", &QueryOptions::default())
            .unwrap()
        else {
            panic!("rows")
        };
        assert!(rows.iter().any(|r| r.iter().any(|v| v.is_null())));
        assert!(rows
            .iter()
            .any(|r| r.iter().any(|v| matches!(v, Value::Decimal(_)))));
        assert!(rows
            .iter()
            .any(|r| r.iter().any(|v| matches!(v, Value::Bytes(_)))));
    }

    #[test]
    fn gate_editing_transactional_sqlite_real() {
        let mut s = sqlite_memory_with_data();

        // Edição (DB-006-02) com Preview DML (DB-006-03) e pendentes/Revert.
        let mut p = PendingChanges::default();
        p.push(edit::CellChange {
            table: "users".into(),
            key: vec![("id".into(), Value::Int(1))],
            column: "name".into(),
            old: Value::Text("ana".into()),
            new: Value::Text("ana maria".into()),
        });
        let dml = preview_dml(&p, DriverKind::Sqlite);
        assert!(
            dml.contains("UPDATE \"users\" SET \"name\" = 'ana maria' WHERE \"id\" = 1 AND \"name\" = 'ana';"),
            "{dml}"
        );
        assert_eq!(edit::apply(&mut *s, &p).unwrap(), 1);
        let r = s
            .execute(
                "SELECT name FROM users WHERE id = 1",
                &QueryOptions::default(),
            )
            .unwrap();
        let ExecResult::Rows { rows, .. } = r else {
            panic!("rows")
        };
        assert_eq!(rows[0][0].display(), "ana maria");

        // Transação (DB-006-04): begin → mudança → rollback não persiste.
        s.begin().unwrap();
        assert!(s.in_transaction());
        let mut p2 = PendingChanges::default();
        p2.push(edit::CellChange {
            table: "users".into(),
            key: vec![("id".into(), Value::Int(2))],
            column: "name".into(),
            old: Value::Null,
            new: Value::Text("beto".into()),
        });
        edit::apply(&mut *s, &p2).unwrap();
        s.rollback().unwrap();
        let r = s
            .execute(
                "SELECT name FROM users WHERE id = 2",
                &QueryOptions::default(),
            )
            .unwrap();
        let ExecResult::Rows { rows, .. } = r else {
            panic!("rows")
        };
        assert!(rows[0][0].is_null(), "rollback desfaz a edição");

        // Conflito de concorrência (DB-006-05): chave inexistente → 0 linhas.
        let mut p3 = PendingChanges::default();
        p3.push(edit::CellChange {
            table: "users".into(),
            key: vec![("id".into(), Value::Int(999))],
            column: "name".into(),
            old: Value::Text("?".into()),
            new: Value::Text("x".into()),
        });
        let err = edit::apply(&mut *s, &p3).unwrap_err();
        assert!(err.message.contains("conflict"), "{err:?}");
    }

    #[test]
    fn gate_optimistic_concurrency_two_sqlite_sessions_and_null_old() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("concurrency.db").display());
        let driver = drivers::sqlite::SqliteDriver;
        let mut a = driver.connect(&url).unwrap();
        a.execute(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, age INTEGER)",
            &QueryOptions::default(),
        )
        .unwrap();
        a.execute(
            "INSERT INTO users VALUES (1, 'ana', NULL)",
            &QueryOptions::default(),
        )
        .unwrap();
        let mut b = driver.connect(&url).unwrap();
        let change = |old, new| {
            let mut pending = PendingChanges::default();
            pending.push(edit::CellChange {
                table: "users".into(),
                key: vec![("id".into(), Value::Int(1))],
                column: "name".into(),
                old,
                new,
            });
            pending
        };
        edit::apply(
            &mut *b,
            &change(Value::Text("ana".into()), Value::Text("bia".into())),
        )
        .unwrap();
        let error = edit::apply(
            &mut *a,
            &change(Value::Text("ana".into()), Value::Text("carla".into())),
        )
        .unwrap_err();
        assert!(error.message.contains("conflict"));
        let ExecResult::Rows { rows, .. } = b
            .execute(
                "SELECT name FROM users WHERE id = 1",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!(rows[0][0], Value::Text("bia".into()));

        let null_change = |old, new| {
            let mut pending = PendingChanges::default();
            pending.push(edit::CellChange {
                table: "users".into(),
                key: vec![("id".into(), Value::Int(1))],
                column: "age".into(),
                old,
                new,
            });
            pending
        };
        edit::apply(&mut *b, &null_change(Value::Null, Value::Int(42))).unwrap();
        edit::apply(&mut *a, &null_change(Value::Null, Value::Int(99))).unwrap_err();
        let ExecResult::Rows { rows, .. } = b
            .execute(
                "SELECT age FROM users WHERE id = 1",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!(rows[0][0], Value::Int(42));
    }

    #[test]
    fn gate_non_unique_key_and_multi_column_update_are_atomic() {
        let mut session = sqlite_memory_with_data();
        session
            .execute(
                "CREATE TABLE pairs (grp INTEGER, value TEXT)",
                &QueryOptions::default(),
            )
            .unwrap();
        session
            .execute(
                "INSERT INTO pairs VALUES (1, 'x'), (1, 'x')",
                &QueryOptions::default(),
            )
            .unwrap();
        let mut pending = PendingChanges::default();
        pending.push(edit::CellChange {
            table: "pairs".into(),
            key: vec![("grp".into(), Value::Int(1))],
            column: "value".into(),
            old: Value::Text("x".into()),
            new: Value::Text("y".into()),
        });
        let error = edit::apply(&mut *session, &pending).unwrap_err();
        assert!(error.message.contains("expected exactly 1"));
        let ExecResult::Rows { rows, .. } = session
            .execute("SELECT value FROM pairs", &QueryOptions::default())
            .unwrap()
        else {
            panic!("rows")
        };
        assert!(rows.iter().all(|row| row[0] == Value::Text("x".into())));

        let mut pending = PendingChanges::default();
        for (column, old, new) in [
            (
                "name",
                Value::Text("ana".into()),
                Value::Text("ana maria".into()),
            ),
            ("saldo", Value::Float(10.5), Value::Float(20.0)),
        ] {
            pending.push(edit::CellChange {
                table: "users".into(),
                key: vec![("id".into(), Value::Int(1))],
                column: column.into(),
                old,
                new,
            });
        }
        assert_eq!(edit::apply(&mut *session, &pending).unwrap(), 1);
    }

    /// A password with URL characters reaches the server intact through the
    /// data source → secret → URL path the UI uses.
    #[test]
    fn real_servers_accept_passwords_with_url_characters_when_configured() {
        const PASSWORD: &str = "p@ss/w#rd%:x ?";
        #[derive(Default)]
        struct Mem(std::collections::BTreeMap<String, String>);
        impl secrets::SecretStore for Mem {
            fn backend_name(&self) -> &'static str {
                "mem"
            }
            fn set(&mut self, key: &str, value: &str) -> Result<(), phpide_core::IdeError> {
                self.0.insert(key.into(), value.into());
                Ok(())
            }
            fn get(&self, key: &str) -> Result<Option<String>, phpide_core::IdeError> {
                Ok(self.0.get(key).cloned())
            }
            fn delete(&mut self, key: &str) -> Result<(), phpide_core::IdeError> {
                self.0.remove(key);
                Ok(())
            }
        }
        let fixtures = [
            (
                "PHPIDE_TEST_POSTGRES_URL",
                DriverKind::PostgreSql,
                vec![
                    "DROP ROLE IF EXISTS phpide_enc".to_string(),
                    format!("CREATE ROLE phpide_enc LOGIN PASSWORD '{PASSWORD}'"),
                ],
                "DROP ROLE phpide_enc",
            ),
            (
                "PHPIDE_TEST_MYSQL_URL",
                DriverKind::MySql,
                vec![
                    "DROP USER IF EXISTS 'phpide_enc'@'%'".to_string(),
                    format!("CREATE USER 'phpide_enc'@'%' IDENTIFIED BY '{PASSWORD}'"),
                    "GRANT ALL ON phpide.* TO 'phpide_enc'@'%'".to_string(),
                ],
                "DROP USER 'phpide_enc'@'%'",
            ),
            (
                "PHPIDE_TEST_MARIADB_URL",
                DriverKind::MySql,
                vec![
                    "DROP USER IF EXISTS 'phpide_enc'@'%'".to_string(),
                    format!("CREATE USER 'phpide_enc'@'%' IDENTIFIED BY '{PASSWORD}'"),
                    "GRANT ALL ON phpide.* TO 'phpide_enc'@'%'".to_string(),
                ],
                "DROP USER 'phpide_enc'@'%'",
            ),
        ];
        let mut checked = 0;
        for (variable, kind, setup, cleanup) in fixtures {
            let Ok(admin_url) = std::env::var(variable) else {
                eprintln!("BLOCKED: {variable} missing; credential encoding not checked");
                continue;
            };
            let driver = drivers::remote::driver_for(&admin_url).unwrap();
            let mut admin = driver.connect(&admin_url).unwrap();
            for sql in &setup {
                admin.execute(sql, &QueryOptions::default()).unwrap();
            }
            // The URL without credentials, as stored in datasources.json; the
            // user and the password in the local file (here, in memory).
            let (scheme, rest) = admin_url.split_once("://").unwrap();
            let host = rest.split_once('@').map(|(_, host)| host).unwrap_or(rest);
            let root = std::path::Path::new("/");
            let mut ds = DataSource::new("enc", kind);
            ds.apply_url(&format!("{scheme}://{host}"), root).unwrap();
            ds.user = "phpide_enc".into();
            let mut store = Mem::default();
            secrets::SecretStore::set(&mut store, &datasource::password_key(&ds.id), PASSWORD)
                .unwrap();
            let url = datasource::connection_url(&ds, root, &store).unwrap();
            let result = driver.test(&url);
            admin.execute(cleanup, &QueryOptions::default()).unwrap();
            let version = result.unwrap_or_else(|error| panic!("{variable}: {error:?}"));
            assert!(!version.is_empty());
            checked += 1;
        }
        eprintln!("credential encoding checked on {checked} server(s)");
    }

    /// Console results (16.2): rows past the cap are never read, RETURNING
    /// gives rows, and transactions typed in a console are tracked (a capped
    /// read inside one keeps it open).
    #[test]
    fn console_results_capped_returning_and_typed_transactions() {
        let mut urls = vec![("sqlite".to_string(), "sqlite://:memory:".to_string())];
        for variable in [
            "PHPIDE_TEST_POSTGRES_URL",
            "PHPIDE_TEST_MYSQL_URL",
            "PHPIDE_TEST_MARIADB_URL",
        ] {
            match std::env::var(variable) {
                Ok(url) => urls.push((variable.to_string(), url)),
                Err(_) => {
                    eprintln!("BLOCKED: {variable} missing; console results not checked there")
                }
            }
        }
        let capped = QueryOptions {
            max_rows: Some(5),
            ..Default::default()
        };
        for (label, url) in urls {
            let mut s = drivers::remote::connect(&url).unwrap();
            let kind = s.kind();
            let run = |s: &mut Box<dyn DbSession>, sql: &str, opts: &QueryOptions| {
                s.execute(sql, opts)
                    .unwrap_or_else(|error| panic!("{label}: {sql}: {error:?}"))
            };
            let plain = QueryOptions::default();
            run(&mut s, "DROP TABLE IF EXISTS console_cap", &plain);
            let id = match kind {
                DriverKind::MySql => "id INT AUTO_INCREMENT PRIMARY KEY",
                DriverKind::PostgreSql => "id SERIAL PRIMARY KEY",
                _ => "id INTEGER PRIMARY KEY",
            };
            run(
                &mut s,
                &format!("CREATE TABLE console_cap ({id}, v INT)"),
                &plain,
            );
            let values: Vec<String> = (1..=12).map(|v| format!("({v})")).collect();
            let inserted = run(
                &mut s,
                &format!("INSERT INTO console_cap (v) VALUES {}", values.join(", ")),
                &plain,
            );
            assert!(
                matches!(inserted, ExecResult::Affected { count: 12, .. }),
                "{inserted:?}"
            );
            let rows_of = |result: ExecResult| match result {
                ExecResult::Rows { rows, total, .. } => (rows, total),
                other => panic!("rows expected: {other:?}"),
            };
            let (rows, total) =
                rows_of(run(&mut s, "SELECT v FROM console_cap ORDER BY v", &capped));
            assert_eq!((rows.len(), total), (5, None), "capped at 5, more exist");
            let (rows, total) = rows_of(run(
                &mut s,
                "SELECT v FROM console_cap WHERE v > 10",
                &capped,
            ));
            assert_eq!((rows.len(), total), (2, Some(2)));
            if kind != DriverKind::MySql {
                let (rows, _) = rows_of(run(
                    &mut s,
                    "UPDATE console_cap SET v = v + 100 WHERE v = 1 RETURNING v",
                    &capped,
                ));
                assert_eq!(rows[0][0].display(), "101");
            }
            run(&mut s, "BEGIN", &plain);
            assert!(s.in_transaction());
            run(&mut s, "DELETE FROM console_cap", &plain);
            let (rows, _) = rows_of(run(&mut s, "SELECT count(*) FROM console_cap", &capped));
            assert_eq!(rows[0][0].display(), "0");
            assert!(s.in_transaction(), "the capped read kept the transaction");
            run(&mut s, "ROLLBACK", &plain);
            assert!(!s.in_transaction());
            let (rows, _) = rows_of(run(&mut s, "SELECT count(*) FROM console_cap", &capped));
            assert_eq!(rows[0][0].display(), "12");
            run(&mut s, "DROP TABLE console_cap", &plain);
        }
    }

    /// The data editor's batches (17.2) on every server: inserts with
    /// defaults and typed text, updates and deletes by key in a schema that
    /// is not the default one (a table of the same name sits in the default
    /// schema), conflicts that undo the whole batch, and the page and count
    /// queries with typed WHERE/ORDER BY (a comment cannot swallow the
    /// LIMIT; a second statement is refused).
    #[test]
    fn table_edits_and_pages_on_every_server() {
        use crate::contracts::{ColumnUpdate, RowDelete, RowInsert, RowUpdate};
        use crate::edit::{apply_ops, preview_ops, RowOp};
        use crate::grid::{count_rows, table_page, TableQuery};

        let mut urls = vec![("sqlite".to_string(), "sqlite://:memory:".to_string())];
        for variable in [
            "PHPIDE_TEST_POSTGRES_URL",
            "PHPIDE_TEST_MYSQL_URL",
            "PHPIDE_TEST_MARIADB_URL",
        ] {
            match std::env::var(variable) {
                Ok(url) => urls.push((variable.to_string(), url)),
                Err(_) => eprintln!("BLOCKED: {variable} missing; table edits not checked there"),
            }
        }
        for (label, url) in urls {
            let mut s = drivers::remote::connect(&url).unwrap();
            let kind = s.kind();
            let plain = QueryOptions::default();
            let run = |s: &mut Box<dyn DbSession>, sql: &str| {
                s.execute(sql, &plain)
                    .unwrap_or_else(|error| panic!("{label}: {sql}: {error:?}"))
            };
            let schema = "edit_s";
            match kind {
                DriverKind::Sqlite => {
                    run(&mut s, "ATTACH DATABASE ':memory:' AS edit_s");
                }
                DriverKind::PostgreSql => {
                    run(&mut s, "DROP SCHEMA IF EXISTS edit_s CASCADE");
                    run(&mut s, "CREATE SCHEMA edit_s");
                }
                _ => {
                    run(&mut s, "DROP DATABASE IF EXISTS edit_s");
                    run(&mut s, "CREATE DATABASE edit_s");
                }
            }
            let columns = match kind {
                DriverKind::PostgreSql => "id SERIAL PRIMARY KEY, name TEXT NOT NULL, price NUMERIC(10,2) DEFAULT 1.50, info JSONB, note TEXT",
                DriverKind::MySql => "id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(80) NOT NULL, price DECIMAL(10,2) DEFAULT 1.50, info JSON, note TEXT",
                _ => "id INTEGER PRIMARY KEY, name TEXT NOT NULL, price NUMERIC DEFAULT 1.50, info TEXT, note TEXT",
            };
            run(&mut s, "DROP TABLE IF EXISTS edit_items");
            run(
                &mut s,
                &format!("CREATE TABLE edit_s.edit_items ({columns})"),
            );
            // Same name in the default schema: edits must not land here.
            run(&mut s, &format!("CREATE TABLE edit_items ({columns})"));
            run(&mut s, "INSERT INTO edit_items (name) VALUES ('decoy')");

            let target = |table: &str| (Some(schema.to_string()), table.to_string());
            let (sch, table) = target("edit_items");
            let note = "C:\\path\\x o'k";
            let info = if kind == DriverKind::Sqlite {
                Value::Text("{\"a\":1}".into())
            } else {
                Value::Json("{\"a\":1}".into())
            };
            let inserts = vec![
                RowOp::Insert(RowInsert {
                    schema: sch.clone(),
                    table: table.clone(),
                    values: vec![
                        ("name".into(), Value::Text("alpha".into())),
                        ("price".into(), Value::Text("2.25".into())),
                        ("info".into(), info.clone()),
                        ("note".into(), Value::Text(note.into())),
                    ],
                }),
                RowOp::Insert(RowInsert {
                    schema: sch.clone(),
                    table: table.clone(),
                    values: vec![("name".into(), Value::Text("beta".into()))],
                }),
            ];
            let preview = preview_ops(&inserts, kind);
            if kind == DriverKind::MySql {
                assert!(
                    preview.contains("'C:\\\\path\\\\x o''k'"),
                    "{label}: {preview}"
                );
            } else {
                assert!(preview.contains("'C:\\path\\x o''k'"), "{label}: {preview}");
            }
            assert_eq!(apply_ops(&mut *s, &inserts).unwrap(), 2, "{label}");
            // The server's own words reach the editor (NOT NULL here).
            let refused = apply_ops(
                &mut *s,
                &[RowOp::Insert(RowInsert {
                    schema: sch.clone(),
                    table: table.clone(),
                    values: vec![("name".into(), Value::Null)],
                })],
            )
            .unwrap_err();
            let words = format!("{} {:?}", refused.error.message, refused.error.detail);
            assert!(words.to_lowercase().contains("null"), "{label}: {words}");
            assert!(refused.rolled_back && refused.index == 0);
            // And a statement's error (the console's path) too.
            let missing = s
                .execute("SELECT * FROM no_such_table_xyz", &plain)
                .unwrap_err();
            let words = format!("{} {:?}", missing.message, missing.detail);
            assert!(words.contains("no_such_table_xyz"), "{label}: {words}");

            let mut query = TableQuery::new(Some(schema), "edit_items");
            query.order = Some("id".into());
            let page = table_page(&mut *s, &query, 0, 50).unwrap();
            assert_eq!(page.rows.len(), 2, "{label}: {page:?}");
            let col = |name: &str| page.columns.iter().position(|c| c == name).unwrap();
            let alpha = &page.rows[0];
            let beta = &page.rows[1];
            assert_eq!(alpha[col("note")].display(), note, "{label}: bytes kept");
            assert_eq!(alpha[col("price")].display(), "2.25", "{label}");
            // SQLite's NUMERIC affinity keeps 1.50 as the real 1.5.
            let default = if kind == DriverKind::Sqlite {
                "1.5"
            } else {
                "1.50"
            };
            assert_eq!(beta[col("price")].display(), default, "{label}: default");
            let alpha_id = alpha[col("id")].clone();
            let beta_id = beta[col("id")].clone();

            // Update by key in the schema; the decoy in the default one stays.
            let update = |old: &str, new: &str| {
                RowOp::Update(RowUpdate {
                    schema: sch.clone(),
                    table: table.clone(),
                    key: vec![("id".into(), alpha_id.clone())],
                    changes: vec![ColumnUpdate {
                        column: "name".into(),
                        old: Value::Text(old.into()),
                        new: Value::Text(new.into()),
                    }],
                })
            };
            assert_eq!(apply_ops(&mut *s, &[update("alpha", "gamma")]).unwrap(), 1);
            // JSON typed as text (the value panel): the old value as read.
            let json = RowOp::Update(RowUpdate {
                schema: sch.clone(),
                table: table.clone(),
                key: vec![("id".into(), alpha_id.clone())],
                changes: vec![ColumnUpdate {
                    column: "info".into(),
                    old: alpha[col("info")].clone(),
                    new: Value::Text("{\"b\": [1, 2]}".into()),
                }],
            });
            assert_eq!(
                apply_ops(&mut *s, &[json]).unwrap(),
                1,
                "{label}: JSON as text"
            );
            let page = table_page(&mut *s, &query, 0, 50).unwrap();
            let stored = page.rows[0][col("info")].display();
            assert!(stored.contains("\"b\""), "{label}: {stored}");
            // A batch with a stale row: the failing op is named and the first
            // one is undone with it.
            let delete_beta = RowOp::Delete(RowDelete {
                schema: sch.clone(),
                table: table.clone(),
                key: vec![("id".into(), beta_id.clone())],
            });
            let failure =
                apply_ops(&mut *s, &[delete_beta.clone(), update("alpha", "delta")]).unwrap_err();
            assert_eq!(failure.index, 1, "{label}: {failure}");
            assert!(failure.rolled_back);
            assert!(failure.error.message.contains("conflict"), "{failure}");
            assert_eq!(
                count_rows(&mut *s, &query).unwrap(),
                2,
                "{label}: the batch was undone"
            );
            // Inside the user's transaction nothing is rolled back for them.
            s.begin().unwrap();
            let failure = apply_ops(&mut *s, &[update("alpha", "delta")]).unwrap_err();
            assert!(!failure.rolled_back);
            assert!(s.in_transaction());
            s.rollback().unwrap();
            assert_eq!(
                apply_ops(&mut *s, std::slice::from_ref(&delete_beta)).unwrap(),
                1
            );
            let again = apply_ops(&mut *s, &[delete_beta]).unwrap_err();
            assert!(again.error.message.contains("0 row(s)"), "{label}: {again}");
            let decoy = run(&mut s, "SELECT name FROM edit_items");
            let ExecResult::Rows { rows, .. } = decoy else {
                panic!("{label}: rows")
            };
            assert_eq!(rows.len(), 1, "{label}");
            assert_eq!(rows[0][0].display(), "decoy", "{label}");

            // Pages and counts with typed fragments.
            let many: Vec<String> = (0..30).map(|i| format!("('n{i}')")).collect();
            run(
                &mut s,
                &format!(
                    "INSERT INTO edit_s.edit_items (name) VALUES {}",
                    many.join(", ")
                ),
            );
            query.filter = Some("name LIKE 'n%' -- a comment".into());
            query.order = Some("id DESC -- newest first".into());
            assert_eq!(count_rows(&mut *s, &query).unwrap(), 30, "{label}");
            let page = table_page(&mut *s, &query, 1, 10).unwrap();
            assert_eq!(page.rows.len(), 10, "{label}: LIMIT kept");
            assert_eq!(page.offset, 10);
            assert_eq!(page.rows[0][col("name")].display(), "n19", "{label}");
            query.filter = Some("1 = 1; DELETE FROM edit_items".into());
            let refused = count_rows(&mut *s, &query).unwrap_err();
            assert!(refused.message.contains("without ;"), "{refused:?}");

            run(&mut s, "DROP TABLE edit_items");
            match kind {
                DriverKind::Sqlite => {}
                DriverKind::PostgreSql => {
                    run(&mut s, "DROP SCHEMA edit_s CASCADE");
                }
                _ => {
                    run(&mut s, "DROP DATABASE edit_s");
                }
            }
            eprintln!("{label}: table edits checked");
        }
    }

    #[test]
    fn gate_remote_drivers_have_real_implementations() {
        let pg = drivers::remote::driver_for("postgresql://u@localhost:1/db").unwrap();
        let err = pg.test("postgresql://u@localhost:1/db").unwrap_err();
        assert!(err.message.contains("PostgreSQL"), "{err:?}");
        let my = drivers::remote::driver_for("mysql://u@localhost:1/db").unwrap();
        assert_eq!(my.kind(), DriverKind::MySql);
        // Conexão recusada permanece erro real, nunca sucesso fictício. Test Connection do SQLite real (DB-002-03).
        let sq = drivers::remote::driver_for("sqlite://:memory:").unwrap();
        assert!(sq.test("sqlite://:memory:").unwrap().starts_with("SQLite"));
    }
}
