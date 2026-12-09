//! Edits from the Inspector (38.5): names and types are applied when the
//! field is left; notes as they are typed, joined into one undo step per
//! field.

use phpide_schema::dbmodel::{qualify, EnumValue, Model};
use phpide_schema::{Dialect, FkAction, Index, IndexPart, PrimaryKey};

use super::state::ModelTab;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Field {
    ModelName(String),
    Dialect(Dialect),
    ModelNote(String),
    TableName {
        id: u32,
        name: String,
    },
    TableSchema {
        id: u32,
        schema: String,
    },
    TableNote {
        id: u32,
        text: String,
    },
    ColumnName {
        id: u32,
        at: usize,
        name: String,
    },
    ColumnType {
        id: u32,
        at: usize,
        text: String,
    },
    ColumnNullable {
        id: u32,
        at: usize,
        nullable: bool,
    },
    /// Puts the column in the primary key or takes it out.
    ColumnKey {
        id: u32,
        at: usize,
    },
    ColumnUnique {
        id: u32,
        at: usize,
    },
    ColumnDefault {
        id: u32,
        at: usize,
        text: String,
    },
    RemoveColumn {
        id: u32,
        at: usize,
    },
    MoveColumn {
        id: u32,
        from: usize,
        to: usize,
    },
    OnDelete {
        id: u32,
        action: FkAction,
    },
    OnUpdate {
        id: u32,
        action: FkAction,
    },
    RelationName {
        id: u32,
        name: String,
    },
    AreaNote {
        id: u32,
        text: String,
    },
    AreaRemoveTable {
        id: u32,
        table: String,
    },
    NoteText {
        id: u32,
        text: String,
    },
    EnumName {
        id: u32,
        name: String,
    },
    /// One value per line.
    EnumValues {
        id: u32,
        text: String,
    },
}

fn non_empty(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_string())
}

impl ModelTab {
    pub(crate) fn edit_field(&mut self, field: Field) {
        match field {
            Field::TableName { id, name } => {
                let name = name.trim().to_string();
                if !name.is_empty() {
                    self.rename_table(id, &name);
                }
            }
            Field::TableSchema { id, schema } => self.move_schema(id, schema.trim()),
            Field::ModelNote(text) => self.change_joined("model-note", |model, _| {
                if let Some(project) = &mut model.project {
                    project.note = non_empty(&text);
                }
            }),
            Field::TableNote { id, text } => {
                self.change_joined(&format!("table-note-{id}"), |model, _| {
                    if let Some(t) = model.tables.iter_mut().find(|t| t.id == id) {
                        t.table.comment = non_empty(&text);
                    }
                })
            }
            Field::NoteText { id, text } => {
                self.change_joined(&format!("note-{id}"), |model, _| {
                    if let Some(n) = model.notes.iter_mut().find(|n| n.id == id) {
                        n.text = text;
                    }
                })
            }
            Field::AreaNote { id, text } => {
                self.change_joined(&format!("area-note-{id}"), |model, _| {
                    if let Some(g) = model.groups.iter_mut().find(|g| g.id == id) {
                        g.note = non_empty(&text);
                    }
                })
            }
            Field::ColumnName { id, at, name } => self.rename_column(id, at, name.trim()),
            Field::EnumValues { id, text } => self
                .change_joined(&format!("enum-values-{id}"), |model, _| {
                    apply(model, Field::EnumValues { id, text })
                }),
            other => self.change(|model, _| apply(model, other)),
        }
    }

    fn move_schema(&mut self, id: u32, schema: &str) {
        let Some(table) = self.table(id).cloned() else {
            return;
        };
        let schema = (!schema.is_empty()).then(|| schema.to_string());
        if schema == table.schema {
            return;
        }
        let old = table.qualified();
        let new = qualify(schema.as_deref(), &table.table.name);
        if self.model().table(&new).is_some() {
            return;
        }
        self.change(|model, layout| {
            model.rename_table(id, schema, &table.table.name);
            layout.rename(&old, &new);
        });
    }

