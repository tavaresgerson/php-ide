//! The names a statement brings into scope (tables and their aliases, CTEs,
//! derived tables) and what is expected at the caret. Works on statements
//! being typed: nothing here needs the text to parse.

use std::ops::Range;

use crate::lexer::{tokenize, TokenKind};
use crate::Dialect;

/// A code token with its parenthesis depth and, for words, lower case text.
#[derive(Debug, Clone)]
pub(crate) struct Tok {
    pub kind: TokenKind,
    pub range: Range<usize>,
    pub depth: usize,
    pub lower: String,
}

impl Tok {
    pub fn is(&self, text: &str) -> bool {
        self.lower == text
    }

    pub fn is_name(&self) -> bool {
        matches!(self.kind, TokenKind::Word | TokenKind::QuotedIdent)
    }
}

/// Code tokens (no space, comments or terminators).
pub(crate) fn code_tokens(sql: &str, dialect: Dialect) -> Vec<Tok> {
    let mut depth = 0usize;
    let mut tokens = Vec::new();
    for token in tokenize(sql, dialect) {
        if !token.kind.is_code() {
            continue;
        }
        let text = token.text(sql);
        let lower = match token.kind {
            TokenKind::Word | TokenKind::Punct => text.to_ascii_lowercase(),
            _ => String::new(),
        };
        let at = depth;
        if token.kind == TokenKind::Punct {
            if text == "(" {
                depth += 1;
            } else if text == ")" {
                depth = depth.saturating_sub(1);
            }
        }
        tokens.push(Tok {
            kind: token.kind,
            range: token.range,
            depth: if text == ")" && token.kind == TokenKind::Punct {
                depth
            } else {
                at
            },
            lower,
        });
    }
    tokens
}

/// The name a token stands for: a word as written, a quoted identifier
/// without its quotes.
pub(crate) fn name_of(sql: &str, tok: &Tok) -> String {
    let text = &sql[tok.range.clone()];
    if tok.kind == TokenKind::QuotedIdent && text.len() >= 2 {
        let quote = &text[..1];
        text[1..text.len() - 1].replace(&format!("{quote}{quote}"), quote)
    } else {
        text.to_string()
    }
}

/// Words that end a table reference instead of naming its alias.
const NOT_ALIAS: &[&str] = &[
    "where",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "outer",
    "natural",
    "on",
    "using",
    "group",
    "order",
    "limit",
    "offset",
    "set",
    "values",
    "union",
    "except",
    "intersect",
    "having",
    "window",
    "returning",
    "for",
    "fetch",
    "select",
    "from",
    "as",
    "lateral",
    "partition",
    "into",
    "default",
    "when",
    "then",
    "else",
    "end",
    "and",
    "or",
    "not",
    "is",
    "in",
    "like",
    "between",
    "by",
    "asc",
    "desc",
    "with",
    "do",
    "update",
    "delete",
    "insert",
    "straight_join",
    "only",
    "tablesample",
    "use",
    "ignore",
    "force",
    "procedure",
    "lock",
    "qualify",
];

/// Clause keywords: a comma after FROM, JOIN, ON or USING continues the
/// list of tables.
const LIST_CLAUSES: &[&str] = &[
    "select",
    "from",
    "join",
    "on",
    "using",
    "where",
    "group",
    "order",
    "having",
    "limit",
    "set",
    "values",
    "returning",
    "into",
    "union",
    "except",
    "intersect",
    "window",
    "by",
];

/// Whether the comma at `at` separates tables of a FROM list.
fn in_from_list(toks: &[Tok], at: usize) -> bool {
    let depth = toks[at].depth;
    toks[..at]
        .iter()
        .rev()
        .filter(|t| t.depth == depth)
        .find(|t| LIST_CLAUSES.contains(&t.lower.as_str()))
        .is_some_and(|t| matches!(t.lower.as_str(), "from" | "join" | "on" | "using"))
}

/// Functions whose arguments use FROM without naming a table.
const FROM_IN_ARGUMENTS: &[&str] = &["extract", "substring", "trim", "overlay", "position"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Table,
    Cte,
    /// A subquery or a function in FROM.
    Derived,
}

