//! The HTTP Client's dialogs: environments with their variables and
//! secrets (19.5), Import Postman Collection and Request from cURL (19.7),
//! and Save Response to File (19.6).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui;
use phpide_http::collection::{Collection, File, Format};
use phpide_http::model::{EnvVar, Environment};
use phpide_http::{convert, ops, postman};
use phpide_icons::IconId;

use super::request_view::{name, row_ids, tick, Columns};
use super::tabs::Outcome;
use crate::design::components::{
    footer_left, Button, ButtonKind, Confirm, ConfirmKind, Dialog, IconButton, ListRow, Select,
    TextInput,
};
use crate::design::tokens::{space, typography};
use crate::services::desktop::{pick_file, PickedFile};
use crate::PhpIdeApp;

const LABEL_WIDTH: f32 = 96.0;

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

fn error_line(ui: &mut egui::Ui, error: &Option<String>) {
    if let Some(error) = error {
        let p = crate::design::current(ui.ctx()).palette;
        ui.add_space(space::S3);
        ui.add(egui::Label::new(egui::RichText::new(error).color(p.error)).wrap());
    }
}

/// A native file chooser running in a thread (it blocks until it closes).
#[derive(Default)]
pub(crate) struct Picker {
    rx: Option<mpsc::Receiver<PickedFile>>,
}

