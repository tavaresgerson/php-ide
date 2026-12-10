//! JSON export and import of Redis keys and MongoDB collections (Phase 22).
//!
//! Each runs on a thread with a connection of its own (D9), with a count and
//! Cancel. An export is written next to the file and renamed when it ends
//! (a cancelled one leaves nothing). Redis keys keep their type, TTL and
//! bytes (`{"$hex": …}` when not UTF-8); MongoDB documents are extended
//! JSON — relaxed, or canonical to keep every type — as an array or one per
//! line. An import skips what is already there, or replaces it, and reports
//! each entry that failed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use eframe::egui;
use phpide_db::datasource::DataSource;
use phpide_db::nosql::{bytes_text, ExportReport, ImportReport};
use phpide_db::DriverKind;

use super::explorer::Node;
use super::nosql::{error_text, open_source, Refresh, Session};
use super::transfer::{field, footer, note, resolve, TransferDialog};
use super::{DatabaseState, SharedSecrets};
use crate::design::components::{Checkbox, Dialog, ProgressBar, TextInput};
use crate::design::tokens::space;

enum Event {
    Progress(u64),
    Exported(Result<ExportReport, String>),
    Imported(Result<ImportReport, String>),
}

/// Work on a thread of its own; dropping it cancels the work.
struct Job {
    events: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn spawn(
        ctx: &egui::Context,
        name: &str,
        work: impl FnOnce(&dyn Fn(Event), &AtomicBool) + Send + 'static,
    ) -> Job {
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let send = |event: Event| {
                    let _ = tx.send(event);
                    ctx.request_repaint();
                };
                // A job that panics ends its dialog with the failure (32.2).
                if let Err(message) = phpide_core::diag::recover(|| work(&send, &flag)) {
                    let failure = format!("The task failed: {message}");
                    send(Event::Exported(Err(failure.clone())));
                    send(Event::Imported(Err(failure)));
                }
            });
        Job { events, cancel }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A Redis SCAN pattern that matches `text` itself.
pub(crate) fn glob_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn file_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_matches('_');
    if name.is_empty() {
        "export".into()
    } else {
        name.to_string()
    }
}

// ---------------------------------------------------------------------------
// Export

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExportScope {
    Keys { db: i64 },
    Collection { db: String, name: String },
}

pub(crate) struct NosqlExport {
    source: DataSource,
    pub scope: ExportScope,
    /// Redis: the key pattern; MongoDB: the filter.
    pub filter: String,
    pub path: String,
    pub lines: bool,
    pub canonical: bool,
    job: Option<Job>,
    pub items: u64,
    pub outcome: Option<Result<String, String>>,
}

impl NosqlExport {
    fn new(source: DataSource, scope: ExportScope, filter: String) -> Self {
        let name = match &scope {
            ExportScope::Keys { db } if filter.is_empty() => format!("{}_db{db}", source.name),
            ExportScope::Keys { db } => format!("{}_db{db}_{filter}", source.name),
            ExportScope::Collection { name, .. } => name.clone(),
        };
        NosqlExport {
            source,
            scope,
            filter,
            path: format!("{}.json", file_name(&name)),
            lines: false,
            canonical: false,
            job: None,
            items: 0,
            outcome: None,
        }
    }

    fn title(&self) -> String {
        match &self.scope {
            ExportScope::Keys { db } => format!("Export keys of db{db}"),
            ExportScope::Collection { db, name } => format!("Export {db}.{name}"),
        }
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        self.outcome = None;
        self.items = 0;
        let (source, root, secrets) = (self.source.clone(), root.to_path_buf(), secrets.clone());
        let path = resolve(&root, &self.path);
        let (scope, filter, lines, canonical) = (
            self.scope.clone(),
            self.filter.clone(),
            self.lines,
            self.canonical,
        );
        self.job = Some(Job::spawn(ctx, "nosql-export", move |send, cancel| {
            let result = (|| {
                let mut session = open_source(&source, &root, &secrets)?;
                let part = PathBuf::from(format!("{}.part", path.display()));
                let file = std::fs::File::create(&part)
                    .map_err(|error| format!("{}: {error}", part.display()))?;
                let mut out = std::io::BufWriter::new(file);
                let mut progress = |items: u64| {
                    send(Event::Progress(items));
                    !cancel.load(Ordering::SeqCst)
                };
                let written = match (&mut session, &scope) {
                    (Session::Redis(redis), ExportScope::Keys { db }) => {
                        redis.export_json(*db, &filter, &mut out, &mut progress)
                    }
                    (Session::Mongo(mongo), ExportScope::Collection { db, name }) => mongo
                        .export_json(db, name, &filter, lines, canonical, &mut out, &mut progress),
                    _ => return Err("The data source changed driver".to_string()),
                };
                let finished = written
                    .map_err(|error| error_text(&error))
                    .and_then(|report| {
                        out.flush()
                            .map_err(|error| format!("{}: {error}", part.display()))?;
                        Ok(report)
                    });
                drop(out);
                match finished {
                    Ok(report) if !report.cancelled => {
                        std::fs::rename(&part, &path)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                        Ok(report)
                    }
                    other => {
                        let _ = std::fs::remove_file(&part);
                        other
                    }
                }
            })();
            send(Event::Exported(result));
        }));
    }
}

