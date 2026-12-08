//! The Runner (L-30): a collection or folder run with its environment,
//! delay and bail, a CSV or JSON data file (an iteration per row) or a
//! number of iterations (in parallel or not), the requests by tags or with
//! tests, and the reports to write (JUnit XML, HTML, JSON: with or without
//! headers and bodies, with the failed tests' details) — as Bruno's
//! Runner and `bru run` take them. It runs once (a temporary
//! run configuration) or is saved as a run configuration; and the last
//! run of a configuration exports its reports from the Run tool window.

use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_http::report::Kind;
use phpide_icons::IconId;
use phpide_run::{HttpReportOptions, HttpReports, RunKind};

use super::dialogs::Picker;
use super::request_view::{field, name, tick};
use crate::design::components::{Button, ButtonKind, Dialog, Select, TextInput};
use crate::design::tokens::space;
use crate::PhpIdeApp;

/// What the Runner dialog edits.
pub(crate) struct RunnerDialog {
    root: PathBuf,
    dir: Option<PathBuf>,
    title: String,
    environments: Vec<String>,
    /// 0: no environment.
    pub environment: usize,
    pub delay: String,
    pub bail: bool,
    pub data_file: String,
    pub iterations: String,
    pub parallel: bool,
    pub tags: String,
    pub exclude_tags: String,
    pub tests_only: bool,
    /// JUnit, HTML, JSON.
    pub reports: [String; 3],
    /// Bruno's `--reporter-skip-*` (the headers as `a, b`) and the
    /// failed tests' details.
    pub report_options: HttpReportOptions,
    pub skip_headers: String,
    picker: Picker,
    /// What the file chooser is for: 0 the data file, 1–3 a report.
    picking: usize,
    pub error: Option<String>,
}

/// Opens the Runner for the collection or folder at `path`.
pub(crate) fn open(app: &mut PhpIdeApp, path: &Path) {
    let Some(c) = app.http.collection_of(path) else {
        return;
    };
    let dir = (path != c.root).then(|| path.to_path_buf());
    let title = match dir.as_deref().and_then(|d| c.entry(d)) {
        Some(entry) => format!("Run Folder: {}", entry.name()),
        None => format!("Run Collection: {}", c.name),
    };
    let environments: Vec<String> = c.environments.iter().map(|(n, _)| n.clone()).collect();
    let current = app.http.environments.get(&c.root);
    let environment = current
        .and_then(|e| environments.iter().position(|n| n == e))
        .map_or(0, |i| i + 1);
    app.http.runner_dialog = Some(RunnerDialog {
        root: c.root.clone(),
        dir,
        title,
        environments,
        environment,
        delay: String::new(),
        bail: false,
        data_file: String::new(),
        iterations: String::new(),
        parallel: false,
        tags: String::new(),
        exclude_tags: String::new(),
        tests_only: false,
        reports: Default::default(),
        report_options: HttpReportOptions::default(),
        skip_headers: String::new(),
        picker: Picker::default(),
        picking: 0,
        error: None,
    });
}

impl RunnerDialog {
    /// The run configuration it describes.
    pub(crate) fn config(&self, app: &PhpIdeApp) -> Result<phpide_run::RunConfig, String> {
        let mut config = super::run::config_for(app, &self.root, self.dir.as_deref())
            .ok_or("The collection is gone")?;
        let delay = self.delay.trim();
        let delay_ms: u64 = if delay.is_empty() {
            0
        } else {
            delay
                .parse()
                .map_err(|_| "The delay is a number of milliseconds".to_string())?
        };
        let count = self.iterations.trim();
        let count: u32 = if count.is_empty() {
            0
        } else {
            count
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .ok_or("Iterations is a number above 0")?
        };
        let path = |text: &str| (!text.trim().is_empty()).then(|| PathBuf::from(text.trim()));
        let data_file = path(&self.data_file);
        if let Some(file) = &data_file {
            let abs = if file.is_absolute() {
                file.clone()
            } else {
                app.ws.root.join(file)
            };
            phpide_http::run_data::read(&abs)?;
        }
        if let RunKind::HttpCollection {
            environment,
            delay_ms: delay,
            bail,
            data_file: data,
            iterations,
            reports,
            parallel,
            tags,
            exclude_tags,
            tests_only,
            report_options,
            ..
        } = &mut config.kind
        {
            *environment = self
                .environments
                .get(self.environment.wrapping_sub(1))
                .cloned();
            *delay = delay_ms;
            *bail = self.bail;
            *data = data_file;
            *iterations = count;
            *reports = HttpReports {
                junit: path(&self.reports[0]),
                html: path(&self.reports[1]),
                json: path(&self.reports[2]),
            };
            *parallel = self.parallel;
            *tags = crate::run_configs::split_list(&self.tags);
            *exclude_tags = crate::run_configs::split_list(&self.exclude_tags);
            *tests_only = self.tests_only;
            *report_options = HttpReportOptions {
                skip_headers: if self.report_options.skip_all_headers {
                    Vec::new()
                } else {
                    crate::run_configs::split_list(&self.skip_headers)
                },
                ..self.report_options.clone()
            };
        }
        if self.data_file.trim().is_empty() && count > 1 {
            config.name = format!("{} ×{count}", config.name);
        }
        Ok(config)
    }
}

