//! State of the table dialog (25.1): the table being edited, where it came
//! from, and the DDL preview kept in step with every change. No egui here.

use phpide_schema::ddl::index_name;
use phpide_schema::{alter_script, generator, Dialect, Script, Table};

/// The dialog's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Columns,
    Keys,
    ForeignKeys,
    Indexes,
    Checks,
}

impl Tab {
    pub(crate) const ALL: [Tab; 5] = [
        Tab::Columns,
        Tab::Keys,
        Tab::ForeignKeys,
        Tab::Indexes,
        Tab::Checks,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Tab::Columns => "Columns",
            Tab::Keys => "Keys",
            Tab::ForeignKeys => "Foreign Keys",
            Tab::Indexes => "Indexes",
            Tab::Checks => "Checks",
        }
    }
}

/// Where the dialog is in its life.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    Editing,
    /// MySQL and MariaDB commit each DDL statement: the user confirms first
    /// (D23).
    Confirming,
    Running,
    /// The server refused statement `statement` (0-based) of the script.
    Failed {
        statement: Option<usize>,
        message: String,
    },
}

/// A table of a model file (Phase 38) instead of a data source: Apply
/// changes the model, nothing runs on a server.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelTarget {
    pub(crate) path: std::path::PathBuf,
    /// The table's id in the model; `None` for a new table.
    pub(crate) id: Option<u32>,
}

/// The table dialog: New Table… (no `original`) or Modify Table….
#[derive(Debug, Clone)]
pub(crate) struct TableDialog {
    /// The data source's id.
    pub(crate) source: String,
    pub(crate) schema: String,
    pub(crate) dialect: Dialect,
    pub(crate) read_only: bool,
    /// The table as the server has it; `None` for a new table.
    pub(crate) original: Option<Table>,
    pub(crate) table: Table,
    /// The original name of each column of `table` (`None`: new), so a
    /// rename is a rename and not a drop and an add.
    pub(crate) origins: Vec<Option<String>>,
    /// Other tables of the schema, offered as foreign key targets.
    pub(crate) tables: Vec<String>,
    pub(crate) tab: Tab,
    pub(crate) phase: Phase,
    /// The DDL of the change, always current.
    pub(crate) preview: Script,
    /// What keeps Execute disabled (an empty name, a column without type).
    pub(crate) problems: Vec<String>,
    /// Editing a model's table, not a server's.
    pub(crate) model: Option<ModelTarget>,
}

impl TableDialog {
    /// New Table… in `schema`.
    pub(crate) fn new_table(
        source: &str,
        schema: &str,
        dialect: Dialect,
        tables: Vec<String>,
    ) -> Self {
        let mut table = Table::named("new_table");
        let id_type = match dialect {
            Dialect::Sqlite => "INTEGER",
            Dialect::PostgreSql => "integer",
            Dialect::MySql | Dialect::MariaDb => "int",
        };
        let mut id = phpide_schema::Column::new("id", id_type).not_null();
        id.identity = Some(phpide_schema::Identity::ByDefault);
        table.columns.push(id);
        table.primary_key = Some(phpide_schema::PrimaryKey {
            name: None,
            columns: vec!["id".into()],
        });
        let origins = vec![None];
        Self::with(source, schema, dialect, None, table, origins, tables)
    }

    /// Modify Table… of `table`, as read from the server.
    pub(crate) fn modify(
        source: &str,
        schema: &str,
        dialect: Dialect,
        table: Table,
        tables: Vec<String>,
    ) -> Self {
        let origins = table
            .columns
            .iter()
            .map(|column| Some(column.name.clone()))
            .collect();
        Self::with(
            source,
            schema,
            dialect,
            Some(table.clone()),
            table,
            origins,
            tables,
        )
    }

