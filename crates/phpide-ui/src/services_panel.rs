//! Services tool window (Alt+8): everything the IDE keeps running for the
//! project, by kind, with what can be done to each — the language servers
//! (restart, log), runs (stop, rerun, show), debugging (the Xdebug listener
//! and session), commands of the Run panel, connected data sources
//! (disconnect, open) and the file watcher.

use eframe::egui;
use phpide_icons::IconId;
use phpide_lsp::LspStatus;

use crate::app_lsp::ServerRef;
use crate::design::components::paint_icon;
use crate::fe_servers::FeKind;
use crate::toolwindows::ToolWindow;
use crate::PhpIdeApp;

/// What a click in the window asks for, done after it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ServiceAction {
    RestartPhpServer,
    RestartFrontendServers,
    Install(crate::fe_install::Install),
    CancelInstall,
    CancelSaveActions,
    ShowLog(Option<ServerRef>),
    StopRun(phpide_run::SessionId),
    RerunRun(phpide_run::SessionId),
    ShowRun(phpide_run::SessionId),
    StopDebug,
    StartListening,
    StopListening,
    StopCommand,
    Disconnect(String),
    ShowDatabase,
}

/// How a service is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health {
    Running,
    Busy,
    Stopped,
    Failed,
}

/// One row: what runs, its state, and its actions.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServiceRow {
    pub name: String,
    pub state: String,
    pub health: Health,
    pub actions: Vec<(&'static str, ServiceAction)>,
}

fn lsp_health(status: &LspStatus) -> Health {
    match status {
        LspStatus::Starting => Health::Busy,
        LspStatus::Running(_) => Health::Running,
        LspStatus::Failed(_) => Health::Failed,
    }
}

