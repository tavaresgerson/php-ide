//! Edits of a [`Model`] that keep it consistent: renaming or removing a
//! table carries the change to the foreign keys that point at it, to the
//! relation styles and to the areas.

use super::{qualify, Group, Model, ModelTable, RefStyle};
use crate::model::{ForeignKey, Table};

impl Model {
    /// Adds a table in `schema` and returns its id.
    pub fn add_table(&mut self, schema: Option<String>, table: Table) -> u32 {
        let id = self.alloc_id();
        self.tables.push(ModelTable {
            id,
            schema,
            table,
            ..ModelTable::default()
        });
        id
    }

    /// Removes a table, the foreign keys that point at it, its relation
    /// styles, its many-to-many relations and its place in the areas.
    pub fn remove_table(&mut self, id: u32) -> Option<ModelTable> {
        let at = self.tables.iter().position(|t| t.id == id)?;
        let name = self.tables[at].qualified();
        let before = self.clone();
        for (child, original) in self.tables.iter_mut().zip(&before.tables) {
            child
                .table
                .foreign_keys
                .retain(|key| before.parent_of(original, key).as_deref() != Some(name.as_str()));
        }
        let removed = self.tables.remove(at);
        self.refs.retain(|r| r.table != name);
        self.many_to_many
            .retain(|m| m.left != name && m.right != name);
        for group in &mut self.groups {
            group.tables.retain(|t| *t != name);
        }
        self.prune_styles();
        Some(removed)
    }

    /// Renames a table (and moves it to `schema`), updating every
    /// reference to it.
    pub fn rename_table(&mut self, id: u32, schema: Option<String>, name: &str) {
        let Some(old) = self.table_by_id(id).map(ModelTable::qualified) else {
            return;
        };
        let new = qualify(schema.as_deref(), name);
        if old == new {
            return;
        }
        let old_parent = self.table_by_id(id).cloned();
        for child in &mut self.tables {
            let child_schema = child.schema.clone();
            for key in &mut child.table.foreign_keys {
                let points = old_parent.as_ref().is_some_and(|parent| {
                    key.referenced_table == parent.table.name
                        && key.referenced_schema.as_deref().or(child_schema.as_deref())
                            == parent.schema.as_deref()
                });
                if points {
                    key.referenced_table = name.to_string();
                    key.referenced_schema =
                        (schema != child_schema).then(|| schema.clone()).flatten();
                }
            }
        }
        if let Some(table) = self.tables.iter_mut().find(|t| t.id == id) {
            table.schema = schema;
            table.table.name = name.to_string();
        }
        self.rename_references(&old, &new);
    }

    fn rename_references(&mut self, old: &str, new: &str) {
        let rename = |text: &mut String| {
            if text == old {
                *text = new.to_string();
            }
        };
        for style in &mut self.refs {
            rename(&mut style.table);
            if let Some(inline) = &mut style.inline {
                rename(&mut inline.table);
            }
        }
        for relation in &mut self.many_to_many {
            rename(&mut relation.left);
            rename(&mut relation.right);
        }
        for group in &mut self.groups {
            group.tables.iter_mut().for_each(rename);
        }
    }

    /// Adds a foreign key to the table `child` (qualified) pointing at
    /// `parent` (qualified).
    pub fn add_foreign_key(&mut self, child: &str, parent: &str, mut key: ForeignKey) {
        let parent_table = self.table(parent).cloned();
        let Some(child_table) = self.table_mut(child) else {
            return;
        };
        if let Some(parent) = parent_table {
            key.referenced_table = parent.table.name.clone();
            key.referenced_schema = (parent.schema != child_table.schema)
                .then_some(parent.schema)
                .flatten();
        }
        child_table.table.foreign_keys.push(key);
    }

    /// Relation styles whose foreign key is gone are dropped; inline refs
    /// whose column is gone become standalone.
    pub fn prune_styles(&mut self) {
        let tables = self.tables.clone();
        self.refs.retain(|style| {
            tables.iter().any(|t| {
                t.qualified() == style.table
                    && t.table
                        .foreign_keys
                        .iter()
                        .any(|k| k.columns == style.columns)
            })
        });
        for style in &mut self.refs {
            let keep = style.inline.as_ref().is_some_and(|at| {
                tables
                    .iter()
                    .any(|t| t.qualified() == at.table && t.table.column(&at.column).is_some())
            });
            if !keep {
                style.inline = None;
            }
        }
    }

    /// A style for every foreign key that has none (written as a
    /// standalone `Ref`).
    pub fn ensure_styles(&mut self) {
        self.prune_styles();
        let mut missing = Vec::new();
        for table in &self.tables {
            for key in &table.table.foreign_keys {
                if self.style(&table.qualified(), &key.columns).is_none() {
                    missing.push((table.qualified(), key.columns.clone()));
                }
            }
        }
        for (table, columns) in missing {
            let id = self.alloc_id();
            self.refs.push(RefStyle {
                id,
                table,
                columns,
                ..RefStyle::default()
            });
        }
    }

    /// Adds an area with the given tables and returns its id.
    pub fn add_group(&mut self, name: &str, tables: Vec<String>, color: Option<String>) -> u32 {
        let id = self.alloc_id();
        self.groups.push(Group {
            id,
            name: name.to_string(),
            tables,
            color,
            note: None,
        });
        id
    }

    /// The area a table is in, if any.
    pub fn group_of(&self, table: &str) -> Option<&Group> {
        self.groups
            .iter()
            .find(|g| g.tables.iter().any(|t| t == table))
    }

    /// A table name not used yet: `base`, `base_2`, `base_3`…
    pub fn free_table_name(&self, schema: Option<&str>, base: &str) -> String {
        let taken = |name: &str| self.table(&qualify(schema, name)).is_some();
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base}_{n}"))
            .find(|name| !taken(name))
            .unwrap_or_else(|| base.to_string())
    }
}
