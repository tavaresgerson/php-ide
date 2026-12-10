//! One thread per connection (D9): one for each connected data source in
//! the explorer, and one for each SQL console or file that runs statements
//! (its own session, so a long query or a transaction never blocks the
//! explorer). The UI sends commands and reads events once per frame; nothing
//! here runs on the UI thread. The worker reads the password from the
//! project's local file (D18).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use phpide_db::datasource::{password_key, DataSource};
use phpide_db::edit::{apply_ops, RowOp};
use phpide_db::grid::{count_rows, table_page, GridPage, TableQuery};
use phpide_db::introspect::{self, ObjectRef, Schema, SchemaList};
use phpide_db::{DbSession, DriverKind, ExecResult, QueryOptions};

use super::SharedSecrets;

type CancelCallback = Arc<dyn Fn() + Send + Sync>;

/// A statement the tests run to have the worker panic, as a driver might.
#[cfg(test)]
pub(super) const TEST_PANIC: &str = "SELECT 'phpide-test-panic'";

pub(super) enum Command {
    Schemas,
    Schema(String),
    Ddl(String, ObjectRef),
    /// A modeler script (PLANO-3X, D23), its names already qualified.
    Script(phpide_schema::Script),
    /// A statement without rows (DROP); the schema to refresh after it.
    Execute {
        sql: String,
        schema: String,
    },
    /// Data tabs (17.1/17.2), each on a connection of its own.
    Page {
        query: TableQuery,
        page: u64,
        size: u64,
    },
    Count(TableQuery),
    Apply(Vec<RowOp>),
    /// Console: the statements in order, stopping at the first error. With
    /// `manual`, a transaction is opened before the first one that needs it.
    Run {
        run: u64,
        statements: Vec<String>,
        schema: Option<String>,
        max_rows: u64,
        manual: bool,
    },
    /// The plan of a statement (16.4); `analyze` runs it, rolled back.
    Explain {
        run: u64,
        sql: String,
        schema: Option<String>,
        analyze: bool,
    },
    Commit,
    Rollback,
    /// Nothing (a held result read to its end).
    Noop,
    /// The next `rows` rows of the result run `run` left open (L-17).
    FetchMore {
        run: u64,
        rows: u64,
    },
    Shutdown,
}

pub(super) enum Event {
    /// The server's name and version (`PostgreSQL 17.2`).
    Connected(Result<String, String>),
    /// The worker failed (a panic in a driver, say) and the connection is
    /// gone: what is waiting for an answer stops waiting (32.2). Before,
    /// the console kept "Running…" until the IDE was closed.
    Lost(String),
    Schemas(Result<SchemaList, String>),
    Schema(String, Result<Schema, String>),
    Ddl(String, ObjectRef, Result<String, String>),
    /// A modeler script ran, or which statement failed.
    Script(Result<(), crate::modeler::script_runner::ScriptFailure>),
    Executed {
        sql: String,
        schema: String,
        result: Result<(), String>,
    },
    Page(Result<GridPage, String>),
    Count(Result<u64, String>),
    /// Submit of a data tab: the changes saved, or which one failed.
    Applied(Result<usize, ApplyFailure>),
    /// One statement of a console run; `held`: its result stays open on
    /// the server, and FetchMore reads on from where it stopped.
    Statement {
        run: u64,
        index: usize,
        outcome: Result<ExecResult, String>,
        elapsed: Duration,
        held: bool,
    },
    /// Rows of a result left open, and whether they were the last.
    More {
        run: u64,
        outcome: Result<(Vec<Vec<phpide_db::Value>>, bool), String>,
        elapsed: Duration,
    },
    /// The result left open by run `run` was closed (another command came):
    /// Fetch More runs the query again.
    Released {
        run: u64,
    },
    RunDone {
        run: u64,
        cancelled: bool,
        in_transaction: bool,
    },
    /// After Commit or Rollback: whether a transaction is still open.
    Transaction(Result<bool, String>),
    Plan {
        run: u64,
        result: Result<phpide_db::plan::Plan, String>,
        elapsed: Duration,
    },
}

/// A Submit that failed: the change, the server's words, and what became of
/// the batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApplyFailure {
    pub index: usize,
    pub message: String,
    pub outcome: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Lists the schemas once connected.
    Explorer,
    Console,
}

pub(super) struct Worker {
    commands: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
    cancel: Arc<Mutex<Option<CancelCallback>>>,
    /// The console run asked to stop.
    stop: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
}

