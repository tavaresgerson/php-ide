//! The services of the synchronization dialog: the data sources and their
//! schemas from the explorer, reading the schema again, the model's side
//! as one step of its tab, and the database's side on the data source's
//! worker (D23).

use std::path::Path;
use std::time::Duration;

use eframe::egui;
use phpide_schema::catalog::tables_from_schema;
use phpide_schema::dbmodel::sync::Direction;

use super::{view, Act, Phase, SyncDialog, Target};
use crate::database::{DatabaseState, Link};
use crate::modeler::model_editor::clipboard::FromDatabase;
use crate::modeler::model_editor::update::Action;
use crate::modeler::mvu::Router;
use crate::modeler::script_runner::ScriptFailure;
use crate::modeler::tabs::ModelerTab;
use crate::PhpIdeApp;

/// What the pickers offer, read from the explorer each frame.
#[derive(Debug, Clone, Default)]
pub(crate) struct Choices {
    /// Data sources the modeler supports: id and name.
    pub(crate) sources: Vec<(String, String)>,
    /// The user schemas of the picked data source, once listed.
    pub(crate) schemas: Vec<String>,
    /// The schema picked, or the data source's default one.
    pub(crate) schema: Option<String>,
    /// Why the picked data source is not connected.
    pub(crate) error: Option<String>,
}

/// Create in Database… (`creating`) or Synchronize… of model `path`; the
/// first connected data source is picked.
pub(crate) fn open(db: &mut DatabaseState, path: &Path, creating: bool) {
    let mut dialog = SyncDialog::new(path.to_path_buf(), creating);
    let sources = sources(db);
    dialog.source = sources
        .iter()
        .position(|(id, _)| db.is_connected(id))
        .unwrap_or(0);
    db.modeler.sync = Some(dialog);
}

fn sources(db: &DatabaseState) -> Vec<(String, String)> {
    db.store
        .list
        .iter()
        .filter(|s| crate::modeler::service::dialect(db, &s.id).is_ok())
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect()
}

/// The data sources, and the schemas of the picked one (connecting to it
/// when it is not).
fn choices(db: &mut DatabaseState, dialog: &SyncDialog) -> Choices {
    let mut choices = Choices {
        sources: sources(db),
        ..Choices::default()
    };
    let Some((id, _)) = choices.sources.get(dialog.source).cloned() else {
        return choices;
    };
    match db.link(&id) {
        None => db.connect(&id),
        Some(Link::Failed(error)) => choices.error = Some(error.clone()),
        _ => {}
    }
    if let Some(list) = db.catalogs.get(&id).and_then(|c| c.list.as_ref()) {
        choices.schemas = list
            .schemas
            .iter()
            .filter(|s| !s.system)
            .map(|s| s.name.clone())
            .collect();
        let current = list.current.clone();
        choices.schema = dialog
            .schema
            .clone()
            .or(current)
            .filter(|s| choices.schemas.contains(s))
            .or_else(|| choices.schemas.first().cloned());
    }
    choices
}

/// Draws the dialog and runs what it asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.db.modeler.sync.take() else {
        return;
    };
    let choices = choices(&mut app.db, &dialog);
    if dialog.phase == Phase::Reading {
        read(&app.db, &mut dialog);
    }
    if matches!(dialog.phase, Phase::Reading | Phase::Running) {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    for act in view::show(&dialog, &choices, ctx) {
        let Some(act) = dialog.act(act) else {
            continue;
        };
        match act {
            Act::Compare => compare(&mut app.db, &mut dialog, &choices),
            Act::Apply => apply(&mut app.db, &mut dialog),
            Act::Console => {
                if let Some(target) = &dialog.target {
                    let text = dialog.script().text();
                    app.db
                        .open_sql_text(&target.source, &target.schema, "synchronize", &text);
                }
                return;
            }
            Act::Close => return,
            _ => {}
        }
    }
    app.db.modeler.sync = Some(dialog);
}

