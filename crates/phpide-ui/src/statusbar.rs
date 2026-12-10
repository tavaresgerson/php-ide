//! Status bar e Navigation Bar (REQUISITOS 1.1/1.3): eventos, Processes,
//! widgets do editor/PHP/VCS/debug e caminho do arquivo na New UI.

use eframe::egui;

use crate::design::components::{
    menu_item, menu_radio_item, menu_separator, menu_submenu, StatusItem, Tone,
};
use crate::toolwindows::ToolWindow;
use crate::PhpIdeApp;
use encoding::encoding_widget;
use phpide_icons::IconId;

mod encoding;

/// Draws a status bar item under an id of its own. Items appear and
/// disappear before others ("Indexing…", progress of save actions, the Git
/// branch), which would shift the automatic ids of the items after them:
/// a click in that frame would be lost, and an open menu would close (P-22).
fn item<R>(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let id = egui::Id::new(("status-bar-item", name));
    ui.scope_builder(egui::UiBuilder::new().id(id), add).inner
}

/// The menu of a status bar item, under an id of its own too (see [`item`]).
fn item_menu<'a>(
    response: &'a egui::Response,
    name: impl std::hash::Hash + std::fmt::Debug,
) -> egui::Popup<'a> {
    egui::Popup::menu(response).id(egui::Id::new(("status-bar-menu", name)))
}

const PHP_LEVELS: [&str; 8] = ["5.3", "7.0", "7.4", "8.0", "8.1", "8.2", "8.3", "8.4"];
const INDENTS: [&str; 4] = ["2 spaces", "4 spaces", "8 spaces", "Tab"];

pub fn status_bar(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let navigation_bottom = app.settings.navigation_bar == "Bottom";
    egui::Panel::bottom("status").show(ui, |ui| {
        crate::design::components::ghost_controls(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if app.files.indexing() {
                item(ui, "indexing", |ui| {
                    crate::design::components::Spinner::show(ui, 14.0);
                    StatusItem::new("Indexing…").show(ui);
                });
            }
            let msg = app.ws.message.clone();
            let message = if msg.is_empty() {
                "Ready".to_string()
            } else {
                msg
            };
            let tone = match crate::notifications::classify(&message) {
                Tone::Info => Tone::Neutral,
                tone => tone,
            };
            let icon = if tone == Tone::Neutral {
                IconId::Notifications
            } else {
                tone.icon()
            };
            let max_width = (ui.available_width() * 0.45).max(120.0);
            let clicked = item(ui, "message", |ui| {
                StatusItem::new(message)
                    .icon(icon)
                    .max_width(max_width)
                    .tone(tone)
                    .tooltip("Event Log — Notifications")
                    .show(ui)
                    .clicked()
            });
            if clicked {
                app.tw.toggle(ToolWindow::Notifications);
            }
            // The active file's problems by severity (UI-ED-006-03); a
            // click opens Problems on this file.
            let active = app.ws.active_buffer().and_then(|b| b.path.clone());
            let insp = crate::lens::InspectionsSummary::of(
                app.ws
                    .current_diagnostics()
                    .filter(|d| active.as_deref() == Some(d.path.as_path())),
            )
            .label();
            if !insp.is_empty()
                && item(ui, "inspections", |ui| {
                    StatusItem::new(insp)
                        .icon(IconId::Problems)
                        .tooltip("Inspections — open Problems for this file")
                        .show(ui)
                        .clicked()
                })
            {
                app.problems_scope = 1;
                app.tw.toggle(ToolWindow::Problems);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                item(ui, "memory", |ui| memory_widget(app, ui));
                let frontend = app
                    .ws
                    .active_buffer()
                    .and_then(|b| b.path.clone())
                    .filter(|p| crate::fe_servers::is_frontend_file(p));
                item(ui, "language-server", |ui| match frontend {
                    Some(path) => frontend_server_widget(app, ui, &path),
                    None => language_server_widget(app, ui),
                });
                item(ui, "save-actions", |ui| save_actions_widget(app, ui));
                item(ui, "imports", |ui| imports_widget(app, ui));
                item(ui, "fe-install", |ui| fe_install_widget(app, ui));
                item(ui, "debug-listen", |ui| debug_listen_widget(app, ui));
                item(ui, "readonly", |ui| readonly_widget(app, ui));
                item(ui, "branch", |ui| branch_widget(app, ui));
                item(ui, "indent", |ui| indent_widget(app, ui));
                item(ui, "encoding", |ui| encoding_widget(app, ui));
                item(ui, "line-ending", |ui| line_ending_widget(app, ui));
                item(ui, "caret", |ui| caret_widget(app, ui));
                item(ui, "file-type", |ui| file_type_widget(app, ui));
                item(ui, "php-level", |ui| php_level_widget(app, ui));
            });
        });
        if navigation_bottom {
            ui.separator();
            navigation_bar_contents(app, ui);
        }
    });
}