    /// Renames a column and every key, index and reference that names it.
    fn rename_column(&mut self, id: u32, at: usize, name: &str) {
        let Some(table) = self.table(id).cloned() else {
            return;
        };
        let Some(old) = table.table.columns.get(at).map(|c| c.name.clone()) else {
            return;
        };
        if name.is_empty() || name == old || table.table.column(name).is_some() {
            return;
        }
        let qualified = table.qualified();
        self.change(|model, _| {
            rename_in_model(model, &qualified, &old, name);
        });
    }
}

fn rename_in_model(model: &mut Model, table: &str, old: &str, new: &str) {
    let rename = |names: &mut Vec<String>| {
        for name in names.iter_mut() {
            if name == old {
                *name = new.to_string();
            }
        }
    };
    let snapshot = model.clone();
    for other in &mut model.tables {
        let is_self = other.qualified() == table;
        let original = snapshot.table_by_id(other.id).cloned().unwrap_or_default();
        for key in &mut other.table.foreign_keys {
            if snapshot.parent_of(&original, key).as_deref() == Some(table) {
                rename(&mut key.referenced_columns);
            }
            if is_self {
                rename(&mut key.columns);
            }
        }
        if !is_self {
            continue;
        }
        if let Some(column) = other.table.column_mut(old) {
            column.name = new.to_string();
        }
        if let Some(key) = &mut other.table.primary_key {
            rename(&mut key.columns);
        }
        for index in &mut other.table.indexes {
            for part in &mut index.parts {
                if part.column() == Some(old) {
                    *part = IndexPart::Column(new.to_string());
                }
            }
        }
    }
    for style in &mut model.refs {
        if style.table == table {
            rename(&mut style.columns);
        }
        if let Some(inline) = &mut style.inline {
            if inline.table == table && inline.column == old {
                inline.column = new.to_string();
            }
        }
    }
}

/// The edits that need no more than the model.
fn apply(model: &mut Model, field: Field) {
    match field {
        Field::ModelName(name) => {
            if let Some(project) = &mut model.project {
                project.name = name.trim().to_string();
            }
        }
        Field::Dialect(dialect) => {
            model.dialect = dialect;
            if model.project.is_none() {
                let id = model.alloc_id();
                model.project = Some(phpide_schema::dbmodel::Project {
                    id,
                    name: "model".into(),
                    ..Default::default()
                });
            }
        }
        Field::OnDelete { id, action } | Field::OnUpdate { id, action } => {
            let delete = matches!(field, Field::OnDelete { .. });
            with_key(model, id, |key| {
                if delete {
                    key.on_delete = action;
                } else {
                    key.on_update = action;
                }
            });
        }
        Field::RelationName { id, name } => {
            with_key(model, id, |key| key.name = non_empty(name.trim()))
        }
        Field::AreaRemoveTable { id, table } => {
            if let Some(g) = model.groups.iter_mut().find(|g| g.id == id) {
                g.tables.retain(|t| *t != table);
            }
        }
        Field::EnumName { id, name } => rename_enum(model, id, name.trim()),
        Field::EnumValues { id, text } => {
            if let Some(e) = model.enums.iter_mut().find(|e| e.id == id) {
                e.values = text
                    .lines()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|v| EnumValue {
                        name: v.to_string(),
                        note: e
                            .values
                            .iter()
                            .find(|old| old.name == v)
                            .and_then(|old| old.note.clone()),
                    })
                    .collect();
            }
        }
        other => column_edit(model, other),
    }
}

fn with_key(model: &mut Model, style: u32, edit: impl FnOnce(&mut phpide_schema::ForeignKey)) {
    let Some(found) = model.refs.iter().find(|s| s.id == style).cloned() else {
        return;
    };
    if let Some(t) = model.table_mut(&found.table) {
        if let Some(key) = t
            .table
            .foreign_keys
            .iter_mut()
            .find(|k| k.columns == found.columns)
        {
            edit(key);
        }
    }
}

fn rename_enum(model: &mut Model, id: u32, name: &str) {
    if name.is_empty() || model.enums.iter().any(|e| e.name == name && e.id != id) {
        return;
    }
    let Some(found) = model.enums.iter_mut().find(|e| e.id == id) else {
        return;
    };
    let old = std::mem::replace(&mut found.name, name.to_string());
    for table in &mut model.tables {
        for column in &mut table.table.columns {
            if column.data_type == old {
                column.data_type = name.to_string();
            }
        }
    }
}

