//! Microsoft SQL Server (Phase 21): TDS through `tiberius`, an asynchronous
//! client run on a single-threaded tokio runtime that belongs to the
//! session's thread (D9), so nothing asynchronous leaks out of the driver.
//!
//! - URL: `sqlserver://user:password@host:1433/database`, with `instance=`
//!   (a named instance found through SQL Browser when there is no port) and
//!   the `ssl*` options of [`crate::tls`]: `disable` sends nothing
//!   encrypted, `prefer` encrypts what the server accepts, `require`
//!   encrypts without checking the certificate, `verify-ca` and
//!   `verify-full` check it (`verify-ca` without the name: one handshake
//!   first finds a name the certificate is for, see `tds_tls`);
//!   `sslcert`/`sslkey` (with `sslpassword`) send a client certificate.
//! - `authentication`: `sql` (the default, a SQL Server login), the
//!   Microsoft Entra ID ones (`ActiveDirectoryInteractive`, `…Password`,
//!   `…ServicePrincipal`, `…AzCli`/`…Default`, `…AccessToken`, see
//!   [`super::entra`]), and on Windows `windows` (a domain user and
//!   password, `DOMAIN\user`) and `integrated` (the user logged in).
//! - Each statement is a batch of its own; statements that change rows
//!   (`INSERT`, `UPDATE`, `DELETE`, `MERGE` without `OUTPUT`) go as RPC
//!   calls, so the server reports the rows affected.
//! - Cancel sends a TDS attention. The client library cannot always read
//!   the server's acknowledgement (it gives up after the statement's own
//!   end): then the connection is opened again, and an open transaction is
//!   rolled back by the server (L-34). A result cut at the row limit is read
//!   to its end instead, so the session keeps its state.
//! - The open transaction is read back after every statement
//!   (`@@TRANCOUNT`): `XACT_ABORT` and errors can end it on the server.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use futures_util::TryStreamExt;
use phpide_core::{Component, ErrorKind, IdeError};
use tiberius::{
    AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, QueryItem, ToSql,
};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::contracts::*;
use crate::drivers::net::NetUrl;
use crate::tls::{TlsMode, TlsOptions};
use crate::value::Value;

type Conn = Client<Compat<TcpStream>>;

const DIALECT: phpide_sql::Dialect = phpide_sql::Dialect::SqlServer;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// What SSMS turns on: needed, among other things, for indexes on computed
/// columns and filtered indexes, and for `"…"` to be an identifier.
const SESSION_OPTIONS: &str = "SET ANSI_NULLS ON; SET ANSI_PADDING ON; SET ANSI_WARNINGS ON; \
     SET ARITHABORT ON; SET CONCAT_NULL_YIELDS_NULL ON; SET QUOTED_IDENTIFIER ON; \
     SET NUMERIC_ROUNDABORT OFF";

pub struct SqlServerDriver;

pub struct SqlServerSession {
    // The client goes before the runtime it runs on.
    client: Conn,
    runtime: tokio::runtime::Runtime,
    /// To open the connection again after a cancel.
    url: String,
    in_tx: bool,
    /// `SHOWPLAN_XML` or `STATISTICS XML` is on: every statement goes as a
    /// batch, so its plan comes back.
    plans: bool,
    /// Bumped by every cancel; a statement waits for a change after it
    /// starts, so a cancel sent while idle does not stop the next one.
    cancel: Arc<watch::Sender<u64>>,
}

impl SqlServerDriver {
    pub fn boxed() -> Box<dyn Driver> {
        Box::new(Self)
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, IdeError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            IdeError::new(
                Component::Db,
                "sqlserver.runtime",
                ErrorKind::Other,
                "could not start the SQL Server client",
                "report this",
            )
            .with_detail(error.to_string())
        })
}

fn cancelled_error(rolled_back: bool) -> IdeError {
    IdeError::new(
        Component::Db,
        "sqlserver.cancel",
        ErrorKind::Cancelled,
        if rolled_back {
            "query cancelled by the user; the connection was opened again and its open \
             transaction was rolled back"
        } else {
            "query cancelled by the user"
        },
        "run the statement again if you still need its result",
    )
}

fn db_error(operation: &str, error: tiberius::error::Error) -> IdeError {
    use tiberius::error::Error;
    let (kind, message, action, detail) = match &error {
        Error::Server(token) => {
            let kind = match token.code() {
                // Login failed; cannot open the database the login asked for.
                18456 | 4060 | 18452 => ErrorKind::PermissionDenied,
                229 | 230 | 262 | 297 | 300 => ErrorKind::PermissionDenied,
                _ => ErrorKind::Other,
            };
            let action = if kind == ErrorKind::PermissionDenied {
                "check the data source user, password and database"
            } else {
                "check the SQL"
            };
            let line = if token.line() > 0 {
                format!(", Line {}", token.line())
            } else {
                String::new()
            };
            (
                kind,
                token.message().to_string(),
                action,
                format!(
                    "Msg {}, Level {}, State {}{line}: {}",
                    token.code(),
                    token.class(),
                    token.state(),
                    token.message()
                ),
            )
        }
        Error::Io { .. } => (
            ErrorKind::Io,
            format!("SQL Server failed in {operation}"),
            "check host, port and that SQL Server accepts TCP connections",
            error.to_string(),
        ),
        Error::Tls(_) => (
            ErrorKind::PermissionDenied,
            "the TLS connection to SQL Server failed".to_string(),
            "check sslmode and the server's certificate (sslrootcert)",
            error.to_string(),
        ),
        _ => (
            ErrorKind::Other,
            format!("SQL Server failed in {operation}"),
            "check the SQL and the connection",
            error.to_string(),
        ),
    };
    IdeError::new(Component::Db, operation.to_string(), kind, message, action).with_detail(detail)
}

fn config_error(message: impl Into<String>, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        "sqlserver.config",
        ErrorKind::InvalidConfig,
        message.into(),
        action.to_string(),
    )
}