pub fn navigation_bar_top(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    if app.settings.navigation_bar != "Top" {
        return;
    }
    egui::Panel::top("navigation-bar-top").show(ui, |ui| {
        navigation_bar_contents(app, ui);
    });
}

fn navigation_bar_contents(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let root = app.ws.root.clone();
    let path = app
        .ws
        .active_buffer()
        .and_then(|buffer| buffer.path.clone());
    let trail = app.structure_trail();
    // One line that never wraps: the bar keeps its height, so the editor
    // above it never moves.
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Project:").weak());
        if ui
            .link(
                root.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.display().to_string()),
            )
            .clicked()
        {
            app.tw.set_visible(ToolWindow::Project, true);
        }
        if let Some(path) = path.as_ref().filter(|path| app.db.sql.is_console(path)) {
            // A database console lives in the user's data folder: its data
            // source names it, not that path.
            ui.label(egui::RichText::new("›").weak());
            ui.label(egui::RichText::new("Database Consoles").weak());
            ui.label(egui::RichText::new("›").weak());
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.label(name);
        } else if let Some(path) = path {
            // Each segment lists its folder: pick a file to open (RF-SEL-11).
            let relative = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
            let mut dir = root.clone();
            for component in relative.components() {
                ui.label(egui::RichText::new("›").weak());
                let name = component.as_os_str().to_string_lossy().into_owned();
                let parent = dir.clone();
                dir = dir.join(&name);
                let is_last = dir == path;
                let response = ui.add(
                    egui::Button::new(egui::RichText::new(&name).color(if is_last {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    }))
                    .frame(false),
                );
                item_menu(&response, ("navigation", &dir)).show(|ui| {
                    folder_menu(app, ui, &parent, &dir);
                });
            }
        }
        // Then the declarations around the caret (class, method…).
        for (label, line) in trail {
            ui.label(egui::RichText::new("›").weak());
            if ui
                .add(egui::Button::new(egui::RichText::new(label).weak()).frame(false))
                .clicked()
            {
                if let Some(buf) = app.ws.active_buffer_mut() {
                    buf.request_cursor(line, 0);
                }
                app.editors.request_focus();
            }
        }
    });
}

/// File type of the active file, with a menu to force another one
/// (RF-HL-04) or associate the extension with it (RF-HL-02).
fn file_type_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(buffer) = app.ws.active_buffer() else {
        return;
    };
    let Some(path) = buffer.path.clone() else {
        return;
    };
    let detected = app.editors.detect(buffer);
    let overridden = app.file_type_override(&path).is_some();
    let current = detected.name().to_string();
    let response = StatusItem::new(current.clone())
        .tooltip("File type: highlighting and language support")
        .show(ui);
    item_menu(&response, "file-type").show(|ui| {
        ui.set_min_width(180.0);
        ui.label(egui::RichText::new("File type of this file").weak().small());
        if menu_radio_item(ui, "Auto-detect", !overridden, true).clicked() {
            app.set_file_type_override(&path, None);
            ui.close();
        }
        menu_separator(ui);
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for file_type in phpide_php::filetype::FILE_TYPES {
                    let selected = overridden && current == file_type.name;
                    if menu_radio_item(ui, file_type.name, selected, true).clicked() {
                        app.set_file_type_override(&path, Some(file_type.id));
                        ui.close();
                    }
                }
            });
        if let Some(pattern) = crate::app_editor::extension_pattern(&path) {
            if let phpide_php::filetype::Detected::Known(file_type) = &detected {
                menu_separator(ui);
                let label = format!("Use {} for all {pattern} files", file_type.name);
                if menu_item(ui, Some(IconId::FileConfig), &label, "", true).clicked() {
                    app.associate_file_type(&pattern, file_type.id);
                    app.set_file_type_override(&path, None);
                    ui.close();
                }
            }
        }
    });
}

