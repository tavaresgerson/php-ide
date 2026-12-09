//! New Model… (38.2) and Import… (40.1), one dialog: where the tables come
//! from — nothing, an SQL file or pasted SQL (a dump of any of the four
//! databases; the dialect comes from the text), another tool's DBML, a
//! schema the Database tool window has read (choosing its tables), or an
//! example. New Model… creates `<folder>/<name>.dbml` with its layout and
//! opens it; Import… brings the tables into the open model, a table it
//! already has replaced, kept or renamed.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_icons::IconId;
use phpide_schema::dbml::{self, Document};
use phpide_schema::dbmodel::import::{from_sql, from_tables};
use phpide_schema::dbmodel::layout::{layout_path, ModelLayout};
use phpide_schema::dbmodel::merge::Conflict;
use phpide_schema::dbmodel::{Model, Project};
use phpide_schema::Dialect;

use crate::design::components::{Button, Dialog};
use crate::PhpIdeApp;

mod fields;
mod preview;

use preview::{cached_preview, describe};

/// Where the tables come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Start {
    Empty,
    SqlFile,
    SqlText,
    DbmlFile,
    Database,
    Example,
}

impl Start {
    const ALL: [Start; 6] = [
        Start::Empty,
        Start::SqlFile,
        Start::SqlText,
        Start::DbmlFile,
        Start::Database,
        Start::Example,
    ];

