//! Export, import, dump and restore dialogs (Phase 18).
//!
//! Each dialog runs its work on a thread of its own with a connection of
//! its own (D9), so the window never waits: an export streams the rows to
//! the file with a row count and Cancel; an import shows the file in a grid,
//! maps its columns to the table's (or a new table's, with the types
//! inferred and editable) and inserts in one transaction; dump and restore
//! run the database's tools with the command line shown and editable, the
//! output in the dialog, and a warning when the tool's version does not fit
//! the server.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use eframe::egui;
use phpide_db::datasource::DataSource;
use phpide_db::formats::{self, Format, SqlTarget, TextOptions};
use phpide_db::tools::{self, Content, DumpFormat, Found, ServerVersion, Tool, ToolCommand};
use phpide_db::transfer::{
    self, ColumnType, ExportReport, ImportColumn, ImportData, ImportPlan, ImportReport, OnError,
    ReadOptions, SourceFormat,
};
use phpide_db::{DbSession, DriverKind, Value};

use super::{worker, SharedSecrets};
use crate::design::components::{
    Button, ButtonKind, CellKind, Checkbox, DataGrid, DataGridState, Dialog, GridCell, GridSource,
    ProgressBar, Select, Spinner, TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

const LABEL_WIDTH: f32 = 120.0;
/// Rows of a file shown before importing.
const PREVIEW_ROWS: usize = 200;
/// Output lines a dump or restore keeps.
const OUTPUT_LINES: usize = 5000;

// ---------------------------------------------------------------------------
// Jobs

enum JobEvent {
    Progress(u64),
    Line(String, bool),
    Loaded(Result<ImportData, String>),
    Detected {
        found: Option<Found>,
        server: Result<ServerVersion, String>,
    },
    /// Rows exported, and the text for the clipboard.
    Exported(Result<(ExportReport, Option<String>), String>),
    Imported(Result<ImportReport, String>),
    /// A tool's exit code.
    Finished(Result<i32, String>),
}

/// Work on a thread of its own; dropping it cancels the work.
struct Job {
    events: mpsc::Receiver<JobEvent>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn spawn(
        ctx: &egui::Context,
        name: &str,
        work: impl FnOnce(&dyn Fn(JobEvent), &AtomicBool) + Send + 'static,
    ) -> Job {
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let send = |event: JobEvent| {
                    let _ = tx.send(event);
                    ctx.request_repaint();
                };
                // A job that panics (a driver, a file format) gives every
                // answer a dialog may wait for as the failure, so none
                // waits for ever (32.2); each dialog takes its own.
                if let Err(message) = phpide_core::diag::recover(|| work(&send, &flag)) {
                    let failure = format!("The task failed: {message}");
                    send(JobEvent::Loaded(Err(failure.clone())));
                    send(JobEvent::Detected {
                        found: None,
                        server: Err(failure.clone()),
                    });
                    send(JobEvent::Exported(Err(failure.clone())));
                    send(JobEvent::Imported(Err(failure.clone())));
                    send(JobEvent::Finished(Err(failure)));
                }
            });
        Job { events, cancel }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn events(&self) -> Vec<JobEvent> {
        self.events.try_iter().collect()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A connection of a job's own, with the saved password.
fn connect(
    source: &DataSource,
    root: &Path,
    secrets: &SharedSecrets,
) -> Result<Box<dyn DbSession>, String> {
    let password = worker::password(secrets, source, None)?;
    worker::open(&source.connection_url(root, password.as_deref())).map(|(session, _)| session)
}

fn error_text(error: &phpide_core::IdeError) -> String {
    transfer::error_text(error)
}

/// A path typed in a field: `~` is the home folder, a relative path is in
/// the project.
pub(super) fn resolve(root: &Path, text: &str) -> PathBuf {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = PathBuf::from(text);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

pub(super) fn field(ui: &mut egui::Ui, label: &str, body: impl FnOnce(&mut egui::Ui)) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(
                LABEL_WIDTH,
                crate::design::current(ui.ctx()).metrics.control,
            ),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(typography::LABEL),
            p.text_secondary,
        );
        body(ui);
    });
    ui.add_space(space::S2);
}

pub(super) fn note(ui: &mut egui::Ui, text: &str, warning: bool) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.label(
        egui::RichText::new(text)
            .size(typography::SMALL)
            .color(if warning { p.warning } else { p.text_muted }),
    );
}

fn one_char(text: &str, fallback: char) -> char {
    match text {
        "\\t" | "tab" => '\t',
        _ => text.chars().next().unwrap_or(fallback),
    }
}

/// The buttons of a dialog: Cancel while it runs; the action and Close
/// otherwise.
pub(super) fn footer(
    ui: &mut egui::Ui,
    running: bool,
    can_start: bool,
    action: &str,
    start: &mut bool,
    cancel: &mut bool,
    keep: &mut bool,
) {
    if running {
        if Button::new("Cancel")
            .kind(ButtonKind::Danger)
            .show(ui)
            .clicked()
        {
            *cancel = true;
        }
    } else {
        if Button::primary(action)
            .enabled(can_start)
            .show(ui)
            .clicked()
        {
            *start = true;
        }
        if Button::new("Close").show(ui).clicked() {
            *keep = false;
        }
    }
}

// ---------------------------------------------------------------------------
// The dialogs

pub(crate) enum TransferDialog {
    Export(Box<ExportDialog>),
    Import(Box<ImportDialog>),
    Dump(Box<DumpDialog>),
    /// Redis keys and MongoDB documents as JSON (Phase 22).
    NosqlExport(Box<super::nosql_transfer::NosqlExport>),
    NosqlImport(Box<super::nosql_transfer::NosqlImport>),
}

/// Shows the open transfer dialog (every frame).
pub(crate) fn show(app: &mut PhpIdeApp, ctx: &egui::Context) {
    let Some(mut dialog) = app.db.transfer.take() else {
        return;
    };
    let root = app.db.root().to_path_buf();
    let secrets = app.db.secrets.clone();
    let keep = match &mut dialog {
        TransferDialog::Export(dialog) => export_dialog(dialog, ctx, &root, &secrets),
        TransferDialog::Import(dialog) => {
            let keep = import_dialog(dialog, ctx, &root, &secrets);
            if let Some((source, schema, table)) = dialog.imported.take() {
                app.db.load_schema(&source, &schema);
                app.db.reload_table(&source, &schema, &table);
            }
            keep
        }
        TransferDialog::Dump(dialog) => {
            let keep = dump_dialog(dialog, ctx, &root, &secrets);
            if std::mem::take(&mut dialog.restored) {
                app.db.refresh_source(&dialog.source.id);
            }
            app.db.tools_folder = dialog.folder.clone();
            keep
        }
        TransferDialog::NosqlExport(dialog) => {
            super::nosql_transfer::export_dialog(dialog, ctx, &root, &secrets)
        }
        TransferDialog::NosqlImport(dialog) => {
            let keep = super::nosql_transfer::import_dialog(dialog, ctx, &root, &secrets);
            if let Some(refresh) = dialog.imported.take() {
                let id = dialog.source_id();
                app.db.after_nosql_import(&id, refresh);
            }
            keep
        }
    };
    if keep {
        app.db.transfer = Some(dialog);
    }
}

// ---------------------------------------------------------------------------
// Export

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Every row of the query (streamed from the server).
    All,
    /// The rows of the page shown.
    Page,
    /// The selected rows and columns.
    Selection,
}

/// Rows at hand (the page, the selection): columns and values.
pub(crate) type Rows = (Vec<String>, Vec<Vec<Value>>);

pub(crate) struct ExportDialog {
    source: DataSource,
    /// `orders` or `Query result`.
    title: String,
    /// The query of every row: a table with its WHERE and ORDER BY, or a
    /// console's statement.
    sql: Option<String>,
    /// The schema a console's statement runs in.
    schema: Option<String>,
    page: Option<Rows>,
    selection: Option<Rows>,
    pub(crate) scope: Scope,
    /// The table SQL statements are written for: schema, table, key.
    table: Option<(Option<String>, String, Vec<String>)>,
    /// For SQL statements of a query that is not a table.
    pub(crate) sql_table: String,
    pub(crate) format: usize,
    pub(crate) header: bool,
    pub(crate) separator: String,
    pub(crate) quote: String,
    pub(crate) null_text: String,
    pub(crate) to_clipboard: bool,
    pub(crate) path: String,
    path_touched: bool,
    job: Option<Job>,
    pub(crate) rows: u64,
    pub(crate) outcome: Option<Result<String, String>>,
}

