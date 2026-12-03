use std::collections::{BTreeMap, HashMap, HashSet};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mysql::prelude::Queryable;
use mysql::{ClientIdentity, Conn, Opts, OptsBuilder, SslOpts};
use mysql_common::constants::ColumnType;

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::*;
use crate::tls::{TlsMode, TlsOptions};
use crate::value::Value;

pub struct MysqlDriver;

pub struct MysqlSession {
    conn: Conn,
    url: String,
    connection_id: u32,
    in_tx: bool,
    /// Set when a `KILL QUERY` is sent for the running statement. MySQL does
    /// not always answer an interrupted statement with an error (a lone
    /// `SELECT SLEEP(n)` returns 1), so the session remembers the request.
    cancel_requested: Arc<AtomicBool>,
    /// Whether the server is MariaDB (asked once, when first needed).
    mariadb: Option<bool>,
    /// MariaDB's `JSON` is `LONGTEXT` with `CHECK (json_valid(col))`
    /// (L-07): the checked columns of each table read so far, by schema and
    /// table. Emptied by statements that may change tables.
    json_checks: HashMap<(String, String), HashSet<String>>,
}

fn cancelled_error() -> IdeError {
    IdeError::new(
        Component::Db,
        "mysql.cancel",
        ErrorKind::Cancelled,
        "query cancelled by the user",
        "run the statement again if you still need its result",
    )
}

/// Sends `KILL QUERY` for `connection_id` from a second connection.
fn kill_query(url: &str, connection_id: u32) {
    if let Ok(mut conn) = connect(url) {
        let _ = conn.exec_drop("KILL QUERY ?", (connection_id,));
    }
}

impl MysqlDriver {
    pub fn boxed() -> Box<dyn Driver> {
        Box::new(Self)
    }
}

fn db_error(operation: &str, error: impl std::fmt::Display) -> IdeError {
    let detail = error.to_string();
    let lower = detail.to_ascii_lowercase();
    let (kind, action) = if lower.contains("access denied") || lower.contains("password") {
        (
            ErrorKind::PermissionDenied,
            "check the data source user and password",
        )
    } else if lower.contains("connection") || lower.contains("connect") || lower.contains("timeout")
    {
        (
            ErrorKind::Io,
            "check host, port and that MySQL/MariaDB accepts connections",
        )
    } else {
        (ErrorKind::Other, "check the SQL and the connection")
    };
    IdeError::new(
        Component::Db,
        operation.to_string(),
        kind,
        format!("MySQL/MariaDB failed in {operation}"),
        action,
    )
    .with_detail(detail)
}

/// Connects with the TLS options of the URL (see [`crate::tls`]).
/// `hostaddr` (the local end of an SSH tunnel) is where the connection
/// goes; the host of the URL stays the name that TLS checks.
/// The address of `host` that accepts a connection, when it is not the
/// first one the name resolves to (`None` otherwise, or for an address).
fn answering_address(host: &str, port: u16) -> Option<String> {
    use std::net::ToSocketAddrs;
    if host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let addresses: Vec<std::net::SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    if addresses.len() < 2 {
        return None;
    }
    let answering = addresses.iter().position(|address| {
        std::net::TcpStream::connect_timeout(address, std::time::Duration::from_secs(3)).is_ok()
    })?;
    (answering > 0).then(|| addresses[answering].ip().to_string())
}

fn connect(url: &str) -> Result<Conn, IdeError> {
    crate::tls::install_provider();
    let (url, tls) = TlsOptions::from_url(url)?;
    let (url, address) = take_param(&url, "hostaddr");
    let opts = Opts::from_url(&url).map_err(|error| db_error("mysql.url", error))?;
    let name = opts.get_ip_or_hostname().into_owned();
    let port = opts.get_tcp_port();
    // The `mysql` crate tries only the first address of a name: where
    // `localhost` is `::1` first and the server listens on 127.0.0.1, the
    // one that answers is taken (as `hostaddr`: TLS still checks the name).
    let address = address.or_else(|| answering_address(&name, port));
    let opts: Opts = match &address {
        Some(address) => OptsBuilder::from_opts(opts)
            .ip_or_hostname(Some(address.clone()))
            .into(),
        None => opts,
    };
    if tls.mode == TlsMode::Disable {
        return Conn::new(opts).map_err(|error| db_error("mysql.connect", error));
    }
    // The `mysql` crate checks the name it connects to: through a tunnel
    // that is 127.0.0.1. For verify-full the IDE checks the server's own
    // name in a handshake of its own first, and the connection checks the
    // chain.
    if let (Some(address), TlsMode::VerifyFull) = (&address, tls.mode) {
        check_server_name(address, port, &name, &tls)?;
    }
    // Same checks as the PostgreSQL driver: nothing for prefer/require, the
    // chain for verify-ca, chain and host name for verify-full.
    let mut ssl = SslOpts::default()
        .with_danger_accept_invalid_certs(!tls.mode.verifies())
        .with_danger_skip_domain_validation(tls.mode != TlsMode::VerifyFull || address.is_some());
    if let Some(root) = tls.root_cert.clone() {
        ssl = ssl.with_root_cert_path(Some(root));
    }
    // An encrypted key goes to the crate decrypted, in a private file that
    // lives until the handshake is over.
    let mut _decrypted_key = None;
    match (tls.client_cert.clone(), tls.client_key.clone()) {
        (Some(cert), Some(key)) => {
            let decrypted = crate::tls::read_private_key(&key, tls.key_password.as_deref())?;
            let key = if tls.key_password.is_some() {
                let path = crate::tools::secret_path("mysql-key");
                let file = crate::tools::SecretFile::write(
                    &path,
                    &crate::tls::private_key_pem(&decrypted),
                )
                .map_err(|error| {
                    IdeError::new(
                        Component::Db,
                        "mysql.tls",
                        ErrorKind::Io,
                        "cannot prepare the client key",
                        "check the free space of ~/.cache",
                    )
                    .with_detail(error.to_string())
                })?;
                _decrypted_key = Some(file);
                path
            } else {
                key
            };
            ssl = ssl.with_client_identity(Some(ClientIdentity::new(cert, key)));
        }
        (None, None) => {}
        _ => {
            return Err(IdeError::new(
                Component::Db,
                "mysql.tls",
                ErrorKind::InvalidConfig,
                "sslcert and sslkey go together",
                "set both, or neither",
            ))
        }
    }
    let secured = OptsBuilder::from_opts(opts.clone()).ssl_opts(Some(ssl));
    match Conn::new(secured) {
        Err(mysql::Error::DriverError(mysql::DriverError::TlsNotSupported))
            if tls.mode == TlsMode::Prefer =>
        {
            Conn::new(opts).map_err(|error| db_error("mysql.connect", error))
        }
        other => other.map_err(|error| db_error("mysql.connect", error)),
    }
}

