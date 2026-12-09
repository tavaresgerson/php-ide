//! Pieces of DDL every dialect writes the same way, up to quoting: name
//! lists, key and check clauses, index parts, `CREATE TABLE` layout.

use crate::model::{Check, Dialect, FkAction, ForeignKey, Index, IndexPart, PrimaryKey, Table};
use crate::sql;

/// `schema.name`, or `name` without a schema.
pub(super) fn qualified(dialect: Dialect, schema: Option<&str>, name: &str) -> String {
    match schema {
        Some(schema) => format!("{}.{}", dialect.quote(schema), dialect.quote(name)),
        None => dialect.quote(name),
    }
}

/// `("a", "b")`.
pub(super) fn column_list(dialect: Dialect, columns: &[String]) -> String {
    let quoted: Vec<String> = columns.iter().map(|name| dialect.quote(name)).collect();
    format!("({})", quoted.join(", "))
}

/// `CONSTRAINT "n" ` or nothing.
pub(super) fn constraint_prefix(dialect: Dialect, name: Option<&str>) -> String {
    name.map(|name| format!("CONSTRAINT {} ", dialect.quote(name)))
        .unwrap_or_default()
}

/// `PRIMARY KEY (…)`, named where the dialect keeps the name.
pub(super) fn primary_key_clause(dialect: Dialect, key: &PrimaryKey) -> String {
    let name = key
        .name
        .as_deref()
        .filter(|_| dialect == Dialect::PostgreSql);
    format!(
        "{}PRIMARY KEY {}",
        constraint_prefix(dialect, name),
        column_list(dialect, &key.columns)
    )
}

/// `CONSTRAINT n FOREIGN KEY (…) REFERENCES t (…) ON DELETE … ON UPDATE …`.
/// SQLite cannot qualify the referenced table: it is always in the same
/// schema.
pub(super) fn foreign_key_clause(
    dialect: Dialect,
    schema: Option<&str>,
    key: &ForeignKey,
) -> String {
    let target_schema = match dialect {
        Dialect::Sqlite => None,
        _ => key.referenced_schema.as_deref().or(schema),
    };
    let mut clause = format!(
        "{}FOREIGN KEY {} REFERENCES {} {}",
        constraint_prefix(dialect, key.name.as_deref()),
        column_list(dialect, &key.columns),
        qualified(dialect, target_schema, &key.referenced_table),
        column_list(dialect, &key.referenced_columns),
    );
    for (word, action) in [("DELETE", key.on_delete), ("UPDATE", key.on_update)] {
        if action != FkAction::NoAction {
            clause.push_str(&format!(" ON {word} {}", action.sql()));
        }
    }
    clause
}

/// `CONSTRAINT n CHECK (…)`.
pub(super) fn check_clause(dialect: Dialect, check: &Check) -> String {
    format!(
        "{}CHECK {}",
        constraint_prefix(dialect, check.name.as_deref()),
        sql::parenthesized(&check.expression)
    )
}

/// `("a", lower("b"))` — expressions in their own parentheses.
pub(super) fn index_parts(dialect: Dialect, index: &Index) -> String {
    let parts: Vec<String> = index
        .parts
        .iter()
        .map(|part| match part {
            IndexPart::Column(name) => dialect.quote(name),
            IndexPart::Expression(expression) => sql::parenthesized(expression),
        })
        .collect();
    format!("({})", parts.join(", "))
}

/// The index's name, or one made from the table and its columns.
pub fn index_name(table: &str, index: &Index) -> String {
    if let Some(name) = &index.name {
        return name.clone();
    }
    let mut name = table.to_string();
    for part in &index.parts {
        name.push('_');
        name.push_str(part.column().unwrap_or("expr"));
    }
    name.push_str(if index.unique { "_key" } else { "_idx" });
    name
}

/// Whether the index is written as a `UNIQUE` table constraint.
pub(super) fn is_unique_constraint(index: &Index) -> bool {
    index.constraint
        && index.unique
        && index.predicate.is_none()
        && index.parts.iter().all(|part| part.column().is_some())
}

/// `CONSTRAINT n UNIQUE (…)`.
pub(super) fn unique_clause(dialect: Dialect, index: &Index) -> String {
    format!(
        "{}UNIQUE {}",
        constraint_prefix(dialect, index.name.as_deref()),
        index_parts(dialect, index)
    )
}

/// `WHERE …` of a partial index, with a leading space, or nothing.
pub(super) fn predicate_clause(index: &Index) -> String {
    index
        .predicate
        .as_deref()
        .map(|predicate| format!(" WHERE {predicate}"))
        .unwrap_or_default()
}

/// `CREATE TABLE name (\n  element,\n  …\n)`.
pub(super) fn create_table_statement(head: &str, elements: &[String], tail: &str) -> String {
    format!(
        "CREATE TABLE {head} (\n  {}\n){tail}",
        elements.join(",\n  ")
    )
}

/// The table's constraints after the columns, in the usual order: primary
/// key, unique constraints, checks, foreign keys.
pub(super) fn constraint_elements(
    dialect: Dialect,
    schema: Option<&str>,
    table: &Table,
) -> Vec<String> {
    let mut elements = Vec::new();
    elements.extend(
        table
            .primary_key
            .iter()
            .map(|key| primary_key_clause(dialect, key)),
    );
    elements.extend(
        table
            .indexes
            .iter()
            .filter(|index| is_unique_constraint(index))
            .map(|index| unique_clause(dialect, index)),
    );
    elements.extend(
        table
            .checks
            .iter()
            .map(|check| check_clause(dialect, check)),
    );
    elements.extend(
        table
            .foreign_keys
            .iter()
            .map(|key| foreign_key_clause(dialect, schema, key)),
    );
    elements
}
