//! The Modeler tool window (38.1, D37): the project's `.dbml` models found
//! by a background scan (the home folder's without a project), by folder,
//! with their database and size; New Model…, Import SQL…, Refresh, and a
//! context menu to open, rename, duplicate, reveal or delete a model.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui;
use phpide_icons::IconId;

use super::new_model::{NewModel, Start};
use crate::design::components::{
    menu_item, menu_separator, menu_submenu, Button, ButtonKind, Confirm, ConfirmKind, Dialog,
    EmptyState, IconButton, Spinner, TextInput, TreeRow,
};
use crate::design::tokens::space;
use crate::PhpIdeApp;

/// Folders the scan does not enter.
const SKIP: [&str; 8] = [
    ".git",
    "node_modules",
    "vendor",
    "target",
    ".idea",
    ".phpide",
    "dist",
    "build",
];
const MAX_DEPTH: usize = 8;

/// A model file found in the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelFile {
    pub(crate) path: PathBuf,
    /// The folder, relative to the root ("" at the root).
    pub(crate) folder: String,
    pub(crate) name: String,
    pub(crate) database: String,
    pub(crate) tables: usize,
}

/// The Modeler tool window's state, beside the HTTP Client's.
#[derive(Default)]
pub(crate) struct ModelsState {
    pub(crate) root: PathBuf,
    pub(crate) files: Vec<ModelFile>,
    scan: Option<mpsc::Receiver<Vec<ModelFile>>>,
    pub(crate) scanned: bool,
    pub(crate) selected: Option<PathBuf>,
    pub(crate) new_model: Option<NewModel>,
    rename: Option<(PathBuf, String)>,
    confirm_delete: Option<PathBuf>,
    /// A model tab with unsaved changes asked to close.
    pub(crate) confirm_close: Option<usize>,
    pub(crate) status: String,
    /// The editors of the DBML panels (view state, 39.1).
    pub(crate) texts: super::view::text_panel::TextEditors,
}

impl ModelsState {
    pub(crate) fn new(root: &Path) -> Self {
        ModelsState {
            root: root.to_path_buf(),
            ..ModelsState::default()
        }
    }

    /// Scans the root again, in the background.
    pub(crate) fn rescan(&mut self) {
        let (tx, rx) = mpsc::channel();
        let root = self.root.clone();
        std::thread::spawn(move || {
            let mut found = Vec::new();
            walk(&root, &root, 0, &mut found);
            found.sort_by(|a, b| (&a.folder, &a.name).cmp(&(&b.folder, &b.name)));
            let _ = tx.send(found);
        });
        self.scan = Some(rx);
    }

    /// Takes the scan's result when it is ready; true while scanning.
    pub(crate) fn poll(&mut self) -> bool {
        if !self.scanned && self.scan.is_none() {
            self.rescan();
        }
        let Some(rx) = &self.scan else {
            return false;
        };
        match rx.try_recv() {
            Ok(files) => {
                self.files = files;
                self.scan = None;
                self.scanned = true;
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scan = None;
                self.scanned = true;
                false
            }
        }
    }
}

fn walk(root: &Path, dir: &Path, depth: usize, found: &mut Vec<ModelFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_DEPTH && !SKIP.contains(&name.as_str()) {
                walk(root, &path, depth + 1, found);
            }
        } else if name.ends_with(".dbml") {
            found.push(summary(root, &path, &name));
        }
    }
}

/// What the list shows of a model: its database and how many tables, read
/// quickly from the text.
pub(crate) fn summary(root: &Path, path: &Path, name: &str) -> ModelFile {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let tables = text
        .lines()
        .filter(|line| {
            let line = line.trim_start().to_ascii_lowercase();
            line.starts_with("table ") && !line.starts_with("tablepartial")
        })
        .count();
    let database = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("database_type:"))
        .map(|value| value.trim().trim_matches(['\'', '"']).to_string())
        .unwrap_or_else(|| "PostgreSQL".into());
    let folder = path
        .parent()
        .and_then(|p| p.strip_prefix(root).ok())
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    ModelFile {
        path: path.to_path_buf(),
        folder,
        name: name.to_string(),
        database,
        tables,
    }
}

