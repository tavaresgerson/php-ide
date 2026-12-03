//! Oracle (Phase 21) through ODPI-C (the `oracle` crate): the Oracle Client
//! library (Instant Client) is loaded when the first connection opens, from
//! `PHPIDE_ORACLE_CLIENT` if set, else the one the IDE downloaded
//! ([`super::oracle_client`]), else from where Oracle installs it
//! (`/opt/oracle/instantclient*`, `/usr/lib/oracle/*/client64/lib`), else
//! from the system's library path. Without it the driver says what to
//! install; a client installed later is found without restarting the IDE.
//!
//! - URL: `oracle://user:password@host:1521/service_name` (Easy Connect);
//!   `sslmode` `require`, `verify-ca` and `verify-full` use TCPS (port 2484
//!   by default), with the Oracle wallet in `sslrootcert` (a folder) and the
//!   server's name checked with `verify-full`; `privilege=sysdba` (or
//!   `sysoper`, `sysasm`, `sysbackup`, `sysdg`, `syskm`, `sysrac`).
//! - Dates and numbers are written in the session as the IDE reads them
//!   (`YYYY-MM-DD HH24:MI:SS`, `.` for decimals), so literals in the grid's
//!   SQL convert the same way.
//! - Oracle has no `BEGIN`: a transaction starts with the first change. In
//!   auto-commit each statement is committed after it runs; [`begin`]
//!   (Manual commit) leaves them open until `COMMIT` or `ROLLBACK`. DDL
//!   commits implicitly.
//! - A PL/SQL block keeps its `;` and loses the `/` line after it; a SQL
//!   statement loses its `;`. Implicit results (`DBMS_SQL.RETURN_RESULT`)
//!   are shown as the block's rows.
//! - Cancel breaks the running call (`ORA-01013`); the connection stays.
//!
//! [`begin`]: DbSession::begin

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use oracle::sql_type::OracleType;
use oracle::{Connection, Connector, Privilege, SqlValue, Statement};
use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::*;
use crate::drivers::net::NetUrl;
use crate::tls::{TlsMode, TlsOptions};
use crate::value::Value;

const DIALECT: phpide_sql::Dialect = phpide_sql::Dialect::Oracle;

/// Dates, timestamps and numbers as the IDE writes and reads them.
const SESSION_FORMATS: &str = "ALTER SESSION SET \
    NLS_DATE_FORMAT = 'YYYY-MM-DD HH24:MI:SS' \
    NLS_TIMESTAMP_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF' \
    NLS_TIMESTAMP_TZ_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF TZH:TZM' \
    NLS_NUMERIC_CHARACTERS = '.,'";

pub struct OracleDriver;

impl OracleDriver {
    pub fn boxed() -> Box<dyn Driver> {
        Box::new(Self)
    }
}

pub struct OracleSession {
    /// Shared with the cancel callback, which breaks the running call.
    conn: Arc<Connection>,
    in_tx: bool,
}

fn error(operation: &str, kind: ErrorKind, message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        kind,
        message.into(),
        action.to_string(),
    )
}

fn client_missing(detail: String) -> IdeError {
    error(
        "oracle.client",
        ErrorKind::NotFound,
        "the Oracle Client library (Instant Client) was not found",
        "download it from the data source's settings (Download Instant Client), or \
         install Oracle Instant Client in /opt/oracle or set PHPIDE_ORACLE_CLIENT to its \
         folder, and open the data source again",
    )
    .with_detail(detail)
}

/// An Oracle error as the IDE reports it: `ORA-00942: table or view does
/// not exist` (the first line; the rest goes to the detail).
fn oracle_error(operation: &str, cause: oracle::Error) -> IdeError {
    let text = cause.to_string();
    // DPI-1047: no client library; DPI-1072: one too old.
    if matches!(cause.dpi_code(), Some(1047 | 1072)) {
        return client_missing(text);
    }
    let code = cause.db_error().map(|db| db.code()).or(cause.oci_code());
    // "OCI Error: ORA-00942: …" → "ORA-00942: …".
    let first = cause
        .db_error()
        .map(|db| db.message().to_string())
        .unwrap_or_else(|| text.clone());
    let first = first.lines().next().unwrap_or(&first).trim();
    let message = ["OCI Error: ", "DPI Error: "]
        .iter()
        .find_map(|prefix| first.strip_prefix(prefix))
        .unwrap_or(first)
        .to_string();
    let (kind, action) = match code {
        Some(1013) => (
            ErrorKind::Cancelled,
            "run the statement again if you still need its result",
        ),
        // Wrong password, locked or expired account, no privilege.
        Some(1017 | 1031 | 1045 | 28000 | 28001 | 1004 | 1005) => (
            ErrorKind::PermissionDenied,
            "check the data source user, password and privileges",
        ),
        // The listener or the service was not reached.
        Some(12154 | 12170 | 12505 | 12514 | 12541 | 12543 | 12545 | 12547 | 3113 | 3135) => (
            ErrorKind::Io,
            "check host, port and service name, and that the listener runs",
        ),
        _ => (ErrorKind::Other, "check the SQL"),
    };
    error(operation, kind, message, action).with_detail(text)
}

