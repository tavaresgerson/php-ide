//! Settings › Languages & Frameworks › JavaScript and TypeScript: the
//! frontend servers the project uses (TypeScript, HTML, CSS, its linters and
//! formatter, Prettier), what is missing and installing it, the IDE's own
//! servers and Node.js, and the actions on save.

use eframe::egui;

use crate::app_lsp::ServerRef;
use crate::design::components::Button;
use crate::fe_install::{IdeSet, Install};
use crate::PhpIdeApp;

pub fn page(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let mut restart = false;
    let mut changed = false;
    let mut install = None;

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Language servers").strong());
        crate::design::components::Badge::beta().show(ui);
    });
    if ui
        .checkbox(
            &mut app.settings.frontend_servers,
            "TypeScript/JavaScript, HTML and CSS servers, with the project's linters and formatter",
        )
        .changed()
    {
        changed = true;
        restart = true;
    }
    ui.label(
        egui::RichText::new(
            "The project decides the tools: TypeScript 7 runs its own server; older versions run \
             through typescript-language-server. ESLint, Biome, Oxlint, Oxfmt, dprint and Prettier \
             run from the project when it configures them. What is missing can be installed here.",
        )
        .weak(),
    );

    if app.settings.frontend_servers && app.project_open {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("In this project").strong());
        if app.fe.is_empty() {
            ui.label("No frontend server is running.");
        }
        let mut log = None;
        egui::Grid::new("frontend-servers")
            .num_columns(3)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for server in app.fe.iter() {
                    ui.label(&server.launch.label);
                    ui.label(egui::RichText::new(status_text(&server.client.status())).weak());
                    if ui.small_button("Log").clicked() {
                        log = Some(server.kind);
                    }
                    ui.end_row();
                }
                if let Some(helper) = &app.fe.prettier {
                    ui.label(helper.label());
                    let state = helper.state();
                    let mut text = prettier_status(&state);
                    // Why it stopped: Node's last words.
                    if let (crate::prettier::HelperState::Failed(_), Some(last)) =
                        (&state, helper.log().last())
                    {
                        text = format!("{text} ({last})");
                    }
                    ui.label(egui::RichText::new(text).weak());
                    ui.label("");
                    ui.end_row();
                }
            });
        if let Some(kind) = log {
            app.intel.log_server = Some(ServerRef::Fe(kind));
            app.intel.log_open = true;
        }
        ui.label(format!("Formats with: {}", app.fe.plan.formatter_name()));
        for missing in &app.fe.plan.missing {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&missing.reason).weak());
                if let Some(fix) = &missing.install {
                    if ui.small_button(fix.button()).clicked() {
                        install = Some(fix.clone());
                    }
                }
            });
        }
        for reason in &app.fe.failed {
            ui.label(egui::RichText::new(reason).weak());
        }
        ui.add_space(4.0);
        if Button::new("Restart Servers").show(ui).clicked() {
            restart = true;
        }

        ui.add_space(8.0);
        ui.label(egui::RichText::new("The IDE's own servers and Node.js").strong());
        ui.label(
            egui::RichText::new(
                "Used when the project has no server of its own. Node.js runs the servers \
                 written in JavaScript and npm; without one on the PATH, the IDE downloads the \
                 official LTS build.",
            )
            .weak(),
        );
        egui::Grid::new("frontend-ide-tools")
            .num_columns(3)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for set in [IdeSet::TypeScript, IdeSet::Vscode] {
                    let (package, _) = set.packages()[0];
                    ui.label(package);
                    match app.fe_env.ide_version(package) {
                        Some(version) => {
                            ui.label(egui::RichText::new(version).weak());
                            if ui.small_button("Update").clicked() {
                                install = Some(Install::Ide { set, latest: true });
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new("not installed").weak());
                            if ui.small_button("Install").clicked() {
                                install = Some(Install::Ide { set, latest: false });
                            }
                        }
                    }
                    ui.end_row();
                }
                ui.label("Node.js");
                match (app.fe_env.which("node"), app.fe_env.ide_node()) {
                    (Some(node), _) => {
                        ui.label(egui::RichText::new(node.display().to_string()).weak());
                        ui.label("");
                    }
                    (None, Some(node)) => {
                        ui.label(egui::RichText::new(node.display().to_string()).weak());
                        if ui.small_button("Update").clicked() {
                            install = Some(Install::Node);
                        }
                    }
                    (None, None) => {
                        ui.label(egui::RichText::new("not found").weak());
                        if ui.small_button("Download").clicked() {
                            install = Some(Install::Node);
                        }
                    }
                }
                ui.end_row();
            });
        install_progress(app, ui);
    }

    ui.add_space(12.0);
    ui.label(egui::RichText::new("On save").strong());
    for (value, label) in [
        (
            &mut app.settings.js_save_organize_imports,
            "Optimize imports",
        ),
        (
            &mut app.settings.js_save_fix_all,
            "Fix the problems the linters can fix",
        ),
        (&mut app.settings.js_save_reformat, "Reformat code"),
    ] {
        changed |= ui.checkbox(value, label).changed();
    }
    ui.horizontal(|ui| {
        let label = ui.label("Wait for each action up to");
        changed |= ui
            .add(
                egui::DragValue::new(&mut app.settings.js_save_timeout_secs)
                    .range(1..=600)
                    .suffix(" s"),
            )
            .labelled_by(label.id)
            .changed();
    });
    ui.label(
        egui::RichText::new(
            "In this order, the formatter last; for every save (Ctrl+S, Save All, before a run or \
             a Git command, on close). They run in the background, shown in the status bar \
             with Cancel; an action that takes longer is skipped, the file is saved, and a \
             notification says so.",
        )
        .weak(),
    );

    ui.add_space(12.0);
    ui.label(egui::RichText::new("Editing").strong());
    changed |= ui
        .checkbox(
            &mut app.settings.js_format_on_type,
            "Format while typing (after }, ; and Enter), with the project's formatter",
        )
        .changed();

    ui.add_space(12.0);
    ui.label(egui::RichText::new("Moving files").strong());
    ui.label(
        egui::RichText::new(
            "Moving or renaming a JavaScript/TypeScript file or folder updates the imports that \
             point to it, with the TypeScript server. The files move at once; the imports follow \
             when the server answers (one step of Edit › Undo Last Refactoring), with progress \
             and Cancel in the status bar.",
        )
        .weak(),
    );
    ui.horizontal(|ui| {
        let label = ui.label("Files moved outside the IDE (git mv, a terminal, another program):");
        egui::ComboBox::from_id_salt("js-imports-outside")
            .selected_text(match app.settings.js_imports_on_outside_move.as_str() {
                "always" => "Update imports",
                "never" => "Leave imports",
                _ => "Ask",
            })
            .show_ui(ui, |ui| {
                for (value, text) in [
                    ("ask", "Ask"),
                    ("always", "Update imports"),
                    ("never", "Leave imports"),
                ] {
                    changed |= ui
                        .selectable_value(
                            &mut app.settings.js_imports_on_outside_move,
                            value.to_string(),
                            text,
                        )
                        .changed();
                }
            })
            .response
            .labelled_by(label.id);
    });
    ui.horizontal(|ui| {
        let label = ui.label("Wait for the server's import updates up to");
        changed |= ui
            .add(
                egui::DragValue::new(&mut app.settings.js_imports_timeout_secs)
                    .range(1..=600)
                    .suffix(" s"),
            )
            .labelled_by(label.id)
            .changed();
    });

    if changed {
        app.persist_settings();
    }
    if restart {
        app.restart_frontend_servers();
    }
    if let Some(install) = install {
        app.request_fe_install(install);
    }
}