/// The tool window.
pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let scanning = app.models.poll();
    if scanning {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    ui.horizontal(|ui| {
        ui.add_space(space::S3);
        if IconButton::new(IconId::Plus, "New Model…")
            .show(ui)
            .clicked()
        {
            app.models.new_model = Some(NewModel::new(&app.models.root, Start::Empty));
        }
        if IconButton::new(IconId::Import, "Import SQL…")
            .show(ui)
            .clicked()
        {
            app.models.new_model = Some(NewModel::new(&app.models.root, Start::SqlFile));
        }
        if IconButton::new(IconId::Refresh, "Refresh")
            .show(ui)
            .clicked()
        {
            app.models.rescan();
        }
    });
    ui.add_space(space::S2);
    if app.models.files.is_empty() {
        if scanning {
            ui.add_space(space::S6);
            ui.vertical_centered(|ui| Spinner::show(ui, 18.0));
            return;
        }
        empty(app, ui);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("models-list")
        .auto_shrink([false, false])
        .show(ui, |ui| list(app, ui));
    if !app.models.status.is_empty() {
        let p = crate::design::current(ui.ctx()).palette;
        ui.label(
            egui::RichText::new(&app.models.status)
                .size(12.0)
                .color(p.text_secondary),
        );
    }
}

fn empty(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let new = EmptyState::new(IconId::Modeler, "No models yet")
        .description("A model is a .dbml file of the project. Draw one from scratch, or start from an SQL dump.")
        .action("New Model")
        .show(ui);
    if new {
        app.models.new_model = Some(NewModel::new(&app.models.root, Start::Empty));
    }
    ui.vertical_centered(|ui| {
        if Button::new("Import SQL…")
            .kind(ButtonKind::Ghost)
            .icon(IconId::Import)
            .show(ui)
            .clicked()
        {
            app.models.new_model = Some(NewModel::new(&app.models.root, Start::SqlFile));
        }
    });
}

fn list(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    let files = app.models.files.clone();
    let mut folder: Option<&str> = None;
    for file in &files {
        if folder != Some(file.folder.as_str()) {
            folder = Some(file.folder.as_str());
            let label = if file.folder.is_empty() {
                "Project root"
            } else {
                &file.folder
            };
            TreeRow::new(label)
                .icon(IconId::Folder, p.text_muted)
                .label_color(p.text_secondary)
                .show(ui);
        }
        let open = app.db.modeler.find_model(&file.path);
        let dirty = open.is_some_and(|i| app.db.modeler.tabs[i].dirty());
        let plural = if file.tables == 1 { "table" } else { "tables" };
        let detail = format!(
            "{}, {} {plural}{}",
            file.database,
            file.tables,
            if dirty { ", unsaved" } else { "" }
        );
        let selected = app.models.selected.as_deref() == Some(file.path.as_path());
        let response = TreeRow::new(&file.name)
            .depth(1)
            .icon(IconId::Modeler, p.accent)
            .detail(detail)
            .selected(selected)
            .show(ui)
            .response;
        if response.clicked() {
            app.models.selected = Some(file.path.clone());
            super::service::open(app, &file.path);
        }
        response.context_menu(|ui| file_menu(app, ui, &file.path));
    }
}

fn file_menu(app: &mut PhpIdeApp, ui: &mut egui::Ui, path: &Path) {
    ui.set_min_width(200.0);
    if menu_item(ui, Some(IconId::Modeler), "Open", "", true).clicked() {
        super::service::open(app, path);
        ui.close();
    }
    if menu_item(ui, Some(IconId::FileText), "Open as Text", "", true).clicked() {
        app.open_file_tab(path, false);
        ui.close();
    }
    menu_separator(ui);
    if menu_item(ui, Some(IconId::Edit), "Rename…", "", true).clicked() {
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        app.models.rename = Some((path.to_path_buf(), name));
        ui.close();
    }
    if menu_item(ui, Some(IconId::Copy), "Duplicate", "", true).clicked() {
        duplicate(app, path);
        ui.close();
    }
    if menu_item(ui, Some(IconId::Locate), "Reveal in Project", "", true).clicked() {
        app.tw
            .set_visible(crate::toolwindows::ToolWindow::Project, true);
        app.files.reveal(&app.jobs, ui.ctx(), path);
        app.tree.select_only(path.to_path_buf());
        ui.close();
    }
    if menu_item(ui, Some(IconId::Copy), "Copy Path", "", true).clicked() {
        ui.ctx().copy_text(path.display().to_string());
        ui.close();
    }
    export_submenu(app, ui, path);
    menu_separator(ui);
    if menu_item(ui, Some(IconId::Trash), "Delete…", "", true).clicked() {
        app.models.confirm_delete = Some(path.to_path_buf());
        ui.close();
    }
}

/// Export ▸ without opening the model (40.2).
fn export_submenu(app: &mut PhpIdeApp, ui: &mut egui::Ui, path: &Path) {
    use super::update::ExportKind;
    menu_submenu(ui, Some(IconId::DatabaseExport), "Export", true, |ui| {
        let kinds = [
            (IconId::FileSql, "SQL File", None),
            (
                IconId::FileImage,
                "PNG Image",
                Some(ExportKind::Png { transparent: false }),
            ),
            (IconId::FileSvg, "SVG Image", Some(ExportKind::Svg)),
            (IconId::Book, "Documentation (HTML)", Some(ExportKind::Html)),
            (
                IconId::FileMarkdown,
                "Documentation (Markdown)",
                Some(ExportKind::Markdown),
            ),
        ];
        for (icon, label, kind) in kinds {
            if menu_item(ui, Some(icon), label, "", true).clicked() {
                let kind = kind.unwrap_or_else(|| ExportKind::Sql(dialect_of(path)));
                super::service::export_file(app, ui.ctx(), path, kind);
                ui.close();
            }
        }
    });
}

/// The database a model file is for (its `Project`'s), PostgreSQL when it
/// does not say.
fn dialect_of(path: &Path) -> phpide_schema::Dialect {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| phpide_schema::dbml::parse(&text).ok())
        .map(|doc| doc.model.dialect)
        .unwrap_or_default()
}

