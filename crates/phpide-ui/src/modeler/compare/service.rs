//! The services of a schema comparison: opening it from the explorer,
//! reading each side (a schema through the explorer's catalog, or a DDL
//! file), and running the migration on the target's worker (D23).

use eframe::egui;
use phpide_schema::catalog::tables_from_schema;
use phpide_schema::Dialect;

use super::state::{CompareTab, Side, SideSpec};
use super::update::{Effect, Event};
use super::view::{self, Choices};
use crate::database::DatabaseState;
use crate::modeler::mvu::Router;
use crate::modeler::script_runner::ScriptFailure;
use crate::modeler::tabs::ModelerTab;
use crate::PhpIdeApp;

/// Compare With… on a schema: it is the source; the target starts as
/// another schema of the same data source.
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
    let other = schemas_of(&app.db, id)
        .into_iter()
        .find(|other| other != schema)
        .unwrap_or_else(|| schema.to_string());
    let source = Side::new(
        SideSpec::Database {
            source: id.into(),
            schema: schema.into(),
        },
        format!("{schema} in {name}"),
    );
    let target = Side::new(
        SideSpec::Database {
            source: id.into(),
            schema: other.clone(),
        },
        format!("{other} in {name}"),
    );
    let mut tab = CompareTab::new(source, target, dialect);
    tab.title = format!("Compare {schema}");
    app.diffs.active = None;
    app.db.tabs.active = None;
    app.http.tabs.active = None;
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    app.db
        .modeler
        .push(ModelerTab::Compare(Box::new(tab)), active_buffer);
}

