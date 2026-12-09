//! Copy and paste on the canvas (38.4): the selected tables are copied as
//! DBML, so they paste into another model, dbdiagram.io or ChartDB; what
//! is pasted may be DBML or SQL (`CREATE TABLE` from any of the four
//! databases), and its tables join the model next to the others.

use phpide_schema::dbml;
use phpide_schema::dbmodel::forward::create_script;
use phpide_schema::dbmodel::import::from_sql;
use phpide_schema::dbmodel::{Model, ModelTable};
use phpide_schema::diagram::Point;
use phpide_schema::Dialect;

use super::state::{Item, ModelTab, Notice};
use super::update::Effect;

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

    /// Adds what the text describes: DBML, or SQL of any dialect.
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
        let origin = self
            .bounds()
            .map(|b| Point::new(b.max.x + 96.0, b.min.y))
            .unwrap_or_default();
        let mut added = Vec::new();
        self.change(|model, layout| {
            let renames = merge_into(model, incoming);
            let mut y = origin.y;
            for (id, name) in renames {
                layout
                    .positions
                    .entry(name)
                    .or_insert(Point::new(origin.x, y));
                y += 120.0;
                added.push(Item::Table(id));
            }
            layout.reconcile(model);
        });
        let count = added.len();
        self.selection = added.into_iter().collect();
        self.notice = Some(Notice {
            text: format!(
                "{count} pasted {}",
                if count == 1 { "table" } else { "tables" }
            ),
            warning: false,
            reload: false,
        });
    }

    /// The model as SQL, for its dialect or another.
    pub(crate) fn sql(&self, dialect: Option<Dialect>) -> String {
        create_script(self.model(), dialect.unwrap_or(self.model().dialect)).text()
    }
}

/// Adds the tables, refs and enums of `incoming` to `model`, renaming
/// tables whose name is taken. Returns the new tables' ids and names.
fn merge_into(model: &mut Model, incoming: Model) -> Vec<(u32, String)> {
    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut added = Vec::new();
    for found in incoming.enums {
        if !model.enums.iter().any(|e| e.name == found.name) {
            let id = model.alloc_id();
            model
                .enums
                .push(phpide_schema::dbmodel::Enum { id, ..found });
        }
    }
    for table in &incoming.tables {
        let name = model.free_table_name(table.schema.as_deref(), &table.table.name);
        if name != table.table.name {
            renamed.push((table.table.name.clone(), name.clone()));
        }
    }
    for table in incoming.tables {
        let ModelTable {
            schema,
            table: mut inner,
            color,
            ..
        } = table;
        if let Some((_, new)) = renamed.iter().find(|(old, _)| *old == inner.name) {
            inner.name = new.clone();
        }
        for key in &mut inner.foreign_keys {
            if let Some((_, new)) = renamed.iter().find(|(old, _)| *old == key.referenced_table) {
                key.referenced_table = new.clone();
            }
        }
        let name = phpide_schema::dbmodel::qualify(schema.as_deref(), &inner.name);
        let id = model.add_table(schema, inner);
        if let Some(added_table) = model.tables.iter_mut().find(|t| t.id == id) {
            added_table.color = color;
        }
        added.push((id, name));
    }
    model.ensure_styles();
    added
}
