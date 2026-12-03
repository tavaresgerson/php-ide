//! Settings › Languages & Frameworks › JavaScript and TypeScript: the
//! frontend servers the project uses (TypeScript, HTML, CSS, its linters and
//! formatter), and the actions on save.

use eframe::egui;

use crate::app_lsp::ServerRef;
use crate::design::components::Button;
use crate::PhpIdeApp;

pub fn page(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let mut restart = false;
    let mut changed = false;

    ui.label(egui::RichText::new("Language servers").strong());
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
             through typescript-language-server. ESLint, Biome, Oxlint, Oxfmt and dprint start when \
             the project configures and installs them.",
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
            });
        if let Some(kind) = log {
            app.intel.log_server = Some(ServerRef::Fe(kind));
            app.intel.log_open = true;
        }
        ui.label(format!("Formats with: {}", app.fe.plan.formatter_name()));
        for reason in app.fe.plan.missing.iter().chain(&app.fe.failed) {
            ui.label(egui::RichText::new(reason).weak());
        }
        ui.add_space(4.0);
        if Button::new("Restart Servers").show(ui).clicked() {
            restart = true;
        }
    }

    ui.add_space(12.0);
    ui.label(egui::RichText::new("On save (Ctrl+S)").strong());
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
    ui.label(
        egui::RichText::new(
            "In this order, the formatter last. A project formatted by Prettier is not reformatted.",
        )
        .weak(),
    );

    ui.add_space(12.0);
    ui.label(egui::RichText::new("Editing").strong());
    changed |= ui
        .checkbox(
            &mut app.settings.js_format_on_type,
            "Format while typing (after }, ; and Enter)",
        )
        .changed();

    if changed {
        app.persist_settings();
    }
    if restart {
        app.restart_frontend_servers();
    }
}

pub fn status_text(status: &phpide_lsp::LspStatus) -> String {
    match status {
        phpide_lsp::LspStatus::Starting => "starting".to_string(),
        phpide_lsp::LspStatus::Running(_) => "running".to_string(),
        phpide_lsp::LspStatus::Failed(reason) => format!("stopped: {reason}"),
    }
}
