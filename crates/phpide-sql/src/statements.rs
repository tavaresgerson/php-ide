//! Splitting SQL text into statements — the one splitter used by the console,
//! scripts and the editor (structure, which statement is under the caret).
//!
//! Comments inside a statement are kept (optimizer hints such as
//! `/*+ INDEX(t i) */` and MySQL `/*! … */` must reach the server); comments
//! and blank space before and after a statement are not part of it, so a
//! statement always starts with code. A chunk with only comments is no
//! statement at all. The lexical rules are the lexer's ([`crate::lexer`]).

use std::ops::Range;

use crate::lexer::{tokenize, TokenKind};
use crate::Dialect;

/// Byte ranges of each statement in `sql`, without the terminator.
pub fn statement_ranges(sql: &str, dialect: Dialect) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    // First and one-past-last byte of code in the current statement.
    let mut code: Option<(usize, usize)> = None;
    for token in tokenize(sql, dialect) {
        match token.kind {
            TokenKind::Terminator => {
                if let Some((first, last)) = code.take() {
                    ranges.push(first..last);
                }
            }
            kind if kind.is_code() => {
                code = Some(match code {
                    Some((first, _)) => (first, token.range.end),
                    None => (token.range.start, token.range.end),
                });
            }
            _ => {}
        }
    }
    if let Some((first, last)) = code {
        ranges.push(first..last);
    }
    ranges
}

/// The statements of `sql`, as text.
pub fn split_statements(sql: &str, dialect: Dialect) -> Vec<String> {
    statement_ranges(sql, dialect)
        .into_iter()
        .map(|range| sql[range].to_string())
        .collect()
}

/// The statement under (or right before) byte offset `caret`: inside a
/// statement, or after it on the same stretch before the next one starts.
pub fn statement_at(sql: &str, dialect: Dialect, caret: usize) -> Option<Range<usize>> {
    let ranges = statement_ranges(sql, dialect);
    ranges
        .iter()
        .find(|range| range.contains(&caret) || range.end == caret)
        .or_else(|| ranges.iter().rev().find(|range| range.end <= caret))
        .or_else(|| ranges.first())
        .cloned()
}

/// What Execute runs with the caret at `caret` and no selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaretTarget {
    /// No statement in the text.
    Nothing,
    /// The statement the caret is in, or right after it on the same line.
    Statement(Range<usize>),
    /// The caret is between statements: the one before, the one after.
    Between(Option<Range<usize>>, Option<Range<usize>>),
}

/// The statement Execute should run for `caret`, or the two candidates when
/// the caret sits between statements (asked, as in the JetBrains IDEs).
pub fn caret_target(sql: &str, dialect: Dialect, caret: usize) -> CaretTarget {
    let ranges = statement_ranges(sql, dialect);
    if ranges.is_empty() {
        return CaretTarget::Nothing;
    }
    if let Some(range) = ranges
        .iter()
        .find(|range| range.start <= caret && caret <= range.end)
    {
        return CaretTarget::Statement(range.clone());
    }
    let before = ranges.iter().rev().find(|range| range.end < caret).cloned();
    let after = ranges.iter().find(|range| range.start > caret).cloned();
    // Right after a statement on its own line (`SELECT 1;|`): that one.
    if let Some(range) = &before {
        let gap = &sql[range.end..caret];
        if !gap.contains('\n') {
            return CaretTarget::Statement(range.clone());
        }
    }
    match (before, after) {
        (Some(only), None) | (None, Some(only)) => CaretTarget::Statement(only),
        (before, after) => CaretTarget::Between(before, after),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::PostgreSql;
    const MY: Dialect = Dialect::MySql;
    const LITE: Dialect = Dialect::Standard;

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
    fn sqlserver_batches_and_blocks() {
        let procedure = "CREATE PROCEDURE p AS\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND";
        let block = "IF 1 = 1 BEGIN SELECT CASE WHEN 1 = 1 THEN 1 END; SELECT 3; END";
        let sql = format!(
            "CREATE TABLE t (id int);\nGO\n{procedure}\nGO\n{block};\n\
             BEGIN TRAN; UPDATE t SET id = 1; COMMIT\ngo 2\nSELECT [a;b] FROM t -- GO\n"
        );
        assert_eq!(
            split_statements(&sql, Dialect::SqlServer),
            [
                "CREATE TABLE t (id int)",
                procedure,
                block,
                "BEGIN TRAN",
                "UPDATE t SET id = 1",
                "COMMIT",
                "SELECT [a;b] FROM t",
            ]
        );
        // A procedure without BEGIN … END runs to the GO; `GOTO` is code.
        assert_eq!(
            split_statements(
                "CREATE OR ALTER PROC q AS SELECT 1; GOTO done; done: SELECT 2\nGO\nSELECT 3",
                Dialect::SqlServer
            ),
            [
                "CREATE OR ALTER PROC q AS SELECT 1; GOTO done; done: SELECT 2",
                "SELECT 3"
            ]
        );
    }

    #[test]
    fn oracle_plsql_runs_to_the_slash() {
        let block = "BEGIN\n  UPDATE t SET a = 1;\n  COMMIT;\nEND;";
        let package =
            "CREATE OR REPLACE PACKAGE BODY pkg AS\n  PROCEDURE p IS BEGIN NULL; END;\nEND pkg;";
        let sql = format!(
            "SELECT 'a;b' FROM dual;\n{block}\n/\n{package}\n/\nSELECT 10\n  / 2 FROM dual\n/\n\
             SELECT q'[x;y]' FROM dual"
        );
        assert_eq!(
            split_statements(&sql, Dialect::Oracle),
            [
                "SELECT 'a;b' FROM dual",
                block,
                package,
                "SELECT 10\n  / 2 FROM dual",
                "SELECT q'[x;y]' FROM dual",
            ]
        );
        assert_eq!(
            split_statements("DECLARE x NUMBER; BEGIN x := 1; END;", Dialect::Oracle),
            ["DECLARE x NUMBER; BEGIN x := 1; END;"]
        );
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

    #[test]
    fn caret_between_statements_is_ambiguous() {
        let sql = "SELECT 1;\n\nSELECT 2;\n";
        let text = |range: &Range<usize>| &sql[range.clone()];
        let target = |caret| caret_target(sql, LITE, caret);
        assert!(matches!(target(3), CaretTarget::Statement(r) if text(&r) == "SELECT 1"));
        assert!(matches!(target(9), CaretTarget::Statement(r) if text(&r) == "SELECT 1"));
        match target(10) {
            CaretTarget::Between(Some(before), Some(after)) => {
                assert_eq!((text(&before), text(&after)), ("SELECT 1", "SELECT 2"));
            }
            other => panic!("ambiguous expected, got {other:?}"),
        }
        assert!(matches!(target(sql.len()), CaretTarget::Statement(r) if text(&r) == "SELECT 2"));
        assert_eq!(caret_target("-- nothing", LITE, 0), CaretTarget::Nothing);
    }
}