/// A table named in the statement.
#[derive(Debug, Clone, PartialEq)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
    /// The name's token (for the checks and Go to Declaration).
    pub range: Range<usize>,
    pub kind: RefKind,
    /// Columns known from the text (CTEs and subqueries).
    pub columns: Vec<String>,
}

impl TableRef {
    /// The name the statement uses for it: its alias, or its own name.
    pub fn visible_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scope {
    pub refs: Vec<TableRef>,
    /// `WITH` queries: name and columns.
    pub ctes: Vec<(String, Vec<String>)>,
    /// The statement's first keyword.
    pub verb: Option<String>,
}

impl Scope {
    /// The table an alias or table name refers to.
    pub fn lookup(&self, name: &str) -> Option<&TableRef> {
        self.refs
            .iter()
            .find(|r| {
                r.alias
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(name))
            })
            .or_else(|| {
                self.refs
                    .iter()
                    .find(|r| r.alias.is_none() && r.name.eq_ignore_ascii_case(name))
            })
            .or_else(|| self.refs.iter().find(|r| r.name.eq_ignore_ascii_case(name)))
    }
}

/// `name(.name)*` from `at`: the parts, their token indices and the index
/// after the chain.
fn chain(sql: &str, toks: &[Tok], at: usize) -> (Vec<String>, Vec<usize>, usize) {
    let mut parts = Vec::new();
    let mut indices = Vec::new();
    let mut i = at;
    while let Some(tok) = toks.get(i) {
        if !tok.is_name() {
            break;
        }
        parts.push(name_of(sql, tok));
        indices.push(i);
        if toks.get(i + 1).is_some_and(|t| t.is(".")) && toks.get(i + 2).is_some_and(Tok::is_name) {
            i += 2;
        } else {
            i += 1;
            break;
        }
    }
    (parts, indices, i)
}

/// Index of the `)` closing the `(` at `open`.
fn closing(toks: &[Tok], open: usize) -> usize {
    let depth = toks[open].depth;
    toks.iter()
        .enumerate()
        .skip(open + 1)
        .find(|(_, t)| t.is(")") && t.depth == depth)
        .map_or(toks.len(), |(i, _)| i)
}

/// The output columns of a query's select list (named ones only).
pub(crate) fn select_columns(sql: &str, dialect: Dialect) -> Vec<String> {
    let toks = code_tokens(sql, dialect);
    let Some(start) = toks.iter().position(|t| t.depth == 0 && t.is("select")) else {
        return Vec::new();
    };
    let mut columns = Vec::new();
    let mut item: Vec<&Tok> = Vec::new();
    let finish = |item: &mut Vec<&Tok>, columns: &mut Vec<String>| {
        if let Some(last) = item.last() {
            if last.is_name() && !(item.len() == 1 && last.is("distinct")) {
                columns.push(name_of(sql, last));
            }
        }
        item.clear();
    };
    for tok in &toks[start + 1..] {
        if tok.depth == 0 && (tok.is("from") || tok.is("into") || tok.is("where")) {
            break;
        }
        if tok.depth == 0 && tok.is(",") {
            finish(&mut item, &mut columns);
        } else if !(item.is_empty() && (tok.is("distinct") || tok.is("all"))) {
            item.push(tok);
        }
    }
    finish(&mut item, &mut columns);
    columns
}

fn alias_at(sql: &str, toks: &[Tok], at: usize) -> (Option<String>, usize) {
    match toks.get(at) {
        Some(tok) if tok.is("as") => match toks.get(at + 1) {
            Some(name) if name.is_name() => (Some(name_of(sql, name)), at + 2),
            _ => (None, at + 1),
        },
        Some(tok) if tok.is_name() && !NOT_ALIAS.contains(&tok.lower.as_str()) => {
            (Some(name_of(sql, tok)), at + 1)
        }
        _ => (None, at),
    }
}