impl Picker {
    pub(crate) fn start(&mut self, title: &str, start: PathBuf, save: bool) {
        let (tx, rx) = mpsc::channel();
        let title = title.to_string();
        if std::thread::Builder::new()
            .name("file-chooser".into())
            .spawn(move || {
                let _ = tx.send(pick_file(&title, &start, save));
            })
            .is_ok()
        {
            self.rx = Some(rx);
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// The chosen file; `Err` when the desktop has no chooser.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) -> Result<Option<PathBuf>, String> {
        let Some(rx) = &self.rx else {
            return Ok(None);
        };
        match rx.try_recv() {
            Ok(picked) => {
                self.rx = None;
                match picked {
                    PickedFile::File(path) => Ok(Some(path)),
                    PickedFile::Cancelled => Ok(None),
                    PickedFile::Unavailable => Err(
                        "No file chooser (zenity or kdialog) on this desktop: type the path".into(),
                    ),
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
                Ok(None)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                Ok(None)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Environments (19.5)

/// The Environments dialog of a collection.
pub(crate) struct EnvDialog {
    root: PathBuf,
    format: Format,
    envs: Vec<(String, PathBuf)>,
    selected: Option<usize>,
    /// The selected environment, secrets filled in from the local file.
    env: Option<Environment>,
    rename: String,
    dirty: bool,
    new_name: String,
    confirm_delete: bool,
    /// Closed with changes not saved: asking whether to save them.
    confirm_close: bool,
    error: Option<String>,
}

impl EnvDialog {
    pub(crate) fn new(
        collection: &Collection,
        current: Option<&str>,
        secrets: &phpide_http::secrets::Secrets,
    ) -> EnvDialog {
        let mut dialog = EnvDialog {
            root: collection.root.clone(),
            format: collection.format,
            envs: collection.environments.clone(),
            selected: None,
            env: None,
            rename: String::new(),
            dirty: false,
            new_name: String::new(),
            confirm_delete: false,
            confirm_close: false,
            error: None,
        };
        let index = current
            .and_then(|c| dialog.envs.iter().position(|(n, _)| n == c))
            .or(if dialog.envs.is_empty() {
                None
            } else {
                Some(0)
            });
        if let Some(i) = index {
            dialog.select(i, secrets);
        }
        dialog
    }

    fn select(&mut self, index: usize, secrets: &phpide_http::secrets::Secrets) {
        let Some((env_name, path)) = self.envs.get(index).cloned() else {
            return;
        };
        match File::<Environment>::open(self.format, &path) {
            Ok(file) => {
                let mut env = file.value;
                for var in env.vars.iter_mut().filter(|v| v.secret) {
                    if let Some(value) = secrets.get(&self.root, &env_name, &var.name) {
                        var.value = value.to_string();
                    }
                }
                self.selected = Some(index);
                self.rename = env_name;
                self.env = Some(env);
                self.dirty = false;
                self.confirm_delete = false;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not read {}: {e}", path.display())),
        }
    }
}

/// Writes the selected environment: the file (secrets without their
/// value, D18) and the secret values in the project's local file.
fn save_env(app: &mut PhpIdeApp, dialog: &mut EnvDialog) -> Result<(), String> {
    let (Some(index), Some(env)) = (dialog.selected, dialog.env.clone()) else {
        return Ok(());
    };
    let Some(c) = app.http.collection_of(&dialog.root).cloned() else {
        return Err("The collection is gone".into());
    };
    let (old_name, mut path) = dialog.envs[index].clone();
    let new_name = dialog.rename.trim().to_string();
    if new_name.is_empty() {
        return Err("Enter the environment's name".into());
    }
    let mut names = BTreeSet::new();
    for var in &env.vars {
        let n = var.name.trim();
        if n.is_empty() {
            return Err("Every variable needs a name".into());
        }
        if !names.insert(n.to_string()) {
            return Err(format!("The variable {n} appears twice"));
        }
    }
    if new_name != old_name {
        path = ops::rename_environment(&c, &path, &new_name)?;
        app.http
            .secrets
            .move_environment(&dialog.root, &old_name, Some(&new_name))
            .map_err(|e| format!("Could not move the secrets: {e}"))?;
        if app.http.environments.get(&dialog.root) == Some(&old_name) {
            app.http
                .environments
                .insert(dialog.root.clone(), new_name.clone());
        }
    }
    let c = Collection::load(&c.root).unwrap_or(c);
    ops::save_environment(&c, &path, &env)?;
    let stored = app.http.secrets.environment(&dialog.root, &new_name);
    let secret: BTreeSet<&str> = env
        .vars
        .iter()
        .filter(|v| v.secret)
        .map(|v| v.name.trim())
        .collect();
    for var in env.vars.iter().filter(|v| v.secret) {
        let value = (!var.value.is_empty()).then_some(var.value.as_str());
        if stored.get(var.name.trim()).map(String::as_str) != value {
            app.http
                .secrets
                .set(&dialog.root, &new_name, var.name.trim(), value)
                .map_err(|e| format!("Could not save the secret {}: {e}", var.name))?;
        }
    }
    for name in stored.keys().filter(|n| !secret.contains(n.as_str())) {
        app.http
            .secrets
            .set(&dialog.root, &new_name, name, None)
            .map_err(|e| format!("Could not remove the secret {name}: {e}"))?;
    }
    app.http.reload(&dialog.root);
    if let Some(c) = app.http.collection_of(&dialog.root) {
        dialog.envs = c.environments.clone();
    }
    dialog.selected = dialog.envs.iter().position(|(n, _)| *n == new_name);
    dialog.rename = new_name;
    dialog.dirty = false;
    for tab in &mut app.http.tabs.tabs {
        tab.forget_context();
    }
    app.http.status = "Environment saved".into();
    Ok(())
}

fn env_vars(ui: &mut egui::Ui, env: &mut Environment) -> bool {
    let mut changed = false;
    let mut remove = None;
    let columns = Columns::new(ui, 220.0, 0.0, 2);
    columns.header(ui, "Variable", "", "Value");
    for (i, var) in env.vars.iter_mut().enumerate() {
        Columns::row(ui, |ui| {
            changed |= tick(ui, &mut var.enabled, &format!("Enable variable {}", i + 1));
            let response = TextInput::new(&mut var.name)
                .label(format!("Variable {} name", i + 1))
                .hint("Name")
                .id(row_ids("http-env", i).0)
                .width(columns.name)
                .show(ui);
            changed |= response.changed();
            let response = TextInput::new(&mut var.value)
                .label(format!("Variable {} value", i + 1))
                .hint(if var.secret {
                    "Secret value (this machine only)"
                } else {
                    "Value"
                })
                .password(var.secret)
                .id(row_ids("http-env", i).1)
                .width(columns.value)
                .show(ui);
            changed |= response.changed();
            let secret = IconButton::new(IconId::Key, "Secret: the value stays on this machine")
                .selected(var.secret)
                .show(ui);
            name(ui, &secret, format!("Variable {} secret", i + 1));
            if secret.clicked() {
                var.secret = !var.secret;
                changed = true;
            }
            if IconButton::new(IconId::Trash, format!("Remove variable {}", i + 1))
                .show(ui)
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        env.vars.remove(i);
        changed = true;
    }
    let mut new_name = String::new();
    let mut new_value = String::new();
    Columns::row(ui, |ui| {
        Columns::blank_check(ui);
        let n = TextInput::new(&mut new_name)
            .label("New variable name")
            .hint("Add variable")
            .id(row_ids("http-env", env.vars.len()).0)
            .width(columns.name)
            .show(ui);
        let v = TextInput::new(&mut new_value)
            .label("New variable value")
            .hint("Value")
            .id(row_ids("http-env", env.vars.len()).1)
            .width(columns.value)
            .show(ui);
        if n.changed() || v.changed() {
            env.vars
                .push(EnvVar::new(new_name.clone(), new_value.clone()));
            changed = true;
            // The row keeps the keyboard: its fields have these ids.
        }
    });
    changed
}

fn environments(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.env_dialog.take() else {
        return;
    };
    let secrets = app.http.secrets.clone();
    let mut cancel = false;
    let mut save = false;
    let mut create = false;
    let mut delete = false;
    let mut select = None;
    let p = crate::design::current(ctx).palette;
    let title = app
        .http
        .label_of(&dialog.root)
        .map(|n| format!("Environments of {n}"))
        .unwrap_or_else(|| "Environments".into());
    let has_env = dialog.env.is_some();
    let response = Dialog::new("http-environments", title).width(820.0).show(
        ctx,
        |ui| {
            // Fixed height: the columns do not grow the dialog.
            let height = 400.0;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(200.0);
                    ui.set_height(height);
                    for (i, (env_name, _)) in dialog.envs.iter().enumerate() {
                        let row = ListRow::new(env_name)
                            .icon(IconId::Variable, p.accent)
                            .selected(dialog.selected == Some(i))
                            .show(ui);
                        if row.clicked() && dialog.selected != Some(i) {
                            select = Some(i);
                        }
                    }
                    if dialog.envs.is_empty() {
                        ui.label(egui::RichText::new("No environments yet").color(p.text_muted));
                    }
                    ui.add_space(space::S4);
                    let input = TextInput::new(&mut dialog.new_name)
                        .label("New environment name")
                        .hint("New environment")
                        .id_salt("http-env-new")
                        .width(200.0)
                        .show(ui);
                    if input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        create = true;
                    }
                    ui.add_space(space::S2);
                    if Button::new("Add Environment")
                        .icon(IconId::Plus)
                        .kind(ButtonKind::Secondary)
                        .enabled(!dialog.new_name.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        create = true;
                    }
                });
                let top = ui.min_rect().top();
                let x = ui.cursor().left() + space::S4;
                ui.painter().vline(
                    x,
                    top..=top + height,
                    egui::Stroke::new(1.0, p.border_subtle),
                );
                ui.add_space(2.0 * space::S4 + 1.0);
                ui.vertical(|ui| {
                    ui.set_height(height);
                    let Some(env) = dialog.env.as_mut() else {
                        ui.label(
                            egui::RichText::new("Add an environment to keep a set of variables ({{baseUrl}}, tokens…).")
                                .color(p.text_muted),
                        );
                        return;
                    };
                    field(ui, "Name", |ui| {
                        dialog.dirty |= TextInput::new(&mut dialog.rename)
                            .label("Environment name")
                            .id_salt("http-env-rename")
                            .width(240.0)
                            .show(ui)
                            .changed();
                    });
                    ui.add_space(space::S3);
                    egui::ScrollArea::vertical()
                        .id_salt("http-env-vars")
                        .max_height(height - 100.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            dialog.dirty |= env_vars(ui, env);
                        });
                    ui.add_space(space::S3);
                    ui.horizontal(|ui| {
                        crate::design::components::icon(ui, IconId::Key, 14.0, p.text_muted);
                        ui.label(
                            egui::RichText::new(format!(
                                "Secret values are kept in {} (this machine only, ignored by Git).",
                                phpide_http::secrets::LOCAL_FILE
                            ))
                            .size(typography::SMALL)
                            .color(p.text_muted),
                        );
                    });
                });
            });
            error_line(ui, &dialog.error);
        },
        |ui| {
            if Button::primary("Save").enabled(has_env).show(ui).clicked() {
                save = true;
            }
            if Button::new("Cancel").show(ui).clicked() {
                cancel = true;
            }
            if has_env {
                footer_left(ui, |ui| {
                    if Button::new("Delete Environment")
                        .icon(IconId::Trash)
                        .kind(ButtonKind::Danger)
                        .show(ui)
                        .clicked()
                    {
                        delete = true;
                    }
                });
            }
        },
    );
    // Closed by its X, Escape or a click outside with changes: ask.
    if response.dismissed && !dialog.confirm_delete {
        if dialog.dirty {
            dialog.confirm_close = true;
        } else {
            return;
        }
    }
    if dialog.confirm_close {
        let name = dialog.rename.trim().to_string();
        let shown = Confirm::new("http-env-unsaved", "Unsaved Changes")
            .kind(ConfirmKind::Question)
            .icon(IconId::Save)
            .message(format!("Save the changes to the environment \"{name}\"?"))
            .button("Save", ButtonKind::Primary)
            .button("Cancel", ButtonKind::Secondary)
            .button_left("Don't Save", ButtonKind::Secondary)
            .show(ctx);
        match shown.chosen {
            Some(0) => {
                dialog.confirm_close = false;
                save = true;
            }
            Some(2) => return,
            Some(_) => dialog.confirm_close = false,
            None if shown.dismissed => dialog.confirm_close = false,
            None => {}
        }
    }
    // Save saves and closes; Cancel closes without saving. Picking another
    // environment or adding one keeps the edits of this one.
    if cancel {
        return;
    }
    if save || ((select.is_some() || create) && dialog.dirty) {
        if let Err(e) = save_env(app, &mut dialog) {
            dialog.error = Some(e);
            app.http.env_dialog = Some(dialog);
            return;
        }
        dialog.error = None;
        if save {
            return;
        }
    }
    if let Some(i) = select {
        dialog.select(i, &secrets);
    }
    if create {
        match app.http.collection_of(&dialog.root).cloned() {
            Some(c) => match ops::create_environment(&c, dialog.new_name.trim()) {
                Ok(path) => {
                    app.http.reload(&dialog.root);
                    if let Some(c) = app.http.collection_of(&dialog.root) {
                        dialog.envs = c.environments.clone();
                    }
                    dialog.new_name.clear();
                    if let Some(i) = dialog.envs.iter().position(|(_, p)| *p == path) {
                        dialog.select(i, &secrets);
                    }
                    // A collection's first environment is the one in use.
                    if dialog.envs.len() == 1 {
                        app.http
                            .environments
                            .insert(dialog.root.clone(), dialog.envs[0].0.clone());
                        for tab in &mut app.http.tabs.tabs {
                            tab.forget_context();
                        }
                    }
                }
                Err(e) => dialog.error = Some(e),
            },
            None => dialog.error = Some("The collection is gone".into()),
        }
    }
    if delete {
        dialog.confirm_delete = true;
    }
    if dialog.confirm_delete {
        let name = dialog
            .selected
            .and_then(|i| dialog.envs.get(i))
            .map(|(n, _)| n.clone())
            .unwrap_or_default();
        let shown = Confirm::new("http-env-delete", "Delete Environment")
            .kind(ConfirmKind::Danger)
            .icon(IconId::Trash)
            .message(format!("Delete the environment \"{name}\"?"))
            .detail("Its file is deleted, with the secret values kept on this machine.")
            .button("Delete", ButtonKind::Danger)
            .button("Cancel", ButtonKind::Secondary)
            .show(ctx);
        let confirmed = shown.chosen == Some(0);
        if shown.chosen.is_some() || shown.dismissed {
            dialog.confirm_delete = false;
        }
        if let Some((env_name, path)) = dialog
            .selected
            .and_then(|i| dialog.envs.get(i))
            .cloned()
            .filter(|_| confirmed)
        {
            match crate::services::file_ops::delete(&path, !cfg!(test)) {
                Ok(_) => {
                    let _ = app
                        .http
                        .secrets
                        .move_environment(&dialog.root, &env_name, None);
                    if app.http.environments.get(&dialog.root) == Some(&env_name) {
                        app.http.environments.remove(&dialog.root);
                    }
                    app.http.reload(&dialog.root);
                    if let Some(c) = app.http.collection_of(&dialog.root) {
                        dialog.envs = c.environments.clone();
                    }
                    dialog.env = None;
                    dialog.selected = None;
                    dialog.error = None;
                    dialog.dirty = false;
                    if !dialog.envs.is_empty() {
                        dialog.select(0, &secrets);
                    }
                    for tab in &mut app.http.tabs.tabs {
                        tab.forget_context();
                    }
                }
                Err(e) => dialog.error = Some(format!("Could not delete {}: {e}", path.display())),
            }
        }
    }
    app.http.env_dialog = Some(dialog);
}

// ---------------------------------------------------------------------------
// Import (19.7)

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ImportKind {
    Postman,
    /// A request from a curl command, in this folder.
    Curl(PathBuf),
}

pub(crate) struct ImportDialog {
    pub kind: ImportKind,
    /// Postman: the collection file.
    pub path: String,
    /// Postman: the folder of the new collection, in the project.
    pub location: String,
    location_edited: bool,
    pub format: usize,
    /// cURL: the command and the request's name.
    pub command: String,
    pub name: String,
    name_edited: bool,
    pub error: Option<String>,
    picker: Picker,
    focus: bool,
}

impl ImportDialog {
    pub(crate) fn new(kind: ImportKind) -> ImportDialog {
        ImportDialog {
            kind,
            path: String::new(),
            location: String::new(),
            location_edited: false,
            format: 0,
            command: String::new(),
            name: String::new(),
            name_edited: false,
            error: None,
            picker: Picker::default(),
            focus: true,
        }
    }
}

fn import_body(dialog: &mut ImportDialog, ui: &mut egui::Ui, browse: &mut bool) {
    let p = crate::design::current(ui.ctx()).palette;
    match &dialog.kind {
        ImportKind::Postman => {
            field(ui, "File", |ui| {
                let response = TextInput::new(&mut dialog.path)
                    .label("Postman collection file")
                    .hint("/path/to/collection.postman_collection.json")
                    .id_salt(("http-import", "path"))
                    .width(330.0)
                    .show(ui);
                if std::mem::take(&mut dialog.focus) {
                    response.request_focus();
                }
                if Button::new("Browse…")
                    .kind(ButtonKind::Secondary)
                    .enabled(!dialog.picker.busy())
                    .show(ui)
                    .clicked()
                {
                    *browse = true;
                }
            });
            if !dialog.location_edited {
                let stem = Path::new(dialog.path.trim())
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let stem = stem
                    .trim_end_matches(".json")
                    .trim_end_matches(".postman_collection")
                    .to_string();
                dialog.location = if stem.is_empty() {
                    String::new()
                } else {
                    format!("http/{}", phpide_http::collection::file_name_for(&stem))
                };
            }
            field(ui, "Location", |ui| {
                let response = TextInput::new(&mut dialog.location)
                    .label("Location")
                    .hint("Folder in the project, e.g. http/shop-api")
                    .id_salt(("http-import", "location"))
                    .width(330.0)
                    .show(ui);
                dialog.location_edited |= response.changed();
            });
            field(ui, "Format", |ui| {
                Select::new(
                    ("http-import", "format"),
                    &mut dialog.format,
                    &super::panel::FORMATS,
                )
                .width(330.0)
                .show(ui);
            });
            ui.label(
                egui::RichText::new(
                    "Postman v2.0/v2.1 collections: folders, requests, auth and collection variables. \
                     Scripts and tests are not imported.",
                )
                .size(typography::SMALL)
                .color(p.text_muted),
            );
        }
        ImportKind::Curl(_) => {
            ui.label(
                egui::RichText::new("curl command")
                    .size(typography::SMALL)
                    .color(p.text_secondary),
            );
            let response = ui.add(
                egui::TextEdit::multiline(&mut dialog.command)
                    .id_salt(("http-import", "curl"))
                    .code_editor()
                    .hint_text("curl -X POST https://api.example.com/users -H 'Content-Type: application/json' -d '{\"name\":\"Ana\"}'")
                    .desired_rows(6)
                    .desired_width(f32::INFINITY),
            );
            name(ui, &response, "curl command");
            if std::mem::take(&mut dialog.focus) {
                response.request_focus();
            }
            if response.changed() && !dialog.name_edited {
                dialog.name = convert::parse_curl(dialog.command.trim())
                    .map(|r| convert::default_name(&r))
                    .unwrap_or_default();
            }
            ui.add_space(space::S3);
            field(ui, "Name", |ui| {
                dialog.name_edited |= TextInput::new(&mut dialog.name)
                    .label("Request name")
                    .hint("From the command")
                    .id_salt(("http-import", "name"))
                    .width(330.0)
                    .show(ui)
                    .changed();
            });
        }
    }
    error_line(ui, &dialog.error);
}

fn submit_import(
    app: &mut PhpIdeApp,
    ctx: &egui::Context,
    dialog: &ImportDialog,
) -> Result<(), String> {
    let (root, path, message) = match &dialog.kind {
        ImportKind::Postman => {
            let file = PathBuf::from(dialog.path.trim());
            if dialog.path.trim().is_empty() {
                return Err("Choose the Postman collection file".into());
            }
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("Could not read {}: {e}", file.display()))?;
            let imported = postman::parse(&text)?;
            let dir = super::panel::collection_dir(app, &dialog.location)?;
            let format = [Format::Yaml, Format::Bru][dialog.format.min(1)];
            let c = postman::write(&dir, &imported, format)?;
            let message = format!("Imported \"{}\" from Postman", c.name);
            (c.root.clone(), c.root, message)
        }
        ImportKind::Curl(parent) => {
            let mut request = convert::parse_curl(dialog.command.trim())?;
            let name = dialog.name.trim();
            request.name = if name.is_empty() {
                convert::default_name(&request)
            } else {
                name.to_string()
            };
            let c = app
                .http
                .collection_of(parent)
                .cloned()
                .ok_or_else(|| "The collection is gone; refresh the list".to_string())?;
            let request_name = request.name.clone();
            let file = ops::create_request(&c, parent, request)?;
            (
                c.root,
                file,
                format!("Created request \"{request_name}\" from curl"),
            )
        }
    };
    app.http.reload(&root);
    app.http.select_revealed(&path);
    app.http.tree.expanded.insert(root.clone());
    app.http.status = message;
    if let Some(parent) = root.parent() {
        app.files.reload_dir(&app.jobs, ctx, parent);
    }
    app.files.reload_dir(&app.jobs, ctx, &root);
    if matches!(dialog.kind, ImportKind::Curl(_)) {
        super::open_request(app, &path);
    }
    Ok(())
}

fn import(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.import_dialog.take() else {
        return;
    };
    match dialog.picker.poll(ctx) {
        Ok(Some(path)) => dialog.path = path.display().to_string(),
        Ok(None) => {}
        Err(e) => dialog.error = Some(e),
    }
    let mut outcome = None;
    let mut browse = false;
    let (title, ok) = match dialog.kind {
        ImportKind::Postman => ("Import Postman Collection", "Import"),
        ImportKind::Curl(_) => ("New Request from cURL", "Create"),
    };
    let response = Dialog::new("http-import", title).width(560.0).show(
        ctx,
        |ui| import_body(&mut dialog, ui, &mut browse),
        |ui| {
            if Button::primary(ok).show(ui).clicked() {
                outcome = Some(true);
            }
            if Button::new("Cancel").show(ui).clicked() {
                outcome = Some(false);
            }
        },
    );
    if browse {
        let start = app.http.root().to_path_buf();
        dialog.picker.start("Postman collection", start, false);
    }
    if response.dismissed {
        outcome = Some(false);
    } else if dialog.kind == ImportKind::Postman && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        outcome = Some(true);
    }
    match outcome {
        Some(true) => {
            if let Err(e) = submit_import(app, ctx, &dialog) {
                dialog.error = Some(e);
                app.http.import_dialog = Some(dialog);
            }
        }
        Some(false) => {}
        None => app.http.import_dialog = Some(dialog),
    }
}

// ---------------------------------------------------------------------------
// Save response (19.6)

pub(crate) struct SaveDialog {
    tab: u64,
    pub path: String,
    replace: bool,
    error: Option<String>,
    picker: Picker,
}

/// A file name for a response: the URL's last segment, or "response",
/// with the extension of its type.
fn response_file_name(response: &phpide_http::client::Response) -> String {
    let ct = response.content_type().to_ascii_lowercase();
    let ext = if ct.contains("json") {
        "json"
    } else if ct.contains("html") {
        "html"
    } else if ct.contains("xml") {
        "xml"
    } else if ct.contains("png") {
        "png"
    } else if ct.contains("jpeg") {
        "jpg"
    } else if ct.contains("pdf") {
        "pdf"
    } else if ct.starts_with("text/") {
        "txt"
    } else {
        "bin"
    };
    let segment = response
        .url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let stem = Path::new(&segment)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        })
        .unwrap_or_else(|| "response".into());
    format!("{stem}.{ext}")
}

