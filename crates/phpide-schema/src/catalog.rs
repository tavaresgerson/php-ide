//! The model built from the introspection of `phpide-db` (24.1).
//!
//! The catalog keeps what the server says; the model keeps what the user
//! meant. The differences of form between servers are removed here, once,
//! so neither the DDL generators nor the comparison (Phase 27) see them:
//! MariaDB's `int(11)` and its JSON columns stored as `LONGTEXT` with a
//! `json_valid` check, PostgreSQL's `serial` (a `nextval` default), MySQL's
//! defaults written without quotes, `PRIMARY` as a key name.

use phpide_db::introspect as catalog;

use crate::model::{
    Check, Column, Dialect, FkAction, ForeignKey, Identity, Index, IndexPart, PrimaryKey, Table,
};
use crate::sql;

/// The base tables of a schema, as models (views are left out).
pub fn tables_from_schema(dialect: Dialect, schema: &catalog::Schema) -> Vec<Table> {
    schema
        .tables
        .iter()
        .filter(|table| table.kind == catalog::TableKind::Table)
        .map(|table| table_from_catalog(dialect, &schema.name, table))
        .collect()
}

/// One table of `schema` as a model.
pub fn table_from_catalog(dialect: Dialect, schema: &str, table: &catalog::Table) -> Table {
    let mut model = Table {
        name: table.name.clone(),
        comment: non_empty(table.comment.as_deref()),
        columns: table
            .columns
            .iter()
            .map(|column| column_from_catalog(dialect, column))
            .collect(),
        primary_key: primary_key(dialect, table),
        foreign_keys: table
            .foreign_keys
            .iter()
            .map(|key| foreign_key(dialect, schema, key))
            .collect(),
        indexes: table
            .indexes
            .iter()
            .filter_map(|index| index_from_catalog(dialect, table, index))
            .collect(),
        checks: table
            .checks
            .iter()
            .map(|check| Check {
                name: check.name.clone(),
                // MySQL escapes the quotes of `check_clause` (`_utf8mb4\'x\'`).
                expression: if dialect == Dialect::MySql {
                    check.expression.replace("\\'", "'")
                } else {
                    check.expression.clone()
                },
            })
            .collect(),
        triggers: table
            .triggers
            .iter()
            .filter_map(|trigger| trigger.definition.clone())
            .collect(),
    };
    if dialect == Dialect::MariaDb {
        fold_mariadb_json(&mut model);
    }
    model
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

fn column_from_catalog(dialect: Dialect, column: &catalog::Column) -> Column {
    let identity = column.auto_increment.then(|| {
        if column.generated.as_deref() == Some("ALWAYS AS IDENTITY") {
            Identity::Always
        } else {
            Identity::ByDefault
        }
    });
    let mut default = column.default.clone();
    // A serial's `nextval(…)` names a sequence of its own schema: the
    // model keeps the intent (an identity), not the sequence.
    if identity.is_some()
        && default
            .as_deref()
            .is_some_and(|d| d.starts_with("nextval("))
    {
        default = None;
    }
    let data_type = match dialect {
        Dialect::MariaDb | Dialect::MySql => sql::drop_display_width(&column.type_name),
        _ => column.type_name.clone(),
    };
    if dialect.is_mysql_family() {
        default = default.and_then(|text| mysql_default(&text));
    }
    let generated = match dialect {
        // MySQL's catalog says only `VIRTUAL GENERATED`, not the expression.
        Dialect::PostgreSql | Dialect::Sqlite => column
            .generated
            .clone()
            .filter(|clause| !clause.ends_with("IDENTITY")),
        _ => None,
    };
    Column {
        name: column.name.clone(),
        data_type,
        nullable: column.nullable,
        default,
        comment: non_empty(column.comment.as_deref()),
        identity,
        generated,
    }
}

/// MySQL's `information_schema` writes a literal default without quotes
/// (`anon`, not `'anon'`); the model keeps SQL expressions.
pub(crate) fn mysql_default(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("NULL") {
        return None;
    }
    let numeric = trimmed.parse::<f64>().is_ok();
    let keyword = is_time_keyword(trimmed)
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false");
    let quoted = trimmed.starts_with('\'') || trimmed.starts_with("b'") || trimmed.starts_with('(');
    if numeric || keyword || quoted || is_function_call(trimmed) {
        Some(trimmed.to_string())
    } else {
        Some(sql::literal(text))
    }
}

/// `CURRENT_TIMESTAMP`, `current_timestamp()`, `now(6)` and friends.
pub(crate) fn is_time_keyword(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let base = lower.split('(').next().unwrap_or_default().trim();
    matches!(
        base,
        "current_timestamp"
            | "current_date"
            | "current_time"
            | "now"
            | "localtime"
            | "localtimestamp"
    )
}

/// `name(…)` covering the whole text.
pub(crate) fn is_function_call(text: &str) -> bool {
    let text = text.trim();
    let Some(open) = text.find('(') else {
        return false;
    };
    let name = &text[..open];
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && sql::closing_of(text, open) == Some(text.len() - 1)
}

fn primary_key(dialect: Dialect, table: &catalog::Table) -> Option<PrimaryKey> {
    let key = table
        .primary_key
        .as_ref()
        .filter(|key| !key.columns.is_empty())?;
    let name = match dialect {
        // MySQL calls every primary key `PRIMARY`; SQLite does not name it.
        Dialect::PostgreSql => key.name.clone(),
        _ => None,
    };
    Some(PrimaryKey {
        name,
        columns: key.columns.clone(),
    })
}

fn foreign_key(dialect: Dialect, schema: &str, key: &catalog::ForeignKey) -> ForeignKey {
    // InnoDB checks NO ACTION at once, like RESTRICT, and MariaDB reports
    // an unspecified action as RESTRICT: both read as NO ACTION.
    let action = |text: Option<&str>| match FkAction::parse(text) {
        FkAction::Restrict if dialect.is_mysql_family() => FkAction::NoAction,
        other => other,
    };
    ForeignKey {
        name: key.name.clone(),
        columns: key.columns.clone(),
        referenced_schema: key.referenced_schema.clone().filter(|name| name != schema),
        referenced_table: key.referenced_table.clone(),
        referenced_columns: key.referenced_columns.clone(),
        on_update: action(key.on_update.as_deref()),
        on_delete: action(key.on_delete.as_deref()),
    }
}

fn index_from_catalog(
    dialect: Dialect,
    table: &catalog::Table,
    index: &catalog::Index,
) -> Option<Index> {
    if index.primary || (dialect.is_mysql_family() && index.name == "PRIMARY") {
        return None;
    }
    // MySQL's functional indexes come without their expression.
    if dialect.is_mysql_family() && index.columns.iter().any(|c| c == "(expression)") {
        return None;
    }
    // PostgreSQL exclusion constraints are not modeled.
    if dialect == Dialect::PostgreSql && index.constraint && !index.unique {
        return None;
    }
    let parsed = index
        .definition
        .as_deref()
        .and_then(parse_create_index)
        .filter(|_| dialect == Dialect::Sqlite);
    let (parts, predicate) = match parsed {
        Some((parts, predicate)) => (parts, predicate),
        None => (
            index
                .columns
                .iter()
                .map(|part| index_part(table, part))
                .collect(),
            index.definition.as_deref().and_then(predicate_of),
        ),
    };
    let autoindex = index.name.starts_with("sqlite_autoindex_");
    Some(Index {
        name: (!autoindex).then(|| index.name.clone()),
        parts,
        unique: index.unique,
        constraint: index.constraint && !dialect.is_mysql_family(),
        predicate,
    })
}

/// A column of the table (quoted or not), else an expression.
fn index_part(table: &catalog::Table, text: &str) -> IndexPart {
    let unquoted = text.trim().trim_matches(|c| matches!(c, '"' | '`'));
    match table.columns.iter().find(|column| column.name == unquoted) {
        Some(column) => IndexPart::Column(column.name.clone()),
        None => IndexPart::Expression(sql::strip_outer_parens(text).to_string()),
    }
}

/// The condition after `WHERE` in a `CREATE INDEX`.
fn predicate_of(definition: &str) -> Option<String> {
    let at = sql::find_top_level(definition, "WHERE")?;
    let condition = definition[at + 5..].trim().trim_end_matches(';').trim();
    Some(sql::strip_outer_parens(condition).to_string())
}

/// Parts and condition of SQLite's `CREATE [UNIQUE] INDEX n ON t (…) [WHERE …]`.
fn parse_create_index(definition: &str) -> Option<(Vec<IndexPart>, Option<String>)> {
    let on = sql::find_top_level(definition, "ON")?;
    let open = on + definition[on..].find('(')?;
    let close = sql::closing_of(definition, open)?;
    let parts = split_top_level(&definition[open + 1..close])
        .into_iter()
        .map(|part| {
            let bare = part.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'));
            let simple = bare.chars().all(|c| c.is_alphanumeric() || c == '_');
            if simple && !bare.is_empty() {
                IndexPart::Column(bare.to_string())
            } else {
                IndexPart::Expression(sql::strip_outer_parens(&part).to_string())
            }
        })
        .collect();
    Some((parts, predicate_of(&definition[close + 1..])))
}

/// `a, lower(b), c` → its three parts, commas inside parentheses kept.
pub(crate) fn split_top_level(list: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut current = String::new();
    for ch in list.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(ch),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

/// MariaDB stores `JSON` as `LONGTEXT` plus `CHECK (json_valid(col))`: the
/// model says `json` and drops the server's check.
fn fold_mariadb_json(table: &mut Table) {
    let json_column = |check: &Check| -> Option<String> {
        let canonical = sql::canonical_expression(&check.expression);
        let name = canonical.strip_prefix("json_valid(")?.strip_suffix(')')?;
        Some(name.to_string())
    };
    let mut folded = Vec::new();
    for check in &table.checks {
        let Some(name) = json_column(check) else {
            continue;
        };
        let column = table
            .columns
            .iter_mut()
            .find(|column| column.name.to_ascii_lowercase() == name);
        if let Some(column) = column.filter(|c| c.data_type.eq_ignore_ascii_case("longtext")) {
            column.data_type = "json".into();
            folded.push(check.clone());
        }
    }
    table.checks.retain(|check| !folded.contains(check));
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