/// Compare: the picked schema is read again.
fn compare(db: &mut DatabaseState, dialog: &mut SyncDialog, choices: &Choices) {
    let (Some((id, _)), Some(schema)) = (choices.sources.get(dialog.source), &choices.schema)
    else {
        return;
    };
    let dialect = match crate::modeler::service::dialect(db, id) {
        Ok(dialect) => dialect,
        Err(error) => {
            dialog.phase = Phase::Done(Err(error));
            return;
        }
    };
    dialog.target = Some(Target {
        source: id.clone(),
        schema: schema.clone(),
        dialect,
        read_only: db.source(id).is_some_and(|s| s.read_only),
    });
    db.load_schema(id, schema);
    dialog.phase = Phase::Reading;
}

/// The schema, once read, beside the model of the open tab.
fn read(db: &DatabaseState, dialog: &mut SyncDialog) {
    let Some(target) = dialog.target.clone() else {
        return;
    };
    if let Some(Link::Failed(error)) = db.link(&target.source) {
        dialog.phase = Phase::Done(Err(error.clone()));
        return;
    }
    let catalog = db.catalogs.get(&target.source);
    if catalog.is_none_or(|c| c.loading.contains(&target.schema)) {
        return;
    }
    if let Some(error) = catalog.and_then(|c| c.failed.get(&target.schema)) {
        dialog.phase = Phase::Done(Err(format!("{} does not read: {error}", target.schema)));
        return;
    }
    let Some(read) = catalog.and_then(|c| c.schemas.get(&target.schema)) else {
        return;
    };
    let tab = db
        .modeler
        .find_model(&dialog.path)
        .and_then(|index| db.modeler.tabs.get(index))
        .and_then(ModelerTab::model);
    match tab {
        Some(tab) => dialog.compared(tab.model(), &tables_from_schema(target.dialect, read)),
        None => dialog.phase = Phase::Done(Err("The model is not open any more.".into())),
    }
}

/// Apply: the model's side as one step of its tab, then the database's
/// script on the worker.
fn apply(db: &mut DatabaseState, dialog: &mut SyncDialog) {
    let Some(target) = dialog.target.clone() else {
        return;
    };
    if dialog.blocked().is_some() {
        return;
    }
    let (to_database, to_model) = (
        dialog.going(Direction::Database),
        dialog.going(Direction::Model),
    );
    if to_model > 0 {
        let tab = db
            .modeler
            .find_model(&dialog.path)
            .and_then(|index| db.modeler.tabs.get_mut(index))
            .and_then(ModelerTab::model_mut);
        let Some(tab) = tab else {
            dialog.phase = Phase::Done(Err("The model is not open any more.".into()));
            return;
        };
        let sync = FromDatabase {
            schema: target.schema.clone(),
            tables: dialog.tables.clone(),
            choices: dialog.choices.clone(),
        };
        let mut router = Router::default();
        router.actions(tab, [Action::FromDatabase(Box::new(sync))]);
    }
    dialog.outcome = outcome(to_database, to_model, &target.schema);
    let script = dialog.script();
    if script.is_empty() {
        dialog.phase = Phase::Done(Ok(dialog.outcome.clone()));
        return;
    }
    db.run_script(&target.source, &target.schema, script);
    dialog.phase = Phase::Running;
}

fn outcome(to_database: usize, to_model: usize, schema: &str) -> String {
    let tables = |n: usize| format!("{n} {}", if n == 1 { "table" } else { "tables" });
    match (to_database, to_model) {
        (0, m) => format!("{} of the model updated from {schema}.", tables(m)),
        (d, 0) => format!("{} changed in {schema}.", tables(d)),
        (d, m) => format!(
            "{} changed in {schema}; {} of the model updated.",
            tables(d),
            tables(m)
        ),
    }
}

/// The worker ran the dialog's script; false when it was not waiting.
pub(crate) fn on_executed(db: &mut DatabaseState, result: Result<(), ScriptFailure>) -> bool {
    let Some(dialog) = db
        .modeler
        .sync
        .as_mut()
        .filter(|d| d.phase == Phase::Running)
    else {
        return false;
    };
    dialog.phase = Phase::Done(match result {
        Ok(()) => Ok(dialog.outcome.clone()),
        Err(failure) => Err(format!(
            "Statement {} failed: {}",
            failure.statement + 1,
            failure.message
        )),
    });
    if let Some(target) = dialog.target.clone() {
        db.load_schema(&target.source, &target.schema);
    }
    true
}