/// The client settings of a data source URL, where to open the socket,
/// the TLS options, and the Entra ID login whose token `connect` gets.
fn config(
    url: &str,
) -> Result<(Config, NetUrl, TlsOptions, Option<super::entra::Login>), IdeError> {
    let (url, tls) = TlsOptions::from_url(url)?;
    let parts = NetUrl::parse(&url)?;
    let mut config = Config::new();
    config.host(&parts.host);
    if let Some(port) = parts.port {
        config.port(port);
    }
    if let Some(instance) = parts.param("instance").filter(|name| !name.is_empty()) {
        config.instance_name(instance);
    }
    if !parts.database.is_empty() {
        config.database(&parts.database);
    }
    config.application_name("PHP IDE");
    let mut entra = None;
    match parts.param("authentication").map(str::to_ascii_lowercase).as_deref() {
        Some("sql") | Some("sqlpassword") | Some("") | None => {
            config.authentication(AuthMethod::sql_server(&parts.user, &parts.password));
        }
        #[cfg(windows)]
        Some("windows" | "ntlm") => {
            config.authentication(AuthMethod::windows(&parts.user, &parts.password));
        }
        #[cfg(windows)]
        Some("integrated" | "activedirectoryintegrated") => {
            config.authentication(AuthMethod::Integrated);
        }
        #[cfg(not(windows))]
        Some(other @ ("windows" | "ntlm" | "integrated" | "activedirectoryintegrated")) => {
            return Err(config_error(
                format!("authentication={other} (a Windows login) works in the IDE on Windows"),
                "use a SQL Server login or Microsoft Entra ID (ActiveDirectoryInteractive, …Password, …AzCli)",
            ))
        }
        Some(other) => match super::entra::Method::parse(other) {
            Some(method) => {
                entra = Some(super::entra::Login {
                    method,
                    user: parts.user.clone(),
                    password: parts.password.clone(),
                    tenant: parts.param("tenant").unwrap_or_default().to_string(),
                    client_id: parts.param("clientid").unwrap_or_default().to_string(),
                });
            }
            None => {
                return Err(config_error(
                    format!("authentication={other} is not supported"),
                    "use sql, ActiveDirectoryInteractive, ActiveDirectoryPassword, \
                     ActiveDirectoryServicePrincipal, ActiveDirectoryAzCli or \
                     ActiveDirectoryAccessToken",
                ))
            }
        },
    }
    match (&tls.client_cert, &tls.client_key) {
        // A key with a password goes decrypted, in a private file, while
        // the connection opens (`connect`).
        (Some(cert), Some(key)) if tls.key_password.is_none() => {
            crate::tls::read_private_key(key, None)?;
            config.client_certificate(cert.clone(), key.clone())
        }
        (Some(_), Some(_)) | (None, None) => {}
        _ => {
            return Err(config_error(
                "sslcert and sslkey go together",
                "set both, or neither",
            ))
        }
    }
    match tls.mode {
        TlsMode::Disable => config.encryption(EncryptionLevel::NotSupported),
        TlsMode::Prefer => {
            config.encryption(EncryptionLevel::Off);
            config.trust_cert();
        }
        TlsMode::Require => {
            config.encryption(EncryptionLevel::Required);
            config.trust_cert();
        }
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            config.encryption(EncryptionLevel::Required);
            if let Some(root) = &tls.root_cert {
                config.trust_cert_ca(root.to_string_lossy());
            }
        }
    }
    Ok((config, parts, tls, entra))
}

fn silent() -> IdeError {
    IdeError::new(
        Component::Db,
        "sqlserver.connect",
        ErrorKind::Io,
        "SQL Server did not answer in 30 s",
        "check host, port and the network",
    )
}

/// The socket to the server: its port, or the named instance's (SQL
/// Browser) when there is no port.
async fn socket(config: &Config, parts: &NetUrl) -> Result<TcpStream, tiberius::error::Error> {
    if parts.port.is_none() && parts.param("instance").is_some() {
        use tiberius::SqlBrowser;
        TcpStream::connect_named(config).await
    } else {
        Ok(TcpStream::connect((parts.connect_host(), parts.port.unwrap_or(1433))).await?)
    }
}

/// Opens the connection (following an Azure SQL redirect once).
async fn open(mut config: Config, parts: &NetUrl) -> Result<Conn, tiberius::error::Error> {
    let mut connect_host = parts.connect_host().to_string();
    for _ in 0..2 {
        let port = parts.port.unwrap_or(1433);
        let tcp = if parts.port.is_none() && parts.param("instance").is_some() {
            use tiberius::SqlBrowser;
            TcpStream::connect_named(&config).await?
        } else {
            TcpStream::connect((connect_host.as_str(), port)).await?
        };
        tcp.set_nodelay(true)?;
        match Client::connect(config.clone(), tcp.compat_write()).await {
            Err(tiberius::error::Error::Routing { host, port }) => {
                config.host(&host);
                config.port(port);
                connect_host = host;
            }
            other => return other,
        }
    }
    Err(tiberius::error::Error::Protocol(
        "the server redirected the connection more than once".into(),
    ))
}

fn connect(url: &str) -> Result<(Conn, tokio::runtime::Runtime), IdeError> {
    // The client builds its TLS settings with the process's provider.
    crate::tls::install_provider();
    let (mut config, parts, tls, entra) = config(url)?;
    if let Some(login) = &entra {
        let token = super::entra::token(login, &super::entra::send, &super::entra::open_browser)?;
        config.authentication(AuthMethod::aad_token(token));
    }
    let runtime = runtime()?;
    let _key = match (&tls.client_cert, &tls.client_key, &tls.key_password) {
        (Some(cert), Some(key), Some(password)) => {
            let key = crate::tls::read_private_key(key, Some(password))?;
            // The client library goes by the extension.
            let path = crate::tools::secret_path("sqlserver-key").with_extension("pem");
            let file = crate::tools::SecretFile::write(&path, &crate::tls::private_key_pem(&key))
                .map_err(|error| {
                IdeError::new(
                    Component::Db,
                    "sqlserver.tls",
                    ErrorKind::Io,
                    "cannot prepare the client key",
                    "check the free space of ~/.cache",
                )
                .with_detail(error.to_string())
            })?;
            config.client_certificate(cert.clone(), path);
            Some(file)
        }
        _ => None,
    };
    if tls.mode == TlsMode::VerifyCa {
        let tcp = runtime.block_on(async {
            let tcp = tokio::time::timeout(CONNECT_TIMEOUT, socket(&config, &parts))
                .await
                .map_err(|_| silent())?
                .map_err(|error| db_error("sqlserver.connect", error))?;
            let std = tcp.into_std().and_then(|tcp| {
                tcp.set_nonblocking(false)?;
                Ok(tcp)
            });
            std.map_err(|error| db_error("sqlserver.connect", error.into()))
        })?;
        let shown = format!("{}:{}", parts.host, parts.port.unwrap_or(1433));
        let name = super::tds_tls::certificate_name(tcp, &parts.host, &shown, &tls)?;
        config.hostname_in_certificate(name);
    }
    let client = runtime.block_on(async {
        let mut client = tokio::time::timeout(CONNECT_TIMEOUT, open(config, &parts))
            .await
            .map_err(|_| silent())?
            .map_err(|error| db_error("sqlserver.connect", error))?;
        drain(&mut client, SESSION_OPTIONS)
            .await
            .map_err(|error| db_error("sqlserver.connect", error))?;
        Ok::<_, IdeError>(client)
    })?;
    Ok((client, runtime))
}