/// The tables, aliases and CTEs of one statement.
pub fn scope(sql: &str, dialect: Dialect) -> Scope {
    let toks = code_tokens(sql, dialect);
    let mut scope = Scope {
        verb: toks
            .first()
            .filter(|t| t.kind == TokenKind::Word)
            .map(|t| t.lower.clone()),
        ..Scope::default()
    };
    // WITH name [(columns)] AS [NOT] [MATERIALIZED] (query), …
    if toks.first().is_some_and(|t| t.is("with")) {
        let mut i = 1;
        if toks.get(i).is_some_and(|t| t.is("recursive")) {
            i += 1;
        }
        while let Some(name) = toks.get(i).filter(|t| t.is_name()) {
            let name = name_of(sql, name);
            i += 1;
            let mut columns = Vec::new();
            if toks.get(i).is_some_and(|t| t.is("(")) {
                let end = closing(&toks, i);
                columns = toks[i + 1..end.min(toks.len())]
                    .iter()
                    .filter(|t| t.is_name())
                    .map(|t| name_of(sql, t))
                    .collect();
                i = end + 1;
            }
            if !toks.get(i).is_some_and(|t| t.is("as")) {
                break;
            }
            i += 1;
            while toks
                .get(i)
                .is_some_and(|t| t.is("not") || t.is("materialized"))
            {
                i += 1;
            }
            if !toks.get(i).is_some_and(|t| t.is("(")) {
                break;
            }
            let end = closing(&toks, i);
            if columns.is_empty() {
                let body_end = toks.get(end).map_or(sql.len(), |t| t.range.start);
                columns = select_columns(&sql[toks[i].range.end..body_end], dialect);
            }
            scope.ctes.push((name, columns));
            i = end + 1;
            if toks.get(i).is_some_and(|t| t.is(",")) {
                i += 1;
            } else {
                break;
            }
        }
    }
    // The word before each `(`, to skip `EXTRACT(x FROM y)`.
    let mut openers: Vec<String> = Vec::new();
    let verb = scope.verb.clone().unwrap_or_default();
    // Tokens already read as part of a list of tables.
    let mut consumed = 0;
    let mut i = 0;
    while i < toks.len() {
        let tok = &toks[i];
        if tok.is("(") {
            let before = i
                .checked_sub(1)
                .map(|b| toks[b].lower.clone())
                .unwrap_or_default();
            openers.truncate(tok.depth);
            openers.push(before);
        }
        let previous = i
            .checked_sub(1)
            .map(|b| toks[b].lower.as_str())
            .unwrap_or("");
        let starts = tok.kind == TokenKind::Word
            && match tok.lower.as_str() {
                "from" => {
                    let in_arguments = tok.depth > 0
                        && openers
                            .get(tok.depth - 1)
                            .is_some_and(|w| FROM_IN_ARGUMENTS.contains(&w.as_str()));
                    !in_arguments && previous != "distinct"
                }
                "join" | "update" => true,
                "into" => matches!(verb.as_str(), "insert" | "replace" | "merge"),
                "table" => matches!(previous, "alter" | "drop" | "truncate" | "lock"),
                _ => false,
            }
            || (tok.is(",") && i >= consumed && in_from_list(&toks, i));
        if !starts {
            i += 1;
            continue;
        }
        let list = tok.is("from") || tok.is(",");
        // `INSERT INTO t (a, b)` lists columns; DDL names no alias.
        let columns_follow = tok.is("into");
        let no_alias = tok.is("table") || tok.is("into");
        let mut j = i + 1;
        loop {
            while toks.get(j).is_some_and(|t| t.is("only") || t.is("lateral")) {
                j += 1;
            }
            let Some(next) = toks.get(j) else {
                break;
            };
            if next.is("(") {
                // A subquery.
                let end = closing(&toks, j);
                let body_end = toks.get(end).map_or(sql.len(), |t| t.range.start);
                let columns = select_columns(&sql[next.range.end..body_end], dialect);
                let (alias, after) = alias_at(sql, &toks, end + 1);
                if let Some(alias) = alias {
                    scope.refs.push(TableRef {
                        schema: None,
                        name: alias.clone(),
                        alias: Some(alias),
                        range: next.range.clone(),
                        kind: RefKind::Derived,
                        columns,
                    });
                }
                j = after;
            } else if next.is_name()
                && !(next.kind == TokenKind::Word && NOT_ALIAS.contains(&next.lower.as_str()))
            {
                let (parts, indices, after) = chain(sql, &toks, j);
                let name_tok = &toks[*indices.last().unwrap()];
                if !columns_follow && toks.get(after).is_some_and(|t| t.is("(")) {
                    // A function returning rows: `generate_series(1, 9) n`.
                    let end = closing(&toks, after);
                    let (alias, next_at) = alias_at(sql, &toks, end + 1);
                    if let Some(alias) = alias {
                        scope.refs.push(TableRef {
                            schema: None,
                            name: alias.clone(),
                            alias: Some(alias),
                            range: name_tok.range.clone(),
                            kind: RefKind::Derived,
                            columns: Vec::new(),
                        });
                    }
                    j = next_at;
                } else {
                    let name = parts.last().cloned().unwrap_or_default();
                    let schema = (parts.len() > 1).then(|| parts[parts.len() - 2].clone());
                    let cte = scope
                        .ctes
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(&name))
                        .filter(|_| schema.is_none());
                    let (alias, next_at) = if no_alias {
                        (None, after)
                    } else {
                        alias_at(sql, &toks, after)
                    };
                    scope.refs.push(TableRef {
                        schema,
                        name,
                        alias,
                        range: name_tok.range.clone(),
                        kind: if cte.is_some() {
                            RefKind::Cte
                        } else {
                            RefKind::Table
                        },
                        columns: cte.map(|(_, c)| c.clone()).unwrap_or_default(),
                    });
                    j = next_at;
                }
            } else {
                break;
            }
            if list && toks.get(j).is_some_and(|t| t.is(",")) {
                j += 1;
            } else {
                break;
            }
        }
        consumed = consumed.max(j);
        i += 1;
    }
    scope
}

