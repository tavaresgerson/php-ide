//! Actions on save of the files the frontend tools handle, as the settings
//! choose: organize imports, fix what the linters can fix, then reformat, in
//! this order (the formatter last, so it has the final say).
//!
//! Every way of saving runs them: Ctrl+S, Save All, saving before a run or a
//! debug session, before a Git command, and on close. They run in the
//! background (the editor stays usable): each step asks a server (or
//! Prettier) and the file is written when its steps end; what comes after
//! the save (the run, the Git command, closing the tabs) waits for every
//! file. The status bar shows the progress, with Cancel.
//!
//! A step waits for its answer up to the timeout of Settings › JavaScript
//! and TypeScript (30 s by default); past it, or when the user cancels, the
//! file is written as it is and a notification says so. A step whose answer
//! comes after the text changed is dropped.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::app_lsp::{client_of, ServerRef};
use crate::close::{SaveOutcome, SaveReport};
use crate::fe_servers::FeKind;
use crate::PhpIdeApp;

/// What runs after the files are saved (with how each save went).
pub(crate) type AfterSave = Box<dyn FnOnce(&mut PhpIdeApp, &SaveReport)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    OrganizeImports,
    FixAll(FeKind),
    Reformat,
}

impl Step {
    fn name(self) -> String {
        match self {
            Step::OrganizeImports => "Optimize imports".to_string(),
            Step::FixAll(kind) => format!("{} fixes", kind.name()),
            Step::Reformat => "Reformat".to_string(),
        }
    }
}

/// What an answer is: a list of code actions, a resolved action, or text
/// edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Actions,
    Resolved,
    Edits,
}

struct Waiting {
    server: Option<ServerRef>,
    answer: Answer,
    revision: u64,
    since: Instant,
    rx: mpsc::Receiver<Value>,
}

/// The file whose actions run.
struct FileRun {
    path: PathBuf,
    steps: VecDeque<Step>,
    step: Option<Step>,
    waiting: Option<Waiting>,
}

#[derive(Default)]
pub struct SaveActions {
    queue: VecDeque<PathBuf>,
    current: Option<FileRun>,
    report: SaveReport,
    then: Vec<AfterSave>,
    /// Buffers whose saves are being written (a slow disk): what comes
    /// after waits for them too.
    writing: Vec<u64>,
    done: usize,
    total: usize,
}

impl SaveActions {
    pub fn busy(&self) -> bool {
        self.current.is_some()
            || !self.queue.is_empty()
            || !self.then.is_empty()
            || !self.writing.is_empty()
    }

    /// "Reformat · cart.ts (1 of 2)", while actions run.
    pub fn progress(&self) -> Option<String> {
        let (path, step) = match &self.current {
            Some(current) => (&current.path, current.step),
            None => (self.queue.front()?, None),
        };
        let step = step.map(Step::name).unwrap_or_else(|| "Starting".into());
        Some(format!(
            "{step} · {} ({} of {})",
            file_name(path),
            (self.done + 1).min(self.total.max(1)),
            self.total.max(1)
        ))
    }

    fn holds(&self, path: &Path) -> bool {
        self.queue.iter().any(|p| p == path)
            || self.current.as_ref().is_some_and(|c| c.path == path)
    }
}

