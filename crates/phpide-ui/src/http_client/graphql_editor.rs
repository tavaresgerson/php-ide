//! The GraphQL query and variables editors (pendency of 19.3, L-31): code
//! areas whose completion comes from the schema — fields with their
//! arguments and types, arguments, values (enums, booleans, input
//! objects' fields), variables, directives, fragments and type conditions
//! in the query; the operation's declared variables in the variables'
//! JSON —, opened by typing or Ctrl+Space (↑↓ choose, Enter or Tab
//! insert, Esc closes); and the query's problems against the schema
//! (graphql-js's rules and messages, in its order), and the variables'
//! against the types they are declared with (its `coerceVariableValues`),
//! underlined, on hover and listed under each editor.

use std::sync::Arc;

use eframe::egui::{self, Key, Modifiers};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use phpide_http::graphql::{Completion, Diagnostic, ItemKind, Schema};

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

/// Line and column (from 1) of byte `at`.
pub(crate) fn line_col(text: &str, at: usize) -> (usize, usize) {
    let before = &text[..at.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

/// The problems of `query`: against the schema when there is one, its
/// syntax otherwise. Kept while the text and the schema stay the same.
pub(crate) fn problems(
    ctx: &egui::Context,
    id: egui::Id,
    query: &str,
    schema: Option<&Schema>,
) -> Arc<Vec<Diagnostic>> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    query.hash(&mut hasher);
    (schema.map(|s| s as *const Schema as usize)).hash(&mut hasher);
    let key = hasher.finish();
    let cache_id = id.with("problems");
    if let Some((k, found)) = ctx.data(|d| d.get_temp::<(u64, Arc<Vec<Diagnostic>>)>(cache_id)) {
        if k == key {
            return found;
        }
    }
    let found = Arc::new(match schema {
        Some(schema) => schema.validate(query),
        None => phpide_http::graphql::syntax_error(query)
            .into_iter()
            .collect(),
    });
    ctx.data_mut(|d| d.insert_temp(cache_id, (key, found.clone())));
    found
}

/// What the list shows for an item.
fn shown(item: &phpide_http::graphql::Item) -> String {
    match item.kind {
        ItemKind::Field => format!("{}{}", item.label, item.detail),
        ItemKind::Directive => format!("@{}{}", item.label, item.detail),
        ItemKind::Argument | ItemKind::InputField | ItemKind::Variable
            if !item.detail.is_empty() =>
        {
            format!("{}: {}", item.label, item.detail)
        }
        _ if !item.detail.is_empty() => format!("{}  {}", item.label, item.detail),
        _ => item.label.clone(),
    }
}

/// A layout of `text` with `problems` underlined.
fn underlined(ui: &egui::Ui, text: &str, problems: &[Diagnostic], wrap: f32) -> Arc<egui::Galley> {
    let p = crate::design::current(ui.ctx()).palette;
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let plain = TextFormat::simple(font.clone(), p.text_primary);
    let bad = TextFormat {
        underline: egui::Stroke::new(1.5, p.error),
        background: p.error.gamma_multiply(0.12),
        ..TextFormat::simple(font, p.text_primary)
    };
    let mut job = LayoutJob::default();
    let mut marks: Vec<(usize, usize)> = problems
        .iter()
        .map(|d| {
            let start = d.start.min(text.len());
            // An error at the end of the text marks its last character.
            let end = d.end.min(text.len()).max(start);
            if start == end && start > 0 {
                let mut s = start - 1;
                while !text.is_char_boundary(s) {
                    s -= 1;
                }
                (s, start)
            } else {
                (start, end)
            }
        })
        .collect();
    marks.sort();
    let mut at = 0;
    for (start, end) in marks {
        let start = start.max(at);
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        job.append(&text[at..start], 0.0, plain.clone());
        job.append(&text[start..end], 0.0, bad.clone());
        at = end;
    }
    job.append(&text[at..], 0.0, plain);
    job.wrap.max_width = wrap;
    ui.ctx().fonts_mut(|f| f.layout_job(job))
}

/// The query editor.
pub(crate) fn show(ui: &mut egui::Ui, text: &mut String, id: egui::Id, schema: Option<&Schema>) {
    let found = problems(ui.ctx(), id, text, schema);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        // The problems found for this text.
        let current = problems(ui.ctx(), id, buf.as_str(), schema);
        underlined(ui, buf.as_str(), &current, wrap)
    };
    let complete = |query: &str, at: usize| match schema {
        Some(schema) => schema.completions(query, at),
        None => Completion::default(),
    };
    editor(
        ui,
        text,
        id,
        12,
        "GraphQL query",
        &complete,
        &mut layouter,
        &found,
    );
    if !found.is_empty() {
        problem_list(ui, text, &found);
    }
}

