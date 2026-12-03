//! ClickHouse (Phase 21) over its HTTP interface: one HTTP/1.1 request per
//! statement, on a socket of its own (plain, or rustls with the data
//! source's TLS settings, [`crate::tls`]), read as it arrives.
//!
//! - URL: `clickhouse://user:password@host:8123/database`; `sslmode`
//!   `require`, `verify-ca` and `verify-full` use HTTPS (port 8443 by
//!   default), `disable` and `prefer` plain HTTP (HTTPS is another port, so
//!   there is nothing to fall back from).
//! - A server-side session (`session_id`) keeps `USE`, `SET` and temporary
//!   tables between statements, as a connection would. An expired session
//!   (an hour idle) is made again with the `USE` and `SET` run before
//!   (temporary tables are gone with it).
//! - Rows come as `TabSeparatedWithNamesAndTypes`, which keeps bytes and
//!   gives each column's type; `Array`, `Tuple`, `Map` and `Nested` values
//!   become JSON documents, and go back with `JSONExtract`. A statement with
//!   a `FORMAT` of its own shows its output, in that format, as lines.
//! - Cancel closes the socket and kills the query on the server
//!   (`KILL QUERY`, by its `query_id`).
//! - No transactions. A row of the data editor is changed with a mutation
//!   (`ALTER TABLE … UPDATE`) and deleted with `DELETE FROM`, both waited
//!   for; the row is found by the values of its columns, and nothing changes
//!   unless exactly one row matches (L-36).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};

use crate::contracts::*;
use crate::datasource::percent_encode;
use crate::drivers::net::NetUrl;
use crate::tls::{TlsMode, TlsOptions};
use crate::value::Value;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest the server keeps an idle session (its default limit).
const SESSION_TIMEOUT: u32 = 3600;
/// Tries (100 ms apart) while a stopped query still holds the session.
const SESSION_WAITS: u32 = 100;

pub struct ClickHouseDriver;

impl ClickHouseDriver {
    pub fn boxed() -> Box<dyn Driver> {
        Box::new(Self)
    }
}

/// Where and how to send requests.
#[derive(Clone)]
struct Endpoint {
    /// The name for TLS.
    host: String,
    /// Where the socket goes (`hostaddr` through an SSH tunnel).
    connect_host: String,
    port: u16,
    tls: Option<Arc<rustls::ClientConfig>>,
    user: String,
    password: String,
    database: String,
}

/// The socket of the request running now, to cancel it.
#[derive(Default)]
struct Running {
    query_id: Option<String>,
    socket: Option<TcpStream>,
}

pub struct ClickHouseSession {
    endpoint: Endpoint,
    session_id: String,
    /// `USE` and `SET` statements run, in order, to make again a session
    /// the server let expire (L-37).
    replay: Vec<(String, String)>,
    running: Arc<Mutex<Running>>,
    cancelled: Arc<AtomicBool>,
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

fn io_error(operation: &str, cause: io::Error) -> IdeError {
    error(
        operation,
        ErrorKind::Io,
        "the connection to ClickHouse failed",
        "check host, port and that ClickHouse's HTTP interface is on",
    )
    .with_detail(cause.to_string())
}

fn cancelled_error() -> IdeError {
    error(
        "clickhouse.cancel",
        ErrorKind::Cancelled,
        "query cancelled by the user",
        "run the statement again if you still need its result",
    )
}

/// `Code: 60. DB::Exception: Table x does not exist. (UNKNOWN_TABLE)`.
fn server_error(body: &str) -> IdeError {
    let text = body.trim();
    let code: Option<u32> = text
        .strip_prefix("Code: ")
        .and_then(|rest| rest.split('.').next())
        .and_then(|code| code.trim().parse().ok());
    let message = text
        .split_once("DB::Exception: ")
        .map_or(text, |(_, message)| message);
    // The first line; the server may add advice below it.
    let message = message.lines().next().unwrap_or(message);
    let message = message
        .split(" (version ")
        .next()
        .unwrap_or(message)
        .trim()
        .to_string();
    let kind = match code {
        // Unknown user, wrong or missing password, failed authentication,
        // not enough privileges.
        Some(192 | 193 | 194 | 516 | 497) => ErrorKind::PermissionDenied,
        _ => ErrorKind::Other,
    };
    let action = if kind == ErrorKind::PermissionDenied {
        "check the data source user and password"
    } else {
        "check the SQL"
    };
    error("clickhouse.query", kind, message, action).with_detail(text.to_string())
}

/// The server's error name (`UNKNOWN_TABLE`) is in the error.
fn has_code(error: &IdeError, name: &str) -> bool {
    error
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains(&format!("({name})")))
}

fn next_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!(
        "phpide-{prefix}-{}-{nanos:x}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn endpoint(url: &str) -> Result<Endpoint, IdeError> {
    let (url, tls) = TlsOptions::from_url(url)?;
    let parts = NetUrl::parse(&url)?;
    let https = !matches!(tls.mode, TlsMode::Disable | TlsMode::Prefer);
    let tls = if https {
        Some(Arc::new(tls.client_config()?))
    } else {
        None
    };
    Ok(Endpoint {
        port: parts.port.unwrap_or(if https { 8443 } else { 8123 }),
        connect_host: parts.connect_host().to_string(),
        host: parts.host,
        tls,
        user: parts.user,
        password: parts.password,
        database: parts.database,
    })
}

/// The socket of a request: plain or TLS.
enum Wire {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(socket) => socket.read(buf),
            Wire::Tls(stream) => match stream.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                other => other,
            },
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Wire::Plain(socket) => socket.write(buf),
            Wire::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Wire::Plain(socket) => socket.flush(),
            Wire::Tls(stream) => stream.flush(),
        }
    }
}