/// Where the Oracle Client library is: the `PHPIDE_ORACLE_CLIENT` folder,
/// else the one the IDE downloaded, else the newest Instant Client where
/// Oracle's instructions put it.
pub fn client_folder() -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os("PHPIDE_ORACLE_CLIENT").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(folder));
    }
    if let Some(folder) = super::oracle_client::installed() {
        return Some(folder);
    }
    let mut found: Vec<PathBuf> = Vec::new();
    let mut look = |parent: &Path, prefix: &str, below: &str| {
        let Ok(entries) = std::fs::read_dir(parent) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let folder = entry.path().join(below);
            if name.starts_with(prefix) && folder.join("libclntsh.so").exists() {
                found.push(folder);
            }
        }
    };
    look(Path::new("/opt/oracle"), "instantclient", "");
    look(Path::new("/usr/lib/oracle"), "", "client64/lib");
    // instantclient_23_7 after instantclient_21_15; 23 after 21.
    found.sort_by_key(|folder| {
        folder
            .to_string_lossy()
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse::<u32>().ok())
            .collect::<Vec<_>>()
    });
    found.pop()
}

/// Loads the client library once per process, from [`client_folder`]; a
/// failure is tried again next time (the client may have been installed
/// since).
fn init_client() -> Result<(), IdeError> {
    static LOADED: Mutex<bool> = Mutex::new(false);
    let mut loaded = LOADED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *loaded {
        return Ok(());
    }
    let folder = client_folder();
    super::oracle_client::preload(folder.as_deref());
    let result = (|| {
        let mut params = oracle::InitParams::new();
        params
            .default_driver_name("PHP IDE")
            .map_err(|cause| cause.to_string())?;
        if let Some(folder) = folder {
            params
                .oracle_client_lib_dir(folder)
                .map_err(|cause| cause.to_string())?;
        }
        // A context made before (by another part of the process) is fine.
        params.init().map(|_| ()).or_else(|cause| {
            if oracle::InitParams::is_initialized() {
                Ok(())
            } else {
                Err(cause.to_string())
            }
        })
    })();
    *loaded = result.is_ok();
    result.map_err(|detail| {
        if detail.contains("DPI-1047") || detail.contains("DPI-1072") {
            client_missing(detail)
        } else {
            error(
                "oracle.client",
                ErrorKind::Other,
                "the Oracle Client library could not be loaded",
                "check the Instant Client installation",
            )
            .with_detail(detail)
        }
    })
}

/// The data source: who connects, the Easy Connect string, the privilege.
struct Target {
    user: String,
    password: String,
    connect: String,
    privilege: Option<Privilege>,
}

fn target(url: &str) -> Result<Target, IdeError> {
    let (url, tls) = TlsOptions::from_url(url)?;
    let parts = NetUrl::parse(&url)?;
    let secure = !matches!(tls.mode, TlsMode::Disable | TlsMode::Prefer);
    let host = parts.connect_host();
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let port = parts.port.unwrap_or(if secure { 2484 } else { 1521 });
    let mut connect = format!("{}{host}:{port}", if secure { "tcps://" } else { "//" });
    if !parts.database.is_empty() {
        connect.push('/');
        connect.push_str(&parts.database);
    }
    if secure {
        let mut options = vec![format!(
            "ssl_server_dn_match={}",
            if tls.mode == TlsMode::VerifyFull {
                "on"
            } else {
                "off"
            }
        )];
        if let Some(wallet) = &tls.root_cert {
            let folder = if wallet.is_dir() {
                wallet.clone()
            } else {
                wallet.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            options.push(format!("wallet_location={}", folder.display()));
        }
        connect.push('?');
        connect.push_str(&options.join("&"));
    }
    let privilege = match parts
        .param("privilege")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("" | "normal") => None,
        Some("sysdba") => Some(Privilege::Sysdba),
        Some("sysoper") => Some(Privilege::Sysoper),
        Some("sysasm") => Some(Privilege::Sysasm),
        Some("sysbackup") => Some(Privilege::Sysbackup),
        Some("sysdg") => Some(Privilege::Sysdg),
        Some("syskm") => Some(Privilege::Syskm),
        Some("sysrac") => Some(Privilege::Sysrac),
        Some(other) => return Err(privilege_error(other)),
    };
    Ok(Target {
        user: parts.user,
        password: parts.password,
        connect,
        privilege,
    })
}

fn privilege_error(name: &str) -> IdeError {
    error(
        "oracle.config",
        ErrorKind::InvalidConfig,
        format!("unknown privilege: {name}"),
        "use sysdba, sysoper, sysasm, sysbackup, sysdg, syskm or sysrac",
    )
}