impl ExportDialog {
    /// A table (from the explorer or a data tab): every row with the tab's
    /// WHERE and ORDER BY, the page and the selection.
    pub(crate) fn table(
        source: DataSource,
        schema: &str,
        table: &str,
        sql: String,
        key: Vec<String>,
        page: Option<Rows>,
        selection: Option<Rows>,
    ) -> Self {
        let mut dialog = Self::new(source, table.to_string(), Some(sql), page, selection);
        dialog.table = Some((Some(schema.to_string()), table.to_string(), key));
        dialog.sql_table = table.to_string();
        dialog
    }

    /// A console's result: the rows shown, and the statement to run again
    /// (in `schema`) for all of them when it is a query whose rows were not
    /// all read.
    pub(crate) fn result(
        source: DataSource,
        sql: Option<String>,
        schema: Option<String>,
        rows: Rows,
    ) -> Self {
        let mut dialog = Self::new(source, "Query result".into(), sql, Some(rows), None);
        dialog.schema = schema;
        dialog.sql_table = "my_table".into();
        dialog
    }

    fn new(
        source: DataSource,
        title: String,
        sql: Option<String>,
        page: Option<Rows>,
        selection: Option<Rows>,
    ) -> Self {
        let scope = if selection.as_ref().is_some_and(|(_, rows)| rows.len() > 1) {
            Scope::Selection
        } else if sql.is_some() {
            Scope::All
        } else {
            Scope::Page
        };
        let file = title.replace(' ', "_").to_lowercase();
        ExportDialog {
            source,
            title,
            sql,
            schema: None,
            page,
            selection,
            scope,
            table: None,
            sql_table: String::new(),
            format: 0,
            header: true,
            separator: ",".into(),
            quote: "\"".into(),
            null_text: String::new(),
            to_clipboard: false,
            path: format!("{file}.csv"),
            path_touched: false,
            job: None,
            rows: 0,
            outcome: None,
        }
    }

    fn format(&self) -> Format {
        Format::ALL[self.format.min(Format::ALL.len() - 1)]
    }

    fn options(&self) -> TextOptions {
        TextOptions {
            header: self.header,
            separator: one_char(&self.separator, ','),
            quote: one_char(&self.quote, '"'),
            null_text: self.null_text.clone(),
        }
    }

    fn target(&self) -> Option<SqlTarget> {
        let format = self.format();
        if !format.is_sql() {
            return None;
        }
        Some(match &self.table {
            Some((schema, table, key)) => SqlTarget {
                kind: self.source.driver,
                schema: schema.clone(),
                table: table.clone(),
                key: key.clone(),
            },
            None => SqlTarget {
                kind: self.source.driver,
                schema: None,
                table: self.sql_table.trim().to_string(),
                key: Vec::new(),
            },
        })
    }

    /// Why the export cannot start, if it cannot.
    fn problem(&self) -> Option<String> {
        let format = self.format();
        if format.is_sql() && self.table.is_none() && self.sql_table.trim().is_empty() {
            return Some("Enter the table the statements are for".into());
        }
        if format.needs_key() && self.table.as_ref().is_none_or(|(_, _, key)| key.is_empty()) {
            return Some("UPDATE statements need a table with a key".into());
        }
        if !self.to_clipboard && self.path.trim().is_empty() {
            return Some("Enter the file".into());
        }
        match self.scope {
            Scope::All if self.sql.is_none() => Some("Only the rows shown can be exported".into()),
            Scope::Selection if self.selection.is_none() => Some("Nothing is selected".into()),
            _ => None,
        }
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        self.outcome = None;
        self.rows = 0;
        let format = self.format();
        let options = self.options();
        let target = self.target();
        let path = (!self.to_clipboard).then(|| resolve(root, &self.path));
        let rows = match self.scope {
            Scope::All => None,
            Scope::Page => self.page.clone(),
            Scope::Selection => self.selection.clone(),
        };
        if let Some((columns, rows)) = rows {
            // Rows at hand: written here, they are few.
            let result = formats::to_text(format, options, target, &columns, &rows)
                .map_err(|error| error.to_string())
                .and_then(|text| match &path {
                    Some(path) => std::fs::write(path, &text)
                        .map(|()| None)
                        .map_err(|error| format!("{}: {error}", path.display())),
                    None => Ok(Some(text)),
                });
            self.finish_export(
                ctx,
                result.map(|text| {
                    (
                        ExportReport {
                            rows: rows.len() as u64,
                            cancelled: false,
                        },
                        text,
                    )
                }),
            );
            return;
        }
        let Some(sql) = self.sql.clone() else {
            return;
        };
        let source = self.source.clone();
        let root = root.to_path_buf();
        let secrets = secrets.clone();
        let schema = self.schema.clone();
        self.job = Some(Job::spawn(ctx, "db-export", move |send, cancel| {
            let result = connect(&source, &root, &secrets).and_then(|mut session| {
                if let Some(switch) =
                    schema.and_then(|schema| source.driver.dialect().use_schema(&schema))
                {
                    session
                        .execute(&switch, &phpide_db::QueryOptions::default())
                        .map_err(|error| error_text(&error))?;
                }
                let mut progress = |rows: u64| {
                    send(JobEvent::Progress(rows));
                    !cancel.load(Ordering::SeqCst)
                };
                match &path {
                    Some(path) => transfer::export_to_file(
                        &mut *session,
                        &sql,
                        path,
                        format,
                        options,
                        target,
                        &mut progress,
                    )
                    .map(|report| (report, None)),
                    None => transfer::export_to_string(
                        &mut *session,
                        &sql,
                        format,
                        options,
                        target,
                        transfer::CLIPBOARD_LIMIT,
                        &mut progress,
                    )
                    .map(|(text, report)| (report, Some(text))),
                }
                .map_err(|error| error_text(&error))
            });
            send(JobEvent::Exported(result));
        }));
    }

    fn finish_export(
        &mut self,
        ctx: &egui::Context,
        result: Result<(ExportReport, Option<String>), String>,
    ) {
        self.job = None;
        self.outcome = Some(result.map(|(report, text)| {
            self.rows = report.rows;
            if report.cancelled {
                return "Cancelled: nothing was written".to_string();
            }
            match text {
                Some(text) => {
                    ctx.copy_text(text);
                    format!("{} row(s) copied to the clipboard", report.rows)
                }
                None => format!("{} row(s) written to {}", report.rows, self.path.trim()),
            }
        }));
    }
}