pub(crate) fn open_save_response(app: &mut PhpIdeApp, index: usize) {
    let Some(tab) = app.http.tabs.tabs.get(index) else {
        return;
    };
    let Some(Outcome::Done(exchange)) = &tab.outcome else {
        return;
    };
    let file = app.http.root().join(response_file_name(&exchange.response));
    app.http.save_dialog = Some(SaveDialog {
        tab: tab.id,
        path: file.display().to_string(),
        replace: false,
        error: None,
        picker: Picker::default(),
    });
}

fn save_response(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.save_dialog.take() else {
        return;
    };
    match dialog.picker.poll(ctx) {
        Ok(Some(path)) => {
            dialog.path = path.display().to_string();
            // The chooser asked about replacing.
            dialog.replace = true;
        }
        Ok(None) => {}
        Err(e) => dialog.error = Some(e),
    }
    let mut outcome = None;
    let mut browse = false;
    let ok = if dialog.replace && Path::new(dialog.path.trim()).exists() {
        "Replace"
    } else {
        "Save"
    };
    let response = Dialog::new("http-save-response", "Save Response to File")
        .width(560.0)
        .show(
            ctx,
            |ui| {
                field(ui, "File", |ui| {
                    if TextInput::new(&mut dialog.path)
                        .label("File")
                        .id_salt("http-save-path")
                        .width(330.0)
                        .show(ui)
                        .changed()
                    {
                        dialog.replace = false;
                    }
                    if Button::new("Browse…")
                        .kind(ButtonKind::Secondary)
                        .enabled(!dialog.picker.busy())
                        .show(ui)
                        .clicked()
                    {
                        browse = true;
                    }
                });
                error_line(ui, &dialog.error);
            },
            |ui| {
                if Button::primary(ok).show(ui).clicked() {
                    outcome = Some(true);
                }
                if Button::new("Cancel").show(ui).clicked() {
                    outcome = Some(false);
                }
            },
        );
    if browse {
        let start = PathBuf::from(dialog.path.trim());
        dialog.picker.start("Save Response", start, true);
    }
    if response.dismissed {
        outcome = Some(false);
    } else if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        outcome = Some(true);
    }
    match outcome {
        Some(true) => {
            let path = PathBuf::from(dialog.path.trim());
            // All of the body, from memory or from its temporary file.
            let body = app
                .http
                .tabs
                .tabs
                .iter()
                .find(|t| t.id == dialog.tab)
                .and_then(|t| match &t.outcome {
                    Some(Outcome::Done(exchange)) => Some(&exchange.response),
                    _ => None,
                });
            let result = match body {
                None => Err("The response is gone".to_string()),
                Some(_) if dialog.path.trim().is_empty() => Err("Enter a file".to_string()),
                Some(_) if path.is_dir() => Err(format!("{} is a folder", path.display())),
                Some(_) if path.exists() && !dialog.replace => {
                    dialog.replace = true;
                    Err(format!(
                        "{} exists. Click Replace to write over it.",
                        path.display()
                    ))
                }
                Some(response) => path
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|_| response.save_body(&path))
                    .map(|_| response.body_size() as usize)
                    .map_err(|e| format!("Could not write {}: {e}", path.display())),
            };
            match result {
                Ok(bytes) => {
                    let message = format!(
                        "Saved {} to {}",
                        super::response_view::human_size(bytes),
                        path.display()
                    );
                    if let Some(tab) = app.http.tabs.tabs.iter_mut().find(|t| t.id == dialog.tab) {
                        tab.status = message.clone();
                    }
                    app.http.status = message;
                    if let Some(parent) = path.parent() {
                        app.files.reload_dir(&app.jobs, ctx, parent);
                    }
                }
                Err(e) => {
                    dialog.error = Some(e);
                    app.http.save_dialog = Some(dialog);
                }
            }
        }
        Some(false) => {}
        None => app.http.save_dialog = Some(dialog),
    }
}

