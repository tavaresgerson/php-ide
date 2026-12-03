//! Actions on save of a JavaScript/TypeScript file (Ctrl+S), as the
//! settings choose: organize imports, fix what the linters can fix, then
//! reformat, in this order (the formatter last, so it has the final say).
//!
//! Each step asks a server and waits for its answer (up to 2 s, then the
//! step is skipped); the file is saved when the steps are done. A step whose
//! answer comes after the text changed is dropped.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::app_lsp::{client_of, ServerRef};
use crate::fe_servers::FeKind;
use crate::PhpIdeApp;

/// How long a step waits for its server.
const STEP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    OrganizeImports,
    FixAll(FeKind),
    Reformat,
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
    server: ServerRef,
    answer: Answer,
    revision: u64,
    since: Instant,
    rx: mpsc::Receiver<Value>,
}

#[derive(Default)]
pub struct SaveActions {
    path: Option<PathBuf>,
    steps: VecDeque<Step>,
    waiting: Option<Waiting>,
}

impl SaveActions {
    pub fn busy(&self) -> bool {
        self.path.is_some()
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

impl PhpIdeApp {
    /// Ctrl+S on a JavaScript/TypeScript file with actions on save: starts
    /// them; the file is saved when they end. False when there is nothing
    /// to do first (the caller saves at once).
    pub(crate) fn start_save_actions(&mut self, index: usize) -> bool {
        let Some(path) = self.ws.buffers.get(index).and_then(|b| b.path.clone()) else {
            return false;
        };
        if !FeKind::TypeScript.accepts(&path) || self.save_actions.busy() {
            return false;
        }
        let mut steps = VecDeque::new();
        if self.settings.js_save_organize_imports {
            steps.push_back(Step::OrganizeImports);
        }
        if self.settings.js_save_fix_all {
            for server in self.fe.servers_for(&path) {
                if server.kind.is_linter() {
                    steps.push_back(Step::FixAll(server.kind));
                }
            }
        }
        if self.settings.js_save_reformat && self.fe.formatter_for(&path).is_ok() {
            steps.push_back(Step::Reformat);
        }
        if steps.is_empty() {
            return false;
        }
        self.save_actions = SaveActions {
            path: Some(path),
            steps,
            waiting: None,
        };
        self.ws.message = "Running actions on save…".to_string();
        true
    }

    /// Advances the actions on save; saves the file when they end.
    pub(crate) fn poll_save_actions(&mut self) {
        let Some(path) = self.save_actions.path.clone() else {
            return;
        };
        if let Some(waiting) = &self.save_actions.waiting {
            let result = match waiting.rx.try_recv() {
                Ok(value) => Some(value),
                Err(mpsc::TryRecvError::Empty) if waiting.since.elapsed() < STEP_TIMEOUT => {
                    return;
                }
                _ => None,
            };
            let (server, answer, revision) = (waiting.server, waiting.answer, waiting.revision);
            self.save_actions.waiting = None;
            let current = self
                .ws
                .buffers
                .iter()
                .find(|b| b.path.as_ref() == Some(&path))
                .map(|b| b.document.revision());
            if let (Some(value), true) = (result, current == Some(revision)) {
                self.apply_save_answer(&path, server, answer, value);
                if self.save_actions.waiting.is_some() {
                    return;
                }
            }
        }
        while let Some(step) = self.save_actions.steps.pop_front() {
            if self.start_save_step(&path, step) {
                return;
            }
        }
        // Done: save.
        self.save_actions = SaveActions::default();
        if let Some(index) = self
            .ws
            .buffers
            .iter()
            .position(|b| b.path.as_ref() == Some(&path))
        {
            self.save_buffer_at(index);
        }
    }

    /// Sends the request of a step. False when it does not apply.
    fn start_save_step(&mut self, path: &PathBuf, step: Step) -> bool {
        self.sync_documents();
        let Some(buf) = self
            .ws
            .buffers
            .iter()
            .find(|b| b.path.as_ref() == Some(path))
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
                    ServerRef::Fe(s.kind),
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
                        ServerRef::Fe(kind),
                        Answer::Actions,
                        s.client
                            .code_action_only(path, whole, Vec::new(), &[fix_all_kind(kind)]),
                    )
                }),
            Step::Reformat => self.fe.formatter_for(path).ok().map(|s| {
                (
                    ServerRef::Fe(s.kind),
                    Answer::Edits,
                    s.client.formatting(path, tab_size, spaces),
                )
            }),
        };
        let Some((server, answer, rx)) = request else {
            return false;
        };
        self.save_actions.waiting = Some(Waiting {
            server,
            answer,
            revision,
            since: Instant::now(),
            rx,
        });
        true
    }

    fn apply_save_answer(
        &mut self,
        path: &PathBuf,
        server: ServerRef,
        answer: Answer,
        value: Value,
    ) {
        match answer {
            Answer::Edits => {
                let edits = value.as_array().cloned().unwrap_or_default();
                if !edits.is_empty() {
                    let edit = json!({ "changes": { phpide_lsp::path_to_uri(path): edits } });
                    self.apply_workspace_edit(&edit, "Reformat on save");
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
                let Some(action) = action else { return };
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
                            .ws
                            .buffers
                            .iter()
                            .find(|b| b.path.as_ref() == Some(path))
                            .map(|b| b.document.revision())
                            .unwrap_or_default();
                        self.save_actions.waiting = Some(Waiting {
                            server,
                            answer: Answer::Resolved,
                            revision,
                            since: Instant::now(),
                            rx: lsp.code_action_resolve(&action),
                        });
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
}
