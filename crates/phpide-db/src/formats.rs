//! Rows as text: the formats the data editor copies (17.4) and the exports
//! write (18.1).
//!
//! [`RowWriter`] writes one row at a time to any `Write`, so an export can
//! stream a table of any size; [`to_text`] is the in-memory shortcut for a
//! selection. Binary values are written in full as hexadecimal (`0x…` in
//! text formats, the dialect's literal in SQL), never the shortened form the
//! grid shows.

use std::io::{self, Write};

use crate::contracts::DriverKind;
use crate::grid::{qualified, quote_ident, sql_literal};
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Tsv,
    Json,
    SqlInsert,
    SqlUpdate,
    Markdown,
    Html,
}

impl Format {
    pub const ALL: [Format; 7] = [
        Format::Csv,
        Format::Tsv,
        Format::Json,
        Format::SqlInsert,
        Format::SqlUpdate,
        Format::Markdown,
        Format::Html,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Tsv => "TSV",
            Format::Json => "JSON",
            Format::SqlInsert => "SQL INSERT Statements",
            Format::SqlUpdate => "SQL UPDATE Statements",
            Format::Markdown => "Markdown Table",
            Format::Html => "HTML Table",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::SqlInsert | Format::SqlUpdate => "sql",
            Format::Markdown => "md",
            Format::Html => "html",
        }
    }

    /// UPDATE statements need the table's key.
    pub fn needs_key(self) -> bool {
        self == Format::SqlUpdate
    }

    pub fn is_sql(self) -> bool {
        matches!(self, Format::SqlInsert | Format::SqlUpdate)
    }
}

/// Options of the text formats (CSV, TSV, Markdown, HTML).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextOptions {
    /// A first line with the column names.
    pub header: bool,
    /// CSV only (TSV is always a tab).
    pub separator: char,
    pub quote: char,
    /// What a NULL is written as.
    pub null_text: String,
}

impl Default for TextOptions {
    fn default() -> Self {
        TextOptions {
            header: true,
            separator: ',',
            quote: '"',
            null_text: String::new(),
        }
    }
}

/// The table SQL statements are written for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlTarget {
    pub kind: DriverKind,
    pub schema: Option<String>,
    pub table: String,
    /// Key columns (UPDATE's condition).
    pub key: Vec<String>,
}

/// Writes rows in a format, one at a time.
pub struct RowWriter<W: Write> {
    out: W,
    format: Format,
    options: TextOptions,
    target: Option<SqlTarget>,
    columns: Vec<String>,
    rows: u64,
}

impl<W: Write> RowWriter<W> {
    pub fn new(out: W, format: Format, options: TextOptions, target: Option<SqlTarget>) -> Self {
        RowWriter {
            out,
            format,
            options,
            target,
            columns: Vec::new(),
            rows: 0,
        }
    }

