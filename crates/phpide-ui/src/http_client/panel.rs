//! The HTTP Client tool window's view: toolbar, collection tree, context
//! menus, keyboard, the New/Rename dialog and the delete confirmation.
//! Requests open in request tabs (`request_view`).

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_http::collection::{create_collection, file_name_for, Format};
use phpide_http::model::Request;
use phpide_http::ops;
use phpide_icons::IconId;

use super::{method_color, Kind, Row};
use crate::design::components::{
    menu_item, menu_separator, Button, ButtonKind, Confirm, ConfirmKind, Dialog, EmptyState,
    IconButton, Select, Spinner, TextInput, TreeRow,
};
use crate::design::tokens::{space, typography};
use crate::toolwindows::ToolWindow;
use crate::PhpIdeApp;

/// Methods offered for a new request.
pub(crate) const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD"];
pub(super) const FORMATS: [&str; 2] = ["OpenCollection YAML (Bruno 3.1+)", "Bru (bruno.json)"];
const LABEL_WIDTH: f32 = 84.0;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DialogKind {
    NewCollection,
    /// In this folder (or collection root).
    NewFolder(PathBuf),
    NewRequest(PathBuf),
    Rename(PathBuf),
}

/// The New Collection/Folder/Request and Rename dialog.
#[derive(Debug, Clone)]
pub(crate) struct EditDialog {
    pub kind: DialogKind,
    pub name: String,
    /// New Collection: its folder, relative to the project.
    pub location: String,
    /// The location follows the name until it is edited.
    location_edited: bool,
    /// Index into [`FORMATS`].
    pub format: usize,
    /// Index into [`METHODS`].
    pub method: usize,
    pub url: String,
    pub error: Option<String>,
    title: String,
    focus: bool,
}

