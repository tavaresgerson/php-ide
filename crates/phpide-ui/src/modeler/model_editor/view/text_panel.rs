//! The DBML panel (39.1): the model as text in the IDE's own editor, beside
//! the canvas. Typing reads the text into the model after a short pause
//! (one undo step per pause); a change on the canvas writes the text again
//! with the smallest change. Ctrl+click on a name shows it on the canvas,
//! and selecting on the canvas takes the caret to its block. A text that
//! does not read is underlined where the reader stopped and the canvas
//! keeps the model it had.
//!
//! The editor (buffer, view, highlighting) is view state, kept beside the
//! Modeler tool window's state by the model's path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, CornerRadius, Key, Modifiers, Stroke};
use phpide_core::{Buffer, Document};
use phpide_editor::decorations::{Decorations, Diagnostic, DiagnosticSeverity};
use phpide_editor::{Editor, EditorOptions, EditorView, MinimapOptions, Syntax, ViewCommand};
use phpide_icons::IconId;
use phpide_php::filetype::{self, Detected};

use super::super::state::{Item, ModelTab};
use super::super::update::{Action, Canvas};
use super::text_complete::{self, Popup};
use crate::design::components::IconButton;
use crate::design::tokens::space;

/// The panel's width: a share of the tab, within these bounds.
pub(crate) fn width(body: f32) -> f32 {
    (body * 0.38).clamp(320.0, 560.0)
}

/// How long typing pauses before the text is read into the model.
const PAUSE: f64 = 0.4;
const HEADER: f32 = 32.0;

/// The editor of a model's text.
pub(super) struct TextEditor {
    /// The tab it belongs to.
    uid: u64,
    pub(super) buffer: Buffer,
    pub(super) view: EditorView,
    syntax: Syntax,
    /// The tab's text version on show.
    version: u64,
    /// When the typing not yet read into the model paused.
    pending: Option<f64>,
    /// The item of the canvas the caret last went to.
    followed: Option<Item>,
    pub(super) popup: Option<Popup>,
}

/// The editors of the open models' text.
#[derive(Default)]
pub(crate) struct TextEditors(HashMap<PathBuf, TextEditor>);

impl TextEditors {
    fn of(&mut self, tab: &ModelTab) -> &mut TextEditor {
        let editor = self
            .0
            .entry(tab.path.clone())
            .or_insert_with(|| TextEditor::new(tab));
        if editor.uid != tab.uid {
            *editor = TextEditor::new(tab);
        }
        editor
    }

    /// The line of the caret in the panel of model `path` (the gates).
    #[cfg(test)]
    pub(crate) fn caret_line(&self, path: &Path) -> Option<usize> {
        let editor = self.0.get(path)?;
        let rope = editor.buffer.document.rope();
        Some(rope.char_to_line(editor.view.primary_caret().min(rope.len_chars())))
    }

    /// The text typed in the panel of model `path` and not yet read into
    /// the model (Ctrl+S reads it first).
    pub(crate) fn take_pending(&mut self, path: &Path) -> Option<String> {
        let editor = self.0.get_mut(path)?;
        editor.pending.take()?;
        Some(editor.buffer.document.text())
    }
}

impl TextEditor {
    fn new(tab: &ModelTab) -> Self {
        let mut buffer = Buffer::untitled();
        buffer.document = Document::new(&tab.text.dbml);
        let detected = filetype::by_id("dbml").map_or(Detected::Unknown, Detected::Known);
        TextEditor {
            uid: tab.uid,
            buffer,
            view: EditorView::new(),
            syntax: Syntax::for_type(&detected),
            version: tab.text.version,
            pending: None,
            followed: None,
            popup: None,
        }
    }

    /// Shows the text the canvas left, when it wrote one; typing not yet
    /// read loses to a change made on the canvas.
    fn follow_model(&mut self, tab: &ModelTab) {
        if self.version == tab.text.version {
            return;
        }
        self.version = tab.text.version;
        if self.buffer.document.text() != tab.text.dbml {
            self.buffer.replace_all(&tab.text.dbml);
            self.buffer.break_undo_group();
        }
        self.pending = None;
        self.popup = None;
    }
}