/// The most rows of a change's result (`INSERT … RETURNING`) kept.
const CHANGE_ROWS: u64 = 1_000_000;

/// Statements whose rows can be read a page at a time and left open: the
/// ones that only read and give rows.
fn streams(sql: &str, dialect: phpide_sql::Dialect) -> bool {
    use phpide_sql::analysis::{first_keyword, is_read_only};
    is_read_only(sql, dialect)
        && matches!(
            first_keyword(sql, dialect).as_deref(),
            Some("select" | "with" | "values" | "table" | "show" | "describe" | "desc")
        )
}

/// What became of a result read by [`read_held`].
enum Read {
    /// Every row (or the error) came before a page filled: as `execute`
    /// gives them.
    Whole(Result<ExecResult, String>),
    /// The first page went out, held, with the run's end; what came after
    /// it (`None`: the window went away).
    Held(Option<Command>),
}

/// Reads the rows of `sql` a page at a time (L-17): the first page as its
/// Statement event (and RunDone), then a page for each FetchMore, the
/// server's result left open in between. Another command closes it and is
/// handed back to run.
#[allow(clippy::too_many_arguments)]
fn read_held(
    session: &mut dyn DbSession,
    sql: &str,
    (run, index): (u64, usize),
    max_rows: u64,
    started: Instant,
    commands: &mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    stopped: &dyn Fn() -> bool,
) -> Read {
    let in_transaction = session.in_transaction();
    let page = max_rows.max(1) as usize;
    let mut want = page;
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<phpide_db::Value>> = Vec::new();
    let mut sent_first = false;
    let mut asked_at = started;
    let mut next: Option<Command> = None;
    let mut gone = false;
    let result = session.stream(sql, page.clamp(1, 1000), &mut |names, chunk| {
        if columns.is_empty() {
            columns = names.to_vec();
        }
        rows.extend(chunk);
        // A page goes out only when a row beyond it came: then there is more.
        while rows.len() > want {
            let out: Vec<_> = rows.drain(..want).collect();
            let event = if sent_first {
                Event::More {
                    run,
                    outcome: Ok((out, false)),
                    elapsed: asked_at.elapsed(),
                }
            } else {
                Event::Statement {
                    run,
                    index,
                    outcome: Ok(ExecResult::Rows {
                        columns: columns.clone(),
                        rows: out,
                        total: None,
                    }),
                    elapsed: started.elapsed(),
                    held: true,
                }
            };
            let first = !sent_first;
            sent_first = true;
            if !send(events, event)
                || (first
                    && !send(
                        events,
                        Event::RunDone {
                            run,
                            cancelled: false,
                            in_transaction,
                        },
                    ))
            {
                gone = true;
                return false;
            }
            match commands.recv() {
                Ok(Command::FetchMore {
                    run: asked,
                    rows: more,
                }) if asked == run => {
                    want = more.max(1) as usize;
                    asked_at = Instant::now();
                }
                Ok(other) => {
                    next = Some(other);
                    return false;
                }
                Err(_) => {
                    gone = true;
                    return false;
                }
            }
        }
        !stopped()
    });
    if !sent_first {
        return Read::Whole(match result {
            // A result without rows says no columns while streaming: read
            // again (it only reads), for its columns.
            Ok(_) if columns.is_empty() => session
                .execute(
                    sql,
                    &QueryOptions {
                        max_rows: Some(max_rows),
                        ..Default::default()
                    },
                )
                .map_err(|error| statement_error(&error)),
            Ok(_) => {
                let total = (!stopped()).then_some(rows.len() as u64);
                Ok(ExecResult::Rows {
                    columns,
                    rows,
                    total,
                })
            }
            Err(error) => Err(statement_error(&error)),
        });
    }
    if gone {
        return Read::Held(None);
    }
    let event = match (&next, result) {
        (Some(_), _) => Event::Released { run },
        (None, Ok(_)) => Event::More {
            run,
            outcome: Ok((rows, true)),
            elapsed: asked_at.elapsed(),
        },
        (None, Err(error)) => Event::More {
            run,
            outcome: Err(statement_error(&error)),
            elapsed: asked_at.elapsed(),
        },
    };
    if !send(events, event) {
        return Read::Held(None);
    }
    match next {
        Some(next) => Read::Held(Some(next)),
        // Read to the end: the loop waits for the next command.
        None => Read::Held(Some(Command::Noop)),
    }
}