fn open(url: &str) -> Result<Connection, IdeError> {
    init_client()?;
    let target = target(url)?;
    let mut connector = Connector::new(target.user, target.password, target.connect);
    if let Some(privilege) = target.privilege {
        connector.privilege(privilege);
    }
    let conn = connector
        .connect()
        .map_err(|cause| oracle_error("oracle.connect", cause))?;
    conn.execute(SESSION_FORMATS, &[])
        .map_err(|cause| oracle_error("oracle.connect", cause))?;
    let _ = conn.set_module("PHP IDE");
    Ok(conn)
}

impl Driver for OracleDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Oracle
    }

    fn test(&self, url: &str) -> Result<String, IdeError> {
        let conn = open(url)?;
        let (version, banner) = conn
            .server_version()
            .map_err(|cause| oracle_error("oracle.test", cause))?;
        let _ = conn.close();
        // "Oracle AI Database 26ai Free Release 23.26.4.0.0 - Develop, …"
        let name = banner.lines().next().unwrap_or("Oracle Database").trim();
        let name = name.split(" - ").next().unwrap_or(name);
        let version = version.to_string();
        Ok(if name.contains(&version) {
            name.to_string()
        } else {
            format!("{name} ({version})")
        })
    }

    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
        Ok(Box::new(OracleSession {
            conn: Arc::new(open(url)?),
            in_tx: false,
        }))
    }
}

/// The leading words of `sql`, lowercased, comments skipped.
fn leading_words(sql: &str, count: usize) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = sql;
    while words.len() < count {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, next)| next);
            continue;
        }
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, next)| next);
            continue;
        }
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || c == '#'))
            .unwrap_or(rest.len());
        if end == 0 {
            break;
        }
        words.push(rest[..end].to_ascii_lowercase());
        rest = &rest[end..];
    }
    words
}

/// Whether `sql` is PL/SQL, which keeps its final `;`.
fn is_plsql(sql: &str) -> bool {
    let words = leading_words(sql, 6);
    let word = |index: usize| words.get(index).map(String::as_str);
    match word(0) {
        Some("begin" | "declare") => true,
        Some("create") => {
            let mut index = 1;
            if word(index) == Some("or") && word(index + 1) == Some("replace") {
                index += 2;
            }
            if matches!(
                word(index),
                Some("editionable" | "noneditionable" | "editioning")
            ) {
                index += 1;
            }
            match word(index) {
                Some("procedure" | "function" | "package" | "trigger" | "library") => true,
                Some("type") => word(index + 1) == Some("body"),
                _ => false,
            }
        }
        _ => false,
    }
}

/// The text Oracle takes: no `/` line; `;` only after PL/SQL.
fn statement_text(sql: &str) -> String {
    let mut text = sql.trim_end();
    while let Some(before) = text.strip_suffix('/') {
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        if before[line_start..].trim().is_empty() {
            text = before.trim_end();
        } else {
            break;
        }
    }
    let text = text.trim();
    if is_plsql(text) {
        text.to_string()
    } else {
        text.trim_end_matches(';').trim_end().to_string()
    }
}

/// `.5` → `0.5`, `-.5` → `-0.5`.
fn number_text(text: String) -> String {
    if let Some(rest) = text.strip_prefix("-.") {
        format!("-0.{rest}")
    } else if text.starts_with('.') {
        format!("0{text}")
    } else {
        text
    }
}

/// A fetched value of a column of type `ty`.
fn value(value: &SqlValue, ty: &OracleType) -> Value {
    if value.is_null().unwrap_or(false) {
        return Value::Null;
    }
    let text = || value.get::<String>();
    let or_text = |result: oracle::Result<Value>| {
        result
            .or_else(|_| text().map(Value::Text))
            .unwrap_or_else(|cause| Value::Text(format!("<{ty}: {cause}>")))
    };
    match ty {
        OracleType::Number(_, scale) => or_text(text().map(|text| {
            let text = number_text(text);
            let whole = (*scale == 0 || *scale == -127) && !text.contains(['.', 'e', 'E']);
            match text.parse::<i64>() {
                Ok(number) if whole => Value::Int(number),
                _ => Value::Decimal(text),
            }
        })),
        OracleType::Float(_) => or_text(text().map(|text| Value::Decimal(number_text(text)))),
        OracleType::Int64 => or_text(value.get::<i64>().map(Value::Int)),
        OracleType::UInt64 => {
            or_text(
                value
                    .get::<u64>()
                    .map(|number| match i64::try_from(number) {
                        Ok(number) => Value::Int(number),
                        Err(_) => Value::Decimal(number.to_string()),
                    }),
            )
        }
        OracleType::BinaryFloat | OracleType::BinaryDouble => {
            or_text(value.get::<f64>().map(|number| {
                if number.is_finite() {
                    Value::Float(number)
                } else {
                    Value::Text(number.to_string())
                }
            }))
        }
        OracleType::Raw(_) | OracleType::LongRaw | OracleType::BLOB => {
            or_text(value.get::<Vec<u8>>().map(Value::Bytes))
        }
        OracleType::Date
        | OracleType::Timestamp(_)
        | OracleType::TimestampTZ(_)
        | OracleType::TimestampLTZ(_) => or_text(text().map(Value::Timestamp)),
        OracleType::Boolean => or_text(value.get::<bool>().map(Value::Bool)),
        OracleType::Json => or_text(text().map(Value::Json)),
        _ => or_text(text().map(Value::Text)),
    }
}

