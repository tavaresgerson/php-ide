//! A model and a database schema side by side (41.1, 41.2), as MySQL
//! Workbench's Synchronize Model: the model's tables as the database would
//! create them, compared with the schema's by the engine of the schema
//! comparison (27); each table goes one way — the database is changed to
//! match the model, the model to match the database — or is left alone,
//! change by change. The database's side is one script (D23); the model's
//! side changes the model in memory.

use super::forward::{plan, Placement};
use super::Model;
use crate::compare::{apply_changes, compare, migration, Picked, Status, TableComparison};
use crate::diff::{diff_tables, Change};
use crate::model::{Dialect, Table};
use crate::Script;

/// Which way a table goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// The database is changed to match the model.
    Database,
    /// The model is changed to match the database.
    Model,
    Ignore,
}

impl Direction {
    pub const ALL: [Direction; 3] = [Direction::Database, Direction::Model, Direction::Ignore];

    pub fn label(self) -> &'static str {
        match self {
            Direction::Database => "Update the database",
            Direction::Model => "Update the model",
            Direction::Ignore => "Leave as it is",
        }
    }
}

/// One table of the comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncTable {
    pub comparison: TableComparison,
    /// From the database to the model: what updating the database runs.
    pub to_database: Vec<Change>,
    /// From the model to the database: what updating the model applies.
    pub to_model: Vec<Change>,
}

impl SyncTable {
    pub fn name(&self) -> &str {
        &self.comparison.name
    }

    pub fn status(&self) -> Status {
        self.comparison.status
    }

    /// The changes going `direction`.
    pub fn changes(&self, direction: Direction) -> &[Change] {
        match direction {
            Direction::Database => &self.to_database,
            Direction::Model => &self.to_model,
            Direction::Ignore => &[],
        }
    }
}

/// What the user chose for one table: the way, and for a table on both
/// sides, which of that way's changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub direction: Direction,
    pub include: Vec<bool>,
}

/// The model's tables (placed in `schema`, written for `dialect`) beside
/// the schema's; the notes on what the dialect lacks.
pub fn compare_model(
    model: &Model,
    dialect: Dialect,
    schema: &str,
    database: &[Table],
) -> (Vec<SyncTable>, Vec<String>) {
    let (planned, notes) = plan(model, dialect, Placement::Schema(schema));
    let ours: Vec<Table> = planned.into_iter().map(|p| p.table).collect();
    let tables = compare(&ours, database)
        .into_iter()
        .map(|comparison| {
            let renames = &comparison.suggested_renames;
            let reverse: Vec<(String, String)> = renames
                .iter()
                .map(|(a, b)| (b.clone(), a.clone()))
                .collect();
            let (to_database, to_model) = match (&comparison.source, &comparison.target) {
                (Some(ours), Some(theirs)) => (
                    diff_tables(theirs, ours, renames),
                    diff_tables(ours, theirs, &reverse),
                ),
                _ => (Vec::new(), Vec::new()),
            };
            SyncTable {
                comparison,
                to_database,
                to_model,
            }
        })
        .collect();
    (tables, notes)
}

/// The way a table goes unless the user says otherwise: what the model
/// has goes to the database, what only the database has comes into the
/// model. Creating in a database leaves alone what is there already.
pub fn default_choice(table: &SyncTable, creating: bool) -> Choice {
    let direction = match (table.status(), creating) {
        (Status::Same, _) => Direction::Ignore,
        (Status::OnlySource, _) => Direction::Database,
        (_, true) => Direction::Ignore,
        (Status::OnlyTarget, false) => Direction::Model,
        (Status::Different, false) => Direction::Database,
    };
    let include = vec![true; table.changes(direction).len().max(1)];
    Choice { direction, include }
}

/// The script that brings the database to the model for the tables that
/// go that way.
pub fn database_script(
    dialect: Dialect,
    schema: &str,
    tables: &[SyncTable],
    choices: &[Choice],
) -> Script {
    let mut comparisons = Vec::new();
    let mut picked = Vec::new();
    for (table, choice) in tables.iter().zip(choices) {
        if choice.direction != Direction::Database || table.status() == Status::Same {
            continue;
        }
        comparisons.push(table.comparison.clone());
        let include = match table.status() {
            Status::Different => choice.include.clone(),
            _ => vec![true],
        };
        picked.push(Picked {
            name: table.name().to_string(),
            renames: table.comparison.suggested_renames.clone(),
            include,
        });
    }
    let schema = (dialect != Dialect::Sqlite).then_some(schema);
    migration(dialect, schema, &comparisons, &picked)
}

/// Brings the database's tables into the model for the tables that go
/// that way; how many tables changed.
pub fn update_model(model: &mut Model, tables: &[SyncTable], choices: &[Choice]) -> usize {
    let mut changed = 0;
    for (table, choice) in tables.iter().zip(choices) {
        if choice.direction != Direction::Model {
            continue;
        }
        let found = model
            .tables
            .iter()
            .position(|t| t.table.name == table.name());
        match (table.status(), found, &table.comparison.target) {
            (Status::OnlyTarget, None, Some(theirs)) => {
                model.add_table(None, theirs.clone());
            }
            (Status::OnlySource, Some(at), _) => {
                let id = model.tables[at].id;
                model.remove_table(id);
            }
            (Status::Different, Some(at), _) => {
                let kept: Vec<Change> = table
                    .to_model
                    .iter()
                    .zip(choice.include.iter().chain(std::iter::repeat(&false)))
                    .filter(|(_, on)| **on)
                    .map(|(change, _)| change.clone())
                    .collect();
                let ours = &mut model.tables[at].table;
                *ours = apply_changes(ours, &kept);
            }
            _ => continue,
        }
        changed += 1;
    }
    model.ensure_styles();
    changed
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
