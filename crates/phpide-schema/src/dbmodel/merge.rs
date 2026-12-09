//! Tables from elsewhere brought into a model (40.1): a data source's
//! schema, an SQL dump, another tool's DBML, the clipboard. A table the
//! model already has (by its qualified name) is replaced, kept, or brought
//! in under another name; the enums, areas, notes and many-to-many
//! relations come along when the model has nothing of that name.

use super::{Model, ModelTable};

/// What to do with a table the model already has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Conflict {
    /// Brought in as `name_2` (the clipboard's way).
    #[default]
    Rename,
    /// The model's table gives way, keeping its id, color and place.
    Replace,
    /// The model's table stays; the imported one is left out.
    Keep,
}

impl Conflict {
    pub const ALL: [Conflict; 3] = [Conflict::Rename, Conflict::Replace, Conflict::Keep];

    pub fn label(self) -> &'static str {
        match self {
            Conflict::Rename => "Import it under another name",
            Conflict::Replace => "Replace the model's table",
            Conflict::Keep => "Keep the model's table",
        }
    }
}

/// What a merge did, by the tables' names in the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Merged {
    pub added: Vec<String>,
    pub replaced: Vec<String>,
    pub kept: Vec<String>,
    /// `(name in the import, name in the model)`.
    pub renamed: Vec<(String, String)>,
    pub enums: usize,
}

impl Merged {
    /// One line for the user: what was imported and what was not.
    pub fn summary(&self) -> String {
        let count =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = vec![format!(
            "{} imported",
            count(self.added.len(), "table", "tables")
        )];
        if !self.replaced.is_empty() {
            parts.push(format!("{} replaced", self.replaced.len()));
        }
        if !self.kept.is_empty() {
            parts.push(format!("{} kept as they were", self.kept.len()));
        }
        if !self.renamed.is_empty() {
            let names: Vec<&str> = self.renamed.iter().map(|(_, to)| to.as_str()).collect();
            parts.push(format!("renamed: {}", names.join(", ")));
        }
        if self.enums > 0 {
            parts.push(count(self.enums, "enum", "enums"));
        }
        parts.join("; ")
    }
}

/// The tables of `incoming` that `model` already has.
pub fn conflicts(model: &Model, incoming: &Model) -> Vec<String> {
    incoming
        .tables
        .iter()
        .map(ModelTable::qualified)
        .filter(|name| model.table(name).is_some())
        .collect()
}

/// Brings `incoming` into `model`.
pub fn merge(model: &mut Model, incoming: Model, conflict: Conflict) -> Merged {
    let mut merged = Merged::default();
    let mut renamed: Vec<(String, String)> = Vec::new();
    if conflict == Conflict::Rename {
        for table in &incoming.tables {
            let schema = table.schema.as_deref();
            if model.table(&table.qualified()).is_some() {
                let name = model.free_table_name(schema, &table.table.name);
                renamed.push((table.table.name.clone(), name));
            }
        }
    }
    merged.enums = merge_enums(model, &incoming, conflict);
    for table in &incoming.tables {
        let mut table = table.clone();
        let original = table.qualified();
        rename_references(&mut table, &renamed);
        let exists = model.table(&table.qualified()).is_some();
        match (exists, conflict) {
            (true, Conflict::Keep) => merged.kept.push(original),
            (true, Conflict::Replace) => {
                if let Some(found) = model.table_mut(&original) {
                    found.table = table.table;
                    found.alias = table.alias;
                    found.settings = table.settings;
                    found.column_settings = table.column_settings;
                }
                merged.replaced.push(original);
            }
            _ => {
                let name = table.qualified();
                if name != original {
                    merged.renamed.push((original, name.clone()));
                }
                let color = table.color.take();
                let id = model.add_table(table.schema.clone(), table.table);
                if let Some(added) = model.tables.iter_mut().find(|t| t.id == id) {
                    added.color = color;
                }
                merged.added.push(name);
            }
        }
    }
    merge_extras(model, incoming, &renamed);
    model.ensure_styles();
    merged
}

/// A table under its new name, and its keys pointing at the new names.
fn rename_references(table: &mut ModelTable, renamed: &[(String, String)]) {
    let new_name = |name: &str| renamed.iter().find(|(old, _)| old == name).map(|(_, n)| n);
    if let Some(name) = new_name(&table.table.name) {
        table.table.name = name.clone();
    }
    for key in &mut table.table.foreign_keys {
        if let Some(name) = new_name(&key.referenced_table) {
            key.referenced_table = name.clone();
        }
    }
}

/// Enums the model lacks (all of them replaced on Replace).
fn merge_enums(model: &mut Model, incoming: &Model, conflict: Conflict) -> usize {
    let mut count = 0;
    for found in &incoming.enums {
        match model
            .enums
            .iter_mut()
            .find(|e| e.qualified() == found.qualified())
        {
            Some(existing) if conflict == Conflict::Replace => {
                existing.values = found.values.clone();
                count += 1;
            }
            Some(_) => {}
            None => {
                let id = model.alloc_id();
                model.enums.push(super::Enum {
                    id,
                    ..found.clone()
                });
                count += 1;
            }
        }
    }
    count
}

/// Areas, sticky notes and many-to-many relations of a DBML import, when
/// the model has none of that name.
fn merge_extras(model: &mut Model, incoming: Model, renamed: &[(String, String)]) {
    let rename = |name: &String| {
        renamed
            .iter()
            .find(|(old, _)| old == name)
            .map_or_else(|| name.clone(), |(_, new)| new.clone())
    };
    for group in incoming.groups {
        if !model.groups.iter().any(|g| g.name == group.name) {
            let tables = group.tables.iter().map(rename).collect();
            let id = model.add_group(&group.name, tables, group.color);
            if let Some(added) = model.groups.iter_mut().find(|g| g.id == id) {
                added.note = group.note;
            }
        }
    }
    for note in incoming.notes {
        if !model.notes.iter().any(|n| n.name == note.name) {
            let id = model.alloc_id();
            model.notes.push(super::StickyNote { id, ..note });
        }
    }
    for many in incoming.many_to_many {
        let (left, right) = (rename(&many.left), rename(&many.right));
        if model.table(&left).is_some() && model.table(&right).is_some() {
            let id = model.alloc_id();
            model.many_to_many.push(super::ManyToMany {
                id,
                left,
                right,
                ..many
            });
        }
    }
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