/// A value bound to a statement (dates and numbers as text, which the
/// session's formats convert; the empty string is Oracle's NULL).
fn bind(value: &Value) -> Box<dyn oracle::sql_type::ToSql> {
    match value {
        Value::Null => Box::new(String::new()),
        Value::Bool(flag) => Box::new(i64::from(*flag)),
        Value::Int(number) => Box::new(*number),
        Value::Float(number) => Box::new(*number),
        Value::Bytes(bytes) => Box::new(bytes.clone()),
        Value::Decimal(text)
        | Value::Text(text)
        | Value::Date(text)
        | Value::Time(text)
        | Value::Timestamp(text)
        | Value::Json(text) => Box::new(text.clone()),
    }
}

fn quote(name: &str) -> String {
    crate::grid::quote_ident(DriverKind::Oracle, name)
}

/// `"COLUMN" = :n` (or `IS NULL`) for a key; an old value of text or bytes
/// is compared with `DBMS_LOB.COMPARE`, which also takes CLOB and BLOB
/// columns (`=` does not).
fn condition(column: &str, value: &Value, old: bool, binds: &mut Vec<Value>) -> String {
    let quoted = quote(column);
    if value.is_null() {
        return format!("{quoted} IS NULL");
    }
    binds.push(value.clone());
    let parameter = format!(":{}", binds.len());
    match value {
        Value::Text(_) | Value::Json(_) if old => {
            format!("DBMS_LOB.COMPARE({quoted}, TO_CLOB({parameter})) = 0")
        }
        Value::Bytes(_) if old => {
            format!("DBMS_LOB.COMPARE({quoted}, TO_BLOB({parameter})) = 0")
        }
        _ => format!("{quoted} = {parameter}"),
    }
}

/// What a statement did.
struct Ran {
    has_rows: bool,
    handed: u64,
    affected: u64,
}