fn export_dialog(
    dialog: &mut ExportDialog,
    ctx: &egui::Context,
    root: &Path,
    secrets: &SharedSecrets,
) -> bool {
    if let Some(job) = &dialog.job {
        for event in job.events() {
            match event {
                JobEvent::Progress(rows) => dialog.rows = rows,
                JobEvent::Exported(result) => dialog.finish_export(ctx, result),
                _ => {}
            }
        }
    }
    let running = dialog.job.is_some();
    let can_start = dialog.problem().is_none();
    let mut keep = true;
    let mut start = false;
    let mut cancel = false;
    let labels: Vec<&str> = Format::ALL.iter().map(|format| format.label()).collect();
    let title = format!("Export {}", dialog.title);
    let response = Dialog::new("db-export", title).width(520.0).show(
        ctx,
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                let mut scopes: Vec<(Scope, String)> = Vec::new();
                if dialog.sql.is_some() {
                    let label = if dialog.table.is_some() {
                        "All rows"
                    } else {
                        "All rows (runs the query again)"
                    };
                    scopes.push((Scope::All, label.into()));
                }
                if let Some((_, rows)) = &dialog.page {
                    scopes.push((Scope::Page, format!("Rows shown ({})", rows.len())));
                }
                if let Some((_, rows)) = &dialog.selection {
                    scopes.push((Scope::Selection, format!("Selection ({} rows)", rows.len())));
                }
                if scopes.len() > 1 {
                    let names: Vec<&str> = scopes.iter().map(|(_, name)| name.as_str()).collect();
                    let mut index = scopes
                        .iter()
                        .position(|(scope, _)| *scope == dialog.scope)
                        .unwrap_or(0);
                    field(ui, "Rows", |ui| {
                        if Select::new("db-export-scope", &mut index, &names)
                            .width(260.0)
                            .show(ui)
                            .changed()
                        {
                            dialog.scope = scopes[index].0;
                        }
                    });
                }
                field(ui, "Format", |ui| {
                    let before = dialog.format;
                    Select::new("db-export-format", &mut dialog.format, &labels)
                        .width(260.0)
                        .show(ui);
                    if before != dialog.format && !dialog.path_touched {
                        let path = PathBuf::from(dialog.path.trim());
                        dialog.path = path
                            .with_extension(dialog.format().extension())
                            .to_string_lossy()
                            .into_owned();
                    }
                });
                let format = dialog.format();
                if matches!(format, Format::Csv | Format::Tsv) {
                    field(ui, "", |ui| {
                        Checkbox::new(&mut dialog.header, "Column names in the first line")
                            .show(ui);
                    });
                    if format == Format::Csv {
                        field(ui, "Separator", |ui| {
                            TextInput::new(&mut dialog.separator)
                                .label("Separator")
                                .width(60.0)
                                .id_salt("db-export-separator")
                                .show(ui);
                            ui.add_space(space::S5);
                            ui.label(
                                egui::RichText::new("Quote")
                                    .size(typography::LABEL)
                                    .color(crate::design::current(ui.ctx()).palette.text_secondary),
                            );
                            TextInput::new(&mut dialog.quote)
                                .label("Quote")
                                .width(60.0)
                                .id_salt("db-export-quote")
                                .show(ui);
                        });
                    }
                }
                if matches!(
                    format,
                    Format::Csv | Format::Tsv | Format::Markdown | Format::Html
                ) {
                    field(ui, "NULL as", |ui| {
                        TextInput::new(&mut dialog.null_text)
                            .label("NULL as")
                            .hint("empty")
                            .width(120.0)
                            .id_salt("db-export-null")
                            .show(ui);
                    });
                }
                if format.is_sql() && dialog.table.is_none() {
                    field(ui, "Table", |ui| {
                        TextInput::new(&mut dialog.sql_table)
                            .label("Table")
                            .width(260.0)
                            .id_salt("db-export-table")
                            .show(ui);
                    });
                }
                field(ui, "To", |ui| {
                    let mut index = usize::from(dialog.to_clipboard);
                    Select::new("db-export-to", &mut index, &["File", "Clipboard"])
                        .width(120.0)
                        .show(ui);
                    dialog.to_clipboard = index == 1;
                });
                if !dialog.to_clipboard {
                    field(ui, "File", |ui| {
                        if TextInput::new(&mut dialog.path)
                            .label("Export file")
                            .hint("relative to the project, or absolute")
                            .id_salt("db-export-path")
                            .show(ui)
                            .changed()
                        {
                            dialog.path_touched = true;
                        }
                    });
                }
            });
            ui.add_space(space::S3);
            if running {
                ProgressBar::new(None)
                    .label(format!("{} row(s) written…", dialog.rows))
                    .show(ui, ui.available_width());
            } else if let Some(outcome) = &dialog.outcome {
                match outcome {
                    Ok(text) => note(ui, text, false),
                    Err(text) => note(ui, &format!("Export failed: {text}"), true),
                }
            } else if let Some(problem) = dialog.problem() {
                note(ui, &problem, false);
            } else if dialog.scope == Scope::All {
                note(
                    ui,
                    "The rows are read from the server as they are written: any size fits.",
                    false,
                );
            }
        },
        |ui| {
            footer(
                ui,
                running,
                can_start,
                "Export",
                &mut start,
                &mut cancel,
                &mut keep,
            )
        },
    );
    if cancel {
        if let Some(job) = &dialog.job {
            job.cancel();
        }
    }
    if start {
        dialog.start(ctx, root, secrets);
    }
    if response.dismissed && !running {
        keep = false;
    }
    if running {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    keep
}

// ---------------------------------------------------------------------------
// Import

/// A column of the file and where it goes.
pub(crate) struct Mapping {
    pub(crate) include: bool,
    /// Column of the existing table (index into its columns), or the new
    /// column's name.
    pub(crate) existing: usize,
    pub(crate) name: String,
    pub(crate) ty: usize,
    /// The new column's SQL type.
    pub(crate) sql_type: String,
}

pub(crate) struct ImportDialog {
    source: DataSource,
    pub(crate) schema: String,
    /// Tables of the schema: name and columns (name, type).
    tables: Vec<(String, Vec<(String, String)>)>,
    pub(crate) path: String,
    pub(crate) format: usize,
    pub(crate) header: bool,
    pub(crate) separator: String,
    pub(crate) quote: String,
    pub(crate) null_text: String,
    /// What the loaded data was read with (reload when it changes).
    loaded_with: Option<(PathBuf, ReadOptions)>,
    loader: Option<Job>,
    pub(crate) data: Option<ImportData>,
    pub(crate) load_error: Option<String>,
    pub(crate) new_table: bool,
    pub(crate) table: usize,
    pub(crate) new_name: String,
    pub(crate) columns: Vec<Mapping>,
    /// The table the mapping was made for.
    mapped_for: Option<(bool, usize)>,
    pub(crate) skip_errors: bool,
    preview: DataGridState,
    job: Option<Job>,
    pub(crate) done: u64,
    pub(crate) report: Option<ImportReport>,
    pub(crate) error: Option<String>,
    /// Imported into (source, schema, table): the explorer and an open tab
    /// are refreshed.
    imported: Option<(String, String, String)>,
}

impl ImportDialog {
    pub(crate) fn new(
        source: DataSource,
        schema: &str,
        tables: Vec<(String, Vec<(String, String)>)>,
        table: Option<&str>,
    ) -> Self {
        let index = table
            .and_then(|table| tables.iter().position(|(name, _)| name == table))
            .unwrap_or(0);
        ImportDialog {
            source,
            schema: schema.to_string(),
            new_table: tables.is_empty(),
            tables,
            path: String::new(),
            format: 0,
            header: true,
            separator: ",".into(),
            quote: "\"".into(),
            null_text: String::new(),
            loaded_with: None,
            loader: None,
            data: None,
            load_error: None,
            table: index,
            new_name: String::new(),
            columns: Vec::new(),
            mapped_for: None,
            skip_errors: false,
            preview: DataGridState::new(),
            job: None,
            done: 0,
            report: None,
            error: None,
            imported: None,
        }
    }

    fn read_options(&self) -> ReadOptions {
        ReadOptions {
            format: SourceFormat::ALL[self.format.min(2)],
            header: self.header,
            separator: one_char(&self.separator, ','),
            quote: one_char(&self.quote, '"'),
        }
    }

    fn null_text(&self) -> Option<String> {
        (self.read_options().format != SourceFormat::Json).then(|| self.null_text.clone())
    }

    /// Reads the file again when it or the reading options changed.
    fn load(&mut self, ctx: &egui::Context, root: &Path) {
        if self.path.trim().is_empty() {
            return;
        }
        let path = resolve(root, &self.path);
        let options = self.read_options();
        if self.loaded_with.as_ref() == Some(&(path.clone(), options.clone())) {
            return;
        }
        self.loaded_with = Some((path.clone(), options.clone()));
        self.load_error = None;
        self.loader = Some(Job::spawn(ctx, "db-import-read", move |send, _| {
            let result = std::fs::read(&path)
                .map_err(|error| format!("{}: {error}", path.display()))
                .and_then(|bytes| {
                    transfer::read_source(&String::from_utf8_lossy(&bytes), &options)
                });
            send(JobEvent::Loaded(result));
        }));
    }