/// The URL without the query parameter `name`, and its value.
fn take_param(url: &str, name: &str) -> (String, Option<String>) {
    let Some((base, query)) = url.split_once('?') else {
        return (url.to_string(), None);
    };
    let mut value = None;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| match pair.split_once('=') {
            Some((key, found)) if key == name => {
                value = Some(found.to_string());
                false
            }
            _ => true,
        })
        .collect();
    let url = if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    };
    (url, value)
}

/// verify-full by another address than the server's name: MySQL's
/// SSLRequest, then a TLS handshake that checks the certificate against
/// `name` (and offers the client certificate), then closed.
fn check_server_name(
    address: &str,
    port: u16,
    name: &str,
    tls: &TlsOptions,
) -> Result<(), IdeError> {
    use std::io::{Read, Write};
    let shown = format!("{name}:{port}");
    let failed = |message: String, action: &str, detail: String| {
        IdeError::new(Component::Db, "mysql.tls", ErrorKind::Io, message, action)
            .with_detail(detail)
    };
    let unreachable = |detail: String| {
        failed(
            format!("cannot connect to MySQL at {shown}"),
            "check host, port and that MySQL/MariaDB accepts connections",
            detail,
        )
    };
    let timeout = std::time::Duration::from_secs(10);
    let mut tcp = std::net::ToSocketAddrs::to_socket_addrs(&(address, port))
        .map_err(|error| unreachable(error.to_string()))?
        .find_map(|socket| std::net::TcpStream::connect_timeout(&socket, timeout).ok())
        .ok_or_else(|| unreachable(format!("no answer at {address}:{port}")))?;
    let _ = tcp.set_read_timeout(Some(timeout));
    let _ = tcp.set_write_timeout(Some(timeout));
    // The server's greeting: protocol 10, its version, and the capability
    // flags that say whether it does TLS.
    let mut header = [0u8; 4];
    tcp.read_exact(&mut header)
        .map_err(|error| unreachable(error.to_string()))?;
    let length = u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize;
    let mut greeting = vec![0u8; length];
    tcp.read_exact(&mut greeting)
        .map_err(|error| unreachable(error.to_string()))?;
    if greeting.first() == Some(&0xff) {
        let text = String::from_utf8_lossy(greeting.get(3..).unwrap_or_default()).into_owned();
        return Err(failed(
            format!("MySQL at {shown} refused the connection"),
            "check the server's settings for this client",
            text,
        ));
    }
    const CLIENT_SSL: u32 = 0x0800;
    let capabilities = greeting
        .iter()
        .skip(1)
        .position(|byte| *byte == 0)
        .map(|end| 1 + end + 1 + 4 + 8 + 1)
        .and_then(|at| greeting.get(at..at + 2))
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) as u32)
        .ok_or_else(|| unreachable("not a MySQL greeting".into()))?;
    if capabilities & CLIENT_SSL == 0 {
        return Err(IdeError::new(
            Component::Db,
            "mysql.tls",
            ErrorKind::InvalidConfig,
            format!("MySQL at {shown} does not offer TLS"),
            "turn TLS on in the server, or use sslmode=disable (or prefer)",
        ));
    }
    // SSLRequest: capabilities, maximum packet, character set, 23 zeros.
    const CLIENT_LONG_PASSWORD: u32 = 0x0001;
    const CLIENT_PROTOCOL_41: u32 = 0x0200;
    const CLIENT_SECURE_CONNECTION: u32 = 0x8000;
    let flags = CLIENT_LONG_PASSWORD | CLIENT_PROTOCOL_41 | CLIENT_SSL | CLIENT_SECURE_CONNECTION;
    let mut request = vec![32u8, 0, 0, 1];
    request.extend_from_slice(&flags.to_le_bytes());
    request.extend_from_slice(&(16u32 * 1024 * 1024).to_le_bytes());
    request.push(45); // utf8mb4
    request.extend_from_slice(&[0u8; 23]);
    tcp.write_all(&request)
        .map_err(|error| unreachable(error.to_string()))?;
    let server_name = rustls::pki_types::ServerName::try_from(name.to_string()).map_err(|_| {
        IdeError::new(
            Component::Db,
            "mysql.tls",
            ErrorKind::InvalidConfig,
            format!("not a valid server name for TLS: {name}"),
            "check the host of the data source",
        )
    })?;
    let mut connection =
        rustls::ClientConnection::new(std::sync::Arc::new(tls.client_config()?), server_name)
            .map_err(|error| {
                failed(
                    format!("TLS with {shown} failed"),
                    "check the TLS settings of the data source",
                    error.to_string(),
                )
            })?;
    while connection.is_handshaking() {
        if let Err(error) = connection.complete_io(&mut tcp) {
            let tls_error = error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>());
            return Err(match tls_error {
                Some(tls_error) => crate::tls::explain(tls_error, name, &shown),
                None => failed(
                    format!("TLS with {shown} failed"),
                    "check the TLS settings of the data source",
                    error.to_string(),
                ),
            });
        }
    }
    connection.send_close_notify();
    let _ = connection.complete_io(&mut tcp);
    Ok(())
}

