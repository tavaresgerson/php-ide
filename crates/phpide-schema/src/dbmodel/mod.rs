//! The project's model (PLANO-3X, Phase 37): what a `.dbml` file holds,
//! as the modeler edits it (D38).
//!
//! Tables keep the editable [`Table`] of Phase 24, so the DDL generators,
//! the diff and the comparison work on a model as they do on a schema; the
//! rest is what DBML adds — schemas, colors, notes, enums, areas
//! (`TableGroup`), sticky notes and how each relation is written. Every
//! element has an id that survives renames, so the file is rewritten in
//! place (`dbml::write`) and the UI can follow an element across edits.

pub mod docs;
pub mod forward;
pub mod import;
pub mod layout;
pub mod merge;
mod ops;
pub mod picture;
pub mod sync;
pub mod types;

use std::collections::{BTreeMap, BTreeSet};

use crate::diagram::Relation;
use crate::model::{Dialect, ForeignKey, Table};

/// The `Project` block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Project {
    pub id: u32,
    pub name: String,
    pub note: Option<String>,
    /// Other settings of the block, `key` and the value as written.
    pub settings: Vec<(String, String)>,
}

/// A table of the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelTable {
    pub id: u32,
    /// `None` for the default schema (`public` in DBML when unwritten).
    pub schema: Option<String>,
    /// Columns, keys, indexes and checks; `comment` is the table's note and
    /// each column's `comment` its note.
    pub table: Table,
    pub alias: Option<String>,
    /// Header color, `#rrggbb`.
    pub color: Option<String>,
    /// Settings the modeler does not edit (custom properties), as written.
    pub settings: Vec<(String, String)>,
    /// The same, per column.
    pub column_settings: BTreeMap<String, Vec<(String, String)>>,
    /// The same, per index (by its name, or its parts when unnamed).
    pub index_settings: BTreeMap<String, Vec<(String, String)>>,
    /// `~partial` injections, and the columns they brought (not written
    /// back as the table's own).
    pub partials: Vec<String>,
    pub inherited: BTreeSet<String>,
    /// A header color that came from a partial (shown, not written).
    pub partial_color: Option<String>,
    /// A `records` block inside the table, kept as written.
    pub records: Option<String>,
}

impl ModelTable {
    /// `schema.name`, or `name` in the default schema.
    pub fn qualified(&self) -> String {
        qualify(self.schema.as_deref(), &self.table.name)
    }

    /// The header color shown: the table's own, or its partial's.
    pub fn header_color(&self) -> Option<&str> {
        self.color.as_deref().or(self.partial_color.as_deref())
    }
}

/// `schema.name`, or `name`.
pub fn qualify(schema: Option<&str>, name: &str) -> String {
    match schema {
        Some(schema) => format!("{schema}.{name}"),
        None => name.to_string(),
    }
}

/// Where an inline `ref:` is written: the column it hangs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineAt {
    pub table: String,
    pub column: String,
}

/// How a foreign key is written in DBML. The key itself is in the child
/// table's `foreign_keys`; this finds it by table and columns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefStyle {
    pub id: u32,
    /// The child (referencing) table, qualified.
    pub table: String,
    pub columns: Vec<String>,
    pub inline: Option<InlineAt>,
    /// Written as `-` (one to one).
    pub one_to_one: bool,
    pub color: Option<String>,
    pub note: Option<String>,
    pub settings: Vec<(String, String)>,
}

/// A many-to-many relation (`<>`): no foreign key of its own; the SQL gets
/// a junction table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManyToMany {
    pub id: u32,
    pub name: Option<String>,
    pub left: String,
    pub left_columns: Vec<String>,
    pub right: String,
    pub right_columns: Vec<String>,
    pub color: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnumValue {
    pub name: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Enum {
    pub id: u32,
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
    pub values: Vec<EnumValue>,
}

impl Enum {
    pub fn qualified(&self) -> String {
        qualify(self.schema.as_deref(), &self.name)
    }

    /// Whether a column type names this enum (`status`, `v2.status`, its
    /// alias).
    pub fn is_type(&self, data_type: &str) -> bool {
        data_type == self.name
            || data_type == self.qualified()
            || self.alias.as_deref() == Some(data_type)
    }
}

/// An area (`TableGroup`): tables drawn together on a colored background.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Group {
    pub id: u32,
    pub name: String,
    /// Qualified names of the tables.
    pub tables: Vec<String>,
    pub color: Option<String>,
    pub note: Option<String>,
}

/// A sticky note (`Note name { … }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StickyNote {
    pub id: u32,
    pub name: String,
    pub text: String,
    pub color: Option<String>,
}