/// Contents of `dir` in a navigation bar popup; folders open submenus.
fn folder_menu(
    app: &mut PhpIdeApp,
    ui: &mut egui::Ui,
    dir: &std::path::Path,
    current: &std::path::Path,
) {
    ui.set_min_width(220.0);
    let ctx = ui.ctx().clone();
    let Some(mut entries) = app.files.children(&app.jobs, &ctx, dir) else {
        ui.spinner();
        return;
    };
    let options = crate::project_tree::tree_options(app);
    entries.retain(|e| options.show_excluded || !e.excluded);
    crate::services::files::sort_entries(&mut entries, &options);
    egui::ScrollArea::vertical()
        .max_height(420.0)
        .show(ui, |ui| {
            for entry in entries {
                let (icon, color) = if entry.is_dir {
                    (
                        phpide_icons::IconId::Folder,
                        crate::design::current(&ctx).palette.folder,
                    )
                } else {
                    let (icon, kind) = phpide_icons::file_icon(&entry.name);
                    (icon, crate::design::current(&ctx).palette.file_color(kind))
                };
                if entry.is_dir {
                    let label = format!("{}/", entry.name);
                    menu_submenu(ui, Some(IconId::Folder), &label, true, |ui| {
                        folder_menu(app, ui, &entry.path, current);
                    });
                } else {
                    let row = crate::design::components::ListRow::new(entry.name.clone())
                        .icon(icon, color)
                        .selected(entry.path == current)
                        .show(ui);
                    if row.clicked() {
                        app.open_file_tab(&entry.path, false);
                        app.editors.request_focus();
                        ui.close();
                    }
                }
            }
        });
}

fn php_level_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let current = app.settings.php_level.clone();
    let response = StatusItem::new(format!("PHP {current}"))
        .tooltip("PHP Language Level")
        .show(ui);
    item_menu(&response, "php-level").show(|ui| {
        ui.set_min_width(120.0);
        for level in PHP_LEVELS {
            if menu_radio_item(ui, &format!("PHP {level}"), level == current, true).clicked() {
                app.settings.php_level = level.to_string();
                app.persist_settings();
                ui.close();
            }
        }
        menu_separator(ui);
        ui.label(
            egui::RichText::new("Detected from composer.json when available")
                .weak()
                .small(),
        );
    });
}

fn caret_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let text = if let Some(buf) = app.ws.active_buffer() {
        let (line, col) = buf
            .document
            .line_col(app.cursor_char.min(buf.document.len_chars()));
        format!("{line}:{col}")
    } else {
        "—:—".to_string()
    };
    if StatusItem::new(text)
        .tooltip("Line:Column — Go to Line (Ctrl+G)")
        .show(ui)
        .clicked()
    {
        app.goto_line_open = true;
    }
}

/// The active file's line separator; choosing another converts the file
/// (RF: one undo step, the file becomes modified).
fn line_ending_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    use phpide_core::LineEnding;
    let Some(current) = app.ws.active_buffer().map(|b| b.line_ending) else {
        return;
    };
    let response = StatusItem::new(current.label())
        .tooltip("Line Separator")
        .show(ui);
    item_menu(&response, "line-ending").show(|ui| {
        ui.set_min_width(220.0);
        for (ending, label) in [
            (LineEnding::Lf, "LF - Unix and macOS (\\n)"),
            (LineEnding::CrLf, "CRLF - Windows (\\r\\n)"),
        ] {
            if menu_radio_item(ui, label, current == ending, true).clicked() {
                if let Some(buffer) = app.ws.active_buffer_mut() {
                    if buffer.readonly {
                        app.ws.message =
                            "the file is read-only (unlock it in the status bar)".into();
                    } else {
                        buffer.set_line_ending(ending);
                    }
                }
                ui.close();
            }
        }
    });
}

fn indent_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let current = app.settings.indent.clone();
    let response = StatusItem::new(current.clone())
        .tooltip("Indent style")
        .show(ui);
    item_menu(&response, "indent").show(|ui| {
        ui.set_min_width(160.0);
        for option in INDENTS {
            if menu_radio_item(ui, option, option == current, true).clicked() {
                app.settings.indent = option.to_string();
                app.persist_settings();
                ui.close();
            }
        }
    });
}