// ---------------------------------------------------------------------------
// Export Documentation

const DOC_FORMATS: [&str; 2] = ["HTML page", "Markdown"];

/// Export Documentation of a collection or a folder: every request with its
/// docs, parameters, headers, body and saved examples, in one file.
pub(crate) struct ExportDocsDialog {
    root: PathBuf,
    at: PathBuf,
    title: String,
    format: usize,
    path: String,
    replace: bool,
    error: Option<String>,
    picker: Picker,
}

fn file_slug(text: &str) -> String {
    let slug: String = text
        .chars()
        .flat_map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().collect::<Vec<_>>()
            } else {
                vec!['-']
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "api".into()
    } else {
        slug
    }
}

fn doc_extension(format: usize) -> &'static str {
    if format == 0 {
        "html"
    } else {
        "md"
    }
}

pub(crate) fn open_export_docs(app: &mut PhpIdeApp, at: &Path) {
    let Some(c) = app.http.collection_of(at) else {
        return;
    };
    let name = if at == c.root {
        c.name.clone()
    } else {
        let folder = c.entry(at).map(|e| e.name()).unwrap_or_default();
        format!("{} {folder}", c.name)
    };
    let title = if at == c.root {
        format!("Export Documentation: {}", c.name)
    } else {
        format!(
            "Export Documentation: {}",
            c.entry(at).map(|e| e.name()).unwrap_or_default()
        )
    };
    let path = app
        .http
        .root()
        .join("docs")
        .join(format!("{}.html", file_slug(&name)));
    app.http.export_dialog = Some(ExportDocsDialog {
        root: c.root.clone(),
        at: at.to_path_buf(),
        title,
        format: 0,
        path: path.display().to_string(),
        replace: false,
        error: None,
        picker: Picker::default(),
    });
}