impl EditDialog {
    fn new(kind: DialogKind, name: String, title: String) -> EditDialog {
        EditDialog {
            kind,
            name,
            title,
            location: String::new(),
            location_edited: false,
            format: 0,
            method: 0,
            url: String::new(),
            error: None,
            focus: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Select(PathBuf),
    Toggle(PathBuf),
    /// Double click or Enter: opens a folder or a request.
    Activate(PathBuf),
    /// Opens a file in the editor.
    Open(PathBuf),
    Dialog(DialogKind),
    AskDelete(PathBuf),
    Delete(PathBuf),
    /// Up (`true`) or down among its siblings.
    Move(PathBuf, bool),
    /// A copy of a request, next to it (Bruno's Clone).
    Duplicate(PathBuf),
    Reveal(PathBuf),
    CopyPath(PathBuf),
    CollapseAll,
    Refresh,
    /// The Environments dialog of a collection.
    Environments(PathBuf),
    /// The Session dialog of a collection (cookies, tokens, variables kept
    /// by the IDE, its limits).
    Session(PathBuf),
    GlobalEnvironments,
    ImportPostman,
    /// New request from a curl command, in this folder.
    CurlRequest(PathBuf),
    /// Runs a collection or a folder (Run tool window).
    Run(PathBuf),
    /// The Runner: a run with a data file, iterations and reports.
    Runner(PathBuf),
    /// The settings of a collection or a folder.
    Settings(PathBuf),
    /// Export Documentation of a collection or a folder.
    ExportDocs(PathBuf),
    /// HTTP Client Preferences (proxy, CA, certificates, HTTP version).
    Preferences,
    /// Drag and drop: `from` into the folder `into`, before `before`.
    Drop {
        from: PathBuf,
        into: PathBuf,
        before: Option<PathBuf>,
    },
    /// A drop into a collection of the other format, confirmed: the
    /// files are converted (L-28).
    DropConverted {
        from: PathBuf,
        into: PathBuf,
        before: Option<PathBuf>,
    },
    /// Open Collection…: a collection from any folder (L-28).
    OpenCollection,
    /// Takes an opened collection out of the tree (its files stay).
    CloseCollection(PathBuf),
}

/// What is dragged in the tree.
#[derive(Debug, Clone)]
struct Dragged(PathBuf, Kind);

/// Where a dragged row would go when dropped on `target`: the folder and
/// the sibling it would go before (as a request among requests, or a
/// folder dropped on the top of a folder).
fn drop_place(
    app: &PhpIdeApp,
    dragged: &Dragged,
    target: &Row,
    upper: bool,
) -> Option<(PathBuf, Option<PathBuf>)> {
    let (from, kind) = (&dragged.0, dragged.1);
    if from == &target.path || target.path.starts_with(from) {
        return None;
    }
    // Into this collection or another one (L-28).
    if app.http.collection_of(from).is_none() || app.http.collection_of(&target.path).is_none() {
        return None;
    }
    let parent = |p: &Path| p.parent().map(Path::to_path_buf);
    match (kind, target.kind) {
        (Kind::Request, Kind::Request) => Some((parent(&target.path)?, Some(target.path.clone()))),
        (Kind::Folder, Kind::Folder) if upper => {
            Some((parent(&target.path)?, Some(target.path.clone())))
        }
        (_, Kind::Collection | Kind::Folder) => Some((target.path.clone(), None)),
        (Kind::Folder, Kind::Request) => Some((parent(&target.path)?, None)),
        _ => None,
    }
}

fn push(ui: &mut egui::Ui, actions: &mut Vec<Action>, action: Action) {
    actions.push(action);
    ui.close();
}

/// The file with a collection's or folder's own settings.
fn settings_file(app: &PhpIdeApp, path: &Path, kind: Kind) -> Option<PathBuf> {
    let format = app.http.collection_of(path)?.format;
    let file = match (kind, format) {
        (Kind::Collection, Format::Yaml) => path.join("opencollection.yml"),
        (Kind::Collection, Format::Bru) => path.join("bruno.json"),
        (Kind::Folder, _) => path.join(format.folder_file()),
        _ => return None,
    };
    file.is_file().then_some(file)
}

fn toolbar(app: &PhpIdeApp, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    let selected = app.http.tree.selected.clone();
    let parent = selected.as_deref().and_then(|p| app.http.parent_for(p));
    let movable = selected
        .as_deref()
        .and_then(|p| app.http.kind_of(p))
        .is_some_and(|k| matches!(k, Kind::Folder | Kind::Request));
    ui.horizontal(|ui| {
        ui.add_space(space::S3);
        let plus = IconButton::new(IconId::Plus, "New…").show(ui);
        egui::Popup::menu(&plus).show(|ui| {
            ui.set_min_width(220.0);
            if menu_item(ui, Some(IconId::HttpCollection), "Collection…", "", true).clicked() {
                push(ui, actions, Action::Dialog(DialogKind::NewCollection));
            }
            if menu_item(ui, Some(IconId::Folder), "Folder…", "", parent.is_some()).clicked() {
                if let Some(parent) = &parent {
                    push(
                        ui,
                        actions,
                        Action::Dialog(DialogKind::NewFolder(parent.clone())),
                    );
                }
            }
            if menu_item(
                ui,
                Some(IconId::HttpRequest),
                "Request…",
                "",
                parent.is_some(),
            )
            .clicked()
            {
                if let Some(parent) = &parent {
                    push(
                        ui,
                        actions,
                        Action::Dialog(DialogKind::NewRequest(parent.clone())),
                    );
                }
            }
            menu_separator(ui);
            if menu_item(
                ui,
                Some(IconId::Terminal),
                "Request from cURL…",
                "",
                parent.is_some(),
            )
            .clicked()
            {
                if let Some(parent) = &parent {
                    push(ui, actions, Action::CurlRequest(parent.clone()));
                }
            }
            if menu_item(
                ui,
                Some(IconId::Import),
                "Import Postman Collection…",
                "",
                true,
            )
            .clicked()
            {
                push(ui, actions, Action::ImportPostman);
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::FolderOpen), "Open Collection…", "", true).clicked() {
                push(ui, actions, Action::OpenCollection);
            }
        });
        if IconButton::new(IconId::Refresh, "Refresh")
            .shortcut("F5")
            .show(ui)
            .clicked()
        {
            actions.push(Action::Refresh);
        }
        let runnable = selected
            .as_deref()
            .filter(|p| {
                app.http
                    .kind_of(p)
                    .is_some_and(|k| matches!(k, Kind::Collection | Kind::Folder))
            })
            .map(Path::to_path_buf);
        if IconButton::new(IconId::Run, "Run Collection or Folder")
            .enabled(runnable.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(path) = runnable {
                actions.push(Action::Run(path));
            }
        }
        for (icon, tooltip, up) in [
            (IconId::ChevronUp, "Move Up", true),
            (IconId::ChevronDown, "Move Down", false),
        ] {
            let shortcut = if up { "Alt+Shift+Up" } else { "Alt+Shift+Down" };
            if IconButton::new(icon, tooltip)
                .shortcut(shortcut)
                .enabled(movable)
                .show(ui)
                .clicked()
            {
                if let Some(path) = &selected {
                    actions.push(Action::Move(path.clone(), up));
                }
            }
        }
        if IconButton::new(IconId::CollapseAll, "Collapse All")
            .enabled(!app.http.tree.expanded.is_empty())
            .show(ui)
            .clicked()
        {
            actions.push(Action::CollapseAll);
        }
        if IconButton::new(IconId::Settings, "HTTP Client Preferences")
            .show(ui)
            .clicked()
        {
            actions.push(Action::Preferences);
        }
        if app.http.scanning() {
            let _ = Spinner::show(ui, 14.0);
        }
    });
}

fn context_menu(app: &PhpIdeApp, ui: &mut egui::Ui, row: &Row, actions: &mut Vec<Action>) {
    ui.set_min_width(230.0);
    let path = &row.path;
    match row.kind {
        Kind::Request => {
            if menu_item(ui, Some(IconId::HttpRequest), "Open", "Enter", true).clicked() {
                push(ui, actions, Action::Activate(path.clone()));
            }
            if menu_item(ui, Some(IconId::File), "Open as Text", "", true).clicked() {
                push(ui, actions, Action::Open(path.clone()));
            }
            if menu_item(ui, Some(IconId::Copy), "Duplicate", "Ctrl+D", true).clicked() {
                push(ui, actions, Action::Duplicate(path.clone()));
            }
        }
        Kind::Broken => {
            if menu_item(ui, Some(IconId::File), "Open as Text", "Enter", true).clicked() {
                push(ui, actions, Action::Open(path.clone()));
            }
        }
        Kind::Collection | Kind::Folder => {
            let run = if row.kind == Kind::Collection {
                "Run Collection"
            } else {
                "Run Folder"
            };
            if menu_item(ui, Some(IconId::Run), run, "", true).clicked() {
                push(ui, actions, Action::Run(path.clone()));
            }
            if menu_item(ui, Some(IconId::Settings), &format!("{run}…"), "", true).clicked() {
                push(ui, actions, Action::Runner(path.clone()));
            }
            menu_separator(ui);
            if menu_item(ui, Some(IconId::HttpRequest), "New Request…", "", true).clicked() {
                push(
                    ui,
                    actions,
                    Action::Dialog(DialogKind::NewRequest(path.clone())),
                );
            }
            if menu_item(
                ui,
                Some(IconId::Terminal),
                "New Request from cURL…",
                "",
                true,
            )
            .clicked()
            {
                push(ui, actions, Action::CurlRequest(path.clone()));
            }
            if menu_item(ui, Some(IconId::Folder), "New Folder…", "", true).clicked() {
                push(
                    ui,
                    actions,
                    Action::Dialog(DialogKind::NewFolder(path.clone())),
                );
            }
        }
    }
    if matches!(row.kind, Kind::Collection | Kind::Folder) {
        let settings = if row.kind == Kind::Collection {
            "Collection Settings…"
        } else {
            "Folder Settings…"
        };
        if menu_item(ui, Some(IconId::Settings), settings, "", true).clicked() {
            push(ui, actions, Action::Settings(path.clone()));
        }
    }
    if row.kind == Kind::Collection
        && menu_item(ui, Some(IconId::Variable), "Environments…", "", true).clicked()
    {
        push(ui, actions, Action::Environments(path.clone()));
    }
    if row.kind == Kind::Collection
        && menu_item(ui, Some(IconId::Variable), "Global Environments…", "", true).clicked()
    {
        push(ui, actions, Action::GlobalEnvironments);
    }
    if row.kind == Kind::Collection
        && menu_item(
            ui,
            Some(IconId::Cookie),
            "Session (Cookies, Tokens)…",
            "",
            true,
        )
        .clicked()
    {
        push(ui, actions, Action::Session(path.clone()));
    }
    if row.kind == Kind::Collection
        && app.http.is_opened(path)
        && menu_item(ui, Some(IconId::Close), "Close Collection", "", true).clicked()
    {
        push(ui, actions, Action::CloseCollection(path.clone()));
    }
    if matches!(row.kind, Kind::Collection | Kind::Folder)
        && menu_item(ui, Some(IconId::Book), "Export Documentation…", "", true).clicked()
    {
        push(ui, actions, Action::ExportDocs(path.clone()));
    }
    menu_separator(ui);
    if row.kind != Kind::Broken
        && menu_item(ui, Some(IconId::Edit), "Rename…", "Shift+F6", true).clicked()
    {
        push(
            ui,
            actions,
            Action::Dialog(DialogKind::Rename(path.clone())),
        );
    }
    if matches!(row.kind, Kind::Folder | Kind::Request) {
        if menu_item(ui, Some(IconId::ChevronUp), "Move Up", "Alt+Shift+Up", true).clicked() {
            push(ui, actions, Action::Move(path.clone(), true));
        }
        if menu_item(
            ui,
            Some(IconId::ChevronDown),
            "Move Down",
            "Alt+Shift+Down",
            true,
        )
        .clicked()
        {
            push(ui, actions, Action::Move(path.clone(), false));
        }
    }
    if let Some(file) = settings_file(app, path, row.kind) {
        let label = match row.kind {
            Kind::Collection => "Open Collection File",
            _ => "Open Folder File",
        };
        if menu_item(ui, Some(IconId::Settings), label, "", true).clicked() {
            push(ui, actions, Action::Open(file));
        }
    }
    if menu_item(ui, Some(IconId::Locate), "Reveal in Project", "", true).clicked() {
        push(ui, actions, Action::Reveal(path.clone()));
    }
    if menu_item(ui, Some(IconId::Copy), "Copy Path", "Ctrl+C", true).clicked() {
        push(ui, actions, Action::CopyPath(path.clone()));
    }
    menu_separator(ui);
    if menu_item(ui, Some(IconId::Trash), "Delete…", "Delete", true).clicked() {
        push(ui, actions, Action::AskDelete(path.clone()));
    }
}

fn keyboard(app: &PhpIdeApp, ctx: &egui::Context, rows: &[Row], actions: &mut Vec<Action>) {
    if !app.http.tree.active
        || ctx.egui_wants_keyboard_input()
        || app.http.dialog.is_some()
        || app.http.confirm_delete.is_some()
        || app.http.env_dialog.is_some()
        || app.http.import_dialog.is_some()
        || app.http.save_dialog.is_some()
        || app.http.export_dialog.is_some()
        || app.http.settings_dialog.is_some()
        || app.http.runner_dialog.is_some()
        || app.http.confirm_move.is_some()
    {
        return;
    }
    let position = app
        .http
        .tree
        .selected
        .as_ref()
        .and_then(|path| rows.iter().position(|row| &row.path == path));
    let row = position.and_then(|index| rows.get(index));
    let events = ctx.input(|input| input.events.clone());
    for event in events {
        match event {
            egui::Event::Copy => {
                if let Some(row) = row {
                    actions.push(Action::CopyPath(row.path.clone()));
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => match key {
                egui::Key::ArrowUp | egui::Key::ArrowDown if modifiers.alt && modifiers.shift => {
                    if let Some(row) =
                        row.filter(|r| matches!(r.kind, Kind::Folder | Kind::Request))
                    {
                        actions.push(Action::Move(row.path.clone(), key == egui::Key::ArrowUp));
                    }
                }
                egui::Key::ArrowDown => {
                    let next = position.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)));
                    if let Some(row) = rows.get(next) {
                        actions.push(Action::Select(row.path.clone()));
                    }
                }
                egui::Key::ArrowUp => {
                    let previous = position.map_or(0, |i| i.saturating_sub(1));
                    if let Some(row) = rows.get(previous) {
                        actions.push(Action::Select(row.path.clone()));
                    }
                }
                egui::Key::ArrowRight => match row {
                    Some(row) if row.expanded == Some(false) => {
                        actions.push(Action::Toggle(row.path.clone()))
                    }
                    Some(_) => {
                        if let Some(next) = position.and_then(|i| rows.get(i + 1)) {
                            actions.push(Action::Select(next.path.clone()));
                        }
                    }
                    None => {}
                },
                egui::Key::ArrowLeft => match (row, position) {
                    (Some(row), _) if row.expanded == Some(true) => {
                        actions.push(Action::Toggle(row.path.clone()))
                    }
                    (Some(row), Some(index)) if row.depth > 0 => {
                        if let Some(parent) =
                            rows[..index].iter().rev().find(|r| r.depth < row.depth)
                        {
                            actions.push(Action::Select(parent.path.clone()));
                        }
                    }
                    _ => {}
                },
                egui::Key::Enter => {
                    if let Some(row) = row {
                        actions.push(Action::Activate(row.path.clone()));
                    }
                }
                egui::Key::F2 | egui::Key::F6 if key == egui::Key::F2 || modifiers.shift => {
                    if let Some(row) = row.filter(|r| r.kind != Kind::Broken) {
                        actions.push(Action::Dialog(DialogKind::Rename(row.path.clone())));
                    }
                }
                egui::Key::Delete => {
                    if let Some(row) = row {
                        actions.push(Action::AskDelete(row.path.clone()));
                    }
                }
                egui::Key::F5 => actions.push(Action::Refresh),
                egui::Key::D if modifiers.command => {
                    if let Some(row) = row.filter(|r| r.kind == Kind::Request) {
                        actions.push(Action::Duplicate(row.path.clone()));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let theme = crate::design::current(&ctx);
    let p = theme.palette;
    // The first look at the tool window finds the collections.
    if !app.http.scanned && !app.http.scanning() {
        app.http.start_scan();
    }
    let mut actions = Vec::new();
    toolbar(app, ui, &mut actions);
    ui.add_space(space::S2);
    if !app.http.status.is_empty() {
        egui::Panel::bottom("http-status")
            .frame(
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(space::S4 as i8, space::S2 as i8)),
            )
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&app.http.status)
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    )
                    .truncate(),
                );
            });
    }
    let rows = app.http.rows();
    if rows.is_empty() {
        if !app.http.scanned {
            ui.horizontal(|ui| {
                ui.add_space(space::S4);
                let _ = Spinner::show(ui, 14.0);
                ui.label(egui::RichText::new("Looking for collections…").color(p.text_secondary));
            });
        } else if EmptyState::new(IconId::HttpClient, "No HTTP collections")
            .description(
                "Keep API requests with the project as Bruno collections \
                 (opencollection.yml or bruno.json).",
            )
            .action("New Collection…")
            .show(ui)
        {
            actions.push(Action::Dialog(DialogKind::NewCollection));
        }
    } else {
        let tree = egui::ScrollArea::vertical()
            .id_salt("http-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in &rows {
                    let selected = app.http.tree.selected.as_ref() == Some(&row.path);
                    let (icon, color) = match row.kind {
                        Kind::Collection => (IconId::HttpCollection, p.accent),
                        Kind::Folder if row.expanded == Some(true) => {
                            (IconId::FolderOpen, p.folder)
                        }
                        Kind::Folder => (IconId::Folder, p.folder),
                        Kind::Request => (IconId::HttpRequest, method_color(&theme, &row.method)),
                        Kind::Broken => (IconId::Error, p.error),
                    };
                    let mut shown = TreeRow::new(&row.label)
                        .depth(row.depth)
                        .expanded(row.expanded)
                        .icon(icon, color)
                        .selected(selected)
                        .focused(selected && app.http.tree.active)
                        .draggable(true);
                    if !row.detail.is_empty() {
                        shown = shown.detail(&row.detail);
                    }
                    if row.kind == Kind::Broken {
                        shown = shown.label_color(p.text_muted);
                    }
                    let mut shown = shown.show(ui);
                    if let Some(error) = &row.error {
                        shown.response = shown.response.on_hover_text(error);
                    }
                    if selected && app.http.tree.reveal {
                        shown.response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if shown.toggled {
                        actions.push(Action::Toggle(row.path.clone()));
                    } else if shown.response.double_clicked() {
                        actions.push(Action::Activate(row.path.clone()));
                    } else if shown.response.clicked() || shown.response.secondary_clicked() {
                        actions.push(Action::Select(row.path.clone()));
                    }
                    shown
                        .response
                        .context_menu(|ui| context_menu(app, ui, row, &mut actions));
                    // Drag and drop: requests and folders move into folders
                    // and among their siblings.
                    let rect = shown.response.rect;
                    let drag = &shown.response;
                    if matches!(row.kind, Kind::Folder | Kind::Request) {
                        drag.dnd_set_drag_payload(Dragged(row.path.clone(), row.kind));
                    }
                    let upper = ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|pos| pos.y < rect.top() + rect.height() * 0.35);
                    if let Some(dragged) = drag.dnd_hover_payload::<Dragged>() {
                        if let Some((_, before)) = drop_place(app, &dragged, row, upper) {
                            let stroke = egui::Stroke::new(2.0, p.accent);
                            if before.is_some() {
                                ui.painter().hline(rect.x_range(), rect.top(), stroke);
                            } else {
                                ui.painter().rect_stroke(
                                    rect,
                                    2.0,
                                    stroke,
                                    egui::StrokeKind::Inside,
                                );
                            }
                        }
                    }
                    if let Some(dragged) = drag.dnd_release_payload::<Dragged>() {
                        if let Some((into, before)) = drop_place(app, &dragged, row, upper) {
                            actions.push(Action::Drop {
                                from: dragged.0.clone(),
                                into,
                                before,
                            });
                        }
                    }
                }
            });
        app.http.tree.reveal = false;
        // A click elsewhere takes the keyboard away from the tree.
        let pressed_outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !tree.inner_rect.contains(pos))
        });
        if pressed_outside && !actions.iter().any(|a| matches!(a, Action::Select(_))) {
            app.http.tree.active = false;
        }
    }
    keyboard(app, &ctx, &rows, &mut actions);
    edit_dialog(app, &ctx);
    confirm_delete(app, &ctx, &mut actions);
    confirm_convert(app, &ctx, &mut actions);
    poll_open_collection(app, &ctx);
    for action in actions {
        apply(app, &ctx, action);
    }
}

