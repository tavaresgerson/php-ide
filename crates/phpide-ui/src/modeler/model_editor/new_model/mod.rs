//! New Model… (38.2): a name, a folder, the database, and where to start —
//! nothing, an SQL file or pasted SQL (a dump of any of the four
//! databases; the dialect comes from the text), a schema the Database tool
//! window has read, or an example. Creates `<folder>/<name>.dbml` with its
//! layout and opens it.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_icons::IconId;
use phpide_schema::dbml::{self, Document};
use phpide_schema::dbmodel::import::{from_sql, from_tables, ImportReport};
use phpide_schema::dbmodel::layout::{layout_path, ModelLayout};
use phpide_schema::dbmodel::{Model, Project};
use phpide_schema::Dialect;

use crate::design::components::{Button, Dialog};
use crate::PhpIdeApp;

mod fields;

/// Where a new model starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    Empty,
    SqlFile,
    SqlText,
    Database,
    Example,
}

impl Start {
    const ALL: [Start; 5] = [
        Start::Empty,
        Start::SqlFile,
        Start::SqlText,
        Start::Database,
        Start::Example,
    ];

    fn label(self) -> &'static str {
        match self {
            Start::Empty => "Empty model",
            Start::SqlFile => "SQL file",
            Start::SqlText => "Pasted SQL",
            Start::Database => "Database schema",
            Start::Example => "Example",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Start::Empty => "Draw the tables yourself.",
            Start::SqlFile => "A dump or schema file of PostgreSQL, MySQL, MariaDB or SQLite.",
            Start::SqlText => "CREATE TABLE statements copied from anywhere.",
            Start::Database => "A schema the Database tool window has already read.",
            Start::Example => "A small shop: customers, orders and products.",
        }
    }

    fn icon(self) -> IconId {
        match self {
            Start::Empty => IconId::FileNew,
            Start::SqlFile => IconId::FileSql,
            Start::SqlText => IconId::Paste,
            Start::Database => IconId::DatabaseImport,
            Start::Example => IconId::Example,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NewModel {
    pub(crate) name: String,
    /// Relative to the root.
    pub(crate) folder: String,
    /// Into [`dialects`]; for SQL, 0 detects it from the text.
    pub(crate) dialect: usize,
    pub(crate) start: Start,
    pub(crate) sql_path: String,
    pub(crate) sql_text: String,
    /// The file read last, and its text.
    loaded: Option<(String, Result<String, String>)>,
    /// Into the schemas the explorer has read.
    pub(crate) schema: usize,
    pub(crate) error: Option<String>,
}

impl NewModel {
    pub(crate) fn new(root: &Path, start: Start) -> Self {
        let name = (1..)
            .map(|n| {
                if n == 1 {
                    "model".to_string()
                } else {
                    format!("model_{n}")
                }
            })
            .find(|name| !root.join("database").join(format!("{name}.dbml")).exists())
            .unwrap_or_else(|| "model".into());
        NewModel {
            name,
            folder: "database".into(),
            dialect: 0,
            start,
            sql_path: String::new(),
            sql_text: String::new(),
            loaded: None,
            schema: 0,
            error: None,
        }
    }

    fn sql(&mut self) -> Option<Result<String, String>> {
        match self.start {
            Start::SqlText => Some(Ok(self.sql_text.clone())),
            Start::SqlFile => {
                let path = self.sql_path.trim().to_string();
                if path.is_empty() {
                    return None;
                }
                let fresh = self.loaded.as_ref().is_some_and(|(p, _)| *p == path);
                if !fresh {
                    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string());
                    self.loaded = Some((path, text));
                }
                self.loaded.as_ref().map(|(_, text)| text.clone())
            }
            _ => None,
        }
    }

    /// The dialect picked, if any (`None`: detect it from the SQL).
    fn chosen(&self) -> Option<Dialect> {
        let sql = matches!(self.start, Start::SqlFile | Start::SqlText);
        match (sql, self.dialect) {
            (true, 0) => None,
            (true, at) => Dialect::ALL.get(at - 1).copied(),
            (false, at) => Dialect::ALL.get(at).copied(),
        }
    }
}

/// The schemas the explorer has read: (source id, source name, schema).
fn schemas(app: &PhpIdeApp) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    for source in &app.db.store.list {
        if let Some(catalog) = app.db.catalogs.get(&source.id) {
            for schema in catalog.schemas.keys() {
                found.push((source.id.clone(), source.name.clone(), schema.clone()));
            }
        }
    }
    found
}

pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.models.new_model.take() else {
        return;
    };
    let schemas = schemas(app);
    let preview = preview(&mut dialog, app, &schemas);
    let mut create = false;
    let mut cancel = false;
    let response = Dialog::new("model-new", "New Model").width(600.0).show(
        ctx,
        |ui| fields::body(&mut dialog, ui, &schemas, &preview),
        |ui| {
            create = Button::primary("Create")
                .enabled(preview.is_ok())
                .show(ui)
                .clicked();
            cancel = Button::new("Cancel").show(ui).clicked();
        },
    );
    if response.dismissed || cancel {
        return;
    }
    if create {
        match create_model(app, &mut dialog, &schemas) {
            Ok(path) => {
                app.models.rescan();
                super::service::open(app, &path);
                return;
            }
            Err(error) => dialog.error = Some(error),
        }
    }
    app.models.new_model = Some(dialog);
}

/// What the model will hold, or what keeps it from being created.
fn preview(
    dialog: &mut NewModel,
    app: &PhpIdeApp,
    schemas: &[(String, String, String)],
) -> Result<String, String> {
    let name = dialog.name.trim().trim_end_matches(".dbml");
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err("The model needs a name.".into());
    }
    if target(app, dialog).exists() {
        return Err(format!("{name}.dbml already exists in that folder."));
    }
    match dialog.start {
        Start::SqlFile | Start::SqlText => {
            let Some(text) = dialog.sql() else {
                return Err(String::new());
            };
            let text = text.map_err(|e| format!("The file does not read: {e}"))?;
            let (_, report) = from_sql(&text, dialog.chosen());
            describe(&report)
        }
        Start::Database => match schemas.get(dialog.schema) {
            Some(_) => Ok(String::new()),
            None => Err(String::new()),
        },
        Start::Empty | Start::Example => Ok(String::new()),
    }
}

fn describe(report: &ImportReport) -> Result<String, String> {
    if report.tables == 0 {
        return Err("No CREATE TABLE found in the SQL.".into());
    }
    let mut text = format!(
        "{}{}: {} {}",
        report.dialect.label(),
        if report.detected { " (detected)" } else { "" },
        report.tables,
        if report.tables == 1 {
            "table"
        } else {
            "tables"
        }
    );
    if report.enums > 0 {
        text.push_str(&format!(", {} enums", report.enums));
    }
    text.push('.');
    if report.skipped > 0 {
        text.push_str(&format!(
            " {} other statements (views, data, settings) are left out.",
            report.skipped
        ));
    }
    Ok(text)
}

fn target(app: &PhpIdeApp, dialog: &NewModel) -> PathBuf {
    let name = dialog.name.trim().trim_end_matches(".dbml");
    app.models
        .root
        .join(dialog.folder.trim())
        .join(format!("{name}.dbml"))
}

fn create_model(
    app: &PhpIdeApp,
    dialog: &mut NewModel,
    schemas: &[(String, String, String)],
) -> Result<PathBuf, String> {
    let path = target(app, dialog);
    let name = dialog.name.trim().trim_end_matches(".dbml").to_string();
    let dialect = dialog.chosen();
    let mut model = match dialog.start {
        Start::Empty => Model::named(&name, dialect.unwrap_or_default()),
        Start::SqlFile | Start::SqlText => {
            let text = dialog.sql().ok_or("No SQL")??;
            from_sql(&text, dialect).0
        }
        Start::Database => {
            let (id, _, schema) = schemas.get(dialog.schema).ok_or("No schema")?;
            let dialect = crate::modeler::service::dialect(&app.db, id)?;
            let read = app
                .db
                .catalogs
                .get(id)
                .and_then(|c| c.schemas.get(schema))
                .ok_or("The schema is not read yet")?;
            from_tables(
                dialect,
                phpide_schema::catalog::tables_from_schema(dialect, read),
            )
        }
        Start::Example => dbml::parse(EXAMPLE).map_err(|e| e.to_string())?.model,
    };
    if dialog.start != Start::Example {
        if let Some(chosen) = dialect {
            model.dialect = chosen;
        }
    }
    name_project(&mut model, &name);
    write_new(&path, model)?;
    Ok(path)
}

fn name_project(model: &mut Model, name: &str) {
    match &mut model.project {
        Some(project) => project.name = name.to_string(),
        None => {
            let id = model.alloc_id();
            model.project = Some(Project {
                id,
                name: name.to_string(),
                ..Project::default()
            });
        }
    }
}

/// Writes a new model and its layout (tables laid out in layers).
pub(crate) fn write_new(path: &Path, model: Model) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut layout = ModelLayout::default();
    layout.reconcile(&model);
    let mut document = Document::new(model);
    let text = dbml::write(&mut document);
    phpide_core::fsutil::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())?;
    phpide_core::fsutil::write_atomic(&layout_path(path), layout.to_json().as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The example model: a small shop.
pub(crate) const EXAMPLE: &str = include_str!("example_shop.dbml");
