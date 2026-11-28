//! One thread per connected data source (D9). The UI sends commands and reads
//! events once per frame; nothing here runs on the UI thread. The password
//! is read from the keyring by the worker (an unlock prompt blocks this
//! thread, never the window).

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use phpide_db::datasource::{password_key, DataSource};
use phpide_db::grid::{paginate_in, GridPage};
use phpide_db::introspect::{self, ObjectRef, Schema, SchemaList};
use phpide_db::{DbSession, DriverKind, ExecResult, QueryOptions};

use super::SharedSecrets;

type CancelCallback = Arc<dyn Fn() + Send + Sync>;

pub(super) enum Command {
    Schemas,
    Schema(String),
    Ddl(String, ObjectRef),
    /// A statement without rows (DROP); the schema to refresh after it.
    Execute {
        sql: String,
        schema: String,
    },
    Page {
        tab: u64,
        schema: Option<String>,
        table: String,
        page: u64,
        size: u64,
    },
    Shutdown,
}

pub(super) enum Event {
    /// The server's name and version (`PostgreSQL 17.2`).
    Connected(Result<String, String>),
    Schemas(Result<SchemaList, String>),
    Schema(String, Result<Schema, String>),
    Ddl(String, ObjectRef, Result<String, String>),
    Executed {
        sql: String,
        schema: String,
        result: Result<(), String>,
    },
    Page(u64, Result<GridPage, String>),
}

pub(super) struct Worker {
    commands: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
    cancel: Arc<Mutex<Option<CancelCallback>>>,
    join: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(source: DataSource, root: PathBuf, secrets: SharedSecrets) -> Self {
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let cancel: Arc<Mutex<Option<CancelCallback>>> = Arc::new(Mutex::new(None));
        let worker_cancel = cancel.clone();
        let join = std::thread::Builder::new()
            .name(format!("db-{}", source.name))
            .spawn(move || {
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
                let list = introspect::list_schemas(&mut *session).map_err(|e| e.to_string());
                let _ = event_tx.send(Event::Schemas(list));
                while let Ok(command) = command_rx.recv() {
                    let event = match command {
                        Command::Shutdown => {
                            session.cancel();
                            break;
                        }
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
                        Command::Page {
                            tab,
                            schema,
                            table,
                            page,
                            size,
                        } => {
                            let result = paginate_in(
                                &mut *session,
                                schema.as_deref(),
                                &table,
                                page,
                                size,
                                &QueryOptions::default(),
                            )
                            .map_err(|e| e.to_string());
                            Event::Page(tab, result)
                        }
                    };
                    if event_tx.send(event).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn database worker");
        Worker {
            commands: command_tx,
            events: event_rx,
            cancel,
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

/// The password for `source`: `typed` when given, otherwise the keyring's
/// (waiting for the keyring while it is still being opened).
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
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(store) = secrets.lock().unwrap().as_ref() {
            return store
                .get(&password_key(&source.id))
                .map_err(|error| error.to_string());
        }
        if Instant::now() > deadline {
            return Err("the keyring did not open; enter the password again".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Opens a session and reads the server's name and version.
pub(super) fn open(url: &str) -> Result<(Box<dyn DbSession>, String), String> {
    let mut session =
        phpide_db::drivers::remote::connect(url).map_err(|error| error.to_string())?;
    let (sql, product) = match session.kind() {
        DriverKind::PostgreSql => ("SELECT version()", ""),
        DriverKind::MySql => ("SELECT VERSION()", "MySQL "),
        DriverKind::Sqlite => ("SELECT sqlite_version()", "SQLite "),
        DriverKind::Fake => return Ok((session, "Fake".into())),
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
    let (session, version) = open(&source.connection_url(&root, password.as_deref()))?;
    drop(session);
    Ok(format!("{version} · {} ms", started.elapsed().as_millis()))
}