/// The rows of each group, in the order they are shown.
pub(crate) fn groups(app: &PhpIdeApp) -> Vec<(&'static str, Vec<ServiceRow>)> {
    let mut groups = Vec::new();

    // Language servers.
    let mut servers = Vec::new();
    match &app.lsp {
        Some(lsp) => {
            let status = lsp.status();
            servers.push(ServiceRow {
                name: format!("PHP: {}", app.lsp_name),
                state: crate::settings_frontend::status_text(&status),
                health: lsp_health(&status),
                actions: vec![
                    ("Restart", ServiceAction::RestartPhpServer),
                    ("Log", ServiceAction::ShowLog(None)),
                ],
            });
        }
        None => servers.push(ServiceRow {
            name: "PHP".to_string(),
            state: app
                .lsp_start_error
                .clone()
                .unwrap_or_else(|| "no language server".to_string()),
            health: Health::Stopped,
            actions: vec![("Restart", ServiceAction::RestartPhpServer)],
        }),
    }
    if !app.fe.is_empty() {
        servers.push(ServiceRow {
            name: "Frontend servers".to_string(),
            state: format!("format with {}", app.fe.plan.formatter_name()),
            health: Health::Running,
            actions: vec![("Restart", ServiceAction::RestartFrontendServers)],
        });
    }
    for server in app.fe.iter() {
        let status = server.client.status();
        let role = if server.kind.is_linter() {
            "linter"
        } else if matches!(server.kind, FeKind::Oxfmt | FeKind::Dprint) {
            "formatter"
        } else {
            "language server"
        };
        servers.push(ServiceRow {
            name: format!("{} ({role})", server.launch.label),
            state: crate::settings_frontend::status_text(&status),
            health: lsp_health(&status),
            actions: vec![(
                "Log",
                ServiceAction::ShowLog(Some(ServerRef::Fe(server.kind))),
            )],
        });
    }
    if let Some(helper) = &app.fe.prettier {
        let state = helper.state();
        servers.push(ServiceRow {
            name: format!("{} (formatter)", helper.label()),
            state: crate::settings_frontend::prettier_status(&state),
            health: match state {
                crate::prettier::HelperState::Starting => Health::Busy,
                crate::prettier::HelperState::Ready(_) => Health::Running,
                crate::prettier::HelperState::Failed(_) => Health::Failed,
            },
            actions: Vec::new(),
        });
    }
    let installing = app.fe_install.as_ref().is_some_and(|j| j.running());
    for missing in &app.fe.plan.missing {
        servers.push(ServiceRow {
            name: missing.reason.clone(),
            state: String::new(),
            health: Health::Stopped,
            actions: match &missing.install {
                Some(install) if !installing => {
                    vec![(install.button(), ServiceAction::Install(install.clone()))]
                }
                _ => Vec::new(),
            },
        });
    }
    for reason in &app.fe.failed {
        servers.push(ServiceRow {
            name: reason.clone(),
            state: String::new(),
            health: Health::Stopped,
            actions: Vec::new(),
        });
    }
    groups.push(("Language Servers", servers));

    // Runs: the live ones, then the last finished.
    let sessions = app.rd.manager.sessions();
    let mut runs: Vec<ServiceRow> = sessions
        .iter()
        .rev()
        .filter(|s| s.state.is_live())
        .chain(sessions.iter().rev().filter(|s| !s.state.is_live()).take(5))
        .map(|s| {
            let live = s.state.is_live();
            let mut actions = vec![("Show", ServiceAction::ShowRun(s.id))];
            if live {
                actions.push(("Stop", ServiceAction::StopRun(s.id)));
            } else {
                actions.push(("Rerun", ServiceAction::RerunRun(s.id)));
            }
            ServiceRow {
                name: s.config.name.clone(),
                state: match s.exit_code {
                    Some(code) if !live => format!("{} (exit {code})", s.state.as_str()),
                    _ => s.state.as_str().to_string(),
                },
                health: match s.state {
                    phpide_run::SessionState::Failed => Health::Failed,
                    _ if live => Health::Running,
                    _ => Health::Stopped,
                },
                actions,
            }
        })
        .collect();
    if app.exec.running {
        runs.push(ServiceRow {
            name: app.exec.title.clone(),
            state: "running".to_string(),
            health: Health::Running,
            actions: vec![("Stop", ServiceAction::StopCommand)],
        });
    }
    groups.push(("Run", runs));

    // Debugging.
    // The listener runs with a debug run (Shift+F9), or on its own while
    // listening for connections (the status bar's debug item, P-17).
    let listening = app.rd.is_listening();
    let mut debug = vec![ServiceRow {
        name: "Xdebug listener".to_string(),
        state: if listening {
            format!("listening on port {}", app.rd.debug_port())
        } else {
            "stopped".to_string()
        },
        health: if listening {
            Health::Running
        } else {
            Health::Stopped
        },
        actions: if app.rd.listen_mode {
            vec![("Stop", ServiceAction::StopListening)]
        } else if !listening {
            vec![("Start", ServiceAction::StartListening)]
        } else if app.rd.status == crate::run_debug::DebugStatus::Listening {
            vec![("Stop", ServiceAction::StopDebug)]
        } else {
            Vec::new()
        },
    }];
    if matches!(
        app.rd.status,
        crate::run_debug::DebugStatus::Running | crate::run_debug::DebugStatus::Paused
    ) {
        debug.push(ServiceRow {
            name: "Debug session".to_string(),
            state: match app.rd.status {
                crate::run_debug::DebugStatus::Paused => "paused".to_string(),
                _ => "running".to_string(),
            },
            health: Health::Running,
            actions: vec![("Stop", ServiceAction::StopDebug)],
        });
    }
    groups.push(("Debug", debug));

    // Data sources.
    let databases: Vec<ServiceRow> = app
        .db
        .connected_sources()
        .into_iter()
        .map(|(id, name, target)| ServiceRow {
            name,
            state: target,
            health: Health::Running,
            actions: vec![
                ("Open", ServiceAction::ShowDatabase),
                ("Disconnect", ServiceAction::Disconnect(id)),
            ],
        })
        .collect();
    groups.push(("Databases", databases));

    // Background.
    let mut background = Vec::new();
    background.push(ServiceRow {
        name: "File watcher".to_string(),
        state: match &app.watcher {
            Some(watcher) if watcher.polling => {
                "polling the project (the system's watcher was refused)".to_string()
            }
            Some(_) => "watching the project".to_string(),
            None => "stopped".to_string(),
        },
        health: match &app.watcher {
            Some(watcher) if watcher.polling => Health::Busy,
            Some(_) => Health::Running,
            None => Health::Stopped,
        },
        actions: Vec::new(),
    });
    if let Some(job) = &app.fe_install {
        background.push(ServiceRow {
            name: job.title.clone(),
            state: match &job.result {
                None => job.status().to_string(),
                Some(Ok(done)) => done.clone(),
                Some(Err(error)) => format!("failed: {error}"),
            },
            health: match &job.result {
                None => Health::Busy,
                Some(Ok(_)) => Health::Stopped,
                Some(Err(_)) => Health::Failed,
            },
            actions: if job.running() {
                vec![("Cancel", ServiceAction::CancelInstall)]
            } else {
                Vec::new()
            },
        });
    }
    if let Some(progress) = app.save_actions.progress() {
        background.push(ServiceRow {
            name: "Actions on save".to_string(),
            state: progress,
            health: Health::Busy,
            actions: vec![("Cancel", ServiceAction::CancelSaveActions)],
        });
    }
    groups.push(("Background", background));
    groups
}

