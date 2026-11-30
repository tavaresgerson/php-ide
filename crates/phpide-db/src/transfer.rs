//! Exporting and importing data (Phase 18).
//!
//! Exports stream a query's rows ([`DbSession::stream`]) through a
//! [`RowWriter`] into a file — written beside it and renamed when complete,
//! so a cancelled or failed export leaves nothing half written — or into
//! memory for the clipboard, up to [`CLIPBOARD_LIMIT`].
//!
//! Imports read CSV, TSV or JSON into [`ImportData`], infer a type for each
//! column and insert in batches inside one transaction. A failing batch is
//! retried row by row under savepoints, so the bad row is named: it either
//! stops the import (everything rolled back, a table created for it dropped
//! again) or is skipped and reported.

use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use phpide_core::{Component, ErrorKind, IdeError};

use crate::contracts::{DbSession, DriverKind, QueryOptions, Savepoint};
use crate::formats::{Format, RowWriter, SqlTarget, TextOptions};
use crate::grid::{qualified, quote_ident, sql_literal};
use crate::value::Value;

/// Rows read from the server per batch.
pub const EXPORT_BATCH: usize = 2000;
/// The most an export to the clipboard holds.
pub const CLIPBOARD_LIMIT: usize = 64 * 1024 * 1024;
/// Rows per `INSERT` of an import (fewer when the statement grows large).
pub const IMPORT_BATCH: usize = 500;
/// The largest `INSERT` an import sends.
const STATEMENT_LIMIT: usize = 4 * 1024 * 1024;

fn transfer_error(operation: &str, message: impl Into<String>, hint: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::InvalidInput,
        message,
        hint,
    )
}

fn io_error(operation: &str, error: io::Error) -> IdeError {
    IdeError::new(
        Component::Db,
        operation.to_string(),
        ErrorKind::Io,
        error.to_string(),
        "check the file, the folder and the free space",
    )
}

/// The server's words for an error (its detail, else the message).
pub fn error_text(error: &IdeError) -> String {
    error
        .detail
        .as_deref()
        .filter(|detail| !detail.trim().is_empty())
        .unwrap_or(&error.message)
        .trim()
        .to_string()
}

// ---------------------------------------------------------------------------
// Export

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportReport {
    pub rows: u64,
    pub cancelled: bool,
}

/// Streams the rows of `sql` through `writer`. `progress` gets the rows
/// written after each batch and stops the export when it returns false.
pub fn export_rows<W: Write>(
    session: &mut dyn DbSession,
    sql: &str,
    mut writer: RowWriter<W>,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(W, ExportReport), IdeError> {
    let mut started = false;
    let mut failure: Option<io::Error> = None;
    let mut cancelled = false;
    session.stream(sql, EXPORT_BATCH, &mut |columns, rows| {
        if !started {
            if let Err(error) = writer.begin(columns) {
                failure = Some(error);
                return false;
            }
            started = true;
        }
        for row in &rows {
            if let Err(error) = writer.row(row) {
                failure = Some(error);
                return false;
            }
        }
        if !progress(writer.rows()) {
            cancelled = true;
            return false;
        }
        true
    })?;
    if let Some(error) = failure {
        return Err(io_error("export.write", error));
    }
    if !started {
        writer
            .begin(&[])
            .map_err(|error| io_error("export.write", error))?;
    }
    let rows = writer.rows();
    let out = writer
        .finish()
        .map_err(|error| io_error("export.write", error))?;
    Ok((out, ExportReport { rows, cancelled }))
}

/// The file an export writes before it is complete: hidden, beside `path`.
pub fn partial_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export".into());
    path.with_file_name(format!(".{name}.part"))
}

/// Exports the rows of `sql` to `path` (replaced only when the export is
/// complete).
pub fn export_to_file(
    session: &mut dyn DbSession,
    sql: &str,
    path: &Path,
    format: Format,
    options: TextOptions,
    target: Option<SqlTarget>,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<ExportReport, IdeError> {
    let part = partial_path(path);
    let file = std::fs::File::create(&part).map_err(|error| io_error("export.create", error))?;
    let writer = RowWriter::new(io::BufWriter::new(file), format, options, target);
    match export_rows(session, sql, writer, progress) {
        Ok((out, report)) if !report.cancelled => {
            let finished = out
                .into_inner()
                .map_err(|error| io_error("export.write", error.into_error()))
                .and_then(|file| {
                    file.sync_all()
                        .map_err(|error| io_error("export.write", error))
                })
                .and_then(|()| {
                    std::fs::rename(&part, path).map_err(|error| io_error("export.rename", error))
                });
            if let Err(error) = finished {
                let _ = std::fs::remove_file(&part);
                return Err(error);
            }
            Ok(report)
        }
        Ok((out, report)) => {
            drop(out);
            let _ = std::fs::remove_file(&part);
            Ok(report)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&part);
            Err(error)
        }
    }
}

