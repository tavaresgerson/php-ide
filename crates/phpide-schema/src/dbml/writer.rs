//! Writing a model back (D38): each element rendered in canonical DBML,
//! and the document assembled with the smallest change — the original
//! text of every block whose element did not change, the new rendering of
//! the ones that did, new blocks at the end.

use std::collections::{HashMap, HashSet};

use super::render::{action, name, qualified, string, table};
use super::{Document, Key, SourceItem};
use crate::dbmodel::{Enum, Group, ManyToMany, Model, ModelTable, RefStyle, StickyNote};
use crate::model::{FkAction, ForeignKey};

/// Every block of the model in canonical order: project, enums, tables,
/// relations, areas, notes, kept blocks.
fn elements(model: &Model) -> Vec<(Key, String)> {
    let mut out = Vec::new();
    if let Some(text) = project(model) {
        out.push((Key::Project, text));
    }
    for found in &model.enums {
        out.push((Key::Enum(found.id), enumeration(found)));
    }
    for item in &model.tables {
        out.push((Key::Table(item.id), table(model, item)));
    }
    for style in &model.refs {
        if let Some(text) = standalone_ref(model, style) {
            out.push((Key::Ref(style.id), text));
        }
    }
    for relation in &model.many_to_many {
        out.push((Key::ManyToMany(relation.id), many_to_many(model, relation)));
    }
    for group in &model.groups {
        out.push((Key::Group(group.id), group_block(model, group)));
    }
    for note in &model.notes {
        out.push((Key::Note(note.id), sticky(note)));
    }
    for raw in &model.raw {
        out.push((Key::Raw(raw.id), raw.text.clone()));
    }
    out
}

/// The whole model in canonical DBML (no original text to keep).
pub fn render_model(model: &Model) -> String {
    let mut model = model.clone();
    model.ensure_styles();
    let blocks: Vec<String> = elements(&model).into_iter().map(|(_, text)| text).collect();
    let mut text = blocks.join("\n\n");
    text.push('\n');
    text
}

pub(crate) fn write(document: &mut Document) -> String {
    document.model.ensure_styles();
    let current = elements(&document.model);
    let before: HashMap<Key, String> = elements(&document.base).into_iter().collect();
    let by_key: HashMap<Key, &String> = current.iter().map(|(k, t)| (*k, t)).collect();
    let mut out = String::new();
    let mut items = Vec::new();
    let mut written = HashSet::new();
    for item in &document.items {
        let Some(text) = by_key.get(&item.key) else {
            continue;
        };
        let body = if before.get(&item.key) == Some(*text) {
            item.body.clone()
        } else {
            (*text).clone()
        };
        out.push_str(&item.leading);
        out.push_str(&body);
        written.insert(item.key);
        items.push(SourceItem {
            key: item.key,
            leading: item.leading.clone(),
            body,
        });
    }
    for (key, text) in &current {
        if written.contains(key) {
            continue;
        }
        let leading = if out.is_empty() { "" } else { "\n\n" }.to_string();
        out.push_str(&leading);
        out.push_str(text);
        items.push(SourceItem {
            key: *key,
            leading,
            body: text.clone(),
        });
    }
    let trailing = if document.trailing.is_empty() {
        "\n".to_string()
    } else {
        document.trailing.clone()
    };
    out.push_str(&trailing);
    document.items = items;
    document.trailing = trailing;
    document.base = document.model.clone();
    out
}

fn project(model: &Model) -> Option<String> {
    let project = model.project.as_ref()?;
    let mut lines = vec![format!(
        "  database_type: {}",
        string(model.dialect.label(), "")
    )];
    for (key, value) in &project.settings {
        if !key.eq_ignore_ascii_case("database_type") {
            lines.push(format!("  {key}: {value}"));
        }
    }
    if let Some(note) = &project.note {
        lines.push(format!("  Note: {}", string(note, "  ")));
    }
    let head = if project.name.is_empty() {
        "Project".to_string()
    } else {
        format!("Project {}", name(&project.name))
    };
    Some(format!("{head} {{\n{}\n}}", lines.join("\n")))
}

fn enumeration(found: &Enum) -> String {
    let mut head = format!("enum {}", qualified(found.schema.as_deref(), &found.name));
    if let Some(alias) = &found.alias {
        head.push_str(&format!(" as {}", name(alias)));
    }
    let values: Vec<String> = found
        .values
        .iter()
        .map(|value| match &value.note {
            Some(note) => format!("  {} [note: {}]", name(&value.name), string(note, "  ")),
            None => format!("  {}", name(&value.name)),
        })
        .collect();
    format!("{head} {{\n{}\n}}", values.join("\n"))
}