impl Driver for MysqlDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::MySql
    }

    fn test(&self, url: &str) -> Result<String, IdeError> {
        let mut conn = connect(url)?;
        let version: Option<String> = conn
            .query_first::<String, _>("SELECT VERSION()")
            .map_err(|error| db_error("mysql.test", error))?;
        let version = version.unwrap_or_default();
        // MariaDB names itself in its version: `11.4.14-MariaDB-ubu2404`.
        Ok(match version.split_once("-MariaDB") {
            Some((number, _)) => format!("MariaDB {number}"),
            None => format!("MySQL {version}"),
        })
    }

    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
        let mut conn = connect(url)?;
        conn.ping().map_err(|error| db_error("mysql.ping", error))?;
        let connection_id = conn.connection_id();
        Ok(Box::new(MysqlSession {
            conn,
            url: url.to_string(),
            connection_id,
            in_tx: false,
            cancel_requested: Arc::new(AtomicBool::new(false)),
            mariadb: None,
            json_checks: HashMap::new(),
        }))
    }
}

fn mysql_value(value: &Value) -> mysql::Value {
    match value {
        Value::Null => mysql::Value::NULL,
        Value::Bool(value) => mysql::Value::Int(*value as i64),
        Value::Int(value) => mysql::Value::Int(*value),
        Value::Float(value) => mysql::Value::Double(*value),
        Value::Decimal(value) | Value::Text(value) => {
            mysql::Value::Bytes(value.as_bytes().to_vec())
        }
        Value::Bytes(value) => mysql::Value::Bytes(value.clone()),
        Value::Date(value) | Value::Time(value) | Value::Timestamp(value) | Value::Json(value) => {
            mysql::Value::Bytes(value.as_bytes().to_vec())
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A text column that may hold MariaDB JSON documents.
fn json_candidate(column: &mysql::Column) -> bool {
    matches!(
        column.column_type(),
        ColumnType::MYSQL_TYPE_TINY_BLOB
            | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
            | ColumnType::MYSQL_TYPE_LONG_BLOB
            | ColumnType::MYSQL_TYPE_BLOB
    ) && column.character_set() != 63
        && !column.org_table_str().is_empty()
}

/// The column a `json_valid(…)` check is about.
fn json_valid_column(clause: &str) -> Option<String> {
    let clause = clause.trim();
    let inner = clause
        .get(..11)
        .filter(|head| head.eq_ignore_ascii_case("json_valid("))
        .and(clause.get(11..))?
        .strip_suffix(')')?
        .trim();
    let name = match inner.strip_prefix('`') {
        Some(quoted) => quoted.strip_suffix('`')?.replace("``", "`"),
        None => inner.to_string(),
    };
    (!name.is_empty()).then_some(name)
}

/// The value of a column, `json` for a MariaDB JSON column (L-07).
fn cell(value: mysql::Value, column: &mysql::Column, json: bool) -> Value {
    match value {
        mysql::Value::Bytes(bytes) if json => Value::Json(text(&bytes)),
        value => row_value(value, column),
    }
}

fn row_value(value: mysql::Value, column: &mysql::Column) -> Value {
    let kind = column.column_type();
    match value {
        mysql::Value::NULL => Value::Null,
        mysql::Value::Int(value) => Value::Int(value),
        mysql::Value::UInt(value) => i64::try_from(value)
            .map(Value::Int)
            .unwrap_or_else(|_| Value::Decimal(value.to_string())),
        mysql::Value::Float(value) => Value::Float(value as f64),
        mysql::Value::Double(value) => Value::Float(value),
        mysql::Value::Bytes(bytes) => match kind {
            ColumnType::MYSQL_TYPE_JSON => Value::Json(text(&bytes)),
            // BIT(n) arrives as big-endian bytes; shown and edited as a number.
            ColumnType::MYSQL_TYPE_BIT if bytes.len() <= 8 => Value::Int(
                bytes
                    .iter()
                    .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte)) as i64,
            ),
            // BINARY/VARBINARY (binary character set) are bytes even when they
            // happen to be valid UTF-8.
            ColumnType::MYSQL_TYPE_STRING
            | ColumnType::MYSQL_TYPE_VAR_STRING
            | ColumnType::MYSQL_TYPE_VARCHAR
                if column.character_set() == 63 =>
            {
                Value::Bytes(bytes)
            }
            ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => {
                Value::Decimal(text(&bytes))
            }
            ColumnType::MYSQL_TYPE_DATE => Value::Date(text(&bytes)),
            ColumnType::MYSQL_TYPE_TIME => Value::Time(text(&bytes)),
            ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_TIMESTAMP => {
                Value::Timestamp(text(&bytes))
            }
            ColumnType::MYSQL_TYPE_TINY
            | ColumnType::MYSQL_TYPE_SHORT
            | ColumnType::MYSQL_TYPE_INT24
            | ColumnType::MYSQL_TYPE_LONG
            | ColumnType::MYSQL_TYPE_LONGLONG
            | ColumnType::MYSQL_TYPE_YEAR => text(&bytes)
                .parse()
                .map(Value::Int)
                .unwrap_or_else(|_| Value::Text(text(&bytes))),
            ColumnType::MYSQL_TYPE_FLOAT | ColumnType::MYSQL_TYPE_DOUBLE => text(&bytes)
                .parse()
                .map(Value::Float)
                .unwrap_or_else(|_| Value::Text(text(&bytes))),
            ColumnType::MYSQL_TYPE_TINY_BLOB
            | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
            | ColumnType::MYSQL_TYPE_LONG_BLOB
            | ColumnType::MYSQL_TYPE_BLOB
                if column.character_set() == 63 =>
            {
                Value::Bytes(bytes)
            }
            ColumnType::MYSQL_TYPE_TINY_BLOB
            | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
            | ColumnType::MYSQL_TYPE_LONG_BLOB
            | ColumnType::MYSQL_TYPE_BLOB => String::from_utf8(bytes)
                .map(Value::Text)
                .unwrap_or_else(|error| Value::Bytes(error.into_bytes())),
            _ => String::from_utf8(bytes)
                .map(Value::Text)
                .unwrap_or_else(|error| Value::Bytes(error.into_bytes())),
        },
        mysql::Value::Date(year, month, day, hour, minute, second, micros) => {
            let base = format!("{year:04}-{month:02}-{day:02}");
            if matches!(kind, ColumnType::MYSQL_TYPE_DATE) {
                Value::Date(base)
            } else {
                Value::Timestamp(format!(
                    "{base} {hour:02}:{minute:02}:{second:02}.{:06}",
                    micros
                ))
            }
        }
        mysql::Value::Time(negative, days, hours, minutes, seconds, micros) => {
            Value::Time(format!(
                "{}{:02}:{:02}:{:02}.{:06}",
                if negative { "-" } else { "" },
                days * 24 + hours as u32,
                minutes,
                seconds,
                micros
            ))
        }
    }
}

const DIALECT: phpide_sql::Dialect = phpide_sql::Dialect::MySql;

/// Statements that may return rows (a `WITH … UPDATE` or a `CALL` without a
/// result set reports affected rows instead).
fn read_statement(sql: &str) -> bool {
    use phpide_sql::analysis::{first_keyword, has_top_level_word};
    matches!(
        first_keyword(sql, DIALECT).as_deref(),
        Some(
            "select"
                | "with"
                | "show"
                | "explain"
                | "describe"
                | "desc"
                | "values"
                | "table"
                | "call"
                | "check"
                | "analyze"
                | "optimize"
                | "repair"
                | "checksum"
        )
    ) || has_top_level_word(sql, DIALECT, "returning")
}

impl DbSession for MysqlSession {
    fn kind(&self) -> DriverKind {
        DriverKind::MySql
    }

    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        let sql = r#"
            SELECT c.table_name, t.table_type, c.column_name, c.data_type, c.is_nullable,
                   EXISTS (
                       SELECT 1 FROM information_schema.key_column_usage k
                       WHERE k.table_schema = c.table_schema
                         AND k.table_name = c.table_name
                         AND k.column_name = c.column_name
                         AND k.constraint_name = 'PRIMARY'
                   ) AS primary_key
            FROM information_schema.columns c
            JOIN information_schema.tables t
              ON t.table_schema = c.table_schema AND t.table_name = c.table_name
            WHERE c.table_schema = DATABASE()
            ORDER BY c.table_name, c.ordinal_position
        "#;
        let rows = self
            .conn
            .query_iter(sql)
            .map_err(|error| db_error("mysql.schema", error))?
            .map(|row| row.map_err(|error| db_error("mysql.schema.row", error)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut tables: BTreeMap<String, TableMeta> = BTreeMap::new();
        for row in rows {
            let table: String = row.get(0).unwrap_or_default();
            let kind: String = row.get(1).unwrap_or_default();
            let primary: i64 = row.get(5).unwrap_or(0);
            let entry = tables.entry(table.clone()).or_insert_with(|| TableMeta {
                name: table,
                kind: if kind == "BASE TABLE" {
                    "table".into()
                } else {
                    "view".into()
                },
                columns: Vec::new(),
            });
            entry.columns.push(ColumnMeta {
                name: row.get(2).unwrap_or_default(),
                type_name: row.get(3).unwrap_or_default(),
                nullable: row.get::<String, _>(4).unwrap_or_default() == "YES",
                primary_key: primary != 0,
            });
        }
        if self.is_mariadb() {
            let checks: Vec<(String, String)> = self
                .conn
                .query(
                    "SELECT TABLE_NAME, CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS \
                     WHERE CONSTRAINT_SCHEMA = DATABASE()",
                )
                .unwrap_or_default();
            for (table, clause) in checks {
                let Some(name) = json_valid_column(&clause) else {
                    continue;
                };
                let column = tables
                    .get_mut(&table)
                    .and_then(|table| table.columns.iter_mut().find(|column| column.name == name));
                if let Some(column) = column {
                    column.type_name = "json".into();
                }
            }
        }
        Ok(SchemaMeta {
            tables: tables.into_values().collect(),
            partial_errors: Vec::new(),
        })
    }

    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        // A cancel requested before this statement started does not apply to it.
        self.cancel_requested.store(false, Ordering::SeqCst);
        let result = self.run(sql, opts);
        if result.is_ok() {
            if let Some(open) = phpide_sql::analysis::transaction_effect(sql, DIALECT) {
                self.in_tx = open;
            }
        }
        if self.cancel_requested.swap(false, Ordering::SeqCst) {
            // Interrupted statements either fail (error 1317) or, for a lone
            // `SLEEP`, return early as if they had succeeded. Both are a cancel.
            return Err(cancelled_error());
        }
        result
    }

    fn cancel(&self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
        kill_query(&self.url, self.connection_id);
    }

    fn cancellation_callback(&self) -> Option<std::sync::Arc<dyn Fn() + Send + Sync>> {
        let url = self.url.clone();
        let id = self.connection_id;
        let requested = self.cancel_requested.clone();
        Some(std::sync::Arc::new(move || {
            requested.store(true, Ordering::SeqCst);
            let url = url.clone();
            std::thread::spawn(move || kill_query(&url, id));
        }))
    }

    fn in_transaction(&self) -> bool {
        self.in_tx
    }

    fn begin(&mut self) -> Result<(), IdeError> {
        self.conn
            .query_drop("BEGIN")
            .map_err(|error| db_error("mysql.begin", error))?;
        self.in_tx = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), IdeError> {
        self.conn
            .query_drop("COMMIT")
            .map_err(|error| db_error("mysql.commit", error))?;
        self.in_tx = false;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), IdeError> {
        self.conn
            .query_drop("ROLLBACK")
            .map_err(|error| db_error("mysql.rollback", error))?;
        self.in_tx = false;
        Ok(())
    }

    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        self.update(update)
    }

    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        let table = crate::grid::qualified(self.kind(), insert.schema.as_deref(), &insert.table);
        let columns = insert
            .values
            .iter()
            .map(|(column, _)| crate::grid::quote_ident(self.kind(), column))
            .collect::<Vec<_>>()
            .join(", ");
        let marks = vec!["?"; insert.values.len()].join(", ");
        let sql = format!("INSERT INTO {table} ({columns}) VALUES ({marks})");
        let params: Vec<mysql::Value> = insert
            .values
            .iter()
            .map(|(_, value)| mysql_value(value))
            .collect();
        let result = if params.is_empty() {
            self.conn.query_drop(&sql)
        } else {
            self.conn.exec_drop(&sql, params)
        };
        result.map_err(|error| db_error("mysql.insert", error))?;
        Ok(self.conn.affected_rows())
    }

    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        self.stream_rows(sql, batch, sink)
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        if delete.key.is_empty() {
            return Err(db_error("mysql.delete", "a delete needs the row's key"));
        }
        let table = crate::grid::qualified(self.kind(), delete.schema.as_deref(), &delete.table);
        let mariadb = self.is_mariadb();
        let conditions = delete
            .key
            .iter()
            .map(|(column, value)| key_condition(self.kind(), column, value, mariadb))
            .collect::<Vec<_>>()
            .join(" AND ");
        let params: Vec<mysql::Value> = delete
            .key
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(_, value)| mysql_value(value))
            .collect();
        self.conn
            .exec_drop(format!("DELETE FROM {table} WHERE {conditions}"), params)
            .map_err(|error| db_error("mysql.delete", error))?;
        Ok(self.conn.affected_rows())
    }
}