/// What the caret expects.
#[derive(Debug, Clone, PartialEq)]
pub enum Context {
    /// The start of a statement.
    Statement,
    /// A table (after FROM, JOIN, UPDATE, INTO, TABLE).
    Table { join: bool },
    /// After `qualifier.`: a table's columns or a schema's tables.
    Member(Vec<String>),
    /// An expression: columns, functions, operators.
    Expression,
    /// After `ON`: a join condition.
    JoinCondition,
    /// Columns of the table an INSERT lists.
    InsertColumns,
    /// After a name or a value: the next clause.
    Clause,
    /// Naming something (after AS): nothing to offer.
    Naming,
}

/// The word at the caret and what it should be.
#[derive(Debug, Clone, PartialEq)]
pub struct Caret {
    /// Byte where the word being typed starts.
    pub word_start: usize,
    pub word: String,
    pub context: Context,
}

const EXPRESSION_AFTER: &[&str] = &[
    "select",
    "where",
    "and",
    "or",
    "not",
    "by",
    "set",
    "having",
    "when",
    "then",
    "else",
    "case",
    "in",
    "is",
    "like",
    "ilike",
    "between",
    "distinct",
    "returning",
    "using",
    "limit",
    "offset",
    "all",
    "any",
    "some",
    "exists",
    "row",
    "over",
    "partition",
    "elseif",
    "if",
    "return",
    "values",
    "do",
];

const CLAUSES: &[&str] = &[
    "select",
    "from",
    "join",
    "where",
    "by",
    "set",
    "values",
    "returning",
    "having",
    "on",
    "into",
    "update",
    "using",
];

