//! Language features on top of the editor (Phase 5): Quick Documentation
//! (hover, Ctrl+Q), Parameter Info (Ctrl+P), Rename (Shift+F6), context
//! actions (Alt+Enter), Reformat Code (Ctrl+Alt+L), File Structure
//! (Ctrl+F12), edits and messages the server sends, and the server log.

use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::app_lsp::{client_of, running_client, ServerRef};
use crate::design::components::{Dialog, ListRow, TextInput};

/// How long the pointer rests on a word before its documentation shows.
const HOVER_DELAY: Duration = Duration::from_millis(500);
/// How long after `;`, `}` or Enter (with no more typing) the project's
/// formatter formats what was typed.
pub(crate) const ON_TYPE_DELAY: Duration = Duration::from_millis(300);
const POPUP_WIDTH: f32 = 460.0;
/// Quick documentation (hover): as wide as its longest line, up to this.
const HOVER_MAX_WIDTH: f32 = 600.0;
const HOVER_MIN_WIDTH: f32 = 280.0;

#[derive(Default)]
pub struct IntelState {
    pub signature: SignatureState,
    pub hover: HoverState,
    pub rename: Option<RenameState>,
    pub actions: Option<ActionsState>,
    /// Reformat Code in flight: (path, revision, answer).
    pub formatting: Option<(PathBuf, u64, mpsc::Receiver<Value>)>,
    /// Code action being resolved before it is applied, and its server.
    pub resolving_action: Option<(ServerRef, mpsc::Receiver<Value>)>,
    /// Optimize Imports in flight: its server, file, revision and answer.
    pub organizing: Option<(ServerRef, PathBuf, u64, mpsc::Receiver<Value>)>,
    /// Format on type in flight.
    pub on_type: Option<OnTypeRequest>,
    /// A typed `;`, `}` or Enter to format once typing pauses.
    pub on_type_due: Option<OnTypeDue>,
    /// The other half of the JSX tag at the caret (linked editing).
    pub linked: Option<LinkedState>,
    pub structure: Option<StructureState>,
    pub log_open: bool,
    /// Whose log the log dialog shows (the PHP server when `None`).
    pub log_server: Option<ServerRef>,
}

/// Format on type asked: the answer, and what of it applies.
pub struct OnTypeRequest {
    pub path: PathBuf,
    pub revision: u64,
    pub rx: mpsc::Receiver<Value>,
    /// The chars the typed character formats (`None`: the server's own
    /// on-type formatting, applied whole).
    pub range: Option<(usize, usize)>,
    /// Chars left alone (the new line after Enter: its indentation is the
    /// user's).
    pub keep_out: Option<(usize, usize)>,
}

/// A typed character waiting for typing to pause.
pub struct OnTypeDue {
    pub path: PathBuf,
    pub revision: u64,
    pub caret: usize,
    pub typed: char,
    pub at: Instant,
}

#[derive(Default)]
pub struct SignatureState {
    pub open: bool,
    path: Option<PathBuf>,
    /// (revision, caret) the shown help was asked for.
    asked: Option<(u64, usize)>,
    rx: Option<mpsc::Receiver<Value>>,
    pub help: Option<Value>,
}

#[derive(Default)]
pub struct HoverState {
    /// Char under the pointer and since when.
    resting: Option<(usize, Instant, egui::Pos2)>,
    pending: Option<(PathBuf, usize, mpsc::Receiver<Value>)>,
    pub shown: Option<HoverPopup>,
    /// Screen rect of the popup last frame (the pointer may move into it).
    rect: Option<egui::Rect>,
}

pub struct HoverPopup {
    path: PathBuf,
    /// Char the documentation is about.
    at: usize,
    revision: u64,
    anchor: egui::Pos2,
    pub text: Option<String>,
    pub diagnostics: Vec<(phpide_core::Severity, String)>,
    /// Opened with Ctrl+Q: stays until Esc or the caret moves.
    keyboard: bool,
}

pub struct RenameState {
    path: PathBuf,
    at: usize,
    revision: u64,
    pub name: String,
    original: String,
    prepare: Option<mpsc::Receiver<Value>>,
    request: Option<mpsc::Receiver<Value>>,
    focus: bool,
}

pub struct ActionsState {
    path: PathBuf,
    revision: u64,
    /// One answer per server asked (the language server, the linters).
    rx: Vec<(ServerRef, mpsc::Receiver<Value>)>,
    pub items: Vec<(ServerRef, Value)>,
    selected: usize,
}

impl IntelState {
    /// Tests: how many linked ranges the caret has.
    #[cfg(test)]
    pub(crate) fn linked_ranges(&self) -> usize {
        self.linked.as_ref().map_or(0, |l| l.ranges.len())
    }
}

/// Ranges edited together (a JSX tag's opening and closing names).
pub struct LinkedState {
    path: PathBuf,
    revision: u64,
    caret: usize,
    ranges: Vec<(usize, usize)>,
    rx: Option<mpsc::Receiver<Value>>,
}

/// JSX may be in these files.
fn jsx_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("tsx" | "jsx" | "js")
    )
}

/// The caret is in a tag name: `<Name` or `</Name`.
fn in_tag_name(doc: &phpide_core::Document, caret: usize) -> bool {
    let (word, start) = completion::word_around(doc, caret);
    if word.is_empty() || start == 0 {
        return false;
    }
    let rope = doc.rope();
    match rope.char(start - 1) {
        '<' => true,
        '/' => start >= 2 && rope.char(start - 2) == '<',
        _ => false,
    }
}

/// Text edits to apply, and the linked ranges once they are applied.
type Mirror = (Vec<Value>, Vec<(usize, usize)>);

/// The edits that copy a change made inside one linked range to the
/// others, and the ranges once they are applied. `None` unless the only
/// change since the ranges were asked lies inside one of them, at the caret.
fn mirror_linked(doc: &phpide_core::Document, state: &LinkedState, caret: usize) -> Option<Mirror> {
    let applied = doc.changes_since(state.revision)?;
    let [set] = applied.as_slice() else {
        return None;
    };
    let [change] = set.changes.changes() else {
        return None;
    };
    let k = state
        .ranges
        .iter()
        .position(|(a, b)| *a <= change.start && change.end <= *b)?;
    let (a, b) = state.ranges[k];
    let delta = change.text.chars().count() as isize - (change.end - change.start) as isize;
    let new_b = (b as isize + delta).max(a as isize) as usize;
    if !(a <= caret && caret <= new_b) || new_b > doc.len_chars() {
        return None;
    }
    let text = doc.rope().slice(a..new_b).to_string();
    if text
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '/'))
    {
        return None;
    }
    // The ranges in the text as it is now, the edited one first.
    let shift = |p: usize| {
        if p >= b {
            (p as isize + delta) as usize
        } else {
            p
        }
    };
    let mut now: Vec<(usize, usize, bool)> = state
        .ranges
        .iter()
        .enumerate()
        .map(|(j, (s, e))| {
            if j == k {
                (a, new_b, false)
            } else {
                (shift(*s), shift(*e), true)
            }
        })
        .collect();
    now.sort_by_key(|r| r.0);
    let enc = phpide_core::PositionEncoding::Utf16;
    let mut edits = Vec::new();
    let mut after = Vec::new();
    let mut moved: isize = 0;
    let len = text.chars().count();
    for (s, e, copy) in now {
        let start = (s as isize + moved) as usize;
        if copy {
            if doc.rope().slice(s..e) != text.as_str() {
                edits.push(json!({
                    "range": phpide_lsp::lsp_range(
                        doc.line_col_encoded(s, enc),
                        doc.line_col_encoded(e, enc)
                    ),
                    "newText": text
                }));
            }
            moved += len as isize - (e - s) as isize;
        }
        after.push((start, start + len));
    }
    Some((edits, after))
}