/// `column = ?` (or `IS NULL`) for a key or old value; a MySQL JSON value
/// is parsed back to JSON for the comparison (a string compared with a JSON
/// column is a JSON string scalar). MariaDB's JSON is text.
fn key_condition(kind: DriverKind, column: &str, value: &Value, mariadb: bool) -> String {
    let quoted = crate::grid::quote_ident(kind, column);
    match value {
        Value::Null => format!("{quoted} IS NULL"),
        Value::Json(_) if !mariadb => format!("{quoted} = CAST(? AS JSON)"),
        _ => format!("{quoted} = ?"),
    }
}

/// The JSON flags found for the columns of the statement, matched to the
/// result's columns (none when they differ: another result set).
fn json_flags(found: &[(String, bool)], meta: &[mysql::Column]) -> Vec<bool> {
    let same = found.len() == meta.len()
        && found
            .iter()
            .zip(meta)
            .all(|((name, _), column)| *name == column.name_str());
    meta.iter()
        .enumerate()
        .map(|(index, _)| same && found[index].1)
        .collect()
}

impl MysqlSession {
    fn is_mariadb(&mut self) -> bool {
        if self.mariadb.is_none() {
            let version: Option<String> = self.conn.query_first("SELECT VERSION()").ok().flatten();
            self.mariadb = Some(version.is_some_and(|version| version.contains("MariaDB")));
        }
        self.mariadb == Some(true)
    }