    fn with(
        source: &str,
        schema: &str,
        dialect: Dialect,
        original: Option<Table>,
        table: Table,
        origins: Vec<Option<String>>,
        tables: Vec<String>,
    ) -> Self {
        let mut dialog = TableDialog {
            source: source.to_string(),
            schema: schema.to_string(),
            dialect,
            read_only: false,
            original,
            table,
            origins,
            tables,
            tab: Tab::Columns,
            phase: Phase::Editing,
            preview: Script::default(),
            problems: Vec::new(),
            model: None,
        };
        dialog.refresh();
        dialog
    }

    /// A table of a model (Phase 38): `id` None for a new one.
    pub(crate) fn for_model(
        target: ModelTarget,
        dialect: Dialect,
        table: Table,
        tables: Vec<String>,
    ) -> Self {
        let mut dialog = match target.id {
            Some(_) => Self::modify("", "", dialect, table, tables),
            None => {
                let origins = vec![None; table.columns.len()];
                Self::with("", "", dialect, None, table, origins, tables)
            }
        };
        dialog.model = Some(target);
        dialog
    }

    pub(crate) fn title(&self) -> String {
        if self.model.is_some() {
            return match &self.original {
                None => "New Table".to_string(),
                Some(table) => format!("Edit Table {}", table.name),
            };
        }
        match &self.original {
            None => format!("New Table in {}", self.schema),
            Some(table) => format!("Modify Table {}.{}", self.schema, table.name),
        }
    }

    /// `(old, new)` names of the renamed columns.
    pub(crate) fn renames(&self) -> Vec<(String, String)> {
        self.origins
            .iter()
            .zip(&self.table.columns)
            .filter_map(|(origin, column)| {
                let origin = origin.as_ref()?;
                (origin != &column.name).then(|| (origin.clone(), column.name.clone()))
            })
            .collect()
    }

    /// The preview and the problems, after any change.
    pub(crate) fn refresh(&mut self) {
        self.problems = self.check();
        let schema = (!self.schema.is_empty()).then_some(self.schema.as_str());
        self.preview = match &self.original {
            None => generator(self.dialect).create_table(schema, &self.table),
            Some(original) => {
                alter_script(self.dialect, schema, original, &self.table, &self.renames())
            }
        };
    }

    /// What keeps the table from being written.
    fn check(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.table.name.trim().is_empty() {
            problems.push("The table needs a name.".to_string());
        }
        if self.table.columns.is_empty() {
            problems.push("The table needs a column.".to_string());
        }
        for (position, column) in self.table.columns.iter().enumerate() {
            if column.name.trim().is_empty() {
                problems.push(format!("Column {} needs a name.", position + 1));
            } else if column.data_type.trim().is_empty() {
                problems.push(format!("Column {} needs a type.", column.name));
            }
            let twice = self
                .table
                .columns
                .iter()
                .filter(|c| c.name == column.name)
                .count()
                > 1;
            if twice && !column.name.is_empty() {
                problems.push(format!("Two columns are called {}.", column.name));
            }
        }
        for key in &self.table.foreign_keys {
            if key.columns.is_empty() || key.referenced_table.is_empty() {
                problems.push("A foreign key needs columns and a table.".into());
            } else if key.columns.len() != key.referenced_columns.len() {
                problems.push(format!(
                    "Foreign key on {} needs as many columns on each side.",
                    key.columns.join(", ")
                ));
            }
        }
        for index in &self.table.indexes {
            if index.parts.is_empty() {
                problems.push(format!(
                    "Index {} needs a column.",
                    index_name(&self.table.name, index)
                ));
            }
        }
        if self
            .table
            .checks
            .iter()
            .any(|check| check.expression.trim().is_empty())
        {
            problems.push("A check needs a condition.".into());
        }
        problems.dedup();
        problems
    }

    /// Execute is possible: a change, no problems, not running.
    pub(crate) fn can_execute(&self) -> bool {
        self.problems.is_empty()
            && !self.preview.is_empty()
            && !self.read_only
            && self.phase != Phase::Running
    }
}