fn branch_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    if !app.git.is_repo() {
        return;
    }
    let branch = app.git_branch();
    if StatusItem::new(branch)
        .icon(IconId::GitBranch)
        .tooltip("Git branch — Version Control (Alt+9)")
        .show(ui)
        .clicked()
    {
        app.git_refresh();
        app.tw.toggle(ToolWindow::VersionControl);
    }
}

fn readonly_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(buf) = app.ws.active_buffer() else {
        return;
    };
    let readonly = buf.readonly;
    let item = if readonly {
        StatusItem::new("")
            .icon(IconId::FileLock)
            .tone(Tone::Warning)
            .tooltip("Read-only — click to make writable")
    } else {
        StatusItem::new("")
            .icon(IconId::Edit)
            .tooltip("Writable — click to make read-only")
    };
    if item.show(ui).clicked() {
        if let Some(buf) = app.ws.active_buffer_mut() {
            buf.readonly = !buf.readonly;
        }
    }
}

/// Listening for Xdebug without a debug run (P-17): on while the IDE takes
/// connections from a browser or a `php` started elsewhere.
fn debug_listen_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let port = app.rd.debug_port();
    let listening = app.rd.listen_mode;
    let in_run = !listening && app.rd.status.is_active();
    let tooltip = if listening {
        format!("Listening for PHP debug connections on port {port} — click to stop")
    } else if in_run {
        format!("A debug run is listening for Xdebug on port {port}")
    } else {
        format!("Start listening for PHP debug connections (port {port})")
    };
    let item = StatusItem::new("")
        .icon(IconId::Debug)
        .tone(if listening || in_run {
            Tone::Success
        } else {
            Tone::Neutral
        })
        .tooltip(tooltip);
    if !item.show(ui).clicked() {
        return;
    }
    app.ws.message = if listening {
        app.rd.stop_listening();
        "Stopped listening for PHP debug connections".to_string()
    } else if in_run {
        "The debug run uses the listener: stop it in the Debug tool window".to_string()
    } else {
        match app.rd.start_listening(&app.ws.root) {
            Ok(()) => format!("Listening for PHP debug connections on port {port}"),
            Err(error) => format!("could not listen for PHP debug connections: {error}"),
        }
    };
}

