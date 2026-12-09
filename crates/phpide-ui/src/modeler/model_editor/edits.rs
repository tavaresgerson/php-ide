//! The edits of a model tab made on the canvas (38.4): placing tables and
//! notes, drawing relationships, moving, deleting, duplicating, grouping
//! into areas, renaming. Each is one undo step; aligning, coloring and
//! collapsing are in `arrange`.

use phpide_schema::dbmodel::layout::NoteBox;
use phpide_schema::dbmodel::{Model, StickyNote};
use phpide_schema::diagram::layout::Spacing;
use phpide_schema::diagram::Point;
use phpide_schema::{Column, Dialect, Identity, PrimaryKey, Table};

use super::state::{Item, ModelTab, Rename, Tool, NOTE_SIZE};
use super::update::Action;

/// A table with an `id` key, as the dialect writes it.
pub(crate) fn new_table(model: &Model, base: &str) -> Table {
    let name = model.free_table_name(None, base);
    let mut table = Table::named(name);
    let mut id = Column::new("id", id_type(model.dialect)).not_null();
    id.identity = Some(Identity::ByDefault);
    table.columns.push(id);
    table.primary_key = Some(PrimaryKey {
        name: None,
        columns: vec!["id".into()],
    });
    table
}

pub(crate) fn id_type(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Sqlite => "INTEGER",
        Dialect::PostgreSql => "integer",
        Dialect::MySql | Dialect::MariaDb => "int",
    }
}

/// A plain text type for a new column.
pub(crate) fn text_type(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Sqlite => "TEXT",
        _ => "varchar(255)",
    }
}

impl ModelTab {
    pub(crate) fn edit_action(&mut self, action: Action) {
        match action {
            Action::SetDetail(detail) if detail != self.layout.detail => {
                self.change(|_, layout| layout.detail = detail);
            }
            Action::MoveStart => self.checkpoint(None),
            Action::Move { dx, dy } => self.move_selection(dx, dy),
            Action::MoveEnd => self.end_joined(),
            Action::Snap => self.snap_selection(),
            Action::Nudge { dx, dy } => {
                self.checkpoint(None);
                self.move_selection(dx, dy);
            }
            Action::ResizeNote { id, dx, dy } => self.resize_note(id, dx, dy),
            Action::PlaceTable(point) => self.place_table(point),
            Action::PlaceNote(point) => self.place_note(point),
            Action::LinkStart { .. } | Action::LinkMove(_) | Action::LinkEnd { .. } => {
                self.link_action(action)
            }
            Action::GroupSelection => self.group_selection(),
            Action::Delete => self.delete_selection(),
            Action::Duplicate => self.duplicate(),
            Action::Arrange(canvas) => {
                self.change(|model, layout| layout.arrange(model));
                self.fit(canvas);
            }
            Action::Align(how) => self.align(how),
            Action::Color(color) => self.color(color),
            Action::ToggleCollapse(id) => self.toggle_collapse(id),
            Action::Undo => self.undo(),
            Action::Redo => self.redo(),
            Action::Edit(field) => self.edit_field(field),
            Action::EndTyping => self.end_joined(),
            Action::StartRename(_)
            | Action::StartColumnRename { .. }
            | Action::RenameText(_)
            | Action::CommitRename
            | Action::CancelRename => self.rename_action(action),
            Action::AddColumn(id) => self.add_column(id),
            Action::AddEnum => self.add_enum(),
            _ => {}
        }
    }

    /// A name edited on the canvas: a table's, an area's or a column's.
    fn rename_action(&mut self, action: Action) {
        match action {
            Action::StartRename(item) => self.start_rename(item),
            Action::StartColumnRename { id, column } => {
                self.rename = Some(Rename {
                    item: Item::Table(id),
                    text: column.clone(),
                    column: Some(column),
                });
            }
            Action::RenameText(text) => {
                if let Some(rename) = &mut self.rename {
                    rename.text = text;
                }
            }
            Action::CommitRename => self.commit_rename(),
            Action::CancelRename => self.rename = None,
            _ => {}
        }
    }

    /// Moves the selected tables and notes (the step began at MoveStart).
    fn move_selection(&mut self, dx: f32, dy: f32) {
        let tables: Vec<String> = self
            .selected_tables()
            .into_iter()
            .filter_map(|id| self.name_of(id))
            .collect();
        let notes: Vec<String> = self
            .model()
            .notes
            .iter()
            .filter(|n| self.selection.contains(&Item::Note(n.id)))
            .map(|n| n.name.clone())
            .collect();
        let areas: Vec<String> = self
            .model()
            .groups
            .iter()
            .filter(|g| self.selection.contains(&Item::Area(g.id)))
            .flat_map(|g| g.tables.clone())
            .filter(|name| !tables.contains(name))
            .collect();
        for name in tables.iter().chain(&areas) {
            if let Some(point) = self.layout.positions.get_mut(name) {
                point.x += dx;
                point.y += dy;
            }
        }
        for name in &notes {
            if let Some(note) = self.layout.notes.get_mut(name) {
                note.x += dx;
                note.y += dy;
            }
        }
        self.dirty = true;
    }

