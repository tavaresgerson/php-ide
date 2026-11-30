//! Completion, unknown-name checks and name resolution for SQL, from a
//! [`Catalog`]: keywords and functions of the dialect; schemas, tables and
//! columns (aliases and CTEs resolved); joins from foreign keys.

use std::ops::Range;

use crate::catalog::{Catalog, CatalogTable};
use crate::lexer::{tokenize, TokenKind};
use crate::scope::{self, caret_context, chain_at, code_tokens, name_of, Context, RefKind, Scope};
use crate::Dialect;

/// Keywords the completion offers and the analysis knows.
pub const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "null",
    "is",
    "in",
    "like",
    "ilike",
    "between",
    "exists",
    "as",
    "on",
    "using",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "distinct",
    "all",
    "union",
    "except",
    "intersect",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "returning",
    "with",
    "recursive",
    "case",
    "when",
    "then",
    "else",
    "end",
    "asc",
    "desc",
    "nulls",
    "first",
    "last",
    "create",
    "alter",
    "drop",
    "table",
    "view",
    "index",
    "unique",
    "primary",
    "key",
    "foreign",
    "references",
    "default",
    "constraint",
    "check",
    "column",
    "add",
    "rename",
    "to",
    "truncate",
    "begin",
    "commit",
    "rollback",
    "savepoint",
    "explain",
    "analyze",
    "true",
    "false",
    "cast",
    "over",
    "partition",
    "window",
    "fetch",
    "next",
    "rows",
    "only",
    "for",
    "if",
    "cascade",
    "schema",
    "database",
    "show",
    "use",
    "pragma",
    "describe",
    "replace",
    "lateral",
    "materialized",
    "do",
    "nothing",
    "conflict",
    "any",
    "some",
    "interval",
];

/// What starts a statement.
const STATEMENT_KEYWORDS: &[&str] = &[
    "SELECT",
    "INSERT INTO",
    "UPDATE",
    "DELETE FROM",
    "WITH",
    "EXPLAIN",
    "CREATE TABLE",
    "CREATE VIEW",
    "CREATE INDEX",
    "ALTER TABLE",
    "DROP TABLE",
    "TRUNCATE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
];

const EXPRESSION_KEYWORDS: &[&str] = &[
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS NULL",
    "IS NOT NULL",
    "IN",
    "LIKE",
    "BETWEEN",
    "EXISTS",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "AS",
    "DISTINCT",
    "TRUE",
    "FALSE",
    "FROM",
];

const CLAUSE_KEYWORDS: &[&str] = &[
    "WHERE",
    "JOIN",
    "LEFT JOIN",
    "INNER JOIN",
    "RIGHT JOIN",
    "CROSS JOIN",
    "ON",
    "GROUP BY",
    "ORDER BY",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "UNION ALL",
    "AS",
    "SET",
    "VALUES",
    "RETURNING",
    "FROM",
    "AND",
    "OR",
    "ASC",
    "DESC",
];

const FUNCTIONS: &[&str] = &[
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "coalesce",
    "nullif",
    "cast",
    "lower",
    "upper",
    "length",
    "substring",
    "trim",
    "replace",
    "concat",
    "round",
    "abs",
    "floor",
    "ceil",
    "now",
    "current_date",
    "current_timestamp",
    "extract",
    "row_number",
    "rank",
    "dense_rank",
    "lag",
    "lead",
    "first_value",
    "last_value",
];

const POSTGRES_FUNCTIONS: &[&str] = &[
    "date_trunc",
    "to_char",
    "to_date",
    "string_agg",
    "array_agg",
    "jsonb_build_object",
    "json_agg",
    "jsonb_agg",
    "generate_series",
    "age",
    "greatest",
    "least",
    "random",
    "split_part",
    "regexp_replace",
    "unnest",
    "pg_sleep",
    "format",
    "left",
    "right",
];

const MYSQL_FUNCTIONS: &[&str] = &[
    "ifnull",
    "if",
    "group_concat",
    "date_format",
    "date_add",
    "date_sub",
    "datediff",
    "json_extract",
    "json_object",
    "str_to_date",
    "unix_timestamp",
    "from_unixtime",
    "rand",
    "greatest",
    "least",
    "sleep",
    "left",
    "right",
    "curdate",
];

const SQLITE_FUNCTIONS: &[&str] = &[
    "ifnull",
    "group_concat",
    "strftime",
    "datetime",
    "date",
    "julianday",
    "json_extract",
    "printf",
    "random",
    "instr",
    "typeof",
    "total",
];

