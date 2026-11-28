//! Splitting SQL text into statements — the one splitter used by the console,
//! scripts and the editor (which statement is under the caret).
//!
//! Comments inside a statement are kept (optimizer hints such as
//! `/*+ INDEX(t i) */` and MySQL `/*! … */` must reach the server); comments
//! and blank space before and after a statement are not part of it, so a
//! statement always starts with code. A chunk with only comments is no
//! statement at all.
//!
//! Dialect rules:
//! - all: `'…'`, `"…"` and `` `…` `` quotes (doubled quote escapes), `-- …` and
//!   `/* … */` comments, `;` terminator;
//! - PostgreSQL: dollar quoting (`$$ … $$`, `$tag$ … $tag$`) and nested block
//!   comments;
//! - MySQL/MariaDB: `# …` comments, backslash escapes in strings, `/*! … */`
//!   (executable comments are code) and the client's `DELIMITER` command.

use std::ops::Range;

use crate::contracts::DriverKind;

/// Byte ranges of each statement in `sql`, without the terminator.
pub fn statement_ranges(sql: &str, kind: DriverKind) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let postgres = kind == DriverKind::PostgreSql;
    let mysql = kind == DriverKind::MySql;
    let mut ranges = Vec::new();
    let mut delimiter = String::from(";");
    // First and one-past-last byte of code in the current statement.
    let mut code: Option<(usize, usize)> = None;
    let mut index = 0;
    let mark = |code: &mut Option<(usize, usize)>, start: usize, end: usize| {
        *code = Some(match *code {
            Some((first, _)) => (first, end),
            None => (start, end),
        });
    };
    while index < bytes.len() {
        let rest = &bytes[index..];
        if mysql && code.is_none() && at_line_start(bytes, index) {
            if let Some(new) = delimiter_command(sql, index) {
                if let Some(value) = new.value {
                    delimiter = value;
                }
                index = new.next;
                continue;
            }
        }
        if rest.starts_with(delimiter.as_bytes()) {
            if let Some((first, last)) = code.take() {
                ranges.push(first..last);
            }
            index += delimiter.len();
            continue;
        }
        match bytes[index] {
            b'-' if rest.starts_with(b"--") => index = line_end(bytes, index),
            b'#' if mysql => index = line_end(bytes, index),
            b'/' if rest.starts_with(b"/*") => {
                let end = block_comment_end(bytes, index, postgres);
                if mysql && rest.starts_with(b"/*!") {
                    // Executable comment: runs on MySQL, so it is code.
                    mark(&mut code, index, end);
                }
                index = end;
            }
            quote @ (b'\'' | b'"' | b'`') => {
                let end = quote_end(bytes, index, quote, mysql && quote != b'`');
                mark(&mut code, index, end);
                index = end;
            }
            b'$' if postgres => match dollar_quote_end(sql, index) {
                Some(end) => {
                    mark(&mut code, index, end);
                    index = end;
                }
                None => {
                    mark(&mut code, index, index + 1);
                    index += 1;
                }
            },
            byte if byte.is_ascii_whitespace() => index += 1,
            _ => {
                // Bytes of a multi-byte character all land here, so the range
                // always ends on a character boundary.
                mark(&mut code, index, index + 1);
                index += 1;
            }
        }
    }
    if let Some((first, last)) = code {
        ranges.push(first..last);
    }
    ranges
}

/// The statements of `sql`, as text.
pub fn split_statements(sql: &str, kind: DriverKind) -> Vec<String> {
    statement_ranges(sql, kind)
        .into_iter()
        .map(|range| sql[range].to_string())
        .collect()
}

/// The statement under (or right before) byte offset `caret`: inside a
/// statement, or after it on the same stretch before the next one starts.
pub fn statement_at(sql: &str, kind: DriverKind, caret: usize) -> Option<Range<usize>> {
    let ranges = statement_ranges(sql, kind);
    ranges
        .iter()
        .find(|range| range.contains(&caret) || range.end == caret)
        .or_else(|| ranges.iter().rev().find(|range| range.end <= caret))
        .or_else(|| ranges.first())
        .cloned()
}

fn at_line_start(bytes: &[u8], index: usize) -> bool {
    bytes[..index]
        .iter()
        .rev()
        .take_while(|byte| **byte != b'\n')
        .all(|byte| *byte == b' ' || *byte == b'\t' || *byte == b'\r')
}

struct DelimiterCommand {
    value: Option<String>,
    next: usize,
}

/// `DELIMITER <token>` on its own line (a mysql client command, never sent).
fn delimiter_command(sql: &str, index: usize) -> Option<DelimiterCommand> {
    const WORD: &str = "delimiter";
    let line = &sql[index..line_end(sql.as_bytes(), index)];
    let head = line.get(..WORD.len())?;
    if !head.eq_ignore_ascii_case(WORD) {
        return None;
    }
    let tail = &line[WORD.len()..];
    if !tail.starts_with([' ', '\t']) {
        return None;
    }
    let value = tail.split_whitespace().next().map(str::to_string);
    Some(DelimiterCommand {
        value,
        next: index + line.len(),
    })
}

/// Index of the `\n` ending the line (or the end of the text).
fn line_end(bytes: &[u8], index: usize) -> usize {
    bytes[index..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |at| index + at)
}