/// What is expected at byte `caret` of a statement.
pub fn caret_context(sql: &str, caret: usize, dialect: Dialect) -> Caret {
    let caret = caret.min(sql.len());
    let bytes = sql.as_bytes();
    let mut word_start = caret;
    while word_start > 0 {
        let byte = bytes[word_start - 1];
        if byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80 || byte == b'$' {
            word_start -= 1;
        } else {
            break;
        }
    }
    while !sql.is_char_boundary(word_start) {
        word_start += 1;
    }
    let word = sql[word_start..caret].to_string();
    let toks: Vec<Tok> = code_tokens(&sql[..word_start], dialect);
    let context = match toks.last() {
        None => Context::Statement,
        Some(last) if last.is(".") => {
            // Back over `name.name.`.
            let mut parts = Vec::new();
            let mut i = toks.len() - 1;
            while i > 0 && toks[i].is(".") && toks[i - 1].is_name() {
                parts.insert(0, name_of(sql, &toks[i - 1]));
                if i >= 2 {
                    i -= 2;
                } else {
                    break;
                }
            }
            Context::Member(parts)
        }
        Some(last) => {
            let previous = toks.len().checked_sub(2).map(|i| toks[i].lower.as_str());
            match (last.kind, last.lower.as_str()) {
                (TokenKind::Word, "from" | "join" | "update" | "table") => Context::Table {
                    join: last.is("join"),
                },
                (TokenKind::Word, "into") => Context::Table { join: false },
                (TokenKind::Word, "on") => Context::JoinCondition,
                (TokenKind::Word, "as") => Context::Naming,
                (TokenKind::Word, word) if EXPRESSION_AFTER.contains(&word) => {
                    if word == "by" && previous.is_none() {
                        Context::Clause
                    } else {
                        Context::Expression
                    }
                }
                (TokenKind::Punct, ",") => {
                    let clause = toks
                        .iter()
                        .rev()
                        .skip(1)
                        .filter(|t| t.depth == last.depth)
                        .find(|t| CLAUSES.contains(&t.lower.as_str()));
                    match clause.map(|t| t.lower.as_str()) {
                        Some("from" | "join" | "update") => Context::Table { join: false },
                        _ if insert_columns(&toks, last.depth) => Context::InsertColumns,
                        _ => Context::Expression,
                    }
                }
                (TokenKind::Punct, "(") => {
                    if insert_columns(&toks, last.depth + 1) {
                        Context::InsertColumns
                    } else {
                        Context::Expression
                    }
                }
                (TokenKind::Punct, ")") => Context::Clause,
                (TokenKind::Punct, _) => Context::Expression,
                (TokenKind::Terminator, _) => Context::Statement,
                (TokenKind::Word, _) if is_keyword(&last.lower) => Context::Expression,
                _ => Context::Clause,
            }
        }
    };
    Caret {
        word_start,
        word,
        context,
    }
}

/// Inside `INSERT INTO t (…`: the column list at `depth`.
fn insert_columns(toks: &[Tok], depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let Some(open) = toks.iter().rposition(|t| t.is("(") && t.depth == depth - 1) else {
        return false;
    };
    // `INTO name (` or `INTO schema.name (`.
    let mut i = open;
    while i >= 2 && toks[i - 1].is_name() && toks[i - 2].is(".") {
        i -= 2;
    }
    i >= 2 && toks[i - 1].is_name() && toks[i - 2].is("into")
}

/// The table an INSERT writes to.
pub fn insert_target(sql: &str, dialect: Dialect) -> Option<TableRef> {
    let scope = scope(sql, dialect);
    matches!(scope.verb.as_deref(), Some("insert" | "replace"))
        .then(|| scope.refs.first().cloned())
        .flatten()
}

pub(crate) fn is_keyword(word: &str) -> bool {
    crate::complete::KEYWORDS.contains(&word)
}