    /// Rows written so far.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// The column names, before the first row.
    pub fn begin(&mut self, columns: &[String]) -> io::Result<()> {
        self.columns = columns.to_vec();
        if self.format.is_sql() && self.target.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SQL statements need the table they are for",
            ));
        }
        if self.format == Format::SqlUpdate {
            let target = self.target.as_ref().expect("checked above");
            if target.key.is_empty() || target.key.iter().any(|key| !columns.contains(key)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "UPDATE statements need the table's key columns among the copied ones",
                ));
            }
        }
        match self.format {
            Format::Csv | Format::Tsv if self.options.header => {
                let line = self.delimited(columns.iter().map(|c| c.as_str()));
                writeln!(self.out, "{line}")
            }
            Format::Json => writeln!(self.out, "["),
            Format::Markdown => {
                let names = columns
                    .iter()
                    .map(|c| markdown_cell(c))
                    .collect::<Vec<_>>()
                    .join(" | ");
                let rule = vec!["---"; columns.len()].join(" | ");
                writeln!(self.out, "| {names} |\n| {rule} |")
            }
            Format::Html => {
                let names = columns
                    .iter()
                    .map(|c| format!("<th>{}</th>", html(c)))
                    .collect::<String>();
                writeln!(
                    self.out,
                    "<table>\n<thead><tr>{names}</tr></thead>\n<tbody>"
                )
            }
            _ => Ok(()),
        }
    }

    pub fn row(&mut self, row: &[Value]) -> io::Result<()> {
        match self.format {
            Format::Csv | Format::Tsv => {
                let texts: Vec<String> = row.iter().map(|v| self.text_of(v)).collect();
                let line = self.delimited(texts.iter().map(|t| t.as_str()));
                writeln!(self.out, "{line}")?;
            }
            Format::Json => {
                if self.rows > 0 {
                    writeln!(self.out, ",")?;
                }
                let fields = self
                    .columns
                    .iter()
                    .zip(row)
                    .map(|(column, value)| {
                        format!(
                            "{}: {}",
                            serde_json::to_string(column).unwrap_or_default(),
                            json_value(value)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(self.out, "  {{{fields}}}")?;
            }
            Format::SqlInsert => {
                let target = self.target.as_ref().expect("checked in begin");
                let columns = self
                    .columns
                    .iter()
                    .map(|c| quote_ident(target.kind, c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let values = row
                    .iter()
                    .map(|v| sql_literal(target.kind, v))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    self.out,
                    "INSERT INTO {} ({columns}) VALUES ({values});",
                    qualified(target.kind, target.schema.as_deref(), &target.table)
                )?;
            }
            Format::SqlUpdate => {
                let target = self.target.as_ref().expect("checked in begin");
                let kind = target.kind;
                let pairs: Vec<(&String, &Value)> = self.columns.iter().zip(row).collect();
                let sets = pairs
                    .iter()
                    .filter(|(column, _)| !target.key.contains(column))
                    .map(|(column, value)| {
                        format!(
                            "{} = {}",
                            quote_ident(kind, column),
                            sql_literal(kind, value)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let conditions = pairs
                    .iter()
                    .filter(|(column, _)| target.key.contains(column))
                    .map(|(column, value)| {
                        let column = quote_ident(kind, column);
                        if value.is_null() {
                            format!("{column} IS NULL")
                        } else {
                            format!("{column} = {}", sql_literal(kind, value))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                if !sets.is_empty() {
                    writeln!(
                        self.out,
                        "UPDATE {} SET {sets} WHERE {conditions};",
                        qualified(kind, target.schema.as_deref(), &target.table)
                    )?;
                }
            }
            Format::Markdown => {
                let cells = row
                    .iter()
                    .map(|v| markdown_cell(&self.text_of(v)))
                    .collect::<Vec<_>>()
                    .join(" | ");
                writeln!(self.out, "| {cells} |")?;
            }
            Format::Html => {
                let cells = row
                    .iter()
                    .map(|v| format!("<td>{}</td>", html(&self.text_of(v))))
                    .collect::<String>();
                writeln!(self.out, "<tr>{cells}</tr>")?;
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// Closes the format and hands the output back.
    pub fn finish(mut self) -> io::Result<W> {
        match self.format {
            Format::Json => {
                if self.rows > 0 {
                    writeln!(self.out)?;
                }
                writeln!(self.out, "]")?;
            }
            Format::Html => writeln!(self.out, "</tbody>\n</table>")?,
            _ => {}
        }
        self.out.flush()?;
        Ok(self.out)
    }

    fn text_of(&self, value: &Value) -> String {
        if value.is_null() {
            self.options.null_text.clone()
        } else {
            plain_text(value)
        }
    }

    fn delimited<'a>(&self, fields: impl Iterator<Item = &'a str>) -> String {
        let (separator, quote) = match self.format {
            Format::Tsv => ('\t', '"'),
            _ => (self.options.separator, self.options.quote),
        };
        fields
            .map(|field| {
                if field.contains([separator, quote, '\n', '\r']) {
                    let doubled = format!("{quote}{quote}");
                    format!("{quote}{}{quote}", field.replace(quote, &doubled))
                } else {
                    field.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(&separator.to_string())
    }
}

/// A value as plain text, binary in full as `0x…`.
pub fn plain_text(value: &Value) -> String {
    match value {
        Value::Bytes(bytes) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
            format!("0x{hex}")
        }
        other => other.display(),
    }
}

fn json_value(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) if value.is_finite() => value.to_string(),
        // An exact decimal stays exact when it is a valid JSON number.
        Value::Decimal(text) if serde_json::from_str::<serde_json::Number>(text).is_ok() => {
            text.clone()
        }
        // A JSON column is embedded as JSON when it parses.
        Value::Json(text) if serde_json::from_str::<serde_json::Value>(text).is_ok() => {
            text.trim().to_string()
        }
        other => serde_json::to_string(&plain_text(other)).unwrap_or_default(),
    }
}

fn markdown_cell(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace('\n', "<br>")
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "<br>")
}

/// The rows in a format, in memory (copying a selection).
pub fn to_text(
    format: Format,
    options: TextOptions,
    target: Option<SqlTarget>,
    columns: &[String],
    rows: &[Vec<Value>],
) -> io::Result<String> {
    let mut writer = RowWriter::new(Vec::new(), format, options, target);
    writer.begin(columns)?;
    for row in rows {
        writer.row(row)?;
    }
    let bytes = writer.finish()?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Splits pasted text into rows of fields: TSV when there is a tab, CSV
/// otherwise; quoted fields may hold separators, quotes and line breaks.
pub fn parse_delimited(text: &str) -> Vec<Vec<String>> {
    let separator = if text.contains('\t') { '\t' } else { ',' };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut at_start = true;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if at_start => {
                quoted = true;
                at_start = false;
            }
            c if c == separator => {
                row.push(std::mem::take(&mut field));
                at_start = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                at_start = true;
            }
            c => {
                field.push(c);
                at_start = false;
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Vec<String>, Vec<Vec<Value>>) {
        (
            vec!["id".into(), "name".into(), "data".into(), "raw".into()],
            vec![
                vec![
                    Value::Int(1),
                    Value::Text("a, \"b\"\nc".into()),
                    Value::Json("{\"k\": [1, 2]}".into()),
                    Value::Bytes(vec![0xCA, 0xFE, 0, 1, 2, 3, 4, 5, 6, 7]),
                ],
                vec![
                    Value::Int(2),
                    Value::Null,
                    Value::Null,
                    Value::Decimal("10.50".into()),
                ],
            ],
        )
    }

    fn text(format: Format, target: Option<SqlTarget>) -> String {
        let (columns, rows) = sample();
        to_text(format, TextOptions::default(), target, &columns, &rows).unwrap()
    }

    #[test]
    fn csv_and_tsv_quote_what_needs_it_and_keep_bytes_whole() {
        let csv = text(Format::Csv, None);
        assert_eq!(
            csv,
            "id,name,data,raw\n1,\"a, \"\"b\"\"\nc\",\"{\"\"k\"\": [1, 2]}\",0xCAFE0001020304050607\n2,,,10.50\n"
        );
        let tsv = text(Format::Tsv, None);
        assert!(
            tsv.starts_with("id\tname\tdata\traw\n1\t\"a, \"\"b\"\"\nc\"\t"),
            "{tsv}"
        );
        // What was written reads back the same.
        let parsed = parse_delimited(&csv);
        assert_eq!(parsed[1][1], "a, \"b\"\nc");
        assert_eq!(parsed[2], vec!["2", "", "", "10.50"]);
        assert_eq!(parse_delimited(&tsv)[1][1], "a, \"b\"\nc");
    }

    #[test]
    fn json_keeps_types_and_embeds_json_columns() {
        let json = text(Format::Json, None);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed[0]["id"], 1);
        assert_eq!(parsed[0]["data"]["k"][1], 2);
        assert_eq!(parsed[0]["raw"], "0xCAFE0001020304050607");
        assert!(parsed[1]["name"].is_null());
        // The exact decimal is written as typed (a JSON reader may print it
        // as 10.5).
        assert!(json.contains("\"raw\": 10.50}"), "{json}");
        let empty = to_text(Format::Json, TextOptions::default(), None, &[], &[]).unwrap();
        assert_eq!(empty, "[\n]\n");
    }

    #[test]
    fn sql_statements_by_dialect_and_update_needs_the_key() {
        let target = |kind| SqlTarget {
            kind,
            schema: Some("app".into()),
            table: "t".into(),
            key: vec!["id".into()],
        };
        let insert = text(Format::SqlInsert, Some(target(DriverKind::MySql)));
        assert!(insert.starts_with(
            "INSERT INTO `app`.`t` (`id`, `name`, `data`, `raw`) VALUES (1, 'a, \"b\"\nc', '{\"k\": [1, 2]}', X'CAFE0001020304050607');"
        ), "{insert}");
        let update = text(Format::SqlUpdate, Some(target(DriverKind::PostgreSql)));
        assert!(
            update.contains("UPDATE \"app\".\"t\" SET \"name\" = NULL, \"data\" = NULL, \"raw\" = 10.50 WHERE \"id\" = 2;"),
            "{update}"
        );
        assert!(update.contains("'\\xCAFE0001020304050607'"), "{update}");
        let mut keyless = target(DriverKind::Sqlite);
        keyless.key.clear();
        let (columns, rows) = sample();
        assert!(to_text(
            Format::SqlUpdate,
            TextOptions::default(),
            Some(keyless),
            &columns,
            &rows
        )
        .is_err());
        assert!(to_text(
            Format::SqlInsert,
            TextOptions::default(),
            None,
            &columns,
            &rows
        )
        .is_err());
    }

    #[test]
    fn markdown_and_html_escape_their_markup() {
        let options = TextOptions {
            null_text: "NULL".into(),
            ..TextOptions::default()
        };
        let columns = vec!["a|b".to_string()];
        let rows = vec![vec![Value::Text("x|y\n<z>".into())], vec![Value::Null]];
        let md = to_text(Format::Markdown, options.clone(), None, &columns, &rows).unwrap();
        assert_eq!(md, "| a\\|b |\n| --- |\n| x\\|y<br><z> |\n| NULL |\n");
        let page = to_text(Format::Html, options, None, &columns, &rows).unwrap();
        assert!(page.contains("<th>a|b</th>"));
        assert!(page.contains("<td>x|y<br>&lt;z&gt;</td>"));
        assert!(page.ends_with("</tbody>\n</table>\n"));
    }

    #[test]
    fn pasted_text_without_tabs_is_csv() {
        assert_eq!(
            parse_delimited("a,b\n\"1,5\",2\r\n"),
            vec![vec!["a", "b"], vec!["1,5", "2"]]
        );
        assert_eq!(parse_delimited("x\ty"), vec![vec!["x", "y"]]);
        assert!(parse_delimited("").is_empty());
    }
}