    fn label(self) -> &'static str {
        match self {
            Start::Empty => "Empty model",
            Start::SqlFile => "SQL file",
            Start::SqlText => "Pasted SQL",
            Start::DbmlFile => "DBML file",
            Start::Database => "Database schema",
            Start::Example => "Example",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Start::Empty => "Draw the tables yourself.",
            Start::SqlFile => "A dump or schema file of PostgreSQL, MySQL, MariaDB or SQLite.",
            Start::SqlText => "CREATE TABLE statements copied from anywhere.",
            Start::DbmlFile => "A model of dbdiagram.io, ChartDB or another DBML tool.",
            Start::Database => "A schema the Database tool window has already read.",
            Start::Example => "A small shop: customers, orders and products.",
        }
    }

    fn icon(self) -> IconId {
        match self {
            Start::Empty => IconId::FileNew,
            Start::SqlFile => IconId::FileSql,
            Start::SqlText => IconId::Paste,
            Start::DbmlFile => IconId::FileCode,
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
    /// The SQL or DBML file.
    pub(crate) sql_path: String,
    pub(crate) sql_text: String,
    /// The file read last, and its text.
    loaded: Option<(String, Result<String, String>)>,
    /// Into the schemas the explorer has read.
    pub(crate) schema: usize,
    /// The tables of that schema, and whether each comes along.
    pub(crate) tables: Vec<(String, bool)>,
    tables_of: Option<usize>,
    /// Import…: the model the tables go into.
    pub(crate) into: Option<PathBuf>,
    /// Into [`Conflict::ALL`].
    pub(crate) conflict: usize,
    /// The preview of the inputs last seen.
    preview: Option<(u64, Result<String, String>)>,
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
            tables: Vec::new(),
            tables_of: None,
            into: None,
            conflict: 0,
            preview: None,
            error: None,
        }
    }

    /// Import… into the model at `path`: SQL is read as its database.
    pub(crate) fn import(root: &Path, path: PathBuf, dialect: Dialect) -> Self {
        let mut dialog = NewModel::new(root, Start::SqlFile);
        dialog.into = Some(path);
        dialog.dialect = 1 + Dialect::ALL.iter().position(|d| *d == dialect).unwrap_or(0);
        dialog
    }

    /// The starts the dialog offers.
    fn starts(&self) -> Vec<Start> {
        Start::ALL
            .into_iter()
            .filter(|s| self.into.is_none() || !matches!(s, Start::Empty | Start::Example))
            .collect()
    }

    fn text(&mut self) -> Option<Result<String, String>> {
        match self.start {
            Start::SqlText => Some(Ok(self.sql_text.clone())),
            Start::SqlFile | Start::DbmlFile => {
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

    fn conflict(&self) -> Conflict {
        Conflict::ALL
            .get(self.conflict)
            .copied()
            .unwrap_or_default()
    }

    /// What the preview depends on.
    fn inputs(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        let picked: Vec<bool> = self.tables.iter().map(|(_, on)| *on).collect();
        (
            self.start,
            &self.sql_path,
            &self.sql_text,
            self.dialect,
            self.schema,
        )
            .hash(&mut hasher);
        (picked, &self.name, &self.folder, self.conflict).hash(&mut hasher);
        hasher.finish()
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

/// The base tables of the chosen schema, all chosen, when it changed.
fn list_tables(dialog: &mut NewModel, app: &PhpIdeApp, schemas: &[(String, String, String)]) {
    if dialog.start != Start::Database || dialog.tables_of == Some(dialog.schema) {
        return;
    }
    dialog.tables_of = Some(dialog.schema);
    dialog.tables = schemas
        .get(dialog.schema)
        .and_then(|(id, _, schema)| app.db.catalogs.get(id)?.schemas.get(schema))
        .map(|read| {
            read.tables
                .iter()
                .filter(|t| t.kind == phpide_db::introspect::TableKind::Table)
                .map(|t| (t.name.clone(), true))
                .collect()
        })
        .unwrap_or_default();
}

pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.models.new_model.take() else {
        return;
    };
    let schemas = schemas(app);
    list_tables(&mut dialog, app, &schemas);
    let preview = cached_preview(&mut dialog, app, &schemas);
    let (mut done, mut cancel) = (false, false);
    let importing = dialog.into.is_some();
    let title = match &dialog.into {
        Some(path) => format!(
            "Import into {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        None => "New Model".to_string(),
    };
    let response = Dialog::new("model-new", &title).width(600.0).show(
        ctx,
        |ui| fields::body(&mut dialog, ui, &schemas, &preview),
        |ui| {
            let label = if importing { "Import" } else { "Create" };
            done = Button::primary(label)
                .enabled(preview.is_ok())
                .show(ui)
                .clicked();
            cancel = Button::new("Cancel").show(ui).clicked();
        },
    );
    if response.dismissed || cancel {
        return;
    }
    if done {
        match finish(app, &mut dialog, &schemas) {
            Ok(()) => return,
            Err(error) => dialog.error = Some(error),
        }
    }
    app.models.new_model = Some(dialog);
}

/// Creates the model, or brings the tables into the open one.
fn finish(
    app: &mut PhpIdeApp,
    dialog: &mut NewModel,
    schemas: &[(String, String, String)],
) -> Result<(), String> {
    match dialog.into.clone() {
        Some(path) => {
            let model = incoming(app, dialog, schemas)?;
            if !super::service::import_into(app, &path, model, dialog.conflict()) {
                return Err("The model is not open any more.".into());
            }
        }
        None => {
            let path = create_model(app, dialog, schemas)?;
            app.models.rescan();
            super::service::open(app, &path);
        }
    }
    Ok(())
}

fn target(app: &PhpIdeApp, dialog: &NewModel) -> PathBuf {
    let name = dialog.name.trim().trim_end_matches(".dbml");
    app.models
        .root
        .join(dialog.folder.trim())
        .join(format!("{name}.dbml"))
}

/// The tables the chosen source holds.
fn incoming(
    app: &PhpIdeApp,
    dialog: &mut NewModel,
    schemas: &[(String, String, String)],
) -> Result<Model, String> {
    let read_text = |dialog: &mut NewModel| -> Result<String, String> {
        let text = dialog.text().ok_or(String::new())?;
        text.map_err(|e| format!("The file does not read: {e}"))
    };
    match dialog.start {
        Start::Empty | Start::Example => Err(String::new()),
        Start::SqlFile | Start::SqlText => {
            let (model, report) = from_sql(&read_text(dialog)?, dialog.chosen());
            describe(&report)?;
            Ok(model)
        }
        Start::DbmlFile => dbml::parse(&read_text(dialog)?)
            .map(|doc| doc.model)
            .map_err(|e| format!("The DBML does not read at {e}")),
        Start::Database => {
            let (id, _, schema) = schemas.get(dialog.schema).ok_or(String::new())?;
            let dialect = crate::modeler::service::dialect(&app.db, id)?;
            let read = app
                .db
                .catalogs
                .get(id)
                .and_then(|c| c.schemas.get(schema))
                .ok_or("The schema is not read yet")?;
            let picked: Vec<&String> = dialog
                .tables
                .iter()
                .filter(|(_, on)| *on)
                .map(|(name, _)| name)
                .collect();
            if picked.is_empty() {
                return Err("Choose at least one table.".into());
            }
            let tables = phpide_schema::catalog::tables_from_schema(dialect, read)
                .into_iter()
                .filter(|t| picked.contains(&&t.name))
                .collect();
            Ok(from_tables(dialect, tables))
        }
    }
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
        Start::Example => dbml::parse(EXAMPLE).map_err(|e| e.to_string())?.model,
        _ => incoming(app, dialog, schemas)?,
    };
    if matches!(dialog.start, Start::SqlFile | Start::SqlText) {
        if let Some(chosen) = dialect {
            model.dialect = chosen;
        }
    }
    name_project(&mut model, &name);
    write_new(&path, model)?;
    Ok(path)
}

pub(crate) fn name_project(model: &mut Model, name: &str) {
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