/// The fix-all kind of each linter.
fn fix_all_kind(kind: FeKind) -> &'static str {
    match kind {
        FeKind::Eslint => "source.fixAll.eslint",
        FeKind::Biome => "source.fixAll.biome",
        FeKind::Oxlint => "source.fixAll.oxc",
        _ => "source.fixAll",
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl PhpIdeApp {
    /// The actions on save of a file, as the settings choose.
    fn save_steps(&self, path: &Path) -> VecDeque<Step> {
        let mut steps = VecDeque::new();
        if phpide_php::Php::is_php_file(path) {
            return steps;
        }
        if self.settings.js_save_organize_imports
            && FeKind::TypeScript.accepts(path)
            && self.fe.for_path(path).is_some_and(|s| s.running())
        {
            steps.push_back(Step::OrganizeImports);
        }
        if self.settings.js_save_fix_all {
            for server in self.fe.servers_for(path) {
                if server.kind.is_linter() {
                    steps.push_back(Step::FixAll(server.kind));
                }
            }
        }
        if self.settings.js_save_reformat && self.fe.formatter_for(path).is_ok() {
            steps.push_back(Step::Reformat);
        }
        steps
    }

    fn buffer_index(&self, path: &Path) -> Option<usize> {
        self.ws
            .buffers
            .iter()
            .position(|b| b.path.as_deref() == Some(path))
    }

    /// Saves the buffers at `indices`, each after its actions on save, then
    /// runs `then`. Without actions to run, all of it happens now.
    pub(crate) fn save_files_then(&mut self, indices: Vec<usize>, then: Option<AfterSave>) {
        let mut report = SaveReport::default();
        let mut queued = Vec::new();
        let mut writing = Vec::new();
        for index in indices {
            let Some(buffer) = self.ws.buffers.get(index) else {
                continue;
            };
            let id = buffer.id;
            let path = buffer.path.clone();
            match &path {
                Some(path) if self.save_actions.holds(path) || queued.contains(path) => {}
                Some(path) if !self.save_steps(path).is_empty() => queued.push(path.clone()),
                _ => match self.save_buffer_at(index) {
                    Some(saved) => report.outcomes.push(SaveOutcome { index, path, saved }),
                    None => writing.push(id),
                },
            }
        }
        if queued.is_empty() && writing.is_empty() && !self.save_actions.busy() {
            if let Some(then) = then {
                then(self, &report);
            }
            return;
        }
        if !queued.is_empty() {
            self.ws.message = "Running actions on save…".to_string();
        }
        let actions = &mut self.save_actions;
        actions.writing.extend(writing);
        actions.report.outcomes.extend(report.outcomes);
        actions.total += queued.len();
        actions.queue.extend(queued);
        actions.then.extend(then);
    }

    /// Saves the modified files (with a path), then runs `then`.
    pub(crate) fn save_all_then(&mut self, then: impl FnOnce(&mut PhpIdeApp) + 'static) {
        let dirty: Vec<usize> = (0..self.ws.buffers.len())
            .filter(|i| self.ws.buffers[*i].dirty && self.ws.buffers[*i].path.is_some())
            .collect();
        self.save_files_then(dirty, Some(Box::new(move |app, _| then(app))));
    }

    /// Saves the active file, then runs `then`.
    pub(crate) fn save_active_then(&mut self, then: impl FnOnce(&mut PhpIdeApp) + 'static) {
        let active = self.ws.active;
        let indices = if active < self.ws.buffers.len() {
            vec![active]
        } else {
            Vec::new()
        };
        self.save_files_then(indices, Some(Box::new(move |app, _| then(app))));
    }

    /// Cancel in the status bar: every file waiting is written as it is.
    pub(crate) fn cancel_save_actions(&mut self) {
        let mut paths: Vec<PathBuf> = Vec::new();
        if let Some(current) = self.save_actions.current.take() {
            paths.push(current.path);
        }
        paths.extend(self.save_actions.queue.drain(..));
        let count = paths.len();
        for path in paths {
            self.save_now(&path);
        }
        if count > 0 {
            self.notify(&format!(
                "Actions on save cancelled: {count} file{} saved as {}",
                if count == 1 { "" } else { "s" },
                if count == 1 { "it was" } else { "they were" }
            ));
        }
        self.finish_save_actions();
    }

    /// A notification (Event Log and a toast), even when the status line
    /// shows something else before the frame ends.
    pub(crate) fn notify(&mut self, message: &str) {
        self.event_log.record(message, &mut self.toasts);
    }

    /// Writes the file now, and notes how it went.
    fn save_now(&mut self, path: &Path) {
        let index = self.buffer_index(path);
        let id = index.map(|index| self.ws.buffers[index].id);
        let saved = match index {
            Some(index) => self.save_buffer_at(index),
            None => Some(false),
        };
        match (saved, id) {
            (None, Some(id)) => self.save_actions.writing.push(id),
            (saved, _) => self.save_actions.report.outcomes.push(SaveOutcome {
                index: index.unwrap_or(usize::MAX),
                path: Some(path.to_path_buf()),
                saved: saved.unwrap_or(false),
            }),
        }
        self.save_actions.done += 1;
    }

    /// A save written in the background ended: what waits for it learns
    /// how it went.
    pub(crate) fn save_written(&mut self, buffer: u64, path: PathBuf, saved: bool) {
        let Some(at) = self
            .save_actions
            .writing
            .iter()
            .position(|id| *id == buffer)
        else {
            return;
        };
        self.save_actions.writing.remove(at);
        let index = self.buffer_index(&path).unwrap_or(usize::MAX);
        self.save_actions.report.outcomes.push(SaveOutcome {
            index,
            path: Some(path),
            saved,
        });
    }

    fn finish_save_actions(&mut self) {
        let actions = std::mem::take(&mut self.save_actions);
        for then in actions.then {
            then(self, &actions.report);
        }
    }

    fn step_timeout(&self) -> Duration {
        Duration::from_secs(self.settings.js_save_timeout_secs.max(1))
    }

    /// Advances the actions on save: answers, next steps, saves; what comes
    /// after when every file is saved.
    pub(crate) fn poll_save_actions(&mut self) {
        loop {
            if self.save_actions.current.is_none() {
                let Some(path) = self.save_actions.queue.pop_front() else {
                    // Saves still being written: what comes after waits.
                    if !self.save_actions.writing.is_empty() {
                        return;
                    }
                    if self.save_actions.busy() || self.save_actions.total > 0 {
                        self.finish_save_actions();
                    }
                    return;
                };
                let steps = self.save_steps(&path);
                self.save_actions.current = Some(FileRun {
                    path,
                    steps,
                    step: None,
                    waiting: None,
                });
            }
            let Some(path) = self.save_actions.current.as_ref().map(|c| c.path.clone()) else {
                continue;
            };
            if self.buffer_index(&path).is_none() {
                // Closed meanwhile: nothing to save.
                self.save_actions.current = None;
                self.save_actions.done += 1;
                continue;
            }
            // The answer of the step in flight.
            let waiting = self
                .save_actions
                .current
                .as_mut()
                .and_then(|c| c.waiting.take());
            if let Some(waiting) = waiting {
                match waiting.rx.try_recv() {
                    Err(mpsc::TryRecvError::Empty)
                        if waiting.since.elapsed() < self.step_timeout() =>
                    {
                        if let Some(current) = self.save_actions.current.as_mut() {
                            current.waiting = Some(waiting);
                        }
                        return;
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        let step = self
                            .save_actions
                            .current
                            .as_ref()
                            .and_then(|c| c.step)
                            .map(Step::name)
                            .unwrap_or_default();
                        let secs = self.step_timeout().as_secs();
                        self.notify(&format!(
                            "Actions on save: {step} of {} took longer than {secs} s; the file was saved without it (timeout in Settings › JavaScript and TypeScript)",
                            file_name(&path)
                        ));
                        self.save_actions.current = None;
                        self.save_now(&path);
                        continue;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {}
                    Ok(value) => {
                        let current = self
                            .buffer_index(&path)
                            .map(|i| self.ws.buffers[i].document.revision());
                        if current == Some(waiting.revision) {
                            self.apply_save_answer(&path, waiting.server, waiting.answer, value);
                            if self
                                .save_actions
                                .current
                                .as_ref()
                                .is_some_and(|c| c.waiting.is_some())
                            {
                                return;
                            }
                        }
                    }
                }
            }
            // The next step, or the save.
            let next = self
                .save_actions
                .current
                .as_mut()
                .and_then(|c| c.steps.pop_front());
            match next {
                Some(step) => {
                    if let Some(current) = self.save_actions.current.as_mut() {
                        current.step = Some(step);
                    }
                    if self.start_save_step(&path, step) {
                        return;
                    }
                }
                None => {
                    self.save_actions.current = None;
                    self.save_now(&path);
                }
            }
        }
    }

    /// Sends the request of a step. False when it does not apply.
    fn start_save_step(&mut self, path: &Path, step: Step) -> bool {
        self.sync_documents();
        let Some(buf) = self
            .ws
            .buffers
            .iter()
            .find(|b| b.path.as_deref() == Some(path))
        else {
            return false;
        };
        let revision = buf.document.revision();
        let end = buf.document.line_col_encoded(
            buf.document.len_chars(),
            phpide_core::PositionEncoding::Utf16,
        );
        let whole = phpide_lsp::lsp_range((0, 0), end);
        let (tab_size, spaces) = self.settings.indent_options();
        let request = match step {
            Step::OrganizeImports => self.fe.for_path(path).filter(|s| s.running()).map(|s| {
                (
                    Some(ServerRef::Fe(s.kind)),
                    Answer::Actions,
                    s.client
                        .code_action_only(path, whole, Vec::new(), &["source.organizeImports"]),
                )
            }),
            Step::FixAll(kind) => self
                .fe
                .servers_for(path)
                .into_iter()
                .find(|s| s.kind == kind)
                .map(|s| {
                    (
                        Some(ServerRef::Fe(kind)),
                        Answer::Actions,
                        s.client
                            .code_action_only(path, whole, Vec::new(), &[fix_all_kind(kind)]),
                    )
                }),
            Step::Reformat => {
                let text = buf.document.text();
                self.fe
                    .format_request(path, &text, None, tab_size, spaces)
                    .ok()
                    .map(|rx| (None, Answer::Edits, rx))
            }
        };
        let Some((server, answer, rx)) = request else {
            return false;
        };
        if let Some(current) = self.save_actions.current.as_mut() {
            current.waiting = Some(Waiting {
                server,
                answer,
                revision,
                since: Instant::now(),
                rx,
            });
        }
        true
    }

    fn apply_save_answer(
        &mut self,
        path: &Path,
        server: Option<ServerRef>,
        answer: Answer,
        value: Value,
    ) {
        match answer {
            Answer::Edits => {
                if let Some(error) = value["formatError"].as_str() {
                    let error = error.to_string();
                    self.notify(&error);
                    return;
                }
                let edits = value.as_array().cloned().unwrap_or_default();
                if !edits.is_empty() {
                    self.apply_format_edits(path, &edits, "Reformat on save");
                }
            }
            Answer::Actions | Answer::Resolved => {
                let action = if answer == Answer::Resolved {
                    Some(value)
                } else {
                    value
                        .as_array()
                        .and_then(|actions| actions.iter().find(|a| a["kind"].is_string()))
                        .cloned()
                };
                let (Some(action), Some(server)) = (action, server) else {
                    return;
                };
                let title = action["title"]
                    .as_str()
                    .unwrap_or("Action on save")
                    .to_string();
                if action.get("edit").is_some_and(|e| !e.is_null()) {
                    self.apply_workspace_edit(&action["edit"], &title);
                } else if answer == Answer::Actions && action["command"].is_null() {
                    // To be resolved first.
                    if let Some(lsp) = client_of(&self.lsp, &self.fe, server) {
                        let revision = self
                            .buffer_index(path)
                            .map(|i| self.ws.buffers[i].document.revision())
                            .unwrap_or_default();
                        let rx = lsp.code_action_resolve(&action);
                        if let Some(current) = self.save_actions.current.as_mut() {
                            current.waiting = Some(Waiting {
                                server: Some(server),
                                answer: Answer::Resolved,
                                revision,
                                since: Instant::now(),
                                rx,
                            });
                        }
                    }
                    return;
                }
                if action["command"].is_object() {
                    if let Some(lsp) = client_of(&self.lsp, &self.fe, server) {
                        let _ = lsp.execute_command(&action["command"]);
                    }
                }
            }
        }
    }

    /// Applies a formatter's edits to the file as one undo step; the caret
    /// of the active file follows them (it stays where it was in the text).
    pub(crate) fn apply_format_edits(
        &mut self,
        path: &Path,
        edits: &[Value],
        label: &str,
    ) -> Option<(usize, usize)> {
        let caret = match self.ws.active_buffer() {
            Some(buf) if buf.path.as_deref() == Some(path) => {
                let text = buf.document.text();
                let caret = self.cursor_char.min(buf.document.len_chars());
                crate::fe_format::edits_to_chars(&text, edits)
                    .map(|changes| crate::fe_format::map_caret(caret, &changes))
            }
            _ => None,
        };
        let edit = json!({ "changes": { phpide_lsp::path_to_uri(path): edits } });
        let applied = self.apply_workspace_edit(&edit, label);
        if let (Some(_), Some(caret)) = (applied, caret) {
            let len = self
                .ws
                .active_buffer()
                .map(|b| b.document.len_chars())
                .unwrap_or(0);
            self.cursor_char = caret.min(len);
            self.editors.set_caret(&mut self.ws, self.cursor_char);
        }
        applied
    }
}
