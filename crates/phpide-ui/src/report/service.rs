//! Service of the Report a Problem dialog: gathers the facts it starts
//! from (version, system, installation, PHP language server, log lines or
//! the crash report) and runs its effects (the browser, the clipboard).

use std::path::Path;

use eframe::egui;

use super::state::{Facts, Kind, ReportDialog, LOG_LINES};
use super::update::Effect;
use super::view;
use crate::modeler::mvu::Router;
use crate::PhpIdeApp;

impl PhpIdeApp {
    /// Help › Report a Problem…, or the crash notice's button with the
    /// report it shows (`crash_report`).
    pub(crate) fn open_report(&mut self, kind: Kind, crash_report: Option<&Path>) {
        let facts = facts(self, crash_report);
        self.recovery.report = Some(ReportDialog::new(kind, facts));
    }
}

/// Draws the dialog, when open, and runs what its actions asked for.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.recovery.report.take() else {
        return;
    };
    let actions = view::show(&dialog, ctx);
    let mut router = Router::default();
    router.actions(&mut dialog, actions);
    let mut open = true;
    for effect in router.take() {
        match effect {
            Effect::OpenUrl(url) => {
                if let Err(error) = open_url(&url) {
                    app.ws.message = error;
                }
            }
            Effect::Copy(text) => ctx.copy_text(text),
            Effect::Close => open = false,
        }
    }
    if open {
        app.recovery.report = Some(dialog);
    }
}

fn facts(app: &PhpIdeApp, crash_report: Option<&Path>) -> Facts {
    let log = crate::app_recovery::recent_lines().lines();
    let skip = log.len().saturating_sub(LOG_LINES);
    Facts {
        version: crate::VERSION.to_string(),
        install: install_kind().to_string(),
        system: system(),
        php_server: match &app.lsp {
            Some(_) => app.lsp_name.clone(),
            None => "none running".to_string(),
        },
        log: log[skip..].to_vec(),
        crash: crash_report.and_then(|path| std::fs::read_to_string(path).ok()),
    }
}

/// How this copy was installed, as the issue forms name it.
fn install_kind() -> &'static str {
    if std::env::var_os("APPIMAGE").is_some() {
        "AppImage"
    } else if std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists() {
        "Flatpak"
    } else if std::env::current_exe().is_ok_and(|exe| exe.starts_with("/usr")) {
        ".deb"
    } else {
        "Built from source"
    }
}

/// "Ubuntu 26.04 LTS, GNOME on wayland": distribution, desktop, session.
fn system() -> String {
    let distribution = phpide_core::diag::os_release().unwrap_or_else(|| "Linux".to_string());
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    match (var("XDG_CURRENT_DESKTOP"), var("XDG_SESSION_TYPE")) {
        (Some(desktop), Some(session)) => format!("{distribution}, {desktop} on {session}"),
        (Some(desktop), None) => format!("{distribution}, {desktop}"),
        (None, Some(session)) => format!("{distribution}, {session}"),
        (None, None) => distribution,
    }
}

#[cfg(not(test))]
fn open_url(url: &str) -> Result<(), String> {
    crate::services::desktop::open_url(url)
}

#[cfg(test)]
thread_local! {
    /// The URLs a test would have opened in the browser.
    pub(crate) static OPENED: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests record the URL instead of starting a browser.
#[cfg(test)]
fn open_url(url: &str) -> Result<(), String> {
    OPENED.with(|opened| opened.borrow_mut().push(url.to_string()));
    Ok(())
}
