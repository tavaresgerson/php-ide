//! Completion in the DBML panel (39.1): opened by typing a name, a dot, a
//! `[` or a space after a word, or by Ctrl+Space; ↑↓ choose, Enter or Tab
//! insert, Esc closes. What it offers comes from `dbml::complete`.

use eframe::egui::{self, CornerRadius, Key, Modifiers, Sense};
use phpide_core::{ChangeSet, EditKind};
use phpide_editor::edit::Edit;
use phpide_editor::{Editor, EditorOutput, Selection};
use phpide_icons::IconId;
use phpide_schema::dbml::{self, Suggestion, SuggestionKind};

use super::super::state::ModelTab;
use super::text_panel::TextEditor;
use crate::design::components::icon;
use crate::design::tokens::space;

/// The list on screen.
pub(crate) struct Popup {
    /// The char where the word being completed starts.
    start: usize,
    items: Vec<Suggestion>,
    selected: usize,
}

/// Rows shown at once.
const ROWS: usize = 8;
const ROW: f32 = 24.0;

/// The keys of an open list, taken before the editor sees them.
pub(super) fn keys(editor: &mut TextEditor, ui: &mut egui::Ui, tab: &ModelTab) {
    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Space)) {
        open(editor, tab);
    }
    if editor.popup.is_none() {
        return;
    }
    let (down, up, accept, close) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if let Some(popup) = &mut editor.popup {
        let count = popup.items.len();
        if down {
            popup.selected = (popup.selected + 1) % count;
        }
        if up {
            popup.selected = (popup.selected + count - 1) % count;
        }
    }
    if accept {
        insert_selected(editor);
    } else if close {
        editor.popup = None;
    }
}

/// Opens, refreshes or closes the list after what was typed, and draws it.
pub(super) fn after_typing(
    editor: &mut TextEditor,
    tab: &ModelTab,
    ui: &mut egui::Ui,
    output: &EditorOutput,
) {
    if let Some(c) = output.typed.chars().last() {
        let caret = editor.view.primary_caret();
        let rope = editor.buffer.document.rope();
        let line = rope.char_to_line(caret.min(rope.len_chars()));
        let before: String = rope.slice(rope.line_to_char(line)..caret).chars().collect();
        let opens = c.is_alphanumeric()
            || matches!(c, '_' | '.' | '[')
            || (c == ' ' && !before.trim().is_empty());
        if opens {
            open(editor, tab);
        } else {
            editor.popup = None;
        }
    } else if !still_in_word(editor) {
        editor.popup = None;
    }
    if let (true, Some(anchor)) = (editor.popup.is_some(), output.caret_rect) {
        draw(editor, ui, anchor, tab);
    }
}

fn open(editor: &mut TextEditor, tab: &ModelTab) {
    let text = editor.buffer.document.text();
    let rope = editor.buffer.document.rope();
    let caret = editor.view.primary_caret().min(rope.len_chars());
    let found = dbml::complete(&text, rope.char_to_byte(caret), tab.model());
    editor.popup = (!found.items.is_empty()).then(|| Popup {
        start: rope.byte_to_char(found.start),
        items: found.items,
        selected: 0,
    });
}

/// Whether the caret is still at the end of the word the list is for.
fn still_in_word(editor: &TextEditor) -> bool {
    let Some(popup) = &editor.popup else {
        return false;
    };
    let caret = editor.view.primary_caret();
    let rope = editor.buffer.document.rope();
    caret >= popup.start
        && caret <= rope.len_chars()
        && rope
            .slice(popup.start..caret)
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_')
}

fn insert_selected(editor: &mut TextEditor) {
    let Some(popup) = editor.popup.take() else {
        return;
    };
    let Some(item) = popup.items.get(popup.selected) else {
        return;
    };
    let caret = editor.view.primary_caret();
    let end = caret.max(popup.start);
    let edit = Edit {
        changes: ChangeSet::single(popup.start, end, &item.insert),
        selection: Selection::point(popup.start + item.insert.chars().count()),
        kind: EditKind::Other,
    };
    editor.view.apply(&mut editor.buffer, edit);
}

fn kind_icon(kind: SuggestionKind) -> IconId {
    match kind {
        SuggestionKind::Keyword => IconId::Code,
        SuggestionKind::Setting => IconId::Settings,
        SuggestionKind::Table => IconId::Table,
        SuggestionKind::Column => IconId::Column,
        SuggestionKind::Enum => IconId::Enum,
        SuggestionKind::Type => IconId::FileCode,
    }
}

fn draw(editor: &mut TextEditor, ui: &mut egui::Ui, anchor: egui::Rect, tab: &ModelTab) {
    let Some(popup) = &editor.popup else {
        return;
    };
    let p = crate::design::current(ui.ctx()).palette;
    let first = popup.selected.saturating_sub(ROWS - 1);
    let mut chosen = None;
    egui::Area::new(egui::Id::new(("model-dbml-completion", &tab.path)))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor.left_bottom() + egui::vec2(0.0, 2.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(280.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, item) in popup.items.iter().enumerate().skip(first).take(ROWS) {
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(280.0, ROW), Sense::click());
                    if index == popup.selected || response.hovered() {
                        let tone = if index == popup.selected {
                            p.accent.gamma_multiply(0.25)
                        } else {
                            p.bg_elevated
                        };
                        ui.painter().rect_filled(rect, CornerRadius::same(4), tone);
                    }
                    row(ui, rect, item);
                    if response.clicked() {
                        chosen = Some(index);
                    }
                }
            });
        });
    if let Some(index) = chosen {
        if let Some(popup) = &mut editor.popup {
            popup.selected = index;
        }
        insert_selected(editor);
        let salt = ("model-dbml", &tab.path);
        ui.memory_mut(|m| m.request_focus(Editor::widget_id(salt)));
    }
}

fn row(ui: &mut egui::Ui, rect: egui::Rect, item: &Suggestion) {
    let p = crate::design::current(ui.ctx()).palette;
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.min.x + space::S4, rect.center().y),
        egui::vec2(14.0, 14.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(icon_rect), |ui| {
        icon(ui, kind_icon(item.kind), 13.0, p.text_secondary);
    });
    ui.painter().text(
        egui::pos2(icon_rect.max.x + space::S3, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &item.label,
        egui::FontId::monospace(12.5),
        p.text_primary,
    );
    ui.painter().text(
        egui::pos2(rect.max.x - space::S3, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        &item.detail,
        egui::FontId::proportional(11.5),
        p.text_muted,
    );
}
