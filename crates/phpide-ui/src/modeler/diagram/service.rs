//! The services of the diagram tabs: opening one from the explorer, the
//! tables from the explorer's catalog, saving the file (D22), exporting
//! (D25) and the table dialog for New Table, Modify Table and Link Tables.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_schema::catalog::tables_from_schema;
use phpide_schema::diagram::svg::{export as svg_export, SvgStyle};
use phpide_schema::diagram::{DiagramFile, Point};

use super::canvas::{self, Colors, Frame};
use super::state::DiagramTab;
use super::update::{Effect, Event, ExportKind};
use super::view;
use crate::modeler::mvu::Router;
use crate::modeler::table_dialog::{
    update::Action as DialogAction, update::ForeignKeyEdit, TableDialog,
};
use crate::modeler::tabs::ModelerTab;
use crate::PhpIdeApp;

/// `name` as a file name part.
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

/// Diagram… on a schema in the explorer (26.1).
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
    let path = app.db.root().join(".phpide/diagrams").join(format!(
        "{}.{}.json",
        slug(&name),
        slug(schema)
    ));
    let file = read_file(&path)
        .filter(|file| file.schema == schema)
        .unwrap_or_else(|| DiagramFile::new(id, schema));
    let title = format!("{schema} diagram");
    let tab = DiagramTab::new(id, schema, dialect, title, file, path);
    let loaded = app
        .db
        .catalogs
        .get(id)
        .is_some_and(|catalog| catalog.schemas.contains_key(schema));
    if !loaded {
        app.db.load_schema(id, schema);
    }
    app.diffs.active = None;
    app.db.tabs.active = None;
    app.http.tabs.active = None;
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    match app.db.modeler.find_diagram(id, schema) {
        Some(index) => app.db.modeler.focus(index, active_buffer),
        None => {
            app.db
                .modeler
                .push(ModelerTab::Diagram(Box::new(tab)), active_buffer);
        }
    }
}

fn diagram(app: &PhpIdeApp, index: usize) -> Option<&DiagramTab> {
    app.db.modeler.tabs.get(index).and_then(ModelerTab::diagram)
}

fn diagram_mut(app: &mut PhpIdeApp, index: usize) -> Option<&mut DiagramTab> {
    app.db
        .modeler
        .tabs
        .get_mut(index)
        .and_then(ModelerTab::diagram_mut)
}

fn read_file(path: &Path) -> Option<DiagramFile> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Draws the diagram of tab `index` and runs what it asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui, index: usize) {
    sync_tables(app, index);
    let Some(tab) = diagram(app, index) else {
        return;
    };
    let actions = view::show(tab, ui);
    if actions.is_empty() {
        return;
    }
    let mut router = Router::default();
    if let Some(tab) = diagram_mut(app, index) {
        router.actions(tab, actions);
    }
    let effects = router.take();
    run_effects(app, ui.ctx(), index, effects);
}

/// The tables of the diagram, when the explorer read the schema.
fn sync_tables(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = diagram(app, index) else {
        return;
    };
    let Some(catalog) = app.db.catalogs.get(&tab.source) else {
        return;
    };
    let Some(schema) = catalog.schemas.get(&tab.schema) else {
        return;
    };
    if tab.revision == Some(catalog.revision) {
        return;
    }
    let tables = tables_from_schema(tab.dialect, schema);
    let revision = catalog.revision;
    let mut router = Router::default();
    let Some(tab) = diagram_mut(app, index) else {
        return;
    };
    router.event(tab, Event::Tables { tables, revision });
    // Reading the schema only ever asks to save the positions.
    if router.take().contains(&Effect::Save) {
        save(tab);
    }
}

fn run_effects(app: &mut PhpIdeApp, ctx: &egui::Context, index: usize, effects: Vec<Effect>) {
    for effect in effects {
        let Some(tab) = diagram(app, index) else {
            return;
        };
        let (source, schema) = (tab.source.clone(), tab.schema.clone());
        match effect {
            Effect::Save => save(tab),
            Effect::Reload => app.db.load_schema(&source, &schema),
            Effect::ModifyTable(name) => {
                crate::modeler::service::open_modify(&mut app.db, &source, &schema, &name)
            }
            Effect::NewTable => crate::modeler::service::open_new(&mut app.db, &source, &schema),
            Effect::OpenData(name) => {
                let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
                app.db.open_data(&source, &schema, &name, active_buffer);
            }
            Effect::Link { child, parent } => link(app, index, &child, &parent),
            Effect::Export(kind) => {
                let Some(tab) = diagram(app, index) else {
                    return;
                };
                let result = export(tab, ctx, kind);
                let mut router = Router::default();
                if let Some(tab) = diagram_mut(app, index) {
                    router.event(tab, Event::Exported(result));
                }
            }
        }
    }
}