pub struct StructureState {
    query: String,
    selected: usize,
}

impl PhpIdeApp {
    /// The language server of `path` (PHP or frontend) when it is running.
    fn running_lsp_for(&self, path: &Path) -> Option<&LspClient> {
        running_client(&self.lsp, &self.fe, path)
    }

    /// Name of the language server of `path`, for messages.
    pub(crate) fn server_name_for(&self, path: &Path) -> String {
        if phpide_php::Php::is_php_file(path) {
            self.lsp_name.clone()
        } else {
            self.fe
                .for_path(path)
                .map(|s| s.launch.label.clone())
                .unwrap_or_else(|| "the language server".to_string())
        }
    }

    /// Active file, its revision and the caret as an LSP position.
    fn caret_position(&self) -> Option<(PathBuf, u64, usize, usize, usize)> {
        let buf = self.ws.active_buffer()?;
        let path = buf.path.clone()?;
        let caret = self.cursor_char.min(buf.document.len_chars());
        let (line, col) = buf
            .document
            .line_col_encoded(caret, phpide_core::PositionEncoding::Utf16);
        Some((path, buf.document.revision(), caret, line, col))
    }

    /// Reads every pending answer of the features in this module.
    pub(crate) fn poll_intel(&mut self) {
        self.poll_server_edits();
        self.poll_organize_imports();
        self.poll_on_type_formatting();
        self.poll_linked_editing();
        self.poll_signature();
        self.poll_hover();
        self.poll_rename();
        self.poll_actions();
        self.poll_formatting();
    }

    // ----------------------------------------------------------------- server

    /// `workspace/applyEdit` and `window/showMessage` from the servers,
    /// and the pages they ask to open (an ESLint rule's documentation).
    fn poll_server_edits(&mut self) {
        let mut edits = Vec::new();
        let mut messages = Vec::new();
        if let Some(lsp) = &self.lsp {
            edits.extend(lsp.take_apply_edits());
            for (_, text) in lsp.take_messages() {
                messages.push(format!("{}: {text}", self.lsp_name));
            }
        }
        let (fe_edits, fe_messages, urls) = self.fe.take_server_output();
        edits.extend(fe_edits);
        messages.extend(fe_messages);
        for edit in edits {
            self.apply_workspace_edit(&edit, "server edit");
        }
        if let Some(text) = messages.last() {
            self.ws.message = text.clone();
        }
        for url in urls {
            if let Err(e) = services::desktop::open_url(&url) {
                self.ws.message = e;
            }
        }
    }

    /// Applies a `WorkspaceEdit` as one undo step. Returns (files, edits).
    pub(crate) fn apply_workspace_edit(
        &mut self,
        edit: &Value,
        label: &str,
    ) -> Option<(usize, usize)> {
        let Some(parsed) = phpide_lsp::edits::parse_workspace_edit(edit) else {
            self.ws.message = format!("{label}: the server sent an edit that cannot be applied");
            return None;
        };
        if parsed.is_empty() {
            return Some((0, 0));
        }
        let mut store = WsStore(&mut self.ws);
        match workspace_edit::apply(&mut store, &parsed, label, &mut self.refactor_undo) {
            Ok((files, edits, _)) => Some((files, edits)),
            Err(error) => {
                self.ws.message = format!("{label}: {error}");
                None
            }
        }
    }

    // ------------------------------------------------------- format on type

    /// After `typed` in a frontend file: `;`, `}` and Enter format what they
    /// end, with whoever formats the file — the language server, or the
    /// project's formatter (Biome, Oxfmt, dprint, Prettier). A server's own
    /// on-type formatting answers at once; otherwise the statement, block
    /// or line is formatted as a range once typing pauses
    /// ([`ON_TYPE_DELAY`]), and only if nothing was typed since.
    pub(crate) fn format_on_type(&mut self, typed: char) {
        if !self.settings.js_format_on_type || !matches!(typed, ';' | '}' | '\n') {
            return;
        }
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let Some(path) = buf.path.clone() else { return };
        if phpide_php::Php::is_php_file(&path) {
            return;
        }
        let revision = buf.document.revision();
        let caret = self.cursor_char.min(buf.document.len_chars());
        let own = match self.fe.formatter_for(&path) {
            Err(_) => return,
            Ok(fe_servers::FormatWith::Server(server)) => server
                .client
                .capabilities()
                .on_type_formatting_triggers
                .iter()
                .any(|t| t.starts_with(typed)),
            Ok(fe_servers::FormatWith::Prettier(_)) => false,
        };
        if own {
            self.sync_documents();
            let Some((path, revision, _, line, col)) = self.caret_position() else {
                return;
            };
            let (tab_size, spaces) = self.settings.indent_options();
            let Ok(fe_servers::FormatWith::Server(server)) = self.fe.formatter_for(&path) else {
                return;
            };
            let rx = server
                .client
                .on_type_formatting(&path, (line, col), typed, tab_size, spaces);
            self.intel.on_type = Some(OnTypeRequest {
                path,
                revision,
                rx,
                range: None,
                keep_out: None,
            });
            return;
        }
        self.intel.on_type_due = Some(OnTypeDue {
            path,
            revision,
            caret,
            typed,
            at: Instant::now(),
        });
    }