/// Runs a batch and drops whatever it returns.
async fn drain(client: &mut Conn, sql: &str) -> Result<(), tiberius::error::Error> {
    client.simple_query(sql).await?.into_results().await?;
    Ok(())
}

/// The first column of the first row of a batch.
async fn scalar(client: &mut Conn, sql: &str) -> Result<Option<Value>, tiberius::error::Error> {
    let rows = client.simple_query(sql).await?.into_first_result().await?;
    Ok(rows.into_iter().next().and_then(|row| {
        let ty = row.columns().first().map(|column| column.column_type())?;
        row.into_iter().next().map(|data| value(data, ty))
    }))
}

impl Driver for SqlServerDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::SqlServer
    }

    fn test(&self, url: &str) -> Result<String, IdeError> {
        let (mut client, runtime) = connect(url)?;
        let rows = runtime
            .block_on(async {
                client
                    .simple_query(
                        "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(64)), \
                         CAST(SERVERPROPERTY('EngineEdition') AS int)",
                    )
                    .await?
                    .into_first_result()
                    .await
            })
            .map_err(|error| db_error("sqlserver.test", error))?;
        let (version, edition) = rows
            .first()
            .map(|row| {
                (
                    row.get::<&str, _>(0).unwrap_or_default().to_string(),
                    row.get::<i32, _>(1).unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        Ok(product_name(&version, edition))
    }

    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
        let (client, runtime) = connect(url)?;
        let (cancel, _) = watch::channel(0u64);
        let mut session = SqlServerSession {
            client,
            runtime,
            url: url.to_string(),
            in_tx: false,
            plans: false,
            cancel: Arc::new(cancel),
        };
        session.refresh_transaction();
        Ok(Box::new(session))
    }
}

/// `SQL Server 2022 (16.0.4135.4)`, `Azure SQL Database (12.0.2000.8)`.
fn product_name(version: &str, edition: i32) -> String {
    let major = version
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok());
    let name = match edition {
        5 => "Azure SQL Database".to_string(),
        8 => "Azure SQL Managed Instance".to_string(),
        _ => match major {
            Some(17) => "SQL Server 2025".into(),
            Some(16) => "SQL Server 2022".into(),
            Some(15) => "SQL Server 2019".into(),
            Some(14) => "SQL Server 2017".into(),
            Some(13) => "SQL Server 2016".into(),
            Some(12) => "SQL Server 2014".into(),
            Some(11) => "SQL Server 2012".into(),
            _ => "SQL Server".into(),
        },
    };
    if version.is_empty() {
        name
    } else {
        format!("{name} ({version})")
    }
}

fn date_text(date: time::Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// `HH:MM:SS`, with the fraction (trailing zeros dropped) when there is one.
fn time_text(time: time::Time) -> String {
    let mut text = format!(
        "{:02}:{:02}:{:02}",
        time.hour(),
        time.minute(),
        time.second()
    );
    let nanos = time.nanosecond();
    if nanos > 0 {
        let fraction = format!("{nanos:09}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text
}

fn value(data: ColumnData<'static>, ty: ColumnType) -> Value {
    use tiberius::FromSql;
    let timestamp = |data: &ColumnData<'static>| {
        time::PrimitiveDateTime::from_sql(data)
            .ok()
            .flatten()
            .map(|at| {
                Value::Timestamp(format!("{} {}", date_text(at.date()), time_text(at.time())))
            })
    };
    match data {
        ColumnData::U8(value) => value.map_or(Value::Null, |value| Value::Int(value.into())),
        ColumnData::I16(value) => value.map_or(Value::Null, |value| Value::Int(value.into())),
        ColumnData::I32(value) => value.map_or(Value::Null, |value| Value::Int(value.into())),
        ColumnData::I64(value) => value.map_or(Value::Null, Value::Int),
        ColumnData::F32(value) => value.map_or(Value::Null, |value| Value::Float(value.into())),
        // money and smallmoney arrive as a float: four decimal places, as
        // SQL Server prints them.
        ColumnData::F64(Some(value)) if matches!(ty, ColumnType::Money | ColumnType::Money4) => {
            Value::Decimal(format!("{value:.4}"))
        }
        ColumnData::F64(value) => value.map_or(Value::Null, Value::Float),
        ColumnData::Bit(value) => value.map_or(Value::Null, Value::Bool),
        ColumnData::String(value) => {
            value.map_or(Value::Null, |text| Value::Text(text.into_owned()))
        }
        ColumnData::Guid(value) => value.map_or(Value::Null, |guid| {
            Value::Text(guid.to_string().to_uppercase())
        }),
        ColumnData::Binary(value) => {
            value.map_or(Value::Null, |bytes| Value::Bytes(bytes.into_owned()))
        }
        ColumnData::Numeric(value) => {
            value.map_or(Value::Null, |number| Value::Decimal(number.to_string()))
        }
        ColumnData::Xml(value) => value.map_or(Value::Null, |xml| Value::Text(xml.to_string())),
        ColumnData::Date(None)
        | ColumnData::Time(None)
        | ColumnData::DateTime(None)
        | ColumnData::SmallDateTime(None)
        | ColumnData::DateTime2(None)
        | ColumnData::DateTimeOffset(None) => Value::Null,
        data @ ColumnData::Date(_) => time::Date::from_sql(&data)
            .ok()
            .flatten()
            .map_or(Value::Null, |date| Value::Date(date_text(date))),
        data @ ColumnData::Time(_) => time::Time::from_sql(&data)
            .ok()
            .flatten()
            .map_or(Value::Null, |time| Value::Time(time_text(time))),
        data @ (ColumnData::DateTime(_)
        | ColumnData::SmallDateTime(_)
        | ColumnData::DateTime2(_)) => timestamp(&data).unwrap_or(Value::Null),
        data @ ColumnData::DateTimeOffset(_) => time::OffsetDateTime::from_sql(&data)
            .ok()
            .flatten()
            .map_or(Value::Null, |at| {
                let offset = at.offset();
                let (hours, minutes, _) = offset.as_hms();
                Value::Timestamp(format!(
                    "{} {} {}{:02}:{:02}",
                    date_text(at.date()),
                    time_text(at.time()),
                    if offset.is_negative() { '-' } else { '+' },
                    hours.unsigned_abs(),
                    minutes.unsigned_abs()
                ))
            }),
    }
}

/// A [`Value`] as a statement parameter. NULL is written in the SQL instead
/// (an untyped NULL parameter cannot go into every column type).
struct Param<'a>(&'a Value);

impl ToSql for Param<'_> {
    fn to_sql(&self) -> ColumnData<'_> {
        match self.0 {
            Value::Null => ColumnData::String(None),
            Value::Bool(value) => ColumnData::Bit(Some(*value)),
            Value::Int(value) => ColumnData::I64(Some(*value)),
            Value::Float(value) => ColumnData::F64(Some(*value)),
            Value::Bytes(bytes) => ColumnData::Binary(Some(Cow::Borrowed(bytes))),
            Value::Decimal(text)
            | Value::Text(text)
            | Value::Date(text)
            | Value::Time(text)
            | Value::Timestamp(text)
            | Value::Json(text) => ColumnData::String(Some(Cow::Borrowed(text))),
        }
    }
}

