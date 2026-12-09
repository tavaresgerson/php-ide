//! The services of a model tab: opening a `.dbml` file, drawing the tab
//! and running what it asked for — writing the files, the table dialog in
//! model mode, the clipboard, reading the file again when it changed on
//! disk — and closing a tab with unsaved changes.

use std::path::Path;
use std::time::{Duration, SystemTime};

use eframe::egui;
use phpide_schema::dbml;
use phpide_schema::dbmodel::layout::{layout_path, ModelLayout};

use super::state::ModelTab;
use super::update::{Effect, Event};
use super::view;
use crate::database::DatabaseState;
use crate::design::components::{ButtonKind, Confirm, ConfirmKind};
use crate::modeler::mvu::Router;
use crate::modeler::table_dialog::state::ModelTarget;
use crate::modeler::table_dialog::TableDialog;
use crate::modeler::tabs::ModelerTab;
use crate::PhpIdeApp;

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Opens model `path` in a tab, or shows the tab it is in.
pub(crate) fn open(app: &mut PhpIdeApp, path: &Path) {
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    app.diffs.active = None;
    app.db.tabs.active = None;
    app.http.tabs.active = None;
    if let Some(index) = app.db.modeler.find_model(path) {
        app.db.modeler.focus(index, active_buffer);
        return;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            app.models.status = format!("Could not read {}: {error}", path.display());
            return;
        }
    };
    match dbml::parse(&text) {
        Ok(doc) => {
            let layout = ModelLayout::read(&layout_path(path));
            let mut tab = ModelTab::new(path.to_path_buf(), doc, layout);
            tab.disk = modified(path);
            if !tab.doc.warnings.is_empty() {
                tab.notice = Some(super::state::Notice {
                    text: tab.doc.warnings.join("; "),
                    warning: true,
                    reload: false,
                });
            }
            app.db
                .modeler
                .push(ModelerTab::Model(Box::new(tab)), active_buffer);
        }
        Err(error) => {
            app.models.status = format!(
                "{} does not read at {error}; it opens as text.",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            app.open_file_tab(path, false);
        }
    }
}

fn tab_mut(db: &mut DatabaseState, index: usize) -> Option<&mut ModelTab> {
    db.modeler
        .tabs
        .get_mut(index)
        .and_then(ModelerTab::model_mut)
}

/// Draws model tab `index` and runs what it asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui, index: usize) {
    let live = app.db.modeler.tabs.get(index).and_then(ModelerTab::model);
    if live.is_some_and(|tab| tab.live.is_some()) {
        super::live_service::read_tables(app, index);
    } else {
        watch_disk(app, ui.ctx(), index);
    }
    let Some(tab) = app.db.modeler.tabs.get(index).and_then(ModelerTab::model) else {
        return;
    };
    let actions = view::show(tab, &mut app.models.texts, ui);
    if actions.is_empty() {
        return;
    }
    let mut router = Router::default();
    if let Some(tab) = tab_mut(&mut app.db, index) {
        router.actions(tab, actions);
    }
    run_effects(app, ui.ctx(), index, router.take());
}

/// Reads the file again when it changed on disk (checked each second).
fn watch_disk(app: &mut PhpIdeApp, ctx: &egui::Context, index: usize) {
    let now = ctx.input(|i| i.time);
    let key = egui::Id::new(("model-disk-check", index));
    let last = ctx.data(|d| d.get_temp::<f64>(key)).unwrap_or(0.0);
    if now - last < 1.0 {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, now));
    ctx.request_repaint_after(Duration::from_secs(1));
    let Some(tab) = tab_mut(&mut app.db, index) else {
        return;
    };
    let Some(on_disk) = modified(&tab.path) else {
        return;
    };
    if tab.disk == Some(on_disk) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&tab.path) else {
        return;
    };
    let mut router = Router::default();
    router.event(
        tab,
        Event::Changed {
            text,
            modified: on_disk,
        },
    );
    run_effects(app, ctx, index, router.take());
}