    /// Maps the file's columns to the chosen table (by name) or to new
    /// columns with the types the values suggest.
    fn map_columns(&mut self) {
        let Some(data) = &self.data else {
            return;
        };
        let null_text = self.null_text();
        let kind = self.source.driver;
        let target: Option<&Vec<(String, String)>> = (!self.new_table)
            .then(|| self.tables.get(self.table).map(|(_, columns)| columns))
            .flatten();
        self.columns = data
            .columns
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let inferred = transfer::infer(
                    data.rows.iter().map(|row| row[index].as_deref()),
                    null_text.as_deref(),
                );
                let ty_of =
                    |ty: ColumnType| ColumnType::ALL.iter().position(|t| *t == ty).unwrap_or(0);
                match target {
                    Some(columns) => {
                        let found = columns
                            .iter()
                            .position(|(column, _)| column.eq_ignore_ascii_case(name.trim()));
                        let ty = found
                            .map(|at| ColumnType::of_column(&columns[at].1))
                            .unwrap_or(inferred.ty);
                        Mapping {
                            include: found.is_some(),
                            existing: found.unwrap_or(0),
                            name: name.clone(),
                            ty: ty_of(ty),
                            sql_type: String::new(),
                        }
                    }
                    None => Mapping {
                        include: true,
                        existing: 0,
                        name: name.trim().to_string(),
                        ty: ty_of(inferred.ty),
                        sql_type: transfer::sql_type(kind, &inferred),
                    },
                }
            })
            .collect();
        self.mapped_for = Some((self.new_table, self.table));
        if self.new_name.is_empty() {
            if let Some((path, _)) = &self.loaded_with {
                self.new_name = path
                    .file_stem()
                    .map(|stem| {
                        stem.to_string_lossy()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                            .collect()
                    })
                    .unwrap_or_default();
            }
        }
    }

    fn table_name(&self) -> String {
        if self.new_table {
            self.new_name.trim().to_string()
        } else {
            self.tables
                .get(self.table)
                .map(|(name, _)| name.clone())
                .unwrap_or_default()
        }
    }

    fn plan(&self) -> Result<ImportPlan, String> {
        if self.data.is_none() {
            return Err("Choose a file to import".into());
        }
        let table = self.table_name();
        if table.is_empty() {
            return Err("Enter the new table's name".into());
        }
        let kind = self.source.driver;
        let mut columns = Vec::new();
        let mut definitions = Vec::new();
        for (source, mapping) in self.columns.iter().enumerate() {
            if !mapping.include {
                continue;
            }
            let target = if self.new_table {
                let name = mapping.name.trim().to_string();
                if name.is_empty() {
                    return Err("A column needs a name".into());
                }
                if mapping.sql_type.trim().is_empty() {
                    return Err(format!("Column {name} needs a type"));
                }
                definitions.push((name.clone(), mapping.sql_type.trim().to_string()));
                name
            } else {
                self.tables[self.table]
                    .1
                    .get(mapping.existing)
                    .map(|(name, _)| name.clone())
                    .ok_or("unknown column")?
            };
            if columns.iter().any(|c: &ImportColumn| c.target == target) {
                return Err(format!("Column {target} is chosen twice"));
            }
            columns.push(ImportColumn {
                source,
                target,
                ty: ColumnType::ALL[mapping.ty.min(ColumnType::ALL.len() - 1)],
            });
        }
        if columns.is_empty() {
            return Err("Choose at least one column".into());
        }
        if self.new_table && self.tables.iter().any(|(name, _)| *name == table) {
            return Err(format!("{table} already exists: choose it as the target"));
        }
        let schema = Some(self.schema.clone()).filter(|schema| !schema.is_empty());
        Ok(ImportPlan {
            create: self
                .new_table
                .then(|| transfer::create_table_sql(kind, schema.as_deref(), &table, &definitions)),
            schema,
            table,
            columns,
            null_text: self.null_text(),
            on_error: if self.skip_errors {
                OnError::Skip
            } else {
                OnError::Stop
            },
            batch: transfer::IMPORT_BATCH,
        })
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        let (Ok(plan), Some(data)) = (self.plan(), self.data.clone()) else {
            return;
        };
        self.report = None;
        self.error = None;
        self.done = 0;
        let source = self.source.clone();
        let root = root.to_path_buf();
        let secrets = secrets.clone();
        self.job = Some(Job::spawn(ctx, "db-import", move |send, cancel| {
            let result = connect(&source, &root, &secrets).and_then(|mut session| {
                transfer::import(&mut *session, &plan, &data, &mut |done| {
                    send(JobEvent::Progress(done as u64));
                    !cancel.load(Ordering::SeqCst)
                })
                .map_err(|error| error_text(&error))
            });
            send(JobEvent::Imported(result));
        }));
    }
}

/// The first rows of the file, in the preview grid.
struct PreviewSource<'a>(&'a ImportData);

impl GridSource for PreviewSource<'_> {
    fn row_count(&self) -> usize {
        self.0.rows.len().min(PREVIEW_ROWS)
    }
    fn column_count(&self) -> usize {
        self.0.columns.len()
    }
    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(&self.0.columns[column])
    }
    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        match self.0.field(row, column) {
            Some(text) => GridCell {
                text: Cow::Borrowed(text),
                kind: CellKind::Text,
            },
            None => GridCell {
                text: Cow::Borrowed("NULL"),
                kind: CellKind::Null,
            },
        }
    }
}