    fn poll_on_type_formatting(&mut self) {
        if self
            .intel
            .on_type_due
            .as_ref()
            .is_some_and(|due| due.at.elapsed() >= ON_TYPE_DELAY)
        {
            if let Some(due) = self.intel.on_type_due.take() {
                self.format_typed_range(due);
            }
        }
        let Some(request) = &self.intel.on_type else {
            return;
        };
        let value = match request.rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.intel.on_type = None;
                return;
            }
        };
        let Some(request) = self.intel.on_type.take() else {
            return;
        };
        // Typed on since: the answer is for an older text.
        let Some(text) = self
            .ws
            .buffers
            .iter()
            .find(|b| b.path.as_ref() == Some(&request.path))
            .filter(|b| b.document.revision() == request.revision)
            .map(|b| b.document.text())
        else {
            return;
        };
        // A syntax error while typing is normal: nothing to say.
        let edits = value.as_array().cloned().unwrap_or_default();
        let edits = match request.range {
            None => edits,
            Some(range) => {
                // The formatter's edits may be coarse (one edit for the
                // whole file): the text they make is diffed again, and only
                // what changed around the typed range is kept.
                let Some(formatted) = crate::fe_format::apply_text_edits(&text, &edits) else {
                    return;
                };
                let changes = crate::fe_format::char_changes(&text, &formatted);
                let kept = crate::fe_format::changes_in(changes, range, request.keep_out);
                crate::fe_format::chars_to_edits(&text, &kept)
            }
        };
        if !edits.is_empty() {
            self.apply_format_edits(&request.path, &edits, "Format on type");
        }
    }

    /// Formats what a typed character ended, if nothing was typed since.
    fn format_typed_range(&mut self, due: OnTypeDue) {
        let Some(text) = self
            .ws
            .active_buffer()
            .filter(|b| b.path.as_ref() == Some(&due.path))
            .filter(|b| b.document.revision() == due.revision)
            .map(|b| b.document.text())
        else {
            return;
        };
        let Some(range) = crate::fe_format::on_type_range(&text, due.caret, due.typed) else {
            return;
        };
        let keep_out = (due.typed == '\n').then(|| crate::fe_format::line_bounds(&text, due.caret));
        self.sync_documents();
        let (tab_size, spaces) = self.settings.indent_options();
        if let Ok(rx) = self
            .fe
            .format_request(&due.path, &text, Some(range), tab_size, spaces)
        {
            self.intel.on_type = Some(OnTypeRequest {
                path: due.path,
                revision: due.revision,
                rx,
                range: Some(range),
                keep_out,
            });
        }
    }

    // -------------------------------------------------------- linked editing

    /// JSX tags: asks for the linked ranges of the tag name at the caret,
    /// and copies an edit made in one to the others.
    fn poll_linked_editing(&mut self) {
        if let Some(state) = self.intel.linked.as_mut() {
            if let Some(rx) = &state.rx {
                match rx.try_recv() {
                    Ok(value) => {
                        state.rx = None;
                        let doc = self
                            .ws
                            .buffers
                            .iter()
                            .find(|b| b.path.as_ref() == Some(&state.path))
                            .map(|b| &b.document)
                            .filter(|d| d.revision() == state.revision);
                        state.ranges = match doc {
                            Some(doc) => value["ranges"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|r| crate::lsp_features::char_range(doc, r))
                                .collect(),
                            None => Vec::new(),
                        };
                    }
                    Err(mpsc::TryRecvError::Disconnected) => state.rx = None,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
        }
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let Some(path) = buf.path.clone().filter(|p| jsx_file(p)) else {
            self.intel.linked = None;
            return;
        };
        let revision = buf.document.revision();
        let caret = self.cursor_char.min(buf.document.len_chars());
        // An edit in one range: the same text in the others.
        let mirror = self
            .intel
            .linked
            .as_ref()
            .filter(|s| {
                s.path == path && s.rx.is_none() && s.revision != revision && s.ranges.len() > 1
            })
            .and_then(|s| mirror_linked(&buf.document, s, caret));
        if let Some((edits, ranges)) = mirror {
            if !edits.is_empty() {
                let edit = json!({ "changes": { phpide_lsp::path_to_uri(&path): edits } });
                self.apply_workspace_edit(&edit, "Rename tag");
            }
            let revision = self
                .ws
                .active_buffer()
                .map(|b| b.document.revision())
                .unwrap_or(revision);
            self.intel.linked = Some(LinkedState {
                path,
                revision,
                caret: self.cursor_char,
                ranges,
                rx: None,
            });
            return;
        }
        let asked = self
            .intel
            .linked
            .as_ref()
            .is_some_and(|s| s.path == path && s.revision == revision && s.caret == caret);
        if asked {
            return;
        }
        if !in_tag_name(&buf.document, caret) {
            self.intel.linked = None;
            return;
        }
        let (line, col) = buf
            .document
            .line_col_encoded(caret, phpide_core::PositionEncoding::Utf16);
        self.sync_documents();
        let Some(lsp) = self
            .running_lsp_for(&path)
            .filter(|lsp| lsp.capabilities().linked_editing_range_provider)
        else {
            self.intel.linked = None;
            return;
        };
        let rx = lsp.linked_editing_range(&path, line, col);
        self.intel.linked = Some(LinkedState {
            path,
            revision,
            caret,
            ranges: Vec::new(),
            rx: Some(rx),
        });
    }

    // ---------------------------------------------------------- parameter info

    /// Ctrl+P, or `(` / `,` typed: asks for the signature at the caret.
    pub(crate) fn start_signature_help(&mut self, trigger: Option<char>, retrigger: bool) {
        self.sync_documents();
        let Some((path, revision, caret, line, col)) = self.caret_position() else {
            return;
        };
        let Some(lsp) = self.running_lsp_for(&path) else {
            if trigger.is_none() && !retrigger {
                self.ws.message = "Parameter Info needs a language server".to_string();
            }
            return;
        };
        if !lsp.capabilities().signature_help_provider {
            return;
        }
        let rx = lsp.signature_help(&path, line, col, trigger, retrigger);
        let state = &mut self.intel.signature;
        state.path = Some(path);
        state.asked = Some((revision, caret));
        state.rx = Some(rx);
        if !retrigger && trigger.is_none() {
            state.open = true;
        }
    }

    fn poll_signature(&mut self) {
        let state = &mut self.intel.signature;
        if let Some(rx) = &state.rx {
            match rx.try_recv() {
                Ok(value) => {
                    state.rx = None;
                    let has = value["signatures"]
                        .as_array()
                        .is_some_and(|s| !s.is_empty());
                    state.open = has;
                    state.help = has.then_some(value);
                }
                Err(mpsc::TryRecvError::Disconnected) => state.rx = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if !state.open {
            return;
        }
        // Follow the caret: ask again when it moves or the text changes.
        let (path, asked, waiting) = (state.path.clone(), state.asked, state.rx.is_some());
        match self.caret_position() {
            Some((current, revision, caret, _, _)) if Some(&current) == path.as_ref() => {
                if !waiting && asked != Some((revision, caret)) {
                    self.start_signature_help(None, true);
                }
            }
            _ => {
                self.intel.signature.open = false;
                self.intel.signature.help = None;
            }
        }
    }

    pub(crate) fn signature_popup(&mut self, ctx: &egui::Context) {
        if !self.intel.signature.open {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !self.completion.open {
            self.intel.signature = SignatureState::default();
            return;
        }
        let Some(help) = self.intel.signature.help.clone() else {
            return;
        };
        let Some(caret) = self.editors.caret_rect else {
            return;
        };
        let active_signature = help["activeSignature"].as_u64().unwrap_or(0) as usize;
        let signatures = help["signatures"].as_array().cloned().unwrap_or_default();
        let Some(signature) = signatures.get(active_signature).or(signatures.first()) else {
            return;
        };
        let active = signature["activeParameter"]
            .as_u64()
            .or(help["activeParameter"].as_u64())
            .unwrap_or(0) as usize;
        let label = signature["label"].as_str().unwrap_or("").to_string();
        let ranges = parameter_ranges(&label, signature["parameters"].as_array());
        let p = crate::design::theme::current(ctx).palette;
        let font = egui::FontId::monospace(crate::design::tokens::typography::BODY);
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = POPUP_WIDTH;
        let mut cursor = 0;
        let chars: Vec<char> = label.chars().collect();
        let push = |job: &mut egui::text::LayoutJob, from: usize, to: usize, strong: bool| {
            if to <= from {
                return;
            }
            let text: String = chars[from..to].iter().collect();
            job.append(
                &text,
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color: if strong {
                        p.text_primary
                    } else {
                        p.text_secondary
                    },
                    background: if strong {
                        p.bg_selected
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
            );
        };
        if let Some(&(a, b)) = ranges.get(active) {
            push(&mut job, cursor, a, false);
            push(&mut job, a, b, true);
            cursor = b;
        }
        push(&mut job, cursor, chars.len(), false);
        let parameter_doc = signature["parameters"]
            .get(active)
            .and_then(|param| phpide_lsp::documentation_text(&param["documentation"]));
        let doc = phpide_lsp::documentation_text(&signature["documentation"]);
        let count = signatures.len();
        egui::Area::new(egui::Id::new("parameter-info"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(caret.left() - 8.0, caret.top() - 4.0))
            .constrain(true)
            .interactable(false)
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_max_width(POPUP_WIDTH);
                        ui.horizontal(|ui| {
                            if count > 1 {
                                ui.weak(format!("{}/{count}", active_signature + 1));
                            }
                            ui.add(egui::Label::new(job).wrap());
                        });
                        if let Some(text) = parameter_doc.or(doc) {
                            ui.separator();
                            crate::markdown::show(ui, &text, POPUP_WIDTH);
                        }
                    });
            });
    }

    // -------------------------------------------------------- documentation

    /// The pointer rests on `pos` (from the editor) at `pointer`.
    pub(crate) fn note_hover(&mut self, pos: Option<usize>, pointer: Option<egui::Pos2>) {
        let state = &mut self.intel.hover;
        let over_popup =
            matches!((state.rect, pointer), (Some(r), Some(p)) if r.expand(8.0).contains(p));
        match (pos, pointer) {
            (Some(pos), Some(pointer)) => {
                let same_word = state.resting.is_some_and(|(at, _, _)| {
                    self.ws.active_buffer().is_some_and(|b| {
                        completion::word_around(&b.document, at).1
                            == completion::word_around(&b.document, pos).1
                    })
                });
                if !same_word {
                    state.resting = Some((pos, Instant::now(), pointer));
                    if state.shown.as_ref().is_some_and(|s| !s.keyboard) && !over_popup {
                        state.shown = None;
                        state.rect = None;
                    }
                }
            }
            _ => {
                state.resting = None;
                if !over_popup && state.shown.as_ref().is_some_and(|s| !s.keyboard) {
                    state.shown = None;
                    state.rect = None;
                }
            }
        }
    }

    /// Ctrl+Q: documentation of the element at the caret.
    pub(crate) fn quick_documentation(&mut self) {
        self.sync_documents();
        let Some((path, revision, caret, line, col)) = self.caret_position() else {
            return;
        };
        let anchor = self
            .editors
            .caret_rect
            .map(|r| r.left_bottom() + egui::vec2(0.0, 4.0))
            .unwrap_or(egui::pos2(200.0, 200.0));
        let diagnostics = self.diagnostics_at(&path, caret);
        // SQL: the table or column from the database catalog.
        if let Some(text) = self.sql_documentation() {
            if text.is_none() && diagnostics.is_empty() {
                self.ws.message = "No documentation found".to_string();
                return;
            }
            self.intel.hover.shown = Some(HoverPopup {
                path,
                at: caret,
                revision,
                anchor,
                text,
                diagnostics,
                keyboard: true,
            });
            self.intel.hover.pending = None;
            return;
        }
        let rx = self
            .running_lsp_for(&path)
            .filter(|lsp| lsp.capabilities().hover_provider)
            .map(|lsp| lsp.hover(&path, line, col));
        if rx.is_none() && diagnostics.is_empty() {
            self.ws.message = "No documentation found".to_string();
            return;
        }
        self.intel.hover.shown = Some(HoverPopup {
            path: path.clone(),
            at: caret,
            revision,
            anchor,
            text: None,
            diagnostics,
            keyboard: true,
        });
        self.intel.hover.pending = rx.map(|rx| (path, caret, rx));
    }

    fn diagnostics_at(&self, path: &Path, pos: usize) -> Vec<(phpide_core::Severity, String)> {
        let Some(buf) = self.ws.active_buffer() else {
            return Vec::new();
        };
        let doc = &buf.document;
        let line = doc.rope().char_to_line(pos.min(doc.len_chars()));
        let (_, word_start) = completion::word_around(doc, pos);
        self.ws
            .diagnostics
            .iter()
            .filter(|d| d.path == path && d.line == line + 1)
            .filter(|d| {
                let start = doc.line_start(line) + d.col.saturating_sub(1);
                let (word, from) = completion::word_around(doc, start);
                let end = (from + word.chars().count()).max(start + 1);
                (start <= pos && pos <= end) || from == word_start
            })
            .map(|d| (d.severity, d.message.clone()))
            .collect()
    }

    fn poll_hover(&mut self) {
        // Answers.
        if let Some((path, at, rx)) = &self.intel.hover.pending {
            match rx.try_recv() {
                Ok(value) => {
                    let (path, at) = (path.clone(), *at);
                    self.intel.hover.pending = None;
                    let text = phpide_lsp::documentation_text(&value["contents"]);
                    if let Some(shown) = self.intel.hover.shown.as_mut() {
                        if shown.path == path && shown.at == at {
                            shown.text = text;
                            if shown.text.is_none() && shown.diagnostics.is_empty() {
                                if shown.keyboard {
                                    self.ws.message = "No documentation found".to_string();
                                }
                                self.intel.hover.shown = None;
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.intel.hover.pending = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // A keyboard popup closes when the caret or the text moves.
        if let Some(shown) = &self.intel.hover.shown {
            let current = self
                .ws
                .active_buffer()
                .map(|b| (b.path.clone(), b.document.revision()));
            let moved = current != Some((Some(shown.path.clone()), shown.revision))
                || (shown.keyboard && self.cursor_char != shown.at);
            if moved {
                self.intel.hover.shown = None;
                self.intel.hover.rect = None;
            }
        }
        // The pointer rested long enough: ask.
        let Some((pos, since, pointer)) = self.intel.hover.resting else {
            return;
        };
        if since.elapsed() < HOVER_DELAY {
            return;
        }
        if self
            .intel
            .hover
            .shown
            .as_ref()
            .is_some_and(|s| s.at == pos || s.keyboard)
        {
            return;
        }
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let Some(path) = buf.path.clone() else { return };
        let revision = buf.document.revision();
        let (line, col) = buf
            .document
            .line_col_encoded(pos, phpide_core::PositionEncoding::Utf16);
        let diagnostics = self.diagnostics_at(&path, pos);
        self.sync_documents();
        let rx = self
            .running_lsp_for(&path)
            .filter(|lsp| lsp.capabilities().hover_provider)
            .map(|lsp| lsp.hover(&path, line, col));
        if rx.is_none() && diagnostics.is_empty() {
            self.intel.hover.resting = None;
            return;
        }
        self.intel.hover.shown = Some(HoverPopup {
            path: path.clone(),
            at: pos,
            revision,
            anchor: pointer + egui::vec2(0.0, 18.0),
            text: None,
            diagnostics,
            keyboard: false,
        });
        self.intel.hover.pending = rx.map(|rx| (path, pos, rx));
    }

    pub(crate) fn hover_popup(&mut self, ctx: &egui::Context) {
        if let Some((_, since, _)) = self.intel.hover.resting {
            if since.elapsed() < HOVER_DELAY {
                ctx.request_repaint_after(HOVER_DELAY - since.elapsed());
            }
        }
        let Some(shown) = &self.intel.hover.shown else {
            return;
        };
        if shown.keyboard && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.intel.hover.shown = None;
            return;
        }
        if shown.text.is_none() && shown.diagnostics.is_empty() {
            return;
        }
        let p = crate::design::theme::current(ctx).palette;
        // A fixed width for this text: an area remembers its size, and text
        // wrapped at the width of the frame before only ever got narrower.
        let natural = shown
            .text
            .as_deref()
            .map_or(0.0, |text| crate::markdown::natural_width(ctx, text))
            .max(
                shown
                    .diagnostics
                    .iter()
                    .map(|(_, message)| {
                        ctx.fonts_mut(|fonts| {
                            fonts
                                .layout_no_wrap(
                                    message.clone(),
                                    egui::FontId::proportional(
                                        crate::design::tokens::typography::BODY,
                                    ),
                                    p.text_primary,
                                )
                                .size()
                                .x
                        }) + 22.0
                    })
                    .fold(0.0, f32::max),
            );
        let width = natural
            .clamp(HOVER_MIN_WIDTH, HOVER_MAX_WIDTH)
            .min(ctx.content_rect().width() - 40.0);
        let max_height = (ctx.content_rect().height() * 0.6).clamp(240.0, 520.0);
        let response = egui::Area::new(egui::Id::new("quick-documentation"))
            .order(egui::Order::Tooltip)
            .fixed_pos(shown.anchor)
            .constrain(true)
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        for (severity, message) in &shown.diagnostics {
                            let (icon, color) = match severity {
                                phpide_core::Severity::Error => {
                                    (phpide_icons::IconId::Error, p.error)
                                }
                                phpide_core::Severity::Warning => {
                                    (phpide_icons::IconId::Warning, p.warning)
                                }
                                _ => (phpide_icons::IconId::Info, p.info),
                            };
                            ui.horizontal_top(|ui| {
                                crate::design::components::icon(ui, icon, 14.0, color);
                                ui.add(egui::Label::new(message).wrap());
                            });
                        }
                        if let Some(text) = &shown.text {
                            if !shown.diagnostics.is_empty() {
                                ui.separator();
                            }
                            egui::ScrollArea::vertical()
                                .max_height(max_height)
                                .show(ui, |ui| crate::markdown::show(ui, text, width));
                        }
                    });
            })
            .response;
        self.intel.hover.rect = Some(response.rect);
    }

    // ----------------------------------------------------------------- rename

    /// Shift+F6 in the editor.
    pub(crate) fn rename_symbol(&mut self) {
        self.sync_documents();
        let Some((path, revision, caret, line, col)) = self.caret_position() else {
            return;
        };
        let Some(lsp) = self.running_lsp_for(&path) else {
            self.ws.message = "Rename needs a language server".to_string();
            return;
        };
        let caps = lsp.capabilities();
        if !caps.rename_provider {
            self.ws.message = format!("{} cannot rename symbols", self.server_name_for(&path));
            return;
        }
        let word = self
            .ws
            .active_buffer()
            .map(|b| completion::word_around(&b.document, caret).0)
            .unwrap_or_default();
        let prepare = caps
            .prepare_rename
            .then(|| lsp.prepare_rename(&path, line, col));
        if prepare.is_none() && word.is_empty() {
            self.ws.message = "Nothing to rename at the caret".to_string();
            return;
        }
        self.intel.rename = Some(RenameState {
            path,
            at: caret,
            revision,
            name: word.clone(),
            original: word,
            prepare,
            request: None,
            focus: true,
        });
    }

    fn poll_rename(&mut self) {
        let Some(state) = self.intel.rename.as_mut() else {
            return;
        };
        if let Some(rx) = &state.prepare {
            match rx.try_recv() {
                Ok(value) => {
                    state.prepare = None;
                    if value.is_null() || value.get("code").is_some() {
                        let reason = value["message"]
                            .as_str()
                            .unwrap_or("This element cannot be renamed")
                            .to_string();
                        self.intel.rename = None;
                        self.ws.message = reason;
                        return;
                    }
                    let placeholder =
                        value["placeholder"].as_str().map(String::from).or_else(|| {
                            // A bare range: the text it covers.
                            let range = if value.get("range").is_some() {
                                &value["range"]
                            } else {
                                &value
                            };
                            let buf = self.ws.active_buffer()?;
                            let start = phpide_lsp::sync::char_at(&buf.document, &range["start"]);
                            let end = phpide_lsp::sync::char_at(&buf.document, &range["end"]);
                            Some(buf.document.rope().slice(start..end.max(start)).to_string())
                        });
                    if let Some(name) = placeholder.filter(|n| !n.is_empty()) {
                        state.original = name.clone();
                        state.name = name;
                        state.focus = true;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => state.prepare = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(state) = self.intel.rename.as_mut() else {
            return;
        };
        let Some(rx) = &state.request else { return };
        match rx.try_recv() {
            Ok(value) => {
                let (old, new) = (state.original.clone(), state.name.clone());
                self.intel.rename = None;
                if value.is_null() || value.get("code").is_some() {
                    self.ws.message = value["message"]
                        .as_str()
                        .unwrap_or("The server could not rename this element")
                        .to_string();
                    return;
                }
                let label = format!("Rename '{old}' to '{new}'");
                if let Some((files, edits)) = self.apply_workspace_edit(&value, &label) {
                    self.ws.message = format!(
                        "Renamed '{old}' to '{new}': {edits} occurrence{} in {files} file{}",
                        if edits == 1 { "" } else { "s" },
                        if files == 1 { "" } else { "s" }
                    );
                }
                self.editors.request_focus();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.intel.rename = None;
                self.ws.message = "The language server stopped during the rename".to_string();
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    pub(crate) fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(state) = self.intel.rename.as_mut() else {
            return;
        };
        let mut submit = false;
        let mut cancel = false;
        let busy = state.prepare.is_some() || state.request.is_some();
        let title = if state.original.is_empty() {
            "Rename".to_string()
        } else {
            format!("Rename '{}'", state.original)
        };
        let p = crate::design::theme::current(ctx).palette;
        egui::Modal::new(egui::Id::new("rename-symbol"))
            .backdrop_color(p.shadow)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.label(egui::RichText::new(title).strong());
                        ui.add_space(6.0);
                        let response = TextInput::new(&mut state.name)
                            .id_salt("rename-symbol-name")
                            .width(340.0)
                            .enabled(state.prepare.is_none())
                            .show(ui);
                        if state.focus && state.prepare.is_none() {
                            response.request_focus();
                            state.focus = false;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if busy {
                                crate::design::components::Spinner::show(ui, 14.0);
                            }
                            ui.weak("Updates every usage in the project (Edit › Undo Last Refactoring reverts it).");
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let ready = !busy
                                && !state.name.trim().is_empty()
                                && state.name != state.original;
                            if crate::design::components::Button::primary("Rename")
                                .enabled(ready)
                                .show(ui)
                                .clicked()
                            {
                                submit = true;
                            }
                            if crate::design::components::Button::new("Cancel")
                                .show(ui)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            cancel = true;
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && !busy
                            && !state.name.trim().is_empty()
                            && state.name != state.original
                        {
                            submit = true;
                        }
                    })
            });
        if cancel {
            self.intel.rename = None;
            self.editors.request_focus();
            return;
        }
        if submit {
            self.submit_rename();
        }
    }

    /// Tests: the name typed in the rename dialog, once it is ready.
    #[cfg(test)]
    pub(crate) fn rename_ready(&mut self, name: &str) -> bool {
        match self.intel.rename.as_mut() {
            Some(state) if state.prepare.is_none() => {
                state.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// Sends the rename the dialog holds (Rename button or Enter).
    pub(crate) fn submit_rename(&mut self) {
        let Some((path, revision, at, name)) = self
            .intel
            .rename
            .as_ref()
            .map(|s| (s.path.clone(), s.revision, s.at, s.name.trim().to_string()))
        else {
            return;
        };
        let current = self.ws.active_buffer().map(|b| b.document.revision());
        if current != Some(revision) {
            self.intel.rename = None;
            self.ws.message = "The file changed; rename again".to_string();
            return;
        }
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let (line, col) = buf
            .document
            .line_col_encoded(at, phpide_core::PositionEncoding::Utf16);
        self.sync_documents();
        let rx = self
            .running_lsp_for(&path)
            .map(|lsp| lsp.rename(&path, line, col, &name));
        match rx {
            Some(rx) => {
                let state = self.intel.rename.as_mut().unwrap();
                state.name = name;
                state.request = Some(rx);
            }
            None => self.intel.rename = None,
        }
    }

    // --------------------------------------------------------- context actions

    /// The servers whose code actions a file gets: the PHP server, or the
    /// frontend language server and linters of the file.
    fn action_servers(&self, path: &Path) -> Vec<(ServerRef, &LspClient)> {
        if phpide_php::Php::is_php_file(path) {
            return self
                .running_lsp_for(path)
                .map(|lsp| (ServerRef::Php, lsp))
                .into_iter()
                .collect();
        }
        self.fe
            .servers_for(path)
            .into_iter()
            .map(|s| (ServerRef::Fe(s.kind), &s.client))
            .collect()
    }

    /// The diagnostics a server published on `line`, for its actions.
    fn raw_diagnostics_on(&self, server: ServerRef, path: &Path, line: usize) -> Vec<Value> {
        match server {
            ServerRef::Php => self
                .lsp_raw_diagnostics
                .get(path)
                .map(|all| {
                    all.iter()
                        .filter(|(first, last, _)| *first <= line && line <= *last)
                        .map(|(_, _, raw)| raw.clone())
                        .collect()
                })
                .unwrap_or_default(),
            ServerRef::Fe(kind) => self.fe.raw_diagnostics(kind, path, line),
        }
    }

    /// Alt+Enter: quick fixes, refactorings and source actions at the
    /// caret, from every server of the file.
    pub(crate) fn show_context_actions(&mut self) {
        self.sync_documents();
        let Some((path, revision, caret, _, _)) = self.caret_position() else {
            return;
        };
        let (start, end) = self.editors.selection(&self.ws).unwrap_or((caret, caret));
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let enc = phpide_core::PositionEncoding::Utf16;
        let range = phpide_lsp::lsp_range(
            buf.document.line_col_encoded(start, enc),
            buf.document.line_col_encoded(end, enc),
        );
        let line = buf.document.rope().char_to_line(caret);
        let servers: Vec<(ServerRef, &LspClient)> = self
            .action_servers(&path)
            .into_iter()
            .filter(|(_, lsp)| lsp.capabilities().code_action_provider)
            .collect();
        if servers.is_empty() {
            self.ws.message = if self.action_servers(&path).is_empty() {
                "No context actions without a language server".to_string()
            } else {
                "No context actions available here".to_string()
            };
            return;
        }
        let mut answers = Vec::new();
        for (server, lsp) in servers {
            let diagnostics = self.raw_diagnostics_on(server, &path, line);
            answers.push((
                server,
                lsp.code_action(&path, range.clone(), diagnostics.clone()),
            ));
            // Source actions (organize imports, fix all) only come when
            // asked for by kind.
            if matches!(server, ServerRef::Fe(_)) {
                answers.push((
                    server,
                    lsp.code_action_only(&path, range.clone(), diagnostics, &["source"]),
                ));
            }
        }
        self.intel.actions = Some(ActionsState {
            path,
            revision,
            rx: answers,
            items: Vec::new(),
            selected: 0,
        });
    }

    fn poll_actions(&mut self) {
        if let Some((server, rx)) = &self.intel.resolving_action {
            if let Ok(action) = rx.try_recv() {
                let server = *server;
                self.intel.resolving_action = None;
                self.run_code_action(server, action, false);
            }
        }
        let Some(state) = self.intel.actions.as_mut() else {
            return;
        };
        if state.rx.is_empty() {
            return;
        }
        let mut arrived = Vec::new();
        state.rx.retain(|(server, rx)| match rx.try_recv() {
            Ok(value) => {
                arrived.push((*server, value));
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        for (server, value) in arrived {
            for action in value.as_array().cloned().unwrap_or_default() {
                let title = action["title"].as_str().unwrap_or_default();
                let duplicate = state
                    .items
                    .iter()
                    .any(|(s, a)| *s == server && a["title"].as_str() == Some(title));
                if action["disabled"].is_null() && !duplicate {
                    state.items.push((server, action));
                }
            }
        }
        // Preferred quick fixes first, as in the IDE's bulb menu; source
        // actions (organize imports, fix all) last.
        state.items.sort_by_key(|(_, a)| {
            let kind = a["kind"].as_str().unwrap_or("");
            (
                !a["isPreferred"].as_bool().unwrap_or(false),
                !kind.starts_with("quickfix"),
                kind.starts_with("source"),
            )
        });
        if state.rx.is_empty() && state.items.is_empty() {
            self.intel.actions = None;
            self.ws.message = "No context actions available here".to_string();
        }
    }

    /// Applies a code action: its edit, then its command, on the server
    /// that offered it.
    pub(crate) fn run_code_action(&mut self, server: ServerRef, action: Value, may_resolve: bool) {
        let title = action["title"]
            .as_str()
            .unwrap_or("Context action")
            .to_string();
        let lsp = || client_of(&self.lsp, &self.fe, server);
        // A bare Command.
        if action["command"].is_string() {
            if let Some(lsp) = lsp() {
                let _ = lsp.execute_command(&action);
                self.ws.message = title;
            }
            return;
        }
        let has_edit = action.get("edit").is_some_and(|e| !e.is_null());
        let has_command = action["command"].is_object();
        if !has_edit && !has_command && may_resolve {
            if let Some(lsp) = lsp() {
                self.intel.resolving_action = Some((server, lsp.code_action_resolve(&action)));
            }
            return;
        }
        if has_edit {
            if let Some((files, edits)) = self.apply_workspace_edit(&action["edit"], &title) {
                self.ws.message = format!(
                    "{title} ({edits} edit{} in {files} file{})",
                    if edits == 1 { "" } else { "s" },
                    if files == 1 { "" } else { "s" }
                );
            }
        }
        if has_command {
            if let Some(lsp) = client_of(&self.lsp, &self.fe, server) {
                let _ = lsp.execute_command(&action["command"]);
            }
        }
        self.editors.request_focus();
    }

    /// Optimize Imports (Ctrl+Alt+O): the server's "organize imports".
    pub(crate) fn optimize_imports(&mut self) {
        self.sync_documents();
        let Some((path, revision, _, _, _)) = self.caret_position() else {
            return;
        };
        let Some(lsp) = self.running_lsp_for(&path) else {
            self.ws.message = "Optimize Imports needs a language server".to_string();
            return;
        };
        let caps = lsp.capabilities();
        let offers = caps.code_action_kinds.is_empty()
            || caps
                .code_action_kinds
                .iter()
                .any(|k| k.starts_with("source.organizeImports") || k == "source");
        if !caps.code_action_provider || !offers {
            self.ws.message = format!("{} cannot organize imports", self.server_name_for(&path));
            return;
        }
        let Some(buf) = self.ws.active_buffer() else {
            return;
        };
        let end = buf.document.line_col_encoded(
            buf.document.len_chars(),
            phpide_core::PositionEncoding::Utf16,
        );
        let range = phpide_lsp::lsp_range((0, 0), end);
        let rx = lsp.code_action_only(&path, range, Vec::new(), &["source.organizeImports"]);
        self.intel.organizing = Some((ServerRef::of_path(&path), path, revision, rx));
        self.ws.message = "Optimizing imports…".to_string();
    }

    fn poll_organize_imports(&mut self) {
        let Some((server, path, revision, rx)) = &self.intel.organizing else {
            return;
        };
        let value = match rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.intel.organizing = None;
                return;
            }
        };
        let (server, path, revision) = (*server, path.clone(), *revision);
        self.intel.organizing = None;
        let current = self
            .ws
            .buffers
            .iter()
            .find(|b| b.path.as_ref() == Some(&path))
            .map(|b| b.document.revision());
        if current != Some(revision) {
            self.ws.message = "The file changed; optimize imports again".to_string();
            return;
        }
        let action = value.as_array().and_then(|actions| {
            actions
                .iter()
                .find(|a| {
                    a["kind"]
                        .as_str()
                        .is_some_and(|k| k.starts_with("source.organizeImports"))
                })
                .cloned()
        });
        match action {
            Some(action) => self.run_code_action(server, action, true),
            None => self.ws.message = "The imports are already optimized".to_string(),
        }
    }

    pub(crate) fn context_actions_popup(&mut self, ctx: &egui::Context) {
        let Some(state) = self.intel.actions.as_mut() else {
            return;
        };
        let stale = self
            .ws
            .active_buffer()
            .map(|b| {
                (b.path.as_ref() != Some(&state.path)) || b.document.revision() != state.revision
            })
            .unwrap_or(true);
        if stale {
            self.intel.actions = None;
            return;
        }
        if state.items.is_empty() {
            return;
        }
        let (mut down, mut up, mut enter, mut escape) = (false, false, false, false);
        ctx.input_mut(|i| {
            down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            escape = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        });
        let len = state.items.len();
        if down {
            state.selected = (state.selected + 1) % len;
        }
        if up {
            state.selected = (state.selected + len - 1) % len;
        }
        if escape {
            self.intel.actions = None;
            return;
        }
        let mut chosen = enter.then_some(state.selected);
        let anchor = self
            .editors
            .caret_rect
            .map(|r| r.left_bottom() + egui::vec2(-8.0, 4.0))
            .unwrap_or(egui::pos2(200.0, 200.0));
        let p = crate::design::theme::current(ctx).palette;
        let selected = state.selected;
        let items: Vec<(ServerRef, Value)> = state.items.clone();
        egui::Area::new(egui::Id::new("context-actions"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .constrain(true)
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(380.0);
                        for (index, (_, action)) in items.iter().enumerate() {
                            let quickfix = action["kind"]
                                .as_str()
                                .unwrap_or("")
                                .starts_with("quickfix");
                            let (icon, color) = if quickfix {
                                (phpide_icons::IconId::Hint, p.warning)
                            } else {
                                (phpide_icons::IconId::Edit, p.text_secondary)
                            };
                            let row = ListRow::new(action["title"].as_str().unwrap_or("Action"))
                                .icon(icon, color)
                                .selected(index == selected)
                                .show(ui);
                            if row.clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
            });
        if let Some(index) = chosen {
            let (server, action) = items[index].clone();
            self.intel.actions = None;
            self.run_code_action(server, action, true);
        }
    }

    // -------------------------------------------------------------- formatting

    /// Ctrl+Alt+L.
    pub(crate) fn reformat_code(&mut self) {
        self.sync_documents();
        let Some((path, revision, _, _, _)) = self.caret_position() else {
            return;
        };
        // A selection formats only itself, when the server can.
        let selection = self.editors.selection(&self.ws).filter(|(a, b)| a != b);
        let selection = match (selection, self.ws.active_buffer()) {
            (Some((start, end)), Some(buf)) => {
                let enc = phpide_core::PositionEncoding::Utf16;
                Some(phpide_lsp::lsp_range(
                    buf.document.line_col_encoded(start, enc),
                    buf.document.line_col_encoded(end, enc),
                ))
            }
            _ => None,
        };
        if !phpide_php::Php::is_php_file(&path) {
            // The project's formatter (Biome, Oxfmt, dprint, Prettier) or
            // the language server; a selection formats only itself.
            let (tab_size, spaces) = self.settings.indent_options();
            let chars = self
                .editors
                .selection(&self.ws)
                .filter(|(a, b)| a != b)
                .map(|(a, b)| (a.min(b), a.max(b)));
            let text = self
                .ws
                .active_buffer()
                .map(|b| b.document.text())
                .unwrap_or_default();
            match self
                .fe
                .format_request(&path, &text, chars, tab_size, spaces)
            {
                Ok(rx) => {
                    self.intel.formatting = Some((path, revision, rx));
                    self.ws.message = "Reformatting…".to_string();
                }
                Err(reason) => self.ws.message = reason,
            }
            return;
        }
        let Some(lsp) = running_client(&self.lsp, &self.fe, &path) else {
            self.ws.message = "Reformat Code needs a language server".to_string();
            return;
        };
        if !lsp.capabilities().formatting_provider {
            self.ws.message = format!("{} cannot format files", self.lsp_name);
            return;
        }
        let (tab_size, spaces) = self.settings.indent_options();
        let rx = match selection {
            Some(range) if lsp.capabilities().range_formatting_provider => {
                lsp.range_formatting(&path, range, tab_size, spaces)
            }
            _ => lsp.formatting(&path, tab_size, spaces),
        };
        self.intel.formatting = Some((path, revision, rx));
        self.ws.message = "Reformatting…".to_string();
    }

    fn poll_formatting(&mut self) {
        let Some((path, revision, rx)) = &self.intel.formatting else {
            return;
        };
        match rx.try_recv() {
            Ok(value) => {
                let (path, revision) = (path.clone(), *revision);
                self.intel.formatting = None;
                let current = self
                    .ws
                    .buffers
                    .iter()
                    .find(|b| b.path.as_ref() == Some(&path))
                    .map(|b| b.document.revision());
                if current != Some(revision) {
                    self.ws.message =
                        "The file changed while it was being formatted; try again".into();
                    return;
                }
                if let Some(message) = value["formatError"]
                    .as_str()
                    .or(value["formatMessage"].as_str())
                {
                    self.ws.message = message.to_string();
                    return;
                }
                let edits = value.as_array().cloned().unwrap_or_default();
                if edits.is_empty() {
                    self.ws.message = "The code is already formatted".to_string();
                    return;
                }
                let count = edits.len();
                if self
                    .apply_format_edits(&path, &edits, "Reformat Code")
                    .is_some()
                {
                    self.ws.message = format!(
                        "Reformatted {}: {count} change{}",
                        path.file_name()
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_default(),
                        if count == 1 { "" } else { "s" }
                    );
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.intel.formatting = None;
                self.ws.message = "The language server did not format the file".to_string();
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    // ---------------------------------------------------------- file structure

    /// Ctrl+F12.
    pub(crate) fn file_structure(&mut self) {
        if self.ws.outline.is_empty() {
            self.ws.message = "No structure for this file yet".to_string();
            return;
        }
        self.intel.structure = Some(StructureState {
            query: String::new(),
            selected: 0,
        });
    }

    pub(crate) fn file_structure_popup(&mut self, ctx: &egui::Context) {
        let Some(state) = self.intel.structure.as_mut() else {
            return;
        };
        let query = state.query.to_lowercase();
        let entries: Vec<phpide_core::OutlineEntry> = self
            .ws
            .outline
            .iter()
            .filter(|e| query.is_empty() || phpide_lsp::match_score(&e.name, &query).is_some())
            .cloned()
            .collect();
        let (mut down, mut up, mut enter, mut escape) = (false, false, false, false);
        ctx.input_mut(|i| {
            down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            enter = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            escape = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        });
        if escape {
            self.intel.structure = None;
            self.editors.request_focus();
            return;
        }
        if !entries.is_empty() {
            if down {
                state.selected = (state.selected + 1).min(entries.len() - 1);
            }
            if up {
                state.selected = state.selected.saturating_sub(1);
            }
            state.selected = state.selected.min(entries.len() - 1);
        }
        let mut chosen = enter
            .then_some(state.selected)
            .filter(|_| !entries.is_empty());
        let p = crate::design::theme::current(ctx).palette;
        let name = self
            .ws
            .active_buffer()
            .map(|b| b.name())
            .unwrap_or_default();
        egui::Area::new(egui::Id::new("file-structure"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 90.0))
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        ui.label(egui::RichText::new(format!("Structure of {name}")).strong());
                        ui.add_space(4.0);
                        let response = TextInput::search(&mut state.query)
                            .hint("Type to filter")
                            .id_salt("file-structure-filter")
                            .width(444.0)
                            .show(ui);
                        response.request_focus();
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(360.0)
                            .show(ui, |ui| {
                                for (index, entry) in entries.iter().enumerate() {
                                    let row = ui
                                        .horizontal(|ui| {
                                            ui.add_space(14.0 * entry.depth as f32);
                                            ListRow::new(&entry.name)
                                                .icon(symbol_icon(&entry.kind), p.accent)
                                                .detail(entry.kind.clone())
                                                .trailing(format!(":{}", entry.line0 + 1))
                                                .selected(index == state.selected)
                                                .show(ui)
                                        })
                                        .inner;
                                    if row.clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
            });
        if let Some(index) = chosen {
            let entry = entries[index].clone();
            self.intel.structure = None;
            if let Some(path) = self.ws.active_buffer().and_then(|b| b.path.clone()) {
                self.ws.open_file_at(&path, entry.line0, 0);
            }
            self.editors.request_focus();
        }
    }

    // --------------------------------------------------------------- server log

    pub(crate) fn language_server_log(&mut self, ctx: &egui::Context) {
        if !self.intel.log_open {
            return;
        }
        let (lines, status, title) = match self.intel.log_server {
            Some(ServerRef::Fe(kind)) => match self.fe.iter().find(|s| s.kind == kind) {
                Some(server) => (
                    server.client.log(),
                    crate::settings_frontend::status_text(&server.client.status()),
                    format!("{} Log", server.launch.label),
                ),
                None => (
                    Vec::new(),
                    "not running".into(),
                    format!("{} Log", kind.name()),
                ),
            },
            _ => (
                self.lsp.as_ref().map(|l| l.log()).unwrap_or_default(),
                self.lsp_label(),
                "Language Server Log".to_string(),
            ),
        };
        let mut close = false;
        let p = crate::design::theme::current(ctx).palette;
        egui::Modal::new(egui::Id::new("language-server-log"))
            .backdrop_color(p.shadow)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                Dialog::frame(ui)
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(720.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&title).strong());
                            ui.weak(&status);
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(420.0)
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if lines.is_empty() {
                                    ui.weak("The server has not written anything yet.");
                                }
                                for line in &lines {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(line).monospace().small(),
                                        )
                                        .wrap(),
                                    );
                                }
                            });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if crate::design::components::Button::new("Copy")
                                .show(ui)
                                .clicked()
                            {
                                ui.ctx().copy_text(lines.join("\n"));
                            }
                            if crate::design::components::Button::new("Restart Server")
                                .show(ui)
                                .clicked()
                            {
                                close = true;
                                self.restart_lsp();
                            }
                            if crate::design::components::Button::primary("Close")
                                .show(ui)
                                .clicked()
                                || ui.input(|i| i.key_pressed(egui::Key::Escape))
                            {
                                close = true;
                            }
                        });
                    })
            });
        if close {
            self.intel.log_open = false;
        }
    }
}

/// Parameter label ranges in a signature label (char offsets): from
/// `[start, end]` UTF-16 offsets or by finding the label string.
fn parameter_ranges(label: &str, parameters: Option<&Vec<Value>>) -> Vec<(usize, usize)> {
    let Some(parameters) = parameters else {
        return Vec::new();
    };
    let utf16_to_char = |units: usize| -> usize {
        let mut count = 0;
        for (index, c) in label.chars().enumerate() {
            if count >= units {
                return index;
            }
            count += c.len_utf16();
        }
        label.chars().count()
    };
    let mut from = 0;
    parameters
        .iter()
        .map(|param| match &param["label"] {
            Value::Array(range) => {
                let a = range.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                let b = range.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
                (utf16_to_char(a), utf16_to_char(b))
            }
            Value::String(text) => {
                let chars: Vec<char> = label.chars().collect();
                let needle: Vec<char> = text.chars().collect();
                let found = (from..=chars.len().saturating_sub(needle.len()))
                    .find(|&i| chars[i..].starts_with(&needle));
                match found {
                    Some(i) => {
                        from = i + needle.len();
                        (i, i + needle.len())
                    }
                    None => (0, 0),
                }
            }
            _ => (0, 0),
        })
        .collect()
}

pub(crate) fn symbol_icon(kind: &str) -> phpide_icons::IconId {
    use phpide_icons::IconId;
    match kind {
        "class" | "interface" | "enum" | "struct" | "trait" => IconId::FileCode,
        "method" | "function" | "constructor" => IconId::Command,
        "property" | "field" | "constant" | "variable" => IconId::Structure,
        "heading" => IconId::Heading,
        _ => IconId::Structure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_ranges_from_offsets_and_labels() {
        let label = "function greet(string $name, int $times): string";
        let offsets = vec![
            serde_json::json!({ "label": [15, 27] }),
            serde_json::json!({ "label": [29, 39] }),
        ];
        let ranges = parameter_ranges(label, Some(&offsets));
        let chars: Vec<char> = label.chars().collect();
        let text = |r: (usize, usize)| chars[r.0..r.1].iter().collect::<String>();
        assert_eq!(text(ranges[0]), "string $name");
        assert_eq!(text(ranges[1]), "int $times");
        let strings = vec![
            serde_json::json!({ "label": "string $name" }),
            serde_json::json!({ "label": "int $times" }),
        ];
        assert_eq!(parameter_ranges(label, Some(&strings)), ranges);
    }
}