/// A name chain under the caret: its parts and which one the caret is on.
pub(crate) fn chain_at(
    sql: &str,
    caret: usize,
    dialect: Dialect,
) -> Option<(Vec<String>, usize, Range<usize>)> {
    let toks = code_tokens(sql, dialect);
    let at = toks
        .iter()
        .position(|t| t.is_name() && t.range.start <= caret && caret <= t.range.end)?;
    // Back to the start of the chain.
    let mut start = at;
    while start >= 2 && toks[start - 1].is(".") && toks[start - 2].is_name() {
        start -= 2;
    }
    let (parts, indices, _) = chain(sql, &toks, start);
    let index = indices.iter().position(|i| *i == at)?;
    Some((parts, index, toks[at].range.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::PostgreSql;

    #[test]
    fn tables_aliases_ctes_and_subqueries() {
        let sql = "WITH recent(id, total) AS (SELECT id, sum(x) FROM orders GROUP BY id), \
                   top AS (SELECT o.customer_id AS who, count(*) n FROM shop.orders o) \
                   SELECT * FROM recent r JOIN shop.customers AS c ON c.id = r.id, top, \
                   (SELECT 1 AS one, name FROM t) sub, generate_series(1, 3) g \
                   WHERE extract(year FROM r.at) > 1 AND a IS DISTINCT FROM b";
        let scope = scope(sql, PG);
        assert_eq!(scope.verb.as_deref(), Some("with"));
        assert_eq!(
            scope.ctes,
            [
                (
                    "recent".to_string(),
                    vec!["id".to_string(), "total".to_string()]
                ),
                ("top".to_string(), vec!["who".to_string(), "n".to_string()]),
            ]
        );
        let refs: Vec<_> = scope
            .refs
            .iter()
            .map(|r| {
                (
                    r.schema.as_deref(),
                    r.name.as_str(),
                    r.alias.as_deref(),
                    r.kind,
                )
            })
            .collect();
        assert_eq!(
            refs,
            [
                (None, "orders", None, RefKind::Table),
                (Some("shop"), "orders", Some("o"), RefKind::Table),
                (None, "recent", Some("r"), RefKind::Cte),
                (Some("shop"), "customers", Some("c"), RefKind::Table),
                (None, "top", None, RefKind::Cte),
                (None, "sub", Some("sub"), RefKind::Derived),
                (None, "g", Some("g"), RefKind::Derived),
                (None, "t", None, RefKind::Table),
            ]
        );
        assert_eq!(scope.lookup("sub").unwrap().columns, ["one", "name"]);
        assert_eq!(scope.lookup("C").unwrap().name, "customers");
        assert_eq!(&sql[scope.lookup("r").unwrap().range.clone()], "recent");
    }

    #[test]
    fn writes_name_their_tables() {
        let names = |sql: &str| -> Vec<String> {
            scope(sql, PG).refs.into_iter().map(|r| r.name).collect()
        };
        assert_eq!(
            names("UPDATE orders o SET total = 1 WHERE o.id = 2"),
            ["orders"]
        );
        assert_eq!(
            names("INSERT INTO \"Order Lines\" (a) VALUES (1)"),
            ["Order Lines"]
        );
        assert_eq!(
            names("DELETE FROM orders WHERE id IN (SELECT id FROM old)"),
            ["orders", "old"]
        );
        assert_eq!(names("ALTER TABLE orders ADD COLUMN x int"), ["orders"]);
        assert!(names("CREATE TABLE fresh (id int)").is_empty());
        assert!(names("SELECT trim(both ' ' FROM name) FROM people")
            .iter()
            .eq(["people"].iter()));
    }

    #[test]
    fn context_at_the_caret() {
        let at = |sql: &str| caret_context(sql, sql.len(), PG);
        assert_eq!(at("").context, Context::Statement);
        assert_eq!(at("SEL").context, Context::Statement);
        assert_eq!(at("SEL").word, "SEL");
        assert_eq!(
            at("SELECT * FROM ord").context,
            Context::Table { join: false }
        );
        assert_eq!(
            at("SELECT * FROM a, b").context,
            Context::Table { join: false }
        );
        assert_eq!(
            at("SELECT * FROM a JOIN ").context,
            Context::Table { join: true }
        );
        assert_eq!(
            at("SELECT * FROM a JOIN b ON ").context,
            Context::JoinCondition
        );
        assert_eq!(at("SELECT o.").context, Context::Member(vec!["o".into()]));
        assert_eq!(
            at("SELECT * FROM shop.cu").context,
            Context::Member(vec!["shop".into()])
        );
        assert_eq!(at("SELECT a, ").context, Context::Expression);
        assert_eq!(
            at("SELECT a FROM t WHERE x = ").context,
            Context::Expression
        );
        assert_eq!(at("SELECT a FROM t ").context, Context::Clause);
        assert_eq!(at("SELECT a FROM t ORDER BY ").context, Context::Expression);
        assert_eq!(at("INSERT INTO t (").context, Context::InsertColumns);
        assert_eq!(at("INSERT INTO s.t (a, ").context, Context::InsertColumns);
        assert_eq!(at("SELECT count(*) AS ").context, Context::Naming);
        let caret = caret_context("SELECT na FROM t", 9, PG);
        assert_eq!((caret.word.as_str(), caret.word_start), ("na", 7));
    }

    #[test]
    fn chains_under_the_caret() {
        let sql = "SELECT o.total FROM shop.orders o";
        let (parts, index, range) = chain_at(sql, 10, PG).unwrap();
        assert_eq!(
            (parts, index),
            (vec!["o".to_string(), "total".to_string()], 1)
        );
        assert_eq!(&sql[range], "total");
        let (parts, index, _) = chain_at(sql, 21, PG).unwrap();
        assert_eq!(
            (parts, index),
            (vec!["shop".to_string(), "orders".to_string()], 0)
        );
    }
}
