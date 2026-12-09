//! State of a schema comparison (27.1–27.3): the two sides, the tables
//! read from them, the differences with what the user picked, and the
//! migration script. No egui here.

use std::collections::BTreeSet;

use phpide_schema::compare::{Picked, Status, TableComparison};
use phpide_schema::{Dialect, Script, Table};

/// Where a side's tables come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SideSpec {
    Database {
        source: String,
        schema: String,
    },
    /// A DDL file (the source side only).
    File {
        path: String,
    },
    /// A model of the project, as the target's database would create it
    /// (the source side only, 41.3).
    Model {
        path: String,
    },
}

/// One side of the comparison.
#[derive(Debug, Clone)]
pub(crate) struct Side {
    pub(crate) spec: SideSpec,
    /// What the user sees: `shop (local) · public` or the file's name.
    pub(crate) label: String,
    pub(crate) tables: Option<Vec<Table>>,
    /// The catalog revision the tables were read at (database sides).
    pub(crate) revision: Option<u64>,
    pub(crate) error: Option<String>,
}

impl Side {
    pub(crate) fn new(spec: SideSpec, label: String) -> Self {
        Side {
            spec,
            label,
            tables: None,
            revision: None,
            error: None,
        }
    }
}

/// Where the run of the script is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    /// MySQL and MariaDB commit each statement: asked first (D23).
    Confirming,
    Running,
    Done,
    Failed {
        statement: Option<usize>,
        message: String,
    },
}

/// A line of the side-by-side DDL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DdlRow {
    pub(crate) source: Option<String>,
    pub(crate) target: Option<String>,
    pub(crate) changed: bool,
}

pub(crate) struct CompareTab {
    pub(crate) title: String,
    /// The schema as it should be.
    pub(crate) source: Side,
    /// The schema the script changes (always a database).
    pub(crate) target: Side,
    pub(crate) target_dialect: Dialect,
    pub(crate) tables: Vec<TableComparison>,
    /// What is picked, one per entry of `tables`.
    pub(crate) picks: Vec<Picked>,
    pub(crate) selected: Option<String>,
    pub(crate) expanded: BTreeSet<String>,
    pub(crate) show_same: bool,
    /// The selected table's DDL on both sides.
    pub(crate) ddl: Vec<DdlRow>,
    pub(crate) script: Script,
    /// The script as shown and edited.
    pub(crate) text: String,
    pub(crate) edited: bool,
    pub(crate) phase: Phase,
}

impl CompareTab {
    pub(crate) fn new(source: Side, target: Side, target_dialect: Dialect) -> Self {
        CompareTab {
            title: "Schema comparison".into(),
            source,
            target,
            target_dialect,
            tables: Vec::new(),
            picks: Vec::new(),
            selected: None,
            expanded: BTreeSet::new(),
            show_same: false,
            ddl: Vec::new(),
            script: Script::default(),
            text: String::new(),
            edited: false,
            phase: Phase::Idle,
        }
    }

    /// Both sides are read.
    pub(crate) fn ready(&self) -> bool {
        self.source.tables.is_some() && self.target.tables.is_some()
    }

    pub(crate) fn table(&self, name: &str) -> Option<(&TableComparison, &Picked)> {
        let at = self.tables.iter().position(|t| t.name == name)?;
        Some((&self.tables[at], self.picks.get(at)?))
    }

    /// How many tables of each kind, Same left out.
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let count = |status: Status| self.tables.iter().filter(|t| t.status == status).count();
        (
            count(Status::OnlySource),
            count(Status::Different),
            count(Status::OnlyTarget),
        )
    }

    /// The target's data source and schema.
    pub(crate) fn target_place(&self) -> (String, String) {
        match &self.target.spec {
            SideSpec::Database { source, schema } => (source.clone(), schema.clone()),
            SideSpec::File { .. } | SideSpec::Model { .. } => (String::new(), String::new()),
        }
    }

    pub(crate) fn can_execute(&self) -> bool {
        !self.text.trim().is_empty() && !matches!(self.phase, Phase::Running)
    }
}
