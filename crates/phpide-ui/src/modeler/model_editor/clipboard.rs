//! Copy, paste and import (38.4, 40.1): the selected tables are copied as
//! DBML, so they paste into another model, dbdiagram.io or ChartDB; what
//! is pasted may be DBML or SQL (`CREATE TABLE` from any of the four
//! databases), and its tables join the model next to the others, as do
//! the tables of the Import dialog and those Synchronize… brings from a
//! database.

use phpide_schema::dbml;
use phpide_schema::dbmodel::forward::create_script;
use phpide_schema::dbmodel::import::from_sql;
use phpide_schema::dbmodel::layout::ModelLayout;
use phpide_schema::dbmodel::merge::{merge, Conflict, Merged};
use phpide_schema::dbmodel::sync::{update_model, Choice, SyncTable};
use phpide_schema::dbmodel::Model;
use phpide_schema::diagram::Point;
use phpide_schema::Dialect;

use super::state::{Item, ModelTab, Notice};
use super::update::Effect;

/// What Synchronize… brings into the model (41.2).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FromDatabase {
    pub(crate) schema: String,
    pub(crate) tables: Vec<SyncTable>,
    pub(crate) choices: Vec<Choice>,
}

impl ModelTab {
    /// The selected tables (and the relations among them) as DBML.
    pub(crate) fn copy(&self) -> Option<Effect> {
        let ids = self.selected_tables();
        if ids.is_empty() {
            return None;
        }
        let mut part = Model::new(self.model().dialect);
        let names: Vec<String> = ids.iter().filter_map(|id| self.name_of(*id)).collect();
        for table in &self.model().tables {
            if ids.contains(&table.id) {
                let mut copy = table.clone();
                copy.table.foreign_keys.retain(|key| {
                    self.model()
                        .parent_of(table, key)
                        .is_some_and(|parent| names.contains(&parent))
                });
                part.tables.push(copy);
            }
        }
        for found in &self.model().enums {
            let used = part
                .tables
                .iter()
                .any(|t| t.table.columns.iter().any(|c| found.is_type(&c.data_type)));
            if used {
                part.enums.push(found.clone());
            }
        }
        Some(Effect::Clipboard(dbml::render_model(&part)))
    }

    /// Adds what the text describes: DBML, or SQL of any dialect; a
    /// table whose name is taken comes in as `name_2`.
    pub(crate) fn paste(&mut self, text: &str) {
        let incoming = match dbml::parse(text) {
            Ok(doc) if !doc.model.tables.is_empty() => doc.model,
            _ => {
                let (model, report) = from_sql(text, None);
                if report.tables == 0 {
                    return;
                }
                model
            }
        };
        let merged = self.bring_in(incoming, Conflict::Rename);
        let count = merged.added.len();
        self.notice = Some(Notice {
            text: format!(
                "{count} pasted {}",
                if count == 1 { "table" } else { "tables" }
            ),
            warning: false,
            reload: false,
        });
    }

    /// Tables from the Import dialog (40.1), as one step.
    pub(crate) fn import(&mut self, incoming: Model, conflict: Conflict) {
        let merged = self.bring_in(incoming, conflict);
        self.notice = Some(Notice {
            text: merged.summary(),
            warning: false,
            reload: false,
        });
    }

    /// The tables Synchronize… brings from the database, as one step; the
    /// new ones are placed to the right of the others.
    pub(crate) fn bring_from_database(&mut self, sync: FromDatabase) {
        let before: Vec<String> = self.model().tables.iter().map(|t| t.qualified()).collect();
        let origin = self
            .bounds()
            .map(|b| Point::new(b.max.x + 120.0, b.min.y))
            .unwrap_or_default();
        let mut changed = 0;
        self.change(|model, layout| {
            changed = update_model(model, &sync.tables, &sync.choices);
            let added: Vec<String> = model
                .tables
                .iter()
                .map(|t| t.qualified())
                .filter(|name| !before.contains(name))
                .collect();
            place(model, layout, &added, origin);
        });
        let tables = if changed == 1 { "table" } else { "tables" };
        self.notice = Some(Notice {
            text: format!("{changed} {tables} updated from {}", sync.schema),
            warning: false,
            reload: false,
        });
    }

    /// Merges `incoming` as one step: the new tables laid out among
    /// themselves to the right of the others, and selected.
    fn bring_in(&mut self, incoming: Model, conflict: Conflict) -> Merged {
        let origin = self
            .bounds()
            .map(|b| Point::new(b.max.x + 120.0, b.min.y))
            .unwrap_or_default();
        let mut merged = Merged::default();
        self.change(|model, layout| {
            merged = merge(model, incoming, conflict);
            place(model, layout, &merged.added, origin);
        });
        self.selection = merged
            .added
            .iter()
            .filter_map(|name| self.model().table(name))
            .map(|t| Item::Table(t.id))
            .collect();
        merged
    }

    /// The model as SQL, for its dialect or another.
    pub(crate) fn sql(&self, dialect: Option<Dialect>) -> String {
        create_script(self.model(), dialect.unwrap_or(self.model().dialect)).text()
    }
}

/// Places the tables `names` together, laid out in layers among
/// themselves, from `origin`.
fn place(model: &Model, layout: &mut ModelLayout, names: &[String], origin: Point) {
    let mut part = Model::new(model.dialect);
    part.tables = model
        .tables
        .iter()
        .filter(|t| names.contains(&t.qualified()))
        .cloned()
        .collect();
    let mut own = ModelLayout {
        detail: layout.detail,
        ..ModelLayout::default()
    };
    own.reconcile(&part);
    let min = own
        .positions
        .values()
        .fold(Point::new(f32::MAX, f32::MAX), |m, p| {
            Point::new(m.x.min(p.x), m.y.min(p.y))
        });
    for (name, at) in own.positions {
        let shifted = Point::new(origin.x + at.x - min.x, origin.y + at.y - min.y);
        layout.positions.insert(name, shifted);
    }
    layout.reconcile(model);
}
