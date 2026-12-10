//! Console controller tests (Phase 16): runs, results, the execution log,
//! history, the questions before a run, read-only refusal, cancel and
//! manual transactions, against SQLite (always) and PostgreSQL/MySQL (with
//! `PHPIDE_TEST_*_URL`).

use std::time::{Duration, Instant};

use phpide_db::secrets::SessionOnly;
use phpide_db::{DbSession, ExecResult, QueryOptions, Value};

use super::console::{LogKind, PendingRun, ResultView, SqlPrompt, DEFAULT_RESULT_ROWS};
use super::*;

fn wait_for(state: &mut DatabaseState, what: &str, ready: impl Fn(&DatabaseState) -> bool) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        state.poll();
        if ready(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout waiting for {what}; status: {}", state.status);
}

fn state(root: &Path) -> DatabaseState {
    DatabaseState::with_secret_store(root, Box::<SessionOnly>::default())
}

fn exec(session: &mut dyn DbSession, statements: &[&str]) {
    for sql in statements {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
}

fn count(session: &mut dyn DbSession, table: &str) -> i64 {
    match session
        .execute(
            &format!("SELECT count(*) FROM {table}"),
            &QueryOptions::default(),
        )
        .unwrap()
    {
        ExecResult::Rows { rows, .. } => match &rows[0][0] {
            Value::Int(value) => *value,
            other => other.display().parse().unwrap(),
        },
        other => panic!("{other:?}"),
    }
}

/// Runs `statements` and waits for the run to end.
fn run(state: &mut DatabaseState, path: &Path, statements: &[&str]) {
    let pending = PendingRun::new(statements.iter().map(|s| s.to_string()).collect());
    state.run_sql(path, pending);
    finish(state, path);
}

fn finish(state: &mut DatabaseState, path: &Path) {
    wait_for(state, "the run", |s| {
        s.sql
            .files
            .get(path)
            .is_none_or(|file| !file.is_running() && file.results.iter().all(|tab| !tab.fetching))
    });
}

fn log_text(state: &DatabaseState, path: &Path) -> String {
    state.sql.files[path]
        .log
        .iter()
        .map(|line| {
            format!(
                "{:?} {} {}",
                line.kind,
                line.sql.as_deref().unwrap_or(""),
                line.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn last_error(state: &DatabaseState, path: &Path) -> Option<String> {
    state.sql.files[path]
        .log
        .iter()
        .rev()
        .find(|line| line.kind == LogKind::Error)
        .map(|line| line.message.clone())
}

/// Fetch More reads on from the query's result, left open on the server
/// (L-17), into the same tab; a result closed since runs its query again;
/// the rows a change returns are all read at once.
#[test]
fn sqlite_fetch_more_reads_on_from_the_open_result() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("app.db").display());
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    exec(
        &mut *setup,
        &[
            "CREATE TABLE big (x INTEGER)",
            "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM c WHERE x < 250) \
             INSERT INTO big SELECT x FROM c",
        ],
    );
    let mut state = state(dir.path());
    let mut source = DataSource::new("app", DriverKind::Sqlite);
    source.database = "app.db".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    state.open_console(&id, None);
    let console = state.take_open_requests().remove(0);
    state.sql.max_rows = 100;
    let rows = |state: &DatabaseState, tab: u64| {
        let tab = state.sql.files[&console].result(tab).unwrap();
        (tab.rows.len(), tab.complete, tab.cursor.is_some())
    };

    run(&mut state, &console, &["SELECT x FROM big ORDER BY x"]);
    let tab = state.sql.files[&console].results[0].id;
    assert_eq!(rows(&state, tab), (100, false, true));
    assert!(
        !state.sql.files[&console].is_running(),
        "the console is free"
    );
    state.fetch_more(&console, tab);
    finish(&mut state, &console);
    assert_eq!(rows(&state, tab), (200, false, true));
    state.fetch_more(&console, tab);
    finish(&mut state, &console);
    assert_eq!(rows(&state, tab), (250, true, false));
    {
        let file = &state.sql.files[&console];
        assert_eq!(file.results.len(), 1, "the same tab");
        assert_eq!(file.result(tab).unwrap().rows[249][0].display(), "250");
        assert_eq!(file.view, ResultView::Result(tab));
    }
    let log = log_text(&state, &console);
    assert!(log.contains("Fetched 100 rows more (200 in all)"), "{log}");
    assert!(
        log.contains("Fetched 50 rows more (250 in all, every row)"),
        "{log}"
    );
    assert_eq!(
        state.sql.history(&id).search("FROM big").count(),
        1,
        "Fetch More is not a new entry of the history"
    );
    // A complete result has nothing more to read.
    state.fetch_more(&console, tab);
    assert!(!state.sql.files[&console].is_running());

    // Another statement closes the open result: Fetch More runs the query
    // again, with as many rows more.
    run(&mut state, &console, &["SELECT x FROM big ORDER BY x"]);
    let kept = state.sql.files[&console].results[0].id;
    state.sql.file(&console).results[0].pinned = true;
    run(&mut state, &console, &["SELECT count(*) FROM big"]);
    assert_eq!(rows(&state, kept), (100, false, false));
    state.fetch_more(&console, kept);
    finish(&mut state, &console);
    assert_eq!(rows(&state, kept).0, 200);
    assert!(log_text(&state, &console).contains("Fetched the first 200 rows"));
    state
        .sql
        .file(&console)
        .results
        .retain(|tab| tab.id != kept);

    // The rows of INSERT … RETURNING come whole: the change is not run
    // again to read more.
    run(
        &mut state,
        &console,
        &["INSERT INTO big SELECT x + 1000 FROM big RETURNING x"],
    );
    let returning = state.sql.files[&console].results.last().unwrap().id;
    assert_eq!(rows(&state, returning), (250, true, false));
    assert_eq!(count(&mut *setup, "big"), 500);
}

#[test]
fn sqlite_console_runs_asks_refuses_cancels_and_remembers() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.db");
    let url = format!("sqlite://{}", file.display());
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    exec(
        &mut *setup,
        &[
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT)",
            "INSERT INTO items VALUES (1, 'a'), (2, NULL)",
            "CREATE TABLE big (x INTEGER)",
            "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM c WHERE x < 600) \
             INSERT INTO big SELECT x FROM c",
        ],
    );
    let mut state = state(dir.path());
    let mut source = DataSource::new("app", DriverKind::Sqlite);
    source.database = "app.db".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    // The explorer is connected, so DDL in the console refreshes it.
    state.connect(&id);
    wait_for(&mut state, "the catalog", |s| {
        s.catalogs.get(&id).is_some_and(|c| {
            c.schemas
                .get("main")
                .is_some_and(|m| m.table("items").is_some())
        })
    });

    // The console: a file in the data folder, bound to its data source.
    state.open_console(&id, None);
    let console = state.take_open_requests().remove(0);
    assert_eq!(console.file_name().unwrap(), "app.sql");
    assert!(console.starts_with(dir.path().join(".phpide/test-consoles")));
    assert!(state.sql.is_console(&console));
    assert_eq!(state.sql_binding(&console).unwrap().source, id);
    assert_eq!(state.sql_dialect(&console), phpide_sql::Dialect::Standard);

    // A query and an update: one result tab, the update in the log.
    run(
        &mut state,
        &console,
        &[
            "SELECT * FROM items ORDER BY id",
            "UPDATE items SET label = 'b' WHERE id = 2",
        ],
    );
    {
        let file = &state.sql.files[&console];
        assert!(matches!(file.link, Some(Link::Connected(ref v)) if v.starts_with("SQLite")));
        assert_eq!(file.results.len(), 1);
        let tab = &file.results[0];
        assert_eq!(tab.title, "items");
        assert_eq!((tab.rows.len(), tab.complete), (2, true));
        assert_eq!(file.view, ResultView::Result(tab.id));
        let log = log_text(&state, &console);
        assert!(
            log.contains("UPDATE items SET label = 'b' WHERE id = 2 1 row affected"),
            "{log}"
        );
        assert!(log.contains("2 of 2 statements"), "{log}");
    }
    assert_eq!(count(&mut *setup, "items WHERE label = 'b'"), 1);

    // Large results stop at the cap.
    run(&mut state, &console, &["SELECT * FROM big"]);
    let tab = &state.sql.files[&console].results[0];
    assert_eq!(
        (tab.rows.len() as u64, tab.complete),
        (DEFAULT_RESULT_ROWS, false)
    );

    // A pinned result stays on the next run; the others go.
    let pinned = tab.id;
    state.sql.file(&console).results[0].pinned = true;
    run(
        &mut state,
        &console,
        &["SELECT 1 AS one", "SELECT 2 AS two"],
    );
    let titles: Vec<_> = state.sql.files[&console]
        .results
        .iter()
        .map(|tab| (tab.id == pinned, tab.title.clone()))
        .collect();
    assert_eq!(
        titles,
        [
            (true, "big".into()),
            (false, "Result 2".into()),
            (false, "Result 3".into())
        ]
    );

    // DELETE without WHERE is asked first; nothing runs until confirmed.
    state.run_sql(&console, PendingRun::new(vec!["DELETE FROM items".into()]));
    let Some(SqlPrompt::Unbounded { verb, pending, .. }) = state.sql.file(&console).prompt.take()
    else {
        panic!("the question was not asked");
    };
    assert_eq!(verb, "DELETE");
    assert!(!state.sql.files[&console].is_running());
    assert_eq!(count(&mut *setup, "items"), 2);
    let mut confirmed = pending;
    confirmed.confirmed = true;
    state.run_sql(&console, confirmed);
    finish(&mut state, &console);
    assert_eq!(count(&mut *setup, "items"), 0);

    // Parameters are asked, substituted and remembered.
    state.run_sql(
        &console,
        PendingRun::new(vec![
            "SELECT x FROM big WHERE x = :first OR x = ? ORDER BY x".into(),
        ]),
    );
    let Some(SqlPrompt::Parameters { keys, pending, .. }) = state.sql.file(&console).prompt.take()
    else {
        panic!("parameters were not asked");
    };
    assert_eq!(keys, [":first", "?1"]);
    let mut ready = pending;
    ready.values = Some([(":first".into(), "3".into()), ("?1".into(), "40".into())].into());
    state.run_sql(&console, ready);
    finish(&mut state, &console);
    let tab = state.sql.files[&console].results.last().unwrap();
    assert_eq!(tab.rows, [vec![Value::Int(3)], vec![Value::Int(40)]]);
    assert!(tab.sql.contains("x = 3 OR x = 40"), "{}", tab.sql);
    assert_eq!(state.sql.param_values[":first"], "3");

    // An error stops the run and shows in the log.
    run(&mut state, &console, &["SELECT * FROM missing", "SELECT 1"]);
    assert!(last_error(&state, &console).unwrap().contains("missing"));
    assert_eq!(state.sql.files[&console].view, ResultView::Output);
    assert!(log_text(&state, &console).contains("1 of 2 statements"));

    // DDL refreshes the explorer's catalog.
    run(&mut state, &console, &["CREATE TABLE extra (id INTEGER)"]);
    wait_for(&mut state, "the refreshed catalog", |s| {
        s.catalogs[&id].schemas["main"].table("extra").is_some()
    });

    // Cancel stops a long statement on the server.
    let long =
        "WITH RECURSIVE c(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM c) SELECT sum(x) FROM c";
    let before = state.sql.files[&console].log.len();
    state.run_sql(
        &console,
        PendingRun::new(vec![long.into(), "SELECT 1".into()]),
    );
    std::thread::sleep(Duration::from_millis(200));
    state.poll();
    let started = Instant::now();
    assert!(state.cancel_sql(&console));
    finish(&mut state, &console);
    assert!(started.elapsed() < Duration::from_secs(5));
    let log = log_text(&state, &console);
    assert!(log.ends_with("Cancelled"), "{log}");
    assert!(
        !state.sql.files[&console].log[before..]
            .iter()
            .any(|line| line.kind == LogKind::Statement),
        "the next statement was not sent: {log}"
    );

    // A read-only data source refuses writes and still reads.
    let mut source = state.source(&id).unwrap().clone();
    source.read_only = true;
    state.save_source(source, PasswordChange::Keep).unwrap();
    state.run_sql(
        &console,
        PendingRun::new(vec!["INSERT INTO items VALUES (9, 'z')".into()]),
    );
    assert!(
        state.status.contains("read-only: INSERT was not run"),
        "{}",
        state.status
    );
    assert!(!state.sql.files[&console].is_running());
    run(&mut state, &console, &["SELECT count(*) FROM items"]);
    assert_eq!(
        state.sql.files[&console].results.last().unwrap().rows[0][0],
        Value::Int(0)
    );

    // History: every statement, saved, searchable from a new window.
    let history = state.sql.history(&id).clone();
    assert!(history.len() >= 8, "{history:?}");
    assert!(history.entries().next().unwrap().sql.contains("count(*)"));
    // A project file bound in the toolbar, remembered too.
    let script = dir.path().join("report.sql");
    state.bind_sql(&script, Some(id.clone()), Some("main".into()));
    // Closing right away: the shutdown writes what is still queued (a
    // sleep here used to give the save thread time, not always enough).
    state.shutdown();
    drop(state);
    let mut again = self::state(dir.path());
    assert_eq!(again.sql.history(&id).search("FROM big").count(), 2);
    let binding = again.sql_binding(&script).unwrap();
    assert_eq!(
        (binding.source.as_str(), binding.schema.as_deref()),
        (id.as_str(), Some("main"))
    );
    // Closing the tab closes the connection.
    run(&mut again, &script, &["SELECT 1"]);
    assert!(again.sql.files.contains_key(&script));
    again.retain_sql_files(|path| path != script);
    assert!(!again.sql.files.contains_key(&script));
}

#[test]
fn sqlite_manual_commit_keeps_a_transaction_until_commit_or_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("tx.db").display());
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    exec(&mut *setup, &["CREATE TABLE t (id INTEGER)"]);
    let mut state = state(dir.path());
    let mut source = DataSource::new("tx", DriverKind::Sqlite);
    source.database = "tx.db".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    state.open_console(&id, None);
    let console = state.take_open_requests().remove(0);
    state.sql.file(&console).manual = true;

    run(
        &mut state,
        &console,
        &["INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (2)"],
    );
    assert!(state.sql.files[&console].in_transaction);
    assert_eq!(count(&mut *setup, "t"), 0, "not committed yet");
    state.end_transaction(&console, false);
    wait_for(&mut state, "the rollback", |s| {
        !s.sql.files[&console].in_transaction
    });
    assert!(log_text(&state, &console).ends_with("Rolled back"));
    assert_eq!(count(&mut *setup, "t"), 0);

    run(&mut state, &console, &["INSERT INTO t VALUES (3)"]);
    assert!(state.sql.files[&console].in_transaction);
    state.end_transaction(&console, true);
    wait_for(&mut state, "the commit", |s| {
        !s.sql.files[&console].in_transaction
    });
    assert_eq!(count(&mut *setup, "t"), 1);

    // Auto-commit: each statement is committed at once.
    state.sql.file(&console).manual = false;
    run(&mut state, &console, &["INSERT INTO t VALUES (4)"]);
    assert!(!state.sql.files[&console].in_transaction);
    assert_eq!(count(&mut *setup, "t"), 2);
}

