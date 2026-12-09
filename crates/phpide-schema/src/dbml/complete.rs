//! Completion in DBML text (39.1): the block keywords where a block
//! starts, column types and the model's enums after a column's name, the
//! settings inside `[…]`, the tables after `Ref:` and in areas, a table's
//! columns after `table.` and in its `indexes`.

use crate::dbmodel::Model;
use crate::model::Dialect;

/// What a suggestion is (the list shows it with an icon of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Keyword,
    Setting,
    Table,
    Column,
    Enum,
    Type,
}

/// One entry of the completion list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// What goes in the text.
    pub insert: String,
    pub kind: SuggestionKind,
    pub detail: String,
}

/// The suggestions for the word that starts at byte `start`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completions {
    pub start: usize,
    pub items: Vec<Suggestion>,
}

const TOP_LEVEL: [&str; 7] = [
    "Table",
    "Ref",
    "Enum",
    "TableGroup",
    "Note",
    "Project",
    "TablePartial",
];
const SETTINGS: [&str; 13] = [
    "pk",
    "increment",
    "not null",
    "null",
    "unique",
    "default:",
    "note:",
    "ref:",
    "check:",
    "delete:",
    "update:",
    "name:",
    "headercolor:",
];
const ACTIONS: [&str; 5] = [
    "cascade",
    "restrict",
    "set null",
    "set default",
    "no action",
];

/// Suggestions for the word under byte `at` of `text`.
pub fn complete(text: &str, at: usize, model: &Model) -> Completions {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(at, |(i, _)| i);
    let prefix = before[start..].to_lowercase();
    let scan = scan(&text[..start]);
    if scan.quoted {
        return Completions {
            start,
            items: Vec::new(),
        };
    }
    let line = &text[text[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    let mut items = candidates(&scan.blocks, line, model);
    items.retain(|s| prefix.is_empty() || s.label.to_lowercase().contains(&prefix));
    items.sort_by_key(|s| !s.label.to_lowercase().starts_with(&prefix));
    Completions { start, items }
}

/// The open blocks before a point (their header lines, outermost first)
/// and whether the point is inside a string or a comment.
struct Scan {
    blocks: Vec<String>,
    quoted: bool,
}

fn scan(text: &str) -> Scan {
    let mut blocks = Vec::new();
    let mut header = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let closer = match c {
            '\'' if rest.starts_with("'''") => Some("'''"),
            '\'' => Some("'"),
            '"' => Some("\""),
            '`' => Some("`"),
            '/' if rest.starts_with("//") => Some("\n"),
            '/' if rest.starts_with("/*") => Some("*/"),
            _ => None,
        };
        if let Some(closer) = closer {
            let open = if closer == "\n" || closer == "*/" {
                2
            } else {
                closer.len()
            };
            match rest[open..].find(closer) {
                Some(end) => {
                    header.push_str(&rest[..open + end + closer.len()]);
                    rest = &rest[open + end + closer.len()..];
                    continue;
                }
                // `//` up to the point is a comment; an open string too.
                None => {
                    return Scan {
                        blocks,
                        quoted: true,
                    }
                }
            }
        }
        match c {
            '{' => blocks.push(std::mem::take(&mut header).trim().to_string()),
            '}' => {
                blocks.pop();
                header.clear();
            }
            '\n' => header.clear(),
            _ => header.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    Scan {
        blocks,
        quoted: false,
    }
}

fn word(label: &str, kind: SuggestionKind, detail: &str) -> Suggestion {
    let insert = if label.ends_with(':') {
        format!("{label} ")
    } else {
        label.to_string()
    };
    Suggestion {
        label: label.to_string(),
        insert,
        kind,
        detail: detail.to_string(),
    }
}

fn starts_with_word(text: &str, keyword: &str) -> bool {
    let text = text.trim_start();
    text.len() >= keyword.len()
        && text[..keyword.len()].eq_ignore_ascii_case(keyword)
        && !text[keyword.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
}

fn candidates(blocks: &[String], line: &str, model: &Model) -> Vec<Suggestion> {
    if let Some(qualifier) = line.strip_suffix('.') {
        return after_dot(qualifier, model);
    }
    if line.matches('[').count() > line.matches(']').count() {
        return in_settings(line, model);
    }
    let blank = line.trim().is_empty();
    match blocks.last() {
        None if blank => keywords(&TOP_LEVEL),
        None if starts_with_word(line, "Ref") => tables(model),
        Some(block) if starts_with_word(block, "indexes") => blocks
            .iter()
            .rev()
            .nth(1)
            .and_then(|table| table_of_header(table, model))
            .map(columns)
            .unwrap_or_default(),
        Some(block) if starts_with_word(block, "Table") => {
            if blank {
                keywords(&["indexes", "checks", "Note:"])
            } else if line.split_whitespace().count() == 1 && line.ends_with(' ') {
                types(model)
            } else {
                Vec::new()
            }
        }
        Some(block) if starts_with_word(block, "TableGroup") && blank => tables(model),
        Some(block) if starts_with_word(block, "Project") && blank => {
            keywords(&["database_type:", "Note:"])
        }
        _ => Vec::new(),
    }
}

fn keywords(words: &[&str]) -> Vec<Suggestion> {
    words
        .iter()
        .map(|w| word(w, SuggestionKind::Keyword, "keyword"))
        .collect()
}

fn in_settings(line: &str, model: &Model) -> Vec<Suggestion> {
    let open = &line[line.rfind('[').map_or(0, |i| i + 1)..];
    let last = open.rsplit(',').next().unwrap_or("").trim().to_lowercase();
    if last.ends_with("delete:") || last.ends_with("update:") {
        return ACTIONS
            .iter()
            .map(|a| word(a, SuggestionKind::Setting, "on change"))
            .collect();
    }
    if last.starts_with("ref:") {
        return tables(model);
    }
    SETTINGS
        .iter()
        .map(|s| word(s, SuggestionKind::Setting, "setting"))
        .collect()
}

/// The table a block header names (`Table public.orders as o [..]`).
fn table_of_header<'a>(header: &str, model: &'a Model) -> Option<&'a crate::dbmodel::ModelTable> {
    let rest = header.trim_start().get(5..)?.trim_start();
    let name: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '[' && *c != '{')
        .filter(|c| *c != '"')
        .collect();
    model.table(&name)
}

fn after_dot(qualifier: &str, model: &Model) -> Vec<Suggestion> {
    let name: String = qualifier
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '"' | '.'))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|c| *c != '"')
        .collect();
    let table = model.table(&name).or_else(|| {
        model
            .tables
            .iter()
            .find(|t| t.table.name == name || t.alias.as_deref() == Some(name.as_str()))
    });
    if let Some(table) = table {
        return columns(table);
    }
    model
        .tables
        .iter()
        .filter(|t| t.schema.as_deref() == Some(name.as_str()))
        .map(|t| word(&t.table.name, SuggestionKind::Table, &column_count(t)))
        .collect()
}