impl OracleSession {
    /// Runs `sql`, handing its rows (or a PL/SQL block's implicit result)
    /// to `sink` a batch at a time; commits after it in auto-commit.
    fn run(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<Ran, IdeError> {
        let text = statement_text(sql);
        let conn = self.conn.clone();
        let mut statement = conn
            .statement(&text)
            .fetch_array_size(batch.clamp(100, 1000) as u32)
            .build()
            .map_err(|cause| oracle_error("oracle.query", cause))?;
        let ran = if statement.is_query() {
            read_rows(&mut statement, batch, sink)?
        } else {
            statement
                .execute(&[])
                .map_err(|cause| oracle_error("oracle.query", cause))?;
            let affected = if statement.is_dml() {
                statement.row_count().unwrap_or(0)
            } else {
                0
            };
            let mut ran = Ran {
                has_rows: false,
                handed: 0,
                affected,
            };
            if statement.is_plsql() {
                if let Some(mut cursor) = statement
                    .implicit_result()
                    .map_err(|cause| oracle_error("oracle.query", cause))?
                {
                    let rows = cursor
                        .query()
                        .map_err(|cause| oracle_error("oracle.query", cause))?;
                    ran = hand_rows(rows, batch, sink)?;
                }
            }
            ran
        };
        drop(statement);
        self.after(sql)?;
        Ok(ran)
    }

    /// Keeps the transaction state after `sql`: committed in auto-commit;
    /// `COMMIT`, `ROLLBACK` and DDL end the open one.
    fn after(&mut self, sql: &str) -> Result<(), IdeError> {
        if let Some(open) = phpide_sql::analysis::transaction_effect(sql, DIALECT) {
            self.in_tx = self.in_tx && open;
        }
        if !self.in_tx && !phpide_sql::analysis::is_read_only(sql, DIALECT) {
            self.conn
                .commit()
                .map_err(|cause| oracle_error("oracle.commit", cause))?;
        }
        Ok(())
    }

    fn change(&mut self, sql: &str, binds: &[Value]) -> Result<u64, IdeError> {
        let values: Vec<Box<dyn oracle::sql_type::ToSql>> = binds.iter().map(bind).collect();
        let params: Vec<&dyn oracle::sql_type::ToSql> =
            values.iter().map(|value| value.as_ref()).collect();
        let statement = self
            .conn
            .execute(sql, &params)
            .map_err(|cause| oracle_error("oracle.edit", cause))?;
        let count = statement.row_count().unwrap_or(0);
        drop(statement);
        self.after(sql)?;
        Ok(count)
    }
}

fn read_rows(
    statement: &mut Statement,
    batch: usize,
    sink: &mut RowSink<'_>,
) -> Result<Ran, IdeError> {
    let rows = statement
        .query(&[])
        .map_err(|cause| oracle_error("oracle.query", cause))?;
    hand_rows(rows, batch, sink)
}

fn hand_rows(
    rows: oracle::ResultSet<'_, oracle::Row>,
    batch: usize,
    sink: &mut RowSink<'_>,
) -> Result<Ran, IdeError> {
    let columns: Vec<String> = rows
        .column_info()
        .iter()
        .map(|column| column.name().to_string())
        .collect();
    let types: Vec<OracleType> = rows
        .column_info()
        .iter()
        .map(|column| column.oracle_type().clone())
        .collect();
    let mut chunk: Vec<Vec<Value>> = Vec::new();
    let mut handed = 0u64;
    for row in rows {
        let row = row.map_err(|cause| oracle_error("oracle.fetch", cause))?;
        chunk.push(
            row.sql_values()
                .iter()
                .zip(&types)
                .map(|(sql_value, ty)| value(sql_value, ty))
                .collect(),
        );
        if chunk.len() >= batch.max(1) {
            handed += chunk.len() as u64;
            if !sink(&columns, std::mem::take(&mut chunk)) {
                return Ok(Ran {
                    has_rows: true,
                    handed,
                    affected: 0,
                });
            }
        }
    }
    if !chunk.is_empty() || handed == 0 {
        handed += chunk.len() as u64;
        sink(&columns, chunk);
    }
    Ok(Ran {
        has_rows: true,
        handed,
        affected: 0,
    })
}

impl DbSession for OracleSession {
    fn kind(&self) -> DriverKind {
        DriverKind::Oracle
    }

    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        let read = self.execute(
            "SELECT c.table_name, o.object_type, c.column_name, c.data_type, c.nullable \
             FROM all_tab_columns c JOIN all_objects o \
               ON o.owner = c.owner AND o.object_name = c.table_name \
              AND o.object_type IN ('TABLE', 'VIEW') \
             WHERE c.owner = SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') \
             ORDER BY c.table_name, c.column_id",
            &QueryOptions::default(),
        )?;
        let ExecResult::Rows { rows, .. } = read else {
            return Ok(SchemaMeta::default());
        };
        let mut tables: Vec<TableMeta> = Vec::new();
        for row in rows {
            let text = |index: usize| row.get(index).map(Value::display).unwrap_or_default();
            if tables.last().is_none_or(|table| table.name != text(0)) {
                tables.push(TableMeta {
                    name: text(0),
                    kind: if text(1) == "VIEW" { "view" } else { "table" }.into(),
                    columns: Vec::new(),
                });
            }
            if let Some(table) = tables.last_mut() {
                table.columns.push(ColumnMeta {
                    name: text(2),
                    type_name: text(3),
                    nullable: text(4) == "Y",
                    primary_key: false,
                });
            }
        }
        Ok(SchemaMeta {
            tables,
            partial_errors: Vec::new(),
        })
    }

    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut columns: Vec<String> = Vec::new();
        let mut complete = true;
        let max = opts.max_rows;
        let ran = {
            let mut sink = |names: &[String], chunk: Vec<Vec<Value>>| {
                if columns.is_empty() {
                    columns = names.to_vec();
                }
                for row in chunk {
                    if max.is_some_and(|max| rows.len() as u64 >= max) {
                        complete = false;
                        return false;
                    }
                    rows.push(row);
                }
                true
            };
            let batch = max.map_or(500, |max| (max as usize).clamp(1, 500));
            self.run(sql, batch, &mut sink)?
        };
        if !ran.has_rows {
            return Ok(ExecResult::Affected {
                count: ran.affected,
                message: "ok".into(),
            });
        }
        let total = (opts.limit.is_none() && complete).then_some(rows.len() as u64);
        Ok(ExecResult::Rows {
            columns,
            rows,
            total,
        })
    }

    fn cancel(&self) {
        let _ = self.conn.break_execution();
    }

    fn cancellation_callback(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let conn = self.conn.clone();
        Some(Arc::new(move || {
            let _ = conn.break_execution();
        }))
    }

    fn in_transaction(&self) -> bool {
        self.in_tx
    }

    fn begin(&mut self) -> Result<(), IdeError> {
        self.in_tx = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), IdeError> {
        self.conn
            .commit()
            .map_err(|cause| oracle_error("oracle.commit", cause))?;
        self.in_tx = false;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), IdeError> {
        self.conn
            .rollback()
            .map_err(|cause| oracle_error("oracle.rollback", cause))?;
        self.in_tx = false;
        Ok(())
    }

    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        if update.key.is_empty() || update.changes.is_empty() {
            return Err(error(
                "oracle.edit",
                ErrorKind::InvalidConfig,
                "a key and at least one change are required",
                "reload the table",
            ));
        }
        let table = crate::grid::qualified(self.kind(), update.schema.as_deref(), &update.table);
        let mut binds = Vec::new();
        let sets = update
            .changes
            .iter()
            .map(|change| {
                if change.new.is_null() {
                    format!("{} = NULL", quote(&change.column))
                } else {
                    binds.push(change.new.clone());
                    format!("{} = :{}", quote(&change.column), binds.len())
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut conditions = Vec::new();
        for (column, value) in &update.key {
            conditions.push(condition(column, value, false, &mut binds));
        }
        for change in &update.changes {
            conditions.push(condition(&change.column, &change.old, true, &mut binds));
        }
        self.change(
            &format!(
                "UPDATE {table} SET {sets} WHERE {}",
                conditions.join(" AND ")
            ),
            &binds,
        )
    }

    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        if insert.values.is_empty() {
            return Err(error(
                "oracle.edit",
                ErrorKind::InvalidInput,
                "Oracle needs at least one value to insert a row",
                "fill in a column of the new row",
            ));
        }
        let table = crate::grid::qualified(self.kind(), insert.schema.as_deref(), &insert.table);
        let columns = insert
            .values
            .iter()
            .map(|(column, _)| quote(column))
            .collect::<Vec<_>>()
            .join(", ");
        let mut binds = Vec::new();
        let values = insert
            .values
            .iter()
            .map(|(_, value)| {
                if value.is_null() {
                    "NULL".to_string()
                } else {
                    binds.push(value.clone());
                    format!(":{}", binds.len())
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.change(
            &format!("INSERT INTO {table} ({columns}) VALUES ({values})"),
            &binds,
        )
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        if delete.key.is_empty() {
            return Err(error(
                "oracle.edit",
                ErrorKind::InvalidConfig,
                "a delete needs the row's key",
                "reload the table",
            ));
        }
        let table = crate::grid::qualified(self.kind(), delete.schema.as_deref(), &delete.table);
        let mut binds = Vec::new();
        let conditions = delete
            .key
            .iter()
            .map(|(column, value)| condition(column, value, false, &mut binds))
            .collect::<Vec<_>>()
            .join(" AND ");
        self.change(&format!("DELETE FROM {table} WHERE {conditions}"), &binds)
    }

    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        let ran = self.run(sql, batch.max(1), sink)?;
        if !ran.has_rows {
            return Err(not_a_query());
        }
        Ok(ran.handed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_as_oracle_takes_them() {
        assert_eq!(statement_text("SELECT 1 FROM dual;"), "SELECT 1 FROM dual");
        assert_eq!(statement_text("  delete from t ;  \n"), "delete from t");
        assert_eq!(
            statement_text("BEGIN\n  NULL;\nEND;\n/\n"),
            "BEGIN\n  NULL;\nEND;"
        );
        assert_eq!(
            statement_text("create or replace editionable package body p as end;\n/"),
            "create or replace editionable package body p as end;"
        );
        assert_eq!(
            statement_text("-- note\nCREATE TYPE BODY t AS END;"),
            "-- note\nCREATE TYPE BODY t AS END;"
        );
        assert_eq!(
            statement_text("CREATE TYPE point AS OBJECT (x NUMBER);"),
            "CREATE TYPE point AS OBJECT (x NUMBER)"
        );
        assert_eq!(
            statement_text("SELECT 4/2 FROM dual"),
            "SELECT 4/2 FROM dual"
        );
        assert!(is_plsql("/* x */ declare n number; begin null; end;"));
        assert!(!is_plsql("create table t (n number)"));
    }

    #[test]
    fn numbers_keep_their_leading_zero() {
        assert_eq!(number_text(".5".into()), "0.5");
        assert_eq!(number_text("-.25".into()), "-0.25");
        assert_eq!(number_text("12".into()), "12");
    }

    #[test]
    fn easy_connect_strings() {
        let plain = target("oracle://scott:tiger@db.local/FREEPDB1").unwrap();
        assert_eq!(plain.connect, "//db.local:1521/FREEPDB1");
        assert!(plain.privilege.is_none());
        let secure = target(
            "oracle://scott:tiger@db.local/svc?sslmode=verify-full&sslrootcert=/w/ewallet.pem",
        )
        .unwrap();
        assert_eq!(
            secure.connect,
            "tcps://db.local:2484/svc?ssl_server_dn_match=on&wallet_location=/w"
        );
        let admin = target("oracle://sys:pw@[::1]:1522/FREE?privilege=SYSDBA").unwrap();
        assert_eq!(admin.connect, "//[::1]:1522/FREE");
        assert!(matches!(admin.privilege, Some(Privilege::Sysdba)));
        assert_eq!(
            target("oracle://a:b@h/s?privilege=root")
                .err()
                .unwrap()
                .kind,
            ErrorKind::InvalidConfig
        );
    }

    /// Oracle runs apart (`scripts/db-test-servers.sh oracle`, the nightly
    /// `oracle` workflow): without it the test is SKIPPED, not BLOCKED,
    /// which the `database` job of the CI refuses.
    fn server(what: &str) -> Option<String> {
        match std::env::var("PHPIDE_TEST_ORACLE_URL") {
            Ok(url) => Some(url),
            Err(_) => {
                eprintln!("SKIPPED: PHPIDE_TEST_ORACLE_URL missing; {what} not checked");
                None
            }
        }
    }

    fn run(session: &mut Box<dyn DbSession>, sql: &str) -> ExecResult {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"))
    }

    fn fetch(session: &mut Box<dyn DbSession>, sql: &str) -> Vec<Vec<Value>> {
        match run(session, sql) {
            ExecResult::Rows { rows, .. } => rows,
            other => panic!("{sql}: {other:?}"),
        }
    }

    #[test]
    fn real_oracle_contract_when_configured() {
        let Some(url) = server("the Oracle driver") else {
            return;
        };
        let driver = OracleDriver;
        let wrong = url.replacen(":gate@", ":wrong@", 1);
        assert_eq!(
            driver.test(&wrong).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        let version = driver.test(&url).unwrap();
        assert!(version.starts_with("Oracle "), "{version}");
        assert!(!version.contains(" - "), "{version}");
        let mut s = driver.connect(&url).unwrap();
        let _ = s.execute("DROP TABLE phpide_gate PURGE", &QueryOptions::default());
        run(
            &mut s,
            "CREATE TABLE phpide_gate (id NUMBER(10) PRIMARY KEY, name VARCHAR2(40), \
             amount NUMBER(12, 2), ratio BINARY_DOUBLE, at TIMESTAMP(3), day DATE, \
             blob_data RAW(8), notes CLOB, big NUMBER)",
        );
        let ExecResult::Affected { count, .. } = run(
            &mut s,
            "INSERT INTO phpide_gate VALUES (1, 'ação', 12.5, 0.25, \
             TIMESTAMP '2024-01-01 10:00:00.500', DATE '2024-02-29', HEXTORAW('CAFE'), \
             'long text', 123456789012345678901234567890);",
        ) else {
            panic!("insert")
        };
        assert_eq!(count, 1);
        run(
            &mut s,
            "INSERT INTO phpide_gate (id, amount) VALUES (2, .5)",
        );
        let ExecResult::Rows {
            columns,
            rows,
            total,
        } = run(&mut s, "SELECT * FROM phpide_gate ORDER BY id")
        else {
            panic!("rows")
        };
        assert_eq!(
            columns,
            [
                "ID",
                "NAME",
                "AMOUNT",
                "RATIO",
                "AT",
                "DAY",
                "BLOB_DATA",
                "NOTES",
                "BIG"
            ]
        );
        assert_eq!(total, Some(2));
        assert_eq!(rows[0][0], Value::Int(1));
        assert_eq!(rows[0][1], Value::Text("ação".into()));
        assert_eq!(rows[0][2], Value::Decimal("12.5".into()));
        assert_eq!(rows[0][3], Value::Float(0.25));
        assert_eq!(
            rows[0][4],
            Value::Timestamp("2024-01-01 10:00:00.500".into())
        );
        assert_eq!(rows[0][5], Value::Timestamp("2024-02-29 00:00:00".into()));
        assert_eq!(rows[0][6], Value::Bytes(vec![0xca, 0xfe]));
        assert_eq!(rows[0][7], Value::Text("long text".into()));
        assert_eq!(
            rows[0][8],
            Value::Decimal("123456789012345678901234567890".into())
        );
        assert_eq!(rows[1][1], Value::Null);
        assert_eq!(rows[1][2], Value::Decimal("0.5".into()));
        assert_eq!(
            fetch(&mut s, "SELECT COUNT(*) FROM phpide_gate")[0][0],
            Value::Int(2)
        );

        // Auto-commit: another session sees the rows; Manual commit: not
        // until COMMIT.
        let mut other = driver.connect(&url).unwrap();
        assert_eq!(
            fetch(&mut other, "SELECT COUNT(*) FROM phpide_gate")[0][0],
            Value::Int(2)
        );
        s.begin().unwrap();
        run(&mut s, "INSERT INTO phpide_gate (id) VALUES (3)");
        assert!(s.in_transaction());
        assert_eq!(
            fetch(&mut other, "SELECT COUNT(*) FROM phpide_gate")[0][0],
            Value::Int(2)
        );
        s.rollback().unwrap();
        assert!(!s.in_transaction());
        s.begin().unwrap();
        run(&mut s, "INSERT INTO phpide_gate (id) VALUES (3)");
        run(&mut s, "COMMIT");
        assert!(!s.in_transaction());
        assert_eq!(
            fetch(&mut other, "SELECT COUNT(*) FROM phpide_gate")[0][0],
            Value::Int(3)
        );

        // The data editor: binds, NULLs, a CLOB in the old values.
        let key = vec![("ID".to_string(), Value::Int(1))];
        let changed = s
            .update_row(&RowUpdate {
                schema: None,
                table: "PHPIDE_GATE".into(),
                key: key.clone(),
                changes: vec![
                    ColumnUpdate {
                        column: "NOTES".into(),
                        old: Value::Text("long text".into()),
                        new: Value::Text("it's new".into()),
                    },
                    ColumnUpdate {
                        column: "AT".into(),
                        old: Value::Timestamp("2024-01-01 10:00:00.500".into()),
                        new: Value::Timestamp("2025-06-01 08:30:00.250".into()),
                    },
                    ColumnUpdate {
                        column: "NAME".into(),
                        old: Value::Text("ação".into()),
                        new: Value::Null,
                    },
                ],
            })
            .unwrap();
        assert_eq!(changed, 1);
        let stale = s
            .update_row(&RowUpdate {
                schema: None,
                table: "PHPIDE_GATE".into(),
                key: key.clone(),
                changes: vec![ColumnUpdate {
                    column: "NOTES".into(),
                    old: Value::Text("long text".into()),
                    new: Value::Text("lost".into()),
                }],
            })
            .unwrap();
        assert_eq!(stale, 0, "the old value no longer matches");
        let row = &fetch(
            &mut s,
            "SELECT name, at, notes FROM phpide_gate WHERE id = 1",
        )[0];
        assert_eq!(row[0], Value::Null);
        assert_eq!(row[1], Value::Timestamp("2025-06-01 08:30:00.250".into()));
        assert_eq!(row[2], Value::Text("it's new".into()));
        let inserted = s
            .insert_row(&RowInsert {
                schema: None,
                table: "PHPIDE_GATE".into(),
                values: vec![
                    ("ID".into(), Value::Int(4)),
                    ("AMOUNT".into(), Value::Decimal("7.25".into())),
                    ("DAY".into(), Value::Timestamp("2024-03-01 00:00:00".into())),
                    ("BLOB_DATA".into(), Value::Bytes(vec![1, 2])),
                ],
            })
            .unwrap();
        assert_eq!(inserted, 1);
        let deleted = s
            .delete_row(&RowDelete {
                schema: None,
                table: "PHPIDE_GATE".into(),
                key: vec![("ID".into(), Value::Int(4))],
            })
            .unwrap();
        assert_eq!(deleted, 1);

        // PL/SQL with `/`, its implicit result; errors with their code.
        run(
            &mut s,
            "BEGIN\n  UPDATE phpide_gate SET amount = amount + 1 WHERE id = 2;\nEND;\n/",
        );
        let ExecResult::Rows { rows: result, .. } = run(
            &mut s,
            "DECLARE c SYS_REFCURSOR; BEGIN OPEN c FOR SELECT id FROM phpide_gate ORDER BY id; \
             DBMS_SQL.RETURN_RESULT(c); END;",
        ) else {
            panic!("implicit result")
        };
        assert_eq!(result.len(), 3);
        let error = s
            .execute("SELECT * FROM phpide_nope", &QueryOptions::default())
            .unwrap_err();
        assert!(error.message.starts_with("ORA-00942"), "{error:?}");

        // A result cut at max_rows; a stream; cancel of a long query.
        let many = "SELECT level FROM dual CONNECT BY level <= 100000";
        let ExecResult::Rows {
            rows: cut, total, ..
        } = s
            .execute(
                many,
                &QueryOptions {
                    max_rows: Some(10),
                    ..QueryOptions::default()
                },
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!((cut.len(), total), (10, None));
        let mut seen = 0;
        let handed = s
            .stream(many, 1000, &mut |_, chunk| {
                seen += chunk.len();
                seen < 3000
            })
            .unwrap();
        assert_eq!((seen, handed), (3000, 3000));
        let interrupt = s.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                s.execute(
                    "SELECT COUNT(*) FROM all_objects a, all_objects b, all_objects c",
                    &QueryOptions::default(),
                )
            });
            std::thread::sleep(std::time::Duration::from_millis(500));
            interrupt();
            worker.join().unwrap()
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert_eq!(fetch(&mut s, "SELECT 1 FROM dual")[0][0], Value::Int(1));
        run(&mut s, "DROP TABLE phpide_gate PURGE");
    }
}
