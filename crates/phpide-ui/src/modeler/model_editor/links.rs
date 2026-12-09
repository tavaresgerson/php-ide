//! Relationships drawn on the canvas (38.4): from the table that gets the
//! foreign key to the table it refers to. Dropped on a column, the key
//! uses it; dropped on the header, the referenced key is the primary key
//! and the referencing column is created (`order.customer_id`). One to one
//! adds a unique constraint; many to many creates the junction table, as
//! MySQL Workbench does.

use phpide_schema::dbmodel::Model;
use phpide_schema::diagram::Point;
use phpide_schema::{Column, FkAction, ForeignKey, Index, IndexPart, PrimaryKey, Table};

use super::state::{Cardinality, Gesture, Item, ModelTab, Notice};
use super::update::Action;

/// `customers` → `customer`, `categories` → `category`.
pub(crate) fn singular(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if name.ends_with("sses") || name.ends_with("ss") {
        return name.trim_end_matches("es").to_string();
    }
    match name.strip_suffix('s') {
        Some(stem) if stem.len() > 1 => stem.to_string(),
        _ => name.to_string(),
    }
}

/// A column name not used in `table`.
fn free_column(table: &Table, base: &str) -> String {
    if table.column(base).is_none() {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|name| table.column(name).is_none())
        .unwrap_or_else(|| base.to_string())
}

/// The referenced column of `table`: its single key column, its `id`, or
/// a new `id` key.
fn key_column(model: &mut Model, id: u32) -> Option<Column> {
    let dialect = model.dialect;
    let table = model.tables.iter_mut().find(|t| t.id == id)?;
    if let Some(key) = &table.table.primary_key {
        if key.columns.len() == 1 {
            return table.table.column(&key.columns[0]).cloned();
        }
    }
    if table.table.primary_key.is_none() {
        if table.table.column("id").is_none() {
            let mut column = Column::new("id", super::edits::id_type(dialect)).not_null();
            column.identity = Some(phpide_schema::Identity::ByDefault);
            table.table.columns.insert(0, column);
        }
        table.table.primary_key = Some(PrimaryKey {
            name: None,
            columns: vec!["id".into()],
        });
        return table.table.column("id").cloned();
    }
    None
}

/// A referencing column like `key`: same type, no identity, not null.
fn referencing(name: &str, key: &Column) -> Column {
    let mut data_type = key.data_type.clone();
    let lower = data_type.to_ascii_lowercase();
    if lower == "serial" {
        data_type = "integer".into();
    } else if lower == "bigserial" {
        data_type = "bigint".into();
    }
    Column::new(name, data_type).not_null()
}

impl ModelTab {
    /// Drawing a relationship: from a table, following the pointer, onto
    /// another table.
    pub(super) fn link_action(&mut self, action: Action) {
        match action {
            Action::LinkStart { table, column, at } => {
                self.gesture = Some(Gesture::Link {
                    table,
                    column,
                    to: at,
                });
            }
            Action::LinkMove(point) => {
                if let Some(Gesture::Link { to, .. }) = &mut self.gesture {
                    *to = point;
                }
            }
            Action::LinkEnd { target } => self.link_end(target),
            _ => {}
        }
    }

    pub(crate) fn link_end(&mut self, target: Option<(u32, Option<String>)>) {
        let Some(Gesture::Link { table, column, .. }) = self.gesture.take() else {
            return;
        };
        let Some((other, other_column)) = target else {
            return;
        };
        if other == table && column.is_none() && other_column.is_none() {
            return;
        }
        if self.cardinality == Cardinality::ManyToMany {
            self.junction(table, other);
            return;
        }
        // From a key column to a plain one: the plain one refers to the key.
        let in_key = |id: u32, name: &Option<String>| {
            name.as_ref()
                .is_some_and(|n| self.table(id).is_some_and(|t| t.table.in_primary_key(n)))
        };
        let swap =
            in_key(table, &column) && other_column.is_some() && !in_key(other, &other_column);
        let one = self.cardinality == Cardinality::OneToOne;
        if swap {
            self.foreign_key(other, other_column, table, column, one);
        } else {
            self.foreign_key(table, column, other, other_column, one);
        }
    }

    fn foreign_key(
        &mut self,
        child: u32,
        child_column: Option<String>,
        parent: u32,
        parent_column: Option<String>,
        one_to_one: bool,
    ) {
        let (Some(child_name), Some(parent_name)) = (self.name_of(child), self.name_of(parent))
        else {
            return;
        };
        let mut outcome = (false, None);
        let key = NewKey {
            child: (child, &child_name, child_column),
            parent: (parent, &parent_name, parent_column),
            one_to_one,
        };
        self.change(|model, _| outcome = add_key(model, key));
        let (created, warning) = outcome;
        if let Some(text) = warning {
            self.notice = Some(Notice {
                text,
                warning: true,
                reload: false,
            });
        }
        if created {
            self.select_last_key(child, &child_name);
        }
    }

    /// Selects the relationship of a table's newest foreign key.
    fn select_last_key(&mut self, child: u32, child_name: &str) {
        let last = self
            .table(child)
            .and_then(|t| t.table.foreign_keys.last().cloned());
        let item = last.and_then(|key| self.model().style(child_name, &key.columns).map(|s| s.id));
        if let Some(id) = item {
            self.selection = [Item::Relation(id)].into();
        }
    }