fn path_field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, browse: &mut bool) {
    field(ui, label, |ui| {
        let width = ui.available_width() - 100.0;
        TextInput::new(value)
            .label(label)
            .hint(hint)
            .id_salt(("http-runner", label))
            .width(width)
            .show(ui);
        *browse = Button::new("Browse…")
            .kind(ButtonKind::Secondary)
            .show(ui)
            .clicked();
    });
}

/// Draws the Runner while it is open.
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.http.runner_dialog.take() else {
        return;
    };
    match dialog.picker.poll(ctx) {
        Ok(Some(path)) => {
            let text = path
                .strip_prefix(&app.ws.root)
                .unwrap_or(&path)
                .display()
                .to_string();
            match dialog.picking {
                0 => dialog.data_file = text,
                k => dialog.reports[(k - 1).min(2)] = text,
            }
        }
        Ok(None) => {}
        Err(e) => dialog.error = Some(e),
    }
    let mut outcome: Option<u8> = None;
    let mut browse = None;
    let labels: Vec<String> = std::iter::once("No Environment".to_string())
        .chain(dialog.environments.iter().cloned())
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let response = Dialog::new("http-runner", dialog.title.clone())
        .width(620.0)
        .show(
            ctx,
            |ui| {
                field(ui, "Environment", |ui| {
                    let shown = Select::new("http-runner-env", &mut dialog.environment, &labels)
                        .width(240.0)
                        .show(ui);
                    name(ui, &shown, "Environment");
                });
                field(ui, "Delay (ms)", |ui| {
                    TextInput::new(&mut dialog.delay)
                        .label("Delay (ms)")
                        .hint("0")
                        .id_salt("http-runner-delay")
                        .width(120.0)
                        .show(ui);
                });
                field(ui, "", |ui| {
                    tick(ui, &mut dialog.bail, "Stop at the first failed request");
                });
                ui.add_space(space::S3);
                let mut b = false;
                path_field(
                    ui,
                    "Data file",
                    &mut dialog.data_file,
                    "users.csv or users.json: an iteration per row",
                    &mut b,
                );
                if b {
                    browse = Some(0);
                }
                if dialog.data_file.trim().is_empty() {
                    field(ui, "Iterations", |ui| {
                        TextInput::new(&mut dialog.iterations)
                            .label("Iterations")
                            .hint("1")
                            .id_salt("http-runner-iterations")
                            .width(120.0)
                            .show(ui);
                    });
                }
                field(ui, "", |ui| {
                    tick(ui, &mut dialog.parallel, "Run the iterations in parallel");
                });
                ui.add_space(space::S3);
                // Which requests: by tags (theirs or their folders'), or
                // those with tests.
                for (label, value, hint) in [
                    (
                        "Tags",
                        &mut dialog.tags,
                        "smoke, api: requests with one of them",
                    ),
                    ("Exclude tags", &mut dialog.exclude_tags, "slow"),
                ] {
                    field(ui, label, |ui| {
                        TextInput::new(value)
                            .label(label)
                            .hint(hint)
                            .id_salt(("http-runner", label))
                            .width(300.0)
                            .show(ui);
                    });
                }
                field(ui, "", |ui| {
                    tick(
                        ui,
                        &mut dialog.tests_only,
                        "Only requests with tests or assertions",
                    );
                });
                ui.add_space(space::S3);
                for (k, kind) in [Kind::Junit, Kind::Html, Kind::Json]
                    .into_iter()
                    .enumerate()
                {
                    let mut b = false;
                    path_field(
                        ui,
                        &format!("{} report", kind.label()),
                        &mut dialog.reports[k],
                        &format!("results.{} (not written when empty)", kind.ext()),
                        &mut b,
                    );
                    if b {
                        browse = Some(k + 1);
                    }
                }
                let options = &mut dialog.report_options;
                field(ui, "", |ui| {
                    tick(ui, &mut options.skip_all_headers, "Reports without headers");
                });
                if !options.skip_all_headers {
                    field(ui, "Headers left out", |ui| {
                        TextInput::new(&mut dialog.skip_headers)
                            .label("Headers left out")
                            .hint("Authorization, Cookie")
                            .id_salt("http-runner-skip-headers")
                            .width(300.0)
                            .show(ui);
                    });
                }
                let options = &mut dialog.report_options;
                field(ui, "", |ui| {
                    tick(
                        ui,
                        &mut options.skip_request_body,
                        "Reports without request bodies",
                    );
                });
                field(ui, "", |ui| {
                    tick(
                        ui,
                        &mut options.skip_response_body,
                        "Reports without response bodies",
                    );
                });
                field(ui, "", |ui| {
                    tick(
                        ui,
                        &mut options.failure_details,
                        "Failed tests with actual, expected and stack (as --sandbox developer)",
                    );
                });
                if let Some(error) = &dialog.error {
                    let p = crate::design::current(ui.ctx()).palette;
                    ui.add_space(space::S3);
                    ui.add(egui::Label::new(egui::RichText::new(error).color(p.error)).wrap());
                }
            },
            |ui| {
                if Button::primary("Run").icon(IconId::Run).show(ui).clicked() {
                    outcome = Some(1);
                }
                if Button::new("Save Configuration").show(ui).clicked() {
                    outcome = Some(2);
                }
                if Button::new("Cancel").show(ui).clicked() {
                    outcome = Some(0);
                }
            },
        );
    if let Some(k) = browse {
        if !dialog.picker.busy() {
            dialog.picking = k;
            let current = if k == 0 {
                &dialog.data_file
            } else {
                &dialog.reports[k - 1]
            };
            let start = if current.trim().is_empty() {
                app.ws.root.clone()
            } else {
                app.ws.root.join(current.trim())
            };
            let title = if k == 0 { "Data File" } else { "Report File" };
            dialog.picker.start(title, start, k != 0);
        }
    }
    if response.dismissed {
        outcome = Some(0);
    }
    match outcome {
        Some(run @ (1 | 2)) => match dialog.config(app) {
            Ok(config) => {
                let id = config.id.clone();
                app.add_temporary(config.clone());
                if run == 2 {
                    app.save_temporary(&id);
                    app.http.status = format!("Saved the run configuration \"{}\"", config.name);
                } else {
                    app.run_config(config, false);
                }
            }
            Err(e) => {
                dialog.error = Some(e);
                app.http.runner_dialog = Some(dialog);
            }
        },
        Some(_) => {}
        None => app.http.runner_dialog = Some(dialog),
    }
}