const SQLSERVER_FUNCTIONS: &[&str] = &[
    "isnull",
    "iif",
    "getdate",
    "sysdatetime",
    "dateadd",
    "datediff",
    "datepart",
    "format",
    "convert",
    "try_cast",
    "try_convert",
    "len",
    "charindex",
    "string_agg",
    "json_value",
    "json_query",
    "newid",
    "left",
    "right",
    "eomonth",
];

const ORACLE_FUNCTIONS: &[&str] = &[
    "nvl",
    "nvl2",
    "decode",
    "sysdate",
    "systimestamp",
    "to_char",
    "to_date",
    "to_number",
    "to_timestamp",
    "trunc",
    "add_months",
    "months_between",
    "listagg",
    "instr",
    "substr",
    "regexp_replace",
    "json_value",
    "greatest",
    "least",
];

const CLICKHOUSE_FUNCTIONS: &[&str] = &[
    "toDate",
    "toDateTime",
    "toStartOfDay",
    "toStartOfHour",
    "toYYYYMM",
    "uniq",
    "uniqExact",
    "groupArray",
    "arrayJoin",
    "countIf",
    "sumIf",
    "avgIf",
    "quantile",
    "any",
    "argMax",
    "argMin",
    "formatReadableSize",
    "JSONExtractString",
    "ifNull",
    "if",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Function,
    Schema,
    Table,
    View,
    Column,
    /// A whole join clause from a foreign key.
    Join,
    /// A table alias or CTE.
    Alias,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub label: String,
    pub insert: String,
    pub kind: Kind,
    /// Type, table or schema, shown on the right.
    pub detail: String,
    /// Lower first.
    pub rank: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// Byte where the word being completed starts.
    pub word_start: usize,
    pub word: String,
    pub items: Vec<Suggestion>,
}

/// An identifier as it must be written: quoted when it needs to be.
pub fn identifier(dialect: Dialect, name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !KEYWORDS.contains(&name.to_ascii_lowercase().as_str())
        && (dialect != Dialect::PostgreSql || !name.chars().any(|c| c.is_ascii_uppercase()));
    if plain {
        name.to_string()
    } else {
        dialect.quote_ident(name)
    }
}

/// The statement around byte `caret` of `sql`: `(start, end)`. After a
/// terminator, the (empty) statement that starts at the caret.
fn statement_around(sql: &str, caret: usize, dialect: Dialect) -> (usize, usize) {
    let tokens = tokenize(sql, dialect);
    let mut start = 0;
    let mut end = sql.len();
    for token in &tokens {
        if token.kind != TokenKind::Terminator {
            continue;
        }
        if token.range.end <= caret {
            start = token.range.end;
        } else if token.range.start >= caret {
            end = token.range.start;
            break;
        }
    }
    (start, end)
}

/// Keywords in the case the user types them.
fn keyword(word: &str, keyword: &str) -> String {
    let lower = !word.is_empty() && word.chars().all(|c| !c.is_ascii_uppercase());
    if lower {
        keyword.to_ascii_lowercase()
    } else {
        keyword.to_string()
    }
}

fn keywords(word: &str, list: &[&str], rank: u8, out: &mut Vec<Suggestion>) {
    for item in list {
        let text = keyword(word, item);
        out.push(Suggestion {
            label: text.clone(),
            insert: text,
            kind: Kind::Keyword,
            detail: String::new(),
            rank,
        });
    }
}

fn functions(dialect: Dialect, catalog: &Catalog, rank: u8, out: &mut Vec<Suggestion>) {
    let own = match dialect {
        Dialect::PostgreSql => POSTGRES_FUNCTIONS,
        Dialect::MySql => MYSQL_FUNCTIONS,
        Dialect::Standard => SQLITE_FUNCTIONS,
        Dialect::SqlServer => SQLSERVER_FUNCTIONS,
        Dialect::Oracle => ORACLE_FUNCTIONS,
        Dialect::ClickHouse => CLICKHOUSE_FUNCTIONS,
    };
    for name in FUNCTIONS.iter().chain(own) {
        out.push(Suggestion {
            label: format!("{name}()"),
            insert: format!("{name}("),
            kind: Kind::Function,
            detail: "function".into(),
            rank,
        });
    }
    for schema in catalog.path_schemas() {
        for routine in &schema.routines {
            out.push(Suggestion {
                label: format!("{routine}()"),
                insert: format!("{}(", identifier(dialect, routine)),
                kind: Kind::Function,
                detail: schema.name.clone(),
                rank,
            });
        }
    }
}