/// Bytes up to a limit (an export for the clipboard).
struct Capped {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.limit {
            return Err(io::Error::other(format!(
                "more than {} MiB: too large for the clipboard, export to a file",
                self.limit / (1024 * 1024)
            )));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Exports the rows of `sql` as text (for the clipboard), up to `limit`
/// bytes.
pub fn export_to_string(
    session: &mut dyn DbSession,
    sql: &str,
    format: Format,
    options: TextOptions,
    target: Option<SqlTarget>,
    limit: usize,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(String, ExportReport), IdeError> {
    let out = Capped {
        bytes: Vec::new(),
        limit,
    };
    let writer = RowWriter::new(out, format, options, target);
    let (out, report) = export_rows(session, sql, writer, progress)?;
    Ok((String::from_utf8_lossy(&out.bytes).into_owned(), report))
}

// ---------------------------------------------------------------------------
// Reading files to import

/// Rows read from a file: text fields, `None` for a JSON `null` or a missing
/// field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportData {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// Rows with more fields than there are columns (the extra ones are
    /// left out).
    pub long_rows: usize,
}

impl ImportData {
    pub fn field(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(row)?.get(column)?.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFormat {
    Csv,
    Tsv,
    Json,
}

impl SourceFormat {
    pub const ALL: [SourceFormat; 3] = [SourceFormat::Csv, SourceFormat::Tsv, SourceFormat::Json];

    pub fn label(self) -> &'static str {
        match self {
            SourceFormat::Csv => "CSV",
            SourceFormat::Tsv => "TSV",
            SourceFormat::Json => "JSON",
        }
    }

    /// By the file's extension (CSV when it says nothing).
    pub fn from_path(path: &Path) -> Self {
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "json" | "jsonl" | "ndjson" => SourceFormat::Json,
            "tsv" | "tab" => SourceFormat::Tsv,
            _ => SourceFormat::Csv,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOptions {
    pub format: SourceFormat,
    /// The first line has the column names (CSV and TSV).
    pub header: bool,
    /// CSV only (TSV is a tab).
    pub separator: char,
    pub quote: char,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions {
            format: SourceFormat::Csv,
            header: true,
            separator: ',',
            quote: '"',
        }
    }
}

/// Reads `text` as the options say.
pub fn read_source(text: &str, options: &ReadOptions) -> Result<ImportData, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match options.format {
        SourceFormat::Json => read_json(text),
        SourceFormat::Tsv => Ok(read_delimited(text, '\t', options.quote, options.header)),
        SourceFormat::Csv => Ok(read_delimited(
            text,
            options.separator,
            options.quote,
            options.header,
        )),
    }
}

/// Splits delimited text into rows of fields. Quoted fields may hold the
/// separator, doubled quotes and line breaks; blank lines are left out.
pub fn split_delimited(text: &str, separator: char, quote: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut at_start = true;
    let mut content = false;
    let mut chars = text.chars().peekable();
    let mut end_row = |row: &mut Vec<String>, field: &mut String, content: &mut bool| {
        row.push(std::mem::take(field));
        let done = std::mem::take(row);
        if *content || done.len() > 1 {
            rows.push(done);
        }
        *content = false;
    };
    while let Some(c) = chars.next() {
        if quoted {
            if c == quote {
                if chars.peek() == Some(&quote) {
                    field.push(quote);
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        if c == quote && at_start {
            quoted = true;
            at_start = false;
            content = true;
        } else if c == separator {
            row.push(std::mem::take(&mut field));
            at_start = true;
            content = true;
        } else if c == '\r' && chars.peek() == Some(&'\n') {
        } else if c == '\n' || c == '\r' {
            end_row(&mut row, &mut field, &mut content);
            at_start = true;
        } else {
            field.push(c);
            at_start = false;
            content = true;
        }
    }
    if content || !row.is_empty() {
        end_row(&mut row, &mut field, &mut content);
    }
    rows
}

/// Column names from a header line: blanks named `columnN`, repeats given a
/// number.
fn column_names(header: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, name) in header.into_iter().enumerate() {
        let base = match name.trim() {
            "" => format!("column{}", index + 1),
            name => name.to_string(),
        };
        let mut name = base.clone();
        let mut number = 2;
        while names.contains(&name) {
            name = format!("{base}_{number}");
            number += 1;
        }
        names.push(name);
    }
    names
}

fn shape(columns: Vec<String>, rows: Vec<Vec<Option<String>>>) -> ImportData {
    let width = columns.len();
    let mut long_rows = 0;
    let rows = rows
        .into_iter()
        .map(|mut row| {
            if row.len() > width {
                long_rows += 1;
                row.truncate(width);
            }
            row.resize(width, None);
            row
        })
        .collect();
    ImportData {
        columns,
        rows,
        long_rows,
    }
}

pub fn read_delimited(text: &str, separator: char, quote: char, header: bool) -> ImportData {
    let mut rows = split_delimited(text, separator, quote);
    let columns = if header && !rows.is_empty() {
        column_names(rows.remove(0))
    } else {
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        (1..=width).map(|n| format!("column{n}")).collect()
    };
    let rows = rows
        .into_iter()
        .map(|row| row.into_iter().map(Some).collect())
        .collect();
    shape(columns, rows)
}

/// JSON read as written: numbers keep their text (no rounding through a
/// float, `10.50` stays `10.50`) and objects their key order.
mod json_text {
    #[derive(Debug, Clone, PartialEq)]
    pub enum Json {
        Null,
        Bool(bool),
        Number(String),
        String(String),
        Array(Vec<Json>),
        Object(Vec<(String, Json)>),
    }

    impl Json {
        /// Compact JSON text.
        pub fn write(&self, out: &mut String) {
            match self {
                Json::Null => out.push_str("null"),
                Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
                Json::Number(text) => out.push_str(text),
                Json::String(text) => {
                    out.push_str(&serde_json::to_string(text).unwrap_or_default())
                }
                Json::Array(items) => {
                    out.push('[');
                    for (index, item) in items.iter().enumerate() {
                        if index > 0 {
                            out.push(',');
                        }
                        item.write(out);
                    }
                    out.push(']');
                }
                Json::Object(fields) => {
                    out.push('{');
                    for (index, (key, value)) in fields.iter().enumerate() {
                        if index > 0 {
                            out.push(',');
                        }
                        out.push_str(&serde_json::to_string(key).unwrap_or_default());
                        out.push(':');
                        value.write(out);
                    }
                    out.push('}');
                }
            }
        }
    }

    struct Parser<'a> {
        text: &'a [u8],
        at: usize,
    }

    /// One JSON value (and only whitespace after it).
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut parser = Parser {
            text: text.as_bytes(),
            at: 0,
        };
        let value = parser.value(0)?;
        parser.blank();
        if parser.at < parser.text.len() {
            return Err(parser.error("unexpected text after the value"));
        }
        Ok(value)
    }

    impl Parser<'_> {
        fn error(&self, what: &str) -> String {
            let line = self.text[..self.at.min(self.text.len())]
                .iter()
                .filter(|b| **b == b'\n')
                .count()
                + 1;
            format!("{what} (line {line})")
        }

        fn blank(&mut self) {
            while self
                .text
                .get(self.at)
                .is_some_and(|b| b.is_ascii_whitespace())
            {
                self.at += 1;
            }
        }

        fn eat(&mut self, byte: u8) -> bool {
            self.blank();
            if self.text.get(self.at) == Some(&byte) {
                self.at += 1;
                true
            } else {
                false
            }
        }

        fn word(&mut self, word: &str, value: Json) -> Result<Json, String> {
            if self.text[self.at..].starts_with(word.as_bytes()) {
                self.at += word.len();
                Ok(value)
            } else {
                Err(self.error("not JSON"))
            }
        }

        fn value(&mut self, depth: usize) -> Result<Json, String> {
            if depth > 512 {
                return Err(self.error("nested too deep"));
            }
            self.blank();
            match self.text.get(self.at) {
                None => Err(self.error("unexpected end")),
                Some(b'n') => self.word("null", Json::Null),
                Some(b't') => self.word("true", Json::Bool(true)),
                Some(b'f') => self.word("false", Json::Bool(false)),
                Some(b'"') => self.string().map(Json::String),
                Some(b'[') => {
                    self.at += 1;
                    let mut items = Vec::new();
                    if self.eat(b']') {
                        return Ok(Json::Array(items));
                    }
                    loop {
                        items.push(self.value(depth + 1)?);
                        if self.eat(b']') {
                            return Ok(Json::Array(items));
                        }
                        if !self.eat(b',') {
                            return Err(self.error("expected , or ]"));
                        }
                    }
                }
                Some(b'{') => {
                    self.at += 1;
                    let mut fields = Vec::new();
                    if self.eat(b'}') {
                        return Ok(Json::Object(fields));
                    }
                    loop {
                        self.blank();
                        if self.text.get(self.at) != Some(&b'"') {
                            return Err(self.error("expected a key"));
                        }
                        let key = self.string()?;
                        if !self.eat(b':') {
                            return Err(self.error("expected :"));
                        }
                        let value = self.value(depth + 1)?;
                        fields.push((key, value));
                        if self.eat(b'}') {
                            return Ok(Json::Object(fields));
                        }
                        if !self.eat(b',') {
                            return Err(self.error("expected , or }"));
                        }
                    }
                }
                Some(b'-' | b'0'..=b'9') => {
                    let start = self.at;
                    self.at += 1;
                    while self
                        .text
                        .get(self.at)
                        .is_some_and(|b| b.is_ascii_digit() || b"+-.eE".contains(b))
                    {
                        self.at += 1;
                    }
                    let text = std::str::from_utf8(&self.text[start..self.at]).unwrap_or("");
                    if serde_json::from_str::<serde_json::Number>(text).is_err() {
                        return Err(self.error("not a number"));
                    }
                    Ok(Json::Number(text.to_string()))
                }
                Some(_) => Err(self.error("not JSON")),
            }
        }

        /// A string literal (the cursor at its quote), escapes decoded.
        fn string(&mut self) -> Result<String, String> {
            let start = self.at;
            self.at += 1;
            let mut escaped = false;
            loop {
                match self.text.get(self.at) {
                    None => return Err(self.error("unterminated string")),
                    Some(b'\\') if !escaped => escaped = true,
                    Some(b'"') if !escaped => break,
                    Some(_) => escaped = false,
                }
                self.at += 1;
            }
            self.at += 1;
            let literal = std::str::from_utf8(&self.text[start..self.at])
                .map_err(|_| self.error("not UTF-8"))?;
            serde_json::from_str::<String>(literal).map_err(|error| self.error(&error.to_string()))
        }
    }
}

use json_text::Json;

fn json_field(value: Json) -> Option<String> {
    match value {
        Json::Null => None,
        Json::String(text) => Some(text),
        Json::Bool(value) => Some(value.to_string()),
        Json::Number(text) => Some(text),
        other => {
            let mut text = String::new();
            other.write(&mut text);
            Some(text)
        }
    }
}

/// An array of objects (columns: every key, in the order first seen) or of
/// arrays; JSON Lines (one per line) too. Numbers keep their text.
pub fn read_json(text: &str) -> Result<ImportData, String> {
    let text = text.trim();
    let rows: Vec<Json> = if text.starts_with('[') {
        match json_text::parse(text)? {
            Json::Array(rows) => rows,
            _ => unreachable!("starts with ["),
        }
    } else {
        text.lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(index, line)| {
                json_text::parse(line).map_err(|error| format!("line {}: {error}", index + 1))
            })
            .collect::<Result<_, _>>()?
    };
    let mut columns: Vec<String> = Vec::new();
    for row in &rows {
        match row {
            Json::Object(fields) => {
                for (key, _) in fields {
                    if !columns.contains(key) {
                        columns.push(key.clone());
                    }
                }
            }
            Json::Array(values) => {
                for n in columns.len()..values.len() {
                    columns.push(format!("column{}", n + 1));
                }
            }
            _ => return Err("each row must be a JSON object or array".into()),
        }
    }
    let rows = rows
        .into_iter()
        .map(|row| match row {
            Json::Object(fields) => {
                let mut values = vec![None; columns.len()];
                for (key, value) in fields {
                    if let Some(index) = columns.iter().position(|column| *column == key) {
                        values[index] = json_field(value);
                    }
                }
                values
            }
            Json::Array(values) => values.into_iter().map(json_field).collect(),
            _ => Vec::new(),
        })
        .collect();
    Ok(shape(columns, rows))
}

// ---------------------------------------------------------------------------
// Types

/// What the values of a column are, for the conversion and a new table's
/// column type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    DateTime,
    Json,
    Binary,
}