fn export_docs(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.export_dialog.take() else {
        return;
    };
    match dialog.picker.poll(ctx) {
        Ok(Some(path)) => {
            dialog.path = path.display().to_string();
            dialog.replace = true;
        }
        Ok(None) => {}
        Err(e) => dialog.error = Some(e),
    }
    let p = crate::design::current(ctx).palette;
    let mut outcome = None;
    let mut browse = false;
    let ok = if dialog.replace && Path::new(dialog.path.trim()).exists() {
        "Replace"
    } else {
        "Export"
    };
    let response = Dialog::new("http-export-docs", dialog.title.clone())
        .width(600.0)
        .show(
            ctx,
            |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "Every request with its docs, parameters, headers, auth, body and saved examples.",
                        )
                        .color(p.text_secondary),
                    )
                    .wrap(),
                );
                ui.add_space(space::S4);
                field(ui, "Format", |ui| {
                    let before = dialog.format;
                    let response =
                        Select::new("http-export-format", &mut dialog.format, &DOC_FORMATS)
                            .width(200.0)
                            .show(ui);
                    name(ui, &response, "Documentation format");
                    if dialog.format != before {
                        // The file follows the format.
                        let path = PathBuf::from(dialog.path.trim())
                            .with_extension(doc_extension(dialog.format));
                        dialog.path = path.display().to_string();
                        dialog.replace = false;
                    }
                });
                field(ui, "File", |ui| {
                    let width = ui.available_width() - 110.0;
                    if TextInput::new(&mut dialog.path)
                        .label("Documentation file")
                        .id_salt("http-export-path")
                        .width(width)
                        .show(ui)
                        .changed()
                    {
                        dialog.replace = false;
                    }
                    if Button::new("Browse…")
                        .kind(ButtonKind::Secondary)
                        .enabled(!dialog.picker.busy())
                        .show(ui)
                        .clicked()
                    {
                        browse = true;
                    }
                });
                error_line(ui, &dialog.error);
            },
            |ui| {
                if Button::primary(ok).icon(IconId::Export).show(ui).clicked() {
                    outcome = Some(true);
                }
                if Button::new("Cancel").show(ui).clicked() {
                    outcome = Some(false);
                }
            },
        );
    if browse {
        let start = PathBuf::from(dialog.path.trim());
        dialog.picker.start("Export Documentation", start, true);
    }
    if response.dismissed {
        outcome = Some(false);
    }
    match outcome {
        Some(true) => {
            let path = PathBuf::from(dialog.path.trim());
            let result = (|| {
                if dialog.path.trim().is_empty() {
                    return Err("Enter a file".to_string());
                }
                if path.is_dir() {
                    return Err(format!("{} is a folder", path.display()));
                }
                if path.exists() && !dialog.replace {
                    dialog.replace = true;
                    return Err(format!(
                        "{} exists. Click Replace to write over it.",
                        path.display()
                    ));
                }
                let c = Collection::load(&dialog.root).ok_or("The collection is gone")?;
                let text = if dialog.format == 0 {
                    phpide_http::docs::html(&c, &dialog.at)?
                } else {
                    phpide_http::docs::markdown(&c, &dialog.at)?
                };
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|_| phpide_core::fsutil::write_atomic(&path, text.as_bytes()))
                    .map_err(|e| format!("Could not write {}: {e}", path.display()))
            })();
            match result {
                Ok(()) => {
                    app.http.status = format!("Documentation exported to {}", path.display());
                    if let Some(parent) = path.parent() {
                        app.files.reload_dir(&app.jobs, ctx, parent);
                    }
                    // Shown where it is read: Markdown in the editor, the
                    // page in the browser.
                    if dialog.format == 0 {
                        if !cfg!(test) {
                            let url = format!("file://{}", path.display());
                            if let Err(e) = crate::services::desktop::open_url(&url) {
                                app.http.status = format!("Exported to {}; {e}", path.display());
                            }
                        }
                    } else {
                        app.open_file_tab(&path, false);
                    }
                }
                Err(e) => {
                    dialog.error = Some(e);
                    app.http.export_dialog = Some(dialog);
                }
            }
        }
        Some(false) => {}
        None => app.http.export_dialog = Some(dialog),
    }
}

/// Draws the open HTTP Client dialogs (every frame, whether or not the
/// tool window shows).
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    environments(app, ctx);
    import(app, ctx);
    save_response(app, ctx);
    export_docs(app, ctx);
    super::confirm_delete_example(app, ctx);
    super::settings::show(app, ctx);
    super::transport::show(app, ctx);
    super::runner_dialog::show(app, ctx);
    super::runner_dialog::poll_export(app, ctx);
}