/// A block the modeler shows but does not edit (`TablePartial`, `records`,
/// `Metadata`, anything newer), written back as read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawBlock {
    pub id: u32,
    pub text: String,
}

/// The whole model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub project: Option<Project>,
    pub dialect: Dialect,
    pub tables: Vec<ModelTable>,
    pub refs: Vec<RefStyle>,
    pub many_to_many: Vec<ManyToMany>,
    pub enums: Vec<Enum>,
    pub groups: Vec<Group>,
    pub notes: Vec<StickyNote>,
    pub raw: Vec<RawBlock>,
    pub(crate) next_id: u32,
}

impl Default for Model {
    fn default() -> Self {
        Model::new(Dialect::PostgreSql)
    }
}

impl Model {
    /// An empty model for `dialect`, without a `Project` block.
    pub fn new(dialect: Dialect) -> Self {
        Model {
            project: None,
            dialect,
            tables: Vec::new(),
            refs: Vec::new(),
            many_to_many: Vec::new(),
            enums: Vec::new(),
            groups: Vec::new(),
            notes: Vec::new(),
            raw: Vec::new(),
            next_id: 1,
        }
    }

    /// An empty model with a `Project` block called `name`.
    pub fn named(name: &str, dialect: Dialect) -> Self {
        let mut model = Model::new(dialect);
        let id = model.alloc_id();
        model.project = Some(Project {
            id,
            name: name.to_string(),
            ..Project::default()
        });
        model
    }

    /// A fresh element id.
    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn table(&self, qualified: &str) -> Option<&ModelTable> {
        self.tables.iter().find(|t| t.qualified() == qualified)
    }

    pub fn table_mut(&mut self, qualified: &str) -> Option<&mut ModelTable> {
        self.tables.iter_mut().find(|t| t.qualified() == qualified)
    }

    pub fn table_by_id(&self, id: u32) -> Option<&ModelTable> {
        self.tables.iter().find(|t| t.id == id)
    }

    /// The table a reference names: qualified, bare in the default schema
    /// (or `public`), or by alias.
    pub fn resolve(&self, schema: Option<&str>, name: &str) -> Option<&ModelTable> {
        let wanted = qualify(schema, name);
        if let Some(found) = self.tables.iter().find(|t| t.qualified() == wanted) {
            return Some(found);
        }
        if matches!(schema, None | Some("public")) {
            let default = self.tables.iter().find(|t| {
                t.table.name == name && matches!(t.schema.as_deref(), None | Some("public"))
            });
            if default.is_some() {
                return default;
            }
        }
        if schema.is_none() {
            return self
                .tables
                .iter()
                .find(|t| t.alias.as_deref() == Some(name));
        }
        None
    }

    /// The qualified name of the table a foreign key of `child` points at.
    pub fn parent_of(&self, child: &ModelTable, key: &ForeignKey) -> Option<String> {
        let schema = key.referenced_schema.as_deref().or(child.schema.as_deref());
        self.resolve(schema, &key.referenced_table)
            .map(ModelTable::qualified)
    }

    /// How the foreign key of `table` over `columns` is written.
    pub fn style(&self, table: &str, columns: &[String]) -> Option<&RefStyle> {
        self.refs
            .iter()
            .find(|r| r.table == table && r.columns == columns)
    }

    /// The enum a column type names.
    pub fn enum_for(&self, data_type: &str) -> Option<&Enum> {
        let base = data_type.trim_end_matches("[]");
        self.enums.iter().find(|e| e.is_type(base))
    }

    /// The relations among the tables, by qualified name (for the canvas).
    pub fn relations(&self) -> Vec<Relation> {
        let mut found = Vec::new();
        for child in &self.tables {
            for key in &child.table.foreign_keys {
                let Some(parent) = self.parent_of(child, key) else {
                    continue;
                };
                let one_to_one = self
                    .style(&child.qualified(), &key.columns)
                    .is_some_and(|s| s.one_to_one)
                    || crate::diagram::unique_columns(&child.table, &key.columns);
                found.push(Relation {
                    child: child.qualified(),
                    child_columns: key.columns.clone(),
                    parent,
                    parent_columns: key.referenced_columns.clone(),
                    optional: key.columns.iter().any(|name| {
                        child
                            .table
                            .column(name)
                            .is_none_or(|column| column.nullable)
                    }),
                    one_to_one,
                    name: key.name.clone(),
                });
            }
        }
        found
    }

    /// Tables and relations, for the tool window and the status line.
    pub fn summary(&self) -> (usize, usize) {
        let keys: usize = self.tables.iter().map(|t| t.table.foreign_keys.len()).sum();
        (self.tables.len(), keys + self.many_to_many.len())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