/// The frontend servers of the active file (its language server and
/// linters), with Restart, their logs and the settings.
fn frontend_server_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui, path: &std::path::Path) {
    use phpide_lsp::LspStatus;
    let servers: Vec<(crate::fe_servers::FeKind, String, LspStatus)> = app
        .fe
        .iter()
        .filter(|s| s.kind.accepts(path))
        .map(|s| (s.kind, s.launch.label.clone(), s.client.status()))
        .collect();
    let mut lines: Vec<String> = servers
        .iter()
        .map(|(_, label, status)| {
            format!("{label}: {}", crate::settings_frontend::status_text(status))
        })
        .collect();
    if let Some(helper) = app
        .fe
        .prettier
        .as_ref()
        .filter(|_| crate::prettier::accepts(path))
    {
        lines.push(format!(
            "{}: {}",
            helper.label(),
            crate::settings_frontend::prettier_status(&helper.state())
        ));
    }
    if !servers.is_empty() || app.fe.prettier.is_some() {
        lines.push(format!("Formats with: {}", app.fe.plan.formatter_name()));
    }
    lines.extend(app.fe.plan.missing.iter().map(|m| m.reason.clone()));
    lines.extend(app.fe.failed.iter().cloned());
    let installs = app.fe.plan.installs();
    let (text, icon, tone) = if !app.settings.frontend_servers {
        lines.push("Turned off in Settings › JavaScript and TypeScript".into());
        (
            "Frontend servers off".to_string(),
            IconId::Info,
            Tone::Neutral,
        )
    } else if servers.is_empty() && !installs.is_empty() {
        (
            "Frontend tools missing".to_string(),
            IconId::Warning,
            Tone::Warning,
        )
    } else if servers.is_empty() {
        (
            "No language server".to_string(),
            IconId::Info,
            Tone::Neutral,
        )
    } else {
        let label = servers
            .iter()
            .find(|(kind, _, _)| kind.is_language())
            .or(servers.first())
            .map(|(_, label, _)| label.clone())
            .unwrap_or_default();
        let linters = servers
            .iter()
            .filter(|(kind, _, _)| kind.is_linter())
            .count();
        let text = if linters > 0 {
            format!("{label} +{linters}")
        } else {
            label
        };
        if servers
            .iter()
            .any(|(_, _, s)| matches!(s, LspStatus::Failed(_)))
        {
            (text, IconId::Error, Tone::Error)
        } else if !installs.is_empty() {
            (text, IconId::Warning, Tone::Warning)
        } else if servers
            .iter()
            .any(|(_, _, s)| matches!(s, LspStatus::Starting))
        {
            (text, IconId::Loader, Tone::Neutral)
        } else {
            (text, IconId::Success, Tone::Success)
        }
    };
    let response = StatusItem::new(text)
        .icon(icon)
        .tone(tone)
        .tooltip(format!("Language servers (Beta) — {}", lines.join("; ")))
        .show(ui);
    item_menu(&response, "frontend-servers").show(|ui| {
        ui.set_min_width(260.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Frontend language servers").strong());
            crate::design::components::Badge::beta().show(ui);
        });
        for line in &lines {
            ui.label(egui::RichText::new(line).weak().small());
        }
        menu_separator(ui);
        let busy = app.fe_install.as_ref().is_some_and(|j| j.running());
        for install in &installs {
            let label = match install {
                crate::fe_install::Install::Project(package) => {
                    format!("Add {package} to the Project…")
                }
                crate::fe_install::Install::Ide { set, .. } => format!("Install {}…", set.label()),
                crate::fe_install::Install::Node => "Download Node.js…".to_string(),
            };
            if menu_item(ui, Some(IconId::Download), &label, "", !busy).clicked() {
                app.request_fe_install(install.clone());
                ui.close();
            }
        }
        if menu_item(
            ui,
            Some(IconId::Refresh),
            "Restart Frontend Servers",
            "",
            app.settings.frontend_servers,
        )
        .clicked()
        {
            app.restart_frontend_servers();
            ui.close();
        }
        for (kind, label, _) in &servers {
            if menu_item(
                ui,
                Some(IconId::FileText),
                &format!("{label} Log"),
                "",
                true,
            )
            .clicked()
            {
                app.intel.log_server = Some(crate::app_lsp::ServerRef::Fe(*kind));
                app.intel.log_open = true;
                ui.close();
            }
        }
        if menu_item(
            ui,
            Some(IconId::Settings),
            "JavaScript and TypeScript Settings…",
            "",
            true,
        )
        .clicked()
        {
            app.settings_dialog
                .open(crate::settings_dialog::SettingsPage::JavaScript);
            ui.close();
        }
    });
}

/// Actions on save running: the step and the file, with Cancel.
fn save_actions_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(progress) = app.save_actions.progress() else {
        return;
    };
    let response = StatusItem::new(format!("Actions on save: {progress}"))
        .icon(IconId::Loader)
        .tooltip("The file is saved when its actions end — click to cancel them")
        .show(ui);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
    item_menu(&response, "save-actions").show(|ui| {
        if menu_item(ui, Some(IconId::Close), "Cancel (save as is)", "", true).clicked() {
            app.cancel_save_actions();
            ui.close();
        }
    });
}

/// Imports updated after a move: in progress (with Cancel), or offered
/// for files moved outside the IDE.
fn imports_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    if let Some((moved, elapsed)) = app.moves.progress() {
        let tooltip = if moved == 0 {
            "Reading the moved files — click to cancel".to_string()
        } else {
            format!(
                "{} moved; the language server is computing the imports to update ({} s) — \
                 click to cancel",
                crate::fe_moves::count(moved, "item"),
                elapsed.as_secs()
            )
        };
        let response = StatusItem::new("Updating imports…")
            .icon(IconId::Loader)
            .tooltip(tooltip)
            .show(ui);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        item_menu(&response, "imports-progress").show(|ui| {
            if menu_item(
                ui,
                Some(IconId::Close),
                "Cancel (leave the imports)",
                "",
                true,
            )
            .clicked()
            {
                app.cancel_import_updates();
                ui.close();
            }
        });
        return;
    }
    let Some(pending) = &app.moves.pending else {
        return;
    };
    let response = StatusItem::new("Update imports?")
        .icon(IconId::Info)
        .tone(Tone::Info)
        .tooltip(pending.question())
        .show(ui);
    item_menu(&response, "imports-pending").show(|ui| {
        if menu_item(ui, Some(IconId::Success), "Update Imports", "", true).clicked() {
            app.answer_moved_outside(true);
            ui.close();
        }
        if menu_item(ui, Some(IconId::Close), "Ignore", "", true).clicked() {
            app.answer_moved_outside(false);
            ui.close();
        }
        if menu_item(
            ui,
            Some(IconId::Settings),
            "Always Update Imports",
            "",
            true,
        )
        .clicked()
        {
            app.settings.js_imports_on_outside_move = "always".to_string();
            app.persist_settings();
            app.answer_moved_outside(true);
            ui.close();
        }
    });
}