/// Statements whose rows changed are counted by the server only when they
/// run as a call: `INSERT`, `UPDATE`, `DELETE` and `MERGE` without `OUTPUT`.
fn counted_change(sql: &str) -> bool {
    use phpide_sql::analysis::{first_keyword, has_top_level_word};
    let verb = match first_keyword(sql, DIALECT).as_deref() {
        Some("with") => ["insert", "update", "delete", "merge"]
            .into_iter()
            .find(|verb| has_top_level_word(sql, DIALECT, verb))
            .map(str::to_string),
        other => other.map(str::to_string),
    };
    matches!(
        verb.as_deref(),
        Some("insert" | "update" | "delete" | "merge")
    ) && !has_top_level_word(sql, DIALECT, "output")
}

/// `SET SHOWPLAN_XML ON|OFF` and `SET STATISTICS XML ON|OFF`: whether plans
/// are on after the statement.
fn plan_switch(sql: &str) -> Option<bool> {
    let words: Vec<String> = phpide_sql::lexer::tokenize(sql, DIALECT)
        .into_iter()
        .filter(|token| token.kind == phpide_sql::lexer::TokenKind::Word)
        .map(|token| token.text(sql).to_ascii_lowercase())
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["set", "showplan_xml", switch] | ["set", "statistics", "xml", switch] => match *switch {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// What a statement read: its first result set (the others are dropped).
struct Read {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    complete: bool,
    /// Whether any result set came at all.
    has_rows: bool,
}

/// What [`run`] read besides the rows it handed over.
struct Ran {
    /// Whether any result set came at all.
    has_rows: bool,
    handed: u64,
    /// The sink stopped the reading and the rest was left unread: the
    /// statement must be cancelled.
    stopped: bool,
    /// The XML of a showplan result set (`SET STATISTICS XML ON` sends one
    /// after the statement's own results).
    showplan: Option<String>,
}

/// Runs one statement; `sink` gets the first result set in batches and
/// stops it by returning false: with `drain`, the rest is read and dropped
/// (the session stays as it was); without, the reading stops there and the
/// statement must be cancelled ([`Ran::stopped`]).
async fn run(
    client: &mut Conn,
    sql: &str,
    batch: usize,
    sink: &mut RowSink<'_>,
    drain: bool,
) -> Result<Ran, tiberius::error::Error> {
    let mut stream = client.simple_query(sql).await?;
    let mut columns: Vec<String> = Vec::new();
    let mut types: Vec<ColumnType> = Vec::new();
    let mut sets = 0usize;
    let mut chunk = Vec::new();
    let mut handed = 0u64;
    let mut stopped = false;
    let mut discarding = false;
    let mut showplan: Option<String> = None;
    let mut in_showplan = false;
    while let Some(item) = stream.try_next().await? {
        match item {
            QueryItem::Metadata(meta) => {
                in_showplan = meta.columns().len() == 1
                    && meta.columns()[0].name() == crate::plan::SQLSERVER_SHOWPLAN_COLUMN;
                if in_showplan {
                    continue;
                }
                sets += 1;
                if sets == 1 {
                    columns = meta
                        .columns()
                        .iter()
                        .map(|c| c.name().to_string())
                        .collect();
                    types = meta.columns().iter().map(|c| c.column_type()).collect();
                }
            }
            QueryItem::Row(row) if in_showplan => {
                if let Some(Value::Text(xml)) = row
                    .into_iter()
                    .next()
                    .map(|data| value(data, ColumnType::NVarchar))
                {
                    showplan.get_or_insert(xml);
                }
            }
            QueryItem::Row(_) if discarding => {}
            QueryItem::Row(row) if sets == 1 => {
                chunk.push(
                    row.into_iter()
                        .zip(types.iter())
                        .map(|(data, ty)| value(data, *ty))
                        .collect(),
                );
                if chunk.len() >= batch {
                    handed += chunk.len() as u64;
                    if !sink(&columns, std::mem::take(&mut chunk)) {
                        if drain {
                            discarding = true;
                            continue;
                        }
                        stopped = true;
                        break;
                    }
                }
            }
            QueryItem::Row(_) => {}
        }
    }
    drop(stream);
    if stopped {
        return Ok(Ran {
            has_rows: true,
            handed,
            stopped,
            showplan,
        });
    }
    if sets > 0 && !discarding && (!chunk.is_empty() || handed == 0) {
        handed += chunk.len() as u64;
        sink(&columns, chunk);
    }
    Ok(Ran {
        has_rows: sets > 0,
        handed,
        stopped,
        showplan,
    })
}

/// Runs `work` unless a cancel comes first (`None`).
fn until_cancelled<F: std::future::Future>(
    runtime: &tokio::runtime::Runtime,
    cancel: &watch::Sender<u64>,
    work: F,
) -> Option<F::Output> {
    let mut cancelled = cancel.subscribe();
    cancelled.borrow_and_update();
    runtime.block_on(async {
        tokio::select! {
            output = work => Some(output),
            _ = cancelled.changed() => None,
        }
    })
}

impl SqlServerSession {
    /// The result of a statement, or the cancel: then the server is told to
    /// stop (attention) and its last answers are read, so the client stays
    /// usable.
    fn finish<T>(
        &mut self,
        outcome: Option<Result<T, tiberius::error::Error>>,
        operation: &str,
    ) -> Result<T, IdeError> {
        match outcome {
            Some(result) => result.map_err(|error| db_error(operation, error)),
            None => {
                let rolled_back = !self.stop_statement();
                Err(cancelled_error(rolled_back))
            }
        }
    }

    /// Stops the statement left running (attention). When the library
    /// cannot read the acknowledgement, the connection is opened again;
    /// then false if a transaction was open (the server rolls it back).
    fn stop_statement(&mut self) -> bool {
        let acknowledged = self
            .runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), self.client.cancel_query()).await
            })
            .is_ok_and(|result| result.is_ok());
        if acknowledged {
            return true;
        }
        let had_transaction = self.in_tx;
        match connect(&self.url) {
            Ok((client, runtime)) => {
                self.client = client;
                self.runtime = runtime;
                self.in_tx = false;
                self.plans = false;
            }
            Err(_) => {
                // The next statement reports the broken connection.
            }
        }
        !had_transaction
    }

    fn read(&mut self, sql: &str, max_rows: Option<u64>) -> Result<Read, IdeError> {
        let mut read = Read {
            columns: Vec::new(),
            rows: Vec::new(),
            complete: true,
            has_rows: false,
        };
        let outcome = {
            let rows = &mut read.rows;
            let columns = &mut read.columns;
            let complete = &mut read.complete;
            let mut sink = |names: &[String], chunk: Vec<Vec<Value>>| {
                if columns.is_empty() {
                    *columns = names.to_vec();
                }
                for row in chunk {
                    if max_rows.is_some_and(|max| rows.len() as u64 >= max) {
                        *complete = false;
                        return false;
                    }
                    rows.push(row);
                }
                true
            };
            let batch = max_rows.map_or(500, |max| (max as usize).clamp(1, 500));
            until_cancelled(
                &self.runtime,
                &self.cancel,
                run(&mut self.client, sql, batch, &mut sink, true),
            )
        };
        let ran = self.finish(outcome, "sqlserver.query")?;
        read.has_rows = ran.has_rows;
        // A plan asked for with SHOWPLAN_XML or STATISTICS XML is the answer.
        if let Some(xml) = ran.showplan {
            read.columns = vec![crate::plan::SQLSERVER_SHOWPLAN_COLUMN.to_string()];
            read.rows = vec![vec![Value::Text(xml)]];
            read.complete = true;
            read.has_rows = true;
        }
        Ok(read)
    }

    fn change(&mut self, sql: &str, params: &[Value]) -> Result<u64, IdeError> {
        let params: Vec<Param<'_>> = params.iter().map(Param).collect();
        let refs: Vec<&dyn ToSql> = params.iter().map(|p| p as &dyn ToSql).collect();
        let client = &mut self.client;
        let outcome = until_cancelled(&self.runtime, &self.cancel, async move {
            Ok(client.execute(sql, &refs).await?.total())
        });
        self.finish(outcome, "sqlserver.execute")
    }

    /// Reads back whether a transaction is open (`@@TRANCOUNT`). Under
    /// `SHOWPLAN_XML` nothing runs and a plan comes back instead.
    fn refresh_transaction(&mut self) {
        let client = &mut self.client;
        if let Ok(Some(Value::Int(count))) =
            self.runtime.block_on(scalar(client, "SELECT @@TRANCOUNT"))
        {
            self.in_tx = count > 0;
        }
    }

    fn control(&mut self, sql: &'static str, operation: &str) -> Result<(), IdeError> {
        let client = &mut self.client;
        self.runtime
            .block_on(drain(client, sql))
            .map_err(|error| db_error(operation, error))?;
        self.refresh_transaction();
        Ok(())
    }
}