pub(super) fn export_dialog(
    dialog: &mut NosqlExport,
    ctx: &egui::Context,
    root: &Path,
    secrets: &SharedSecrets,
) -> bool {
    if let Some(job) = &dialog.job {
        let events: Vec<Event> = job.events.try_iter().collect();
        for event in events {
            match event {
                Event::Progress(items) => dialog.items = items,
                Event::Exported(result) => {
                    dialog.job = None;
                    dialog.outcome = Some(result.map(|report| {
                        dialog.items = report.items;
                        if report.cancelled {
                            "Cancelled: nothing was written".to_string()
                        } else {
                            format!(
                                "{} written to {}",
                                count(&dialog.scope, report.items),
                                dialog.path.trim()
                            )
                        }
                    }));
                }
                Event::Imported(_) => {}
            }
        }
    }
    let running = dialog.job.is_some();
    if running {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    let mut keep = true;
    let mut start = false;
    let mut cancel = false;
    let redis = dialog.source.driver == DriverKind::Redis;
    let title = dialog.title();
    let can_start = !dialog.path.trim().is_empty();
    let response = Dialog::new("db-nosql-export", title).width(520.0).show(
        ctx,
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                let (label, hint) = if redis {
                    ("Key pattern", "* (every key)")
                } else {
                    ("Filter", "{} (every document)")
                };
                field(ui, label, |ui| {
                    TextInput::new(&mut dialog.filter)
                        .hint(hint)
                        .label(label)
                        .id_salt("db-nosql-export-filter")
                        .width(ui.available_width())
                        .show(ui);
                });
                if !redis {
                    field(ui, "Format", |ui| {
                        Checkbox::new(&mut dialog.lines, "One document per line (JSON lines)").show(ui);
                    });
                    field(ui, "", |ui| {
                        Checkbox::new(&mut dialog.canonical, "Canonical extended JSON (keeps every type)")
                            .show(ui);
                    });
                }
                field(ui, "File", |ui| {
                    TextInput::new(&mut dialog.path)
                        .hint("~/export.json")
                        .label("File")
                        .id_salt("db-nosql-export-path")
                        .width(ui.available_width())
                        .show(ui);
                });
            });
            if redis {
                note(
                    ui,
                    "Each key with its type, TTL and value; bytes that are not UTF-8 as {\"$hex\": …}.",
                    false,
                );
            }
            if running {
                ui.add_space(space::S2);
                ProgressBar::new(None)
                    .label(count(&dialog.scope, dialog.items))
                    .show(ui, ui.available_width());
            }
            if let Some(outcome) = &dialog.outcome {
                ui.add_space(space::S2);
                match outcome {
                    Ok(text) => note(ui, text, false),
                    Err(error) => note(ui, error, true),
                }
            }
        },
        |ui| footer(ui, running, can_start, "Export", &mut start, &mut cancel, &mut keep),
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
    keep
}

fn count(scope: &ExportScope, items: u64) -> String {
    match scope {
        ExportScope::Keys { .. } => format!("{items} key(s)"),
        ExportScope::Collection { .. } => format!("{items} document(s)"),
    }
}

// ---------------------------------------------------------------------------
// Import

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportInto {
    Keys {
        db: i64,
    },
    /// A collection of `db` (named in the dialog when empty).
    Collection {
        db: String,
        name: String,
    },
}

pub(crate) struct NosqlImport {
    source: DataSource,
    pub into: ImportInto,
    pub path: String,
    pub collection: String,
    pub replace: bool,
    job: Option<Job>,
    pub items: u64,
    pub outcome: Option<Result<String, String>>,
    pub report: Option<ImportReport>,
    /// Imported: what the explorer reads again (taken by the window).
    pub imported: Option<Refresh>,
}