/// The install in progress (or its end), with Cancel.
pub(crate) fn install_progress(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(job) = &app.fe_install else {
        return;
    };
    let mut cancel = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| match &job.result {
        None => {
            ui.spinner();
            ui.label(&job.title);
            if ui.small_button("Cancel").clicked() {
                cancel = true;
            }
        }
        Some(Ok(done)) => {
            ui.label(done);
        }
        Some(Err(error)) => {
            ui.label(format!("{}: {error}", job.title));
        }
    });
    if job.running() {
        ui.add(egui::Label::new(egui::RichText::new(job.status()).weak().small()).truncate());
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(200));
    }
    if cancel {
        app.cancel_fe_install();
    }
}

pub fn prettier_status(state: &crate::prettier::HelperState) -> String {
    match state {
        crate::prettier::HelperState::Starting => "starting".to_string(),
        crate::prettier::HelperState::Ready(_) => "running".to_string(),
        crate::prettier::HelperState::Failed(reason) => format!("stopped: {reason}"),
    }
}

pub fn status_text(status: &phpide_lsp::LspStatus) -> String {
    match status {
        phpide_lsp::LspStatus::Starting => "starting".to_string(),
        phpide_lsp::LspStatus::Running(_) => "running".to_string(),
        phpide_lsp::LspStatus::Failed(reason) => format!("stopped: {reason}"),
    }
}