fn column_count(table: &crate::dbmodel::ModelTable) -> String {
    match table.table.columns.len() {
        1 => "1 column".to_string(),
        n => format!("{n} columns"),
    }
}

fn tables(model: &Model) -> Vec<Suggestion> {
    model
        .tables
        .iter()
        .map(|t| word(&t.qualified(), SuggestionKind::Table, &column_count(t)))
        .collect()
}

fn columns(table: &crate::dbmodel::ModelTable) -> Vec<Suggestion> {
    table
        .table
        .columns
        .iter()
        .map(|c| word(&c.name, SuggestionKind::Column, &c.data_type))
        .collect()
}

fn types(model: &Model) -> Vec<Suggestion> {
    let own: &[&str] = match model.dialect {
        Dialect::PostgreSql => &[
            "integer",
            "bigint",
            "smallint",
            "serial",
            "bigserial",
            "numeric(10,2)",
            "real",
            "boolean",
            "text",
            "varchar(255)",
            "char(1)",
            "uuid",
            "date",
            "time",
            "timestamp",
            "timestamptz",
            "interval",
            "json",
            "jsonb",
            "bytea",
            "inet",
        ],
        Dialect::MySql | Dialect::MariaDb => &[
            "int",
            "bigint",
            "smallint",
            "tinyint",
            "decimal(10,2)",
            "float",
            "double",
            "boolean",
            "varchar(255)",
            "char(1)",
            "text",
            "longtext",
            "date",
            "datetime",
            "timestamp",
            "time",
            "year",
            "json",
            "blob",
        ],
        Dialect::Sqlite => &["integer", "real", "text", "blob", "numeric"],
    };
    let mut found: Vec<Suggestion> = model
        .enums
        .iter()
        .map(|e| word(&e.qualified(), SuggestionKind::Enum, "enum"))
        .collect();
    found.extend(
        own.iter()
            .map(|t| word(t, SuggestionKind::Type, model.dialect.label())),
    );
    found
}

#[cfg(test)]
#[path = "complete_tests.rs"]
mod tests;