fn field(ui: &mut egui::Ui, label: &str, body: impl FnOnce(&mut egui::Ui)) {
    let theme = crate::design::current(ui.ctx());
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(LABEL_WIDTH, theme.metrics.control),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(typography::LABEL),
            theme.palette.text_secondary,
        );
        body(ui);
    });
    ui.add_space(space::S2);
}

fn dialog_body(dialog: &mut EditDialog, ui: &mut egui::Ui) {
    let p = crate::design::current(ui.ctx()).palette;
    field(ui, "Name", |ui| {
        let response = TextInput::new(&mut dialog.name)
            .label("Name")
            .hint(match dialog.kind {
                DialogKind::NewCollection => "Shop API",
                DialogKind::NewFolder(_) => "Users",
                DialogKind::NewRequest(_) => "List users",
                DialogKind::Rename(_) => "Name",
            })
            .id_salt(("http-dialog", "name"))
            .show(ui);
        if std::mem::take(&mut dialog.focus) {
            response.request_focus();
        }
    });
    match dialog.kind {
        DialogKind::NewCollection => {
            if !dialog.location_edited {
                dialog.location = if dialog.name.trim().is_empty() {
                    String::new()
                } else {
                    format!("http/{}", file_name_for(dialog.name.trim()))
                };
            }
            field(ui, "Location", |ui| {
                let response = TextInput::new(&mut dialog.location)
                    .label("Location")
                    .hint("Folder in the project, e.g. http/shop-api")
                    .id_salt(("http-dialog", "location"))
                    .show(ui);
                dialog.location_edited |= response.changed();
            });
            field(ui, "Format", |ui| {
                Select::new(("http-dialog", "format"), &mut dialog.format, &FORMATS)
                    .width(ui.available_width())
                    .show(ui);
            });
        }
        DialogKind::NewRequest(_) => {
            field(ui, "Method", |ui| {
                Select::new(("http-dialog", "method"), &mut dialog.method, &METHODS)
                    .width(120.0)
                    .show(ui);
            });
            field(ui, "URL", |ui| {
                TextInput::new(&mut dialog.url)
                    .label("URL")
                    .hint("{{baseUrl}}/users")
                    .id_salt(("http-dialog", "url"))
                    .show(ui);
            });
        }
        _ => {}
    }
    if let Some(error) = &dialog.error {
        ui.add_space(space::S3);
        ui.label(egui::RichText::new(error).color(p.error));
    }
}