/// The problems of the variables' JSON against the types the query
/// declares (graphql-js's `coerceVariableValues`), with a schema. Kept
/// while the texts and the schema stay the same.
pub(crate) fn variable_problems(
    ctx: &egui::Context,
    id: egui::Id,
    query: &str,
    json: &str,
    schema: Option<&Schema>,
) -> Arc<Vec<Diagnostic>> {
    use std::hash::{Hash, Hasher};
    let Some(schema) = schema else {
        return Arc::default();
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (query, json).hash(&mut hasher);
    (schema as *const Schema as usize).hash(&mut hasher);
    let key = hasher.finish();
    let cache_id = id.with("problems");
    if let Some((k, found)) = ctx.data(|d| d.get_temp::<(u64, Arc<Vec<Diagnostic>>)>(cache_id)) {
        if k == key {
            return found;
        }
    }
    let found = Arc::new(schema.validate_variables(query, json));
    ctx.data_mut(|d| d.insert_temp(cache_id, (key, found.clone())));
    found
}

/// The ranges `found` underlines in `text` (one character at least).
fn ranges(text: &str, found: &[Diagnostic]) -> Vec<(usize, usize)> {
    found
        .iter()
        .map(|d| {
            let start = d.start.min(text.len());
            let mut end = d.end.min(text.len()).max(start);
            if end == start {
                end = text[start..]
                    .chars()
                    .next()
                    .map_or(start, |c| start + c.len_utf8());
            }
            (start, end)
        })
        .collect()
}

/// The variables' JSON editor: the declared variables complete, and
/// with a schema, the values are checked against their types.
pub(crate) fn show_variables(
    ui: &mut egui::Ui,
    text: &mut String,
    id: egui::Id,
    query: &str,
    vars: &phpide_http::vars::Vars,
    schema: Option<&Schema>,
) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let colors = super::highlight::Palette::of(ui.ctx(), font);
    let found = variable_problems(ui.ctx(), id, query, text, schema);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let current = variable_problems(ui.ctx(), id, query, buf.as_str(), schema);
        let errors = ranges(buf.as_str(), &current);
        let marks = super::highlight::Marks {
            vars: Some(vars),
            errors: &errors,
            ..Default::default()
        };
        let language = super::highlight::Language::Json;
        let mut job =
            (*super::highlight::cached_job(ui.ctx(), buf.as_str(), language, marks, &colors))
                .clone();
        job.wrap.max_width = wrap;
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let complete =
        |json: &str, at: usize| phpide_http::graphql::variables_completion(query, json, at);
    editor(
        ui,
        text,
        id,
        6,
        "GraphQL variables",
        &complete,
        &mut layouter,
        &found,
    );
    if !found.is_empty() {
        problem_list(ui, text, &found);
    }
}

/// The problems under the query: line, column and message.
fn problem_list(ui: &mut egui::Ui, text: &str, found: &[Diagnostic]) {
    let p = crate::design::current(ui.ctx()).palette;
    ui.add_space(2.0);
    for d in found.iter().take(6) {
        let (line, col) = line_col(text, d.start);
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("{line}:{col}  {}", d.message))
                    .size(typography::SMALL)
                    .color(p.error),
            )
            .wrap(),
        );
    }
    if found.len() > 6 {
        ui.label(
            egui::RichText::new(format!("… {} more", found.len() - 6))
                .size(typography::SMALL)
                .color(p.text_muted),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn editor(
    ui: &mut egui::Ui,
    text: &mut String,
    id: egui::Id,
    rows: usize,
    label: &str,
    complete: &dyn Fn(&str, usize) -> Completion,
    layouter: &mut dyn FnMut(&egui::Ui, &dyn egui::TextBuffer, f32) -> Arc<egui::Galley>,
    found: &[Diagnostic],
) {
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
        .desired_rows(rows)
        .desired_width(f32::INFINITY)
        .lock_focus(true)
        .layouter(layouter)
        .show(ui);
    super::request_view::name(ui, &output.response, label);
    // A problem's message on hover.
    if !found.is_empty() {
        if let Some(pos) = output.response.hover_pos() {
            let cursor = output.galley.cursor_from_pos(pos - output.galley_pos);
            let at = byte_at(text, cursor.index.into());
            if let Some(d) = found
                .iter()
                .find(|d| d.start <= at && (at < d.end || (d.start == d.end && at == d.start)))
            {
                let _ = egui::Response::clone(&output.response).on_hover_text(&d.message);
            }
        }
    }
    let Some(cursor) = output.cursor_range.map(|r| r.primary) else {
        return;
    };
    let at = byte_at(text, cursor.index.into());
    let typed = *text != before
        && text[..at].chars().next_back().is_some_and(|c| {
            c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '(' | '"' | ':' | '{')
        });
    if asked || typed {
        popup.open = true;
        popup.selected = 0;
    }
    if close || !output.response.has_focus() {
        popup.open = false;
    }
    let completion = if popup.open {
        complete(text, at)
    } else {
        Completion::default()
    };
    let items = &completion.items;
    if items.is_empty() {
        popup.open = false;
    }
    if popup.open {
        let count = items.len();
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
                            for (k, item) in items.iter().enumerate() {
                                let mut rich = egui::RichText::new(shown(item))
                                    .monospace()
                                    .size(typography::BODY);
                                if item.deprecated {
                                    rich = rich.strikethrough();
                                }
                                let row = ui.selectable_label(k == popup.selected, rich);
                                if k == popup.selected && (up || down) {
                                    row.scroll_to_me(None);
                                }
                                if row.clicked() {
                                    chosen = Some(k);
                                }
                                if !item.description.is_empty() {
                                    row.on_hover_text(&item.description);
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
            let insert = items[k].insert.clone();
            let start = completion.start.min(at);
            text.replace_range(start..at, &insert);
            let index = text[..start + insert.len()].chars().count();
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
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
    }
}