    /// Which columns of the statement's result are MariaDB JSON documents
    /// (L-07), by name: the statement is prepared (not run) for its
    /// columns, and their tables' checks read once. Empty elsewhere.
    fn json_columns(&mut self, sql: &str) -> Vec<(String, bool)> {
        if !self.is_mariadb() {
            return Vec::new();
        }
        let Ok(statement) = self.conn.prep(sql) else {
            return Vec::new();
        };
        let columns: Vec<_> = statement
            .columns()
            .iter()
            .map(|column| {
                (
                    column.name_str().into_owned(),
                    json_candidate(column).then(|| {
                        (
                            column.schema_str().into_owned(),
                            column.org_table_str().into_owned(),
                            column.org_name_str().into_owned(),
                        )
                    }),
                )
            })
            .collect();
        let _ = self.conn.close(statement);
        if columns.iter().all(|(_, origin)| origin.is_none()) {
            return Vec::new();
        }
        columns
            .into_iter()
            .map(|(name, origin)| {
                let json = origin.is_some_and(|(schema, table, column)| {
                    self.json_checks(schema, table).contains(&column)
                });
                (name, json)
            })
            .collect()
    }

    fn json_checks(&mut self, schema: String, table: String) -> &HashSet<String> {
        let key = (schema, table);
        if !self.json_checks.contains_key(&key) {
            let clauses: Vec<String> = self
                .conn
                .exec(
                    "SELECT CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS \
                     WHERE CONSTRAINT_SCHEMA = ? AND TABLE_NAME = ?",
                    (&key.0, &key.1),
                )
                .unwrap_or_default();
            let columns = clauses
                .iter()
                .filter_map(|clause| json_valid_column(clause))
                .collect();
            self.json_checks.insert(key.clone(), columns);
        }
        &self.json_checks[&key]
    }

