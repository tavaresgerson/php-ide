//! Query parameters (`?`, `:name`, `$1`) asked before a run and substituted
//! into the text sent to the server.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::lexer::{tokenize, TokenKind};
use crate::Dialect;

/// One parameter in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// `:name`, `$1`, or `?1`, `?2`… for anonymous ones (by position).
    pub key: String,
    pub range: Range<usize>,
}

/// The parameters of `sql` (outside strings, comments and identifiers).
pub fn parameters(sql: &str, dialect: Dialect) -> Vec<Parameter> {
    let mut anonymous = 0;
    tokenize(sql, dialect)
        .into_iter()
        .filter(|token| token.kind == TokenKind::Parameter)
        .map(|token| {
            let text = token.text(sql);
            let key = if text == "?" {
                anonymous += 1;
                format!("?{anonymous}")
            } else {
                text.to_string()
            };
            Parameter {
                key,
                range: token.range,
            }
        })
        .collect()
}

/// The distinct keys, in order of first appearance (what the dialog asks).
pub fn distinct_keys(parameters: &[Parameter]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for parameter in parameters {
        if !keys.contains(&parameter.key) {
            keys.push(parameter.key.clone());
        }
    }
    keys
}

/// `sql` with each parameter replaced by its value, as typed (an SQL
/// expression: `'text'`, `42`, `NULL`). A parameter without a value stays.
pub fn substitute(
    sql: &str,
    parameters: &[Parameter],
    values: &BTreeMap<String, String>,
) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut at = 0;
    for parameter in parameters {
        let Some(value) = values.get(&parameter.key) else {
            continue;
        };
        out.push_str(&sql[at..parameter.range.start]);
        out.push_str(value);
        at = parameter.range.end;
    }
    out.push_str(&sql[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_substitution() {
        let sql =
            "SELECT * FROM t WHERE a = :id AND b = ? AND c = ? AND d = :id AND e = '?' -- :no";
        let found = parameters(sql, Dialect::MySql);
        assert_eq!(
            found.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(),
            [":id", "?1", "?2", ":id"]
        );
        assert_eq!(distinct_keys(&found), [":id", "?1", "?2"]);
        let values = BTreeMap::from([
            (":id".to_string(), "7".to_string()),
            ("?1".to_string(), "'x'".to_string()),
            ("?2".to_string(), "NULL".to_string()),
        ]);
        assert_eq!(
            substitute(sql, &found, &values),
            "SELECT * FROM t WHERE a = 7 AND b = 'x' AND c = NULL AND d = 7 AND e = '?' -- :no"
        );
    }

    #[test]
    fn postgres_numbered_parameters_and_casts() {
        let sql = "SELECT $1::int, $2, x::text FROM f($1) WHERE body = $$ $3 $$";
        let found = parameters(sql, Dialect::PostgreSql);
        assert_eq!(distinct_keys(&found), ["$1", "$2"]);
        // Outside PostgreSQL `$1` is not a parameter.
        assert!(parameters("SELECT $1", Dialect::MySql).is_empty());
    }
}