/// What a console shows for a failed statement: the server's own words
/// (`relation "x" does not exist`), not the IDE's summary of the failure.
pub(crate) fn statement_error(error: &phpide_core::IdeError) -> String {
    match &error.detail {
        Some(detail) if !detail.trim().is_empty() => {
            detail.trim().trim_start_matches("db error: ").to_string()
        }
        _ => error.message.clone(),
    }
}

/// Makes `schema` the session's default one when it is not already.
fn switch_schema(
    session: &mut dyn DbSession,
    dialect: phpide_sql::Dialect,
    current: &mut Option<String>,
    schema: Option<String>,
) -> Result<(), String> {
    let Some(schema) = schema.filter(|schema| current.as_ref() != Some(schema)) else {
        return Ok(());
    };
    if let Some(sql) = dialect.use_schema(&schema) {
        session
            .execute(&sql, &QueryOptions::default())
            .map_err(|error| {
                format!(
                    "could not switch to schema {schema}: {}",
                    statement_error(&error)
                )
            })?;
    }
    *current = Some(schema);
    Ok(())
}

fn send(events: &mpsc::Sender<Event>, event: Event) -> bool {
    events.send(event).is_ok()
}

impl Worker {
    pub fn start(source: DataSource, root: PathBuf, secrets: SharedSecrets) -> Self {
        Self::spawn(source, root, secrets, Role::Explorer)
    }

    pub fn console(source: DataSource, root: PathBuf, secrets: SharedSecrets) -> Self {
        Self::spawn(source, root, secrets, Role::Console)
    }