/// A panic in the connection's thread (a driver that fails on a value it
/// does not expect, say) ends the run with a line in the log, and the next
/// run connects again: the console used to stay "Running…" for good.
#[test]
fn a_worker_that_fails_ends_the_run_and_the_next_run_connects_again() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("lost.db").display());
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    exec(&mut *setup, &["CREATE TABLE t (id INTEGER)"]);
    let mut state = state(dir.path());
    let mut source = DataSource::new("lost", DriverKind::Sqlite);
    source.database = "lost.db".into();
    let id = source.id.clone();
    state.save_source(source, PasswordChange::Keep).unwrap();
    state.open_console(&id, None);
    let console = state.take_open_requests().remove(0);

    run(
        &mut state,
        &console,
        &["INSERT INTO t VALUES (1)", super::worker::TEST_PANIC],
    );
    let error = last_error(&state, &console).unwrap_or_default();
    assert!(
        error.contains("internal error (a driver failed)"),
        "{error}"
    );
    assert!(log_text(&state, &console).contains("Disconnected:"));
    assert!(matches!(
        state.sql.files[&console].link,
        Some(Link::Failed(_))
    ));
    assert_eq!(count(&mut *setup, "t"), 1, "what ran before stays");

    run(&mut state, &console, &["INSERT INTO t VALUES (2)"]);
    assert!(matches!(
        state.sql.files[&console].link,
        Some(Link::Connected(_))
    ));
    assert_eq!(count(&mut *setup, "t"), 2);
}

