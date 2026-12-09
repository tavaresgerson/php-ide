//! Diagrams of a schema (Phase 26), without UI: the file kept in the
//! project (D22), the relations read from the foreign keys with their
//! cardinality, the size of each table's box, the automatic layout
//! (`layout`), the routes of the lines (`geometry`) and the SVG export
//! (`svg`). The IDE draws the same geometry on screen.

pub mod geometry;
pub mod layout;
pub mod svg;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{Column, Table};

/// How much of each table the boxes show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Detail {
    /// Primary and foreign key columns only.
    KeysOnly,
    #[default]
    AllColumns,
}

/// A point on the diagram's plane (points at 100% zoom).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Point { x, y }
    }
}

/// `.phpide/diagrams/<name>.json` (D22): what is shown and where. The
/// tables themselves always come from the database.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiagramFile {
    pub version: u32,
    /// The data source's id (no connection data, no password).
    pub source: String,
    pub schema: String,
    pub detail: Detail,
    /// Top-left corner of each table's box, by table name.
    pub positions: BTreeMap<String, Point>,
}

impl DiagramFile {
    pub const VERSION: u32 = 1;

    pub fn new(source: &str, schema: &str) -> Self {
        DiagramFile {
            version: Self::VERSION,
            source: source.to_string(),
            schema: schema.to_string(),
            ..DiagramFile::default()
        }
    }
}

/// A foreign key drawn as a line, from the referencing (child) table to
/// the referenced (parent) one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub child: String,
    pub child_columns: Vec<String>,
    pub parent: String,
    pub parent_columns: Vec<String>,
    /// A child row may have no parent (a nullable key column).
    pub optional: bool,
    /// At most one child per parent (the key columns are unique).
    pub one_to_one: bool,
    pub name: Option<String>,
}

/// The relations among `tables` (keys to tables outside are left out).
pub fn relations(tables: &[Table]) -> Vec<Relation> {
    let known = |name: &str| tables.iter().any(|table| table.name == name);
    let mut found = Vec::new();
    for table in tables {
        for key in &table.foreign_keys {
            if key.referenced_schema.is_some() || !known(&key.referenced_table) {
                continue;
            }
            let optional = key
                .columns
                .iter()
                .any(|name| table.column(name).is_none_or(|column| column.nullable));
            found.push(Relation {
                child: table.name.clone(),
                child_columns: key.columns.clone(),
                parent: key.referenced_table.clone(),
                parent_columns: key.referenced_columns.clone(),
                optional,
                one_to_one: unique_columns(table, &key.columns),
                name: key.name.clone(),
            });
        }
    }
    found
}

/// Whether `columns` are the primary key or a unique index, exactly.
pub fn unique_columns(table: &Table, columns: &[String]) -> bool {
    let same = |other: &[String]| {
        other.len() == columns.len() && other.iter().all(|name| columns.contains(name))
    };
    table
        .primary_key
        .as_ref()
        .is_some_and(|key| same(&key.columns))
        || table.indexes.iter().any(|index| {
            let names: Vec<String> = index
                .parts
                .iter()
                .filter_map(|p| p.column().map(str::to_string))
                .collect();
            index.unique
                && index.predicate.is_none()
                && names.len() == index.parts.len()
                && same(&names)
        })
}

/// What a column is to the diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnRole {
    PrimaryKey,
    ForeignKey,
    Plain,
}

pub fn column_role(table: &Table, column: &Column) -> ColumnRole {
    if table.in_primary_key(&column.name) {
        ColumnRole::PrimaryKey
    } else if table
        .foreign_keys
        .iter()
        .any(|key| key.columns.contains(&column.name))
    {
        ColumnRole::ForeignKey
    } else {
        ColumnRole::Plain
    }
}

/// The columns a box shows, and how many it leaves out.
pub fn visible_columns(table: &Table, detail: Detail) -> (Vec<&Column>, usize) {
    match detail {
        Detail::AllColumns => (table.columns.iter().collect(), 0),
        Detail::KeysOnly => {
            let shown: Vec<&Column> = table
                .columns
                .iter()
                .filter(|column| column_role(table, column) != ColumnRole::Plain)
                .collect();
            let hidden = table.columns.len() - shown.len();
            (shown, hidden)
        }
    }
}

/// The measures of a box, shared by the screen and the SVG.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub header: f32,
    pub row: f32,
    /// Space under the last row.
    pub footer: f32,
    pub padding: f32,
    /// Average advance of the name font and of the type font.
    pub name_char: f32,
    pub type_char: f32,
    pub min_width: f32,
    pub max_width: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            header: 34.0,
            row: 24.0,
            footer: 6.0,
            padding: 12.0,
            name_char: 7.4,
            type_char: 7.2,
            min_width: 180.0,
            max_width: 380.0,
        }
    }
}

/// Width and height of a table's box.
pub fn box_size(table: &Table, detail: Detail, metrics: &Metrics) -> (f32, f32) {
    let (columns, hidden) = visible_columns(table, detail);
    // Icon + name + gap + type.
    let widest_row = columns
        .iter()
        .map(|column| {
            20.0 + column.name.chars().count() as f32 * metrics.name_char
                + 28.0
                + column.data_type.chars().count() as f32 * metrics.type_char
        })
        .fold(0.0, f32::max);
    let title = table.name.chars().count() as f32 * (metrics.name_char + 0.6) + 48.0;
    let width =
        (widest_row.max(title) + metrics.padding * 2.0).clamp(metrics.min_width, metrics.max_width);
    let rows = columns.len() + usize::from(hidden > 0);
    (
        width,
        metrics.header + rows as f32 * metrics.row + metrics.footer,
    )
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