impl ColumnType {
    pub const ALL: [ColumnType; 8] = [
        ColumnType::Text,
        ColumnType::Integer,
        ColumnType::Decimal,
        ColumnType::Boolean,
        ColumnType::Date,
        ColumnType::DateTime,
        ColumnType::Json,
        ColumnType::Binary,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ColumnType::Text => "Text",
            ColumnType::Integer => "Integer",
            ColumnType::Decimal => "Decimal",
            ColumnType::Boolean => "Boolean",
            ColumnType::Date => "Date",
            ColumnType::DateTime => "Date and time",
            ColumnType::Json => "JSON",
            ColumnType::Binary => "Binary (0x…)",
        }
    }

    /// The kind of values an existing column holds, by its type name.
    pub fn of_column(type_name: &str) -> ColumnType {
        let name = type_name.to_ascii_lowercase();
        let has = |word: &str| name.contains(word);
        if has("bool") {
            ColumnType::Boolean
        } else if has("int") || has("serial") {
            ColumnType::Integer
        } else if has("numeric")
            || has("decimal")
            || has("real")
            || has("double")
            || has("float")
            || has("money")
        {
            ColumnType::Decimal
        } else if has("timestamp") || has("datetime") {
            ColumnType::DateTime
        } else if name == "date" {
            ColumnType::Date
        } else if has("json") {
            ColumnType::Json
        } else if has("bytea") || has("blob") || has("binary") {
            ColumnType::Binary
        } else {
            ColumnType::Text
        }
    }
}