    /// Rows read off the wire as they come ([`DbSession::stream`]). A stop
    /// kills the query on the server, so the rest is not sent.
    fn stream_rows(
        &mut self,
        sql: &str,
        batch: usize,
        sink: &mut RowSink<'_>,
    ) -> Result<u64, IdeError> {
        let batch = batch.max(1);
        let (url, id) = (self.url.clone(), self.connection_id);
        let json = self.json_columns(sql);
        let mut result = self
            .conn
            .query_iter(sql)
            .map_err(|error| db_error("mysql.query", error))?;
        let meta = result.columns().as_ref().to_vec();
        if meta.is_empty() {
            return Err(not_a_query());
        }
        let columns = meta
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect::<Vec<_>>();
        let json = json_flags(&json, &meta);
        let mut chunk = Vec::with_capacity(batch);
        let mut handed = 0u64;
        let mut any = false;
        for row in result.by_ref() {
            let row = row.map_err(|error| db_error("mysql.row", error))?;
            chunk.push(
                meta.iter()
                    .enumerate()
                    .map(|(index, column)| {
                        cell(
                            row.get(index).unwrap_or(mysql::Value::NULL),
                            column,
                            json[index],
                        )
                    })
                    .collect(),
            );
            if chunk.len() >= batch {
                handed += chunk.len() as u64;
                any = true;
                if !sink(&columns, std::mem::take(&mut chunk)) {
                    kill_query(&url, id);
                    drop(result);
                    return Ok(handed);
                }
            }
        }
        if !chunk.is_empty() || !any {
            handed += chunk.len() as u64;
            sink(&columns, chunk);
        }
        Ok(handed)
    }

    fn run(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        if read_statement(sql) {
            let json = self.json_columns(sql);
            let mut result = self
                .conn
                .query_iter(sql)
                .map_err(|error| db_error("mysql.query", error))?;
            let columns_meta = result.columns().as_ref().to_vec();
            if columns_meta.is_empty() {
                let count = result.affected_rows();
                drop(result);
                return Ok(ExecResult::Affected {
                    count,
                    message: "ok".into(),
                });
            }
            let columns = columns_meta
                .iter()
                .map(|column| column.name_str().into_owned())
                .collect::<Vec<_>>();
            let json = json_flags(&json, &columns_meta);
            let mut rows = Vec::new();
            let mut complete = true;
            for row in result.by_ref() {
                if opts.max_rows.is_some_and(|max| rows.len() as u64 >= max) {
                    // The rest is read off the wire and dropped (memory
                    // stays bounded).
                    complete = false;
                    break;
                }
                let row = row.map_err(|error| db_error("mysql.row", error))?;
                rows.push(
                    columns_meta
                        .iter()
                        .enumerate()
                        .map(|(index, column)| {
                            cell(
                                row.get(index).unwrap_or(mysql::Value::NULL),
                                column,
                                json[index],
                            )
                        })
                        .collect(),
                );
            }
            let total = if opts.limit.is_some() || !complete {
                None
            } else {
                Some(rows.len() as u64)
            };
            Ok(ExecResult::Rows {
                columns,
                rows,
                total,
            })
        } else {
            // A table may have changed (or gone): its checks are read again.
            self.json_checks.clear();
            self.conn
                .query_drop(sql)
                .map_err(|error| db_error("mysql.execute", error))?;
            Ok(ExecResult::Affected {
                count: self.conn.affected_rows(),
                message: "ok".into(),
            })
        }
    }

