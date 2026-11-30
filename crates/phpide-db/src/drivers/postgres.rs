use std::collections::BTreeMap;

use phpide_core::{Component, ErrorKind, IdeError};
use postgres::types::{IsNull, ToSql, Type};
use postgres::{Client, NoTls};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::tls::{TlsMode, TlsOptions};

use crate::contracts::*;
use crate::value::Value;

pub struct PostgresDriver;

pub struct PostgresSession {
    client: Client,
    cancel: postgres::CancelToken,
    /// The TLS connector of the session, reused to send cancel requests.
    tls: Option<MakeRustlsConnect>,
    in_tx: bool,
}

impl PostgresDriver {
    pub fn boxed() -> Box<dyn Driver> {
        Box::new(Self)
    }
}

/// The text of an error, for [`db_error`].
trait ErrorText {
    fn error_text(&self) -> String;
}

impl ErrorText for postgres::Error {
    /// The server's own message (with its DETAIL and HINT): since
    /// tokio-postgres 0.7.11 the error's `Display` is just "db error".
    /// Other errors: the chain of causes.
    fn error_text(&self) -> String {
        if let Some(db) = self.as_db_error() {
            let mut text = db.message().to_string();
            if let Some(detail) = db.detail() {
                text.push_str(&format!("\nDETAIL: {detail}"));
            }
            if let Some(hint) = db.hint() {
                text.push_str(&format!("\nHINT: {hint}"));
            }
            return text;
        }
        let mut text = self.to_string();
        let mut source = std::error::Error::source(self);
        while let Some(cause) = source {
            text.push_str(&format!(": {cause}"));
            source = cause.source();
        }
        text
    }
}

impl ErrorText for &str {
    fn error_text(&self) -> String {
        self.to_string()
    }
}

impl ErrorText for String {
    fn error_text(&self) -> String {
        self.clone()
    }
}

fn db_error(operation: &str, error: impl ErrorText) -> IdeError {
    let detail = error.error_text();
    let lower = detail.to_ascii_lowercase();
    let (kind, action) = if lower.contains("password")
        || lower.contains("authentication")
        || lower.contains("role")
    {
        (
            ErrorKind::PermissionDenied,
            "check the data source user and password",
        )
    } else if lower.contains("connection") || lower.contains("connect") || lower.contains("timeout")
    {
        (
            ErrorKind::Io,
            "check host, port and that PostgreSQL accepts connections",
        )
    } else {
        (ErrorKind::Other, "check the SQL and the connection")
    };
    IdeError::new(
        Component::Db,
        operation.to_string(),
        kind,
        format!("PostgreSQL failed in {operation}"),
        action,
    )
    .with_detail(detail)
}

/// Connects with the TLS options of the URL (see [`crate::tls`]); returns
/// the connector too, for cancel requests.
fn connect(url: &str) -> Result<(Client, Option<MakeRustlsConnect>), IdeError> {
    crate::tls::install_provider();
    let (url, tls) = TlsOptions::from_url(url)?;
    // rust-postgres only knows disable/prefer/require: certificate checks are
    // done by the rustls configuration.
    let sslmode = match tls.mode {
        TlsMode::Disable => "disable",
        TlsMode::Prefer => "prefer",
        TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => "require",
    };
    let separator = if url.contains('?') { '&' } else { '?' };
    let url = format!("{url}{separator}sslmode={sslmode}");
    let result = if tls.mode == TlsMode::Disable {
        Client::connect(&url, NoTls).map(|client| (client, None))
    } else {
        let connector = MakeRustlsConnect::new(tls.client_config()?);
        Client::connect(&url, connector.clone()).map(|client| (client, Some(connector)))
    };
    result.map_err(|error| {
        let mut detail = error.to_string();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            detail.push_str(&format!(": {cause}"));
            source = cause.source();
        }
        db_error("postgresql.connect", detail)
    })
}

fn send_cancel(token: &postgres::CancelToken, tls: &Option<MakeRustlsConnect>) {
    let _ = match tls {
        Some(connector) => token.cancel_query(connector.clone()),
        None => token.cancel_query(NoTls),
    };
}

impl Driver for PostgresDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::PostgreSql
    }

    fn test(&self, url: &str) -> Result<String, IdeError> {
        let (mut client, _) = connect(url)?;
        client
            .query_one("SELECT version()", &[])
            .map_err(|error| db_error("postgresql.test", error))?
            .get::<_, String>(0)
            .pipe(Ok)
    }

    fn connect(&self, url: &str) -> Result<Box<dyn DbSession>, IdeError> {
        let (mut client, tls) = connect(url)?;
        let cancel = client.cancel_token();
        client
            .simple_query("SELECT 1")
            .map_err(|error| db_error("postgresql.ping", error))?;
        Ok(Box::new(PostgresSession {
            client,
            cancel,
            tls,
            in_tx: false,
        }))
    }
}

trait Pipe: Sized {
    fn pipe<T>(self, map: impl FnOnce(Self) -> T) -> T {
        map(self)
    }
}
impl<T> Pipe for T {}

/// Binary NUMERIC decoder; checks [`encode_numeric`] in the tests (reads go
/// through the text format).
#[cfg(test)]
#[derive(Debug)]
struct PgNumeric(String);