fn edit_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.dialog.take() else {
        return;
    };
    let mut outcome = None;
    let ok = if matches!(dialog.kind, DialogKind::Rename(_)) {
        "Rename"
    } else {
        "Create"
    };
    let response = Dialog::new("http-dialog", dialog.title.clone())
        .width(480.0)
        .show(
            ctx,
            |ui| dialog_body(&mut dialog, ui),
            |ui| {
                if Button::primary(ok).show(ui).clicked() {
                    outcome = Some(true);
                }
                if Button::new("Cancel").show(ui).clicked() {
                    outcome = Some(false);
                }
            },
        );
    if response.dismissed {
        outcome = Some(false);
    } else if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        outcome = Some(true);
    }
    match outcome {
        Some(true) => match submit(app, ctx, &dialog) {
            Ok(()) => {}
            Err(error) => {
                dialog.error = Some(error);
                app.http.dialog = Some(dialog);
            }
        },
        Some(false) => {}
        None => app.http.dialog = Some(dialog),
    }
}

/// Where a new collection goes: a folder inside the project that is not a
/// collection, not inside one, and empty.
pub(super) fn collection_dir(app: &PhpIdeApp, location: &str) -> Result<PathBuf, String> {
    let location = location.trim().trim_end_matches('/');
    if location.is_empty() {
        return Err("Enter the folder of the collection".into());
    }
    let relative = Path::new(location);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("Enter a folder inside the project".into());
    }
    let dir = app.http.root().join(relative);
    if Format::detect(&dir).is_some() {
        return Err(format!("{location} is already a collection"));
    }
    if let Some(c) = app.http.collection_of(&dir) {
        return Err(format!(
            "{location} is inside the collection \"{}\"",
            c.name
        ));
    }
    if std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{location} is not empty"));
    }
    Ok(dir)
}

