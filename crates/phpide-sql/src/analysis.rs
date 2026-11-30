//! What a statement does, from its tokens: whether it only reads (read-only
//! data sources run nothing else) and whether it updates or deletes every
//! row (asked before running).

use crate::lexer::{tokenize, TokenKind};
use crate::Dialect;

/// A code word of a statement, lower case, with its parenthesis depth.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    text: String,
    depth: usize,
}

/// Words and `=` signs (as the word `"="`) of a statement, with their depth.
fn words(sql: &str, dialect: Dialect) -> Vec<Word> {
    let mut depth = 0usize;
    let mut words = Vec::new();
    for token in tokenize(sql, dialect) {
        let text = token.text(sql);
        match token.kind {
            TokenKind::Word => words.push(Word {
                text: text.to_ascii_lowercase(),
                depth,
            }),
            TokenKind::Punct if text == "(" => depth += 1,
            TokenKind::Punct if text == ")" => depth = depth.saturating_sub(1),
            TokenKind::Punct if text == "=" => words.push(Word {
                text: "=".into(),
                depth,
            }),
            _ => {}
        }
    }
    words
}

/// The first keyword of the statement, lower case (`select`, `update`…).
pub fn first_keyword(sql: &str, dialect: Dialect) -> Option<String> {
    words(sql, dialect).into_iter().next().map(|word| word.text)
}

/// Whether the statement has `word` (lower case) outside parentheses.
pub fn has_top_level_word(sql: &str, dialect: Dialect, word: &str) -> bool {
    words(sql, dialect)
        .iter()
        .any(|w| w.depth == 0 && w.text == word)
}

const WRITES: [&str; 12] = [
    "insert", "update", "delete", "merge", "replace", "upsert", "create", "drop", "alter",
    "truncate", "grant", "revoke",
];

/// The main verb after a `WITH` clause (CTE bodies are in parentheses).
fn main_verb(words: &[Word]) -> Option<&str> {
    words
        .iter()
        .filter(|word| word.depth == 0)
        .map(|word| word.text.as_str())
        .find(|text| {
            matches!(
                *text,
                "select" | "values" | "table" | "insert" | "update" | "delete" | "merge"
            )
        })
}

/// Whether the statement only reads data (or only changes the session:
/// transactions, `SET`, `USE`). Unknown statements are writes.
pub fn is_read_only(sql: &str, dialect: Dialect) -> bool {
    let words = words(sql, dialect);
    let Some(first) = words.first().map(|word| word.text.as_str()) else {
        return true;
    };
    let second = words.get(1).map(|word| word.text.as_str());
    let top = |text: &str| words.iter().any(|w| w.depth == 0 && w.text == text);
    match first {
        // `SELECT … INTO new_table` (PostgreSQL) and `INTO OUTFILE` (MySQL)
        // write; `FOR UPDATE` only locks.
        "select" | "values" | "table" => !top("into"),
        "with" => {
            // Data-modifying CTEs (PostgreSQL) put the verb in parentheses.
            let modifies = words.iter().enumerate().any(|(index, word)| {
                let locked = index > 0 && matches!(words[index - 1].text.as_str(), "for" | "key");
                matches!(word.text.as_str(), "insert" | "delete" | "merge")
                    || (word.text == "update" && !locked)
            });
            !modifies && main_verb(&words) == Some("select") && !top("into")
        }
        "show" | "describe" | "desc" => true,
        // ClickHouse `EXISTS TABLE t`.
        "exists" => dialect == Dialect::ClickHouse,
        // EXPLAIN ANALYZE runs the statement.
        "explain" => {
            let analyze = words
                .iter()
                .any(|w| w.text == "analyze" || w.text == "analyse");
            !analyze || !words.iter().any(|w| WRITES.contains(&w.text.as_str()))
        }
        // `PRAGMA x = 1` changes the database; `PRAGMA table_info(t)` reads.
        "pragma" => !top("="),
        // A PL/SQL block (Oracle) or a `BEGIN … END` block (SQL Server) runs
        // statements; `BEGIN TRAN` only opens a transaction.
        "begin" if dialect == Dialect::Oracle => false,
        "begin" if dialect == Dialect::SqlServer => {
            matches!(second, Some("tran" | "transaction" | "distributed"))
        }
        "save" => dialect == Dialect::SqlServer,
        "begin" | "start" | "commit" | "rollback" | "end" | "savepoint" | "release" | "use" => true,
        // Oracle `ALTER SESSION SET …` (the schema in use) changes the session.
        "alter" => second == Some("session"),
        "set" => !matches!(second, Some("global" | "persist" | "persist_only")),
        _ => false,
    }
}

/// `Some("UPDATE")` or `Some("DELETE")` when the statement changes every row
/// of a table: no `WHERE` at the top level.
pub fn unbounded_write(sql: &str, dialect: Dialect) -> Option<&'static str> {
    let words = words(sql, dialect);
    let verb = match words.first().map(|word| word.text.as_str()) {
        Some("with") => main_verb(&words)?,
        Some(first) => first,
        None => return None,
    };
    let label = match verb {
        "update" => "UPDATE",
        "delete" => "DELETE",
        _ => return None,
    };
    let start = words
        .iter()
        .position(|word| word.depth == 0 && word.text == verb)?;
    let filtered = words[start..]
        .iter()
        .any(|word| word.depth == 0 && word.text == "where");
    (!filtered).then_some(label)
}

