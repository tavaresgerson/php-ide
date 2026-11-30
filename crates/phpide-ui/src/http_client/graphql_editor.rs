//! The GraphQL query editor (pendency of 19.3): a code area whose
//! completion, from the schema read by introspection, offers the fields of
//! the type at the cursor — opened by typing a name or Ctrl+Space; ↑↓
//! choose, Enter or Tab insert, Esc closes.

use eframe::egui::{self, Key, Modifiers};
use egui::text::{CCursor, CCursorRange};
use phpide_http::graphql::Schema;

use crate::design::tokens::typography;

/// The popup's state, kept in egui's memory under the editor's id.
#[derive(Debug, Clone, Copy, Default)]
struct Popup {
    open: bool,
    selected: usize,
}

/// The byte offset of char `index` in `text`.
fn byte_at(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

pub(crate) fn show(ui: &mut egui::Ui, text: &mut String, id: egui::Id, schema: Option<&Schema>) {
    let ctx = ui.ctx().clone();
    let popup_id = id.with("completion");
    let mut popup: Popup = ctx.data(|d| d.get_temp(popup_id)).unwrap_or_default();
    let focused = ctx.memory(|m| m.has_focus(id));
    // Keys for the open list go to it, not to the text.
    let (mut down, mut up, mut accept, mut close) = (false, false, false, false);
    if popup.open && focused {
        ui.input_mut(|i| {
            down = i.consume_key(Modifiers::NONE, Key::ArrowDown);
            up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
            accept = i.consume_key(Modifiers::NONE, Key::Enter)
                || i.consume_key(Modifiers::NONE, Key::Tab);
            close = i.consume_key(Modifiers::NONE, Key::Escape);
        });
    }
    let asked = focused && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space));
    let before = text.clone();
    let mut output = egui::TextEdit::multiline(text)
        .id(id)
        .code_editor()
        .desired_rows(12)
        .desired_width(f32::INFINITY)
        .lock_focus(true)
        .show(ui);
    super::request_view::name(ui, &output.response, "GraphQL query");
    let Some(schema) = schema else {
        return;
    };
    let Some(cursor) = output.cursor_range.map(|r| r.primary) else {
        return;
    };
    let at = byte_at(text, cursor.index.into());
    let typed_name = *text != before
        && text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
    if asked || typed_name {
        popup.open = true;
        popup.selected = 0;
    }
    if close || !output.response.has_focus() {
        popup.open = false;
    }
    let (start, fields) = schema.complete(text, at);
    if fields.is_empty() {
        popup.open = false;
    }
    if popup.open {
        let count = fields.len();
        if down {
            popup.selected = (popup.selected + 1) % count;
        }
        if up {
            popup.selected = (popup.selected + count - 1) % count;
        }
        popup.selected = popup.selected.min(count - 1);
        let mut chosen = accept.then_some(popup.selected);
        let anchor = output.galley_pos
            + output
                .galley
                .pos_from_cursor(cursor)
                .left_bottom()
                .to_vec2();
        let p = crate::design::current(&ctx).palette;
        egui::Area::new(popup_id.with("area"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor + egui::vec2(0.0, 2.0))
            .show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(240.0);
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for (k, field) in fields.iter().enumerate() {
                                let args = if field.args.is_empty() {
                                    String::new()
                                } else {
                                    format!("({})", field.args.join(", "))
                                };
                                let text = egui::RichText::new(format!(
                                    "{}{args}: {}",
                                    field.name, field.type_text
                                ))
                                .monospace()
                                .size(typography::BODY);
                                let row = ui.selectable_label(k == popup.selected, text);
                                if k == popup.selected && (up || down) {
                                    row.scroll_to_me(None);
                                }
                                if row.clicked() {
                                    chosen = Some(k);
                                }
                                if !field.description.is_empty() {
                                    row.on_hover_text(&field.description);
                                }
                            }
                        });
                    ui.label(
                        egui::RichText::new("↑↓ choose · Enter inserts · Esc closes")
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    );
                });
            });
        if let Some(k) = chosen {
            let name = fields[k].name.clone();
            text.replace_range(start..at, &name);
            let index = text[..start + name.len()].chars().count();
            output
                .state
                .cursor
                .set_char_range(Some(CCursorRange::one(CCursor::new(index))));
            output.state.store(&ctx, id);
            ctx.memory_mut(|m| m.request_focus(id));
            popup.open = false;
        }
    }
    ctx.data_mut(|d| d.insert_temp(popup_id, popup));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_offsets_of_chars() {
        assert_eq!(byte_at("aé{b", 2), 3);
        assert_eq!(byte_at("ab", 5), 2);
    }
}