/// The user schemas of a data source, as the explorer listed them.
fn schemas_of(db: &DatabaseState, id: &str) -> Vec<String> {
    db.catalogs
        .get(id)
        .and_then(|catalog| catalog.list.as_ref())
        .map(|list| {
            list.schemas
                .iter()
                .filter(|s| !s.system)
                .map(|s| s.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn compare_mut(app: &mut PhpIdeApp, index: usize) -> Option<&mut CompareTab> {
    app.db
        .modeler
        .tabs
        .get_mut(index)
        .and_then(ModelerTab::compare_mut)
}

/// Draws the comparison of tab `index` and runs what it asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui, index: usize) {
    read_sides(app, index);
    let choices = choices(app, index);
    let Some(tab) = compare_mut(app, index) else {
        return;
    };
    let actions = view::show(tab, &choices, ui);
    if actions.is_empty() {
        return;
    }
    let mut router = Router::default();
    router.actions(tab, actions);
    run_effects(&mut app.db, index, router.take());
}

fn choices(app: &mut PhpIdeApp, index: usize) -> Choices {
    let db = &app.db;
    let sources = db
        .store
        .list
        .iter()
        .filter_map(|source| {
            let dialect = crate::modeler::service::dialect(db, &source.id).ok()?;
            Some((source.id.clone(), source.name.clone(), dialect))
        })
        .collect();
    let side_schemas = |spec: &SideSpec| match spec {
        SideSpec::Database { source, .. } => schemas_of(db, source),
        SideSpec::File { .. } | SideSpec::Model { .. } => Vec::new(),
    };
    let tab = db.modeler.tabs.get(index);
    let (source_schemas, target_schemas) = match tab {
        Some(ModelerTab::Compare(tab)) => (
            side_schemas(&tab.source.spec),
            side_schemas(&tab.target.spec),
        ),
        _ => (Vec::new(), Vec::new()),
    };
    let models = app
        .models
        .files
        .iter()
        .map(|file| {
            let shown = file
                .path
                .strip_prefix(&app.models.root)
                .unwrap_or(&file.path);
            (file.path.display().to_string(), shown.display().to_string())
        })
        .collect();
    Choices {
        sources,
        source_schemas,
        target_schemas,
        models,
    }
}

/// Reads what each side needs: connects, lists, loads the schema, or
/// reads the file; the tables go to `update` when they change.
fn read_sides(app: &mut PhpIdeApp, index: usize) {
    let Some(ModelerTab::Compare(tab)) = app.db.modeler.tabs.get(index) else {
        return;
    };
    let target_dialect = tab.target_dialect;
    let target_schema = match &tab.target.spec {
        SideSpec::Database { schema, .. } => schema.clone(),
        _ => String::new(),
    };
    let target = (target_dialect, target_schema.as_str());
    let wants = [
        (true, Want::of(&tab.source)),
        (false, Want::of(&tab.target)),
    ];
    let mut events = Vec::new();
    for (is_source, want) in wants {
        if let Some((result, revision)) = side_tables(&mut app.db, &want, target) {
            events.push(if is_source {
                Event::SourceTables(result, revision)
            } else {
                Event::TargetTables(result, revision)
            });
        }
    }
    if let Some(tab) = compare_mut(app, index) {
        let mut router = Router::default();
        for event in events {
            router.event(tab, event);
        }
    }
}

/// What a side has, without its tables.
struct Want {
    spec: SideSpec,
    revision: Option<u64>,
    has_tables: bool,
    has_error: bool,
}

impl Want {
    fn of(side: &Side) -> Self {
        Want {
            spec: side.spec.clone(),
            revision: side.revision,
            has_tables: side.tables.is_some(),
            has_error: side.error.is_some(),
        }
    }
}

type Tables = Result<Vec<phpide_schema::Table>, String>;

/// New tables for a side, if there are any to give.
fn side_tables(
    db: &mut DatabaseState,
    side: &Want,
    (target_dialect, target_schema): (Dialect, &str),
) -> Option<(Tables, Option<u64>)> {
    match &side.spec {
        SideSpec::Model { path } => {
            if path.is_empty() || side.has_tables || side.has_error {
                return None;
            }
            Some((model_tables(path, target_dialect, target_schema), None))
        }
        SideSpec::File { path } => {
            if path.trim().is_empty() || side.has_tables || side.has_error {
                return None;
            }
            let read = std::fs::read_to_string(path.trim())
                .map_err(|error| format!("Could not read the file: {error}"));
            let result =
                read.map(|text| phpide_schema::ddl_file::parse(&text, target_dialect).tables);
            Some((result, None))
        }
        SideSpec::Database { source, schema } => {
            if schema.is_empty() {
                return None;
            }
            if !db.is_connected(source) {
                if db.link(source).is_none() {
                    db.connect(source);
                }
                return None;
            }
            let dialect = crate::modeler::service::dialect(db, source).ok()?;
            let catalog = db.catalogs.get(source);
            let Some(read) = catalog.and_then(|c| c.schemas.get(schema)) else {
                if let Some(error) = catalog.and_then(|c| c.failed.get(schema)) {
                    return (!side.has_error).then(|| (Err(error.clone()), None));
                }
                if catalog.is_none_or(|c| !c.loading.contains(schema)) {
                    db.load_schema(source, schema);
                }
                return None;
            };
            let revision = catalog.map(|c| c.revision);
            (side.revision != revision || !side.has_tables)
                .then(|| (Ok(tables_from_schema(dialect, read)), revision))
        }
    }
}

/// A model's tables as the target's database would create them in its
/// schema.
fn model_tables(path: &str, dialect: Dialect, schema: &str) -> Tables {
    use phpide_schema::dbmodel::forward::{plan, Placement};
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("Could not read the model: {e}"))?;
    let doc =
        phpide_schema::dbml::parse(&text).map_err(|e| format!("The model does not read at {e}"))?;
    let placement = if schema.is_empty() {
        Placement::OwnSchemas
    } else {
        Placement::Schema(schema)
    };
    let (planned, _) = plan(&doc.model, dialect, placement);
    Ok(planned.into_iter().map(|p| p.table).collect())
}

fn run_effects(db: &mut DatabaseState, index: usize, effects: Vec<Effect>) {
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
            } => db.open_sql_text(&source, &schema, "migration", &text),
            Effect::RefreshTarget | Effect::ReloadSides => {
                let Some(ModelerTab::Compare(tab)) = db.modeler.tabs.get_mut(index) else {
                    continue;
                };
                let mut sides = vec![&mut tab.target];
                if matches!(effect, Effect::ReloadSides) {
                    sides.push(&mut tab.source);
                }
                let mut reload = Vec::new();
                for side in sides {
                    match &side.spec {
                        SideSpec::Database { source, schema } => {
                            reload.push((source.clone(), schema.clone()))
                        }
                        SideSpec::File { .. } | SideSpec::Model { .. } => {
                            side.tables = None;
                            side.error = None;
                        }
                    }
                }
                for (source, schema) in reload {
                    db.load_schema(&source, &schema);
                }
            }
        }
    }
}

/// The worker ran a comparison's script: the one waiting for it.
pub(crate) fn on_executed(db: &mut DatabaseState, result: Result<(), ScriptFailure>) -> bool {
    let waiting = db.modeler.tabs.iter().position(
        |tab| matches!(tab, ModelerTab::Compare(tab) if tab.phase == super::state::Phase::Running),
    );
    let Some(index) = waiting else {
        return false;
    };
    let mut router: Router<CompareTab> = Router::default();
    if let Some(ModelerTab::Compare(tab)) = db.modeler.tabs.get_mut(index) {
        router.event(tab, Event::Executed(result));
    }
    run_effects(db, index, router.take());
    true
}