/// How the statement changes the session's transaction: `Some(true)` when
/// one is open after it, `Some(false)` when none is, `None` when it does not
/// touch it. MySQL commits implicitly before DDL.
pub fn transaction_effect(sql: &str, dialect: Dialect) -> Option<bool> {
    let words = words(sql, dialect);
    let first = words.first()?.text.as_str();
    let second = words.get(1).map(|word| word.text.as_str());
    match first {
        // A PL/SQL block; transactions start with the first change.
        "begin" if dialect == Dialect::Oracle => None,
        "begin" if dialect == Dialect::SqlServer => {
            matches!(second, Some("tran" | "transaction" | "distributed")).then_some(true)
        }
        // `ROLLBACK TRAN name` goes back to a savepoint.
        "rollback"
            if dialect == Dialect::SqlServer
                && matches!(second, Some("tran" | "transaction"))
                && words.len() > 2 =>
        {
            None
        }
        "begin" | "start" => Some(true),
        "commit" | "end" | "abort" => Some(words.iter().any(|w| w.text == "chain")),
        "rollback" if second == Some("to") => None,
        "rollback" => Some(words.iter().any(|w| w.text == "chain")),
        "create" | "alter" | "drop" | "truncate" | "rename" | "grant" | "revoke"
            if matches!(dialect, Dialect::MySql | Dialect::Oracle)
                && !(first == "alter" && second == Some("session")) =>
        {
            Some(false)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::PostgreSql;
    const MY: Dialect = Dialect::MySql;

    #[test]
    fn reads_and_writes() {
        for sql in [
            "SELECT * FROM t FOR UPDATE",
            "with x as (select 1) select * from x",
            "VALUES (1)",
            "SHOW TABLES",
            "EXPLAIN DELETE FROM t",
            "EXPLAIN ANALYZE SELECT 1",
            "PRAGMA table_info(t)",
            "BEGIN",
            "SET search_path TO app",
            "-- note\nSELECT 'drop table'",
        ] {
            assert!(is_read_only(sql, PG), "{sql}");
        }
        for sql in [
            "UPDATE t SET a = 1",
            "with d as (delete from t returning *) select * from d",
            "SELECT * INTO copy FROM t",
            "EXPLAIN ANALYZE DELETE FROM t",
            "EXPLAIN (ANALYZE, BUFFERS) UPDATE t SET a = 1",
            "PRAGMA user_version = 3",
            "CREATE TABLE t (id int)",
            "SET GLOBAL max_connections = 10",
            "CALL p()",
        ] {
            assert!(!is_read_only(sql, MY), "{sql}");
        }
    }

    #[test]
    fn transaction_control() {
        assert_eq!(transaction_effect("BEGIN", PG), Some(true));
        assert_eq!(transaction_effect("start transaction", MY), Some(true));
        assert_eq!(transaction_effect("COMMIT", PG), Some(false));
        assert_eq!(transaction_effect("ROLLBACK TO SAVEPOINT a", PG), None);
        assert_eq!(transaction_effect("COMMIT AND CHAIN", PG), Some(true));
        assert_eq!(
            transaction_effect("CREATE TABLE t (id int)", MY),
            Some(false)
        );
        assert_eq!(transaction_effect("CREATE TABLE t (id int)", PG), None);
        assert_eq!(transaction_effect("SELECT 1", PG), None);
    }

    #[test]
    fn sqlserver_oracle_and_clickhouse_statements() {
        let ms = Dialect::SqlServer;
        let ora = Dialect::Oracle;
        assert!(is_read_only("BEGIN TRAN", ms));
        assert!(!is_read_only("BEGIN DELETE FROM t END", ms));
        assert!(!is_read_only("BEGIN DELETE FROM t; END;", ora));
        assert!(!is_read_only("SELECT * INTO #copy FROM t", ms));
        assert!(!is_read_only("EXEC sp_who", ms));
        assert!(is_read_only("ALTER SESSION SET CURRENT_SCHEMA = app", ora));
        assert!(is_read_only("EXISTS TABLE t", Dialect::ClickHouse));
        assert_eq!(transaction_effect("BEGIN TRANSACTION", ms), Some(true));
        assert_eq!(transaction_effect("BEGIN SELECT 1 END", ms), None);
        assert_eq!(transaction_effect("COMMIT TRAN", ms), Some(false));
        assert_eq!(transaction_effect("ROLLBACK TRAN before_update", ms), None);
        assert_eq!(transaction_effect("ROLLBACK", ms), Some(false));
        assert_eq!(transaction_effect("BEGIN NULL; END;", ora), None);
        assert_eq!(
            transaction_effect("CREATE TABLE t (id int)", ora),
            Some(false)
        );
        assert_eq!(
            transaction_effect("ALTER SESSION SET CURRENT_SCHEMA = app", ora),
            None
        );
        assert_eq!(transaction_effect("CREATE TABLE t (id int)", ms), None);
    }

    #[test]
    fn updates_and_deletes_without_where() {
        assert_eq!(unbounded_write("UPDATE t SET a = 1", PG), Some("UPDATE"));
        assert_eq!(unbounded_write("delete from t", PG), Some("DELETE"));
        assert_eq!(
            unbounded_write("WITH x AS (SELECT 1 WHERE true) DELETE FROM t", PG),
            Some("DELETE")
        );
        assert_eq!(
            unbounded_write("UPDATE t SET a = (SELECT b FROM u WHERE u.id = 1)", PG),
            Some("UPDATE"),
            "a WHERE in a subquery does not filter the update"
        );
        assert_eq!(unbounded_write("UPDATE t SET a = 1 WHERE id = 2", PG), None);
        assert_eq!(unbounded_write("DELETE FROM t WHERE true", MY), None);
        assert_eq!(unbounded_write("SELECT 1", MY), None);
        assert_eq!(
            first_keyword("  /* x */ Insert into t values (1)", MY).as_deref(),
            Some("insert")
        );
        assert!(has_top_level_word(
            "INSERT INTO t VALUES (1) RETURNING id",
            PG,
            "returning"
        ));
    }
}