/// Writes `.phpide/diagrams/<name>.json`.
fn save(tab: &DiagramTab) {
    let Ok(text) = serde_json::to_string_pretty(&tab.file) else {
        return;
    };
    if let Some(dir) = tab.path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = phpide_core::fsutil::write_atomic(&tab.path, format!("{text}\n").as_bytes());
}

/// Link Tables (26.4): Modify Table… of the referencing table with the new
/// foreign key filled in from what the names suggest.
fn link(app: &mut PhpIdeApp, index: usize, child: &str, parent: &str) {
    let Some(tab) = diagram(app, index) else {
        return;
    };
    let (source, schema) = (tab.source.clone(), tab.schema.clone());
    let parent_key: Vec<String> = tab
        .table(parent)
        .and_then(|table| table.primary_key.as_ref().map(|key| key.columns.clone()))
        .unwrap_or_default();
    let guess = tab.table(child).and_then(|table| {
        let singular = parent.strip_suffix('s').unwrap_or(parent);
        [format!("{parent}_id"), format!("{singular}_id")]
            .into_iter()
            .find(|name| table.column(name).is_some())
    });
    crate::modeler::service::open_modify(&mut app.db, &source, &schema, child);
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

/// The export's file, next to the diagram's.
fn export_path(tab: &DiagramTab, extension: &str) -> PathBuf {
    tab.path.with_extension(extension)
}

fn export(tab: &DiagramTab, ctx: &egui::Context, kind: ExportKind) -> Result<PathBuf, String> {
    let theme = crate::design::current(ctx);
    match kind {
        ExportKind::Svg => {
            let path = export_path(tab, "svg");
            let svg = svg_export(
                &tab.tables,
                &tab.file.positions,
                tab.file.detail,
                &tab.metrics,
                &svg_style(&Colors::of(&theme)),
            );
            std::fs::write(&path, svg).map_err(|error| error.to_string())?;
            Ok(path)
        }
        ExportKind::Png => {
            let path = export_path(tab, "png");
            png(tab, (*theme).clone())?.save_png(&path)?;
            Ok(path)
        }
    }
}

/// The whole diagram at 100% (smaller when it would pass 6000 pixels),
/// rendered by the snapshot renderer in a context of its own.
fn png(
    tab: &DiagramTab,
    theme: crate::design::Theme,
) -> Result<crate::design::snapshot::Image, String> {
    let bounds = tab.bounds().ok_or("The diagram has no tables")?;
    let margin = 40.0;
    let zoom = (6000.0 / (bounds.width().max(bounds.height()) + margin * 2.0)).min(1.0);
    let mut shot = tab.clone();
    shot.zoom = zoom;
    shot.pan = Point::new(bounds.min.x - margin, bounds.min.y - margin);
    shot.selected = None;
    let size = egui::vec2(
        (bounds.width() + margin * 2.0) * zoom,
        (bounds.height() + margin * 2.0) * zoom,
    );
    let ctx = egui::Context::default();
    let colors = Colors::of(&theme);
    crate::design::install(&ctx, theme);
    let image = crate::design::snapshot::render(&ctx, size, 2, |ui| {
        let clip = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let frame = Frame {
            tab: &shot,
            origin: egui::Pos2::ZERO,
            clip,
            focus: None,
            colors,
            grid: false,
        };
        canvas::paint(ui.painter(), &frame);
    });
    Ok(image)
}

fn svg_style(colors: &Colors) -> SvgStyle {
    let hex = |c: egui::Color32| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
    SvgStyle {
        background: hex(colors.background),
        card: hex(colors.card),
        header: hex(colors.header),
        border: hex(colors.border),
        text: hex(colors.text),
        muted: hex(colors.muted),
        line: hex(colors.line),
        primary_key: hex(colors.primary_key),
        foreign_key: hex(colors.foreign_key),
    }
}