/// Column edits of the Inspector's grid.
fn column_edit(model: &mut Model, field: Field) {
    let id = match &field {
        Field::ColumnType { id, .. }
        | Field::ColumnNullable { id, .. }
        | Field::ColumnKey { id, .. }
        | Field::ColumnUnique { id, .. }
        | Field::ColumnDefault { id, .. }
        | Field::RemoveColumn { id, .. }
        | Field::MoveColumn { id, .. } => *id,
        _ => return,
    };
    let qualified = model
        .table_by_id(id)
        .map(|t| t.qualified())
        .unwrap_or_default();
    let Some(table) = model.tables.iter_mut().find(|t| t.id == id) else {
        return;
    };
    let table = &mut table.table;
    match field {
        Field::ColumnType { at, text, .. } => {
            if let Some(c) = table
                .columns
                .get_mut(at)
                .filter(|_| !text.trim().is_empty())
            {
                c.data_type = text.trim().to_string();
            }
        }
        Field::ColumnNullable { at, nullable, .. } => {
            if let Some(c) = table.columns.get_mut(at) {
                c.nullable = nullable;
            }
        }
        Field::ColumnKey { at, .. } => toggle_key(table, at),
        Field::ColumnUnique { at, .. } => toggle_unique(table, at),
        Field::ColumnDefault { at, text, .. } => {
            if let Some(c) = table.columns.get_mut(at) {
                c.default = non_empty(text.trim());
            }
        }
        Field::RemoveColumn { at, .. } => {
            if let Some(name) = remove_column(table, at) {
                drop_references(model, &qualified, &name);
            }
        }
        Field::MoveColumn { from, to, .. }
            if from < table.columns.len() && to < table.columns.len() =>
        {
            let column = table.columns.remove(from);
            table.columns.insert(to, column);
        }
        _ => {}
    }
    model.prune_styles();
}

/// Foreign keys of other tables that point at a removed column go too.
fn drop_references(model: &mut Model, table: &str, column: &str) {
    let snapshot = model.clone();
    for other in &mut model.tables {
        let Some(original) = snapshot.table_by_id(other.id) else {
            continue;
        };
        other.table.foreign_keys.retain(|key| {
            let points = snapshot.parent_of(original, key).as_deref() == Some(table);
            !(points && key.referenced_columns.iter().any(|c| c == column))
        });
    }
}

fn toggle_key(table: &mut phpide_schema::Table, at: usize) {
    let Some(name) = table.columns.get(at).map(|c| c.name.clone()) else {
        return;
    };
    let key = table.primary_key.get_or_insert_with(|| PrimaryKey {
        name: None,
        columns: Vec::new(),
    });
    if let Some(position) = key.columns.iter().position(|c| *c == name) {
        key.columns.remove(position);
    } else {
        key.columns.push(name.clone());
        if let Some(column) = table.column_mut(&name) {
            column.nullable = false;
        }
    }
    if table
        .primary_key
        .as_ref()
        .is_some_and(|k| k.columns.is_empty())
    {
        table.primary_key = None;
    }
}

fn toggle_unique(table: &mut phpide_schema::Table, at: usize) {
    let Some(name) = table.columns.get(at).map(|c| c.name.clone()) else {
        return;
    };
    let single = |index: &Index| {
        index.unique && index.parts.len() == 1 && index.parts[0].column() == Some(name.as_str())
    };
    if table.indexes.iter().any(single) {
        table.indexes.retain(|index| !single(index));
    } else {
        table.indexes.push(Index {
            name: None,
            parts: vec![IndexPart::Column(name)],
            unique: true,
            constraint: true,
            predicate: None,
        });
    }
}

fn remove_column(table: &mut phpide_schema::Table, at: usize) -> Option<String> {
    if at >= table.columns.len() {
        return None;
    }
    let name = table.columns.remove(at).name;
    if let Some(key) = &mut table.primary_key {
        key.columns.retain(|c| *c != name);
        if key.columns.is_empty() {
            table.primary_key = None;
        }
    }
    table.foreign_keys.retain(|k| !k.columns.contains(&name));
    table
        .indexes
        .retain(|i| !i.parts.iter().any(|p| p.column() == Some(name.as_str())));
    Some(name)
}
