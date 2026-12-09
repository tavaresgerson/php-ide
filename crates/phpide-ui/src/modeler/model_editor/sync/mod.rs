//! Create in Database… and Synchronize… of a model (41.1, 41.2): the
//! model beside a schema of a connected data source, each table going to
//! the database, to the model, or nowhere, change by change; the
//! database's side as one script shown before it runs (D23), the model's
//! side as one undo step. The state and its changes, without egui (D33);
//! the dialog is `view`, the work with the data sources `service`.

pub(crate) mod service;
mod view;

use std::path::PathBuf;

use phpide_schema::compare::Status;
use phpide_schema::dbmodel::sync::{
    compare_model, database_script, default_choice, Choice, Direction, SyncTable,
};
use phpide_schema::dbmodel::Model;
use phpide_schema::{Dialect, Script, Table};

/// Where the dialog is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Phase {
    /// Picking the data source and the schema.
    Choose,
    /// The schema is being read again.
    Reading,
    Review,
    /// The script runs on the data source.
    Running,
    /// What happened: done, or the reason it failed.
    Done(Result<String, String>),
}

/// The schema the model is compared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) source: String,
    pub(crate) schema: String,
    pub(crate) dialect: Dialect,
    pub(crate) read_only: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SyncDialog {
    /// The model's file.
    pub(crate) path: PathBuf,
    /// Create in Database… (tables already there are left alone).
    pub(crate) creating: bool,
    /// Into the data sources the modeler supports, as listed.
    pub(crate) source: usize,
    /// The schema picked; `None`: the data source's default one.
    pub(crate) schema: Option<String>,
    pub(crate) target: Option<Target>,
    pub(crate) phase: Phase,
    pub(crate) tables: Vec<SyncTable>,
    pub(crate) choices: Vec<Choice>,
    /// What the database's dialect lacks of the model.
    pub(crate) notes: Vec<String>,
    /// The table whose changes are shown.
    pub(crate) selected: Option<usize>,
    pub(crate) show_same: bool,
    /// What Apply did, told when the script has run.
    pub(crate) outcome: String,
}

/// What the dialog asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Act {
    Source(usize),
    Schema(String),
    /// Reads the schema and compares (again).
    Compare,
    Direction(usize, Direction),
    Toggle(usize, usize),
    Select(usize),
    ShowSame(bool),
    Apply,
    /// The database's script in a console, instead of running it here.
    Console,
    Close,
}

impl SyncDialog {
    pub(crate) fn new(path: PathBuf, creating: bool) -> Self {
        SyncDialog {
            path,
            creating,
            source: 0,
            schema: None,
            target: None,
            phase: Phase::Choose,
            tables: Vec::new(),
            choices: Vec::new(),
            notes: Vec::new(),
            selected: None,
            show_same: false,
            outcome: String::new(),
        }
    }

    /// The acts that change only the dialog; the others are returned to
    /// the service.
    pub(crate) fn act(&mut self, act: Act) -> Option<Act> {
        match act {
            Act::Source(at) => {
                self.source = at;
                self.schema = None;
            }
            Act::Schema(name) => self.schema = Some(name),
            Act::Direction(at, direction) => self.set_direction(at, direction),
            Act::Toggle(at, change) => self.toggle(at, change),
            Act::Select(at) => self.selected = Some(at),
            Act::ShowSame(on) => self.show_same = on,
            other => return Some(other),
        }
        None
    }

    /// The model beside the schema's tables, with the default choices.
    pub(crate) fn compared(&mut self, model: &Model, database: &[Table]) {
        let Some(target) = &self.target else {
            return;
        };
        let (tables, notes) = compare_model(model, target.dialect, &target.schema, database);
        self.choices = tables
            .iter()
            .map(|t| default_choice(t, self.creating))
            .collect();
        self.selected = tables.iter().position(|t| t.status() != Status::Same);
        self.tables = tables;
        self.notes = notes;
        self.phase = Phase::Review;
    }

    /// What Apply will do, in words.
    pub(crate) fn summary(&self) -> String {
        let plural = |n: usize| if n == 1 { "table" } else { "tables" };
        let (database, model) = (
            self.going(Direction::Database),
            self.going(Direction::Model),
        );
        let differ = self
            .tables
            .iter()
            .filter(|t| t.status() != Status::Same)
            .count();
        if differ == 0 {
            return "The model and the schema are the same.".into();
        }
        format!(
            "{differ} {} differ: {database} to change in the database, {model} in the model.",
            plural(differ)
        )
    }

    pub(crate) fn set_direction(&mut self, at: usize, direction: Direction) {
        let (Some(table), Some(choice)) = (self.tables.get(at), self.choices.get_mut(at)) else {
            return;
        };
        choice.direction = direction;
        choice.include = vec![true; table.changes(direction).len().max(1)];
    }

    pub(crate) fn toggle(&mut self, at: usize, change: usize) {
        if let Some(on) = self
            .choices
            .get_mut(at)
            .and_then(|c| c.include.get_mut(change))
        {
            *on = !*on;
        }
    }

    /// How many tables go `direction`.
    pub(crate) fn going(&self, direction: Direction) -> usize {
        self.tables
            .iter()
            .zip(&self.choices)
            .filter(|(t, c)| c.direction == direction && t.status() != Status::Same)
            .count()
    }

    /// The database's side.
    pub(crate) fn script(&self) -> Script {
        match &self.target {
            Some(target) => {
                database_script(target.dialect, &target.schema, &self.tables, &self.choices)
            }
            None => Script::default(),
        }
    }

    /// Why Apply cannot run now, if it cannot.
    pub(crate) fn blocked(&self) -> Option<&'static str> {
        let read_only = self.target.as_ref().is_some_and(|t| t.read_only);
        if self.going(Direction::Database) == 0 && self.going(Direction::Model) == 0 {
            Some("Nothing to apply: every table is left as it is.")
        } else if read_only && self.going(Direction::Database) > 0 {
            Some("The data source is read-only: only the model can change.")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