/// A column's type found from its values, with what a new table's column
/// type needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inferred {
    pub ty: ColumnType,
    /// Digits before and after the point (decimals; after it, the
    /// seconds' fraction of a date and time).
    pub int_digits: u32,
    pub frac_digits: u32,
    /// A time zone offset in a date and time.
    pub zoned: bool,
}

fn is_integer(text: &str) -> bool {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    !digits.is_empty() && digits.len() <= 18 && digits.bytes().all(|b| b.is_ascii_digit())
}

/// (integer digits, fraction digits) of a plain decimal number.
fn decimal_parts(text: &str) -> Option<(u32, u32)> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if (int.is_empty() && frac.is_empty()) || !all_digits(int) || !all_digits(frac) {
        return None;
    }
    let int = int.trim_start_matches('0');
    Some((int.len() as u32, frac.len() as u32))
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
        "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn is_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// `YYYY-MM-DD[ T]HH:MM[:SS[.f]][Z|±HH[:MM]]`; `Some((zoned, fraction
/// digits))`.
fn date_time(text: &str) -> Option<(bool, u32)> {
    if text.len() < 16 || !text.is_char_boundary(10) || !is_date(&text[..10]) {
        return None;
    }
    let rest = &text[10..];
    let rest = rest.strip_prefix([' ', 'T'])?;
    let b = rest.as_bytes();
    if b.len() < 5 || b[2] != b':' || !b[..2].iter().chain(&b[3..5]).all(u8::is_ascii_digit) {
        return None;
    }
    let mut rest = &rest[5..];
    let mut fraction_digits = 0;
    if let Some(seconds) = rest.strip_prefix(':') {
        let digits = seconds.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 2 {
            return None;
        }
        rest = &seconds[2..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            fraction_digits = digits as u32;
            rest = &fraction[digits..];
        }
    }
    let zoned = match rest {
        "" => false,
        "Z" => true,
        offset if offset.starts_with(['+', '-']) => {
            let digits: String = offset[1..].chars().filter(|c| *c != ':').collect();
            if !(matches!(digits.len(), 2 | 4) && digits.bytes().all(|b| b.is_ascii_digit())) {
                return None;
            }
            true
        }
        _ => return None,
    };
    Some((zoned, fraction_digits))
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect()
}