pub(super) fn show(
    tab: &ModelTab,
    editors: &mut TextEditors,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_editor);
    ui.painter().vline(
        rect.max.x - 0.5,
        rect.y_range(),
        Stroke::new(1.0, p.border_subtle),
    );
    let header = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() - 1.0, HEADER));
    header_row(tab, ui, header, actions);
    let strip = problem_text(tab).map(|_| 30.0).unwrap_or(0.0);
    let body = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, header.max.y),
        egui::pos2(rect.max.x - 1.0, rect.max.y - strip),
    );
    let editor = editors.of(tab);
    editor.follow_model(tab);
    // A connected schema changes through DDL only (41.3).
    editor.buffer.readonly = tab.live.is_some();
    edit(editor, tab, ui, body, canvas, actions);
    if strip > 0.0 {
        let bottom = egui::Rect::from_min_max(egui::pos2(rect.min.x, body.max.y), rect.max);
        problem_strip(tab, ui, bottom);
    }
}

fn header_row(tab: &ModelTab, ui: &mut egui::Ui, rect: egui::Rect, actions: &mut Vec<Action>) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    ui.painter().hline(
        rect.x_range(),
        rect.max.y - 0.5,
        Stroke::new(1.0, p.border_subtle),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(space::S4, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.label(
                egui::RichText::new(&tab.title)
                    .strong()
                    .color(p.text_primary),
            );
            ui.label(egui::RichText::new("DBML").small().color(p.text_muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if IconButton::new(IconId::Close, "Hide DBML")
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::ToggleText);
                }
            });
        },
    );
}

/// The editor itself, its keys and what its output means for the model.
fn edit(
    editor: &mut TextEditor,
    tab: &ModelTab,
    ui: &mut egui::Ui,
    rect: egui::Rect,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let salt = ("model-dbml", &tab.path);
    let focused = ui.memory(|m| m.has_focus(Editor::widget_id(salt)));
    if focused {
        text_complete::keys(editor, ui, tab);
        commands(editor, ui);
    }
    let theme = crate::design::current(ui.ctx());
    let mut style = theme.editor_style();
    style.syntax = theme.syntax_style_for(Some("dbml"));
    let decorations = Decorations {
        diagnostics: diagnostics(editor, tab),
        ..Decorations::default()
    };
    let options = EditorOptions {
        sticky_lines: 0,
        minimap: MinimapOptions {
            enabled: false,
            ..MinimapOptions::default()
        },
        ..EditorOptions::default()
    };
    let output = ui
        .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            Editor::new(
                salt,
                &mut editor.buffer,
                &mut editor.view,
                &mut editor.syntax,
                &style,
                &decorations,
            )
            .options(options)
            .show(ui)
        })
        .inner;
    let now = ui.input(|i| i.time);
    if output.edited {
        editor.pending = Some(now);
    }
    text_complete::after_typing(editor, tab, ui, &output);
    read_when_paused(editor, ui, now, output.focused, actions);
    if let Some(at) = output.ctrl_click {
        reveal_name_at(editor, tab, at, canvas, actions);
    }
    if !output.focused {
        follow_selection(editor, tab);
    }
}

/// Undo, redo and select all of the text (the IDE's own commands go to
/// its editors, not to this one).
fn commands(editor: &mut TextEditor, ui: &mut egui::Ui) {
    let command = ui.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || i.consume_key(Modifiers::COMMAND, Key::Y)
        {
            Some(ViewCommand::Redo)
        } else if i.consume_key(Modifiers::COMMAND, Key::Z) {
            Some(ViewCommand::Undo)
        } else if i.consume_key(Modifiers::COMMAND, Key::A) {
            Some(ViewCommand::SelectAll)
        } else {
            None
        }
    });
    let Some(command) = command else {
        return;
    };
    let TextEditor {
        buffer,
        view,
        syntax,
        ..
    } = editor;
    if view.run(command, buffer, syntax) && command.edits() {
        // Undone typing is read at once.
        editor.pending = Some(f64::NEG_INFINITY);
    }
}