    fn update(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        if update.key.is_empty() || update.changes.is_empty() {
            return Err(db_error(
                "mysql.update",
                "a key and at least one change are required",
            ));
        }
        let table = crate::grid::qualified(self.kind(), update.schema.as_deref(), &update.table);
        let sets = update
            .changes
            .iter()
            .map(|change| {
                format!(
                    "{} = ?",
                    crate::grid::quote_ident(self.kind(), &change.column)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let kind = self.kind();
        let mariadb = self.is_mariadb();
        let conditions: Vec<String> = update
            .key
            .iter()
            .map(|(column, value)| key_condition(kind, column, value, mariadb))
            .chain(
                update
                    .changes
                    .iter()
                    .map(|change| key_condition(kind, &change.column, &change.old, mariadb)),
            )
            .collect();
        let sql = format!(
            "UPDATE {table} SET {sets} WHERE {}",
            conditions.join(" AND ")
        );
        let params: Vec<mysql::Value> = update
            .changes
            .iter()
            .map(|change| mysql_value(&change.new))
            .chain(
                update
                    .key
                    .iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(_, value)| mysql_value(value)),
            )
            .chain(
                update
                    .changes
                    .iter()
                    .filter(|change| !change.old.is_null())
                    .map(|change| mysql_value(&change.old)),
            )
            .collect();
        self.conn
            .exec_drop(&sql, params)
            .map_err(|error| db_error("mysql.update", error))?;
        Ok(self.conn.affected_rows())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_connection_is_an_error_not_support_claim() {
        assert!(MysqlDriver.test("mysql://u@127.0.0.1:1/db").is_err());
    }

    #[test]
    fn real_mysql_contract_when_fixture_is_configured() {
        for url in crate::test_servers::mysql_family("the real driver") {
            mysql_contract(url);
        }
    }

    fn mysql_contract(url: String) {
        let driver = MysqlDriver;
        let invalid = url.replace("root@", "root:wrong@");
        assert_eq!(
            driver.test(&invalid).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        let version = driver.test(&url).unwrap();
        assert!(
            version.starts_with("MySQL 8") || version.starts_with("MariaDB 1"),
            "{version}"
        );
        let mut a = driver.connect(&url).unwrap();
        a.execute("DROP TABLE IF EXISTS phpide_gate", &QueryOptions::default())
            .unwrap();
        a.execute("CREATE TABLE phpide_gate (id INTEGER PRIMARY KEY, name TEXT, amount DECIMAL(20,4), data BLOB) ENGINE=InnoDB", &QueryOptions::default()).unwrap();
        a.execute(
            "INSERT INTO phpide_gate VALUES (1, 'ana', 12.3400, X'CAFE'), (2, NULL, NULL, NULL)",
            &QueryOptions::default(),
        )
        .unwrap();
        assert!(a
            .schema()
            .unwrap()
            .tables
            .iter()
            .any(|table| table.name == "phpide_gate"));
        let values = (3..=103)
            .map(|id| format!("({id}, 'user{id}', {id}.2500, NULL)"))
            .collect::<Vec<_>>()
            .join(",");
        a.execute(
            &format!("INSERT INTO phpide_gate VALUES {values}"),
            &QueryOptions::default(),
        )
        .unwrap();
        let page =
            crate::grid::paginate(&mut *a, "phpide_gate", 2, 25, &QueryOptions::default()).unwrap();
        assert_eq!(page.rows.len(), 25);
        assert_eq!(page.offset, 50);
        let mut b = driver.connect(&url).unwrap();
        let update = |old: &str, new: &str| RowUpdate {
            schema: None,
            table: "phpide_gate".into(),
            key: vec![("id".into(), Value::Int(1))],
            changes: vec![ColumnUpdate {
                column: "name".into(),
                old: Value::Text(old.into()),
                new: Value::Text(new.into()),
            }],
        };
        assert_eq!(b.update_row(&update("ana", "bia")).unwrap(), 1);
        assert_eq!(a.update_row(&update("ana", "carla")).unwrap(), 0);
        b.begin().unwrap();
        b.execute(
            "UPDATE phpide_gate SET name = 'rollback' WHERE id = 1",
            &QueryOptions::default(),
        )
        .unwrap();
        b.rollback().unwrap();
        let interrupt = b.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| b.execute("SELECT SLEEP(30)", &QueryOptions::default()));
            std::thread::sleep(std::time::Duration::from_millis(100));
            interrupt();
            worker.join().unwrap()
        });
        // A lone SLEEP returns 1 (no error) when killed; it is still a cancel.
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        assert!(b.execute("SELECT 1", &QueryOptions::default()).is_ok());
        // A statement that fails when killed (error 1317) is a cancel too.
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                b.execute(
                    "SELECT COUNT(*) FROM information_schema.columns a, information_schema.columns b, information_schema.columns c",
                    &QueryOptions::default(),
                )
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            interrupt();
            worker.join().unwrap()
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        // A cancel sent while idle does not leak into the next statement.
        interrupt();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(b.execute("SELECT 1", &QueryOptions::default()).is_ok());
        b.begin().unwrap();
        b.execute(
            "CREATE TABLE phpide_ddl_gate (id INTEGER) ENGINE=InnoDB",
            &QueryOptions::default(),
        )
        .unwrap();
        b.rollback().unwrap();
        assert!(
            b.schema()
                .unwrap()
                .tables
                .iter()
                .any(|table| table.name == "phpide_ddl_gate"),
            "DDL commits implicitly on MySQL"
        );
        b.execute("DROP TABLE phpide_ddl_gate", &QueryOptions::default())
            .unwrap();
        b.execute("DROP TABLE phpide_gate", &QueryOptions::default())
            .unwrap();
    }

    #[test]
    fn real_mysql_reads_and_edits_every_type_when_fixture_is_configured() {
        for url in crate::test_servers::mysql_family("the types") {
            mysql_types(url);
        }
    }

    fn mysql_types(url: String) {
        let mut s = MysqlDriver.connect(&url).unwrap();
        let run = |s: &mut Box<dyn DbSession>, sql: &str| {
            s.execute(sql, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{sql}: {error:?}"))
        };
        run(&mut s, "DROP TABLE IF EXISTS phpide_types");
        run(
            &mut s,
            "CREATE TABLE phpide_types (id INT PRIMARY KEY, doc JSON, flags BIT(4), \
             mood ENUM('ok','sad'), tags SET('a','b','c'), yr YEAR, bin VARBINARY(8), \
             at DATETIME(3), day DATE, price DECIMAL(10,2), ok TINYINT(1), name VARCHAR(20))",
        );
        run(
            &mut s,
            "INSERT INTO phpide_types VALUES (1, '{\"a\": 1}', b'1010', 'ok', 'a,c', 2024, \
             'AB', '2024-01-01 10:00:00.500', '2024-02-29', 12.50, 1, 'ana'), \
             (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
        );
        // MariaDB's JSON is LONGTEXT with a check, which the IDE reads
        // (L-07): documents either way, in results, streams and the schema.
        let json = |text: &str| Value::Json(text.into());
        let ExecResult::Rows { rows, .. } = run(&mut s, "SELECT * FROM phpide_types ORDER BY id")
        else {
            panic!("rows")
        };
        let row = &rows[0];
        assert_eq!(row[1], json("{\"a\": 1}"));
        assert_eq!(row[2], Value::Int(10), "BIT as a number");
        assert_eq!(row[3], Value::Text("ok".into()));
        assert_eq!(row[4], Value::Text("a,c".into()));
        assert_eq!(row[5], Value::Int(2024));
        assert_eq!(row[6], Value::Bytes(b"AB".to_vec()), "VARBINARY as bytes");
        assert_eq!(row[7], Value::Timestamp("2024-01-01 10:00:00.500".into()));
        assert_eq!(row[8], Value::Date("2024-02-29".into()));
        assert_eq!(row[9], Value::Decimal("12.50".into()));
        assert!(rows[1][1..].iter().all(Value::is_null), "{:?}", rows[1]);
        let mut streamed = Vec::new();
        s.stream(
            "SELECT doc, name FROM phpide_types WHERE id = 1",
            10,
            &mut |_, chunk| {
                streamed.extend(chunk);
                true
            },
        )
        .unwrap();
        assert_eq!(
            streamed,
            vec![vec![json("{\"a\": 1}"), Value::Text("ana".into())]]
        );
        let schema = s.schema().unwrap();
        let doc = schema
            .tables
            .iter()
            .find(|table| table.name == "phpide_types")
            .and_then(|table| table.columns.iter().find(|column| column.name == "doc"))
            .expect("doc");
        assert_eq!(doc.type_name.to_lowercase(), "json");

        let edit = |column: &str, old: Value, new: Value| RowUpdate {
            schema: None,
            table: "phpide_types".into(),
            key: vec![("id".into(), Value::Int(1))],
            changes: vec![ColumnUpdate {
                column: column.into(),
                old,
                new,
            }],
        };
        for (index, column, new) in [
            (1, "doc", json("{\"a\": 2}")),
            (2, "flags", Value::Int(5)),
            (3, "mood", Value::Text("sad".into())),
            (6, "bin", Value::Bytes(vec![0, 255])),
            (7, "at", Value::Timestamp("2024-01-02 08:30:00".into())),
            (11, "name", Value::Text("42".into())),
        ] {
            assert_eq!(
                s.update_row(&edit(column, row[index].clone(), new))
                    .unwrap(),
                1,
                "{column}"
            );
        }
        // A stale JSON document is a conflict, not a silent overwrite.
        assert_eq!(
            s.update_row(&edit("doc", json("{\"a\": 1}"), json("{}")))
                .unwrap(),
            0
        );
        let ExecResult::Rows { rows, .. } = run(
            &mut s,
            "SELECT doc, flags, mood, bin, at, name FROM phpide_types WHERE id = 1",
        ) else {
            panic!("rows")
        };
        assert_eq!(rows[0][0], json("{\"a\": 2}"));
        assert_eq!(rows[0][1], Value::Int(5));
        assert_eq!(rows[0][2], Value::Text("sad".into()));
        assert_eq!(rows[0][3], Value::Bytes(vec![0, 255]));
        assert_eq!(
            rows[0][4],
            Value::Timestamp("2024-01-02 08:30:00.000".into())
        );
        assert_eq!(rows[0][5], Value::Text("42".into()));
        run(&mut s, "DROP TABLE phpide_types");
    }
}