/// The body of a response, undoing `Transfer-Encoding: chunked`.
struct Body {
    wire: BufReader<Wire>,
    chunked: bool,
    /// Bytes left in this chunk, or of the whole body with a length.
    left: Option<u64>,
    done: bool,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.chunked && self.left.is_none_or(|left| left == 0) {
            if self.left == Some(0) {
                // The CRLF after a chunk.
                let mut end = String::new();
                self.wire.read_line(&mut end)?;
            }
            let mut size = String::new();
            self.wire.read_line(&mut size)?;
            let size = u64::from_str_radix(size.trim().split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = Some(size);
        }
        let want = match self.left {
            Some(left) => buf.len().min(left as usize),
            None => buf.len(),
        };
        if want == 0 {
            self.done = true;
            return Ok(0);
        }
        let read = self.wire.read(&mut buf[..want])?;
        if read == 0 {
            self.done = true;
        }
        if let Some(left) = self.left.as_mut() {
            *left -= read as u64;
            if !self.chunked && *left == 0 {
                self.done = true;
            }
        }
        Ok(read)
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: BufReader<Body>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn text(mut self) -> String {
        let mut text = String::new();
        let _ = self.body.read_to_string(&mut text);
        text
    }
}

impl Endpoint {
    /// Opens the socket (registered in `running` so a cancel can close it)
    /// and sends `query` with `params`.
    fn send(
        &self,
        query: &str,
        params: &[(&str, String)],
        running: Option<&Mutex<Running>>,
    ) -> Result<Response, IdeError> {
        let socket = self.open()?;
        let _ = socket.set_nodelay(true);
        if let Some(running) = running {
            if let Ok(mut running) = running.lock() {
                running.socket = socket.try_clone().ok();
            }
        }
        let mut wire = match &self.tls {
            None => Wire::Plain(socket),
            Some(config) => {
                let name = ServerName::try_from(self.host.clone()).map_err(|cause| {
                    error(
                        "clickhouse.tls",
                        ErrorKind::InvalidConfig,
                        format!("{} is not a valid TLS server name", self.host),
                        "check the host",
                    )
                    .with_detail(cause.to_string())
                })?;
                let client = ClientConnection::new(config.clone(), name).map_err(|cause| {
                    error(
                        "clickhouse.tls",
                        ErrorKind::Other,
                        "TLS setup failed",
                        "check sslmode and the certificates",
                    )
                    .with_detail(cause.to_string())
                })?;
                let mut stream = StreamOwned::new(client, socket);
                while stream.conn.is_handshaking() {
                    stream.conn.complete_io(&mut stream.sock).map_err(|cause| {
                        error(
                            "clickhouse.tls",
                            ErrorKind::PermissionDenied,
                            "the TLS connection to ClickHouse failed",
                            "check sslmode and the server's certificate (sslrootcert)",
                        )
                        .with_detail(cause.to_string())
                    })?;
                }
                Wire::Tls(Box::new(stream))
            }
        };
        let mut target = String::from("/?");
        target.push_str(
            &params
                .iter()
                .map(|(name, value)| format!("{name}={}", percent_encode(value)))
                .collect::<Vec<_>>()
                .join("&"),
        );
        let host = if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let head = format!(
            "POST {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: PHP IDE\r\n\
             X-ClickHouse-User: {}\r\nX-ClickHouse-Key: {}\r\n\
             Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            header_safe(&self.user),
            header_safe(&self.password),
            query.len()
        );
        wire.write_all(head.as_bytes())
            .and_then(|_| wire.write_all(query.as_bytes()))
            .and_then(|_| wire.flush())
            .map_err(|cause| io_error("clickhouse.send", cause))?;
        let mut wire = BufReader::new(wire);
        let mut status_line = String::new();
        wire.read_line(&mut status_line)
            .map_err(|cause| io_error("clickhouse.read", cause))?;
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| {
                error(
                    "clickhouse.read",
                    ErrorKind::InvalidInput,
                    "the server did not answer in HTTP",
                    "check that the port is ClickHouse's HTTP port (8123, or 8443 with TLS)",
                )
                .with_detail(status_line.clone())
            })?;
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            let read = wire
                .read_line(&mut line)
                .map_err(|cause| io_error("clickhouse.read", cause))?;
            let line = line.trim_end();
            if read == 0 || line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        let find = |name: &str| {
            headers
                .iter()
                .find(|(key, _): &&(String, String)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        let chunked = find("transfer-encoding").is_some_and(|value| value.contains("chunked"));
        let length = find("content-length").and_then(|value| value.parse().ok());
        let body = Body {
            wire,
            chunked,
            left: if chunked { None } else { length },
            done: !chunked && length == Some(0),
        };
        Ok(Response {
            status,
            headers,
            body: BufReader::with_capacity(64 << 10, body),
        })
    }

    /// The data source's database for one request (a session's default one
    /// is set with `USE`).
    fn database(&self) -> Vec<(&'static str, String)> {
        if self.database.is_empty() {
            Vec::new()
        } else {
            vec![("database", self.database.clone())]
        }
    }

    /// A socket to the server: each address of the name in turn (`localhost`
    /// can be `::1` first while the server listens on 127.0.0.1 only).
    fn open(&self) -> Result<TcpStream, IdeError> {
        let addresses = (self.connect_host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|cause| io_error("clickhouse.connect", cause))?;
        let mut failure = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(socket) => return Ok(socket),
                Err(cause) => failure = Some(cause),
            }
        }
        Err(match failure {
            Some(cause) => io_error("clickhouse.connect", cause),
            None => error(
                "clickhouse.connect",
                ErrorKind::Io,
                format!("{} has no address", self.connect_host),
                "check the host",
            ),
        })
    }

    /// Runs a statement whose answer is small and returns it as text.
    fn text(&self, query: &str, params: &[(&str, String)]) -> Result<String, IdeError> {
        let response = self.send(query, params, None)?;
        let status = response.status;
        let text = response.text();
        if status != 200 {
            return Err(server_error(&text));
        }
        Ok(text)
    }
}

/// A header value without line breaks (they would end the header).
fn header_safe(value: &str) -> String {
    value.replace(['\r', '\n'], "")
}

impl Driver for ClickHouseDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::ClickHouse
    }

    fn test(&self, url: &str) -> Result<String, IdeError> {
        crate::tls::install_provider();
        let endpoint = endpoint(url)?;
        let version = endpoint.text("SELECT version()", &endpoint.database())?;
        Ok(format!("ClickHouse {}", version.trim()))
    }

    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
        open(url).map(|session| Box::new(session) as Box<dyn DbSession>)
    }
}

