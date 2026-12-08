//! A collection's session (L-27) and Bruno's global environments (L-29):
//! the Session dialog shows and clears what the IDE keeps for a collection
//! between its runs — cookies, OAuth 2 tokens, runtime variables and the
//! environment values scripts set — and its "Verify TLS" and script
//! limits; the Global Environments dialog edits the environments every
//! collection sees and picks the active one.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use eframe::egui;
use phpide_http::globals::GlobalEnvironments;
use phpide_http::model::Environment;
use phpide_http::script::Limits;
use phpide_icons::IconId;

use super::dialogs::env_vars;
use super::request_view::{label, tick, Columns};
use crate::design::components::{
    footer_left, Button, ButtonKind, Checkbox, Confirm, ConfirmKind, Dialog, IconButton, ListRow,
    TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Cookies,
    Tokens,
    Variables,
    Settings,
}

const SECTIONS: [(Section, &str); 4] = [
    (Section::Cookies, "Cookies"),
    (Section::Tokens, "OAuth 2 Tokens"),
    (Section::Variables, "Variables"),
    (Section::Settings, "Settings"),
];

pub(crate) struct SessionDialog {
    pub root: PathBuf,
    pub section: Section,
    timeout: String,
    memory: String,
    error: Option<String>,
}

impl SessionDialog {
    pub(crate) fn new(root: &Path) -> SessionDialog {
        SessionDialog {
            root: root.to_path_buf(),
            section: Section::Cookies,
            timeout: String::new(),
            memory: String::new(),
            error: None,
        }
    }
}

/// "in 5 min", "expired", "session"…
fn expiry(at: Option<SystemTime>, none: &str) -> String {
    let Some(at) = at else {
        return none.to_string();
    };
    match at.duration_since(SystemTime::now()) {
        Err(_) => "expired".into(),
        Ok(left) if left < Duration::from_secs(120) => format!("in {} s", left.as_secs()),
        Ok(left) if left < Duration::from_secs(7200) => format!("in {} min", left.as_secs() / 60),
        Ok(left) if left < Duration::from_secs(172_800) => {
            format!("in {} h", left.as_secs() / 3600)
        }
        Ok(left) => format!("in {} days", left.as_secs() / 86_400),
    }
}

fn muted(ui: &mut egui::Ui, text: &str) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        egui::RichText::new(text)
            .size(typography::SMALL)
            .color(p.text_muted),
    );
}

/// What a click in the dialog asks for.
enum Do {
    DeleteCookie(String, String, String),
    ClearCookies,
    DeleteToken(String),
    ClearTokens,
    ClearRuntime,
    ClearEnv,
    VerifyTls(bool),
    Limits,
    DefaultLimits,
}

pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    session_dialog(app, ctx);
    globals_dialog(app, ctx);
}