impl NosqlImport {
    fn new(source: DataSource, into: ImportInto) -> Self {
        let collection = match &into {
            ImportInto::Collection { name, .. } => name.clone(),
            ImportInto::Keys { .. } => String::new(),
        };
        NosqlImport {
            source,
            into,
            path: String::new(),
            collection,
            replace: false,
            job: None,
            items: 0,
            outcome: None,
            report: None,
            imported: None,
        }
    }

    pub fn source_id(&self) -> String {
        self.source.id.clone()
    }

    fn title(&self) -> String {
        match &self.into {
            ImportInto::Keys { db } => format!("Import keys into db{db}"),
            ImportInto::Collection { db, .. } => format!("Import into {db}"),
        }
    }

    fn problem(&self) -> Option<&'static str> {
        if self.path.trim().is_empty() {
            return Some("Enter the file");
        }
        if matches!(self.into, ImportInto::Collection { .. }) && self.collection.trim().is_empty() {
            return Some("Enter the collection");
        }
        None
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path, secrets: &SharedSecrets) {
        self.outcome = None;
        self.report = None;
        self.items = 0;
        let (source, root, secrets) = (self.source.clone(), root.to_path_buf(), secrets.clone());
        let path = resolve(&root, &self.path);
        let (into, collection, replace) = (
            self.into.clone(),
            self.collection.trim().to_string(),
            self.replace,
        );
        self.job = Some(Job::spawn(ctx, "nosql-import", move |send, cancel| {
            let result = (|| {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                let text = text.trim_start_matches('\u{feff}');
                let mut session = open_source(&source, &root, &secrets)?;
                let mut progress = |items: usize| {
                    send(Event::Progress(items as u64));
                    !cancel.load(Ordering::SeqCst)
                };
                match (&mut session, &into) {
                    (Session::Redis(redis), ImportInto::Keys { db }) => {
                        redis.import_json(*db, text, replace, &mut progress)
                    }
                    (Session::Mongo(mongo), ImportInto::Collection { db, .. }) => {
                        mongo.import_json(db, &collection, text, replace, &mut progress)
                    }
                    _ => return Err("The data source changed driver".to_string()),
                }
                .map_err(|error| error_text(&error))
            })();
            send(Event::Imported(result));
        }));
    }
}