fn import_dialog(
    dialog: &mut ImportDialog,
    ctx: &egui::Context,
    root: &Path,
    secrets: &SharedSecrets,
) -> bool {
    if let Some(loader) = &dialog.loader {
        for event in loader.events() {
            if let JobEvent::Loaded(result) = event {
                dialog.loader = None;
                match result {
                    Ok(data) => {
                        dialog.data = Some(data);
                        dialog.mapped_for = None;
                        dialog.preview = DataGridState::new();
                    }
                    Err(error) => {
                        dialog.data = None;
                        dialog.load_error = Some(error);
                    }
                }
            }
        }
    }
    if let Some(job) = &dialog.job {
        for event in job.events() {
            match event {
                JobEvent::Progress(done) => dialog.done = done,
                JobEvent::Imported(result) => {
                    dialog.job = None;
                    match result {
                        Ok(report) => {
                            if report.committed {
                                dialog.imported = Some((
                                    dialog.source.id.clone(),
                                    dialog.schema.clone(),
                                    dialog.table_name(),
                                ));
                                if dialog.new_table {
                                    let columns = dialog
                                        .columns
                                        .iter()
                                        .filter(|m| m.include)
                                        .map(|m| (m.name.clone(), m.sql_type.clone()))
                                        .collect();
                                    dialog.tables.push((dialog.table_name(), columns));
                                }
                            }
                            dialog.report = Some(report);
                        }
                        Err(error) => dialog.error = Some(error),
                    }
                }
                _ => {}
            }
        }
    }
    if dialog.data.is_some() && dialog.mapped_for != Some((dialog.new_table, dialog.table)) {
        dialog.map_columns();
    }
    let running = dialog.job.is_some();
    let can_start = dialog.plan().is_ok();
    let mut keep = true;
    let mut start = false;
    let mut cancel = false;
    let format_labels: Vec<&str> = SourceFormat::ALL.iter().map(|f| f.label()).collect();
    let owned_names: Vec<String> = dialog.tables.iter().map(|(name, _)| name.clone()).collect();
    let table_names: Vec<&str> = owned_names.iter().map(String::as_str).collect();
    let type_labels: Vec<&str> = ColumnType::ALL.iter().map(|ty| ty.label()).collect();
    let title = format!("Import into {}", dialog.schema);
    let response = Dialog::new("db-import", title).width(760.0).show(
        ctx,
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                field(ui, "File", |ui| {
                    if TextInput::new(&mut dialog.path)
                        .label("File to import")
                        .hint("a .csv, .tsv or .json file")
                        .id_salt("db-import-path")
                        .show(ui)
                        .changed()
                    {
                        dialog.format = SourceFormat::ALL
                            .iter()
                            .position(|f| {
                                *f == SourceFormat::from_path(Path::new(dialog.path.trim()))
                            })
                            .unwrap_or(0);
                    }
                });
                field(ui, "Format", |ui| {
                    Select::new("db-import-format", &mut dialog.format, &format_labels)
                        .width(100.0)
                        .show(ui);
                    if dialog.format != 2 {
                        ui.add_space(space::S4);
                        Checkbox::new(&mut dialog.header, "First line has the names").show(ui);
                    }
                });
                if dialog.format == 0 {
                    field(ui, "Separator", |ui| {
                        TextInput::new(&mut dialog.separator)
                            .label("Separator")
                            .width(60.0)
                            .id_salt("db-import-separator")
                            .show(ui);
                        ui.add_space(space::S5);
                        ui.label(
                            egui::RichText::new("Quote")
                                .size(typography::LABEL)
                                .color(crate::design::current(ui.ctx()).palette.text_secondary),
                        );
                        TextInput::new(&mut dialog.quote)
                            .label("Quote")
                            .width(60.0)
                            .id_salt("db-import-quote")
                            .show(ui);
                    });
                }
                if dialog.format != 2 {
                    field(ui, "NULL is", |ui| {
                        TextInput::new(&mut dialog.null_text)
                            .label("NULL is")
                            .hint("an empty field")
                            .width(120.0)
                            .id_salt("db-import-null")
                            .show(ui);
                    });
                }
            });
            dialog.load(ui.ctx(), root);
            if dialog.loader.is_some() {
                ui.horizontal(|ui| {
                    Spinner::show(ui, 14.0);
                    note(ui, "Reading the file…", false);
                });
            }
            if let Some(error) = &dialog.load_error {
                note(ui, error, true);
            }
            let Some(data) = &dialog.data else {
                return;
            };
            note(
                ui,
                &format!(
                    "{} row(s), {} column(s){}",
                    data.rows.len(),
                    data.columns.len(),
                    if data.long_rows > 0 {
                        format!(
                            "; {} row(s) have more fields than there are columns (left out)",
                            data.long_rows
                        )
                    } else {
                        String::new()
                    }
                ),
                data.long_rows > 0,
            );
            ui.add_space(space::S2);
            ui.allocate_ui(egui::vec2(ui.available_width(), 150.0), |ui| {
                DataGrid::new(
                    "db-import-preview",
                    &mut dialog.preview,
                    &PreviewSource(data),
                )
                .label("File preview")
                .show(ui);
            });
            ui.add_space(space::S4);
            ui.add_enabled_ui(!running, |ui| {
                field(ui, "Into", |ui| {
                    let mut target = usize::from(dialog.new_table);
                    Select::new(
                        "db-import-target",
                        &mut target,
                        &["Existing table", "New table"],
                    )
                    .width(140.0)
                    .enabled(!table_names.is_empty())
                    .show(ui);
                    dialog.new_table = target == 1 || table_names.is_empty();
                    ui.add_space(space::S4);
                    if dialog.new_table {
                        TextInput::new(&mut dialog.new_name)
                            .label("New table")
                            .width(220.0)
                            .id_salt("db-import-new")
                            .show(ui);
                    } else {
                        Select::new("db-import-table", &mut dialog.table, &table_names)
                            .width(220.0)
                            .show(ui);
                    }
                });
                let columns: Vec<&str> = if dialog.new_table {
                    Vec::new()
                } else {
                    dialog
                        .tables
                        .get(dialog.table)
                        .map(|(_, columns)| columns.iter().map(|(name, _)| name.as_str()).collect())
                        .unwrap_or_default()
                };
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .id_salt("db-import-columns")
                    .show(ui, |ui| {
                        let control = crate::design::current(ui.ctx()).metrics.control;
                        // Fixed widths: the rows line up whatever the
                        // names.
                        let cell =
                            |ui: &mut egui::Ui, width: f32, body: &mut dyn FnMut(&mut egui::Ui)| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, control),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_width(width);
                                        body(ui);
                                    },
                                );
                            };
                        for (index, mapping) in dialog.columns.iter_mut().enumerate() {
                            let name = &data.columns[index];
                            let shown: String = if name.chars().count() > 18 {
                                format!("{}…", name.chars().take(17).collect::<String>())
                            } else {
                                name.clone()
                            };
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = space::S4;
                                cell(ui, 170.0, &mut |ui| {
                                    Checkbox::new(&mut mapping.include, shown.clone())
                                        .show(ui)
                                        .on_hover_text(name.as_str());
                                });
                                cell(ui, 180.0, &mut |ui| {
                                    if dialog.new_table {
                                        TextInput::new(&mut mapping.name)
                                            .label(format!("Column {}", index + 1))
                                            .width(180.0)
                                            .enabled(mapping.include)
                                            .id_salt(("db-import-name", index))
                                            .show(ui);
                                    } else {
                                        Select::new(
                                            ("db-import-column", index),
                                            &mut mapping.existing,
                                            &columns,
                                        )
                                        .width(180.0)
                                        .enabled(mapping.include)
                                        .show(ui);
                                    }
                                });
                                cell(ui, 140.0, &mut |ui| {
                                    Select::new(
                                        ("db-import-type", index),
                                        &mut mapping.ty,
                                        &type_labels,
                                    )
                                    .width(140.0)
                                    .enabled(mapping.include)
                                    .show(ui);
                                });
                                if dialog.new_table {
                                    cell(ui, 140.0, &mut |ui| {
                                        TextInput::new(&mut mapping.sql_type)
                                            .label(format!("Type of column {}", index + 1))
                                            .width(140.0)
                                            .enabled(mapping.include)
                                            .id_salt(("db-import-sql-type", index))
                                            .show(ui);
                                    });
                                }
                            });
                            ui.add_space(space::S1);
                        }
                    });
                ui.add_space(space::S2);
                field(ui, "Bad rows", |ui| {
                    let mut index = usize::from(dialog.skip_errors);
                    Select::new(
                        "db-import-errors",
                        &mut index,
                        &["Stop and keep nothing", "Skip them and keep the others"],
                    )
                    .width(260.0)
                    .show(ui);
                    dialog.skip_errors = index == 1;
                });
            });
            ui.add_space(space::S2);
            if running {
                let total = dialog
                    .data
                    .as_ref()
                    .map_or(1, |data| data.rows.len().max(1));
                ProgressBar::new(Some(dialog.done as f32 / total as f32))
                    .label(format!("{} of {total} row(s)…", dialog.done))
                    .show(ui, ui.available_width());
            } else if let Some(report) = &dialog.report {
                report_view(ui, report);
            } else if let Some(error) = &dialog.error {
                note(ui, &format!("Import failed: {error}"), true);
            } else if let Err(problem) = dialog.plan() {
                note(ui, &problem, false);
            } else {
                note(
                    ui,
                    "One transaction: the rows are kept only if the import finishes.",
                    false,
                );
            }
        },
        |ui| {
            footer(
                ui,
                running,
                can_start,
                "Import",
                &mut start,
                &mut cancel,
                &mut keep,
            )
        },
    );
    if cancel {
        if let Some(job) = &dialog.job {
            job.cancel();
        }
    }
    if start {
        dialog.start(ctx, root, secrets);
    }
    if response.dismissed && !running {
        keep = false;
    }
    if running || dialog.loader.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    keep
}