fn session_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.session_dialog.take() else {
        return;
    };
    let root = dialog.root.clone();
    let Some(name) = app.http.label_of(&root) else {
        return;
    };
    // A copy of what the session has now.
    let (cookies, tokens, runtime, env, verify, limits) = {
        let session = app.http.session.clone();
        let mut s = match session.lock() {
            Ok(s) => s,
            Err(e) => e.into_inner(),
        };
        let jar = s.jar(&root);
        let cookies: Vec<phpide_http::cookies::Cookie> = jar
            .lock()
            .map(|j| j.cookies().into_iter().cloned().collect())
            .unwrap_or_default();
        (
            cookies,
            s.tokens_of(&root),
            s.runtime(&root),
            s.all_env_changes(&root),
            s.verify_tls(&root),
            s.limits(&root),
        )
    };
    if dialog.timeout.is_empty() && dialog.memory.is_empty() {
        dialog.timeout = format!("{}", limits.timeout.as_secs_f64());
        dialog.memory = (limits.memory >> 20).to_string();
    }
    let p = crate::design::current(ctx).palette;
    let mut todo: Vec<Do> = Vec::new();
    let mut footer: Vec<Do> = Vec::new();
    let section = dialog.section;
    let mut close = false;
    let response = Dialog::new("http-session", format!("Session of {name}"))
        .width(760.0)
        .show(
            ctx,
            |ui| {
                ui.horizontal(|ui| {
                    for (section, text) in SECTIONS {
                        if ui
                            .selectable_label(dialog.section == section, text)
                            .clicked()
                        {
                            dialog.section = section;
                        }
                    }
                });
                ui.add_space(space::S3);
                egui::ScrollArea::vertical()
                    .id_salt("http-session-body")
                    .min_scrolled_height(360.0)
                    .max_height(360.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match dialog.section {
                        Section::Cookies => {
                            label(
                                ui,
                                "Cookies the collection's requests got, sent back to matching requests (kept by the IDE until they expire)",
                            );
                            if cookies.is_empty() {
                                muted(ui, "No cookies");
                            }
                            let columns = Columns::new(ui, 260.0, 0.0, 1);
                            for c in &cookies {
                                Columns::row(ui, |ui| {
                                    ui.add_sized(
                                        [columns.name, 20.0],
                                        egui::Label::new(format!("{} · {}{}", c.name, c.domain, c.path)).truncate(),
                                    );
                                    ui.add_sized(
                                        [columns.value, 20.0],
                                        egui::Label::new(format!(
                                            "{}  ({})",
                                            c.value,
                                            expiry(c.expires, "session")
                                        ))
                                        .truncate(),
                                    );
                                    if IconButton::new(IconId::Trash, format!("Delete cookie {}", c.name))
                                        .show(ui)
                                        .clicked()
                                    {
                                        todo.push(Do::DeleteCookie(c.domain.clone(), c.path.clone(), c.name.clone()));
                                    }
                                });
                            }
                        }
                        Section::Tokens => {
                            label(
                                ui,
                                &format!(
                                    "OAuth 2 tokens of the collection's requests, kept with the project's secrets ({})",
                                    phpide_http::secrets::LOCAL_FILE
                                ),
                            );
                            if tokens.is_empty() {
                                muted(ui, "No tokens");
                            }
                            for (key, token) in &tokens {
                                // root|grant|url|client|scope|user
                                let parts: Vec<&str> = key.split('|').collect();
                                let what = format!(
                                    "{} · {}",
                                    phpide_http::oauth2::grant_label(parts.get(1).copied().unwrap_or_default()),
                                    parts.get(2).copied().unwrap_or_default()
                                );
                                ui.horizontal(|ui| {
                                    let shown: String = token.access_token.chars().take(8).collect();
                                    ListRow::new(what)
                                        .icon(IconId::Key, p.accent)
                                        .detail(format!("{shown}… · expires {}", expiry(token.expires_at, "never")))
                                        .show(ui);
                                    if IconButton::new(IconId::Trash, "Delete token")
                                        .show(ui)
                                        .clicked()
                                    {
                                        todo.push(Do::DeleteToken(key.clone()));
                                    }
                                });
                            }
                        }
                        Section::Variables => {
                            label(ui, "Runtime variables (bru.setVar, vars:post-response)");
                            if runtime.is_empty() {
                                muted(ui, "No runtime variables");
                            }
                            for (k, v) in &runtime {
                                ui.add(
                                    egui::Label::new(format!("{k} = {}", phpide_http::exec::var_text(v)))
                                        .truncate(),
                                );
                            }
                            ui.add_space(space::S4);
                            label(
                                ui,
                                "Environment values set by scripts (bru.setEnvVar without persist; with persist they go to the environment's file)",
                            );
                            if env.is_empty() {
                                muted(ui, "None");
                            }
                            for (env_name, vars) in &env {
                                for (k, v) in vars {
                                    let text = match v {
                                        Some(v) => format!("{env_name} › {k} = {}", phpide_http::exec::var_text(v)),
                                        None => format!("{env_name} › {k} (deleted)"),
                                    };
                                    ui.add(egui::Label::new(text).truncate());
                                }
                            }
                        }
                        Section::Settings => {
                            label(ui, "Every request of the collection");
                            let mut on = verify;
                            if Checkbox::new(&mut on, "Verify TLS certificates")
                                .show(ui)
                                .changed()
                            {
                                todo.push(Do::VerifyTls(on));
                            }
                            ui.add_space(space::S4);
                            label(
                                ui,
                                "Scripts: what each phase (before the request, after the response) may use",
                            );
                            ui.horizontal(|ui| {
                                ui.label("Time (s)");
                                TextInput::new(&mut dialog.timeout)
                                    .label("Script time limit (s)")
                                    .id_salt("http-session-timeout")
                                    .width(80.0)
                                    .show(ui);
                                ui.add_space(space::S4);
                                ui.label("Memory (MiB)");
                                TextInput::new(&mut dialog.memory)
                                    .label("Script memory limit (MiB)")
                                    .id_salt("http-session-memory")
                                    .width(80.0)
                                    .show(ui);
                                if Button::new("Apply").kind(ButtonKind::Secondary).show(ui).clicked() {
                                    todo.push(Do::Limits);
                                }
                                if Button::new("Defaults").kind(ButtonKind::Secondary).show(ui).clicked() {
                                    todo.push(Do::DefaultLimits);
                                }
                            });
                            muted(ui, "Bruno's: 30 s and 256 MiB. Timers and requests the scripts leave running are waited for, within the time.");
                        }
                    });
                if let Some(e) = &dialog.error {
                    ui.add_space(space::S3);
                    ui.label(egui::RichText::new(e).color(p.error));
                }
            },
            |ui| {
                if Button::primary("Close").show(ui).clicked() {
                    close = true;
                }
                footer_left(ui, |ui| match section {
                    Section::Cookies => {
                        if Button::new("Clear Cookies")
                            .icon(IconId::Trash)
                            .kind(ButtonKind::Danger)
                            .enabled(!cookies.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            footer.push(Do::ClearCookies);
                        }
                    }
                    Section::Tokens => {
                        if Button::new("Clear Tokens")
                            .icon(IconId::Trash)
                            .kind(ButtonKind::Danger)
                            .enabled(!tokens.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            footer.push(Do::ClearTokens);
                        }
                    }
                    Section::Variables => {
                        if Button::new("Clear Runtime Variables")
                            .kind(ButtonKind::Secondary)
                            .enabled(!runtime.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            footer.push(Do::ClearRuntime);
                        }
                        if Button::new("Clear Script Values")
                            .kind(ButtonKind::Secondary)
                            .enabled(!env.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            footer.push(Do::ClearEnv);
                        }
                    }
                    Section::Settings => {}
                });
            },
        );
    if close || response.dismissed {
        return;
    }
    todo.extend(footer);
    let session = app.http.session.clone();
    let mut s = match session.lock() {
        Ok(s) => s,
        Err(e) => e.into_inner(),
    };
    for action in todo {
        match action {
            Do::DeleteCookie(domain, path, name) => {
                if let Ok(mut jar) = s.jar(&root).lock() {
                    let kept: Vec<_> = jar
                        .cookies()
                        .into_iter()
                        .filter(|c| !(c.domain == domain && c.path == path && c.name == name))
                        .cloned()
                        .collect();
                    jar.clear();
                    for c in kept {
                        jar.insert(c);
                    }
                }
                let _ = s.save(&root);
            }
            Do::ClearCookies => {
                if let Ok(mut jar) = s.jar(&root).lock() {
                    jar.clear();
                }
                let _ = s.save(&root);
            }
            Do::DeleteToken(key) => s.remove_token(&root, &key),
            Do::ClearTokens => s.clear_tokens(&root),
            Do::ClearRuntime => s.clear_runtime(&root),
            Do::ClearEnv => s.clear_env_changes(&root),
            Do::VerifyTls(on) => s.set_verify_tls(&root, on),
            Do::Limits => {
                let timeout = dialog.timeout.trim().replace(',', ".").parse::<f64>();
                let memory = dialog.memory.trim().parse::<u64>();
                match (timeout, memory) {
                    (Ok(t), Ok(m)) if t > 0.0 && t <= 3600.0 && (8..=4096).contains(&m) => {
                        s.set_limits(
                            &root,
                            Limits {
                                timeout: Duration::from_secs_f64(t),
                                memory: (m as usize) << 20,
                            },
                        );
                        dialog.error = None;
                    }
                    _ => {
                        dialog.error =
                            Some("The time is 0.1 to 3600 s and the memory 8 to 4096 MiB".into())
                    }
                }
            }
            Do::DefaultLimits => {
                s.set_limits(&root, Limits::default());
                dialog.timeout.clear();
                dialog.memory.clear();
                dialog.error = None;
            }
        }
    }
    drop(s);
    app.http.session_dialog = Some(dialog);
}

