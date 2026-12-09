//! A table in canonical DBML, and the small pieces every block uses:
//! names, strings, types and defaults.

use super::table::index_key;
use crate::dbmodel::{Model, ModelTable};
use crate::model::{FkAction, Identity, Index, IndexPart};

/// A name as DBML writes it: bare when it is a plain word.
pub(crate) fn name(text: &str) -> String {
    let plain = text
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        text.to_string()
    } else {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// `schema.name` with each part quoted as needed.
pub(crate) fn qualified(schema: Option<&str>, table: &str) -> String {
    match schema {
        Some(schema) => format!("{}.{}", name(schema), name(table)),
        None => name(table),
    }
}

/// A string: `'text'`, or `'''…'''` over several lines indented to sit
/// inside a block at `indent`.
pub(crate) fn string(text: &str, indent: &str) -> String {
    if !text.contains('\n') {
        return format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"));
    }
    let inner = format!("{indent}  ");
    let lines: Vec<String> = text
        .replace('\\', "\\\\")
        .replace("'''", "\\'''")
        .lines()
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{inner}{line}")
            }
        })
        .collect();
    format!("'''\n{}\n{indent}'''", lines.join("\n"))
}

/// A type bare when DBML reads it as one word (`varchar(255)`,
/// `numeric(10,2)`, `int[]`, `v2.status`), quoted otherwise.
pub(crate) fn data_type(text: &str) -> String {
    let (head, rest) = match text.find('(') {
        Some(open) => (&text[..open], &text[open..]),
        None => (text.trim_end_matches("[]"), ""),
    };
    let word = |part: &str| {
        part.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let head_ok = !head.is_empty() && head.split('.').all(word) && head.split('.').count() <= 2;
    let rest_ok = rest.is_empty()
        || (rest.starts_with('(')
            && rest.trim_end_matches("[]").ends_with(')')
            && rest
                .trim_end_matches("[]")
                .chars()
                .all(|c| c.is_ascii_digit() || " ,()".contains(c)));
    if head_ok && rest_ok {
        text.to_string()
    } else {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// An SQL default as a DBML setting value.
pub(crate) fn default_value(sql: &str) -> String {
    let trimmed = sql.trim();
    let number = trimmed
        .strip_prefix('-')
        .unwrap_or(trimmed)
        .split_once('.')
        .map_or_else(
            || is_digits(trimmed.strip_prefix('-').unwrap_or(trimmed)),
            |(a, b)| is_digits(a) && is_digits(b),
        );
    if number {
        return trimmed.to_string();
    }
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        return trimmed.to_ascii_lowercase();
    }
    if trimmed.eq_ignore_ascii_case("null") {
        return "null".into();
    }
    if let Some(text) = single_literal(trimmed) {
        return string(&text, "");
    }
    format!("`{trimmed}`")
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The text of `'…'` when the whole expression is one SQL string literal.
fn single_literal(text: &str) -> Option<String> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        // A quote inside must be doubled; a lone one ends the literal early.
        if c == '\'' && chars.next() != Some('\'') {
            return None;
        }
        out.push(c);
    }
    Some(out)
}

pub(crate) fn action(action: FkAction) -> String {
    action.sql().to_ascii_lowercase()
}

/// A table block.
pub(crate) fn table(model: &Model, table: &ModelTable) -> String {
    let mut head = format!(
        "Table {}",
        qualified(table.schema.as_deref(), &table.table.name)
    );
    if let Some(alias) = &table.alias {
        head.push_str(&format!(" as {}", name(alias)));
    }
    let mut settings = Vec::new();
    if let Some(color) = &table.color {
        settings.push(format!("headercolor: {color}"));
    }
    settings.extend(raw_settings(&table.settings));
    if !settings.is_empty() {
        head.push_str(&format!(" [{}]", settings.join(", ")));
    }
    let mut lines = Vec::new();
    for partial in &table.partials {
        lines.push(format!("  ~{}", name(partial)));
    }
    for column in &table.table.columns {
        if !table.inherited.contains(&column.name) {
            lines.push(format!("  {}", column_line(model, table, &column.name)));
        }
    }
    let indexes = index_lines(table);
    if !indexes.is_empty() {
        lines.push(String::new());
        lines.push("  indexes {".into());
        lines.extend(indexes.into_iter().map(|l| format!("    {l}")));
        lines.push("  }".into());
    }
    if !table.table.checks.is_empty() {
        lines.push(String::new());
        lines.push("  checks {".into());
        for check in &table.table.checks {
            let mut line = format!("    `{}`", check.expression);
            if let Some(check_name) = &check.name {
                line.push_str(&format!(" [name: {}]", string(check_name, "")));
            }
            lines.push(line);
        }
        lines.push("  }".into());
    }
    if let Some(note) = &table.table.comment {
        lines.push(String::new());
        lines.push(format!("  Note: {}", string(note, "  ")));
    }
    if let Some(records) = &table.records {
        lines.push(String::new());
        lines.push(format!("  {records}"));
    }
    if lines.is_empty() {
        return format!("{head} {{\n}}");
    }
    format!("{head} {{\n{}\n}}", lines.join("\n"))
}

fn raw_settings(settings: &[(String, String)]) -> Vec<String> {
    settings
        .iter()
        .map(|(key, value)| {
            if value.is_empty() {
                key.clone()
            } else {
                format!("{key}: {value}")
            }
        })
        .collect()
}

/// Whether an index is written as the column's `unique`.
pub(crate) fn is_column_unique(index: &Index) -> bool {
    index.unique
        && index.name.is_none()
        && index.predicate.is_none()
        && index.parts.len() == 1
        && index.parts[0].column().is_some()
}

fn column_line(model: &Model, table: &ModelTable, column_name: &str) -> String {
    let Some(column) = table.table.column(column_name) else {
        return String::new();
    };
    let single_pk = table
        .table
        .primary_key
        .as_ref()
        .is_some_and(|k| k.name.is_none() && k.columns == [column.name.clone()]);
    let mut settings = Vec::new();
    if single_pk {
        settings.push("pk".to_string());
    }
    if column.identity.is_some() {
        settings.push("increment".into());
    }
    if !column.nullable && !single_pk {
        settings.push("not null".into());
    }
    let unique = table
        .table
        .indexes
        .iter()
        .any(|i| is_column_unique(i) && i.parts[0].column() == Some(column.name.as_str()));
    if unique {
        settings.push("unique".into());
    }
    if let Some(default) = &column.default {
        settings.push(format!("default: {}", default_value(default)));
    }
    settings.extend(super::writer::inline_refs(model, table, &column.name));
    if let Some(note) = &column.comment {
        settings.push(format!("note: {}", string(note, "  ")));
    }
    if column.identity == Some(Identity::Always) {
        settings.push("identity: 'always'".into());
    }
    if let Some(generated) = &column.generated {
        settings.push(format!("generated: {}", string(generated, "")));
    }
    if let Some(extra) = table.column_settings.get(&column.name) {
        settings.extend(raw_settings(extra));
    }
    let mut line = format!("{} {}", name(&column.name), data_type(&column.data_type));
    if !settings.is_empty() {
        line.push_str(&format!(" [{}]", settings.join(", ")));
    }
    line
}

fn index_lines(table: &ModelTable) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(key) = &table.table.primary_key {
        let single_bare = key.name.is_none() && key.columns.len() == 1;
        if !single_bare && !key.columns.is_empty() {
            let mut settings = vec!["pk".to_string()];
            if let Some(key_name) = &key.name {
                settings.push(format!("name: {}", string(key_name, "")));
            }
            let parts: Vec<IndexPart> =
                key.columns.iter().cloned().map(IndexPart::Column).collect();
            lines.push(format!(
                "{} [{}]",
                parts_text(&parts, true),
                settings.join(", ")
            ));
        }
    }
    for index in &table.table.indexes {
        if is_column_unique(index) {
            continue;
        }
        let mut settings = Vec::new();
        if index.unique {
            settings.push("unique".to_string());
        }
        if let Some(index_name) = &index.name {
            settings.push(format!("name: {}", string(index_name, "")));
        }
        if let Some(predicate) = &index.predicate {
            settings.push(format!("where: {}", string(predicate, "")));
        }
        if let Some(extra) = table.index_settings.get(&index_key(index)) {
            settings.extend(raw_settings(extra));
        }
        let mut line = parts_text(&index.parts, false);
        if !settings.is_empty() {
            line.push_str(&format!(" [{}]", settings.join(", ")));
        }
        lines.push(line);
    }
    lines
}

/// `col`, `` `expr` ``, or `(a, b [desc])`.
fn parts_text(parts: &[IndexPart], force_list: bool) -> String {
    let one = |part: &IndexPart| match part {
        IndexPart::Column(column) => name(column),
        IndexPart::Expression(text) => match directed(text) {
            Some((column, dir)) => format!("{} [{dir}]", name(column)),
            None => format!("`{text}`"),
        },
    };
    let has_direction = parts
        .iter()
        .any(|p| matches!(p, IndexPart::Expression(t) if directed(t).is_some()));
    if parts.len() == 1 && !force_list && !has_direction {
        return one(&parts[0]);
    }
    format!("({})", parts.iter().map(one).collect::<Vec<_>>().join(", "))
}

/// `created_at DESC` → (`created_at`, `desc`).
fn directed(text: &str) -> Option<(&str, &'static str)> {
    let (column, dir) = text.rsplit_once(' ')?;
    let plain = column
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_');
    let dir = match dir.to_ascii_uppercase().as_str() {
        "DESC" => "desc",
        "ASC" => "asc",
        _ => return None,
    };
    plain.then_some((column, dir))
}