fn table_item(dialect: Dialect, table: &CatalogTable, schema: &str, rank: u8) -> Suggestion {
    Suggestion {
        label: table.name.clone(),
        insert: identifier(dialect, &table.name),
        kind: if table.view { Kind::View } else { Kind::Table },
        detail: schema.to_string(),
        rank,
    }
}

/// The columns of a table the statement names (catalog, CTE or subquery).
fn columns_of(catalog: &Catalog, reference: &scope::TableRef) -> Vec<(String, String)> {
    match reference.kind {
        RefKind::Table => catalog
            .table(reference.schema.as_deref(), &reference.name)
            .map(|(_, table)| {
                table
                    .columns
                    .iter()
                    .map(|c| (c.name.clone(), c.type_name.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        RefKind::Cte | RefKind::Derived => reference
            .columns
            .iter()
            .map(|name| (name.clone(), String::new()))
            .collect(),
    }
}

/// An alias for a table that the statement does not use yet (`customers`
/// → `c`, `c1`…).
fn fresh_alias(scope: &Scope, table: &str) -> String {
    let base: String = table
        .split('_')
        .filter_map(|part| part.chars().next())
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let base = if base.is_empty() {
        "t".to_string()
    } else {
        base
    };
    let used = |name: &str| {
        scope
            .refs
            .iter()
            .any(|r| r.visible_name().eq_ignore_ascii_case(name))
    };
    if !used(&base) {
        return base;
    }
    (1..)
        .map(|n| format!("{base}{n}"))
        .find(|name| !used(name))
        .unwrap()
}

/// `JOIN` suggestions from foreign keys between the tables in scope and
/// the others: `customers c ON c.id = o.customer_id`.
fn joins(dialect: Dialect, catalog: &Catalog, scope: &Scope, out: &mut Vec<Suggestion>) {
    let condition = |left: &str, left_columns: &[String], right: &str, right_columns: &[String]| {
        left_columns
            .iter()
            .zip(right_columns)
            .map(|(l, r)| {
                format!(
                    "{left}.{} = {right}.{}",
                    identifier(dialect, l),
                    identifier(dialect, r)
                )
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    for reference in scope.refs.iter().filter(|r| r.kind == RefKind::Table) {
        let Some((schema, table)) = catalog.table(reference.schema.as_deref(), &reference.name)
        else {
            continue;
        };
        let near = reference.visible_name();
        // This table points at others.
        for key in &table.foreign_keys {
            let target_schema = key.schema.clone().unwrap_or_else(|| schema.name.clone());
            let alias = fresh_alias(scope, &key.table);
            let qualified = if catalog.path_schemas().any(|s| s.name == target_schema) {
                identifier(dialect, &key.table)
            } else {
                format!(
                    "{}.{}",
                    identifier(dialect, &target_schema),
                    identifier(dialect, &key.table)
                )
            };
            let text = format!(
                "{qualified} {alias} ON {}",
                condition(&alias, &key.referenced, near, &key.columns)
            );
            out.push(Suggestion {
                label: text.clone(),
                insert: text,
                kind: Kind::Join,
                detail: format!("{} → {}", table.name, key.table),
                rank: 0,
            });
        }
        // Others point at this table.
        for other_schema in catalog.path_schemas() {
            for other in &other_schema.tables {
                for key in &other.foreign_keys {
                    let target = key.schema.as_deref().unwrap_or(&other_schema.name);
                    if !key.table.eq_ignore_ascii_case(&table.name) || target != schema.name {
                        continue;
                    }
                    let alias = fresh_alias(scope, &other.name);
                    let text = format!(
                        "{} {alias} ON {}",
                        identifier(dialect, &other.name),
                        condition(&alias, &key.columns, near, &key.referenced)
                    );
                    out.push(Suggestion {
                        label: text.clone(),
                        insert: text,
                        kind: Kind::Join,
                        detail: format!("{} → {}", other.name, table.name),
                        rank: 0,
                    });
                }
            }
        }
    }
}

/// Join conditions between the last joined table and the others.
fn conditions(dialect: Dialect, catalog: &Catalog, scope: &Scope, out: &mut Vec<Suggestion>) {
    let Some(last) = scope.refs.iter().rev().find(|r| r.kind == RefKind::Table) else {
        return;
    };
    let Some((_, last_table)) = catalog.table(last.schema.as_deref(), &last.name) else {
        return;
    };
    for other in scope
        .refs
        .iter()
        .filter(|r| r.kind == RefKind::Table && r != &last)
    {
        let Some((_, other_table)) = catalog.table(other.schema.as_deref(), &other.name) else {
            continue;
        };
        let pairs = last_table
            .foreign_keys
            .iter()
            .filter(|k| k.table.eq_ignore_ascii_case(&other_table.name))
            .map(|k| (last, &k.columns, other, &k.referenced))
            .chain(
                other_table
                    .foreign_keys
                    .iter()
                    .filter(|k| k.table.eq_ignore_ascii_case(&last_table.name))
                    .map(|k| (last, &k.referenced, other, &k.columns)),
            );
        for (from, columns, to, referenced) in pairs {
            let text = columns
                .iter()
                .zip(referenced)
                .map(|(c, r)| {
                    format!(
                        "{}.{} = {}.{}",
                        from.visible_name(),
                        identifier(dialect, c),
                        to.visible_name(),
                        identifier(dialect, r)
                    )
                })
                .collect::<Vec<_>>()
                .join(" AND ");
            out.push(Suggestion {
                label: text.clone(),
                insert: text,
                kind: Kind::Join,
                detail: "foreign key".into(),
                rank: 0,
            });
        }
    }
}

/// Columns of every table in scope: plain when the name is unique,
/// qualified by the alias otherwise.
fn columns(
    dialect: Dialect,
    catalog: &Catalog,
    scope: &Scope,
    rank: u8,
    out: &mut Vec<Suggestion>,
) {
    let all: Vec<(&scope::TableRef, Vec<(String, String)>)> = scope
        .refs
        .iter()
        .map(|reference| (reference, columns_of(catalog, reference)))
        .collect();
    let several = all.len() > 1;
    for (reference, columns) in &all {
        for (name, type_name) in columns {
            let repeated = all
                .iter()
                .filter(|(_, cs)| cs.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
                .count()
                > 1;
            let column = identifier(dialect, name);
            let (label, insert) = if repeated {
                let qualified = format!("{}.{column}", reference.visible_name());
                (qualified.clone(), qualified)
            } else {
                (name.clone(), column)
            };
            let detail = match (type_name.is_empty(), several) {
                (false, true) => format!("{type_name} · {}", reference.name),
                (false, false) => type_name.clone(),
                (true, _) => reference.name.clone(),
            };
            out.push(Suggestion {
                label,
                insert,
                kind: Kind::Column,
                detail,
                rank,
            });
        }
    }
    if several {
        for reference in &scope.refs {
            if let Some(alias) = &reference.alias {
                out.push(Suggestion {
                    label: alias.clone(),
                    insert: alias.clone(),
                    kind: Kind::Alias,
                    detail: reference.name.clone(),
                    rank: rank + 1,
                });
            }
        }
    }
}

/// Completion at byte `caret` of `sql` (a whole file or console).
pub fn complete(sql: &str, caret: usize, dialect: Dialect, catalog: &Catalog) -> Completion {
    let caret = caret.min(sql.len());
    let (start, end) = statement_around(sql, caret, dialect);
    let statement = &sql[start..end];
    let local = caret - start;
    let at = caret_context(statement, local, dialect);
    let scope = scope::scope(statement, dialect);
    let mut items = Vec::new();
    match &at.context {
        Context::Statement => keywords(&at.word, STATEMENT_KEYWORDS, 0, &mut items),
        Context::Table { join } => {
            if *join {
                joins(dialect, catalog, &scope, &mut items);
            }
            for (name, _) in &scope.ctes {
                items.push(Suggestion {
                    label: name.clone(),
                    insert: identifier(dialect, name),
                    kind: Kind::Alias,
                    detail: "WITH".into(),
                    rank: 1,
                });
            }
            for schema in catalog.path_schemas() {
                for table in &schema.tables {
                    items.push(table_item(dialect, table, &schema.name, 2));
                }
            }
            for schema in &catalog.schemas {
                items.push(Suggestion {
                    label: schema.name.clone(),
                    insert: identifier(dialect, &schema.name),
                    kind: Kind::Schema,
                    detail: "schema".into(),
                    rank: 3,
                });
            }
        }
        Context::Member(parts) => member(dialect, catalog, &scope, parts, &mut items),
        Context::JoinCondition => {
            conditions(dialect, catalog, &scope, &mut items);
            columns(dialect, catalog, &scope, 1, &mut items);
        }
        Context::InsertColumns => {
            if let Some(target) = scope::insert_target(statement, dialect) {
                for (name, type_name) in columns_of(catalog, &target) {
                    items.push(Suggestion {
                        insert: identifier(dialect, &name),
                        label: name,
                        kind: Kind::Column,
                        detail: type_name,
                        rank: 0,
                    });
                }
            }
        }
        Context::Expression => {
            columns(dialect, catalog, &scope, 0, &mut items);
            functions(dialect, catalog, 2, &mut items);
            keywords(&at.word, EXPRESSION_KEYWORDS, 3, &mut items);
        }
        Context::Clause => keywords(&at.word, CLAUSE_KEYWORDS, 0, &mut items),
        Context::Naming => {}
    }
    Completion {
        word_start: start + at.word_start,
        word: at.word,
        items,
    }
}

fn member(
    dialect: Dialect,
    catalog: &Catalog,
    scope: &Scope,
    parts: &[String],
    out: &mut Vec<Suggestion>,
) {
    match parts {
        [single] => {
            let columns = scope
                .lookup(single)
                .map(|reference| columns_of(catalog, reference))
                .unwrap_or_default();
            if !columns.is_empty() {
                for (name, type_name) in columns {
                    out.push(Suggestion {
                        insert: identifier(dialect, &name),
                        label: name,
                        kind: Kind::Column,
                        detail: type_name,
                        rank: 0,
                    });
                }
            } else if let Some(schema) = catalog.schema(single) {
                for table in &schema.tables {
                    out.push(table_item(dialect, table, &schema.name, 0));
                }
            } else if let Some((_, table)) = catalog.table(None, single) {
                for column in &table.columns {
                    out.push(Suggestion {
                        label: column.name.clone(),
                        insert: identifier(dialect, &column.name),
                        kind: Kind::Column,
                        detail: column.type_name.clone(),
                        rank: 0,
                    });
                }
            }
        }
        [schema, table] => {
            if let Some((_, table)) = catalog.table(Some(schema), table) {
                for column in &table.columns {
                    out.push(Suggestion {
                        label: column.name.clone(),
                        insert: identifier(dialect, &column.name),
                        kind: Kind::Column,
                        detail: column.type_name.clone(),
                        rank: 0,
                    });
                }
            }
        }
        _ => {}
    }
}

/// A name the catalog does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Bytes of the name in the text.
    pub range: Range<usize>,
    pub message: String,
}

/// Unknown tables, and unknown columns of known tables (`o.colum`), in
/// every statement of `sql`. Only schemas the catalog read are checked.
pub fn check(sql: &str, dialect: Dialect, catalog: &Catalog) -> Vec<Problem> {
    let mut problems = Vec::new();
    for range in crate::statement_ranges(sql, dialect) {
        let statement = &sql[range.clone()];
        let scope = scope::scope(statement, dialect);
        if matches!(scope.verb.as_deref(), Some("create")) {
            continue;
        }
        for reference in scope.refs.iter().filter(|r| r.kind == RefKind::Table) {
            if !catalog.knows(reference.schema.as_deref()) {
                continue;
            }
            if catalog
                .table(reference.schema.as_deref(), &reference.name)
                .is_none()
            {
                problems.push(Problem {
                    range: range.start + reference.range.start..range.start + reference.range.end,
                    message: format!("Unknown table {}", reference.name),
                });
            }
        }
        // `alias.column`.
        let toks = code_tokens(statement, dialect);
        for (i, tok) in toks.iter().enumerate() {
            if !(tok.is(".") && i >= 1 && toks[i - 1].is_name()) {
                continue;
            }
            // A keyword after the dot is the next clause of a name being
            // typed (`x.` then `FROM`), not a column.
            let Some(column) = toks.get(i + 1).filter(|t| {
                t.is_name() && !(t.kind == TokenKind::Word && scope::is_keyword(&t.lower))
            }) else {
                continue;
            };
            // Only `a.b` (not `s.t.c` or the schema of a table name).
            if (i >= 2 && toks[i - 2].is(".")) || toks.get(i + 2).is_some_and(|t| t.is(".")) {
                continue;
            }
            let owner = name_of(statement, &toks[i - 1]);
            let Some(reference) = scope.lookup(&owner) else {
                continue;
            };
            if reference.kind != RefKind::Table
                || reference.range == toks[i + 1].range
                || !catalog.knows(reference.schema.as_deref())
            {
                continue;
            }
            let Some((_, table)) = catalog.table(reference.schema.as_deref(), &reference.name)
            else {
                continue;
            };
            let name = name_of(statement, column);
            if table.column(&name).is_none() {
                problems.push(Problem {
                    range: range.start + column.range.start..range.start + column.range.end,
                    message: format!("Unknown column {name} in {}", table.name),
                });
            }
        }
    }
    problems
}

/// What a name in the text stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Schema(String),
    Table {
        schema: String,
        table: String,
    },
    Column {
        schema: String,
        table: String,
        column: String,
    },
}

/// The object named at byte `caret` (Go to Declaration, Quick
/// Documentation).
pub fn resolve(sql: &str, caret: usize, dialect: Dialect, catalog: &Catalog) -> Option<Target> {
    let caret = caret.min(sql.len());
    let (start, end) = statement_around(sql, caret, dialect);
    let statement = &sql[start..end];
    let (parts, index, _) = chain_at(statement, caret - start, dialect)?;
    let scope = scope::scope(statement, dialect);
    let table_target = |schema: Option<&str>, name: &str| {
        catalog.table(schema, name).map(|(s, t)| Target::Table {
            schema: s.name.clone(),
            table: t.name.clone(),
        })
    };
    let referenced = |name: &str| -> Option<Target> {
        let reference = scope.lookup(name)?;
        (reference.kind == RefKind::Table)
            .then(|| table_target(reference.schema.as_deref(), &reference.name))
            .flatten()
    };
    let column_of = |schema: Option<&str>, table: &str, column: &str| {
        let (s, t) = catalog.table(schema, table)?;
        let c = t.column(column)?;
        Some(Target::Column {
            schema: s.name.clone(),
            table: t.name.clone(),
            column: c.name.clone(),
        })
    };
    match (parts.len(), index) {
        (1, _) => {
            let name = &parts[0];
            referenced(name)
                .or_else(|| table_target(None, name))
                .or_else(|| {
                    scope
                        .refs
                        .iter()
                        .filter(|r| r.kind == RefKind::Table)
                        .find_map(|r| column_of(r.schema.as_deref(), &r.name, name))
                })
                .or_else(|| catalog.schema(name).map(|s| Target::Schema(s.name.clone())))
        }
        (2, 0) => referenced(&parts[0]).or_else(|| {
            catalog
                .schema(&parts[0])
                .map(|s| Target::Schema(s.name.clone()))
        }),
        (2, _) => match scope.lookup(&parts[0]) {
            Some(reference) if reference.kind == RefKind::Table => {
                column_of(reference.schema.as_deref(), &reference.name, &parts[1])
            }
            Some(_) => None,
            None => table_target(Some(&parts[0]), &parts[1]),
        },
        (_, 0) => catalog
            .schema(&parts[0])
            .map(|s| Target::Schema(s.name.clone())),
        (_, 1) => table_target(Some(&parts[0]), &parts[1]),
        (_, _) => column_of(Some(&parts[0]), &parts[1], &parts[2]),
    }
}

/// Quick Documentation of a target (Markdown).
pub fn describe(catalog: &Catalog, target: &Target) -> Option<String> {
    let (schema, table, column) = match target {
        Target::Schema(name) => {
            let schema = catalog.schema(name)?;
            return Some(format!(
                "**{}** — schema\n\n{} tables and views",
                schema.name,
                schema.tables.len()
            ));
        }
        Target::Table { schema, table } => (schema, table, None),
        Target::Column {
            schema,
            table,
            column,
        } => (schema, table, Some(column)),
    };
    let (_, table) = catalog.table(Some(schema), table)?;
    let kind = if table.view { "view" } else { "table" };
    let mut text = match column {
        Some(column) => {
            let c = table.column(column)?;
            format!(
                "**{}.{}** — {}{}\n\ncolumn of {kind} `{schema}.{}`\n",
                table.name,
                c.name,
                c.type_name,
                if c.nullable { "" } else { " NOT NULL" },
                table.name
            )
        }
        None => format!("**{schema}.{}** — {kind}\n", table.name),
    };
    if let Some(comment) = table.comment.as_ref().filter(|_| column.is_none()) {
        text.push_str(&format!("\n{comment}\n"));
    }
    let width = table
        .columns
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or(0);
    let type_width = table
        .columns
        .iter()
        .map(|c| c.type_name.chars().count())
        .max()
        .unwrap_or(0);
    text.push_str("\n```\n");
    for c in &table.columns {
        let mut notes = Vec::new();
        if c.primary_key {
            notes.push("PK".to_string());
        }
        for key in table
            .foreign_keys
            .iter()
            .filter(|k| k.columns.contains(&c.name))
        {
            let at = key.columns.iter().position(|n| n == &c.name).unwrap_or(0);
            let target = key.referenced.get(at).cloned().unwrap_or_default();
            notes.push(format!("→ {}.{target}", key.table));
        }
        if !c.nullable && !c.primary_key {
            notes.push("NOT NULL".into());
        }
        text.push_str(&format!(
            "{:width$}  {:type_width$}  {}\n",
            c.name,
            c.type_name,
            notes.join(" "),
        ));
    }
    text.push_str("```\n");
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{CatalogColumn, CatalogForeignKey, CatalogSchema};

    const PG: Dialect = Dialect::PostgreSql;

    fn column(name: &str, type_name: &str, primary_key: bool) -> CatalogColumn {
        CatalogColumn {
            name: name.into(),
            type_name: type_name.into(),
            nullable: !primary_key,
            primary_key,
        }
    }

    pub(crate) fn shop() -> Catalog {
        let customers = CatalogTable {
            name: "customers".into(),
            columns: vec![
                column("id", "integer", true),
                column("name", "varchar(80)", false),
                column("city", "varchar(60)", false),
            ],
            ..Default::default()
        };
        let orders = CatalogTable {
            name: "orders".into(),
            columns: vec![
                column("id", "bigint", true),
                column("customer_id", "integer", false),
                column("total", "numeric(10,2)", false),
                column("Status", "text", false),
            ],
            foreign_keys: vec![CatalogForeignKey {
                columns: vec!["customer_id".into()],
                schema: None,
                table: "customers".into(),
                referenced: vec!["id".into()],
            }],
            ..Default::default()
        };
        let items = CatalogTable {
            name: "order_items".into(),
            columns: vec![
                column("order_id", "bigint", true),
                column("qty", "integer", false),
            ],
            foreign_keys: vec![CatalogForeignKey {
                columns: vec!["order_id".into()],
                schema: None,
                table: "orders".into(),
                referenced: vec!["id".into()],
            }],
            ..Default::default()
        };
        Catalog {
            schemas: vec![
                CatalogSchema {
                    name: "shop".into(),
                    loaded: true,
                    tables: vec![customers, orders, items],
                    routines: vec!["order_total".into()],
                },
                CatalogSchema {
                    name: "public".into(),
                    loaded: false,
                    ..Default::default()
                },
            ],
            search_path: vec!["shop".into()],
        }
    }

    fn labels(sql: &str) -> Vec<String> {
        let caret = sql.find('|').expect("caret");
        let text = sql.replace('|', "");
        complete(&text, caret, PG, &shop())
            .items
            .into_iter()
            .map(|item| item.label)
            .collect()
    }

    #[test]
    fn tables_columns_aliases_and_ctes() {
        let tables = labels("SELECT * FROM |");
        assert!(tables.starts_with(&["customers".into(), "orders".into(), "order_items".into()]));
        assert!(tables.contains(&"shop".into()));
        // Columns of the table in scope; quoted when needed.
        let shown = complete("SELECT  FROM orders", 7, PG, &shop());
        let status = shown.items.iter().find(|i| i.label == "Status").unwrap();
        assert_eq!(status.insert, "\"Status\"");
        assert_eq!(status.detail, "text");
        // An alias defined after the caret.
        assert_eq!(
            labels("SELECT o.| FROM shop.orders o"),
            ["id", "customer_id", "total", "Status"]
        );
        // Names in two tables are qualified.
        let both = labels("SELECT | FROM orders o JOIN customers c ON c.id = o.customer_id");
        assert!(both.contains(&"o.id".into()) && both.contains(&"c.id".into()));
        assert!(both.contains(&"total".into()) && both.contains(&"city".into()));
        // A CTE and its columns.
        assert!(
            labels("WITH big AS (SELECT id, total AS amount FROM orders) SELECT * FROM |")
                .contains(&"big".into())
        );
        assert_eq!(
            labels("WITH big AS (SELECT id, total AS amount FROM orders) SELECT b.| FROM big b"),
            ["id", "amount"]
        );
        // A schema's tables.
        assert_eq!(labels("SELECT * FROM shop.|").len(), 3);
        // INSERT column lists.
        assert_eq!(labels("INSERT INTO customers (|"), ["id", "name", "city"]);
        // Keywords follow the case being typed.
        assert!(labels("sel|").contains(&"select".into()));
        assert!(labels("SEL|").contains(&"SELECT".into()));
    }

    #[test]
    fn joins_from_foreign_keys() {
        let joins = labels("SELECT * FROM orders o JOIN |");
        assert_eq!(
            &joins[..2],
            [
                "customers c ON c.id = o.customer_id",
                "order_items oi ON oi.order_id = o.id"
            ]
        );
        let on = labels("SELECT * FROM orders o JOIN customers c ON |");
        assert_eq!(on[0], "c.id = o.customer_id");
    }

    #[test]
    fn unknown_names_are_reported() {
        let sql = "SELECT o.totl, c.name FROM orders o JOIN customer c ON true;\n\
                   SELECT * FROM public.anything;\nCREATE TABLE fresh (id int);\n\
                   WITH x AS (SELECT 1) SELECT * FROM x";
        let problems = check(sql, PG, &shop());
        let found: Vec<(&str, &str)> = problems
            .iter()
            .map(|p| (&sql[p.range.clone()], p.message.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("customer", "Unknown table customer"),
                ("totl", "Unknown column totl in orders")
            ]
        );
    }

    #[test]
    fn names_resolve_and_describe_themselves() {
        let catalog = shop();
        let sql =
            "SELECT o.total, city FROM shop.orders o JOIN customers c ON c.id = o.customer_id";
        let at = |needle: &str| resolve(sql, sql.find(needle).unwrap() + 1, PG, &catalog);
        let column = |table: &str, column: &str| Target::Column {
            schema: "shop".into(),
            table: table.into(),
            column: column.into(),
        };
        assert_eq!(at("total"), Some(column("orders", "total")));
        assert_eq!(at("city"), Some(column("customers", "city")));
        assert_eq!(
            at("orders o"),
            Some(Target::Table {
                schema: "shop".into(),
                table: "orders".into()
            })
        );
        assert_eq!(at("shop."), Some(Target::Schema("shop".into())));
        let text = describe(&catalog, &at("orders o").unwrap()).unwrap();
        assert!(text.starts_with("**shop.orders** — table"), "{text}");
        assert!(
            text.contains("customer_id  integer        → customers.id"),
            "{text}"
        );
        assert!(text.contains("id           bigint         PK"), "{text}");
    }

    /// A schema of 500 tables (Phase 16 goal: under 50 ms).
    pub(crate) fn large() -> Catalog {
        let tables: Vec<CatalogTable> = (0..500)
            .map(|n| CatalogTable {
                name: format!("table_{n:03}"),
                columns: (0..15)
                    .map(|c| column(&format!("column_{c:02}"), "integer", c == 0))
                    .collect(),
                foreign_keys: (n > 0)
                    .then(|| CatalogForeignKey {
                        columns: vec!["column_01".into()],
                        schema: None,
                        table: format!("table_{:03}", n - 1),
                        referenced: vec!["column_00".into()],
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            })
            .collect();
        Catalog {
            schemas: vec![CatalogSchema {
                name: "app".into(),
                loaded: true,
                tables,
                routines: Vec::new(),
            }],
            search_path: vec!["app".into()],
        }
    }

    #[test]
    fn completion_is_fast_on_500_tables() {
        let catalog = large();
        let sql = "SELECT t.column_03, x.\nFROM table_250 t JOIN table_251 x ON x.column_01 = t.column_00\n\
                   JOIN  WHERE t.column_02 = 1";
        let carets = [
            sql.find("x.\n").unwrap() + 2,
            sql.find("JOIN  WHERE").unwrap() + 5,
            sql.find("= 1").unwrap() + 2,
            sql.find("table_250").unwrap() + 3,
        ];
        let mut worst = std::time::Duration::ZERO;
        for caret in carets {
            let started = std::time::Instant::now();
            let completion = complete(sql, caret, PG, &catalog);
            worst = worst.max(started.elapsed());
            assert!(!completion.items.is_empty());
        }
        let started = std::time::Instant::now();
        let problems = check(sql, PG, &catalog);
        let checked = started.elapsed();
        assert!(problems.is_empty(), "{problems:?}");
        eprintln!("completion on 500 tables: worst {worst:?}; check {checked:?}");
        assert!(worst < std::time::Duration::from_millis(50), "{worst:?}");
    }
}