// ---------------------------------------------------------------------------
// Global environments

pub(crate) struct GlobalsDialog {
    pub globals: GlobalEnvironments,
    pub selected: Option<usize>,
    new_name: String,
    dirty: bool,
    confirm_delete: bool,
    error: Option<String>,
}

impl GlobalsDialog {
    pub(crate) fn new(globals: GlobalEnvironments) -> GlobalsDialog {
        let selected = globals
            .active
            .as_ref()
            .and_then(|a| globals.environments.iter().position(|e| &e.name == a))
            .or((!globals.environments.is_empty()).then_some(0));
        GlobalsDialog {
            globals,
            selected,
            new_name: String::new(),
            dirty: false,
            confirm_delete: false,
            error: None,
        }
    }
}

fn save_globals(app: &mut PhpIdeApp, dialog: &mut GlobalsDialog) -> Result<(), String> {
    let mut names = std::collections::BTreeSet::new();
    for env in &mut dialog.globals.environments {
        env.name = env.name.trim().to_string();
        if env.name.is_empty() {
            return Err("Every global environment needs a name".into());
        }
        if !names.insert(env.name.clone()) {
            return Err(format!("The global environment {} appears twice", env.name));
        }
        env.vars
            .retain(|v| !v.name.trim().is_empty() || !v.value.is_empty());
        for v in &mut env.vars {
            v.name = v.name.trim().to_string();
            if v.name.is_empty() {
                return Err(format!("A variable of {} has no name", env.name));
            }
        }
    }
    if let Some(active) = &dialog.globals.active {
        if !names.contains(active) {
            dialog.globals.active = None;
        }
    }
    let session = app.http.session.clone();
    let mut s = match session.lock() {
        Ok(s) => s,
        Err(e) => e.into_inner(),
    };
    s.globals = dialog.globals.clone();
    s.save_globals()?;
    drop(s);
    dialog.dirty = false;
    for tab in &mut app.http.tabs.tabs {
        tab.forget_context();
    }
    app.http.status = "Global environments saved".into();
    Ok(())
}