fn submit(app: &mut PhpIdeApp, ctx: &egui::Context, dialog: &EditDialog) -> Result<(), String> {
    let name = dialog.name.trim();
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let collection = |path: &Path| {
        app.http
            .collection_of(path)
            .cloned()
            .ok_or_else(|| "The collection is gone; refresh the list".to_string())
    };
    let (root, path, message) = match &dialog.kind {
        DialogKind::NewCollection => {
            let dir = collection_dir(app, &dialog.location)?;
            let format = [Format::Yaml, Format::Bru][dialog.format.min(1)];
            create_collection(&dir, name, format).map_err(|e| e.to_string())?;
            (dir.clone(), dir, format!("Created collection \"{name}\""))
        }
        DialogKind::NewFolder(parent) => {
            let c = collection(parent)?;
            let dir = ops::create_folder(&c, parent, name)?;
            (c.root, dir, format!("Created folder \"{name}\""))
        }
        DialogKind::NewRequest(parent) => {
            let c = collection(parent)?;
            let method = METHODS[dialog.method.min(METHODS.len() - 1)];
            let request = Request::new(name, method, dialog.url.trim());
            let file = ops::create_request(&c, parent, request)?;
            (c.root, file, format!("Created request \"{name}\""))
        }
        DialogKind::Rename(path) => {
            let c = collection(path)?;
            let renamed = match app.http.kind_of(path) {
                Some(Kind::Collection) => ops::rename_collection(&c, name).map(|_| path.clone()),
                Some(Kind::Folder) => ops::rename_folder(&c, path, name),
                Some(Kind::Request) => ops::rename_request(&c, path, name),
                _ => Err("This file cannot be renamed here".into()),
            }?;
            // An open request tab shows the new name.
            app.http.tabs.on_moved(path, &renamed);
            if let Some(tab) = app.http.tabs.tabs.iter_mut().find(|t| t.path == renamed) {
                if tab.dirty() {
                    tab.file.value.name = name.to_string();
                }
            }
            if &renamed != path {
                app.on_path_moved(path, &renamed);
                // Open folders keep their state under the new name.
                let expanded: Vec<PathBuf> = app.http.tree.expanded.iter().cloned().collect();
                for dir in expanded.into_iter().filter(|d| d.starts_with(path)) {
                    app.http.tree.expanded.remove(&dir);
                    let rest = dir.strip_prefix(path).unwrap_or(Path::new(""));
                    app.http.tree.expanded.insert(renamed.join(rest));
                }
            }
            (c.root, renamed, format!("Renamed to \"{name}\""))
        }
    };
    app.http.reload(&root);
    app.http.select_revealed(&path);
    app.http.tree.active = true;
    app.http.status = message;
    // The Project tree shows the new files.
    if let Some(parent) = path.parent() {
        app.files.reload_dir(&app.jobs, ctx, parent);
    }
    if path.is_dir() {
        app.files.reload_dir(&app.jobs, ctx, &path);
    }
    // A new request opens in a request tab.
    if matches!(dialog.kind, DialogKind::NewRequest(_)) {
        super::open_request(app, &path);
    }
    Ok(())
}