/// Export Report in the Run tool window: the last run of `config_id` as
/// a JUnit, HTML or JSON file.
pub(crate) struct ExportReport {
    config_id: String,
    kind: Kind,
    picker: Picker,
}

/// Starts exporting the last run of the configuration `config_id`.
pub(crate) fn export(app: &mut PhpIdeApp, config_id: &str, kind: Kind) {
    let mut picker = Picker::default();
    let start = app.ws.root.join(format!("results.{}", kind.ext()));
    picker.start(&format!("Export {} Report", kind.label()), start, true);
    app.http.report_export = Some(ExportReport {
        config_id: config_id.to_string(),
        kind,
        picker,
    });
}

/// Whether a run of `config_id` can be exported.
pub(crate) fn has_report(app: &PhpIdeApp, config_id: &str) -> bool {
    app.http
        .last_runs
        .lock()
        .is_ok_and(|runs| runs.contains_key(config_id))
}

/// Writes the report once the file is chosen.
pub(crate) fn poll_export(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut export) = app.http.report_export.take() else {
        return;
    };
    match export.picker.poll(ctx) {
        Ok(Some(path)) => {
            let message = write_report(app, &export.config_id, export.kind, &path);
            app.ws.message = message;
        }
        Ok(None) if export.picker.busy() => app.http.report_export = Some(export),
        Ok(None) => {}
        Err(e) => app.ws.message = e,
    }
}

/// Writes the last run of `config_id` as `kind` to `path`; the message
/// for the status bar.
pub(crate) fn write_report(app: &PhpIdeApp, config_id: &str, kind: Kind, path: &Path) -> String {
    let report = app
        .http
        .last_runs
        .lock()
        .ok()
        .and_then(|runs| runs.get(config_id).cloned());
    match report {
        Some(report) => match kind.write(&report, path) {
            Ok(()) => format!("Wrote the {} report to {}", kind.label(), path.display()),
            Err(e) => e,
        },
        None => "That run has no report: run it again".into(),
    }
}