    fn resize_note(&mut self, id: u32, dx: f32, dy: f32) {
        let Some(name) = self
            .model()
            .notes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.name.clone())
        else {
            return;
        };
        if let Some(note) = self.layout.notes.get_mut(&name) {
            note.width = (note.width + dx).max(120.0);
            note.height = (note.height + dy).max(64.0);
            self.dirty = true;
        }
    }

    fn place_table(&mut self, point: Point) {
        let point = super::arrange::on_grid(point);
        let table = new_table(self.model(), "table");
        let name = table.name.clone();
        let mut id = 0;
        self.change(|model, layout| {
            id = model.add_table(None, table);
            layout.positions.insert(name, point);
        });
        self.selection = [Item::Table(id)].into();
        self.tool = Tool::Select;
        self.start_rename(Item::Table(id));
    }

    fn place_note(&mut self, point: Point) {
        let point = super::arrange::on_grid(point);
        let name = free_note_name(self.model());
        let mut id = 0;
        self.change(|model, layout| {
            id = model.alloc_id();
            model.notes.push(StickyNote {
                id,
                name: name.clone(),
                text: String::new(),
                color: None,
            });
            layout.notes.insert(
                name,
                NoteBox {
                    x: point.x,
                    y: point.y,
                    width: NOTE_SIZE.0,
                    height: NOTE_SIZE.1,
                },
            );
        });
        self.selection = [Item::Note(id)].into();
        self.tool = Tool::Select;
    }

    /// The selected tables become an area (a `TableGroup`).
    pub(crate) fn group_selection(&mut self) {
        let tables: Vec<String> = self
            .selected_tables()
            .into_iter()
            .filter_map(|id| self.name_of(id))
            .collect();
        if tables.is_empty() {
            self.notice = Some(super::state::Notice {
                text: "Select the tables of the area first: drag around them with the Area tool."
                    .into(),
                warning: false,
                reload: false,
            });
            return;
        }
        let name = free_group_name(self.model());
        let mut id = 0;
        self.change(|model, _| {
            for group in &mut model.groups {
                group.tables.retain(|t| !tables.contains(t));
            }
            id = model.add_group(&name, tables, None);
        });
        self.selection = [Item::Area(id)].into();
        self.start_rename(Item::Area(id));
    }

    pub(crate) fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        let selection = self.selection.clone();
        self.change(|model, _| {
            for item in &selection {
                delete_item(model, *item);
            }
        });
        self.selection.clear();
    }

    fn duplicate(&mut self) {
        let ids = self.selected_tables();
        if ids.is_empty() {
            return;
        }
        let mut copies = Vec::new();
        self.change(|model, layout| {
            for id in &ids {
                let Some(original) = model.table_by_id(*id).cloned() else {
                    continue;
                };
                let name = model.free_table_name(
                    original.schema.as_deref(),
                    &format!("{}_copy", original.table.name),
                );
                let mut table = original.table.clone();
                table.name = name;
                for index in &mut table.indexes {
                    index.name = index.name.as_ref().map(|n| format!("{n}_copy"));
                }
                let new_id = model.add_table(original.schema.clone(), table);
                if let Some(copy) = model.tables.iter_mut().find(|t| t.id == new_id) {
                    copy.color = original.color.clone();
                    let from = original.qualified();
                    if let Some(point) = layout.positions.get(&from).copied() {
                        layout
                            .positions
                            .insert(copy.qualified(), Point::new(point.x + 40.0, point.y + 40.0));
                    }
                }
                copies.push(Item::Table(new_id));
            }
        });
        self.selection = copies.into_iter().collect();
    }

    pub(crate) fn start_rename(&mut self, item: Item) {
        let text = match item {
            Item::Table(id) => self.table(id).map(|t| t.table.name.clone()),
            Item::Area(id) => self
                .model()
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.name.clone()),
            _ => None,
        };
        self.rename = text.map(|text| Rename {
            item,
            column: None,
            text,
        });
    }

    fn commit_rename(&mut self) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let text = rename.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        match rename.item {
            Item::Table(id) if rename.column.is_some() => {
                let old = rename.column.unwrap_or_default();
                let at = self
                    .table(id)
                    .and_then(|t| t.table.columns.iter().position(|c| c.name == old));
                if let Some(at) = at {
                    self.edit_field(super::inspect::Field::ColumnName { id, at, name: text });
                }
            }
            Item::Table(id) => self.rename_table(id, &text),
            Item::Area(id) => {
                let taken = self
                    .model()
                    .groups
                    .iter()
                    .any(|g| g.name == text && g.id != id);
                if !taken {
                    self.change(|model, _| {
                        if let Some(g) = model.groups.iter_mut().find(|g| g.id == id) {
                            g.name = text;
                        }
                    });
                }
            }
            _ => {}
        }
    }

    /// Renames a table, its place in the layout following it.
    pub(crate) fn rename_table(&mut self, id: u32, name: &str) {
        let Some(table) = self.table(id).cloned() else {
            return;
        };
        if table.table.name == name
            || self
                .model()
                .table(&phpide_schema::dbmodel::qualify(
                    table.schema.as_deref(),
                    name,
                ))
                .is_some()
        {
            return;
        }
        let old = table.qualified();
        self.change(|model, layout| {
            model.rename_table(id, table.schema.clone(), name);
            let new = phpide_schema::dbmodel::qualify(table.schema.as_deref(), name);
            layout.rename(&old, &new);
        });
    }

    fn add_column(&mut self, id: u32) {
        let dialect = self.model().dialect;
        self.change(|model, _| {
            if let Some(t) = model.tables.iter_mut().find(|t| t.id == id) {
                let mut number = t.table.columns.len() + 1;
                while t.table.column(&format!("column{number}")).is_some() {
                    number += 1;
                }
                t.table
                    .columns
                    .push(Column::new(format!("column{number}"), text_type(dialect)));
            }
        });
    }

    fn add_enum(&mut self) {
        let mut id = 0;
        self.change(|model, _| {
            let mut name = "status".to_string();
            let mut n = 2;
            while model.enums.iter().any(|e| e.name == name) {
                name = format!("status_{n}");
                n += 1;
            }
            id = model.alloc_id();
            model.enums.push(phpide_schema::dbmodel::Enum {
                id,
                name,
                values: ["active", "inactive"]
                    .iter()
                    .map(|v| phpide_schema::dbmodel::EnumValue {
                        name: v.to_string(),
                        note: None,
                    })
                    .collect(),
                ..Default::default()
            });
        });
        self.selection = [Item::Enum(id)].into();
    }

    /// The table dialog applied its changes.
    pub(crate) fn table_edited(
        &mut self,
        id: Option<u32>,
        table: phpide_schema::Table,
        renames: &[(String, String)],
    ) {
        let _ = renames;
        match id {
            None => {
                let center = self
                    .bounds()
                    .map(|b| Point::new(b.max.x + Spacing::default().column_gap, b.min.y));
                let name = table.name.clone();
                let mut new_id = 0;
                self.change(|model, layout| {
                    new_id = model.add_table(None, table);
                    if let Some(point) = center {
                        layout.positions.insert(name, point);
                    }
                });
                self.selection = [Item::Table(new_id)].into();
            }
            Some(id) => {
                let Some(old) = self.table(id).cloned() else {
                    return;
                };
                let new_name = table.name.clone();
                self.change(|model, layout| {
                    if old.table.name != new_name {
                        model.rename_table(id, old.schema.clone(), &new_name);
                        let new = phpide_schema::dbmodel::qualify(old.schema.as_deref(), &new_name);
                        layout.rename(&old.qualified(), &new);
                    }
                    if let Some(t) = model.tables.iter_mut().find(|t| t.id == id) {
                        t.table = table;
                    }
                    model.prune_styles();
                });
            }
        }
    }
}

/// Removes one item from the model.
fn delete_item(model: &mut Model, item: Item) {
    match item {
        Item::Table(id) => {
            model.remove_table(id);
        }
        Item::Relation(id) => {
            if let Some(style) = model.refs.iter().find(|s| s.id == id).cloned() {
                if let Some(t) = model.table_mut(&style.table) {
                    t.table.foreign_keys.retain(|k| k.columns != style.columns);
                }
                model.refs.retain(|s| s.id != id);
            }
        }
        Item::ManyToMany(id) => model.many_to_many.retain(|m| m.id != id),
        Item::Area(id) => model.groups.retain(|g| g.id != id),
        Item::Note(id) => model.notes.retain(|n| n.id != id),
        Item::Enum(id) => model.enums.retain(|e| e.id != id),
    }
}

fn free_note_name(model: &Model) -> String {
    (1..)
        .map(|n| format!("note_{n}"))
        .find(|name| !model.notes.iter().any(|n| &n.name == name))
        .unwrap_or_else(|| "note".into())
}

fn free_group_name(model: &Model) -> String {
    (1..)
        .map(|n| format!("area_{n}"))
        .find(|name| !model.groups.iter().any(|g| &g.name == name))
        .unwrap_or_else(|| "area".into())
}