fn open(url: &str) -> Result<ClickHouseSession, IdeError> {
    crate::tls::install_provider();
    let endpoint = endpoint(url)?;
    let session = ClickHouseSession {
        endpoint,
        session_id: next_id("session"),
        replay: Vec::new(),
        running: Arc::new(Mutex::new(Running::default())),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    session.start()?;
    Ok(session)
}

/// `Nullable(T)`, `LowCardinality(T)` → `T`.
fn base_type(ty: &str) -> &str {
    let mut ty = ty.trim();
    loop {
        let inner = ["Nullable(", "LowCardinality("]
            .iter()
            .find_map(|wrapper| ty.strip_prefix(wrapper))
            .and_then(|rest| rest.strip_suffix(')'));
        match inner {
            Some(inner) => ty = inner.trim(),
            None => return ty,
        }
    }
}

/// A TSV field without its escapes (`\N` is NULL, handled before).
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut bytes = field.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        match bytes.next() {
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(b'b') => out.push(0x08),
            Some(b'f') => out.push(0x0c),
            Some(b'0') => out.push(0),
            Some(b'a') => out.push(0x07),
            Some(b'v') => out.push(0x0b),
            Some(other) => out.push(other),
            None => out.push(b'\\'),
        }
    }
    out
}

/// A field of a column of type `ty` as a [`Value`].
fn value(field: &[u8], ty: &str) -> Value {
    if field == b"\\N" {
        return Value::Null;
    }
    let bytes = unescape(field);
    let text = || String::from_utf8_lossy(&bytes).into_owned();
    let base = base_type(ty);
    let name = base.split('(').next().unwrap_or(base);
    match name {
        "Int8" | "Int16" | "Int32" | "Int64" | "UInt8" | "UInt16" | "UInt32" => text()
            .parse()
            .map(Value::Int)
            .unwrap_or_else(|_| Value::Text(text())),
        "UInt64" | "Int128" | "UInt128" | "Int256" | "UInt256" => match text().parse::<i64>() {
            Ok(number) => Value::Int(number),
            Err(_) => Value::Decimal(text()),
        },
        "Float32" | "Float64" | "BFloat16" => match text().as_str() {
            "nan" | "inf" | "-inf" => Value::Text(text()),
            number => number
                .parse()
                .map(Value::Float)
                .unwrap_or_else(|_| Value::Text(text())),
        },
        "Decimal" | "Decimal32" | "Decimal64" | "Decimal128" | "Decimal256" => {
            Value::Decimal(text())
        }
        "Bool" => Value::Bool(bytes == b"true" || bytes == b"1"),
        "Date" | "Date32" => Value::Date(text()),
        "Time" | "Time64" => Value::Time(text()),
        "DateTime" | "DateTime64" => Value::Timestamp(text()),
        "JSON" | "Object" => Value::Json(text()),
        // Composite values as JSON documents (L-37): arrays and tuples as
        // arrays, maps as objects.
        "Array" | "Tuple" | "Map" | "Nested" => match composite_json(&text()) {
            Some(json) => Value::Json(json.to_string()),
            None => Value::Text(text()),
        },
        "String" | "FixedString" => match String::from_utf8(bytes) {
            Ok(text) => Value::Text(text),
            Err(invalid) => Value::Bytes(invalid.into_bytes()),
        },
        _ => Value::Text(text()),
    }
}

/// A ClickHouse value written as a literal (`['a','b']`, `(1,'x')`,
/// `{'k':1}`, `NULL`, numbers) as JSON.
pub fn composite_json(text: &str) -> Option<serde_json::Value> {
    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }
    impl Reader<'_> {
        fn skip(&mut self) {
            while self
                .bytes
                .get(self.at)
                .is_some_and(|b| b.is_ascii_whitespace())
            {
                self.at += 1;
            }
        }
        fn eat(&mut self, byte: u8) -> bool {
            self.skip();
            if self.bytes.get(self.at) == Some(&byte) {
                self.at += 1;
                true
            } else {
                false
            }
        }
        fn list(&mut self, close: u8) -> Option<Vec<serde_json::Value>> {
            let mut items = Vec::new();
            if self.eat(close) {
                return Some(items);
            }
            loop {
                items.push(self.value()?);
                if self.eat(close) {
                    return Some(items);
                }
                if !self.eat(b',') {
                    return None;
                }
            }
        }
        fn string(&mut self) -> Option<String> {
            let mut out = Vec::new();
            loop {
                let byte = *self.bytes.get(self.at)?;
                self.at += 1;
                match byte {
                    b'\'' => return String::from_utf8(out).ok(),
                    b'\\' => {
                        let escaped = *self.bytes.get(self.at)?;
                        self.at += 1;
                        out.push(match escaped {
                            b'n' => b'\n',
                            b't' => b'\t',
                            b'r' => b'\r',
                            b'0' => 0,
                            b'b' => 8,
                            b'f' => 12,
                            other => other,
                        });
                    }
                    other => out.push(other),
                }
            }
        }
        fn value(&mut self) -> Option<serde_json::Value> {
            use serde_json::Value as J;
            self.skip();
            match *self.bytes.get(self.at)? {
                b'[' => {
                    self.at += 1;
                    self.list(b']').map(J::Array)
                }
                b'(' => {
                    self.at += 1;
                    self.list(b')').map(J::Array)
                }
                b'{' => {
                    self.at += 1;
                    let mut map = serde_json::Map::new();
                    if self.eat(b'}') {
                        return Some(J::Object(map));
                    }
                    loop {
                        let key = match self.value()? {
                            J::String(key) => key,
                            other => other.to_string(),
                        };
                        if !self.eat(b':') {
                            return None;
                        }
                        map.insert(key, self.value()?);
                        if self.eat(b'}') {
                            return Some(J::Object(map));
                        }
                        if !self.eat(b',') {
                            return None;
                        }
                    }
                }
                b'\'' => {
                    self.at += 1;
                    self.string().map(J::String)
                }
                _ => {
                    let start = self.at;
                    while self.bytes.get(self.at).is_some_and(|b| {
                        !matches!(b, b',' | b']' | b')' | b'}' | b':') && !b.is_ascii_whitespace()
                    }) {
                        self.at += 1;
                    }
                    let word = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
                    Some(match word {
                        "NULL" | "null" => J::Null,
                        "true" => J::Bool(true),
                        "false" => J::Bool(false),
                        number if !number.contains(['.', 'e', 'E']) => {
                            match number.parse::<i64>() {
                                Ok(int) => J::from(int),
                                Err(_) => match number.parse::<u64>() {
                                    Ok(big) => J::from(big),
                                    // Int128 and wider: as text, exact.
                                    Err(_) => J::String(number.to_string()),
                                },
                            }
                        }
                        number => match number.parse::<f64>() {
                            Ok(float) if float.is_finite() => J::from(float),
                            // nan, inf: as text.
                            _ => J::String(number.to_string()),
                        },
                    })
                }
            }
        }
    }
    let mut reader = Reader {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = reader.value()?;
    reader.skip();
    (reader.at == reader.bytes.len()).then_some(value)
}