#[cfg(test)]
impl postgres::types::FromSql<'_> for PgNumeric {
    fn from_sql(_ty: &Type, raw: &[u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        if raw.len() < 8 {
            return Err("NUMERIC too short".into());
        }
        let count = i16::from_be_bytes(raw[0..2].try_into()?) as isize;
        let weight = i16::from_be_bytes(raw[2..4].try_into()?) as isize;
        let sign = u16::from_be_bytes(raw[4..6].try_into()?);
        let scale = u16::from_be_bytes(raw[6..8].try_into()?) as usize;
        if sign == 0xC000 {
            return Ok(Self("NaN".into()));
        }
        if raw.len() != 8 + count as usize * 2 {
            return Err("NUMERIC with an invalid length".into());
        }
        let mut groups = Vec::new();
        for index in 0..count as usize {
            let at = 8 + index * 2;
            groups.push(i16::from_be_bytes(raw[at..at + 2].try_into()?) as u16);
        }
        let mut integer = String::new();
        if weight >= 0 {
            for position in (0..=weight).rev() {
                let group_index = weight - position;
                let value = groups.get(group_index as usize).copied().unwrap_or(0);
                if integer.is_empty() {
                    integer = value.to_string();
                } else {
                    integer.push_str(&format!("{value:04}"));
                }
            }
        } else {
            integer = "0".into();
        }
        let mut fraction = String::new();
        let lowest = weight - groups.len() as isize + 1;
        for position in (lowest..=-1).rev() {
            let group_index = weight - position;
            let value = if group_index >= 0 {
                groups.get(group_index as usize).copied().unwrap_or(0)
            } else {
                0
            };
            fraction.push_str(&format!("{value:04}"));
        }
        while fraction.len() < scale {
            fraction.push('0');
        }
        fraction.truncate(scale);
        let negative = sign == 0x4000;
        Ok(Self(if scale == 0 {
            format!("{}{}", if negative { "-" } else { "" }, integer)
        } else {
            format!(
                "{}{}.{}",
                if negative { "-" } else { "" },
                integer,
                fraction
            )
        }))
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::NUMERIC
    }
}

fn encode_numeric(text: &str) -> Result<Vec<u8>, String> {
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map(|value| (true, value))
        .unwrap_or((false, text));
    if unsigned.contains(['e', 'E']) {
        return Err("NUMERIC with an exponent cannot be sent yet".into());
    }
    let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.len() > u16::MAX as usize
    {
        return Err(format!("invalid NUMERIC: {text}"));
    }
    let combined = format!("{integer}{fraction}");
    let left_pad = (4 - integer.len() % 4) % 4;
    let right_pad = (4 - (left_pad + combined.len()) % 4) % 4;
    let padded = format!(
        "{}{}{}",
        "0".repeat(left_pad),
        combined,
        "0".repeat(right_pad)
    );
    let mut groups: Vec<u16> = padded
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap().parse().unwrap())
        .collect();
    let mut weight = ((integer.len() + left_pad) / 4) as i16 - 1;
    while groups.first() == Some(&0) {
        groups.remove(0);
        weight -= 1;
    }
    while groups.last() == Some(&0) {
        groups.pop();
    }
    let mut out = Vec::with_capacity(8 + groups.len() * 2);
    out.extend_from_slice(&(groups.len() as i16).to_be_bytes());
    out.extend_from_slice(&weight.to_be_bytes());
    out.extend_from_slice(&(if negative { 0x4000u16 } else { 0 }).to_be_bytes());
    out.extend_from_slice(&(fraction.len() as u16).to_be_bytes());
    for group in groups {
        out.extend_from_slice(&group.to_be_bytes());
    }
    Ok(out)
}

#[derive(Debug)]
enum PgBind {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Decimal(String),
    Json(String),
}

/// Parses the date/time texts PostgreSQL itself prints (and ISO 8601 with
/// `T`), with optional fractional seconds and, for `timestamptz`, an offset
/// such as `+00`, `-03` or `+05:30`. Values read from the server can be sent
/// back unchanged.
mod pg_time {
    use time::format_description::FormatItem;
    use time::macros::format_description;