fn is_json(text: &str) -> bool {
    let text = text.trim();
    (text.starts_with('{') || text.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(text).is_ok()
}

/// The type the values of a column fit, the narrowest first. Empty values
/// and the NULL text say nothing.
pub fn infer<'a>(
    values: impl Iterator<Item = Option<&'a str>>,
    null_text: Option<&str>,
) -> Inferred {
    let mut integer = true;
    let mut decimal = true;
    let mut boolean = true;
    let mut date = true;
    let mut date_time_ok = true;
    let mut json = true;
    let mut binary = true;
    let mut any = false;
    let mut seconds_fraction = 0;
    let mut inferred = Inferred {
        ty: ColumnType::Text,
        int_digits: 0,
        frac_digits: 0,
        zoned: false,
    };
    for value in values.flatten() {
        if value.is_empty() || null_text == Some(value) {
            continue;
        }
        any = true;
        let trimmed = value.trim();
        integer &= is_integer(trimmed);
        match decimal_parts(trimmed) {
            Some((int, frac)) if decimal => {
                inferred.int_digits = inferred.int_digits.max(int);
                inferred.frac_digits = inferred.frac_digits.max(frac);
            }
            _ => decimal = false,
        }
        boolean &= matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "true" | "false" | "t" | "f"
        );
        date &= is_date(trimmed);
        match date_time(trimmed) {
            Some((zoned, fraction)) if date_time_ok => {
                inferred.zoned |= zoned;
                seconds_fraction = seconds_fraction.max(fraction);
            }
            _ => date_time_ok = false,
        }
        binary &= hex_bytes(trimmed).is_some();
        json &= is_json(trimmed);
        if !(integer || decimal || boolean || date || date_time_ok || binary || json) {
            break;
        }
    }
    inferred.ty = if !any {
        ColumnType::Text
    } else if integer {
        ColumnType::Integer
    } else if decimal {
        ColumnType::Decimal
    } else if boolean {
        ColumnType::Boolean
    } else if date {
        ColumnType::Date
    } else if date_time_ok {
        inferred.frac_digits = seconds_fraction;
        ColumnType::DateTime
    } else if binary {
        ColumnType::Binary
    } else if json {
        ColumnType::Json
    } else {
        ColumnType::Text
    };
    inferred
}

/// The type of a new table's column for values of `inferred`.
pub fn sql_type(kind: DriverKind, inferred: &Inferred) -> String {
    match kind {
        DriverKind::SqlServer => return sqlserver_type(inferred),
        DriverKind::Oracle => return oracle_type(inferred),
        // Every column may get a NULL (an empty field).
        DriverKind::ClickHouse => return format!("Nullable({})", clickhouse_type(inferred)),
        _ => {}
    }
    let sqlite = matches!(kind, DriverKind::Sqlite | DriverKind::Fake);
    let pg = kind == DriverKind::PostgreSql;
    match inferred.ty {
        ColumnType::Text if sqlite => "TEXT".into(),
        ColumnType::Text => "text".into(),
        ColumnType::Integer if sqlite => "INTEGER".into(),
        ColumnType::Integer => "bigint".into(),
        ColumnType::Decimal if sqlite => "NUMERIC".into(),
        ColumnType::Decimal if pg => "numeric".into(),
        ColumnType::Decimal => {
            let scale = inferred.frac_digits.min(30);
            let precision = (inferred.int_digits.max(1) + scale).clamp(1, 65).max(scale);
            format!("decimal({precision},{scale})")
        }
        ColumnType::Boolean if sqlite => "BOOLEAN".into(),
        ColumnType::Boolean => "boolean".into(),
        ColumnType::Date if sqlite => "DATE".into(),
        ColumnType::Date => "date".into(),
        ColumnType::DateTime if sqlite => "DATETIME".into(),
        ColumnType::DateTime if pg && inferred.zoned => "timestamptz".into(),
        ColumnType::DateTime if pg => "timestamp".into(),
        ColumnType::DateTime if inferred.frac_digits == 0 => "datetime".into(),
        ColumnType::DateTime => format!("datetime({})", inferred.frac_digits.min(6)),
        ColumnType::Json if sqlite => "TEXT".into(),
        ColumnType::Json if pg => "jsonb".into(),
        ColumnType::Json => "json".into(),
        ColumnType::Binary if sqlite => "BLOB".into(),
        ColumnType::Binary if pg => "bytea".into(),
        ColumnType::Binary => "longblob".into(),
    }
}

/// Precision and scale of a decimal column for `inferred`, at most `max`.
fn decimal_size(inferred: &Inferred, max: u32) -> (u32, u32) {
    let scale = inferred.frac_digits.min(max / 2);
    let precision = (inferred.int_digits.max(1) + scale)
        .clamp(1, max)
        .max(scale);
    (precision, scale)
}

fn sqlserver_type(inferred: &Inferred) -> String {
    match inferred.ty {
        ColumnType::Text | ColumnType::Json => "nvarchar(max)".into(),
        ColumnType::Integer => "bigint".into(),
        ColumnType::Decimal => {
            let (precision, scale) = decimal_size(inferred, 38);
            format!("decimal({precision},{scale})")
        }
        ColumnType::Boolean => "bit".into(),
        ColumnType::Date => "date".into(),
        ColumnType::DateTime if inferred.zoned => {
            format!("datetimeoffset({})", inferred.frac_digits.min(7))
        }
        ColumnType::DateTime => format!("datetime2({})", inferred.frac_digits.min(7)),
        ColumnType::Binary => "varbinary(max)".into(),
    }
}