/// One past the end of a `/* … */` comment (unterminated: end of text).
fn block_comment_end(bytes: &[u8], index: usize, nested: bool) -> usize {
    let mut depth = 0usize;
    let mut at = index;
    while at + 1 < bytes.len() {
        if bytes[at] == b'/' && bytes[at + 1] == b'*' {
            if depth == 0 || nested {
                depth += 1;
            }
            at += 2;
        } else if bytes[at] == b'*' && bytes[at + 1] == b'/' {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    bytes.len()
}

/// One past the closing quote (unterminated: end of text). A doubled quote is
/// an escaped quote; with `backslash`, so is `\'`.
fn quote_end(bytes: &[u8], index: usize, quote: u8, backslash: bool) -> usize {
    let mut at = index + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if backslash => at += 2,
            byte if byte == quote => {
                if bytes.get(at + 1) == Some(&quote) {
                    at += 2;
                } else {
                    return at + 1;
                }
            }
            _ => at += 1,
        }
    }
    bytes.len()
}

/// One past a PostgreSQL dollar-quoted string starting at `index`, or `None`
/// when the `$` does not open one (`$1` parameters, `a$b` identifiers).
fn dollar_quote_end(sql: &str, index: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    if index > 0 && is_ident(bytes[index - 1]) {
        return None;
    }
    let tag_len = bytes[index + 1..]
        .iter()
        .position(|byte| !is_ident(*byte))
        .unwrap_or(bytes.len() - index - 1);
    if bytes.get(index + 1 + tag_len) != Some(&b'$') {
        return None;
    }
    if tag_len > 0 && bytes[index + 1].is_ascii_digit() {
        return None;
    }
    let tag = &sql[index..index + tag_len + 2];
    let body = index + tag.len();
    Some(
        sql[body..]
            .find(tag)
            .map_or(sql.len(), |at| body + at + tag.len()),
    )
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: DriverKind = DriverKind::PostgreSql;
    const MY: DriverKind = DriverKind::MySql;
    const LITE: DriverKind = DriverKind::Sqlite;

    #[test]
    fn quotes_comments_and_terminators() {
        let sql = "select ';' as x; -- note; end\nselect 'it''s;ok'; /* block; */ select `a;b`";
        assert_eq!(
            split_statements(sql, LITE),
            ["select ';' as x", "select 'it''s;ok'", "select `a;b`"]
        );
        assert!(split_statements("", LITE).is_empty());
        assert!(split_statements(" -- only a comment\n/* and this */ ;", LITE).is_empty());
    }

    #[test]
    fn comments_inside_a_statement_are_kept() {
        assert_eq!(
            split_statements("SELECT /*+ INDEX(t i) */ a -- why\nFROM t; -- after", MY),
            ["SELECT /*+ INDEX(t i) */ a -- why\nFROM t"]
        );
        assert_eq!(
            split_statements("/*!40101 SET NAMES utf8 */;\nSELECT 1", MY),
            ["/*!40101 SET NAMES utf8 */", "SELECT 1"]
        );
    }

    #[test]
    fn postgres_dollar_quotes_and_nested_comments() {
        let function = "CREATE FUNCTION f() RETURNS int AS $$ SELECT 1; $$ LANGUAGE sql";
        let tagged = "DO $body$ BEGIN RAISE NOTICE '$$;'; END $body$";
        let sql = format!("{function};\n{tagged};\nSELECT $1; /* a /* b; */ c; */ SELECT a$b");
        assert_eq!(
            split_statements(&sql, PG),
            [function, tagged, "SELECT $1", "SELECT a$b"]
        );
        // Outside PostgreSQL, `$` is ordinary text.
        assert_eq!(split_statements("SELECT '$$'; SELECT 2", MY).len(), 2);
    }

    #[test]
    fn mysql_hash_comments_backslashes_and_delimiter() {
        assert_eq!(
            split_statements("SELECT 'a\\';b'; # c;\nSELECT 2", MY),
            ["SELECT 'a\\';b'", "SELECT 2"]
        );
        // `#` is an operator in PostgreSQL, not a comment.
        assert_eq!(split_statements("SELECT 5 # 3; SELECT 1", PG).len(), 2);
        let procedure = "CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END";
        let sql = format!("DELIMITER //\n{procedure} //\nDELIMITER ;\nSELECT 3;");
        assert_eq!(split_statements(&sql, MY), [procedure, "SELECT 3"]);
    }

    #[test]
    fn multibyte_text_keeps_char_boundaries() {
        let sql = "SELECT 'ação'; SELECT ção";
        let ranges = statement_ranges(sql, LITE);
        assert_eq!(&sql[ranges[0].clone()], "SELECT 'ação'");
        assert_eq!(&sql[ranges[1].clone()], "SELECT ção");
    }

    #[test]
    fn statement_under_the_caret() {
        let sql = "SELECT 1;\nSELECT ';';\n\nSELECT 3";
        let at = |caret| statement_at(sql, LITE, caret).map(|range| &sql[range]);
        assert_eq!(at(0), Some("SELECT 1"));
        assert_eq!(at(8), Some("SELECT 1"), "right after the code");
        assert_eq!(at(9), Some("SELECT 1"), "on the terminator line");
        assert_eq!(at(14), Some("SELECT ';'"));
        assert_eq!(at(sql.len()), Some("SELECT 3"));
        assert_eq!(statement_at("", LITE, 0), None);
    }
}