pub(super) fn import_dialog(
    dialog: &mut NosqlImport,
    ctx: &egui::Context,
    root: &Path,
    secrets: &SharedSecrets,
) -> bool {
    if let Some(job) = &dialog.job {
        let events: Vec<Event> = job.events.try_iter().collect();
        for event in events {
            match event {
                Event::Progress(items) => dialog.items = items,
                Event::Imported(result) => {
                    dialog.job = None;
                    match result {
                        Ok(report) => {
                            let mut text = format!(
                                "{} created, {} replaced, {} skipped (already there), {} failed",
                                report.created,
                                report.replaced,
                                report.skipped,
                                report.failed.len()
                            );
                            if report.cancelled {
                                text.push_str(" — cancelled: the entries before stay");
                            }
                            if report.created + report.replaced > 0 {
                                dialog.imported = Some(match &dialog.into {
                                    ImportInto::Keys { db } => Refresh::Keys(*db),
                                    ImportInto::Collection { db, .. } => {
                                        Refresh::Collections(db.clone())
                                    }
                                });
                            }
                            dialog.outcome = Some(Ok(text));
                            dialog.report = Some(report);
                        }
                        Err(error) => dialog.outcome = Some(Err(error)),
                    }
                }
                Event::Exported(_) => {}
            }
        }
    }
    let running = dialog.job.is_some();
    if running {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    let mut keep = true;
    let mut start = false;
    let mut cancel = false;
    let problem = dialog.problem();
    let title = dialog.title();
    let response = Dialog::new("db-nosql-import", title).width(520.0).show(
        ctx,
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                field(ui, "File", |ui| {
                    TextInput::new(&mut dialog.path)
                        .hint("~/export.json")
                        .label("File")
                        .id_salt("db-nosql-import-path")
                        .width(ui.available_width())
                        .show(ui);
                });
                if matches!(dialog.into, ImportInto::Collection { .. }) {
                    field(ui, "Collection", |ui| {
                        TextInput::new(&mut dialog.collection)
                            .hint("created when new")
                            .label("Collection")
                            .id_salt("db-nosql-import-collection")
                            .width(ui.available_width())
                            .show(ui);
                    });
                }
                field(ui, "", |ui| {
                    let label = match dialog.into {
                        ImportInto::Keys { .. } => "Replace keys that already exist",
                        ImportInto::Collection { .. } => {
                            "Replace documents whose _id already exists"
                        }
                    };
                    Checkbox::new(&mut dialog.replace, label).show(ui);
                });
            });
            let hint = match dialog.into {
                ImportInto::Keys { .. } => "A JSON file exported from a Redis data source.",
                ImportInto::Collection { .. } => {
                    "A JSON array of documents or one document per line (extended JSON)."
                }
            };
            note(ui, hint, false);
            if running {
                ui.add_space(space::S2);
                ProgressBar::new(None)
                    .label(format!("{} entries", dialog.items))
                    .show(ui, ui.available_width());
            }
            if let Some(outcome) = &dialog.outcome {
                ui.add_space(space::S2);
                match outcome {
                    Ok(text) => note(ui, text, false),
                    Err(error) => note(ui, error, true),
                }
            }
            if let Some(report) = &dialog.report {
                for (position, message) in report.failed.iter().take(20) {
                    note(ui, &format!("Entry {}: {message}", position + 1), true);
                }
                if report.failed.len() > 20 {
                    note(ui, &format!("…and {} more", report.failed.len() - 20), true);
                }
            }
            if let Some(problem) = problem {
                if dialog.outcome.is_none() && !running {
                    note(ui, problem, false);
                }
            }
        },
        |ui| {
            footer(
                ui,
                running,
                problem.is_none(),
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
    keep
}

// ---------------------------------------------------------------------------
// Opening the dialogs

impl DatabaseState {
    /// Export of a Redis database, key folder or key, or of a collection.
    pub(crate) fn open_nosql_export(&mut self, node: &Node) {
        let Some(source) = self.source(node.source()).cloned() else {
            return;
        };
        let (scope, filter) = match node {
            Node::NosqlDb(_, db) | Node::KeyFolder(_, db, _) | Node::Key(_, db, _)
                if source.driver == DriverKind::Redis =>
            {
                let Ok(index) = db.parse::<i64>() else {
                    return;
                };
                let pattern = match node {
                    Node::KeyFolder(_, _, prefix) => {
                        format!("{}*", glob_escape(&bytes_text(prefix)))
                    }
                    Node::Key(_, _, key) => glob_escape(&bytes_text(key)),
                    _ => String::new(),
                };
                (ExportScope::Keys { db: index }, pattern)
            }
            Node::Collection(_, db, name) => (
                ExportScope::Collection {
                    db: db.clone(),
                    name: name.clone(),
                },
                String::new(),
            ),
            _ => return,
        };
        self.transfer = Some(TransferDialog::NosqlExport(Box::new(NosqlExport::new(
            source, scope, filter,
        ))));
    }

    /// Export of a collection's documents matching `filter` (its tab).
    pub(crate) fn export_collection(&mut self, id: &str, db: &str, name: &str, filter: String) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let scope = ExportScope::Collection {
            db: db.to_string(),
            name: name.to_string(),
        };
        self.transfer = Some(TransferDialog::NosqlExport(Box::new(NosqlExport::new(
            source, scope, filter,
        ))));
    }

    /// Import into a Redis database, or into a collection (of a database).
    pub(crate) fn open_nosql_import(&mut self, node: &Node) {
        let Some(source) = self.source(node.source()).cloned() else {
            return;
        };
        if source.read_only {
            self.status = "The data source is read-only".into();
            return;
        }
        let into = match node {
            Node::NosqlDb(_, db) if source.driver == DriverKind::Redis => match db.parse::<i64>() {
                Ok(index) => ImportInto::Keys { db: index },
                Err(_) => return,
            },
            Node::NosqlDb(_, db) => ImportInto::Collection {
                db: db.clone(),
                name: String::new(),
            },
            Node::Collection(_, db, name) => ImportInto::Collection {
                db: db.clone(),
                name: name.clone(),
            },
            _ => return,
        };
        self.transfer = Some(TransferDialog::NosqlImport(Box::new(NosqlImport::new(
            source, into,
        ))));
    }

    /// After an import: the explorer and the open tabs read again.
    pub(crate) fn after_nosql_import(&mut self, id: &str, refresh: Refresh) {
        self.nosql_changed(id, refresh.clone());
        for tab in &mut self.tabs.tabs {
            if tab.source_id != id {
                continue;
            }
            if let Some(nosql) = tab.nosql.as_deref_mut() {
                nosql.start();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_the_key_itself() {
        assert_eq!(glob_escape("user:*[1]?\\"), "user:\\*\\[1\\]\\?\\\\");
        assert_eq!(file_name("orders/2024 (old)"), "orders_2024__old");
        assert_eq!(file_name("///"), "export");
    }
}