fn oracle_type(inferred: &Inferred) -> String {
    match inferred.ty {
        ColumnType::Text | ColumnType::Json => "CLOB".into(),
        ColumnType::Integer => "NUMBER(19)".into(),
        ColumnType::Decimal => {
            let (precision, scale) = decimal_size(inferred, 38);
            format!("NUMBER({precision},{scale})")
        }
        ColumnType::Boolean => "NUMBER(1)".into(),
        ColumnType::Date => "DATE".into(),
        ColumnType::DateTime if inferred.zoned => {
            format!("TIMESTAMP({}) WITH TIME ZONE", inferred.frac_digits.min(9))
        }
        ColumnType::DateTime => format!("TIMESTAMP({})", inferred.frac_digits.min(9)),
        ColumnType::Binary => "BLOB".into(),
    }
}

fn clickhouse_type(inferred: &Inferred) -> String {
    match inferred.ty {
        ColumnType::Text | ColumnType::Json | ColumnType::Binary => "String".into(),
        ColumnType::Integer => "Int64".into(),
        ColumnType::Decimal => {
            let (precision, scale) = decimal_size(inferred, 76);
            format!("Decimal({precision}, {scale})")
        }
        ColumnType::Boolean => "Bool".into(),
        ColumnType::Date => "Date32".into(),
        ColumnType::DateTime => format!("DateTime64({})", inferred.frac_digits.min(9)),
    }
}

/// A field as the value sent for a column of `ty`; a field that does not
/// fit goes as text, so the server says what is wrong with it.
pub fn to_value(field: Option<&str>, ty: ColumnType, null_text: Option<&str>) -> Value {
    let Some(text) = field else {
        return Value::Null;
    };
    if null_text == Some(text) {
        return Value::Null;
    }
    let trimmed = text.trim();
    let as_text = || Value::Text(text.to_string());
    match ty {
        ColumnType::Text => as_text(),
        _ if trimmed.is_empty() => Value::Null,
        ColumnType::Integer => trimmed
            .parse::<i64>()
            .map(Value::Int)
            .ok()
            .or_else(|| parse_bool(trimmed).map(|value| Value::Int(i64::from(value))))
            .unwrap_or_else(as_text),
        ColumnType::Decimal if decimal_parts(trimmed).is_some() => {
            Value::Decimal(trimmed.trim_start_matches('+').to_string())
        }
        ColumnType::Decimal => as_text(),
        ColumnType::Boolean => parse_bool(trimmed).map(Value::Bool).unwrap_or_else(as_text),
        ColumnType::Date | ColumnType::DateTime => Value::Text(trimmed.to_string()),
        ColumnType::Json => Value::Json(trimmed.to_string()),
        ColumnType::Binary => hex_bytes(trimmed).map(Value::Bytes).unwrap_or_else(as_text),
    }
}

/// `CREATE TABLE` for a new table of `columns` (name, type).
pub fn create_table_sql(
    kind: DriverKind,
    schema: Option<&str>,
    table: &str,
    columns: &[(String, String)],
) -> String {
    let columns = columns
        .iter()
        .map(|(name, ty)| format!("  {} {ty}", quote_ident(kind, name)))
        .collect::<Vec<_>>()
        .join(",\n");
    // A ClickHouse table needs an engine; rows keep the order they came in.
    let engine = if kind == DriverKind::ClickHouse {
        " ENGINE = MergeTree ORDER BY tuple()"
    } else {
        ""
    };
    format!(
        "CREATE TABLE {} (\n{columns}\n){engine}",
        qualified(kind, schema, table)
    )
}