    /// Many to many: a junction table between `a` and `b`, keyed by both.
    fn junction(&mut self, a: u32, b: u32) {
        let (Some(a_name), Some(b_name)) = (self.name_of(a), self.name_of(b)) else {
            return;
        };
        let middle = match (self.table_rect(a), self.table_rect(b)) {
            (Some(ra), Some(rb)) => Point::new(
                (ra.center().x + rb.center().x) / 2.0 - 100.0,
                ra.max.y.max(rb.max.y) + 72.0,
            ),
            _ => Point::default(),
        };
        let mut new_id = 0;
        self.change(|model, layout| {
            let (Some(key_a), Some(key_b)) = (key_column(model, a), key_column(model, b)) else {
                return;
            };
            let table_a = model
                .table_by_id(a)
                .map(|t| t.table.name.clone())
                .unwrap_or_default();
            let table_b = model
                .table_by_id(b)
                .map(|t| t.table.name.clone())
                .unwrap_or_default();
            let name = model.free_table_name(None, &format!("{table_a}_{table_b}"));
            let mut table = Table::named(&name);
            let mut column_a = format!("{}_{}", singular(&table_a), key_a.name);
            let mut column_b = format!("{}_{}", singular(&table_b), key_b.name);
            if column_a == column_b {
                column_a.push_str("_1");
                column_b.push_str("_2");
            }
            table.columns.push(referencing(&column_a, &key_a));
            table.columns.push(referencing(&column_b, &key_b));
            table.primary_key = Some(PrimaryKey {
                name: None,
                columns: vec![column_a.clone(), column_b.clone()],
            });
            new_id = model.add_table(None, table);
            for (column, key, parent) in
                [(&column_a, &key_a, &a_name), (&column_b, &key_b, &b_name)]
            {
                let fk = ForeignKey {
                    columns: vec![column.clone()],
                    referenced_columns: vec![key.name.clone()],
                    on_delete: FkAction::Cascade,
                    ..ForeignKey::default()
                };
                model.add_foreign_key(&name, parent, fk);
            }
            layout.positions.insert(name, middle);
        });
        self.selection = [Item::Table(new_id)].into();
    }
}

/// A foreign key being drawn: each side's table id, name and the column
/// it was dropped on, if any.
struct NewKey<'a> {
    child: (u32, &'a str, Option<String>),
    parent: (u32, &'a str, Option<String>),
    one_to_one: bool,
}

/// Adds the key to the model, with its column when none was chosen:
/// whether it did, and a warning to show.
fn add_key(model: &mut Model, key: NewKey) -> (bool, Option<String>) {
    let (child, child_name, child_column) = key.child;
    let (parent, parent_name, parent_column) = key.parent;
    let referenced = match parent_column {
        Some(name) => model
            .table_by_id(parent)
            .and_then(|t| t.table.column(&name).cloned()),
        None => key_column(model, parent),
    };
    let Some(referenced) = referenced else {
        return (false, None);
    };
    let parent_table = model
        .table_by_id(parent)
        .map(|t| t.table.name.clone())
        .unwrap_or_default();
    let Some(child_table) = model.tables.iter_mut().find(|t| t.id == child) else {
        return (false, None);
    };
    let mut warning = None;
    let columns = match child_column {
        Some(name) => {
            let names = [child_name, parent_name];
            warning = type_warning(&child_table.table, &name, &referenced, names);
            vec![name]
        }
        None => vec![new_key_column(
            &mut child_table.table,
            &parent_table,
            &referenced,
        )],
    };
    let table = &mut child_table.table;
    if table.foreign_keys.iter().any(|k| k.columns == columns) {
        let text = format!("{child_name}.{} already refers to a table.", columns[0]);
        return (false, Some(text));
    }
    if key.one_to_one && !phpide_schema::diagram::unique_columns(table, &columns) {
        table.indexes.push(unique_index(&columns));
    }
    let foreign = ForeignKey {
        columns,
        referenced_columns: vec![referenced.name.clone()],
        ..ForeignKey::default()
    };
    model.add_foreign_key(child_name, parent_name, foreign);
    (true, warning)
}

/// A warning when an existing column and the key it would refer to differ
/// in type. `names` are the child's and the parent's table names.
fn type_warning(
    child: &Table,
    column: &str,
    referenced: &Column,
    names: [&str; 2],
) -> Option<String> {
    let differs = child
        .column(column)
        .is_some_and(|c| !c.data_type.eq_ignore_ascii_case(&referenced.data_type));
    differs.then(|| {
        format!(
            "{}.{column} and {}.{} have different types.",
            names[0], names[1], referenced.name
        )
    })
}

/// Adds `<singular parent>_<key>` to the child, as the column that refers.
fn new_key_column(child: &mut Table, parent_table: &str, referenced: &Column) -> String {
    let base = format!("{}_{}", singular(parent_table), referenced.name);
    let name = free_column(child, &base);
    child.columns.push(referencing(&name, referenced));
    name
}

/// The unique constraint that makes a relationship one-to-one.
fn unique_index(columns: &[String]) -> Index {
    Index {
        name: None,
        parts: columns.iter().cloned().map(IndexPart::Column).collect(),
        unique: true,
        constraint: true,
        predicate: None,
    }
}