/// A value for a column of type `ty`: a JSON document as the column's own
/// value (`JSONExtract`), anything else as its literal.
fn literal_for(value: &Value, ty: Option<&str>) -> String {
    match (value, ty) {
        (Value::Json(json), Some(ty))
            if !matches!(base_type(ty).split('(').next(), Some("JSON" | "Object")) =>
        {
            format!(
                "JSONExtract({}, {})",
                crate::grid::sql_literal(DriverKind::ClickHouse, &Value::Text(json.clone())),
                crate::grid::sql_literal(DriverKind::ClickHouse, &Value::Text(ty.to_string()))
            )
        }
        (value, _) => crate::grid::sql_literal(DriverKind::ClickHouse, value),
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Splits a TSV line (without its `\n`) into fields.
fn fields(line: &[u8]) -> Vec<&[u8]> {
    line.split(|byte| *byte == b'\t').collect()
}

fn names(line: &[u8]) -> Vec<String> {
    fields(line)
        .into_iter()
        .map(|field| String::from_utf8_lossy(&unescape(field)).into_owned())
        .collect()
}

/// What a statement answered.
struct Ran {
    has_rows: bool,
    handed: u64,
    /// Rows written (`INSERT`, from the summary header).
    written: u64,
    /// The rest was left unread.
    stopped: bool,
}

impl ClickHouseSession {
    fn params(&self, query_id: Option<&str>) -> Vec<(&'static str, String)> {
        let mut params = vec![
            ("session_id", self.session_id.clone()),
            ("session_timeout", SESSION_TIMEOUT.to_string()),
            (
                "default_format",
                "TabSeparatedWithNamesAndTypes".to_string(),
            ),
        ];
        if let Some(id) = query_id {
            params.push(("query_id", id.to_string()));
            // A session the server let expire is said so (and made again
            // with its USE and SET), not quietly replaced by a bare one.
            params.push(("session_check", "1".to_string()));
        }
        params
    }

    /// Runs `sql`, handing the rows to `sink` a batch at a time.
    fn run(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<Ran, IdeError> {
        self.cancelled.store(false, Ordering::SeqCst);
        let mut renewed = false;
        let mut waits = 0;
        loop {
            match self.run_once(sql, batch, &mut *sink) {
                // The session expired on the server: a new one, and again.
                Err(error) if !renewed && has_code(&error, "SESSION_NOT_FOUND") => {
                    renewed = true;
                    self.session_id = next_id("session");
                    self.start()?;
                    for (_, statement) in self.replay.clone() {
                        self.endpoint.text(&statement, &self.params(None))?;
                    }
                }
                // A query stopped a moment ago still holds the session
                // while the server winds it down.
                Err(error) if waits < SESSION_WAITS && has_code(&error, "SESSION_IS_LOCKED") => {
                    waits += 1;
                    std::thread::sleep(Duration::from_millis(100));
                    if self.cancelled.swap(false, Ordering::SeqCst) {
                        return Err(cancelled_error());
                    }
                }
                Ok(ran) => {
                    self.remember(sql);
                    return Ok(ran);
                }
                other => return other,
            }
        }
    }

    /// Keeps a `USE` or `SET` for a session made again; a later one for
    /// the same thing takes the place of the earlier.
    fn remember(&mut self, sql: &str) {
        use phpide_sql::analysis::first_keyword;
        let dialect = phpide_sql::Dialect::ClickHouse;
        let key = match first_keyword(sql, dialect).as_deref() {
            Some("use") => "use".to_string(),
            Some("set") => {
                let names: Vec<String> = sql
                    .trim()
                    .trim_end_matches(';')
                    .get(3..)
                    .unwrap_or_default()
                    .split(',')
                    .map(|part| {
                        part.split('=')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .to_ascii_lowercase()
                    })
                    .collect();
                format!("set {}", names.join(","))
            }
            _ => return,
        };
        self.replay.retain(|(known, _)| *known != key);
        self.replay
            .push((key, sql.trim().trim_end_matches(';').to_string()));
    }

    /// The types of a table's columns.
    fn column_types(
        &mut self,
        schema: Option<&str>,
        table: &str,
    ) -> std::collections::HashMap<String, String> {
        let text = |name: &str| {
            crate::grid::sql_literal(DriverKind::ClickHouse, &Value::Text(name.into()))
        };
        let database = schema.map_or_else(|| "currentDatabase()".to_string(), text);
        let sql = format!(
            "SELECT name, type FROM system.columns WHERE database = {database} AND table = {}",
            text(table)
        );
        match self.execute(&sql, &QueryOptions::default()) {
            Ok(ExecResult::Rows { rows, .. }) => rows
                .iter()
                .filter_map(|row| Some((row.first()?.display(), row.get(1)?.display())))
                .collect(),
            _ => Default::default(),
        }
    }

    /// Opens the session on the server, in the data source's database.
    fn start(&self) -> Result<(), IdeError> {
        let sql = if self.endpoint.database.is_empty() {
            "SELECT 1".to_string()
        } else {
            format!(
                "USE {}",
                DriverKind::ClickHouse
                    .dialect()
                    .quote_ident(&self.endpoint.database)
            )
        };
        self.endpoint.text(&sql, &self.params(None)).map(|_| ())
    }

    fn run_once(
        &mut self,
        sql: &str,
        batch: usize,
        sink: &mut RowSink<'_>,
    ) -> Result<Ran, IdeError> {
        let query_id = next_id("query");
        if let Ok(mut running) = self.running.lock() {
            running.query_id = Some(query_id.clone());
        }
        let result = self.read(sql, &query_id, batch, sink);
        // Rows left unread: the query still runs on the server.
        if matches!(&result, Ok(ran) if ran.stopped) {
            stop(&self.endpoint, &self.running);
        }
        if let Ok(mut running) = self.running.lock() {
            *running = Running::default();
        }
        if self.cancelled.swap(false, Ordering::SeqCst) {
            return Err(cancelled_error());
        }
        result
    }

    fn read(
        &self,
        sql: &str,
        query_id: &str,
        batch: usize,
        sink: &mut RowSink<'_>,
    ) -> Result<Ran, IdeError> {
        let response =
            self.endpoint
                .send(sql, &self.params(Some(query_id)), Some(&*self.running))?;
        if response.status != 200 {
            return Err(server_error(&response.text()));
        }
        let written = response
            .header("X-ClickHouse-Summary")
            .and_then(|summary| serde_json::from_str::<serde_json::Value>(summary).ok())
            .and_then(|summary| {
                summary
                    .get("written_rows")
                    .and_then(|rows| rows.as_str()?.parse().ok())
            })
            .unwrap_or(0);
        let ours = response
            .header("X-ClickHouse-Format")
            .is_none_or(|format| format == "TabSeparatedWithNamesAndTypes");
        let mut body = response.body;
        let mut line = Vec::new();
        let mut next_line = |line: &mut Vec<u8>| -> Result<bool, IdeError> {
            line.clear();
            let read = body
                .read_until(b'\n', line)
                .map_err(|cause| io_error("clickhouse.read", cause))?;
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            Ok(read > 0)
        };
        if !next_line(&mut line)? {
            return Ok(Ran {
                has_rows: false,
                handed: 0,
                written,
                stopped: false,
            });
        }
        let (columns, types) = if ours {
            let columns = names(&line);
            if !next_line(&mut line)? {
                return Err(server_error("the server sent column names without types"));
            }
            (columns, names(&line))
        } else {
            (vec!["result".to_string()], vec!["String".to_string()])
        };
        let mut chunk: Vec<Vec<Value>> = Vec::new();
        let mut handed = 0u64;
        let mut first = !ours;
        loop {
            if first {
                first = false;
            } else if !next_line(&mut line)? {
                break;
            }
            // An error in the middle of the rows ends the output with the
            // server's message (newer servers put it between
            // `__exception__` lines).
            if line.starts_with(b"__exception__")
                || (line.starts_with(b"Code: ") && contains(&line, b"DB::Exception"))
            {
                let mut message = String::from_utf8_lossy(&line).into_owned();
                while next_line(&mut line)? {
                    message.push('\n');
                    message.push_str(&String::from_utf8_lossy(&line));
                }
                let start = message.find("Code: ").unwrap_or(0);
                let end = message[start..]
                    .find("__exception__")
                    .map_or(message.len(), |end| start + end);
                return Err(server_error(&message[start..end]));
            }
            let row = if ours {
                fields(&line)
                    .into_iter()
                    .zip(types.iter())
                    .map(|(field, ty)| value(field, ty))
                    .collect()
            } else {
                vec![Value::Text(String::from_utf8_lossy(&line).into_owned())]
            };
            chunk.push(row);
            if chunk.len() >= batch {
                handed += chunk.len() as u64;
                if !sink(&columns, std::mem::take(&mut chunk)) {
                    return Ok(Ran {
                        has_rows: true,
                        handed,
                        written,
                        stopped: true,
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
            written,
            stopped: false,
        })
    }
}

/// Stops the query left running: the socket is closed and the server told
/// to kill it (without the session, which the query holds).
fn stop(endpoint: &Endpoint, running: &Mutex<Running>) {
    let (query_id, socket) = match running.lock() {
        Ok(mut running) => (running.query_id.clone(), running.socket.take()),
        Err(_) => return,
    };
    if let Some(socket) = socket {
        let _ = socket.shutdown(Shutdown::Both);
    }
    if let Some(id) = query_id {
        let _ = endpoint.text(
            &format!(
                "KILL QUERY WHERE query_id = '{}' ASYNC",
                id.replace('\'', "")
            ),
            &[],
        );
    }
}

/// `column = value` (or `isNull`) for each key column.
fn row_condition(key: &[(String, Value)]) -> String {
    key.iter()
        .map(|(column, value)| {
            let column = crate::grid::quote_ident(DriverKind::ClickHouse, column);
            match value {
                Value::Null => format!("isNull({column})"),
                value => format!(
                    "{column} = {}",
                    crate::grid::sql_literal(DriverKind::ClickHouse, value)
                ),
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

impl ClickHouseSession {
    /// How many rows match `condition` in `table`; an edit goes on only
    /// when it is one.
    fn matching(&mut self, table: &str, condition: &str) -> Result<u64, IdeError> {
        let read = self.execute(
            &format!("SELECT count() FROM {table} WHERE {condition}"),
            &QueryOptions::default(),
        )?;
        let count = match read {
            ExecResult::Rows { rows, .. } => rows
                .first()
                .and_then(|row| row.first())
                .map(|value| value.display().parse::<u64>().unwrap_or(0))
                .unwrap_or(0),
            ExecResult::Affected { .. } => 0,
        };
        if count > 1 {
            return Err(error(
                "clickhouse.edit",
                ErrorKind::InvalidInput,
                format!("{count} rows have these values: the change would reach them all"),
                "change them with ALTER TABLE … UPDATE/DELETE in a console",
            ));
        }
        Ok(count)
    }
}

impl DbSession for ClickHouseSession {
    fn kind(&self) -> DriverKind {
        DriverKind::ClickHouse
    }

    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        let read = self.execute(
            "SELECT table, name, type, is_in_primary_key FROM system.columns \
             WHERE database = currentDatabase() ORDER BY table, position",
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
                    kind: "table".into(),
                    columns: Vec::new(),
                });
            }
            if let Some(table) = tables.last_mut() {
                let ty = text(2);
                table.columns.push(ColumnMeta {
                    name: text(1),
                    nullable: ty.starts_with("Nullable("),
                    type_name: ty,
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
            let batch = max.map_or(1000, |max| (max as usize).clamp(1, 1000));
            self.run(sql, batch, &mut sink)?
        };
        if !ran.has_rows {
            return Ok(ExecResult::Affected {
                count: ran.written,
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
        if let Some(cancel) = self.cancellation_callback() {
            cancel();
        }
    }

    fn cancellation_callback(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let endpoint = self.endpoint.clone();
        let running = self.running.clone();
        let cancelled = self.cancelled.clone();
        Some(Arc::new(move || {
            cancelled.store(true, Ordering::SeqCst);
            let endpoint = endpoint.clone();
            let running = running.clone();
            std::thread::spawn(move || stop(&endpoint, &running));
        }))
    }

    fn in_transaction(&self) -> bool {
        false
    }

    fn begin(&mut self) -> Result<(), IdeError> {
        Err(error(
            "clickhouse.begin",
            ErrorKind::InvalidInput,
            "ClickHouse has no transactions",
            "use auto-commit: each statement takes effect on its own",
        ))
    }

    fn commit(&mut self) -> Result<(), IdeError> {
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), IdeError> {
        Ok(())
    }

    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        if update.key.is_empty() || update.changes.is_empty() {
            return Err(error(
                "clickhouse.update",
                ErrorKind::InvalidInput,
                "a key and at least one change are required",
                "report this",
            ));
        }
        let kind = DriverKind::ClickHouse;
        let table = crate::grid::qualified(kind, update.schema.as_deref(), &update.table);
        // The row as it was read: its key and the old values changed.
        let mut found: Vec<(String, Value)> = update.key.clone();
        for change in &update.changes {
            if !found.iter().any(|(column, _)| *column == change.column) {
                found.push((change.column.clone(), change.old.clone()));
            }
        }
        let condition = row_condition(&found);
        if self.matching(&table, &condition)? == 0 {
            return Ok(0);
        }
        let types = self.column_types(update.schema.as_deref(), &update.table);
        let sets = update
            .changes
            .iter()
            .map(|change| {
                format!(
                    "{} = {}",
                    crate::grid::quote_ident(kind, &change.column),
                    literal_for(&change.new, types.get(&change.column).map(String::as_str))
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        self.execute(
            &format!(
                "ALTER TABLE {table} UPDATE {sets} WHERE {condition} SETTINGS mutations_sync = 2"
            ),
            &QueryOptions::default(),
        )?;
        Ok(1)
    }

    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        let table = crate::grid::qualified(self.kind(), insert.schema.as_deref(), &insert.table);
        let columns = insert
            .values
            .iter()
            .map(|(column, _)| crate::grid::quote_ident(self.kind(), column))
            .collect::<Vec<_>>()
            .join(", ");
        let types = if insert
            .values
            .iter()
            .any(|(_, value)| matches!(value, Value::Json(_)))
        {
            self.column_types(insert.schema.as_deref(), &insert.table)
        } else {
            Default::default()
        };
        let values = insert
            .values
            .iter()
            .map(|(column, value)| literal_for(value, types.get(column).map(String::as_str)))
            .collect::<Vec<_>>()
            .join(", ");
        match self.execute(
            &format!("INSERT INTO {table} ({columns}) VALUES ({values})"),
            &QueryOptions::default(),
        )? {
            ExecResult::Affected { count, .. } => Ok(count.max(1)),
            ExecResult::Rows { .. } => Ok(1),
        }
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        if delete.key.is_empty() {
            return Err(error(
                "clickhouse.delete",
                ErrorKind::InvalidInput,
                "a delete needs the row's values",
                "report this",
            ));
        }
        let table = crate::grid::qualified(
            DriverKind::ClickHouse,
            delete.schema.as_deref(),
            &delete.table,
        );
        let condition = row_condition(&delete.key);
        if self.matching(&table, &condition)? == 0 {
            return Ok(0);
        }
        // A lightweight delete, waited for (`ALTER TABLE … DELETE` where the
        // table does not take it).
        let light = self.execute(
            &format!("DELETE FROM {table} WHERE {condition} SETTINGS lightweight_deletes_sync = 2"),
            &QueryOptions::default(),
        );
        if light.is_err() {
            self.execute(
                &format!(
                    "ALTER TABLE {table} DELETE WHERE {condition} SETTINGS mutations_sync = 2"
                ),
                &QueryOptions::default(),
            )?;
        }
        Ok(1)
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
    fn tsv_fields_and_types() {
        assert_eq!(value(b"\\N", "Nullable(String)"), Value::Null);
        assert_eq!(
            value(b"a\\tb\\nc\\\\", "String"),
            Value::Text("a\tb\nc\\".into())
        );
        assert_eq!(value(b"\xff\\0", "String"), Value::Bytes(vec![0xff, 0]));
        assert_eq!(
            value(b"42", "LowCardinality(Nullable(Int32))"),
            Value::Int(42)
        );
        assert_eq!(
            value(b"18446744073709551615", "UInt64"),
            Value::Decimal("18446744073709551615".into())
        );
        assert_eq!(
            value(b"12.50", "Decimal(10, 2)"),
            Value::Decimal("12.50".into())
        );
        assert_eq!(value(b"true", "Bool"), Value::Bool(true));
        assert_eq!(value(b"1.5", "Float64"), Value::Float(1.5));
        assert_eq!(value(b"nan", "Float64"), Value::Text("nan".into()));
        assert_eq!(
            value(b"2024-02-29", "Date32"),
            Value::Date("2024-02-29".into())
        );
        assert_eq!(
            value(b"2024-01-01 10:00:00.500", "DateTime64(3)"),
            Value::Timestamp("2024-01-01 10:00:00.500".into())
        );
        assert_eq!(value(b"[1,2]", "Array(UInt8)"), Value::Json("[1,2]".into()));
        assert_eq!(
            value(b"(1,'x')", "Tuple(UInt8, String)"),
            Value::Json("[1,\"x\"]".into())
        );
    }

    #[test]
    fn composite_values_read_as_json() {
        let json = |text: &str| composite_json(text).map(|value| value.to_string());
        assert_eq!(
            json("['a','it\\'s',NULL]").as_deref(),
            Some("[\"a\",\"it's\",null]")
        );
        assert_eq!(
            json("{'k':[1,2.5],'n':(true,'\\n')}").as_deref(),
            Some("{\"k\":[1,2.5],\"n\":[true,\"\\n\"]}")
        );
        assert_eq!(json("{1:'one'}").as_deref(), Some("{\"1\":\"one\"}"));
        assert_eq!(
            json("[18446744073709551615,170141183460469231731687303715884105727]").as_deref(),
            Some("[18446744073709551615,\"170141183460469231731687303715884105727\"]")
        );
        assert_eq!(json("[]").as_deref(), Some("[]"));
        assert_eq!(json("['open"), None);
        assert_eq!(json("[1] x"), None);
        assert_eq!(
            literal_for(&Value::Json("[\"x\"]".into()), Some("Array(String)")),
            "JSONExtract('[\"x\"]', 'Array(String)')"
        );
        assert_eq!(literal_for(&Value::Int(1), Some("UInt8")), "1");
    }

    #[test]
    fn server_errors_are_read() {
        let error = server_error(
            "Code: 60. DB::Exception: Table phpide.nope does not exist. (UNKNOWN_TABLE) \
             (version 25.8.1.1 (official build))\n",
        );
        assert_eq!(error.kind, ErrorKind::Other);
        assert_eq!(
            error.message,
            "Table phpide.nope does not exist. (UNKNOWN_TABLE)"
        );
        let denied = server_error(
            "Code: 194. DB::Exception: default: Authentication failed: password is incorrect, \
             or there is no user with such name.\n\nIf you use ClickHouse Cloud, …\n",
        );
        assert_eq!(denied.kind, ErrorKind::PermissionDenied);
        assert_eq!(
            denied.message,
            "default: Authentication failed: password is incorrect, or there is no user with such name."
        );
    }

    #[test]
    fn https_follows_sslmode() {
        let plain = endpoint("clickhouse://u:p@h/db").unwrap();
        assert!(plain.tls.is_none());
        assert_eq!(plain.port, 8123);
        let secure = endpoint("clickhouse://u:p@h/db?sslmode=require").unwrap();
        assert!(secure.tls.is_some());
        assert_eq!(secure.port, 8443);
    }

    fn server(what: &str) -> Option<String> {
        match std::env::var("PHPIDE_TEST_CLICKHOUSE_URL") {
            Ok(url) => Some(url),
            Err(_) => {
                eprintln!("BLOCKED: PHPIDE_TEST_CLICKHOUSE_URL missing; {what} not checked");
                None
            }
        }
    }

    #[test]
    fn real_clickhouse_tls_when_configured() {
        let (Ok(url), Ok(ca)) = (
            std::env::var("PHPIDE_TEST_CLICKHOUSE_TLS_URL"),
            std::env::var("PHPIDE_TEST_TLS_CA"),
        ) else {
            eprintln!("BLOCKED: PHPIDE_TEST_CLICKHOUSE_TLS_URL missing; ClickHouse over HTTPS not checked");
            return;
        };
        let driver = ClickHouseDriver;
        let verified = format!("{url}?sslmode=verify-full&sslrootcert={ca}");
        assert!(driver.test(&verified).unwrap().starts_with("ClickHouse "));
        let mut s = driver.connect(&verified).unwrap();
        let ExecResult::Rows { rows, .. } = run(&mut s, "SELECT 'secure'") else {
            panic!("rows")
        };
        assert_eq!(rows[0][0], Value::Text("secure".into()));
        // The test CA is not among the system's: an unknown issuer.
        let error = driver
            .test(&format!("{url}?sslmode=verify-full"))
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::PermissionDenied, "{error:?}");
        assert!(driver.test(&format!("{url}?sslmode=require")).is_ok());
        // Plain HTTP to the HTTPS port.
        assert!(driver.test(&format!("{url}?sslmode=disable")).is_err());
    }

    fn run(session: &mut Box<dyn DbSession>, sql: &str) -> ExecResult {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"))
    }

    #[test]
    fn real_clickhouse_contract_when_configured() {
        let Some(url) = server("the ClickHouse driver") else {
            return;
        };
        let driver = ClickHouseDriver;
        let wrong = url.replacen("default:gate@", "default:wrong@", 1);
        assert_eq!(
            driver.test(&wrong).unwrap_err().kind,
            ErrorKind::PermissionDenied
        );
        let version = driver.test(&url).unwrap();
        assert!(version.starts_with("ClickHouse 25."), "{version}");
        let mut s = driver.connect(&url).unwrap();
        run(&mut s, "DROP TABLE IF EXISTS phpide_gate");
        run(
            &mut s,
            "CREATE TABLE phpide_gate (id UInt32, name Nullable(String), amount Decimal(20, 4), \
             at DateTime64(3), day Date, ok Bool, tags Array(String), big UInt64) \
             ENGINE = MergeTree ORDER BY id",
        );
        let ExecResult::Affected { count, .. } = run(
            &mut s,
            "INSERT INTO phpide_gate VALUES (1, 'ação\\ttab', 12.34, '2024-01-01 10:00:00.500', \
             '2024-02-29', true, ['a', 'b'], 18446744073709551615), \
             (2, NULL, 0, '2024-01-02 00:00:00', '2024-03-01', false, [], 1)",
        ) else {
            panic!("insert")
        };
        assert_eq!(count, 2);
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
            ["id", "name", "amount", "at", "day", "ok", "tags", "big"]
        );
        assert_eq!(total, Some(2));
        assert_eq!(rows[0][0], Value::Int(1));
        assert_eq!(rows[0][1], Value::Text("ação\ttab".into()));
        assert_eq!(rows[0][2], Value::Decimal("12.34".into()));
        assert_eq!(
            rows[0][3],
            Value::Timestamp("2024-01-01 10:00:00.500".into())
        );
        assert_eq!(rows[0][4], Value::Date("2024-02-29".into()));
        assert_eq!(rows[0][5], Value::Bool(true));
        assert_eq!(rows[0][6], Value::Json("[\"a\",\"b\"]".into()));
        assert_eq!(rows[0][7], Value::Decimal("18446744073709551615".into()));
        assert_eq!(rows[1][1], Value::Null);

        // The session keeps USE and SET, as a connection would.
        run(&mut s, "CREATE DATABASE IF NOT EXISTS phpide_other");
        run(&mut s, "USE phpide_other");
        let ExecResult::Rows { rows, .. } = run(&mut s, "SELECT currentDatabase()") else {
            panic!("database")
        };
        assert_eq!(rows[0][0], Value::Text("phpide_other".into()));
        run(&mut s, "USE phpide");
        run(&mut s, "DROP DATABASE phpide_other");

        // A statement with its own FORMAT shows its output as lines.
        let ExecResult::Rows { columns, rows, .. } = run(
            &mut s,
            "SELECT id, name FROM phpide_gate ORDER BY id FORMAT CSV",
        ) else {
            panic!("csv")
        };
        assert_eq!(columns, ["result"]);
        assert_eq!(rows[0][0], Value::Text("1,\"ação\ttab\"".into()));

        // Inserts from the data editor; no transactions or in-place edits.
        let insert = RowInsert {
            schema: Some("phpide".into()),
            table: "phpide_gate".into(),
            values: vec![
                ("id".into(), Value::Int(3)),
                ("name".into(), Value::Text("it's".into())),
                ("amount".into(), Value::Decimal("1.5".into())),
            ],
        };
        assert_eq!(s.insert_row(&insert).unwrap(), 1);
        // A document goes into a composite column as its value (L-37).
        let with_tags = RowInsert {
            schema: Some("phpide".into()),
            table: "phpide_gate".into(),
            values: vec![
                ("id".into(), Value::Int(9)),
                ("tags".into(), Value::Json("[\"x\",\"y\"]".into())),
            ],
        };
        assert_eq!(s.insert_row(&with_tags).unwrap(), 1);
        let ExecResult::Rows { rows, .. } =
            run(&mut s, "SELECT tags FROM phpide_gate WHERE id = 9")
        else {
            panic!("tags")
        };
        assert_eq!(rows[0][0], Value::Json("[\"x\",\"y\"]".into()));
        run(&mut s, "DELETE FROM phpide_gate WHERE id = 9");
        assert!(s.begin().is_err());
        assert!(!s.in_transaction());

        // Rows changed and deleted from the data editor (L-36): found by
        // their values, only when one row matches.
        let row3 = |name: &str| {
            vec![
                ("id".to_string(), Value::Int(3)),
                ("name".to_string(), Value::Text(name.into())),
            ]
        };
        let rename = |old: &str, new: &str| RowUpdate {
            schema: Some("phpide".into()),
            table: "phpide_gate".into(),
            key: row3(old),
            changes: vec![ColumnUpdate {
                column: "amount".into(),
                old: Value::Decimal("1.5".into()),
                new: Value::Decimal(new.into()),
            }],
        };
        assert_eq!(s.update_row(&rename("it's", "2.25")).unwrap(), 1);
        // Read again: what was there before is gone (a stale edit).
        assert_eq!(s.update_row(&rename("it's", "9")).unwrap(), 0);
        let ExecResult::Rows { rows, .. } = s
            .execute(
                "SELECT amount FROM phpide_gate WHERE id = 3",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!(rows[0][0].display(), "2.25");
        s.execute(
            "INSERT INTO phpide_gate (id, name, amount) VALUES (4, 'twin', 1), (4, 'twin', 1)",
            &QueryOptions::default(),
        )
        .unwrap();
        let twins = RowDelete {
            schema: Some("phpide".into()),
            table: "phpide_gate".into(),
            key: vec![
                ("id".into(), Value::Int(4)),
                ("name".into(), Value::Text("twin".into())),
            ],
        };
        let error = s.delete_row(&twins).unwrap_err();
        assert!(error.message.contains("2 rows"), "{error:?}");
        let gone = RowDelete {
            schema: Some("phpide".into()),
            table: "phpide_gate".into(),
            key: row3("it's"),
        };
        assert_eq!(s.delete_row(&gone).unwrap(), 1);
        let ExecResult::Rows { rows, .. } = s
            .execute(
                "SELECT count() FROM phpide_gate WHERE id = 3",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!(rows[0][0].display(), "0");
        s.execute(
            "DELETE FROM phpide_gate WHERE id = 4",
            &QueryOptions::default(),
        )
        .unwrap();

        // A result cut at max_rows; then cancel of a long query.
        let big = "SELECT number FROM system.numbers LIMIT 10000000";
        let ExecResult::Rows { rows, total, .. } = s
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
        let interrupt = s.cancellation_callback().unwrap();
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                s.execute(
                    "SELECT sleepEachRow(0.5) FROM numbers(60) SETTINGS max_block_size = 1",
                    &QueryOptions::default(),
                )
            });
            std::thread::sleep(Duration::from_millis(300));
            interrupt();
            worker.join().unwrap()
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        let ExecResult::Rows { rows, .. } = run(&mut s, "SELECT 1") else {
            panic!("after cancel")
        };
        assert_eq!(rows[0][0], Value::Int(1));
        let mut seen = 0;
        let handed = s
            .stream(big, 1000, &mut |_, chunk| {
                seen += chunk.len();
                seen < 3000
            })
            .unwrap();
        assert_eq!((seen, handed), (3000, 3000));
        let error = s
            .execute("SELECT * FROM phpide_nope", &QueryOptions::default())
            .unwrap_err();
        assert!(error.message.contains("UNKNOWN_TABLE"), "{error:?}");
        run(&mut s, "DROP TABLE phpide_gate");
    }

    /// A session the server let expire comes back with its USE and SET
    /// (L-37).
    #[test]
    fn an_expired_session_comes_back_as_it_was() {
        let Ok(url) = std::env::var("PHPIDE_TEST_CLICKHOUSE_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_CLICKHOUSE_URL missing; the session was not checked");
            return;
        };
        let mut s = open(&url).unwrap();
        let plain = QueryOptions::default();
        s.execute("CREATE DATABASE IF NOT EXISTS phpide_replay", &plain)
            .unwrap();
        s.execute("USE phpide_replay", &plain).unwrap();
        s.execute("SET max_threads = 3", &plain).unwrap();
        s.execute("SET max_threads = 2, max_block_size = 1234", &plain)
            .unwrap();
        assert_eq!(s.replay.len(), 3);
        // The server forgot the session.
        s.session_id = next_id("session");
        let ExecResult::Rows { rows, .. } = s
            .execute(
                "SELECT currentDatabase(), getSetting('max_threads'), getSetting('max_block_size')",
                &plain,
            )
            .unwrap()
        else {
            panic!("rows")
        };
        let row: Vec<String> = rows[0].iter().map(Value::display).collect();
        assert_eq!(row, ["phpide_replay", "2", "1234"]);
        s.execute("DROP DATABASE phpide_replay", &plain).unwrap();
    }
}