fn confirm_delete(app: &mut PhpIdeApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let Some(path) = app.http.confirm_delete.clone() else {
        return;
    };
    let Some(kind) = app.http.kind_of(&path) else {
        app.http.confirm_delete = None;
        return;
    };
    let name = app
        .http
        .label_of(&path)
        .unwrap_or_else(|| path.display().to_string());
    let (title, text) = match kind {
        Kind::Collection => (
            format!("Delete collection \"{name}\"?"),
            "Its folder and every request in it are deleted.".to_string(),
        ),
        Kind::Folder => (
            format!("Delete folder \"{name}\"?"),
            "The folder and every request in it are deleted.".to_string(),
        ),
        Kind::Request | Kind::Broken => (
            format!("Delete request \"{name}\"?"),
            format!(
                "{} is deleted.",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
        ),
    };
    let shown = Confirm::new("http-confirm-delete", "Delete")
        .kind(ConfirmKind::Danger)
        .icon(IconId::Trash)
        .message(title)
        .detail(format!(
            "{text} Files go to the Trash when it is available."
        ))
        .button("Delete", ButtonKind::Danger)
        .button("Cancel", ButtonKind::Secondary)
        .show(ctx);
    if shown.chosen == Some(0) {
        actions.push(Action::Delete(path.clone()));
    }
    if shown.chosen.is_some() || shown.dismissed {
        app.http.confirm_delete = None;
    }
}

fn delete(app: &mut PhpIdeApp, ctx: &egui::Context, path: &Path) {
    let root = app.http.collection_of(path).map(|c| c.root.clone());
    // Tests never touch the desktop Trash.
    match crate::services::file_ops::delete(path, !cfg!(test)) {
        Ok(_) => {
            app.on_path_deleted(path);
            if let Some(parent) = path.parent() {
                app.files.reload_dir(&app.jobs, ctx, parent);
            }
            if let Some(root) = root {
                app.http.reload(&root);
            }
            app.http.status = format!(
                "Deleted {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
        }
        Err(e) => app.http.status = format!("Could not delete {}: {e}", path.display()),
    }
}

pub(crate) fn apply(app: &mut PhpIdeApp, ctx: &egui::Context, action: Action) {
    match action {
        Action::Select(path) => {
            app.http.tree.selected = Some(path);
            app.http.tree.active = true;
        }
        Action::Toggle(path) => {
            if !app.http.tree.expanded.remove(&path) {
                app.http.tree.expanded.insert(path);
            }
        }
        Action::Activate(path) => match app.http.kind_of(&path) {
            Some(Kind::Collection | Kind::Folder) => apply(app, ctx, Action::Toggle(path)),
            Some(Kind::Request) => {
                super::open_request(app, &path);
            }
            Some(Kind::Broken) => apply(app, ctx, Action::Open(path)),
            None => {}
        },
        Action::Open(path) => {
            app.open_file_tab(&path, false);
            app.editors.request_focus();
        }
        Action::Dialog(kind) => {
            let (name, title) = match &kind {
                DialogKind::NewCollection => (String::new(), "New Collection"),
                DialogKind::NewFolder(_) => (String::new(), "New Folder"),
                DialogKind::NewRequest(_) => (String::new(), "New Request"),
                DialogKind::Rename(path) => (
                    app.http.label_of(path).unwrap_or_default(),
                    match app.http.kind_of(path) {
                        Some(Kind::Collection) => "Rename Collection",
                        Some(Kind::Folder) => "Rename Folder",
                        _ => "Rename Request",
                    },
                ),
            };
            app.http.dialog = Some(EditDialog::new(kind, name, title.into()));
        }
        Action::AskDelete(path) => app.http.confirm_delete = Some(path),
        Action::Delete(path) => delete(app, ctx, &path),
        Action::Move(path, up) => {
            let Some(c) = app.http.collection_of(&path).cloned() else {
                return;
            };
            match ops::move_entry(&c, &path, up) {
                Ok(true) => {
                    app.http.reload(&c.root);
                    app.http.select_revealed(&path);
                    app.http.status.clear();
                }
                Ok(false) => {}
                Err(e) => app.http.status = e,
            }
        }
        Action::Duplicate(path) => {
            let Some(c) = app.http.collection_of(&path).cloned() else {
                return;
            };
            match ops::duplicate_request(&c, &path) {
                Ok(copy) => {
                    app.http.reload(&c.root);
                    app.http.select_revealed(&copy);
                    super::open_request(app, &copy);
                    app.http.status = format!(
                        "Duplicated as {}",
                        copy.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                Err(e) => app.http.status = e,
            }
        }
        Action::Reveal(path) => {
            app.tw.set_visible(ToolWindow::Project, true);
            app.files.reveal(&app.jobs, ctx, &path);
            app.tree.select_only(path);
        }
        Action::CopyPath(path) => {
            ctx.copy_text(path.display().to_string());
            app.http.status = format!("Copied {}", path.display());
        }
        Action::CollapseAll => app.http.tree.expanded.clear(),
        Action::Refresh => {
            app.http.start_scan();
            app.http.status.clear();
        }
        Action::Environments(root) => super::open_environments(app, &root),
        Action::Session(root) => super::open_session(app, &root),
        Action::GlobalEnvironments => super::open_globals(app),
        Action::ImportPostman => {
            app.http.import_dialog = Some(super::dialogs::ImportDialog::new(
                super::dialogs::ImportKind::Postman,
            ));
        }
        Action::Run(path) => super::run::run_path(app, &path),
        Action::Runner(path) => super::runner_dialog::open(app, &path),
        Action::Drop { from, into, before } => {
            let (Some(src), Some(dst)) = (
                app.http.collection_of(&from).map(|c| c.format),
                app.http.collection_of(&into).map(|c| c.format),
            ) else {
                return;
            };
            if src != dst {
                // The other format: ask before converting.
                app.http.confirm_move = Some((from, into, before));
                return;
            }
            drop_into(app, ctx, &from, &into, before.as_deref());
        }
        Action::DropConverted { from, into, before } => {
            drop_into(app, ctx, &from, &into, before.as_deref());
        }
        Action::OpenCollection => {
            let start = app.http.root().to_path_buf();
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("open-collection".into())
                .spawn(move || {
                    let _ = tx.send(crate::services::desktop::pick_folder(
                        "Open Collection",
                        &start,
                    ));
                });
            if spawned.is_ok() {
                app.http.open_pick = Some(rx);
            }
        }
        Action::CloseCollection(root) => {
            let main = app.ws.root.display().to_string();
            let dir = root.display().to_string();
            app.settings
                .http_collections
                .retain(|(m, d)| !(*m == main && *d == dir));
            app.persist_settings();
            let opened = app.settings.http_collections_of(&app.ws.root);
            app.http.set_opened(&opened);
            app.http.start_scan();
            app.http.status = format!("Closed {} (its files stay)", root.display());
        }
        Action::Settings(path) => super::settings::open(app, &path),
        Action::Preferences => super::transport::open(app),
        Action::ExportDocs(path) => super::dialogs::open_export_docs(app, &path),
        Action::CurlRequest(parent) => {
            app.http.import_dialog = Some(super::dialogs::ImportDialog::new(
                super::dialogs::ImportKind::Curl(parent),
            ));
        }
    }
}

/// Moves `from` into the folder `into` (of its collection or another
/// one), before `before` — drag and drop.
fn drop_into(
    app: &mut PhpIdeApp,
    ctx: &egui::Context,
    from: &Path,
    into: &Path,
    before: Option<&Path>,
) {
    let (Some(src), Some(dst)) = (
        app.http.collection_of(from).cloned(),
        app.http.collection_of(into).cloned(),
    ) else {
        return;
    };
    // The open requests' edits go first: the files move.
    if let Some(error) = app.http.tabs.save_all().into_iter().next() {
        app.http.status = error;
        return;
    }
    match ops::move_to_collection(&src, from, &dst, into, before) {
        Ok(moved) => {
            if moved.path != from {
                if moved.converted > 0 {
                    // Another format: the old tabs close, the new file opens.
                    let open: Vec<usize> = app
                        .http
                        .tabs
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.path.starts_with(from))
                        .map(|(i, _)| i)
                        .collect();
                    for i in open.into_iter().rev() {
                        let _ = app.http.tabs.close(i);
                    }
                    app.on_path_deleted(from);
                } else {
                    app.on_path_moved(from, &moved.path);
                }
                for dir in [from.parent(), Some(into)].into_iter().flatten() {
                    app.files.reload_dir(&app.jobs, ctx, dir);
                }
            }
            app.http.reload(&src.root);
            if dst.root != src.root {
                app.http.reload(&dst.root);
            }
            app.http.select_revealed(&moved.path);
            app.http.tree.active = true;
            app.http.status = if dst.root == src.root {
                String::new()
            } else {
                let mut text = format!("Moved to \"{}\"", dst.name);
                if moved.converted > 0 {
                    text.push_str(&format!(
                        ", {} file{} converted to {}",
                        moved.converted,
                        if moved.converted == 1 { "" } else { "s" },
                        format_name(dst.format)
                    ));
                }
                for warning in &moved.warnings {
                    text.push_str(&format!(". {warning}"));
                }
                text
            };
        }
        Err(e) => app.http.status = e,
    }
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Yaml => "YAML",
        Format::Bru => ".bru",
    }
}

/// Asks before a drop converts files to the other collection's format.
fn confirm_convert(app: &mut PhpIdeApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    let Some((from, into, before)) = app.http.confirm_move.clone() else {
        return;
    };
    let (Some(src), Some(dst)) = (app.http.collection_of(&from), app.http.collection_of(&into))
    else {
        app.http.confirm_move = None;
        return;
    };
    let what = app.http.label_of(&from).unwrap_or_default();
    let shown = Confirm::new("http-confirm-convert", "Move to Another Format")
        .kind(ConfirmKind::Warning)
        .icon(IconId::Warning)
        .message(format!(
            "Move \"{what}\" to \"{}\" and convert it to {}?",
            dst.name,
            format_name(dst.format)
        ))
        .detail(format!(
            "\"{}\" is a {} collection and \"{}\" a {} one: its request and folder files \
             are written again in {}, then the old ones are deleted.",
            src.name,
            format_name(src.format),
            dst.name,
            format_name(dst.format),
            format_name(dst.format)
        ))
        .button("Move and Convert", ButtonKind::Primary)
        .button("Cancel", ButtonKind::Secondary)
        .show(ctx);
    if shown.chosen == Some(0) {
        actions.push(Action::DropConverted { from, into, before });
    }
    if shown.chosen.is_some() || shown.dismissed {
        app.http.confirm_move = None;
    }
}

/// Open Collection…: the chosen folder joins the project's collections
/// (remembered for this project).
fn poll_open_collection(app: &mut PhpIdeApp, ctx: &egui::Context) {
    use crate::services::desktop::Picked;
    let Some(rx) = &app.http.open_pick else {
        return;
    };
    let picked = match rx.try_recv() {
        Ok(picked) => picked,
        Err(std::sync::mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            return;
        }
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Picked::Cancelled,
    };
    app.http.open_pick = None;
    match picked {
        Picked::Folder(dir) => open_collection(app, &dir),
        Picked::Cancelled => {}
        Picked::Unavailable => {
            app.http.status = "No folder chooser (zenity or kdialog) on this desktop".into();
        }
    }
}

/// Adds the collection at `dir` to the project's (Open Collection…).
pub(crate) fn open_collection(app: &mut PhpIdeApp, dir: &Path) {
    if Format::detect(dir).is_none() {
        app.http.status = format!(
            "{} is not a collection (no opencollection.yml or bruno.json)",
            dir.display()
        );
        return;
    }
    let main = app.ws.root.display().to_string();
    let entry = (main, dir.display().to_string());
    if !app.settings.http_collections.contains(&entry) {
        app.settings.http_collections.push(entry);
        app.persist_settings();
    }
    let opened = app.settings.http_collections_of(&app.ws.root);
    app.http.set_opened(&opened);
    app.http.start_scan();
    app.http.tree.expanded.insert(dir.to_path_buf());
    app.http.tree.selected = Some(dir.to_path_buf());
    app.http.status = format!("Opened the collection in {}", dir.display());
}
