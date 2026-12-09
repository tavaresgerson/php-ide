//! The model's documentation (40.2), like MySQL Workbench's DBDoc: every
//! table with its note, columns, keys, indexes and the tables that refer
//! to it; the enums, the areas and the sticky notes. As Markdown (the
//! diagram as an image beside it) or as one self-contained HTML page with
//! the diagram drawn in it.

use std::fmt::Write;

use super::{Model, ModelTable};
use crate::model::{FkAction, IndexPart};

/// One table's facts, written the same way in both formats.
struct TableDoc {
    name: String,
    note: Option<String>,
    area: Option<String>,
    /// Column, type, null, default, key, note.
    columns: Vec<[String; 6]>,
    indexes: Vec<String>,
    references: Vec<String>,
    referenced_by: Vec<String>,
}

fn key_of(model: &Model, table: &ModelTable, column: &str) -> String {
    let mut keys = Vec::new();
    if table.table.in_primary_key(column) {
        keys.push("PK".to_string());
    }
    for key in &table.table.foreign_keys {
        if let Some(at) = key.columns.iter().position(|c| c == column) {
            let parent = model.parent_of(table, key).unwrap_or_default();
            let target = key.referenced_columns.get(at).cloned().unwrap_or_default();
            keys.push(format!("FK → {parent}.{target}"));
        }
    }
    let unique = table
        .table
        .indexes
        .iter()
        .any(|i| i.unique && i.parts.len() == 1 && i.parts[0].column() == Some(column));
    if unique {
        keys.push("UQ".to_string());
    }
    keys.join(", ")
}

fn action(name: &str, action: FkAction) -> Option<String> {
    (action != FkAction::NoAction).then(|| format!("on {name} {}", action.sql().to_lowercase()))
}

fn table_doc(model: &Model, table: &ModelTable) -> TableDoc {
    let name = table.qualified();
    let columns = table
        .table
        .columns
        .iter()
        .map(|c| {
            [
                c.name.clone(),
                c.data_type.clone(),
                if c.nullable { "yes" } else { "no" }.to_string(),
                c.default.clone().unwrap_or_default(),
                key_of(model, table, &c.name),
                c.comment.clone().unwrap_or_default(),
            ]
        })
        .collect();
    let indexes = table
        .table
        .indexes
        .iter()
        .map(|i| {
            let parts: Vec<String> = i
                .parts
                .iter()
                .map(|p| match p {
                    IndexPart::Column(c) => c.clone(),
                    IndexPart::Expression(e) => format!("({e})"),
                })
                .collect();
            let kind = if i.unique { "unique " } else { "" };
            let label = i
                .name
                .clone()
                .map(|n| format!(" `{n}`"))
                .unwrap_or_default();
            format!("{kind}index{label} on ({})", parts.join(", "))
        })
        .collect();
    TableDoc {
        area: model
            .groups
            .iter()
            .find(|g| g.tables.contains(&name))
            .map(|g| g.name.clone()),
        note: table.table.comment.clone(),
        columns,
        indexes,
        references: references(model, table),
        referenced_by: referenced_by(model, &name),
        name,
    }
}

fn references(model: &Model, table: &ModelTable) -> Vec<String> {
    table
        .table
        .foreign_keys
        .iter()
        .map(|key| {
            let parent = model.parent_of(table, key).unwrap_or_default();
            let mut text = format!(
                "({}) → {parent}({})",
                key.columns.join(", "),
                key.referenced_columns.join(", ")
            );
            for extra in [
                action("delete", key.on_delete),
                action("update", key.on_update),
            ]
            .into_iter()
            .flatten()
            {
                text.push_str(&format!(", {extra}"));
            }
            text
        })
        .collect()
}

fn referenced_by(model: &Model, name: &str) -> Vec<String> {
    let mut found = Vec::new();
    for other in &model.tables {
        for key in &other.table.foreign_keys {
            if model.parent_of(other, key).as_deref() == Some(name) {
                found.push(format!("{}({})", other.qualified(), key.columns.join(", ")));
            }
        }
    }
    found
}

fn title_line(model: &Model, title: &str) -> String {
    let (tables, relations) = model.summary();
    format!(
        "{title}: {} model, {tables} {}, {relations} {}",
        model.dialect.label(),
        if tables == 1 { "table" } else { "tables" },
        if relations == 1 {
            "relationship"
        } else {
            "relationships"
        }
    )
}

/// The documentation as Markdown; `image` is the diagram's file, shown at
/// the top when given.
pub fn markdown(model: &Model, title: &str, image: Option<&str>) -> String {
    let mut out = format!("# {title}\n\n{}\n\n", title_line(model, title));
    if let Some(note) = model.project.as_ref().and_then(|p| p.note.as_ref()) {
        let _ = writeln!(out, "{}\n", note.trim());
    }
    if let Some(image) = image {
        let _ = writeln!(out, "![The diagram of {title}]({image})\n");
    }
    out.push_str("## Tables\n\n");
    for table in &model.tables {
        let name = table.qualified();
        let _ = writeln!(out, "- [{name}](#{})", anchor(&name));
    }
    for table in &model.tables {
        markdown_table(&mut out, &table_doc(model, table));
    }
    markdown_rest(&mut out, model);
    out
}

fn md(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn markdown_table(out: &mut String, doc: &TableDoc) {
    let _ = writeln!(out, "\n### {}\n", doc.name);
    if let Some(note) = &doc.note {
        let _ = writeln!(out, "{}\n", note.trim());
    }
    if let Some(area) = &doc.area {
        let _ = writeln!(out, "Area: {area}\n");
    }
    out.push_str("| Column | Type | Null | Default | Key | Note |\n|---|---|---|---|---|---|\n");
    for row in &doc.columns {
        let cells: Vec<String> = row.iter().map(|c| md(c)).collect();
        let _ = writeln!(out, "| {} |", cells.join(" | "));
    }
    for (label, list) in [
        ("Indexes", &doc.indexes),
        ("References", &doc.references),
        ("Referenced by", &doc.referenced_by),
    ] {
        if !list.is_empty() {
            let _ = writeln!(out, "\n{label}:\n");
            for item in list {
                let _ = writeln!(out, "- {item}");
            }
        }
    }
}

fn markdown_rest(out: &mut String, model: &Model) {
    if !model.enums.is_empty() {
        out.push_str("\n## Enums\n");
        for e in &model.enums {
            let values: Vec<&str> = e.values.iter().map(|v| v.name.as_str()).collect();
            let _ = writeln!(out, "\n### {}\n\n{}", e.qualified(), values.join(", "));
        }
    }
    if !model.groups.is_empty() {
        out.push_str("\n## Areas\n\n");
        for g in &model.groups {
            let note = g
                .note
                .as_deref()
                .map(|n| format!(" — {}", n.trim()))
                .unwrap_or_default();
            let _ = writeln!(out, "- **{}**: {}{note}", g.name, g.tables.join(", "));
        }
    }
    if !model.notes.is_empty() {
        out.push_str("\n## Notes\n\n");
        for n in &model.notes {
            let _ = writeln!(out, "- {}", md(n.text.trim()));
        }
    }
}

/// A heading's anchor as GitHub writes it.
pub fn anchor(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            'a'..='z' | '0'..='9' | '_' | '-' => Some(c),
            ' ' => Some('-'),
            _ => None,
        })
        .collect()
}

#[path = "docs_html.rs"]
mod html;
pub use html::html;

#[cfg(test)]
#[path = "docs_tests.rs"]
mod tests;