fn report_view(ui: &mut egui::Ui, report: &ImportReport) {
    let summary = if report.cancelled && report.committed {
        format!(
            "Cancelled: the {} row(s) already sent stay (no transactions)",
            report.inserted
        )
    } else if report.cancelled {
        "Cancelled: nothing was imported".to_string()
    } else if report.committed && report.failed.is_empty() {
        format!("{} row(s) imported", report.inserted)
    } else if report.committed {
        format!(
            "{} row(s) imported, {} skipped",
            report.inserted,
            report.failed.len()
        )
    } else {
        "Nothing was imported: the import stopped at a bad row".to_string()
    };
    note(ui, &summary, !report.failed.is_empty() || !report.committed);
    if report.failed.is_empty() {
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(90.0)
        .id_salt("db-import-failures")
        .show(ui, |ui| {
            for failure in report.failed.iter().take(500) {
                note(
                    ui,
                    &format!("Row {}: {}", failure.row + 1, failure.message),
                    true,
                );
            }
        });
}

// ---------------------------------------------------------------------------
// Dump and restore

pub(crate) struct DumpDialog {
    pub(crate) restore: bool,
    pub(crate) source: DataSource,
    schema: Option<String>,
    table: Option<String>,
    /// The tools' folder (empty: the `PATH`).
    pub(crate) folder: String,
    detector: Option<Job>,
    /// (folder, tool) the detection was for.
    detected_for: Option<(String, Tool)>,
    pub(crate) found: Option<Found>,
    pub(crate) server: Option<ServerVersion>,
    pub(crate) detect_error: Option<String>,
    pub(crate) format: usize,
    pub(crate) content: usize,
    pub(crate) no_owner: bool,
    pub(crate) clean: bool,
    pub(crate) single_transaction: bool,
    pub(crate) path: String,
    /// The command line, as shown and maybe edited.
    pub(crate) command: String,
    /// The command the line was made from (its password file).
    base: Option<ToolCommand>,
    /// The inputs the line was made from (remade when they change unless
    /// edited).
    made_from: String,
    pub(crate) edited: bool,
    job: Option<Job>,
    pub(crate) output: Vec<(String, bool)>,
    pub(crate) exit: Option<Result<i32, String>>,
    /// A restore finished (the explorer is refreshed).
    restored: bool,
}

impl DumpDialog {
    pub(crate) fn new(
        source: DataSource,
        schema: Option<&str>,
        table: Option<&str>,
        restore: bool,
        folder: String,
    ) -> Self {
        let name = table.or(schema).unwrap_or(&source.database).to_string();
        let kind = source.driver;
        DumpDialog {
            restore,
            schema: schema.map(str::to_string),
            table: table.map(str::to_string),
            folder,
            detector: None,
            detected_for: None,
            found: None,
            server: None,
            detect_error: None,
            format: 0,
            content: 0,
            no_owner: kind == DriverKind::PostgreSql,
            clean: false,
            single_transaction: true,
            path: if restore {
                String::new()
            } else {
                format!("{}.sql", name.replace(' ', "_"))
            },
            command: String::new(),
            base: None,
            made_from: String::new(),
            edited: false,
            job: None,
            output: Vec::new(),
            exit: None,
            restored: false,
            source,
        }
    }

    /// The IDE makes the dump itself (SQL Server, Oracle, ClickHouse: L-40).
    pub(crate) fn builtin(&self) -> bool {
        phpide_db::sqldump::supported(self.source.driver)
    }

    fn tool(&self, root: &Path) -> Option<Tool> {
        if self.builtin() {
            return None;
        }
        if self.restore {
            let path = resolve(root, &self.path);
            Tool::restore(self.source.driver, &path)
        } else {
            Tool::dump(self.source.driver)
        }
    }

    fn folder(&self) -> Option<PathBuf> {
        let folder = self.folder.trim();
        (!folder.is_empty()).then(|| PathBuf::from(folder))
    }

    /// Finds the tool and the server's version (again when the folder or
    /// the tool changed).
    fn detect(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        let Some(tool) = self.tool(root) else {
            return;
        };
        let key = (self.folder.trim().to_string(), tool);
        if self.detected_for.as_ref() == Some(&key) {
            return;
        }
        self.detected_for = Some(key);
        self.found = None;
        self.detect_error = None;
        let source = self.source.clone();
        let root = root.to_path_buf();
        let secrets = secrets.clone();
        let folder = self.folder();
        let known = self.server.clone();
        self.detector = Some(Job::spawn(ctx, "db-tools", move |send, _| {
            let server = match known {
                Some(server) => Ok(server),
                None => connect(&source, &root, &secrets).and_then(|mut session| {
                    tools::server_version(&mut *session).map_err(|error| error_text(&error))
                }),
            };
            let mariadb = server.as_ref().is_ok_and(|server| server.mariadb);
            let found = tools::find(tool, folder.as_deref(), mariadb);
            send(JobEvent::Detected { found, server });
        }));
    }

    fn target(&self, root: &Path, password: Option<String>) -> tools::Target {
        let source = &self.source;
        tools::Target {
            kind: source.driver,
            host: source.host.clone(),
            port: source.effective_port(),
            user: source.user.clone(),
            password,
            database: source.database.clone(),
            tls: source.tls.mode,
            ca: source
                .tls
                .ca
                .as_ref()
                .map(|ca| resolve(root, ca).to_string_lossy().into_owned()),
        }
    }

    /// The command for the dialog's choices, with `password`.
    fn build(&self, root: &Path, password: Option<String>) -> Option<ToolCommand> {
        let found = self.found.as_ref()?;
        let file = resolve(root, &self.path);
        let target = self.target(root, password);
        if self.restore {
            Some(tools::restore_command(
                found,
                &target,
                &tools::RestoreOptions {
                    file,
                    clean: self.clean,
                    no_owner: self.no_owner,
                    single_transaction: self.single_transaction,
                },
            ))
        } else {
            let mariadb = self.server.as_ref().is_some_and(|server| server.mariadb);
            let postgres = self.source.driver == DriverKind::PostgreSql;
            let table = self
                .table
                .clone()
                .map(|table| match (&self.schema, postgres) {
                    (Some(schema), true) => format!("{schema}.{table}"),
                    _ => table,
                });
            Some(tools::dump_command(
                found,
                &target,
                &tools::DumpOptions {
                    file,
                    format: if self.format == 1 && postgres {
                        DumpFormat::Custom
                    } else {
                        DumpFormat::Plain
                    },
                    content: Content::ALL[self.content.min(2)],
                    schemas: match (&self.schema, &self.table) {
                        (Some(schema), None) if postgres => vec![schema.clone()],
                        _ => Vec::new(),
                    },
                    tables: table.into_iter().collect(),
                    no_owner: self.no_owner,
                    clean: self.clean,
                },
                mariadb,
            ))
        }
    }

    /// Remakes the command line when an input changed (an edited line stays).
    fn remake(&mut self, root: &Path) {
        if self.builtin() {
            self.command.clear();
            return;
        }
        let inputs = format!(
            "{:?}|{}|{}|{}|{}|{}|{}|{}",
            self.found.as_ref().map(|found| &found.path),
            self.path,
            self.format,
            self.content,
            self.no_owner,
            self.clean,
            self.single_transaction,
            self.restore
        );
        if inputs == self.made_from && self.base.is_some() {
            return;
        }
        self.made_from = inputs;
        // A stand-in password: the real one is read when it runs; this fixes
        // where its file will be.
        let password = (!self.source.user.is_empty()).then(String::new);
        self.base = self.build(root, password);
        if !self.edited {
            self.command = self
                .base
                .as_ref()
                .map(tools::command_line)
                .unwrap_or_default();
        }
    }

    fn problem(&self, root: &Path) -> Option<String> {
        if self.path.trim().is_empty() {
            return Some(if self.restore {
                "Choose the file to restore".into()
            } else {
                "Enter the file to write".into()
            });
        }
        if self.restore && !resolve(root, &self.path).is_file() {
            return Some("The file does not exist".into());
        }
        if self.builtin() {
            return None;
        }
        if self.found.is_none() {
            return Some(match &self.detected_for {
                Some((_, tool)) if self.detector.is_none() => format!(
                    "{} was not found{}: install the client tools or choose their folder",
                    tool.label(),
                    if self.folder.trim().is_empty() {
                        " on the PATH"
                    } else {
                        " in the folder"
                    }
                ),
                _ => "Looking for the tool…".into(),
            });
        }
        if let Err(error) = tools::split_command_line(&self.command) {
            return Some(format!("The command line: {error}"));
        }
        None
    }

    /// The IDE's own dump or restore, on a connection of the job's own.
    fn start_builtin(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        self.output.clear();
        self.exit = None;
        let source = self.source.clone();
        let root = root.to_path_buf();
        let secrets = secrets.clone();
        let file = resolve(&root, &self.path);
        let restore = self.restore;
        let options = phpide_db::sqldump::DumpOptions {
            schema: self.schema.clone(),
            tables: self.table.clone().into_iter().collect(),
            content: Content::ALL[self.content.min(2)],
            clean: self.clean,
        };
        let all_or_nothing = self.single_transaction;
        self.job = Some(Job::spawn(ctx, "db-dump", move |send, cancel| {
            let result = (|| -> Result<i32, String> {
                let mut session = connect(&source, &root, &secrets)?;
                if restore {
                    let script = std::fs::read_to_string(&file)
                        .map_err(|error| format!("{}: {error}", file.display()))?;
                    let mut last = std::time::Instant::now();
                    let report = phpide_db::sqldump::restore(
                        &mut *session,
                        &script,
                        all_or_nothing,
                        &mut |at, total, first| {
                            if at == 1 || at == total || last.elapsed().as_millis() > 300 {
                                last = std::time::Instant::now();
                                send(JobEvent::Line(format!("[{at}/{total}] {first}"), false));
                            }
                            !cancel.load(Ordering::SeqCst)
                        },
                    )
                    .map_err(|error| error_text(&error))?;
                    send(JobEvent::Line(
                        format!("{} statement(s) run", report.statements),
                        false,
                    ));
                } else {
                    let partial = file.with_extension("partial");
                    let mut out = std::io::BufWriter::new(
                        std::fs::File::create(&partial)
                            .map_err(|error| format!("{}: {error}", partial.display()))?,
                    );
                    let mut last = String::new();
                    let report =
                        phpide_db::sqldump::dump(&mut *session, &options, &mut out, &mut |step| {
                            // One line per object; row counts replace each other.
                            let head = step.split(':').next().unwrap_or(step).to_string();
                            if head != last {
                                last = head;
                                send(JobEvent::Line(step.to_string(), false));
                            }
                            !cancel.load(Ordering::SeqCst)
                        });
                    drop(out);
                    let report = match report {
                        Ok(report) => report,
                        Err(error) => {
                            let _ = std::fs::remove_file(&partial);
                            return Err(error_text(&error));
                        }
                    };
                    std::fs::rename(&partial, &file)
                        .map_err(|error| format!("{}: {error}", file.display()))?;
                    send(JobEvent::Line(
                        format!(
                            "{} object(s), {} row(s) of {} table(s)",
                            report.objects, report.rows, report.tables
                        ),
                        false,
                    ));
                }
                Ok(0)
            })();
            send(JobEvent::Finished(result));
        }));
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        if self.builtin() {
            self.start_builtin(ctx, root, secrets);
            return;
        }
        let Some(base) = self.base.clone() else {
            return;
        };
        let Ok(words) = tools::split_command_line(&self.command) else {
            return;
        };
        self.output.clear();
        self.exit = None;
        let source = self.source.clone();
        let root = root.to_path_buf();
        let secrets = secrets.clone();
        let rebuild = DumpDialog {
            detector: None,
            job: None,
            output: Vec::new(),
            base: None,
            source: self.source.clone(),
            schema: self.schema.clone(),
            table: self.table.clone(),
            folder: self.folder.clone(),
            detected_for: None,
            found: self.found.clone(),
            server: self.server.clone(),
            detect_error: None,
            format: self.format,
            content: self.content,
            no_owner: self.no_owner,
            clean: self.clean,
            single_transaction: self.single_transaction,
            path: self.path.clone(),
            command: String::new(),
            made_from: String::new(),
            edited: false,
            exit: None,
            restore: self.restore,
            restored: false,
        };
        self.job = Some(Job::spawn(ctx, "db-dump", move |send, cancel| {
            let result = (|| -> Result<i32, String> {
                let password = worker::password(&secrets, &source, None)?;
                let mut words = words;
                // The real password, written where the shown line expects it.
                let mut cmd = base.clone();
                if let (Some(real), Some((path, _))) =
                    (rebuild.build(&root, password.clone()), &base.secret)
                {
                    cmd.secret = real.secret.map(|(_, contents)| (path.clone(), contents));
                }
                // Through an SSH tunnel: the tool connects to its local end.
                let _tunnel = if source.ssh.is_some() {
                    let url = source.connection_url(&root, password.as_deref());
                    let (url, tunnel) = phpide_db::tunnel::open_for_url(&url)
                        .map_err(|error| error_text(&error))?;
                    let (_, params) =
                        phpide_db::parse_url(&url).map_err(|error| error_text(&error))?;
                    let port = params.get("port").cloned().unwrap_or_default();
                    tools::retarget(&mut words, "127.0.0.1", &port);
                    send(JobEvent::Line(
                        format!("SSH tunnel: 127.0.0.1:{port}"),
                        false,
                    ));
                    tunnel
                } else {
                    None
                };
                tools::run(&cmd, Some(words), cancel, &mut |line, error| {
                    send(JobEvent::Line(line, error));
                })
                .map_err(|error| error_text(&error))
            })();
            send(JobEvent::Finished(result));
        }));
    }
}

fn dump_dialog(
    dialog: &mut DumpDialog,
    ctx: &egui::Context,
    root: &Path,
    secrets: &SharedSecrets,
) -> bool {
    if let Some(detector) = &dialog.detector {
        for event in detector.events() {
            if let JobEvent::Detected { found, server } = event {
                dialog.detector = None;
                dialog.found = found;
                match server {
                    Ok(server) => dialog.server = Some(server),
                    Err(error) => dialog.detect_error = Some(error),
                }
            }
        }
    }
    if let Some(job) = &dialog.job {
        for event in job.events() {
            match event {
                JobEvent::Line(line, error) => {
                    if dialog.output.len() >= OUTPUT_LINES {
                        dialog.output.remove(0);
                    }
                    dialog.output.push((line, error));
                }
                JobEvent::Finished(result) => {
                    dialog.job = None;
                    if dialog.restore && result == Ok(0) {
                        dialog.restored = true;
                    }
                    dialog.exit = Some(result);
                }
                _ => {}
            }
        }
    }
    let running = dialog.job.is_some();
    if !running {
        dialog.detect(ctx, root, secrets);
        dialog.remake(root);
    }
    let p = crate::design::current(ctx).palette;
    let postgres = dialog.source.driver == DriverKind::PostgreSql;
    let builtin = dialog.builtin();
    let can_start = dialog.problem(root).is_none();
    let label = if dialog.restore { "Restore" } else { "Dump" };
    let mut keep = true;
    let mut start = false;
    let mut cancel = false;
    let what = match (&dialog.table, &dialog.schema) {
        (Some(table), _) => table.clone(),
        (None, Some(schema)) if postgres => format!("schema {schema}"),
        _ => dialog.source.name.clone(),
    };
    let title = if dialog.restore {
        format!("Restore into {}", dialog.source.name)
    } else {
        format!("Dump {what}")
    };
    let response = Dialog::new("db-dump", title).width(720.0).show(
        ctx,
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                field(ui, if dialog.restore { "From file" } else { "To file" }, |ui| {
                    TextInput::new(&mut dialog.path)
                        .label(if dialog.restore { "From file" } else { "To file" })
                        .hint("relative to the project, or absolute")
                        .id_salt("db-dump-path")
                        .show(ui);
                });
                if !dialog.restore {
                    if postgres {
                        field(ui, "Format", |ui| {
                            let before = dialog.format;
                            Select::new(
                                "db-dump-format",
                                &mut dialog.format,
                                &[DumpFormat::Plain.label(), DumpFormat::Custom.label()],
                            )
                            .width(240.0)
                            .show(ui);
                            if before != dialog.format {
                                let extension = if dialog.format == 1 {
                                    DumpFormat::Custom.extension()
                                } else {
                                    DumpFormat::Plain.extension()
                                };
                                dialog.path = PathBuf::from(dialog.path.trim())
                                    .with_extension(extension)
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        });
                    }
                    let labels: Vec<&str> = Content::ALL.iter().map(|c| c.label()).collect();
                    field(ui, "Content", |ui| {
                        Select::new("db-dump-content", &mut dialog.content, &labels)
                            .width(240.0)
                            .show(ui);
                    });
                }
                field(ui, "Options", |ui| {
                    if postgres {
                        Checkbox::new(&mut dialog.no_owner, "No owners").show(ui);
                        ui.add_space(space::S4);
                    }
                    if !dialog.restore || dialog.found.as_ref().is_some_and(|f| f.tool == Tool::PgRestore) {
                        Checkbox::new(&mut dialog.clean, "Drop objects first").show(ui);
                        ui.add_space(space::S4);
                    }
                    let transactions = postgres
                        || (builtin && dialog.source.driver != DriverKind::ClickHouse);
                    if dialog.restore && transactions {
                        Checkbox::new(&mut dialog.single_transaction, "All or nothing").show(ui);
                    }
                });
                if !builtin {
                    field(ui, "Tools folder", |ui| {
                        TextInput::new(&mut dialog.folder)
                            .label("Tools folder")
                            .hint("empty: the PATH (e.g. /usr/lib/postgresql/17/bin)")
                            .id_salt("db-dump-folder")
                            .show(ui);
                    });
                }
            });
            if builtin {
                note(
                    ui,
                    if dialog.restore {
                        "The IDE runs the script's statements in order, on its own connection."
                    } else {
                        "Made by the IDE (no server tools): an SQL script with the structure and the rows as INSERTs."
                    },
                    false,
                );
                match (dialog.restore, dialog.source.driver) {
                    (true, DriverKind::Oracle) => note(
                        ui,
                        "Oracle commits each CREATE and DROP: \"All or nothing\" undoes only the rows.",
                        false,
                    ),
                    (true, DriverKind::ClickHouse) => note(
                        ui,
                        "ClickHouse has no transactions: what ran before a failure stays.",
                        false,
                    ),
                    _ => {}
                }
            }
            // The tool and its fit with the server.
            match (&dialog.found, &dialog.detector) {
                (_, Some(_)) => {
                    ui.horizontal(|ui| {
                        Spinner::show(ui, 14.0);
                        note(ui, "Looking for the tool…", false);
                    });
                }
                (Some(found), None) => {
                    note(
                        ui,
                        &format!("{} — {}", found.path.display(), found.version_text),
                        false,
                    );
                    if let Some(problem) = dialog
                        .server
                        .as_ref()
                        .and_then(|server| tools::version_problem(found, server))
                    {
                        note(ui, &format!("⚠ {problem}"), true);
                    }
                }
                (None, None) => {}
            }
            if let Some(error) = &dialog.detect_error {
                note(ui, &format!("Could not read the server's version: {error}"), true);
            }
            if phpide_core::host::sandboxed() && !builtin {
                note(
                    ui,
                    "The tool runs on this computer (outside the Flatpak): the file must be in your home folder.",
                    false,
                );
            }
            if dialog.source.ssh.is_some() && !builtin {
                note(
                    ui,
                    "Through the SSH tunnel: the host and port become the tunnel's local end when it runs.",
                    false,
                );
            }
            if !builtin {
            ui.add_space(space::S3);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Command line")
                        .size(typography::SMALL)
                        .strong()
                        .color(p.text_secondary),
                );
                if dialog.edited
                    && Button::new("Reset")
                        .kind(ButtonKind::Ghost)
                        .enabled(!running)
                        .show(ui)
                        .clicked()
                {
                    dialog.edited = false;
                    dialog.made_from.clear();
                }
            });
            let response = ui.add_enabled(
                !running,
                egui::TextEdit::multiline(&mut dialog.command)
                    .id_salt("db-dump-command")
                    .font(egui::FontId::monospace(typography::SMALL))
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                dialog.edited = true;
            }
            note(ui, "The password goes in a file only you can read, removed when the tool ends.", false);
            }
            if !dialog.output.is_empty() || running || dialog.exit.is_some() {
                ui.add_space(space::S3);
                egui::Frame::new()
                    .fill(p.bg_inset)
                    .inner_margin(egui::Margin::same(space::S3 as i8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .stick_to_bottom(true)
                            .id_salt("db-dump-output")
                            .show(ui, |ui| {
                                for (line, error) in &dialog.output {
                                    ui.label(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(typography::SMALL)
                                            .color(if *error { p.text_secondary } else { p.text_primary }),
                                    );
                                }
                                if running {
                                    Spinner::show(ui, 14.0);
                                }
                            });
                    });
            }
            match &dialog.exit {
                Some(Ok(0)) => note(
                    ui,
                    if dialog.restore {
                        "Restored."
                    } else {
                        "Done: the file is written."
                    },
                    false,
                ),
                Some(Ok(code)) => note(ui, &format!("The tool failed (exit {code}): see its output above."), true),
                Some(Err(error)) if builtin => note(ui, error, true),
                Some(Err(error)) => note(ui, &format!("Could not run it: {error}"), true),
                None => {
                    if !running {
                        if let Some(problem) = dialog.problem(root) {
                            note(ui, &problem, false);
                        }
                    }
                }
            }
        },
        |ui| footer(ui, running, can_start, label, &mut start, &mut cancel, &mut keep),
    );
    if cancel {
        if let Some(job) = &dialog.job {
            job.cancel();
        }
    }
    if start {
        dialog.start(ctx, root, secrets);
    }
    if response.dismissed && !running {
        keep = false;
    }
    if running || dialog.detector.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    keep
}