fn run_effects(app: &mut PhpIdeApp, ctx: &egui::Context, index: usize, effects: Vec<Effect>) {
    for effect in effects {
        match effect {
            Effect::Write { path, dbml, layout } => {
                let result = write(&path, &dbml, &layout);
                if let Some(tab) = tab_mut(&mut app.db, index) {
                    let mut router = Router::default();
                    router.event(tab, Event::Saved(result));
                }
                refresh_listed(app, &path);
            }
            Effect::EditTable {
                id,
                table,
                tables,
                dialect,
            } => {
                let Some(path) = app
                    .db
                    .modeler
                    .tabs
                    .get(index)
                    .and_then(ModelerTab::model)
                    .map(|t| t.path.clone())
                else {
                    continue;
                };
                let target = ModelTarget { path, id };
                app.db.table_dialog = Some(TableDialog::for_model(target, dialect, table, tables));
            }
            Effect::Clipboard(text) => ctx.copy_text(text),
            Effect::Reload => reload(app, index),
            Effect::Export(kind) => {
                let Some(tab) = tab_mut(&mut app.db, index) else {
                    continue;
                };
                let result = super::export::run(tab, ctx, kind);
                let mut router = Router::default();
                router.event(tab, Event::Exported(result));
            }
            Effect::Live(effect) => super::live_service::run(app, index, effect),
            Effect::OpenSync { creating } => {
                let path = tab_mut(&mut app.db, index).map(|t| t.path.clone());
                if let Some(path) = path {
                    super::sync::service::open(&mut app.db, &path, creating);
                }
            }
            Effect::OpenImport => {
                if let Some(tab) = tab_mut(&mut app.db, index) {
                    let (path, dialect) = (tab.path.clone(), tab.model().dialect);
                    let root = app.models.root.clone();
                    app.models.new_model =
                        Some(super::new_model::NewModel::import(&root, path, dialect));
                }
            }
        }
    }
}

fn write(path: &Path, dbml: &str, layout: &str) -> Result<SystemTime, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    phpide_core::fsutil::write_atomic(path, dbml.as_bytes()).map_err(|e| e.to_string())?;
    phpide_core::fsutil::write_atomic(&layout_path(path), layout.as_bytes())
        .map_err(|e| e.to_string())?;
    modified(path).ok_or_else(|| "the file is gone".to_string())
}

/// The tool window's line for a model that was saved.
fn refresh_listed(app: &mut PhpIdeApp, path: &Path) {
    let root = app.models.root.clone();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    match app.models.files.iter_mut().find(|f| f.path == path) {
        Some(file) => *file = super::panel::summary(&root, path, &name),
        None => app.models.rescan(),
    }
}

fn reload(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = tab_mut(&mut app.db, index) else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&tab.path) else {
        return;
    };
    match dbml::parse(&text) {
        Ok(doc) => {
            let layout = ModelLayout::read(&layout_path(&tab.path));
            let path = tab.path.clone();
            let mut fresh = ModelTab::new(path, doc, layout);
            fresh.disk = modified(&fresh.path);
            fresh.zoom = tab.zoom;
            fresh.pan = tab.pan;
            fresh.text.open = tab.text.open;
            fresh.sync_text();
            fresh.fit_pending = false;
            *tab = fresh;
        }
        Err(error) => {
            tab.notice = Some(super::state::Notice {
                text: format!("{} does not read: {error}", tab.title),
                warning: true,
                reload: false,
            });
        }
    }
}

/// Ctrl+S on a model tab in front; false when none is.
pub(crate) fn save_front(app: &mut PhpIdeApp, ctx: &egui::Context) -> bool {
    let Some(index) = front(app) else {
        return false;
    };
    let mut router = Router::default();
    if let Some(tab) = tab_mut(&mut app.db, index) {
        // What was typed in the DBML panel a moment ago is saved too.
        let typed = app.models.texts.take_pending(&tab.path);
        let read = typed.map(super::update::Action::TextEdited);
        router.actions(tab, read.into_iter().chain([super::update::Action::Save]));
    }
    run_effects(app, ctx, index, router.take());
    true
}

/// The model tab in front of the editor, if one is.
pub(crate) fn front(app: &PhpIdeApp) -> Option<usize> {
    let index = app.db.modeler.active?;
    let shown = crate::modeler::service::tab_shown(app);
    (shown && app.db.modeler.tabs.get(index)?.model().is_some()).then_some(index)
}