fn duplicate(app: &mut PhpIdeApp, path: &Path) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = (1..)
        .map(|n| {
            path.with_file_name(if n == 1 {
                format!("{stem}_copy.dbml")
            } else {
                format!("{stem}_copy_{n}.dbml")
            })
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.with_file_name(format!("{stem}_copy.dbml")));
    let layout = phpide_schema::dbmodel::layout::layout_path(path);
    let copied = std::fs::copy(path, &target).map(|_| {
        if layout.exists() {
            let _ = std::fs::copy(
                &layout,
                phpide_schema::dbmodel::layout::layout_path(&target),
            );
        }
    });
    app.models.status = match copied {
        Ok(()) => format!(
            "{} created",
            target.file_name().unwrap_or_default().to_string_lossy()
        ),
        Err(error) => format!("Could not duplicate: {error}"),
    };
    app.models.rescan();
}

/// The modeler's dialogs, whichever tool window is open: the table
/// dialog, New Model, Synchronize, Rename, Delete, Close.
pub(crate) fn dialogs(app: &mut PhpIdeApp, ctx: &egui::Context) {
    crate::modeler::service::show(app, ctx);
    super::new_model::show(app, ctx);
    super::sync::service::show(app, ctx);
    rename_dialog(app, ctx);
    delete_dialog(app, ctx);
    super::service::close_dialog(app, ctx);
}

fn rename_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some((path, mut name)) = app.models.rename.clone() else {
        return;
    };
    let mut done = false;
    let can = !name.trim().is_empty();
    let response = Dialog::new("model-rename", "Rename Model")
        .width(380.0)
        .show(
            ctx,
            |ui| {
                TextInput::new(&mut name)
                    .id_salt("model-rename-name")
                    .label("New name")
                    .width(ui.available_width())
                    .show(ui)
                    .request_focus();
                ui.input(|i| i.key_pressed(egui::Key::Enter))
            },
            |ui| {
                done = Button::primary("Rename").enabled(can).show(ui).clicked();
                if Button::new("Cancel").show(ui).clicked() {
                    app.models.rename = None;
                }
            },
        );
    if response.dismissed {
        app.models.rename = None;
        return;
    }
    if app.models.rename.is_none() {
        return;
    }
    app.models.rename = Some((path.clone(), name.clone()));
    if done || response.inner {
        rename(app, &path, name.trim());
    }
}

fn rename(app: &mut PhpIdeApp, path: &Path, name: &str) {
    let name = name.trim_end_matches(".dbml");
    let target = path.with_file_name(format!("{name}.dbml"));
    if target.exists() {
        app.models.status = format!("{name}.dbml already exists");
        return;
    }
    let layout = phpide_schema::dbmodel::layout::layout_path(path);
    let moved = std::fs::rename(path, &target).map(|_| {
        if layout.exists() {
            let _ = std::fs::rename(
                &layout,
                phpide_schema::dbmodel::layout::layout_path(&target),
            );
        }
    });
    match moved {
        Ok(()) => {
            super::service::moved(app, path, &target);
            app.models.rename = None;
            app.models.rescan();
        }
        Err(error) => app.models.status = format!("Could not rename: {error}"),
    }
}

fn delete_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(path) = app.models.confirm_delete.clone() else {
        return;
    };
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let response = Confirm::new("model-delete", "Delete Model")
        .message(format!("Delete {name} and its layout?"))
        .detail("The files are removed from the project.")
        .kind(ConfirmKind::Danger)
        .button("Delete", ButtonKind::Danger)
        .button("Cancel", ButtonKind::Secondary)
        .show(ctx);
    match response.chosen {
        Some(0) => {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(phpide_schema::dbmodel::layout::layout_path(&path));
            if let Some(index) = app.db.modeler.find_model(&path) {
                app.db.modeler.close(index);
            }
            app.models.confirm_delete = None;
            app.models.rescan();
        }
        Some(_) => app.models.confirm_delete = None,
        None if response.dismissed => app.models.confirm_delete = None,
        None => {}
    }
}
