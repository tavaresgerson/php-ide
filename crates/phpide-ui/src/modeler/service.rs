//! The services of the table dialog: opening it from the explorer, running
//! its effects (the script on the data source's worker, the console, the
//! schema refresh) and routing the worker's answer back into `update`.

use eframe::egui;
use phpide_db::DriverKind;
use phpide_schema::catalog::table_from_catalog;
use phpide_schema::Dialect;

use super::mvu::Router;
use super::script_runner::ScriptFailure;
use super::table_dialog::{view, Effect, Event, TableDialog};
use crate::database::{DatabaseState, Link};
use crate::PhpIdeApp;

/// The modeler's dialect for a data source (D24), MariaDB told apart from
/// MySQL by the server's version text.
pub(crate) fn dialect_of(driver: DriverKind, version: Option<&str>) -> Option<Dialect> {
    match driver {
        DriverKind::Sqlite => Some(Dialect::Sqlite),
        DriverKind::PostgreSql => Some(Dialect::PostgreSql),
        DriverKind::MySql if version.is_some_and(|v| v.contains("MariaDB")) => {
            Some(Dialect::MariaDb)
        }
        DriverKind::MySql => Some(Dialect::MySql),
        _ => None,
    }
}

/// The dialect of data source `id`, or why the modeler cannot work on it.
pub(crate) fn dialect(db: &DatabaseState, id: &str) -> Result<Dialect, String> {
    let source = db.source(id).ok_or("No such data source")?;
    let version = match db.link(id) {
        Some(Link::Connected(version)) => Some(version.as_str()),
        _ => None,
    };
    dialect_of(source.driver, version)
        .ok_or_else(|| format!("The modeler does not support {} yet", source.driver.label()))
}

/// The base tables of `schema` as the explorer has them.
fn table_names(db: &DatabaseState, id: &str, schema: &str) -> Vec<String> {
    db.catalogs
        .get(id)
        .and_then(|catalog| catalog.schemas.get(schema))
        .map(|read| {
            read.tables
                .iter()
                .filter(|table| table.kind == phpide_db::introspect::TableKind::Table)
                .map(|table| table.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// New › Table… in `schema`.
pub(crate) fn open_new(db: &mut DatabaseState, id: &str, schema: &str) {
    match dialect(db, id) {
        Ok(dialect) => {
            let mut dialog =
                TableDialog::new_table(id, schema, dialect, table_names(db, id, schema));
            dialog.read_only = db.source(id).is_some_and(|s| s.read_only);
            db.table_dialog = Some(dialog);
        }
        Err(message) => db.status = message,
    }
}

/// Modify Table… (Ctrl+F6) of `table`, from the explorer's catalog.
pub(crate) fn open_modify(db: &mut DatabaseState, id: &str, schema: &str, table: &str) {
    let dialect = match dialect(db, id) {
        Ok(dialect) => dialect,
        Err(message) => {
            db.status = message;
            return;
        }
    };
    let read = db
        .catalogs
        .get(id)
        .and_then(|catalog| catalog.schemas.get(schema))
        .and_then(|read| read.table(table).cloned());
    let Some(read) = read else {
        db.status = format!("{schema}.{table} is not loaded yet");
        return;
    };
    let model = table_from_catalog(dialect, schema, &read);
    let mut dialog = TableDialog::modify(id, schema, dialect, model, table_names(db, id, schema));
    dialog.read_only = db.source(id).is_some_and(|s| s.read_only);
    db.table_dialog = Some(dialog);
}

/// Draws the dialog and runs what its actions asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.db.table_dialog.take() else {
        return;
    };
    let actions = view::show(&dialog, ctx);
    let mut router = Router::default();
    router.actions(&mut dialog, actions);
    app.db.table_dialog = Some(dialog);
    run_effects(&mut app.db, router.take());
}

/// The worker ran a modeler script: the table dialog's, a
/// synchronization's or a comparison's.
pub(crate) fn on_executed(db: &mut DatabaseState, result: Result<(), ScriptFailure>) {
    let dialog_waits = db
        .table_dialog
        .as_ref()
        .is_some_and(|dialog| dialog.phase == super::table_dialog::state::Phase::Running);
    if !dialog_waits && super::model_editor::sync::service::on_executed(db, result.clone()) {
        return;
    }
    if !dialog_waits && super::compare::service::on_executed(db, result.clone()) {
        return;
    }
    let Some(mut dialog) = db.table_dialog.take() else {
        return;
    };
    let mut router = Router::default();
    router.event(&mut dialog, Event::Executed(result));
    db.table_dialog = Some(dialog);
    run_effects(db, router.take());
}

fn run_effects(db: &mut DatabaseState, effects: Vec<Effect>) {
    for effect in effects {
        match effect {
            Effect::Run {
                source,
                schema,
                script,
            } => db.run_script(&source, &schema, script),
            Effect::OpenConsole {
                source,
                schema,
                text,
            } => {
                let name = db
                    .table_dialog
                    .as_ref()
                    .map(|d| d.table.name.clone())
                    .unwrap_or_default();
                db.open_sql_text(&source, &schema, &format!("{name}.modify"), &text);
            }
            Effect::Refresh { source, schema } => db.load_schema(&source, &schema),
            Effect::ApplyToModel {
                path,
                id,
                table,
                renames,
            } => super::model_editor::service::table_edited(db, &path, id, table, renames),
            Effect::Close => {
                if let Some(dialog) = db.table_dialog.take() {
                    if dialog.model.is_none() {
                        db.status = format!("{} written to {}", dialog.table.name, dialog.schema);
                    }
                }
            }
        }
    }
}

/// Whether a modeler tab is the view in front of the editor.
pub(crate) fn tab_shown(app: &PhpIdeApp) -> bool {
    app.db.modeler.active.is_some()
        && app.db.tabs.active.is_none()
        && app.diffs.active.is_none()
        && app.http.tabs.active.is_none()
}

/// Draws the active modeler tab.
pub(crate) fn show_tab(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(index) = app
        .db
        .modeler
        .active
        .filter(|index| *index < app.db.modeler.tabs.len())
    else {
        return;
    };
    match &app.db.modeler.tabs[index] {
        crate::modeler::tabs::ModelerTab::Compare(_) => {
            super::compare::service::show(app, ui, index)
        }
        crate::modeler::tabs::ModelerTab::Model(_) => {
            super::model_editor::service::show(app, ui, index)
        }
    }
}