/// Schema switching, cancel of a sleeping query and a manual rollback on a
/// real server.
fn remote_console(variable: &str, sleep: &str) {
    let Ok(url) = std::env::var(variable) else {
        eprintln!("BLOCKED: {variable} missing; the console was not checked against it");
        return;
    };
    let postgres = url.starts_with("postgres");
    let mut setup = phpide_db::drivers::remote::connect(&url).unwrap();
    let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
    let mut source = DataSource::new("remote", driver);
    let dir = tempfile::tempdir().unwrap();
    let password = source.apply_url(&url, dir.path()).unwrap();
    let schema = if postgres {
        exec(
            &mut *setup,
            &[
                "DROP SCHEMA IF EXISTS phpide_console CASCADE",
                "CREATE SCHEMA phpide_console",
                "CREATE TABLE phpide_console.notes (id INTEGER PRIMARY KEY, body TEXT)",
                "INSERT INTO phpide_console.notes VALUES (1, 'hello')",
            ],
        );
        "phpide_console".to_string()
    } else {
        exec(
            &mut *setup,
            &[
                "DROP TABLE IF EXISTS notes",
                "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)",
                "INSERT INTO notes VALUES (1, 'hello')",
            ],
        );
        source.database.clone()
    };
    let notes = if postgres {
        "phpide_console.notes"
    } else {
        "notes"
    };
    let mut state = state(dir.path());
    let id = source.id.clone();
    state
        .save_source(
            source,
            password.map_or(PasswordChange::Keep, PasswordChange::Set),
        )
        .unwrap();
    state.open_console(&id, Some(&schema));
    let console = state.take_open_requests().remove(0);
    assert_eq!(
        state.sql_binding(&console).unwrap().schema.as_deref(),
        Some(schema.as_str())
    );

    // Unqualified names resolve in the console's schema.
    run(&mut state, &console, &["SELECT body FROM notes"]);
    let tab = state.sql.files[&console].results.last().unwrap_or_else(|| {
        panic!("no result: {}", log_text(&state, &console));
    });
    assert_eq!(tab.rows[0][0].display(), "hello");

    // Fetch More reads past the limit (PostgreSQL through its cursor).
    state.sql.max_rows = 2;
    let series = if postgres {
        "SELECT generate_series(1, 5) AS n"
    } else {
        "WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5) \
         SELECT n FROM c"
    };
    run(&mut state, &console, &[series]);
    let tab = state.sql.files[&console].results.last().unwrap().id;
    let rows = |state: &DatabaseState| {
        let tab = state.sql.files[&console].result(tab).unwrap();
        (tab.rows.len(), tab.complete)
    };
    assert_eq!(rows(&state), (2, false), "{}", log_text(&state, &console));
    assert!(
        state.sql.files[&console]
            .result(tab)
            .unwrap()
            .cursor
            .is_some(),
        "the result stays open"
    );
    for expected in [(4, false), (5, true)] {
        state.fetch_more(&console, tab);
        finish(&mut state, &console);
        assert_eq!(rows(&state), expected, "{}", log_text(&state, &console));
    }
    state.sql.max_rows = DEFAULT_RESULT_ROWS;

    // Cancel reaches the server: the sleep ends early.
    state.run_sql(&console, PendingRun::new(vec![sleep.into()]));
    std::thread::sleep(Duration::from_millis(500));
    state.poll();
    let started = Instant::now();
    assert!(state.cancel_sql(&console));
    finish(&mut state, &console);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(log_text(&state, &console).ends_with("Cancelled"));

    // Manual commit, then rollback; the console connection is reused.
    state.sql.file(&console).manual = true;
    run(&mut state, &console, &["DELETE FROM notes WHERE id = 1"]);
    assert!(
        state.sql.files[&console].in_transaction,
        "{}",
        log_text(&state, &console)
    );
    assert_eq!(
        count(&mut *setup, notes),
        1,
        "other sessions still see the row"
    );
    state.end_transaction(&console, false);
    wait_for(&mut state, "the rollback", |s| {
        !s.sql.files[&console].in_transaction
    });
    assert_eq!(count(&mut *setup, notes), 1);
    state.shutdown();
    if postgres {
        exec(&mut *setup, &["DROP SCHEMA phpide_console CASCADE"]);
    } else {
        exec(&mut *setup, &["DROP TABLE notes"]);
    }
}

#[test]
fn postgres_console_when_configured() {
    remote_console("PHPIDE_TEST_POSTGRES_URL", "SELECT pg_sleep(30)");
}

#[test]
fn mysql_console_when_configured() {
    remote_console("PHPIDE_TEST_MYSQL_URL", "SELECT SLEEP(30)");
}

#[test]
fn mariadb_console_when_configured() {
    remote_console("PHPIDE_TEST_MARIADB_URL", "SELECT SLEEP(30)");
}