// ---------------------------------------------------------------------------
// Opening the dialogs

impl super::DatabaseState {
    /// Tables (not views) of a loaded schema: name and columns (name, type).
    fn tables_of(&self, id: &str, schema: &str) -> Vec<(String, Vec<(String, String)>)> {
        self.catalogs
            .get(id)
            .and_then(|catalog| catalog.schemas.get(schema))
            .map(|schema| {
                schema
                    .tables
                    .iter()
                    .filter(|table| table.kind == phpide_db::introspect::TableKind::Table)
                    .map(|table| {
                        let columns = table
                            .columns
                            .iter()
                            .map(|column| (column.name.clone(), column.type_name.clone()))
                            .collect();
                        (table.name.clone(), columns)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Export of a whole table (the explorer).
    pub(crate) fn open_export(&mut self, id: &str, schema: &str, table: &str) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let key = self
            .catalogs
            .get(id)
            .and_then(|catalog| catalog.schemas.get(schema))
            .and_then(|loaded| loaded.table(table))
            .and_then(|table| table.row_key().ok())
            .unwrap_or_default();
        let query = phpide_db::grid::TableQuery::new(Some(schema), table);
        match query.select_sql(source.driver) {
            Ok(sql) => {
                self.transfer = Some(TransferDialog::Export(Box::new(ExportDialog::table(
                    source, schema, table, sql, key, None, None,
                ))));
            }
            Err(error) => self.status = error.message,
        }
    }

    /// Export of a console's result.
    pub(crate) fn open_result_export(&mut self, path: &Path, id: u64) {
        let Some(binding) = self.sql.binding(path) else {
            self.status = "The console has no data source".into();
            return;
        };
        let Some(source) = self.source(&binding.source).cloned() else {
            return;
        };
        let Some(tab) = self.sql.files.get(path).and_then(|file| file.result(id)) else {
            return;
        };
        let rerun =
            !tab.complete && phpide_sql::analysis::is_read_only(&tab.sql, source.driver.dialect());
        let sql = rerun.then(|| tab.sql.trim().trim_end_matches(';').to_string());
        let rows = (tab.columns.clone(), tab.rows.clone());
        let dialog = ExportDialog::result(source, sql, binding.schema, rows);
        self.transfer = Some(TransferDialog::Export(Box::new(dialog)));
    }

    pub(crate) fn open_export_dialog(&mut self, dialog: ExportDialog) {
        self.transfer = Some(TransferDialog::Export(Box::new(dialog)));
    }

    /// Import into `schema` (into `table` when given). The schema's tables
    /// are read first when they are not known yet.
    pub(crate) fn open_import(&mut self, id: &str, schema: &str, table: Option<&str>) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        if source.read_only {
            self.status = "The data source is read-only".into();
            return;
        }
        let loaded = self
            .catalogs
            .get(id)
            .is_some_and(|catalog| catalog.schemas.contains_key(schema));
        if !loaded {
            self.load_schema(id, schema);
        }
        let tables = self.tables_of(id, schema);
        self.transfer = Some(TransferDialog::Import(Box::new(ImportDialog::new(
            source, schema, tables, table,
        ))));
    }

    /// Dump (or restore) of a data source, a schema or a table.
    pub(crate) fn open_dump(
        &mut self,
        id: &str,
        schema: Option<&str>,
        table: Option<&str>,
        restore: bool,
    ) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        if tools::Tool::dump(source.driver).is_none()
            && !phpide_db::sqldump::supported(source.driver)
        {
            self.status = "SQLite files are copied as they are: there is nothing to dump".into();
            return;
        }
        if restore && source.read_only {
            self.status = "The data source is read-only".into();
            return;
        }
        let dialog = DumpDialog::new(source, schema, table, restore, self.tools_folder.clone());
        self.transfer = Some(TransferDialog::Dump(Box::new(dialog)));
    }

    /// The open data tabs of a table read their page again (after an
    /// import), unless they have changes pending.
    pub(crate) fn reload_table(&mut self, id: &str, schema: &str, table: &str) {
        let indexes: Vec<usize> = self
            .tabs
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| {
                tab.source_id == id
                    && tab.schema == schema
                    && tab.table == table
                    && tab.edits.is_empty()
            })
            .map(|(index, _)| index)
            .collect();
        for index in indexes {
            self.request_page(index);
        }
    }
}