fn globals_dialog(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.globals_dialog.take() else {
        return;
    };
    let p = crate::design::current(ctx).palette;
    let mut save = false;
    let mut cancel = false;
    let mut create = false;
    let mut delete = false;
    let has_selected = dialog.selected.is_some();
    let response = Dialog::new("http-global-environments", "Global Environments")
        .width(820.0)
        .show(
            ctx,
            |ui| {
                let height = 400.0;
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(200.0);
                        ui.set_height(height);
                        let active = dialog.globals.active.clone();
                        for (i, env) in dialog.globals.environments.iter().enumerate() {
                            let mut row = ListRow::new(&env.name)
                                .icon(IconId::Variable, p.accent)
                                .selected(dialog.selected == Some(i));
                            if active.as_deref() == Some(env.name.as_str()) {
                                row = row.trailing("active");
                            }
                            if row.show(ui).clicked() {
                                dialog.selected = Some(i);
                            }
                        }
                        if dialog.globals.environments.is_empty() {
                            ui.label(egui::RichText::new("No global environments yet").color(p.text_muted));
                        }
                        ui.add_space(space::S4);
                        let input = TextInput::new(&mut dialog.new_name)
                            .label("New global environment name")
                            .hint("New global environment")
                            .id_salt("http-global-new")
                            .width(200.0)
                            .show(ui);
                        if input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            create = true;
                        }
                        ui.add_space(space::S2);
                        if Button::new("Add Global Environment")
                            .icon(IconId::Plus)
                            .kind(ButtonKind::Secondary)
                            .enabled(!dialog.new_name.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            create = true;
                        }
                    });
                    ui.add_space(space::S4);
                    ui.vertical(|ui| {
                        ui.set_height(height);
                        let Some(i) = dialog.selected.filter(|i| *i < dialog.globals.environments.len()) else {
                            ui.label(
                                egui::RichText::new("Global environments hold variables every collection sees (below the collection's own), and bru.getGlobalEnvVar/setGlobalEnvVar reach them.")
                                    .color(p.text_muted),
                            );
                            return;
                        };
                        let active = dialog.globals.active.as_deref() == Some(dialog.globals.environments[i].name.as_str());
                        let env: &mut Environment = &mut dialog.globals.environments[i];
                        ui.horizontal(|ui| {
                            dialog.dirty |= TextInput::new(&mut env.name)
                                .label("Global environment name")
                                .id_salt("http-global-rename")
                                .width(240.0)
                                .show(ui)
                                .changed();
                            let mut on = active;
                            if tick(ui, &mut on, "Active global environment") {
                                dialog.globals.active = on.then(|| env.name.clone());
                                dialog.dirty = true;
                            }
                            ui.label("Active");
                        });
                        ui.add_space(space::S3);
                        egui::ScrollArea::vertical()
                            .id_salt("http-global-vars")
                            .max_height(height - 80.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                dialog.dirty |= env_vars(ui, env);
                            });
                        ui.add_space(space::S2);
                        muted(ui, "Kept by the IDE for every project (secret values too, readable by your user only).");
                    });
                });
                if let Some(e) = &dialog.error {
                    ui.add_space(space::S3);
                    ui.label(egui::RichText::new(e).color(p.error));
                }
            },
            |ui| {
                if Button::primary("Save").show(ui).clicked() {
                    save = true;
                }
                if Button::new("Cancel").show(ui).clicked() {
                    cancel = true;
                }
                if has_selected {
                    footer_left(ui, |ui| {
                        if Button::new("Delete Global Environment")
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
    if cancel || (response.dismissed && !dialog.dirty && !dialog.confirm_delete) {
        return;
    }
    if create {
        let name = dialog.new_name.trim().to_string();
        if dialog.globals.environments.iter().any(|e| e.name == name) {
            dialog.error = Some(format!("The global environment \"{name}\" already exists"));
        } else {
            dialog.globals.environments.push(Environment {
                name,
                ..Environment::default()
            });
            dialog.selected = Some(dialog.globals.environments.len() - 1);
            if dialog.globals.environments.len() == 1 {
                dialog.globals.active = Some(dialog.globals.environments[0].name.clone());
            }
            dialog.new_name.clear();
            dialog.dirty = true;
            dialog.error = None;
        }
    }
    if delete {
        dialog.confirm_delete = true;
    }
    if dialog.confirm_delete {
        let name = dialog
            .selected
            .and_then(|i| dialog.globals.environments.get(i))
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let shown = Confirm::new("http-global-delete", "Delete Global Environment")
            .kind(ConfirmKind::Danger)
            .icon(IconId::Trash)
            .message(format!("Delete the global environment \"{name}\"?"))
            .button("Delete", ButtonKind::Danger)
            .button("Cancel", ButtonKind::Secondary)
            .show(ctx);
        if shown.chosen == Some(0) {
            if let Some(i) = dialog.selected {
                dialog.globals.environments.remove(i);
                if dialog.globals.active.as_deref() == Some(name.as_str()) {
                    dialog.globals.active = None;
                }
                dialog.selected = (!dialog.globals.environments.is_empty()).then_some(0);
                dialog.dirty = true;
            }
        }
        if shown.chosen.is_some() || shown.dismissed {
            dialog.confirm_delete = false;
        }
    }
    if save || (response.dismissed && dialog.dirty) {
        match save_globals(app, &mut dialog) {
            Ok(()) => return,
            Err(e) => dialog.error = Some(e),
        }
    }
    app.http.globals_dialog = Some(dialog);
}