/// `table.column` or `table.(a, b)`.
fn endpoint(table: &ModelTable, columns: &[String]) -> String {
    let base = qualified(table.schema.as_deref(), &table.table.name);
    match columns {
        [one] => format!("{base}.{}", name(one)),
        many => format!(
            "{base}.({})",
            many.iter().map(|c| name(c)).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// The foreign key a style describes, with its child and parent tables.
fn key_of<'a>(
    model: &'a Model,
    style: &RefStyle,
) -> Option<(&'a ModelTable, &'a ForeignKey, &'a ModelTable)> {
    let child = model.table(&style.table)?;
    let key = child
        .table
        .foreign_keys
        .iter()
        .find(|k| k.columns == style.columns)?;
    let parent = model.table(&model.parent_of(child, key)?)?;
    Some((child, key, parent))
}

/// Whether the relation can be written inline (no name, actions, color,
/// note or other settings; one column), and where.
fn inline_place(model: &Model, style: &RefStyle) -> Option<(String, String)> {
    let at = style.inline.as_ref()?;
    let (child, key, _) = key_of(model, style)?;
    let plain = key.name.is_none()
        && key.on_delete == FkAction::NoAction
        && key.on_update == FkAction::NoAction
        && style.color.is_none()
        && style.note.is_none()
        && style.settings.is_empty()
        && key.columns.len() == 1;
    let on_child = at.table == child.qualified() && at.column == key.columns[0];
    let on_parent = !style.one_to_one && key.referenced_columns.first() == Some(&at.column);
    (plain && (on_child || on_parent)).then(|| (at.table.clone(), at.column.clone()))
}

/// The `ref:` settings written on a column.
pub(crate) fn inline_refs(model: &Model, host: &ModelTable, column: &str) -> Vec<String> {
    let host_name = host.qualified();
    let mut out = Vec::new();
    for style in &model.refs {
        let Some((table, at_column)) = inline_place(model, style) else {
            continue;
        };
        if table != host_name || at_column != column {
            continue;
        }
        let Some((child, key, parent)) = key_of(model, style) else {
            continue;
        };
        let text = if child.qualified() == host_name && key.columns[0] == column {
            let op = if style.one_to_one { "-" } else { ">" };
            format!("ref: {op} {}", endpoint(parent, &key.referenced_columns))
        } else {
            format!("ref: < {}", endpoint(child, &key.columns))
        };
        out.push(text);
    }
    out
}

fn standalone_ref(model: &Model, style: &RefStyle) -> Option<String> {
    if inline_place(model, style).is_some() {
        return None;
    }
    let (child, key, parent) = key_of(model, style)?;
    let relation = if style.one_to_one {
        format!(
            "{} - {}",
            endpoint(parent, &key.referenced_columns),
            endpoint(child, &key.columns)
        )
    } else {
        format!(
            "{} > {}",
            endpoint(child, &key.columns),
            endpoint(parent, &key.referenced_columns)
        )
    };
    let mut settings = Vec::new();
    if key.on_delete != FkAction::NoAction {
        settings.push(format!("delete: {}", action(key.on_delete)));
    }
    if key.on_update != FkAction::NoAction {
        settings.push(format!("update: {}", action(key.on_update)));
    }
    settings.extend(style_settings(&style.color, &style.note, &style.settings));
    let head = match &key.name {
        Some(key_name) => format!("Ref {}", name(key_name)),
        None => "Ref".into(),
    };
    Some(with_settings(format!("{head}: {relation}"), &settings))
}

fn style_settings(
    color: &Option<String>,
    note: &Option<String>,
    extra: &[(String, String)],
) -> Vec<String> {
    let mut settings = Vec::new();
    if let Some(color) = color {
        settings.push(format!("color: {color}"));
    }
    if let Some(note) = note {
        settings.push(format!("note: {}", string(note, "")));
    }
    for (key, value) in extra {
        settings.push(format!("{key}: {value}"));
    }
    settings
}

fn with_settings(mut text: String, settings: &[String]) -> String {
    if !settings.is_empty() {
        text.push_str(&format!(" [{}]", settings.join(", ")));
    }
    text
}

fn many_to_many(model: &Model, relation: &ManyToMany) -> String {
    let side = |table: &str, columns: &[String]| match model.table(table) {
        Some(found) => endpoint(found, columns),
        None => format!("{table}.{}", columns.join(".")),
    };
    let head = match &relation.name {
        Some(relation_name) => format!("Ref {}", name(relation_name)),
        None => "Ref".into(),
    };
    let text = format!(
        "{head}: {} <> {}",
        side(&relation.left, &relation.left_columns),
        side(&relation.right, &relation.right_columns)
    );
    with_settings(text, &style_settings(&relation.color, &relation.note, &[]))
}

fn group_block(model: &Model, group: &Group) -> String {
    let mut settings = Vec::new();
    if let Some(color) = &group.color {
        settings.push(format!("color: {color}"));
    }
    if let Some(note) = &group.note {
        settings.push(format!("note: {}", string(note, "")));
    }
    let head = with_settings(format!("TableGroup {}", name(&group.name)), &settings);
    let lines: Vec<String> = group
        .tables
        .iter()
        .map(|table_name| match model.table(table_name) {
            Some(found) => format!(
                "  {}",
                qualified(found.schema.as_deref(), &found.table.name)
            ),
            None => format!("  {}", name(table_name)),
        })
        .collect();
    if lines.is_empty() {
        return format!("{head} {{\n}}");
    }
    format!("{head} {{\n{}\n}}", lines.join("\n"))
}

fn sticky(note: &StickyNote) -> String {
    let mut head = format!("Note {}", name(&note.name));
    if let Some(color) = &note.color {
        head.push_str(&format!(" [color: {color}]"));
    }
    format!("{head} {{\n  {}\n}}", string(&note.text, "  "))
}