/// Reads the text into the model once typing paused or the panel lost
/// the keyboard.
fn read_when_paused(
    editor: &mut TextEditor,
    ui: &egui::Ui,
    now: f64,
    focused: bool,
    actions: &mut Vec<Action>,
) {
    let Some(since) = editor.pending else {
        return;
    };
    if now - since >= PAUSE || !focused {
        editor.pending = None;
        actions.push(Action::TextEdited(editor.buffer.document.text()));
    } else {
        let left = PAUSE - (now - since);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.01)));
    }
}

/// The reader's error, underlined from where it stopped to the end of the
/// word there.
fn diagnostics(editor: &TextEditor, tab: &ModelTab) -> Vec<Diagnostic> {
    let Some(error) = tab.text.error.as_ref().filter(|_| editor.pending.is_none()) else {
        return Vec::new();
    };
    let rope = editor.buffer.document.rope();
    let line = error
        .line
        .saturating_sub(1)
        .min(rope.len_lines().saturating_sub(1));
    let line_start = rope.line_to_char(line);
    let line_text: String = rope.line(line).chars().collect();
    let line_len = line_text.trim_end_matches(['\n', '\r']).chars().count();
    let column = error.column.saturating_sub(1).min(line_len);
    let word = line_text
        .chars()
        .skip(column)
        .take_while(|c| !c.is_whitespace())
        .count()
        .max(1);
    vec![Diagnostic {
        start: line_start + column,
        end: (line_start + column + word).min(line_start + line_len.max(column + 1)),
        severity: DiagnosticSeverity::Error,
        message: error.message.clone(),
    }]
}

/// The name under a Ctrl+click: a table (or `table.column`) is shown on
/// the canvas.
fn reveal_name_at(
    editor: &TextEditor,
    tab: &ModelTab,
    at: usize,
    canvas: Canvas,
    actions: &mut Vec<Action>,
) {
    let rope = editor.buffer.document.rope();
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '"');
    let mut start = at.min(rope.len_chars());
    while start > 0 && is_name(rope.char(start - 1)) {
        start -= 1;
    }
    let mut end = at.min(rope.len_chars());
    while end < rope.len_chars() && is_name(rope.char(end)) {
        end += 1;
    }
    let word: String = rope
        .slice(start..end)
        .chars()
        .filter(|c| *c != '"')
        .collect();
    let model = tab.model();
    let table = model.table(&word).or_else(|| {
        let (first, _) = word.rsplit_once('.')?;
        model.table(first)
    });
    let found = table.or_else(|| model.tables.iter().find(|t| t.table.name == word));
    if let Some(table) = found {
        actions.push(Action::Reveal {
            item: Item::Table(table.id),
            canvas,
        });
    }
}

/// Takes the caret to the block of what was selected on the canvas.
fn follow_selection(editor: &mut TextEditor, tab: &ModelTab) {
    let single = tab.single();
    if single == editor.followed {
        return;
    }
    editor.followed = single;
    if let Some(line) = single.and_then(|item| tab.block_line(item)) {
        editor.view.goto_line(&editor.buffer.document, line, 0);
    }
}

/// The line under the editor: why the text does not read, or what the
/// reader could not place.
fn problem_text(tab: &ModelTab) -> Option<(String, bool)> {
    if let Some(error) = &tab.text.error {
        return Some((
            format!(
                "Line {}, column {}: {}",
                error.line, error.column, error.message
            ),
            true,
        ));
    }
    tab.text.warnings.first().map(|w| (w.clone(), false))
}

fn problem_strip(tab: &ModelTab, ui: &mut egui::Ui, rect: egui::Rect) {
    let Some((text, error)) = problem_text(tab) else {
        return;
    };
    let p = crate::design::current(ui.ctx()).palette;
    let tone = if error { p.error } else { p.warning };
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    ui.painter().hline(
        rect.x_range(),
        rect.min.y + 0.5,
        Stroke::new(1.0, tone.gamma_multiply(0.6)),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(space::S4, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let icon = if error {
                IconId::Error
            } else {
                IconId::Warning
            };
            crate::design::components::icon(ui, icon, 14.0, tone);
            ui.add_space(space::S2);
            let label = ui.add(
                egui::Label::new(egui::RichText::new(&text).color(p.text_primary).small())
                    .truncate(),
            );
            label.on_hover_text(text);
        },
    );
}