    fn spawn(source: DataSource, root: PathBuf, secrets: SharedSecrets, role: Role) -> Self {
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let cancel: Arc<Mutex<Option<CancelCallback>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicU64::new(0));
        let worker_cancel = cancel.clone();
        let worker_stop = stop.clone();
        let prefix = match role {
            Role::Explorer => "db",
            Role::Console => "sql",
        };
        let lost = event_tx.clone();
        let join = std::thread::Builder::new()
            .name(format!("{prefix}-{}", source.name))
            .spawn(move || {
                let run = phpide_core::diag::recover(move || {
                let opened = password(&secrets, &source, None)
                    .and_then(|password| open(&source.connection_url(&root, password.as_deref())));
                let mut session = match opened {
                    Ok((session, version)) => {
                        *worker_cancel.lock().unwrap() = session.cancellation_callback();
                        let _ = event_tx.send(Event::Connected(Ok(version)));
                        session
                    }
                    Err(error) => {
                        let _ = event_tx.send(Event::Connected(Err(error)));
                        return;
                    }
                };
                if role == Role::Explorer {
                    let list = introspect::list_schemas(&mut *session).map_err(|e| e.to_string());
                    let _ = event_tx.send(Event::Schemas(list));
                }
                let dialect = source.driver.dialect();
                // The schema the session was switched to, for consoles.
                let mut current_schema: Option<String> = None;
                // A command that came while a result was held open, run next.
                let mut deferred: Option<Command> = None;
                loop {
                    let command = match deferred.take() {
                        Some(command) => command,
                        None => match command_rx.recv() {
                            Ok(command) => command,
                            Err(_) => break,
                        },
                    };
                    let event = match command {
                        Command::Shutdown => {
                            session.cancel();
                            break;
                        }
                        // Nothing held any more (closed meanwhile).
                        Command::FetchMore { run, .. } => Event::Released { run },
                        Command::Noop => continue,
                        Command::Schemas => Event::Schemas(
                            introspect::list_schemas(&mut *session).map_err(|e| e.to_string()),
                        ),
                        Command::Schema(name) => {
                            let result = introspect::read_schema(&mut *session, &name)
                                .map_err(|e| e.to_string());
                            Event::Schema(name, result)
                        }
                        Command::Ddl(schema, object) => {
                            let result = introspect::ddl(&mut *session, &schema, &object)
                                .map_err(|e| e.to_string());
                            Event::Ddl(schema, object, result)
                        }
                        Command::Script(script) => Event::Script(
                            crate::modeler::script_runner::run_script(&mut *session, &script),
                        ),
                        Command::Execute { sql, schema } => {
                            let result = session
                                .execute(&sql, &QueryOptions::default())
                                .map(|_| ())
                                .map_err(|e| e.to_string());
                            Event::Executed {
                                sql,
                                schema,
                                result,
                            }
                        }
                        Command::Page { query, page, size } => Event::Page(
                            table_page(&mut *session, &query, page, size)
                                .map_err(|error| statement_error(&error)),
                        ),
                        Command::Count(query) => Event::Count(
                            count_rows(&mut *session, &query)
                                .map_err(|error| statement_error(&error)),
                        ),
                        Command::Apply(ops) => {
                            Event::Applied(apply_ops(&mut *session, &ops).map_err(|failure| {
                                ApplyFailure {
                                    index: failure.index,
                                    message: statement_error(&failure.error),
                                    outcome: failure.outcome(),
                                }
                            }))
                        }
                        Command::Run {
                            run,
                            statements,
                            schema,
                            max_rows,
                            manual,
                        } => {
                            let stopped = || worker_stop.load(Ordering::SeqCst) == run;
                            let mut failed = false;
                            let started = Instant::now();
                            if let Err(error) =
                                switch_schema(&mut *session, dialect, &mut current_schema, schema)
                            {
                                failed = true;
                                send(
                                    &event_tx,
                                    Event::Statement {
                                        run,
                                        index: 0,
                                        outcome: Err(error),
                                        elapsed: started.elapsed(),
                                        held: false,
                                    },
                                );
                            }
                            let options = QueryOptions {
                                max_rows: Some(max_rows),
                                ..Default::default()
                            };
                            // The rows a change returns (`INSERT … RETURNING`)
                            // are read whole: they cannot be read again.
                            let whole = QueryOptions {
                                max_rows: Some(CHANGE_ROWS),
                                ..Default::default()
                            };
                            let mut held = false;
                            for (index, sql) in statements.iter().enumerate() {
                                if failed || stopped() {
                                    break;
                                }
                                #[cfg(test)]
                                if sql == TEST_PANIC {
                                    panic!("a driver failed");
                                }
                                let started = Instant::now();
                                let needs_transaction = manual
                                    && session.kind().has_transactions()
                                    && !session.in_transaction()
                                    && phpide_sql::analysis::transaction_effect(sql, dialect)
                                        .is_none();
                                let opened = if needs_transaction {
                                    session.begin().map_err(|error| statement_error(&error))
                                } else {
                                    Ok(())
                                };
                                // The last statement's result stays open when
                                // it reads (L-17): Fetch More goes on from it.
                                let last = index + 1 == statements.len();
                                if let (Ok(()), true) = (&opened, last && streams(sql, dialect)) {
                                    match read_held(
                                        &mut *session,
                                        sql,
                                        (run, index),
                                        max_rows,
                                        started,
                                        &command_rx,
                                        &event_tx,
                                        &stopped,
                                    ) {
                                        Read::Whole(outcome) => {
                                            failed = outcome.is_err();
                                            let event = Event::Statement {
                                                run,
                                                index,
                                                outcome,
                                                elapsed: started.elapsed(),
                                                held: false,
                                            };
                                            if !send(&event_tx, event) {
                                                return;
                                            }
                                        }
                                        Read::Held(next) => {
                                            held = true;
                                            match next {
                                                Some(next) => deferred = Some(next),
                                                None => return,
                                            }
                                        }
                                    }
                                    continue;
                                }
                                let reads = phpide_sql::analysis::is_read_only(sql, dialect);
                                let outcome = opened.and_then(|()| {
                                    session
                                        .execute(sql, if reads { &options } else { &whole })
                                        .map_err(|error| statement_error(&error))
                                });
                                failed = outcome.is_err();
                                let event = Event::Statement {
                                    run,
                                    index,
                                    outcome,
                                    elapsed: started.elapsed(),
                                    held: false,
                                };
                                if !send(&event_tx, event) {
                                    return;
                                }
                            }
                            if held {
                                // RunDone went out with the first page.
                                continue;
                            }
                            Event::RunDone {
                                run,
                                cancelled: stopped(),
                                in_transaction: session.in_transaction(),
                            }
                        }
                        Command::Explain {
                            run,
                            sql,
                            schema,
                            analyze,
                        } => {
                            let started = Instant::now();
                            let result =
                                switch_schema(&mut *session, dialect, &mut current_schema, schema)
                                    .and_then(|()| {
                                        phpide_db::plan::explain(&mut *session, &sql, analyze)
                                            .map_err(|error| statement_error(&error))
                                    });
                            Event::Plan {
                                run,
                                result,
                                elapsed: started.elapsed(),
                            }
                        }
                        Command::Commit => Event::Transaction(
                            session
                                .commit()
                                .map(|()| session.in_transaction())
                                .map_err(|error| statement_error(&error)),
                        ),
                        Command::Rollback => Event::Transaction(
                            session
                                .rollback()
                                .map(|()| session.in_transaction())
                                .map_err(|error| statement_error(&error)),
                        ),
                    };
                    if !send(&event_tx, event) {
                        break;
                    }
                }
                });
                if let Err(message) = run {
                    let _ = lost.send(Event::Lost(format!(
                        "the connection stopped after an internal error ({message}); connect again to go on"
                    )));
                }
            })
            .expect("spawn database worker");
        Worker {
            commands: command_tx,
            events: event_rx,
            cancel,
            stop,
            join: Some(join),
        }
    }

    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Cancels the statement in flight, if any.
    pub fn cancel(&self) {
        if let Some(cancel) = self.cancel.lock().unwrap().clone() {
            cancel();
        }
    }

    /// Stops console run `run`: the statement in flight is cancelled on the
    /// server and the ones after it are not sent.
    pub fn cancel_run(&self, run: u64) {
        self.stop.store(run, Ordering::SeqCst);
        self.cancel();
    }

    pub fn shutdown(&mut self) {
        self.cancel();
        let _ = self.commands.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            // A connection attempt can take the driver's timeout: do not wait
            // for it on the UI thread; the thread ends on its own.
            if join.is_finished() {
                let _ = join.join();
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The password for `source`: `typed` when given (Test Connection from the
/// dialog), otherwise the saved one.
pub(super) fn password(
    secrets: &SharedSecrets,
    source: &DataSource,
    typed: Option<String>,
) -> Result<Option<String>, String> {
    if typed.is_some() {
        return Ok(typed);
    }
    if !source.driver.is_network() || source.user.is_empty() {
        return Ok(None);
    }
    secrets
        .lock()
        .unwrap()
        .get(&password_key(&source.id))
        .map_err(|error| error.to_string())
}

/// Opens a session and reads the server's name and version.
pub(super) fn open(url: &str) -> Result<(Box<dyn DbSession>, String), String> {
    let mut session =
        phpide_db::drivers::remote::connect(url).map_err(|error| error.to_string())?;
    let (sql, product) = match session.kind() {
        DriverKind::PostgreSql => ("SELECT version()", ""),
        DriverKind::MySql => ("SELECT VERSION()", "MySQL "),
        DriverKind::Sqlite => ("SELECT sqlite_version()", "SQLite "),
        DriverKind::SqlServer => (
            "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(64))",
            "SQL Server ",
        ),
        DriverKind::Oracle => (
            "SELECT version FROM product_component_version \
             WHERE product LIKE 'Oracle%' AND ROWNUM = 1",
            "Oracle ",
        ),
        DriverKind::ClickHouse => ("SELECT version()", "ClickHouse "),
        DriverKind::Fake => return Ok((session, "Fake".into())),
        DriverKind::Redis | DriverKind::MongoDb => {
            return Err("Redis and MongoDB have connections of their own".into())
        }
    };
    let version = match session.execute(sql, &QueryOptions::default()) {
        Ok(ExecResult::Rows { rows, .. }) => rows
            .first()
            .and_then(|row| row.first())
            .map(|value| value.display())
            .unwrap_or_default(),
        _ => String::new(),
    };
    // "PostgreSQL 17.2 (Debian 17.2-1) on x86_64…" → "PostgreSQL 17.2";
    // MariaDB reports "11.4.2-MariaDB".
    let version = if version.contains("MariaDB") {
        format!("MariaDB {}", version.split('-').next().unwrap_or(&version))
    } else if product.is_empty() {
        version
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        format!("{product}{version}")
    };
    Ok((session, version))
}

/// Test Connection: opens, reads the version, closes. `Ok("PostgreSQL 17.2 · 12 ms")`.
pub(super) fn test(
    source: DataSource,
    root: PathBuf,
    secrets: SharedSecrets,
    typed: Option<String>,
) -> Result<String, String> {
    let password = password(&secrets, &source, typed)?;
    let started = Instant::now();
    let url = source.connection_url(&root, password.as_deref());
    let version = if source.driver.is_sql() {
        open(&url)?.1
    } else {
        super::nosql::test(&url, source.driver)?
    };
    Ok(format!("{version} · {} ms", started.elapsed().as_millis()))
}