/// An install of a frontend tool running, with Cancel.
fn fe_install_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(job) = app.fe_install.as_ref().filter(|j| j.running()) else {
        return;
    };
    let response = StatusItem::new(job.title.clone())
        .icon(IconId::Loader)
        .tooltip(job.status().to_string())
        .show(ui);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(200));
    item_menu(&response, "fe-install").show(|ui| {
        if menu_item(ui, Some(IconId::Close), "Cancel Install", "", true).clicked() {
            app.cancel_fe_install();
            ui.close();
        }
    });
}

/// State of the PHP language server, with Restart and the server log.
fn language_server_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    use phpide_lsp::LspStatus;
    let status = app.lsp.as_ref().map(|l| l.status());
    let progress = app.lsp.as_ref().and_then(|l| l.progress().last().cloned());
    let (text, icon, tone, tip) = match &status {
        None => (
            "No PHP server".to_string(),
            IconId::Info,
            Tone::Neutral,
            app.lsp_start_error
                .clone()
                .unwrap_or_else(|| "No language server is running".to_string()),
        ),
        Some(LspStatus::Starting) => (
            app.lsp_name.clone(),
            IconId::Loader,
            Tone::Neutral,
            format!("{} is starting", app.lsp_name),
        ),
        Some(LspStatus::Running(_)) => match &progress {
            Some(work) => (
                work.text(),
                IconId::Loader,
                Tone::Neutral,
                if work.message.is_empty() {
                    format!("{}: {}", app.lsp_name, work.text())
                } else {
                    format!("{}: {} — {}", app.lsp_name, work.text(), work.message)
                },
            ),
            None => (
                app.lsp_name.clone(),
                IconId::Success,
                Tone::Success,
                format!("{} is running", app.lsp_name),
            ),
        },
        Some(LspStatus::Failed(reason)) if app.lsp_supervisor.waiting() => (
            format!("{} (restarting)", app.lsp_name),
            IconId::Loader,
            Tone::Warning,
            format!("{} stopped: {reason}; restarting it", app.lsp_name),
        ),
        Some(LspStatus::Failed(reason)) => (
            app.lsp_name.clone(),
            IconId::Error,
            Tone::Error,
            if app.lsp_supervisor.gave_up() {
                format!(
                    "{} stopped: {reason}; it crashed too often to restart by itself",
                    app.lsp_name
                )
            } else {
                format!("{} stopped: {reason}", app.lsp_name)
            },
        ),
    };
    let response = StatusItem::new(text)
        .icon(icon)
        .tone(tone)
        .tooltip(format!("Language server — {tip}"))
        .show(ui);
    item_menu(&response, "language-server").show(|ui| {
        ui.set_min_width(240.0);
        ui.label(egui::RichText::new(tip).weak().small());
        menu_separator(ui);
        if menu_item(
            ui,
            Some(IconId::Refresh),
            "Restart Language Server",
            "",
            true,
        )
        .clicked()
        {
            app.restart_lsp();
            ui.close();
        }
        if menu_item(ui, Some(IconId::FileText), "Language Server Log", "", true).clicked() {
            app.intel.log_server = None;
            app.intel.log_open = true;
            ui.close();
        }
        if menu_item(
            ui,
            Some(IconId::Settings),
            "Language Server Settings…",
            "",
            true,
        )
        .clicked()
        {
            app.settings_dialog
                .open(crate::settings_dialog::SettingsPage::PhpLanguageServer);
            ui.close();
        }
    });
}

fn memory_widget(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    StatusItem::new(format!("{} MB", app.rss_mb()))
        .tooltip("Memory used by PHP IDE (RSS)")
        .show(ui);
}