// ---------------------------------------------------------------------------
// Import

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    /// The first bad row stops the import; nothing is kept.
    Stop,
    /// Bad rows are left out and listed; the others are kept.
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportColumn {
    /// Column of the data.
    pub source: usize,
    /// Column of the table.
    pub target: String,
    pub ty: ColumnType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPlan {
    pub schema: Option<String>,
    pub table: String,
    /// `CREATE TABLE …` run first (a new table); the table is dropped again
    /// when the import is undone.
    pub create: Option<String>,
    pub columns: Vec<ImportColumn>,
    /// Fields equal to this are NULL (CSV and TSV).
    pub null_text: Option<String>,
    pub on_error: OnError,
    pub batch: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowFailure {
    /// Row of the data (0 = the first after the header).
    pub row: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Rows kept (when committed) or that had been sent before the import
    /// was undone.
    pub inserted: u64,
    pub failed: Vec<RowFailure>,
    pub committed: bool,
    pub cancelled: bool,
    /// The table was created for the import (and dropped if undone).
    pub created: bool,
}

fn point_set(point: &Option<Savepoint>) -> Option<&String> {
    point.as_ref().map(|point| &point.set)
}

fn point_back(point: &Option<Savepoint>) -> Option<&String> {
    point.as_ref().map(|point| &point.back)
}

fn point_release(point: &Option<Savepoint>) -> Option<&String> {
    point.as_ref().and_then(|point| point.release.as_ref())
}

/// Imports the rows of `data` as `plan` says. `progress` gets the rows done
/// after each batch and cancels the import (rolled back) when it returns
/// false. A failure to talk to the server is an error; a bad row is in the
/// report.
pub fn import(
    session: &mut dyn DbSession,
    plan: &ImportPlan,
    data: &ImportData,
    progress: &mut dyn FnMut(usize) -> bool,
) -> Result<ImportReport, IdeError> {
    if plan.columns.is_empty() {
        return Err(transfer_error(
            "import.columns",
            "no column to import",
            "choose at least one column",
        ));
    }
    if session.in_transaction() {
        return Err(transfer_error(
            "import.transaction",
            "a transaction is open on this connection",
            "commit or roll it back first",
        ));
    }
    let kind = session.kind();
    let table = qualified(kind, plan.schema.as_deref(), &plan.table);
    let names = plan
        .columns
        .iter()
        .map(|column| quote_ident(kind, &column.target))
        .collect::<Vec<_>>()
        .join(", ");
    let values = |index: usize| {
        plan.columns
            .iter()
            .map(|column| {
                let field = data.field(index, column.source);
                sql_literal(kind, &to_value(field, column.ty, plan.null_text.as_deref()))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let tuple = |index: usize| format!("({})", values(index));
    let insert = |rows: Range<usize>| {
        if kind == DriverKind::Oracle {
            // Oracle before 23ai takes one row per VALUES.
            let selects = rows
                .map(|index| format!("SELECT {} FROM dual", values(index)))
                .collect::<Vec<_>>()
                .join("\nUNION ALL ");
            return format!("INSERT INTO {table} ({names})\n{selects}");
        }
        let tuples = rows.map(tuple).collect::<Vec<_>>().join(",\n");
        format!("INSERT INTO {table} ({names}) VALUES\n{tuples}")
    };
    // ClickHouse has no transactions: what was inserted stays.
    let transactional = kind.has_transactions();
    let options = QueryOptions::default();
    let mut report = ImportReport::default();
    if let Some(create) = &plan.create {
        session.execute(create, &options)?;
        report.created = true;
    }
    // Undoes everything: the transaction, then the table made for it.
    // Without transactions the rows sent stay (unless the table goes).
    let undo = |session: &mut dyn DbSession, report: &mut ImportReport| {
        if transactional {
            let _ = session.rollback();
        }
        if report.created {
            let _ = session.execute(&format!("DROP TABLE {table}"), &QueryOptions::default());
        } else if !transactional {
            report.committed = report.inserted > 0;
        }
    };
    if transactional {
        if let Err(error) = session.begin() {
            undo(session, &mut report);
            return Err(error);
        }
    }
    let run = |session: &mut dyn DbSession, sql: &str| session.execute(sql, &options).map(|_| ());
    let run_some = |session: &mut dyn DbSession, sql: Option<&String>| match sql {
        Some(sql) => run(session, sql),
        None => Ok(()),
    };
    let batch_point = kind.savepoint("phpide_batch");
    let row_point = kind.savepoint("phpide_row");
    // SQL Server takes up to 1000 rows in a VALUES list.
    let most = if kind == DriverKind::SqlServer {
        1000
    } else {
        10_000
    };
    let batch = plan.batch.clamp(1, most);
    let mut start = 0;
    while start < data.rows.len() {
        // A batch: up to `batch` rows, fewer when the statement grows large.
        let mut end = start;
        let mut size = 0;
        while end < data.rows.len()
            && end - start < batch
            && (end == start || size < STATEMENT_LIMIT)
        {
            size += tuple(end).len() + 2;
            end += 1;
        }
        let step = (|| -> Result<(), IdeError> {
            run_some(session, point_set(&batch_point))?;
            if run(session, &insert(start..end)).is_ok() {
                run_some(session, point_release(&batch_point))?;
                report.inserted += (end - start) as u64;
                return Ok(());
            }
            run_some(session, point_back(&batch_point))?;
            run_some(session, point_release(&batch_point))?;
            // Row by row: each bad row gets the server's own words.
            for index in start..end {
                run_some(session, point_set(&row_point))?;
                match run(session, &insert(index..index + 1)) {
                    Ok(()) => {
                        run_some(session, point_release(&row_point))?;
                        report.inserted += 1;
                    }
                    Err(error) => {
                        run_some(session, point_back(&row_point))?;
                        run_some(session, point_release(&row_point))?;
                        report.failed.push(RowFailure {
                            row: index,
                            message: error_text(&error),
                        });
                        if plan.on_error == OnError::Stop {
                            return Ok(());
                        }
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = step {
            undo(session, &mut report);
            return Err(error);
        }
        if plan.on_error == OnError::Stop && !report.failed.is_empty() {
            undo(session, &mut report);
            return Ok(report);
        }
        start = end;
        if !progress(end) {
            report.cancelled = true;
            undo(session, &mut report);
            return Ok(report);
        }
    }
    if transactional {
        if let Err(error) = session.commit() {
            undo(session, &mut report);
            return Err(error);
        }
    }
    report.committed = true;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimited_text_with_quotes_breaks_and_blank_lines() {
        let rows = split_delimited("a;\"b;c\"\r\n\n\"say \"\"hi\"\"\";\"x\ny\"\n;\n", ';', '"');
        assert_eq!(
            rows,
            vec![
                vec!["a".to_string(), "b;c".into()],
                vec!["say \"hi\"".into(), "x\ny".into()],
                vec![String::new(), String::new()],
            ]
        );
        let data = read_delimited("id,name,\n1,Ana,x,extra\n2\n", ',', '"', true);
        assert_eq!(data.columns, ["id", "name", "column3"]);
        assert_eq!(
            data.rows[0],
            [Some("1".into()), Some("Ana".into()), Some("x".into())]
        );
        assert_eq!(data.rows[1], [Some("2".into()), None, None]);
        assert_eq!(data.long_rows, 1);
        let data = read_delimited("x\ty\n", '\t', '"', false);
        assert_eq!(data.columns, ["column1", "column2"]);
        let data = read_delimited("a,a,\n", ',', '"', true);
        assert_eq!(data.columns, ["a", "a_2", "column3"]);
    }

    #[test]
    fn json_objects_keep_their_order_and_arrays_too() {
        let data =
            read_json(r#"[{"z": 1, "a": "x", "info": {"k": [1]}}, {"a": null, "new": true}]"#)
                .unwrap();
        assert_eq!(data.columns, ["z", "a", "info", "new"]);
        assert_eq!(
            data.rows[0],
            [
                Some("1".into()),
                Some("x".into()),
                Some(r#"{"k":[1]}"#.into()),
                None
            ]
        );
        assert_eq!(data.rows[1], [None, None, None, Some("true".into())]);
        let exact =
            read_json(r#"[{"n": 10.50, "big": 12345678901234567890.125, "s": "\u00e9\n"}]"#)
                .unwrap();
        assert_eq!(
            exact.rows[0],
            [
                Some("10.50".into()),
                Some("12345678901234567890.125".into()),
                Some("é\n".into())
            ]
        );
        assert!(read_json("[1, 2").is_err() && read_json("[{\"a\": 01x}]").is_err());
        let lines = read_json("{\"a\": 1}\n\n{\"b\": 2.5}\n").unwrap();
        assert_eq!(lines.columns, ["a", "b"]);
        let arrays = read_json("[[1, \"x\"], [2]]").unwrap();
        assert_eq!(arrays.columns, ["column1", "column2"]);
        assert_eq!(arrays.rows[1], [Some("2".into()), None]);
        assert!(read_json("{oops").is_err());
    }

    #[test]
    fn types_are_inferred_from_the_values() {
        let ty = |values: &[&str]| infer(values.iter().map(|v| Some(*v)), Some("")).ty;
        assert_eq!(ty(&["1", "-20", ""]), ColumnType::Integer);
        assert_eq!(ty(&["1", "2.50"]), ColumnType::Decimal);
        assert_eq!(ty(&["true", "F"]), ColumnType::Boolean);
        assert_eq!(ty(&["2024-02-29", "1999-12-31"]), ColumnType::Date);
        assert_eq!(
            ty(&["2024-02-29 10:00", "2024-02-29T10:00:01.5+03:00"]),
            ColumnType::DateTime
        );
        assert_eq!(ty(&["0xCAFE", "0x"]), ColumnType::Binary);
        assert_eq!(ty(&["{\"a\": 1}", "[1]"]), ColumnType::Json);
        assert_eq!(ty(&["1", "x"]), ColumnType::Text);
        assert_eq!(ty(&[]), ColumnType::Text);
        let decimal = infer(["123.4", "-0.125"].iter().map(|v| Some(*v)), None);
        assert_eq!((decimal.int_digits, decimal.frac_digits), (3, 3));
        assert_eq!(sql_type(DriverKind::MySql, &decimal), "decimal(6,3)");
        assert_eq!(sql_type(DriverKind::PostgreSql, &decimal), "numeric");
        let zoned = infer(["2024-01-01 00:00:00Z"].iter().map(|v| Some(*v)), None);
        assert_eq!(sql_type(DriverKind::PostgreSql, &zoned), "timestamptz");
        assert_eq!(sql_type(DriverKind::MySql, &zoned), "datetime");
        let fine = infer(["2024-01-01 00:00:00.25"].iter().map(|v| Some(*v)), None);
        assert_eq!(sql_type(DriverKind::MySql, &fine), "datetime(2)");
        assert_eq!(sql_type(DriverKind::SqlServer, &decimal), "decimal(6,3)");
        assert_eq!(sql_type(DriverKind::SqlServer, &zoned), "datetimeoffset(0)");
        assert_eq!(sql_type(DriverKind::Oracle, &fine), "TIMESTAMP(2)");
        assert_eq!(
            sql_type(DriverKind::ClickHouse, &decimal),
            "Nullable(Decimal(6, 3))"
        );
        assert_eq!(ColumnType::of_column("tinyint(1)"), ColumnType::Integer);
        assert_eq!(
            ColumnType::of_column("timestamp with time zone"),
            ColumnType::DateTime
        );
        assert_eq!(ColumnType::of_column("character varying"), ColumnType::Text);
        assert_eq!(ColumnType::of_column("date"), ColumnType::Date);
    }

    #[test]
    fn fields_become_values_of_the_column_type() {
        assert_eq!(
            to_value(Some("42"), ColumnType::Integer, None),
            Value::Int(42)
        );
        assert_eq!(
            to_value(Some("true"), ColumnType::Integer, None),
            Value::Int(1)
        );
        assert_eq!(
            to_value(Some("4x"), ColumnType::Integer, None),
            Value::Text("4x".into())
        );
        assert_eq!(
            to_value(Some("+1.50"), ColumnType::Decimal, None),
            Value::Decimal("1.50".into())
        );
        assert_eq!(
            to_value(Some("no"), ColumnType::Boolean, None),
            Value::Bool(false)
        );
        assert_eq!(
            to_value(Some("0x0aFF"), ColumnType::Binary, None),
            Value::Bytes(vec![10, 255])
        );
        assert_eq!(to_value(Some(""), ColumnType::Integer, None), Value::Null);
        assert_eq!(
            to_value(Some(""), ColumnType::Text, None),
            Value::Text(String::new())
        );
        assert_eq!(to_value(Some(""), ColumnType::Text, Some("")), Value::Null);
        assert_eq!(
            to_value(Some("\\N"), ColumnType::Text, Some("\\N")),
            Value::Null
        );
        assert_eq!(to_value(None, ColumnType::Text, None), Value::Null);
    }
}