    const DATE: &[FormatItem<'_>] = format_description!("[year]-[month]-[day]");
    const TIME: &[FormatItem<'_>] =
        format_description!("[hour]:[minute]:[second][optional [.[subsecond]]]");
    const DATETIME: &[FormatItem<'_>] = format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second][optional [.[subsecond]]]"
    );
    const DATETIME_TZ: &[FormatItem<'_>] = format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second][optional [.[subsecond]]][offset_hour sign:mandatory][optional [:[offset_minute]]]"
    );

    fn normalize(text: &str) -> String {
        text.trim().replacen('T', " ", 1)
    }

    pub fn date(text: &str) -> Result<time::Date, time::error::Parse> {
        time::Date::parse(text.trim(), DATE)
    }

    pub fn time(text: &str) -> Result<time::Time, time::error::Parse> {
        time::Time::parse(text.trim(), TIME)
    }

    pub fn timestamp(text: &str) -> Result<time::PrimitiveDateTime, time::error::Parse> {
        time::PrimitiveDateTime::parse(&normalize(text), DATETIME)
    }

    pub fn timestamptz(text: &str) -> Result<time::OffsetDateTime, String> {
        let text = normalize(text);
        let text = text
            .strip_suffix('Z')
            .map(|t| format!("{t}+00"))
            .unwrap_or(text);
        time::OffsetDateTime::parse(&text, DATETIME_TZ).map_err(|error| error.to_string())
    }
}

impl ToSql for PgBind {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut bytes::BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Bool(value) => value.to_sql(ty, out),
            Self::Int(value) => match *ty {
                Type::INT2 => (*value as i16).to_sql(ty, out),
                Type::INT4 => (*value as i32).to_sql(ty, out),
                Type::OID => u32::try_from(*value)?.to_sql(ty, out),
                _ => value.to_sql(ty, out),
            },
            Self::Float(value) => match *ty {
                Type::FLOAT4 => (*value as f32).to_sql(ty, out),
                _ => value.to_sql(ty, out),
            },
            Self::Text(value) => match *ty {
                Type::DATE => pg_time::date(value)?.to_sql(ty, out),
                Type::TIME => pg_time::time(value)?.to_sql(ty, out),
                Type::TIMESTAMP => pg_time::timestamp(value)?.to_sql(ty, out),
                Type::TIMESTAMPTZ => pg_time::timestamptz(value)?.to_sql(ty, out),
                Type::UUID => {
                    let uuid = uuid::Uuid::parse_str(value)?;
                    uuid.to_sql(ty, out)
                }
                // JSON typed as text (the value panel, a pasted cell).
                Type::JSONB | Type::JSON => Self::Json(value.clone()).to_sql(ty, out),
                _ => value.to_sql(ty, out),
            },
            Self::Bytes(value) => value.to_sql(ty, out),
            Self::Decimal(value) if *ty == Type::NUMERIC => {
                out.extend_from_slice(&encode_numeric(value)?);
                Ok(IsNull::No)
            }
            Self::Decimal(value) => value.to_sql(ty, out),
            // jsonb's binary format is a version byte (1) followed by the text.
            Self::Json(value) if *ty == Type::JSONB => {
                out.extend_from_slice(&[1]);
                out.extend_from_slice(value.as_bytes());
                Ok(IsNull::No)
            }
            Self::Json(value) if *ty == Type::JSON => {
                out.extend_from_slice(value.as_bytes());
                Ok(IsNull::No)
            }
            Self::Json(value) => value.to_sql(ty, out),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    postgres::types::to_sql_checked!();
}

fn bind(value: &Value) -> PgBind {
    match value {
        Value::Null => PgBind::Null,
        Value::Bool(value) => PgBind::Bool(*value),
        Value::Int(value) => PgBind::Int(*value),
        Value::Float(value) => PgBind::Float(*value),
        Value::Decimal(value) => PgBind::Decimal(value.clone()),
        Value::Text(value) => PgBind::Text(value.clone()),
        Value::Bytes(value) => PgBind::Bytes(value.clone()),
        Value::Date(value) | Value::Time(value) | Value::Timestamp(value) => {
            PgBind::Text(value.clone())
        }
        Value::Json(value) => PgBind::Json(value.clone()),
    }
}

/// Converts one value of a text-format result (what `psql` shows) using the
/// column type from the prepared statement. Types without a dedicated
/// [`Value`] variant (arrays, intervals, network addresses, enums, ranges,
/// geometric types…) stay as the server's text, so no column type can make a
/// query fail.
fn text_value(ty: &Type, text: &str) -> Value {
    let fallback = || Value::Text(text.to_string());
    match *ty {
        Type::BOOL => match text {
            "t" => Value::Bool(true),
            "f" => Value::Bool(false),
            _ => fallback(),
        },
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => {
            text.parse().map(Value::Int).unwrap_or_else(|_| fallback())
        }
        Type::FLOAT4 | Type::FLOAT8 => text
            .parse()
            .map(Value::Float)
            .unwrap_or_else(|_| fallback()),
        Type::NUMERIC => Value::Decimal(text.to_string()),
        Type::BYTEA => decode_bytea(text)
            .map(Value::Bytes)
            .unwrap_or_else(fallback),
        Type::DATE => Value::Date(text.to_string()),
        Type::TIME | Type::TIMETZ => Value::Time(text.to_string()),
        Type::TIMESTAMP | Type::TIMESTAMPTZ => Value::Timestamp(text.to_string()),
        Type::JSON | Type::JSONB => Value::Json(text.to_string()),
        _ => fallback(),
    }
}

/// Decodes `bytea` in the hex output format (`\x…`, the default since 9.0).
fn decode_bytea(text: &str) -> Option<Vec<u8>> {
    let hex = text.strip_prefix("\\x")?;
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect()
}

const DIALECT: phpide_sql::Dialect = phpide_sql::Dialect::PostgreSql;

/// Statements whose results are rows.
fn read_statement(sql: &str) -> bool {
    use phpide_sql::analysis::{first_keyword, has_top_level_word};
    matches!(
        first_keyword(sql, DIALECT).as_deref(),
        Some("select" | "with" | "show" | "explain" | "values" | "table" | "fetch")
    ) || has_top_level_word(sql, DIALECT, "returning")
}

/// Queries a cursor can hold, so their rows are fetched up to a cap.
fn cursor_statement(sql: &str) -> bool {
    use phpide_sql::analysis::{first_keyword, is_read_only};
    matches!(
        first_keyword(sql, DIALECT).as_deref(),
        Some("select" | "with" | "values" | "table")
    ) && is_read_only(sql, DIALECT)
}

/// Rows of a simple query, in text format, typed by the prepared columns.
fn text_rows(
    messages: Vec<postgres::SimpleQueryMessage>,
    types: &[Type],
) -> Result<Vec<Vec<Value>>, IdeError> {
    let mut values = Vec::new();
    for message in messages {
        let postgres::SimpleQueryMessage::Row(row) = message else {
            continue;
        };
        values.push(
            types
                .iter()
                .enumerate()
                .map(|(index, ty)| match row.try_get(index) {
                    Ok(Some(text)) => Ok(text_value(ty, text)),
                    Ok(None) => Ok(Value::Null),
                    Err(error) => Err(db_error("postgresql.value", error)),
                })
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    Ok(values)
}

/// Rows fetched under a cap, and whether they are all of them.
type CappedRows = (Vec<Vec<Value>>, bool);

impl PostgresSession {
    /// The first `max` rows through a cursor, so a large result is never
    /// read whole; `(rows, complete)`. `None` when no cursor can hold the
    /// statement (nothing ran).
    fn fetch_capped(
        &mut self,
        sql: &str,
        max: u64,
        types: &[Type],
    ) -> Result<Option<CappedRows>, IdeError> {
        // A transaction of its own, or a savepoint in the user's.
        let own = !self.in_tx;
        let (open, undo, close) = if own {
            ("BEGIN", "ROLLBACK", "CLOSE phpide_cursor; COMMIT")
        } else {
            (
                "SAVEPOINT phpide_fetch",
                "ROLLBACK TO SAVEPOINT phpide_fetch; RELEASE SAVEPOINT phpide_fetch",
                "CLOSE phpide_cursor; RELEASE SAVEPOINT phpide_fetch",
            )
        };
        self.client
            .batch_execute(open)
            .map_err(|error| db_error("postgresql.cursor", error))?;
        let body = sql.trim_end().trim_end_matches(';');
        let declare = format!("DECLARE phpide_cursor NO SCROLL CURSOR FOR {body}");
        if self.client.batch_execute(&declare).is_err() {
            let _ = self.client.batch_execute(undo);
            return Ok(None);
        }
        let messages = match self
            .client
            .simple_query(&format!("FETCH FORWARD {} FROM phpide_cursor", max + 1))
        {
            Ok(messages) => messages,
            Err(error) => {
                let _ = self.client.batch_execute(undo);
                return Err(db_error("postgresql.query", error));
            }
        };
        self.client
            .batch_execute(close)
            .map_err(|error| db_error("postgresql.cursor", error))?;
        let mut rows = text_rows(messages, types)?;
        let complete = rows.len() as u64 <= max;
        rows.truncate(max as usize);
        Ok(Some((rows, complete)))
    }

    /// Rows through a cursor, `batch` at a time ([`DbSession::stream`]), in
    /// a transaction of its own or a savepoint in the user's.
    fn stream_rows(
        &mut self,
        sql: &str,
        batch: usize,
        sink: &mut RowSink<'_>,
    ) -> Result<u64, IdeError> {
        let batch = batch.max(1);
        let statement = self
            .client
            .prepare(sql)
            .map_err(|error| db_error("postgresql.prepare", error))?;
        let columns = statement
            .columns()
            .iter()
            .map(|column| column.name().to_string())
            .collect::<Vec<_>>();
        let types = statement
            .columns()
            .iter()
            .map(|column| column.type_().clone())
            .collect::<Vec<_>>();
        if columns.is_empty() {
            return Err(not_a_query());
        }
        if !cursor_statement(sql) {
            // `INSERT … RETURNING` and the like: no cursor holds them.
            let messages = self
                .client
                .simple_query(sql)
                .map_err(|error| db_error("postgresql.query", error))?;
            let rows = text_rows(messages, &types)?;
            let handed = rows.len() as u64;
            sink(&columns, rows);
            return Ok(handed);
        }
        let (open, undo, close) = if self.in_tx {
            (
                "SAVEPOINT phpide_stream",
                "ROLLBACK TO SAVEPOINT phpide_stream; RELEASE SAVEPOINT phpide_stream",
                "CLOSE phpide_stream; RELEASE SAVEPOINT phpide_stream",
            )
        } else {
            ("BEGIN", "ROLLBACK", "CLOSE phpide_stream; COMMIT")
        };
        self.client
            .batch_execute(open)
            .map_err(|error| db_error("postgresql.cursor", error))?;
        let body = sql.trim_end().trim_end_matches(';');
        if let Err(error) = self.client.batch_execute(&format!(
            "DECLARE phpide_stream NO SCROLL CURSOR FOR {body}"
        )) {
            let _ = self.client.batch_execute(undo);
            return Err(db_error("postgresql.cursor", error));
        }
        let fetch = format!("FETCH FORWARD {batch} FROM phpide_stream");
        let mut handed = 0u64;
        let mut first = true;
        let outcome = loop {
            let rows = match self.client.simple_query(&fetch) {
                Ok(messages) => match text_rows(messages, &types) {
                    Ok(rows) => rows,
                    Err(error) => break Err(error),
                },
                Err(error) => break Err(db_error("postgresql.query", error)),
            };
            let count = rows.len();
            if count == 0 && !first {
                break Ok(());
            }
            first = false;
            handed += count as u64;
            if !sink(&columns, rows) || count < batch {
                break Ok(());
            }
        };
        match outcome {
            Ok(()) => {
                self.client
                    .batch_execute(close)
                    .map_err(|error| db_error("postgresql.cursor", error))?;
                Ok(handed)
            }
            Err(error) => {
                let _ = self.client.batch_execute(undo);
                Err(error)
            }
        }
    }

    fn execute_affected(&mut self, sql: &str) -> Result<ExecResult, IdeError> {
        let affected = self
            .client
            .execute(sql, &[])
            .map_err(|error| db_error("postgresql.execute", error))?;
        Ok(ExecResult::Affected {
            count: affected,
            message: "ok".into(),
        })
    }

    fn run(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        if !read_statement(sql) {
            return self.execute_affected(sql);
        }
        let statement = self
            .client
            .prepare(sql)
            .map_err(|error| db_error("postgresql.prepare", error))?;
        let columns = statement
            .columns()
            .iter()
            .map(|column| column.name().to_string())
            .collect::<Vec<_>>();
        let types = statement
            .columns()
            .iter()
            .map(|column| column.type_().clone())
            .collect::<Vec<_>>();
        if columns.is_empty() {
            // `WITH … DELETE` without RETURNING.
            return self.execute_affected(sql);
        }
        if let Some(max) = opts.max_rows.filter(|_| cursor_statement(sql)) {
            if let Some((rows, complete)) = self.fetch_capped(sql, max, &types)? {
                let total = complete.then_some(rows.len() as u64);
                return Ok(ExecResult::Rows {
                    columns,
                    rows,
                    total,
                });
            }
        }
        // The prepared statement gives names and types; the rows come in
        // text format, which every PostgreSQL type has. (Binary decoding
        // needs a Rust type per column and failed the whole query on
        // json, arrays, intervals and the like.)
        let messages = self
            .client
            .simple_query(sql)
            .map_err(|error| db_error("postgresql.query", error))?;
        let mut rows = text_rows(messages, &types)?;
        let mut complete = true;
        if let Some(max) = opts.max_rows {
            complete = rows.len() as u64 <= max;
            rows.truncate(max as usize);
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
    }
}

impl DbSession for PostgresSession {
    fn kind(&self) -> DriverKind {
        DriverKind::PostgreSql
    }

    fn schema(&mut self) -> Result<SchemaMeta, IdeError> {
        let sql = r#"
            SELECT c.table_name, t.table_type, c.column_name, c.data_type, c.is_nullable,
                   EXISTS (
                       SELECT 1 FROM information_schema.table_constraints tc
                       JOIN information_schema.key_column_usage kcu
                         ON tc.constraint_name = kcu.constraint_name
                        AND tc.table_schema = kcu.table_schema
                        AND tc.table_name = kcu.table_name
                       WHERE tc.constraint_type = 'PRIMARY KEY'
                         AND tc.table_schema = c.table_schema
                         AND tc.table_name = c.table_name
                         AND kcu.column_name = c.column_name
                   ) AS primary_key
            FROM information_schema.columns c
            JOIN information_schema.tables t
              ON t.table_schema = c.table_schema AND t.table_name = c.table_name
            WHERE c.table_schema = current_schema()
            ORDER BY c.table_name, c.ordinal_position
        "#;
        let rows = self
            .client
            .query(sql, &[])
            .map_err(|error| db_error("postgresql.schema", error))?;
        let mut tables: BTreeMap<String, TableMeta> = BTreeMap::new();
        for row in rows {
            let table: String = row.get(0);
            let kind: String = row.get(1);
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
                name: row.get(2),
                type_name: row.get(3),
                nullable: row.get::<_, String>(4) == "YES",
                primary_key: row.get(5),
            });
        }
        Ok(SchemaMeta {
            tables: tables.into_values().collect(),
            partial_errors: Vec::new(),
        })
    }

    fn execute(&mut self, sql: &str, opts: &QueryOptions) -> Result<ExecResult, IdeError> {
        let result = self.run(sql, opts);
        if result.is_ok() {
            if let Some(open) = phpide_sql::analysis::transaction_effect(sql, DIALECT) {
                self.in_tx = open;
            }
        }
        result
    }

    fn cancel(&self) {
        send_cancel(&self.cancel, &self.tls);
    }

    fn cancellation_callback(&self) -> Option<std::sync::Arc<dyn Fn() + Send + Sync>> {
        let token = self.cancel.clone();
        let tls = self.tls.clone();
        Some(std::sync::Arc::new(move || {
            let token = token.clone();
            let tls = tls.clone();
            std::thread::spawn(move || send_cancel(&token, &tls));
        }))
    }

    fn in_transaction(&self) -> bool {
        self.in_tx
    }

    fn begin(&mut self) -> Result<(), IdeError> {
        self.client
            .batch_execute("BEGIN")
            .map_err(|error| db_error("postgresql.begin", error))?;
        self.in_tx = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), IdeError> {
        self.client
            .batch_execute("COMMIT")
            .map_err(|error| db_error("postgresql.commit", error))?;
        self.in_tx = false;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), IdeError> {
        self.client
            .batch_execute("ROLLBACK")
            .map_err(|error| db_error("postgresql.rollback", error))?;
        self.in_tx = false;
        Ok(())
    }

    fn update_row(&mut self, update: &RowUpdate) -> Result<u64, IdeError> {
        if update.key.is_empty() || update.changes.is_empty() {
            return Err(db_error(
                "postgresql.update",
                "a key and at least one change are required",
            ));
        }
        let quote = |name: &str| crate::grid::quote_ident(DriverKind::PostgreSql, name);
        let table = crate::grid::qualified(
            DriverKind::PostgreSql,
            update.schema.as_deref(),
            &update.table,
        );
        // SET: one parameter per changed column.
        let mut params: Vec<PgBind> = update
            .changes
            .iter()
            .map(|change| bind(&change.new))
            .collect();
        let sets = update
            .changes
            .iter()
            .map(|change| quote(&change.column))
            .collect::<Vec<_>>();
        // WHERE: key columns, then the old value of each changed column
        // (optimistic concurrency).
        let olds = update
            .key
            .iter()
            .map(|(column, value)| (column.as_str(), value))
            .chain(
                update
                    .changes
                    .iter()
                    .map(|change| (change.column.as_str(), &change.old)),
            );
        let conditions = key_conditions(olds, &mut params);
        self.execute_cast("postgresql.update", params, |placeholder| {
            let sets = sets
                .iter()
                .enumerate()
                .map(|(index, column)| format!("{column} = {}", placeholder(index + 1)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "UPDATE {table} SET {sets} WHERE {}",
                render_conditions(&conditions, placeholder)
            )
        })
    }

    fn insert_row(&mut self, insert: &RowInsert) -> Result<u64, IdeError> {
        let table = crate::grid::qualified(
            DriverKind::PostgreSql,
            insert.schema.as_deref(),
            &insert.table,
        );
        if insert.values.is_empty() {
            return self
                .client
                .execute(&format!("INSERT INTO {table} DEFAULT VALUES"), &[])
                .map_err(|error| db_error("postgresql.insert", error));
        }
        let columns = insert
            .values
            .iter()
            .map(|(column, _)| crate::grid::quote_ident(DriverKind::PostgreSql, column))
            .collect::<Vec<_>>()
            .join(", ");
        let params = insert.values.iter().map(|(_, value)| bind(value)).collect();
        let count = insert.values.len();
        self.execute_cast("postgresql.insert", params, |placeholder| {
            let marks = (1..=count).map(placeholder).collect::<Vec<_>>().join(", ");
            format!("INSERT INTO {table} ({columns}) VALUES ({marks})")
        })
    }

    fn stream(&mut self, sql: &str, batch: usize, sink: &mut RowSink<'_>) -> Result<u64, IdeError> {
        self.stream_rows(sql, batch, sink)
    }

    fn delete_row(&mut self, delete: &RowDelete) -> Result<u64, IdeError> {
        if delete.key.is_empty() {
            return Err(db_error(
                "postgresql.delete",
                "a delete needs the row's key",
            ));
        }
        let table = crate::grid::qualified(
            DriverKind::PostgreSql,
            delete.schema.as_deref(),
            &delete.table,
        );
        let mut params = Vec::new();
        let conditions = key_conditions(
            delete
                .key
                .iter()
                .map(|(column, value)| (column.as_str(), value)),
            &mut params,
        );
        self.execute_cast("postgresql.delete", params, |placeholder| {
            format!(
                "DELETE FROM {table} WHERE {}",
                render_conditions(&conditions, placeholder)
            )
        })
    }
}

/// Types that [`PgBind::Text`]/[`PgBind::Json`] can encode directly.
impl PostgresSession {
    /// Runs the statement `render` writes with `params`. The server is asked
    /// the type of each parameter first: a text value going into a column
    /// whose binary format is not text (arrays, intervals, enums, inet…) is
    /// converted by the server instead, as `$n::text::type`.
    fn execute_cast(
        &mut self,
        operation: &str,
        params: Vec<PgBind>,
        render: impl Fn(&dyn Fn(usize) -> String) -> String,
    ) -> Result<u64, IdeError> {
        let with = |casts: &[Option<String>]| {
            render(&|index: usize| match &casts[index - 1] {
                Some(ty) => format!("${index}::text::{ty}"),
                None => format!("${index}"),
            })
        };
        let mut casts = vec![None; params.len()];
        let statement = self
            .client
            .prepare(&with(&casts))
            .map_err(|error| db_error(operation, error))?;
        let quote = |name: &str| crate::grid::quote_ident(DriverKind::PostgreSql, name);
        for (index, (param, ty)) in params.iter().zip(statement.params()).enumerate() {
            if matches!(param, PgBind::Text(_) | PgBind::Json(_)) && !binds_text(ty) {
                casts[index] = Some(format!("{}.{}", quote(ty.schema()), quote(ty.name())));
            }
        }
        let sql = with(&casts);
        let refs = params
            .iter()
            .map(|param| param as &(dyn ToSql + Sync))
            .collect::<Vec<_>>();
        self.client
            .execute(&sql, &refs)
            .map_err(|error| db_error(operation, error))
    }
}

/// Conditions for key columns and old values. Text and JSON values are the
/// server's own text output, so they are compared as text: that also works
/// for types without an `=` operator (json, point, xml).
fn key_conditions<'a>(
    values: impl Iterator<Item = (&'a str, &'a Value)>,
    params: &mut Vec<PgBind>,
) -> Vec<(String, Option<usize>)> {
    let quote = |name: &str| crate::grid::quote_ident(DriverKind::PostgreSql, name);
    values
        .map(|(column, value)| {
            let quoted = quote(column);
            match value {
                Value::Null => (format!("{quoted} IS NULL"), None),
                Value::Text(text) | Value::Json(text) => {
                    params.push(PgBind::Text(text.clone()));
                    (format!("{quoted}::text ="), Some(params.len()))
                }
                other => {
                    params.push(bind(other));
                    (format!("{quoted} ="), Some(params.len()))
                }
            }
        })
        .collect()
}

fn render_conditions(
    conditions: &[(String, Option<usize>)],
    placeholder: &dyn Fn(usize) -> String,
) -> String {
    conditions
        .iter()
        .map(|(condition, param)| match param {
            Some(index) => format!("{condition} {}", placeholder(*index)),
            None => condition.clone(),
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn binds_text(ty: &Type) -> bool {
    matches!(
        *ty,
        Type::TEXT
            | Type::VARCHAR
            | Type::BPCHAR
            | Type::NAME
            | Type::UNKNOWN
            | Type::JSON
            | Type::JSONB
            | Type::DATE
            | Type::TIME
            | Type::TIMESTAMP
            | Type::TIMESTAMPTZ
            | Type::UUID
    ) || matches!(ty.name(), "citext" | "ltree" | "lquery" | "ltxtquery")
}

#[cfg(test)]
mod tests {
    use super::*;
    use postgres::types::FromSql;

    #[test]
    fn text_values_follow_the_column_type() {
        assert_eq!(text_value(&Type::BOOL, "t"), Value::Bool(true));
        assert_eq!(text_value(&Type::INT8, "-42"), Value::Int(-42));
        assert_eq!(text_value(&Type::FLOAT8, "NaN").display(), "NaN");
        assert_eq!(
            text_value(&Type::NUMERIC, "12.3400"),
            Value::Decimal("12.3400".into())
        );
        assert_eq!(
            text_value(&Type::BYTEA, "\\xcafe"),
            Value::Bytes(vec![0xCA, 0xFE])
        );
        assert_eq!(
            text_value(&Type::JSONB, "{\"a\": 1}"),
            Value::Json("{\"a\": 1}".into())
        );
        assert_eq!(
            text_value(&Type::INT4_ARRAY, "{1,2}"),
            Value::Text("{1,2}".into())
        );
        assert_eq!(decode_bytea("\\xabc"), None, "odd length");
    }

    #[test]
    fn server_time_texts_parse_back() {
        assert!(pg_time::date("2024-02-29").is_ok());
        assert!(pg_time::time("10:20:30.123456").is_ok());
        assert!(pg_time::timestamp("2024-01-01 10:00:00").is_ok());
        assert!(pg_time::timestamp("2024-01-01T10:00:00.5").is_ok());
        for text in [
            "2024-01-01 10:00:00+00",
            "2024-01-01 10:00:00.123-03",
            "2024-01-01 10:00:00+05:30",
            "2024-01-01T10:00:00Z",
        ] {
            assert!(pg_time::timestamptz(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn numeric_binary_roundtrip_preserves_decimal() {
        for value in [
            "0",
            "12.34",
            "-0.0012",
            "12345678901234567890.123",
            "10000",
            "0.0001",
        ] {
            let encoded = encode_numeric(value).unwrap();
            let decoded = PgNumeric::from_sql(&Type::NUMERIC, &encoded).unwrap().0;
            let expected = value.trim_start_matches('+');
            assert_eq!(
                decoded.parse::<f64>().unwrap(),
                expected.parse::<f64>().unwrap()
            );
            if value.contains('.') {
                assert_eq!(
                    decoded.split('.').nth(1).unwrap().len(),
                    value.split('.').nth(1).unwrap().len()
                );
            }
        }
    }

    #[test]
    fn refused_connection_is_an_error_not_support_claim() {
        let driver = PostgresDriver;
        assert!(driver.test("postgresql://u@127.0.0.1:1/db").is_err());
    }

    #[test]
    fn real_postgres_contract_when_fixture_is_configured() {
        let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; real driver not checked");
            return;
        };
        let driver = PostgresDriver;
        let invalid = url.replace("gate@", "wrong:bad@");
        let invalid_error = driver.test(&invalid).unwrap_err();
        assert_eq!(
            invalid_error.kind,
            ErrorKind::PermissionDenied,
            "{invalid_error:?}"
        );
        assert!(driver.test(&url).unwrap().contains("PostgreSQL"));
        let mut a = driver.connect(&url).unwrap();
        a.execute("DROP TABLE IF EXISTS phpide_gate", &QueryOptions::default())
            .unwrap();
        a.execute(
            "CREATE TABLE phpide_gate (id INTEGER PRIMARY KEY, name TEXT, amount NUMERIC)",
            &QueryOptions::default(),
        )
        .unwrap();
        a.execute(
            "INSERT INTO phpide_gate VALUES (1, 'ana', 12.34), (2, NULL, NULL)",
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
            .map(|id| format!("({id}, 'user{id}', {id}.25)"))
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
        let decimal_update = RowUpdate {
            schema: None,
            table: "phpide_gate".into(),
            key: vec![("id".into(), Value::Int(1))],
            changes: vec![ColumnUpdate {
                column: "amount".into(),
                old: Value::Decimal("12.34".into()),
                new: Value::Decimal("999999999999.1250".into()),
            }],
        };
        assert_eq!(b.update_row(&decimal_update).unwrap(), 1);
        let ExecResult::Rows { rows, .. } = b
            .execute(
                "SELECT amount FROM phpide_gate WHERE id = 1",
                &QueryOptions::default(),
            )
            .unwrap()
        else {
            panic!("rows")
        };
        assert_eq!(rows[0][0], Value::Decimal("999999999999.1250".into()));
        assert_eq!(a.update_row(&update("ana", "carla")).unwrap(), 0);
        b.begin().unwrap();
        b.execute(
            "UPDATE phpide_gate SET name = 'rollback' WHERE id = 1",
            &QueryOptions::default(),
        )
        .unwrap();
        b.rollback().unwrap();
        let interrupt = b.cancellation_callback().unwrap();
        let query = "SELECT pg_sleep(30)";
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| b.execute(query, &QueryOptions::default()));
            std::thread::sleep(std::time::Duration::from_millis(100));
            interrupt();
            worker.join().unwrap()
        });
        assert!(result.is_err());
        assert!(b.execute("SELECT 1", &QueryOptions::default()).is_ok());
        b.begin().unwrap();
        b.execute(
            "CREATE TABLE phpide_ddl_gate (id INTEGER)",
            &QueryOptions::default(),
        )
        .unwrap();
        b.rollback().unwrap();
        assert!(!b
            .schema()
            .unwrap()
            .tables
            .iter()
            .any(|table| table.name == "phpide_ddl_gate"));
        b.execute("DROP TABLE phpide_gate", &QueryOptions::default())
            .unwrap();
    }

    #[test]
    fn real_postgres_reads_and_edits_every_type_when_fixture_is_configured() {
        let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
            eprintln!("BLOCKED: PHPIDE_TEST_POSTGRES_URL missing; real driver not checked");
            return;
        };
        let mut s = PostgresDriver.connect(&url).unwrap();
        let run = |s: &mut Box<dyn DbSession>, sql: &str| {
            s.execute(sql, &QueryOptions::default())
                .unwrap_or_else(|error| panic!("{sql}: {error:?}"))
        };
        run(&mut s, "DROP TABLE IF EXISTS phpide_types");
        run(&mut s, "DROP TYPE IF EXISTS phpide_mood");
        run(&mut s, "CREATE TYPE phpide_mood AS ENUM ('ok', 'sad')");
        run(
            &mut s,
            "CREATE TABLE phpide_types (id INTEGER PRIMARY KEY, doc JSON, docb JSONB, \
             tags TEXT[], ids INT[], span INTERVAL, addr INET, mood phpide_mood, \
             uid UUID, at TIMESTAMPTZ, local TIMESTAMP, day DATE, price MONEY, \
             flags BIT(4), place POINT, xmldoc XML, ok BOOLEAN, raw BYTEA)",
        );
        run(
            &mut s,
            "INSERT INTO phpide_types VALUES (1, '{\"a\": 1}', '{\"b\": [1, 2]}', \
             '{x,y}', '{1,2,3}', '1 day 02:00', '10.0.0.1/8', 'ok', \
             'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', '2024-01-01 10:00:00.5+00', \
             '2024-01-01 10:00:00', '2024-02-29', 12.5, B'1010', '(1,2)', '<a/>', true, '\\xcafe'), \
             (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
        );
        let ExecResult::Rows { columns, rows, .. } =
            run(&mut s, "SELECT * FROM phpide_types ORDER BY id")
        else {
            panic!("rows")
        };
        assert_eq!(columns.len(), 18);
        let row = &rows[0];
        assert_eq!(row[1], Value::Json("{\"a\": 1}".into()));
        assert_eq!(row[2], Value::Json("{\"b\": [1, 2]}".into()));
        assert_eq!(row[3], Value::Text("{x,y}".into()));
        assert_eq!(row[4], Value::Text("{1,2,3}".into()));
        assert_eq!(row[5], Value::Text("1 day 02:00:00".into()));
        assert_eq!(row[6], Value::Text("10.0.0.1/8".into()));
        assert_eq!(row[7], Value::Text("ok".into()));
        assert_eq!(
            row[8],
            Value::Text("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11".into())
        );
        assert!(matches!(row[9], Value::Timestamp(_)), "{:?}", row[9]);
        assert_eq!(row[10], Value::Timestamp("2024-01-01 10:00:00".into()));
        assert_eq!(row[11], Value::Date("2024-02-29".into()));
        assert_eq!(row[16], Value::Bool(true));
        assert_eq!(row[17], Value::Bytes(vec![0xCA, 0xFE]));
        assert!(rows[1][1..].iter().all(Value::is_null), "{:?}", rows[1]);

        // Values read back from the server go back unchanged in an edit.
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
        let at = row[9].clone();
        let Value::Timestamp(at_text) = &at else {
            unreachable!()
        };
        let later = Value::Timestamp(at_text.replace("10:00:00", "11:00:00"));
        assert_eq!(s.update_row(&edit("at", at, later)).unwrap(), 1);
        assert_eq!(
            s.update_row(&edit(
                "local",
                row[10].clone(),
                Value::Timestamp("2024-01-02T08:30:00".into())
            ))
            .unwrap(),
            1
        );
        assert_eq!(
            s.update_row(&edit(
                "docb",
                row[2].clone(),
                Value::Json("{\"b\": [3]}".into())
            ))
            .unwrap(),
            1
        );
        // Types the server converts from text, and types without `=`.
        for (index, column, new) in [
            (1, "doc", Value::Json("{\"a\": 2}".into())),
            (3, "tags", Value::Text("{z}".into())),
            (5, "span", Value::Text("3 hours".into())),
            (7, "mood", Value::Text("sad".into())),
            (14, "place", Value::Text("(3,4)".into())),
            (15, "xmldoc", Value::Text("<b/>".into())),
        ] {
            assert_eq!(
                s.update_row(&edit(column, row[index].clone(), new))
                    .unwrap(),
                1,
                "{column}"
            );
        }
        // The old value is still checked: a stale one changes nothing.
        assert_eq!(
            s.update_row(&edit(
                "tags",
                Value::Text("{x,y}".into()),
                Value::Text("{w}".into())
            ))
            .unwrap(),
            0
        );
        let ExecResult::Rows { rows, .. } = run(
            &mut s,
            "SELECT at, local, docb, doc, tags, span, mood, place, xmldoc \
             FROM phpide_types WHERE id = 1",
        ) else {
            panic!("rows")
        };
        assert!(
            rows[0][0].display().contains("11:00:00"),
            "{:?}",
            rows[0][0]
        );
        assert_eq!(rows[0][1], Value::Timestamp("2024-01-02 08:30:00".into()));
        assert_eq!(rows[0][2], Value::Json("{\"b\": [3]}".into()));
        assert_eq!(rows[0][3], Value::Json("{\"a\": 2}".into()));
        assert_eq!(rows[0][4], Value::Text("{z}".into()));
        assert_eq!(rows[0][5], Value::Text("03:00:00".into()));
        assert_eq!(rows[0][6], Value::Text("sad".into()));
        assert_eq!(rows[0][7], Value::Text("(3,4)".into()));
        assert_eq!(rows[0][8], Value::Text("<b/>".into()));
        run(&mut s, "DROP TABLE phpide_types");
        run(&mut s, "DROP TYPE phpide_mood");
    }
}