/// Export ▸ of a model in the tool window (40.2), open in a tab or not.
pub(crate) fn export_file(
    app: &mut PhpIdeApp,
    ctx: &egui::Context,
    path: &Path,
    kind: super::update::ExportKind,
) {
    let result = match app
        .db
        .modeler
        .find_model(path)
        .and_then(|i| tab_mut(&mut app.db, i))
    {
        Some(tab) => super::export::run(tab, ctx, kind),
        None => std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| dbml::parse(&text).map_err(|e| e.to_string()))
            .and_then(|doc| {
                let layout = ModelLayout::read(&layout_path(path));
                let tab = ModelTab::new(path.to_path_buf(), doc, layout);
                super::export::run(&tab, ctx, kind)
            }),
    };
    app.models.status = match result {
        Ok(text) => text,
        Err(error) => format!("Could not export: {error}"),
    };
}

/// The Import dialog brought `model` in: into the open model at `path`.
pub(crate) fn import_into(
    app: &mut PhpIdeApp,
    path: &Path,
    model: phpide_schema::dbmodel::Model,
    conflict: phpide_schema::dbmodel::merge::Conflict,
) -> bool {
    let Some(index) = app.db.modeler.find_model(path) else {
        return false;
    };
    let Some(tab) = tab_mut(&mut app.db, index) else {
        return false;
    };
    let mut router = Router::default();
    router.actions(
        tab,
        [super::update::Action::Import(Box::new(model), conflict)],
    );
    true
}

/// The table dialog applied its changes to a model.
pub(crate) fn table_edited(
    db: &mut DatabaseState,
    path: &Path,
    id: Option<u32>,
    table: phpide_schema::Table,
    renames: Vec<(String, String)>,
) {
    let Some(index) = db.modeler.find_model(path) else {
        return;
    };
    if let Some(tab) = tab_mut(db, index) {
        let mut router = Router::default();
        router.event(
            tab,
            Event::TableEdited {
                id,
                table: Box::new(table),
                renames,
            },
        );
    }
}

/// A model file was renamed in the tool window.
pub(crate) fn moved(app: &mut PhpIdeApp, from: &Path, to: &Path) {
    if let Some(index) = app.db.modeler.find_model(from) {
        if let Some(tab) = tab_mut(&mut app.db, index) {
            tab.path = to.to_path_buf();
            tab.title = to
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            tab.disk = modified(to);
        }
    }
}

/// Closing modeler tab `index`: a model with unsaved changes asks first.
pub(crate) fn request_close(app: &mut PhpIdeApp, index: usize) {
    if app
        .db
        .modeler
        .tabs
        .get(index)
        .is_some_and(ModelerTab::dirty)
    {
        app.models.confirm_close = Some(index);
    } else {
        app.db.modeler.close(index);
    }
}

/// Save / Don't Save / Cancel for a model with unsaved changes.
pub(crate) fn close_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(index) = app.models.confirm_close else {
        return;
    };
    let Some(title) = app
        .db
        .modeler
        .tabs
        .get(index)
        .map(|t| t.title().to_string())
    else {
        app.models.confirm_close = None;
        return;
    };
    let response = Confirm::new("model-close", "Unsaved Changes")
        .message(format!("Save the changes to {title}?"))
        .detail("Without saving, they are lost.")
        .kind(ConfirmKind::Warning)
        .button("Save", ButtonKind::Primary)
        .button("Cancel", ButtonKind::Secondary)
        .button_left("Don't Save", ButtonKind::Ghost)
        .show(ctx);
    match response.chosen {
        Some(0) => {
            let mut router = Router::default();
            if let Some(tab) = tab_mut(&mut app.db, index) {
                router.actions(tab, [super::update::Action::Save]);
            }
            run_effects(app, ctx, index, router.take());
            if !app
                .db
                .modeler
                .tabs
                .get(index)
                .is_some_and(ModelerTab::dirty)
            {
                app.db.modeler.close(index);
            }
            app.models.confirm_close = None;
        }
        Some(2) => {
            app.db.modeler.close(index);
            app.models.confirm_close = None;
        }
        Some(_) => app.models.confirm_close = None,
        None if response.dismissed => app.models.confirm_close = None,
        None => {}
    }
}