pub(crate) fn show(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let palette = crate::design::current(ui.ctx()).palette;
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (title, rows) in groups(app) {
                egui::CollapsingHeader::new(
                    egui::RichText::new(format!("{title} ({})", rows.len())).strong(),
                )
                .id_salt(("services", title))
                .default_open(true)
                .show(ui, |ui| {
                    if rows.is_empty() {
                        ui.label(egui::RichText::new("Nothing running").weak());
                    }
                    for row in rows {
                        // The actions on the right; the name and the state
                        // in what is left, cut short when it does not fit.
                        let height = ui.spacing().interact_size.y;
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), height),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                for (label, action) in row.actions.iter().rev() {
                                    if ui.small_button(*label).clicked() {
                                        chosen = Some(action.clone());
                                    }
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        let (icon, color) = match row.health {
                                            Health::Running => (IconId::Success, palette.success),
                                            Health::Busy => {
                                                (IconId::Loader, palette.text_secondary)
                                            }
                                            Health::Stopped => {
                                                (IconId::Info, palette.text_secondary)
                                            }
                                            Health::Failed => (IconId::Error, palette.error),
                                        };
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            egui::Sense::hover(),
                                        );
                                        paint_icon(ui.painter(), rect, icon, color);
                                        ui.add(egui::Label::new(&row.name).truncate());
                                        if !row.state.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&row.state).weak(),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    },
                                );
                            },
                        );
                    }
                });
            }
        });
    if let Some(action) = chosen {
        run(app, action);
    }
}

pub(crate) fn run(app: &mut PhpIdeApp, action: ServiceAction) {
    match action {
        ServiceAction::RestartPhpServer => app.restart_lsp(),
        ServiceAction::RestartFrontendServers => app.restart_frontend_servers(),
        ServiceAction::Install(install) => app.request_fe_install(install),
        ServiceAction::CancelInstall => app.cancel_fe_install(),
        ServiceAction::CancelSaveActions => app.cancel_save_actions(),
        ServiceAction::ShowLog(server) => {
            app.intel.log_server = server;
            app.intel.log_open = true;
        }
        ServiceAction::StopRun(id) => app.rd.manager.stop(id),
        ServiceAction::RerunRun(id) => {
            if let Some(new_id) = app.rd.manager.rerun(id) {
                app.rd.selected = Some(new_id);
                app.tw.set_visible(ToolWindow::Run, true);
            }
        }
        ServiceAction::ShowRun(id) => {
            app.rd.selected = Some(id);
            app.tw.set_visible(ToolWindow::Run, true);
        }
        ServiceAction::StopDebug => app.rd.stop(),
        ServiceAction::StartListening => {
            if let Err(error) = app.rd.start_listening(&app.ws.root) {
                app.ws.message = format!("could not listen for PHP debug connections: {error}");
            }
        }
        ServiceAction::StopListening => app.rd.stop_listening(),
        ServiceAction::StopCommand => app.exec.stop(),
        ServiceAction::Disconnect(id) => app.db.disconnect(&id),
        ServiceAction::ShowDatabase => app.tw.set_visible(ToolWindow::Database, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_lists_each_kind_with_its_actions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.php"), "<?php\n").unwrap();
        let mut app = crate::PhpIdeApp::new(dir.path().to_path_buf(), false, Vec::new());
        app.use_fixture_lsp();
        let groups = groups(&app);
        let titles: Vec<&str> = groups.iter().map(|(title, _)| *title).collect();
        assert_eq!(
            titles,
            [
                "Language Servers",
                "Run",
                "Debug",
                "Databases",
                "Background"
            ]
        );
        let php = &groups[0].1[0];
        assert_eq!(php.name, "PHP: fixture-php");
        assert_eq!(
            php.actions,
            [
                ("Restart", ServiceAction::RestartPhpServer),
                ("Log", ServiceAction::ShowLog(None)),
            ]
        );
        // No run, no data source: empty groups, said so.
        assert!(groups[1].1.is_empty() && groups[3].1.is_empty());
        // The listener can start on its own (P-17), and then stop.
        let listener = &groups[2].1[0];
        assert!(listener.state.starts_with("stopped"));
        assert_eq!(listener.actions, [("Start", ServiceAction::StartListening)]);
        assert!(groups[4].1[0].name == "File watcher");
        app.rd.port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        run(&mut app, ServiceAction::StartListening);
        let groups = super::groups(&app);
        let listener = &groups[2].1[0];
        assert!(
            listener.state.starts_with("listening on port"),
            "{}",
            listener.state
        );
        assert_eq!(listener.actions, [("Stop", ServiceAction::StopListening)]);
        run(&mut app, ServiceAction::StopListening);
        assert!(!app.rd.is_listening());

        run(&mut app, ServiceAction::ShowLog(None));
        assert!(app.intel.log_open && app.intel.log_server.is_none());
        run(&mut app, ServiceAction::ShowDatabase);
        assert!(app.tw.is_visible(ToolWindow::Database));
    }
}
