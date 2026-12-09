//! The services of a tab on a connected schema (41.3): Diagram… on a
//! schema in the explorer, its tables from the explorer's catalog, the
//! table dialog for New Table, Modify Table and relationships, the layout
//! file, and Save as Model….

use std::path::{Path, PathBuf};

use phpide_schema::catalog::tables_from_schema;
use phpide_schema::dbml::{self, Document};
use phpide_schema::dbmodel::layout::{layout_path, ModelLayout};
use phpide_schema::dbmodel::Model;

use super::live::{Live, LiveEffect};
use super::state::{ModelTab, Notice};
use crate::modeler::mvu::Router;
use crate::modeler::table_dialog::update::{Action as DialogAction, ForeignKeyEdit};
use crate::modeler::table_dialog::TableDialog;
use crate::modeler::tabs::ModelerTab;
use crate::PhpIdeApp;

/// `name` as a part of a file name.
fn slug(name: &str) -> String {
    let text: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    text.split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn tab(app: &PhpIdeApp, index: usize) -> Option<&ModelTab> {
    app.db.modeler.tabs.get(index).and_then(ModelerTab::model)
}

fn tab_mut(app: &mut PhpIdeApp, index: usize) -> Option<&mut ModelTab> {
    app.db
        .modeler
        .tabs
        .get_mut(index)
        .and_then(ModelerTab::model_mut)
}

/// Diagram… on a schema in the explorer: the schema in the model editor,
/// or the tab it is in.
pub(crate) fn open(app: &mut PhpIdeApp, id: &str, schema: &str) {
    let dialect = match crate::modeler::service::dialect(&app.db, id) {
        Ok(dialect) => dialect,
        Err(message) => {
            app.db.status = message;
            return;
        }
    };
    let name = app
        .db
        .source(id)
        .map(|source| source.name.clone())
        .unwrap_or_default();
    let dir = app.db.root().join(".phpide/diagrams");
    let stem = format!("{}.{}", slug(&name), slug(schema));
    let path = dir.join(format!("{stem}.dbml"));
    app.diffs.active = None;
    app.db.tabs.active = None;
    app.http.tabs.active = None;
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    if let Some(index) = app.db.modeler.find_model(&path) {
        app.db.modeler.focus(index, active_buffer);
        return;
    }
    let layout = dir.join(format!("{stem}.json"));
    let live = Live {
        source: id.into(),
        source_name: name,
        schema: schema.into(),
        dialect,
        revision: None,
        layout: layout.clone(),
        saved: None,
    };
    let tab = ModelTab::connected(live, path, ModelLayout::read(&layout));
    app.db
        .modeler
        .push(ModelerTab::Model(Box::new(tab)), active_buffer);
}

/// The tables of tab `index` once the explorer read its schema, and each
/// time it reads it again.
pub(crate) fn read_tables(app: &mut PhpIdeApp, index: usize) {
    let Some(live) = tab(app, index).and_then(|t| t.live.clone()) else {
        return;
    };
    let db = &mut app.db;
    if !db.is_connected(&live.source) {
        if db.link(&live.source).is_none() {
            db.connect(&live.source);
        }
        return;
    }
    let catalog = db.catalogs.get(&live.source);
    let revision = catalog.map(|c| c.revision);
    let read = catalog.and_then(|c| c.schemas.get(&live.schema));
    let Some(read) = read else {
        let waiting = catalog.is_some_and(|c| {
            c.loading.contains(&live.schema) || c.failed.contains_key(&live.schema)
        });
        if !waiting {
            db.load_schema(&live.source, &live.schema);
        }
        return;
    };
    if live.revision == revision {
        return;
    }
    let tables = tables_from_schema(live.dialect, read);
    if let Some(tab) = tab_mut(app, index) {
        tab.tables_read(tables, revision.unwrap_or_default());
        save_layout(tab);
    }
}

/// What the tab asked for.
pub(crate) fn run(app: &mut PhpIdeApp, index: usize, effect: LiveEffect) {
    let Some(live) = tab(app, index).and_then(|t| t.live.clone()) else {
        return;
    };
    let (source, schema) = (live.source.as_str(), live.schema.as_str());
    match effect {
        LiveEffect::Modify(name) => {
            crate::modeler::service::open_modify(&mut app.db, source, schema, &name)
        }
        LiveEffect::NewTable => crate::modeler::service::open_new(&mut app.db, source, schema),
        LiveEffect::Link {
            child,
            column,
            parent,
        } => link(app, index, (&child, column), &parent),
        LiveEffect::OpenData(name) => {
            let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
            app.db.open_data(source, schema, &name, active_buffer);
        }
        LiveEffect::Refresh => app.db.load_schema(source, schema),
        LiveEffect::SaveLayout => {
            if let Some(tab) = tab(app, index) {
                save_layout(tab);
            }
        }
        LiveEffect::SaveAsModel => save_as_model(app, index),
    }
}

/// Writes the layout where the tab keeps it.
fn save_layout(tab: &ModelTab) {
    let Some(live) = &tab.live else {
        return;
    };
    if let Some(dir) = live.layout.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = phpide_core::fsutil::write_atomic(&live.layout, tab.layout.to_json().as_bytes());
}

/// A relationship drawn from `child` (or a column of it) to `parent`:
/// Modify Table… of `child` with the foreign key filled in from the
/// column, or from what the names suggest.
fn link(app: &mut PhpIdeApp, index: usize, (child, column): (&str, Option<String>), parent: &str) {
    let Some(tab) = tab(app, index) else {
        return;
    };
    let Some(live) = tab.live.clone() else {
        return;
    };
    let table = |name: &str| tab.model().table(name).map(|t| t.table.clone());
    let parent_key: Vec<String> = table(parent)
        .and_then(|t| t.primary_key.map(|key| key.columns))
        .unwrap_or_default();
    let singular = parent.strip_suffix('s').unwrap_or(parent);
    let guess = column.or_else(|| {
        table(child).and_then(|t| {
            [format!("{parent}_id"), format!("{singular}_id")]
                .into_iter()
                .find(|name| t.column(name).is_some())
        })
    });
    crate::modeler::service::open_modify(&mut app.db, &live.source, &live.schema, child);
    let Some(dialog) = app.db.table_dialog.as_mut() else {
        return;
    };
    let at = dialog.table.foreign_keys.len();
    let actions = vec![
        DialogAction::SetTab(crate::modeler::table_dialog::state::Tab::ForeignKeys),
        DialogAction::AddForeignKey,
        DialogAction::ForeignKey(at, ForeignKeyEdit::Name(format!("{child}_{parent}_fkey"))),
        DialogAction::ForeignKey(at, ForeignKeyEdit::Columns(guess.unwrap_or_default())),
        DialogAction::ForeignKey(at, ForeignKeyEdit::Table(parent.to_string())),
        DialogAction::ForeignKey(at, ForeignKeyEdit::ReferencedColumns(parent_key.join(", "))),
    ];
    let mut router: Router<TableDialog> = Router::default();
    router.actions(dialog, actions);
}

/// Save as Model…: the schema and its layout as `database/<schema>.dbml`,
/// opened in a tab of its own.
fn save_as_model(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = tab(app, index) else {
        return;
    };
    let Some(live) = &tab.live else {
        return;
    };
    let dir = app.models.root.join("database");
    let path = free_path(&dir, &slug(&live.schema));
    let mut model = tab.model().clone();
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    super::new_model::name_project(&mut model, &name);
    let from = format!("{} in {}", live.schema, live.source_name);
    if let Err(error) = write_model(&path, model, &tab.layout) {
        if let Some(tab) = tab_mut(app, index) {
            tab.notice = Some(Notice {
                text: format!("Could not save the model: {error}"),
                warning: true,
                reload: false,
            });
        }
        return;
    }
    app.models.rescan();
    super::service::open(app, &path);
    let relative = path.strip_prefix(&app.models.root).unwrap_or(&path);
    let text = format!("{from} saved as {}", relative.display());
    if let Some(tab) = app
        .db
        .modeler
        .find_model(&path)
        .and_then(|i| app.db.modeler.tabs.get_mut(i))
        .and_then(ModelerTab::model_mut)
    {
        tab.notice = Some(Notice {
            text,
            warning: false,
            reload: false,
        });
    }
}

/// `dir/<stem>.dbml`, or `<stem>-2.dbml` and on when it is taken.
fn free_path(dir: &Path, stem: &str) -> PathBuf {
    let stem = if stem.is_empty() { "schema" } else { stem };
    (1..)
        .map(|n| match n {
            1 => dir.join(format!("{stem}.dbml")),
            n => dir.join(format!("{stem}-{n}.dbml")),
        })
        .find(|path| !path.exists())
        .unwrap_or_else(|| dir.join(format!("{stem}.dbml")))
}

fn write_model(path: &Path, model: Model, layout: &ModelLayout) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = dbml::write(&mut Document::new(model));
    phpide_core::fsutil::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())?;
    phpide_core::fsutil::write_atomic(&layout_path(path), layout.to_json().as_bytes())
        .map_err(|e| e.to_string())
}