fn quote(name: &str) -> String {
    crate::grid::quote_ident(DriverKind::SqlServer, name)
}

/// `[column] = @Pn` (or `IS NULL`) for a key; for an old value the column
/// is cast first, so `xml`, `text` and `image` columns compare too.
fn condition(column: &str, value: &Value, old: bool, next: &mut usize) -> String {
    let quoted = quote(column);
    if value.is_null() {
        return format!("{quoted} IS NULL");
    }
    *next += 1;
    let parameter = format!("@P{next}");
    match value {
        Value::Text(_) | Value::Json(_) if old => {
            format!("CAST({quoted} AS nvarchar(max)) = {parameter}")
        }
        Value::Bytes(_) if old => format!("CAST({quoted} AS varbinary(max)) = {parameter}"),
        _ => format!("{quoted} = {parameter}"),
    }
}

impl DbSession for SqlServerSession {
    fn kind(&self) -> DriverKind {
        DriverKind::SqlServer
    }

    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        let read = self.read(
            "SELECT c.TABLE_NAME, t.TABLE_TYPE, c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE, \
                    CASE WHEN EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE k \
                      JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
                        ON tc.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND tc.TABLE_SCHEMA = k.TABLE_SCHEMA \
                      WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND k.TABLE_SCHEMA = c.TABLE_SCHEMA \
                        AND k.TABLE_NAME = c.TABLE_NAME AND k.COLUMN_NAME = c.COLUMN_NAME) \
                    THEN 1 ELSE 0 END \
             FROM INFORMATION_SCHEMA.COLUMNS c \
             JOIN INFORMATION_SCHEMA.TABLES t \
               ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
             WHERE c.TABLE_SCHEMA = SCHEMA_NAME() \
             ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION",
            None,
        )?;
        let mut tables: Vec<TableMeta> = Vec::new();
        for row in read.rows {
            let text = |index: usize| row.get(index).map(Value::display).unwrap_or_default();
            let name = text(0);
            if tables.last().is_none_or(|table| table.name != name) {
                tables.push(TableMeta {
                    name: name.clone(),
                    kind: if text(1) == "VIEW" { "view" } else { "table" }.into(),
                    columns: Vec::new(),
                });
            }
            if let Some(table) = tables.last_mut() {
                table.columns.push(ColumnMeta {
                    name: text(2),
                    type_name: text(3),
                    nullable: text(4) == "YES",
                    primary_key: matches!(row.get(5), Some(Value::Int(1))),
                });
            }
        }
        Ok(SchemaMeta {
            tables,
            partial_errors: Vec::new(),
        })
    }

    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        let plans = plan_switch(sql);
        let result = if !self.plans && counted_change(sql) {
            self.change(sql, &[]).map(|count| ExecResult::Affected {
                count,
                message: "ok".into(),
            })
        } else {
            self.read(sql, opts.max_rows).map(|read| {
                if read.has_rows {
                    let total =
                        (opts.limit.is_none() && read.complete).then_some(read.rows.len() as u64);
                    ExecResult::Rows {
                        columns: read.columns,
                        rows: read.rows,
                        total,
                    }
                } else {
                    ExecResult::Affected {
                        count: 0,
                        message: "ok".into(),
                    }
                }
            })
        };
        if let (Some(on), Ok(_)) = (plans, &result) {
            self.plans = on;
        }
        self.refresh_transaction();
        result
    }

    fn cancel(&self) {
        self.cancel
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    fn cancellation_callback(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let cancel = self.cancel.clone();
        Some(Arc::new(move || {
            cancel.send_modify(|count| *count = count.wrapping_add(1))
        }))
    }

    fn in_transaction(&self) -> bool {
        self.in_tx
    }

    fn begin(&mut self) -> Result<(), IdeError> {
        self.control("BEGIN TRANSACTION", "sqlserver.begin")
    }

    fn commit(&mut self) -> Result<(), IdeError> {
        self.control("COMMIT TRANSACTION", "sqlserver.commit")
    }

    fn rollback(&mut self) -> Result<(), IdeError> {
        self.control("ROLLBACK TRANSACTION", "sqlserver.rollback")
    }

    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        if update.key.is_empty() || update.changes.is_empty() {
            return Err(config_error(
                "a key and at least one change are required",
                "reload the table",
            ));
        }
        let table = crate::grid::qualified(self.kind(), update.schema.as_deref(), &update.table);
        let mut next = 0;
        let mut params = Vec::new();
        let sets = update
            .changes
            .iter()
            .map(|change| {
                if change.new.is_null() {
                    format!("{} = NULL", quote(&change.column))
                } else {
                    next += 1;
                    params.push(change.new.clone());
                    format!("{} = @P{next}", quote(&change.column))
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut conditions = Vec::new();
        for (column, value) in &update.key {
            conditions.push(condition(column, value, false, &mut next));
            if !value.is_null() {
                params.push(value.clone());
            }
        }
        for change in &update.changes {
            conditions.push(condition(&change.column, &change.old, true, &mut next));
            if !change.old.is_null() {
                params.push(change.old.clone());
            }
        }
        let sql = format!(
            "UPDATE {table} SET {sets} WHERE {}",
            conditions.join(" AND ")
        );
        let count = self.change(&sql, &params);
        self.refresh_transaction();
        count
    }

    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        let table = crate::grid::qualified(self.kind(), insert.schema.as_deref(), &insert.table);
        let sql = if insert.values.is_empty() {
            format!("INSERT INTO {table} DEFAULT VALUES")
        } else {
            let columns = insert
                .values
                .iter()
                .map(|(column, _)| quote(column))
                .collect::<Vec<_>>()
                .join(", ");
            let mut next = 0;
            let values = insert
                .values
                .iter()
                .map(|(_, value)| {
                    if value.is_null() {
                        "NULL".to_string()
                    } else {
                        next += 1;
                        format!("@P{next}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("INSERT INTO {table} ({columns}) VALUES ({values})")
        };
        let params: Vec<Value> = insert
            .values
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(_, value)| value.clone())
            .collect();
        let count = self.change(&sql, &params);
        self.refresh_transaction();
        count
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        if delete.key.is_empty() {
            return Err(config_error(
                "a delete needs the row's key",
                "reload the table",
            ));
        }
        let table = crate::grid::qualified(self.kind(), delete.schema.as_deref(), &delete.table);
        let mut next = 0;
        let conditions = delete
            .key
            .iter()
            .map(|(column, value)| condition(column, value, false, &mut next))
            .collect::<Vec<_>>()
            .join(" AND ");
        let params: Vec<Value> = delete
            .key
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(_, value)| value.clone())
            .collect();
        let count = self.change(&format!("DELETE FROM {table} WHERE {conditions}"), &params);
        self.refresh_transaction();
        count
    }

    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        let outcome = until_cancelled(
            &self.runtime,
            &self.cancel,
            run(&mut self.client, sql, batch.max(1), sink, false),
        );
        let ran = self.finish(outcome, "sqlserver.stream")?;
        if ran.stopped {
            self.stop_statement();
            self.refresh_transaction();
        }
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
    fn product_names() {
        assert_eq!(
            product_name("16.0.4135.4", 3),
            "SQL Server 2022 (16.0.4135.4)"
        );
        assert_eq!(
            product_name("12.0.2000.8", 5),
            "Azure SQL Database (12.0.2000.8)"
        );
        assert_eq!(product_name("", 2), "SQL Server");
    }

    #[test]
    fn changes_counted_by_the_server() {
        assert!(counted_change("UPDATE t SET a = 1"));
        assert!(counted_change("WITH x AS (SELECT 1 AS a) DELETE FROM t"));
        assert!(!counted_change("DELETE FROM t OUTPUT deleted.id"));
        assert!(!counted_change("SELECT * FROM t"));
        assert!(!counted_change("CREATE TABLE t (id int)"));
    }

    #[test]
    fn plan_switches() {
        assert_eq!(plan_switch("SET STATISTICS XML ON"), Some(true));
        assert_eq!(plan_switch("set showplan_xml off"), Some(false));
        assert_eq!(plan_switch("SET NOCOUNT ON"), None);
    }

    #[test]
    fn options_from_the_url() {
        let (_, parts, _, entra) = config("sqlserver://sa:pw@db:1433/app?sslmode=require").unwrap();
        assert_eq!(entra, None);
        assert_eq!(
            (parts.host.as_str(), parts.database.as_str()),
            ("db", "app")
        );
        assert!(config("sqlserver://sa@db/app?sslcert=/c.pem").is_err());
        assert!(config("sqlserver://sa@db/app?authentication=kerberos").is_err());
        let (_, _, _, entra) = config(
            "sqlserver://ana%40contoso.com:pw@x.database.windows.net/app\
             ?authentication=ActiveDirectoryPassword&tenant=contoso.com",
        )
        .unwrap();
        let entra = entra.expect("an Entra ID login");
        assert_eq!(entra.method, super::super::entra::Method::Password);
        assert_eq!(
            (
                entra.user.as_str(),
                entra.password.as_str(),
                entra.tenant.as_str()
            ),
            ("ana@contoso.com", "pw", "contoso.com")
        );
        #[cfg(not(windows))]
        assert!(config("sqlserver://d%5Cu:pw@db/app?authentication=windows")
            .unwrap_err()
            .message
            .contains("on Windows"));
    }

    fn server(variable: &str, what: &str) -> Option<String> {
        match std::env::var(variable) {
            Ok(url) => Some(url),
            Err(_) => {
                eprintln!("BLOCKED: {variable} missing; {what} not checked");
                None
            }
        }
    }

    fn run(session: &mut Box<dyn DbSession>, sql: &str) -> ExecResult {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"))
    }

    fn first(session: &mut Box<dyn DbSession>, sql: &str) -> Value {
        match run(session, sql) {
            ExecResult::Rows { rows, .. } => rows[0][0].clone(),
            other => panic!("{sql}: {other:?}"),
        }
    }

    #[test]
    fn real_sqlserver_contract_when_configured() {
        let Some(url) = server("PHPIDE_TEST_SQLSERVER_URL", "the SQL Server driver") else {
            return;
        };
        let driver = SqlServerDriver;
        let invalid = url.replacen("sa:", "sa:wrong", 1);
        assert_eq!(
            driver.test(&invalid).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        let version = driver.test(&url).unwrap();
        assert!(version.starts_with("SQL Server 20"), "{version}");
        let mut a = driver.connect(&url).unwrap();
        run(&mut a, "DROP TABLE IF EXISTS phpide_gate");
        run(
            &mut a,
            "CREATE TABLE phpide_gate (id int PRIMARY KEY, name nvarchar(40), amount decimal(20,4), \
             data varbinary(16), doc xml, at datetime2(3), day date, ok bit, price money, \
             uid uniqueidentifier, tz datetimeoffset(0), hour time(0), f float, r real)",
        );
        let ExecResult::Affected { count, .. } = run(
            &mut a,
            "INSERT INTO phpide_gate VALUES (1, N'ação', 12.3400, 0xCAFE, '<a>1</a>', \
             '2024-01-01 10:00:00.500', '2024-02-29', 1, 12.34, \
             'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11', '2024-01-01 10:00:00 -03:00', '08:30:00', \
             1.5, 2.25), (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
             NULL, NULL)",
        ) else {
            panic!("insert")
        };
        assert_eq!(count, 2, "rows counted by the server");
        let ExecResult::Rows {
            columns,
            rows,
            total,
        } = run(&mut a, "SELECT * FROM phpide_gate ORDER BY id")
        else {
            panic!("rows")
        };
        assert_eq!((columns[0].as_str(), total), ("id", Some(2)));
        let row = &rows[0];
        assert_eq!(row[0], Value::Int(1));
        assert_eq!(row[1], Value::Text("ação".into()));
        assert_eq!(row[2], Value::Decimal("12.3400".into()));
        assert_eq!(row[3], Value::Bytes(vec![0xCA, 0xFE]));
        assert_eq!(row[4], Value::Text("<a>1</a>".into()));
        assert_eq!(row[5], Value::Timestamp("2024-01-01 10:00:00.5".into()));
        assert_eq!(row[6], Value::Date("2024-02-29".into()));
        assert_eq!(row[7], Value::Bool(true));
        assert_eq!(row[8], Value::Decimal("12.3400".into()));
        assert_eq!(
            row[9],
            Value::Text("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11".into())
        );
        assert_eq!(
            row[10],
            Value::Timestamp("2024-01-01 10:00:00 -03:00".into())
        );
        assert_eq!(row[11], Value::Time("08:30:00".into()));
        assert_eq!(
            (row[12].clone(), row[13].clone()),
            (Value::Float(1.5), Value::Float(2.25))
        );
        assert!(rows[1][1..].iter().all(Value::is_null), "{:?}", rows[1]);
        assert!(a
            .schema()
            .unwrap()
            .tables
            .iter()
            .any(|table| table.name == "phpide_gate"));

        // Edits, with the old value checked (also for xml and bytes).
        let mut b = driver.connect(&url).unwrap();
        let edit = |column: &str, old: Value, new: Value| RowUpdate {
            schema: Some("dbo".into()),
            table: "phpide_gate".into(),
            key: vec![("id".into(), Value::Int(1))],
            changes: vec![ColumnUpdate {
                column: column.into(),
                old,
                new,
            }],
        };
        let text = |value: &str| Value::Text(value.into());
        assert_eq!(
            b.update_row(&edit("name", text("ação"), text("bia")))
                .unwrap(),
            1
        );
        assert_eq!(
            a.update_row(&edit("name", text("ação"), text("carla")))
                .unwrap(),
            0
        );
        for (column, old, new) in [
            ("doc", text("<a>1</a>"), text("<b/>")),
            (
                "data",
                Value::Bytes(vec![0xCA, 0xFE]),
                Value::Bytes(vec![0, 255]),
            ),
            (
                "amount",
                Value::Decimal("12.3400".into()),
                Value::Decimal("7.5".into()),
            ),
            (
                "at",
                row[5].clone(),
                Value::Timestamp("2024-01-02 08:30:00".into()),
            ),
            ("ok", Value::Bool(true), Value::Bool(false)),
            ("price", row[8].clone(), Value::Decimal("1.25".into())),
            ("f", Value::Float(1.5), Value::Null),
        ] {
            assert_eq!(
                a.update_row(&edit(column, old, new)).unwrap(),
                1,
                "{column}"
            );
        }
        assert_eq!(
            first(&mut a, "SELECT amount FROM phpide_gate WHERE id = 1"),
            Value::Decimal("7.5000".into())
        );
        assert_eq!(
            first(&mut a, "SELECT f FROM phpide_gate WHERE id = 1"),
            Value::Null
        );
        let insert = RowInsert {
            schema: None,
            table: "phpide_gate".into(),
            values: vec![
                ("id".into(), Value::Int(3)),
                ("name".into(), Value::Null),
                ("data".into(), Value::Bytes(vec![1])),
            ],
        };
        assert_eq!(a.insert_row(&insert).unwrap(), 1);
        let delete = RowDelete {
            schema: None,
            table: "phpide_gate".into(),
            key: vec![("id".into(), Value::Int(3))],
        };
        assert_eq!(a.delete_row(&delete).unwrap(), 1);
        assert_eq!(a.delete_row(&delete).unwrap(), 0, "already gone");

        // Transactions, by the API and typed.
        b.begin().unwrap();
        assert!(b.in_transaction());
        run(
            &mut b,
            "UPDATE phpide_gate SET name = N'rollback' WHERE id = 1",
        );
        b.rollback().unwrap();
        assert!(!b.in_transaction());
        assert_eq!(
            first(&mut b, "SELECT name FROM phpide_gate WHERE id = 1"),
            text("bia")
        );
        run(&mut b, "BEGIN TRAN");
        assert!(b.in_transaction());
        run(&mut b, "COMMIT");
        assert!(!b.in_transaction());

        // Cancel stops the statement and keeps the connection.
        let interrupt = b.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker =
                scope.spawn(|| b.execute("WAITFOR DELAY '00:00:30'", &QueryOptions::default()));
            std::thread::sleep(Duration::from_millis(300));
            interrupt();
            worker.join().unwrap()
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert_eq!(first(&mut b, "SELECT 1"), Value::Int(1));
        // A cancel sent while idle does not stop the next statement.
        interrupt();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(first(&mut b, "SELECT 2"), Value::Int(2));

        // A result cut at max_rows; the connection stays usable.
        let big =
            "SELECT TOP 100000 a.object_id FROM sys.all_objects a CROSS JOIN sys.all_objects b";
        let ExecResult::Rows { rows, total, .. } = b
            .execute(
                big,
                &QueryOptions {
                    max_rows: Some(10),
                    ..QueryOptions::default()
                },
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!((rows.len(), total), (10, None));
        assert_eq!(first(&mut b, "SELECT 3"), Value::Int(3));
        let mut seen = 0;
        let handed = b
            .stream(big, 100, &mut |_, chunk| {
                seen += chunk.len();
                seen < 300
            })
            .unwrap();
        assert_eq!((seen, handed), (300, 300));
        assert_eq!(first(&mut b, "SELECT 4"), Value::Int(4));
        assert!(b
            .stream("UPDATE phpide_gate SET ok = ok", 10, &mut |_, _| true)
            .is_err());

        // Server errors keep their number and line.
        let error = b
            .execute(
                "SELECT 1;\nSELECT * FROM phpide_nope",
                &QueryOptions::default(),
            )
            .unwrap_err();
        assert!(format!("{error:?}").contains("Msg 208"), "{error:?}");
        run(&mut a, "DROP TABLE phpide_gate");
    }

    #[test]
    fn real_sqlserver_tls_when_configured() {
        let Some(url) = server("PHPIDE_TEST_SQLSERVER_TLS_URL", "SQL Server TLS") else {
            return;
        };
        let Some(ca) = server("PHPIDE_TEST_TLS_CA", "SQL Server TLS") else {
            return;
        };
        let encrypted = |url: String| {
            let mut session = SqlServerDriver.connect(&url).unwrap();
            first(
                &mut session,
                "SELECT encrypt_option FROM sys.dm_exec_connections WHERE session_id = @@SPID",
            )
        };
        let with = |query: &str| format!("{url}?{query}");
        assert_eq!(
            encrypted(with("sslmode=disable")),
            Value::Text("FALSE".into())
        );
        assert_eq!(
            encrypted(with("sslmode=require")),
            Value::Text("TRUE".into())
        );
        assert_eq!(
            encrypted(with(&format!("sslmode=verify-full&sslrootcert={ca}"))),
            Value::Text("TRUE".into())
        );
        // The certificate is for "localhost" only, and from the test CA.
        let by_address = with(&format!("sslmode=verify-full&sslrootcert={ca}"))
            .replace("@localhost:", "@127.0.0.1:");
        assert!(SqlServerDriver.test(&by_address).is_err());
        assert!(SqlServerDriver.test(&with("sslmode=verify-full")).is_err());
        // verify-full through an SSH tunnel: the name, at the tunnel's end.
        let tunnel = with(&format!(
            "sslmode=verify-full&sslrootcert={ca}&hostaddr=127.0.0.1"
        ));
        assert_eq!(encrypted(tunnel), Value::Text("TRUE".into()));

        // verify-ca checks the chain, not the name (L-35): by address, and
        // by another name reached at an address (as through a tunnel).
        let ca_only = with(&format!("sslmode=verify-ca&sslrootcert={ca}"));
        assert_eq!(
            encrypted(ca_only.replace("@localhost:", "@127.0.0.1:")),
            Value::Text("TRUE".into())
        );
        assert_eq!(
            encrypted(ca_only.replace("@localhost:", "@db.invalid:") + "&hostaddr=127.0.0.1"),
            Value::Text("TRUE".into())
        );
        // Not from a CA it trusts (the system's): refused, and why.
        let error = SqlServerDriver
            .test(&with("sslmode=verify-ca").replace("@localhost:", "@127.0.0.1:"))
            .unwrap_err();
        assert!(
            format!("{error:?}").to_lowercase().contains("certificate"),
            "{error:?}"
        );

        // A client key with a password (L-06): read with it, refused
        // without.
        let folder = std::path::Path::new(&ca).parent().unwrap().to_path_buf();
        let client = |key: &str, password: &str| {
            format!(
                "{ca_only}&sslcert={}&sslkey={}{password}",
                folder.join("client.crt").display(),
                folder.join(key).display()
            )
        };
        if folder.join("client-enc.key").exists() {
            assert_eq!(
                encrypted(client("client-enc.key", "&sslpassword=gate")),
                Value::Text("TRUE".into())
            );
            let error = SqlServerDriver
                .test(&client("client-legacy.key", ""))
                .unwrap_err();
            assert!(error.message.contains("password"), "{error:?}");
        }
    }

    #[test]
    fn refused_connection_is_an_error() {
        assert!(SqlServerDriver
            .test("sqlserver://sa:x@127.0.0.1:1/master?sslmode=disable")
            .is_err());
    }
}
