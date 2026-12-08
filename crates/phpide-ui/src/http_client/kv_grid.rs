//! The key/value tables of requests, folders and collections (headers,
//! query and path parameters, form fields, variables) as grids (L-32):
//! each row keeps its enable check and its editable name and value, and
//! the table gains what the response's header grid has — rows selected
//! from their number (click, Shift+click, Ctrl+click, Ctrl+A), copied as
//! TSV (Ctrl+C, Ctrl+X), a cell copied whole (Ctrl+C with nothing
//! selected in it) — plus pasting TSV or `Name: Value` lines into
//! rows (Ctrl+V), the keyboard (↑↓ between rows of a column; with rows
//! selected: ↑↓ Shift, Space toggles, Delete removes, Enter edits, Esc)
//! and Bruno's Bulk Edit: the rows as text, `name:value` a line, `//`
//! before the disabled ones.

use std::collections::BTreeSet;

use eframe::egui::{self, Event, Key, Modifiers};
use phpide_http::model::KeyValue;
use phpide_icons::IconId;

use super::request_view::{name, row_ids, tick, Columns};
use crate::design::components::{Button, ButtonKind, IconButton, TextInput};
use crate::design::tokens::{space, typography};

/// Width of the row-number column.
const GUTTER: f32 = 22.0;

/// A table's selection and mode, kept in egui's memory.
#[derive(Debug, Clone, Default)]
struct State {
    selected: BTreeSet<usize>,
    /// Where Shift+click and Shift+↑↓ extend from.
    anchor: Option<usize>,
    /// The table has the keyboard (a row number was clicked last).
    active: bool,
    /// Bulk Edit's text while it is open.
    bulk: Option<String>,
}

/// `name:value` a line, `//` before the disabled ones (Bruno's
/// `serializeBulkKeyValue`).
pub(crate) fn to_bulk(rows: &[KeyValue]) -> String {
    rows.iter()
        .map(|r| {
            format!(
                "{}{}:{}",
                if r.enabled { "" } else { "//" },
                r.name,
                r.value
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Bruno's `parseBulkKeyValue`: a row per line with a `:`, the name and
/// value trimmed, disabled when the line starts with `//`.
pub(crate) fn from_bulk(text: &str) -> Vec<KeyValue> {
    text.split('\n')
        .filter_map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let enabled = !line.trim().starts_with("//");
            let clean = if enabled {
                line
            } else {
                line.trim_start().trim_start_matches("//").trim_start()
            };
            let (name, value) = clean.split_once(':')?;
            Some(KeyValue {
                enabled,
                ..KeyValue::new(name.trim(), value.trim())
            })
        })
        .collect()
}

/// Rows pasted as text: TSV (name, value; a `Name\tValue` heading is
/// dropped), `Name: Value` lines (Bruno's Bulk Edit, `//` disabled) or
/// `name=value`; a line with none of them is a name.
pub(crate) fn from_paste(text: &str) -> Vec<KeyValue> {
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row = if let Some((name, rest)) = line.split_once('\t') {
            let value = rest.split('\t').next().unwrap_or_default();
            if i == 0
                && name.trim().eq_ignore_ascii_case("name")
                && value.trim().eq_ignore_ascii_case("value")
            {
                continue;
            }
            KeyValue::new(name.trim(), value.trim())
        } else if line.contains(':') {
            match from_bulk(line).pop() {
                Some(row) => row,
                None => continue,
            }
        } else if let Some((name, value)) = line.split_once('=') {
            KeyValue::new(name.trim(), value.trim())
        } else {
            KeyValue::new(line.trim(), "")
        };
        rows.push(row);
    }
    rows
}

/// Whether a pasted text is rows rather than text for one cell.
fn is_rows(text: &str) -> bool {
    text.trim_end_matches(['\r', '\n']).contains(['\n', '\t'])
}

/// The rows as TSV (Ctrl+C).
pub(crate) fn to_tsv(rows: &[&KeyValue]) -> String {
    rows.iter()
        .map(|r| format!("{}\t{}", r.name, r.value))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keeps what Bulk Edit and paste do not show (descriptions,
/// annotations) on the row of the same name nearest to where it was
/// (Bruno's `preserveMetadata`).
pub(crate) fn keep_metadata(parsed: Vec<KeyValue>, original: &[KeyValue]) -> Vec<KeyValue> {
    let mut used = vec![false; original.len()];
    parsed
        .into_iter()
        .enumerate()
        .map(|(index, mut row)| {
            let best = original
                .iter()
                .enumerate()
                .filter(|(i, o)| !used[*i] && o.name == row.name)
                .min_by_key(|(i, _)| i.abs_diff(index))
                .map(|(i, _)| i);
            if let Some(i) = best {
                used[i] = true;
                row.description = original[i].description.clone();
                row.annotations = original[i].annotations.clone();
            }
            row
        })
        .collect()
}

/// What pasting `pasted` does to `rows`: it replaces the selected rows,
/// or goes after the row of the cell being edited (in its place when it
/// is empty), or at the end. Tables of fixed names (path parameters) take the values of
/// the names they have. Returns the rows to select.
pub(crate) fn paste_into(
    rows: &mut Vec<KeyValue>,
    pasted: Vec<KeyValue>,
    selected: &BTreeSet<usize>,
    editing: Option<usize>,
    fixed_names: bool,
) -> std::ops::Range<usize> {
    if fixed_names {
        for p in &pasted {
            if let Some(row) = rows.iter_mut().find(|r| r.name == p.name) {
                row.value = p.value.clone();
            }
        }
        return 0..0;
    }
    let original = rows.clone();
    let at = if let Some(first) = selected.iter().next().copied() {
        for i in selected.iter().rev() {
            if *i < rows.len() {
                rows.remove(*i);
            }
        }
        first.min(rows.len())
    } else if let Some(row) = editing.filter(|r| *r < rows.len()) {
        // An empty row is replaced; a row with something in it stays and
        // the pasted ones go after it.
        if rows[row].name.trim().is_empty() && rows[row].value.trim().is_empty() {
            rows.remove(row);
            row
        } else {
            row + 1
        }
    } else {
        rows.len()
    };
    let count = pasted.len();
    let pasted = keep_metadata(pasted, &original);
    rows.splice(at..at, pasted);
    at..at + count
}

/// The table. Returns whether a row changed.
pub(crate) fn table(
    ui: &mut egui::Ui,
    id: (u64, &str),
    rows: &mut Vec<KeyValue>,
    what: &str,
    fixed_names: bool,
) -> bool {
    let ids = |i| row_ids(("http-kv", id.0, id.1), i);
    let state_id = egui::Id::new(("http-kv-grid", id.0, id.1));
    let mut state: State = ui.ctx().data(|d| d.get_temp(state_id)).unwrap_or_default();
    state.selected.retain(|i| *i < rows.len());
    let mut changed = false;

    // Bulk Edit: the rows as text.
    if !fixed_names {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if state.bulk.is_some() {
                    "Key/Value Edit"
                } else {
                    "Bulk Edit"
                };
                let shown = Button::new(label).kind(ButtonKind::Ghost).show(ui);
                name(ui, &shown, format!("{label} ({what}s)"));
                if shown.clicked() {
                    state.bulk = match state.bulk {
                        Some(_) => None,
                        None => Some(to_bulk(rows)),
                    };
                    state.selected.clear();
                    state.active = false;
                }
            });
        });
    }
    if let Some(text) = &mut state.bulk {
        let response = ui.add(
            egui::TextEdit::multiline(text)
                .id(egui::Id::new(("http-kv-bulk", id.0, id.1)))
                .code_editor()
                .desired_rows(rows.len().clamp(4, 14))
                .desired_width(f32::INFINITY)
                .hint_text("name:value, a line each; //name:value is disabled"),
        );
        name(ui, &response, format!("{what}s as text"));
        if response.changed() {
            let parsed = keep_metadata(from_bulk(text), rows);
            if parsed != *rows {
                *rows = parsed;
                changed = true;
            }
        }
        ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
        return changed;
    }

    // Which cell has the keyboard.
    let focused = ui.ctx().memory(|m| m.focused());
    let editing = focused.and_then(|f| {
        (0..=rows.len()).find_map(|i| {
            let (n, v) = ids(i);
            (f == n).then_some((i, 0)).or((f == v).then_some((i, 1)))
        })
    });
    let mut focus_next: Option<egui::Id> = None;
    let mut select_after: Option<std::ops::Range<usize>> = None;

    // Paste of several rows, Copy and Cut of the selected ones, keys.
    let rows_paste = ui.input(|i| {
        i.events.iter().find_map(|e| match e {
            Event::Paste(text) if is_rows(text) => Some(text.clone()),
            _ => None,
        })
    });
    let ours = editing.is_some() || state.active;
    if let Some(text) = rows_paste.filter(|_| ours) {
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Paste(_))));
        let pasted = from_paste(&text);
        if !pasted.is_empty() {
            let range = paste_into(
                rows,
                pasted,
                &state.selected,
                editing.map(|(r, _)| r),
                fixed_names,
            );
            changed = true;
            if !range.is_empty() {
                select_after = Some(range);
                focus_next = Some(egui::Id::NULL);
            }
        }
    }
    if let Some((row, column)) = editing {
        // Ctrl+C in a cell with nothing selected copies the whole cell.
        let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Copy)));
        if copy {
            let (n, v) = ids(row);
            let cell = if column == 0 { n } else { v };
            let empty = egui::TextEdit::load_state(ui.ctx(), cell)
                .and_then(|s| s.cursor.char_range())
                .is_none_or(|r| r.is_empty());
            if let (true, Some(r)) = (empty, rows.get(row)) {
                let text = if column == 0 { &r.name } else { &r.value };
                ui.ctx().copy_text(text.clone());
            }
        }
        // ↑↓ go to the same column of the row above or below.
        let (up, down) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        let last = if fixed_names {
            rows.len().saturating_sub(1)
        } else {
            rows.len()
        };
        let target = if up {
            row.checked_sub(1)
        } else if down {
            (row < last).then_some(row + 1)
        } else {
            None
        };
        if let Some(target) = target {
            let (n, v) = ids(target);
            focus_next = Some(if column == 0 && !fixed_names { n } else { v });
        }
        state.active = false;
    } else if state.active {
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                Event::Copy | Event::Cut if !state.selected.is_empty() => {
                    let picked: Vec<&KeyValue> =
                        state.selected.iter().filter_map(|i| rows.get(*i)).collect();
                    ui.ctx().copy_text(to_tsv(&picked));
                    if matches!(event, Event::Cut) && !fixed_names {
                        for i in state.selected.iter().rev() {
                            rows.remove(*i);
                        }
                        state.selected.clear();
                        changed = true;
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let current = state.anchor.unwrap_or(0);
                    match key {
                        Key::A if modifiers.command => {
                            state.selected = (0..rows.len()).collect();
                        }
                        Key::ArrowUp | Key::ArrowDown if !rows.is_empty() => {
                            let last = *state.selected.iter().next_back().unwrap_or(&current);
                            let first = *state.selected.iter().next().unwrap_or(&current);
                            let to = if key == Key::ArrowUp {
                                first.saturating_sub(1)
                            } else {
                                (last + 1).min(rows.len() - 1)
                            };
                            if modifiers.shift {
                                let (a, b) = (current.min(to), current.max(to));
                                state.selected = (a..=b).collect();
                            } else {
                                state.selected = [to].into();
                                state.anchor = Some(to);
                            }
                        }
                        Key::Space => {
                            let on = !state
                                .selected
                                .iter()
                                .all(|i| rows.get(*i).is_some_and(|r| r.enabled));
                            for i in &state.selected {
                                if let Some(r) = rows.get_mut(*i) {
                                    r.enabled = on;
                                    changed = true;
                                }
                            }
                        }
                        Key::Delete | Key::Backspace if !fixed_names => {
                            for i in state.selected.iter().rev() {
                                rows.remove(*i);
                            }
                            state.selected.clear();
                            changed = true;
                        }
                        Key::Enter => {
                            if let Some(first) = state.selected.iter().next() {
                                let (n, v) = ids(*first);
                                focus_next = Some(if fixed_names { v } else { n });
                            }
                        }
                        Key::Escape => {
                            state.selected.clear();
                            state.active = false;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if focus_next.is_some() {
            state.active = false;
        }
    }

    // The rows.
    let p = crate::design::current(ui.ctx()).palette;
    let metrics = crate::design::current(ui.ctx()).metrics;
    let mut columns = Columns::new(ui, 320.0, 0.0, usize::from(!fixed_names));
    columns.value = (columns.value - GUTTER - space::S3).max(80.0);
    let mut remove = None;
    let mut clicked_row: Option<(usize, Modifiers)> = None;
    let table = ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S3;
            ui.allocate_exact_size(egui::vec2(GUTTER, 18.0), egui::Sense::hover());
            columns.header(ui, "Name", "", "Value");
        });
        for (i, row) in rows.iter_mut().enumerate() {
            let background = ui.painter().add(egui::Shape::Noop);
            let top = ui.cursor().top();
            Columns::row(ui, |ui| {
                // The row's number selects it.
                let selected = state.selected.contains(&i);
                let (rect, response) = ui
                    .allocate_exact_size(egui::vec2(GUTTER, metrics.control), egui::Sense::click());
                ui.painter().text(
                    rect.right_center() - egui::vec2(2.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    (i + 1).to_string(),
                    egui::FontId::proportional(typography::SMALL),
                    if selected { p.accent } else { p.text_muted },
                );
                name(ui, &response, format!("Select {what} {}", i + 1));
                if response.clicked() {
                    clicked_row = Some((i, ui.input(|i| i.modifiers)));
                }
                changed |= tick(ui, &mut row.enabled, &format!("Enable {what} {}", i + 1));
                if fixed_names {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(columns.name, metrics.control),
                        egui::Sense::hover(),
                    );
                    ui.painter().text(
                        rect.left_center() + egui::vec2(space::S4, 0.0),
                        egui::Align2::LEFT_CENTER,
                        &row.name,
                        egui::FontId::monospace(typography::BODY),
                        p.text_primary,
                    );
                } else {
                    let response = TextInput::new(&mut row.name)
                        .label(format!("{what} {} name", i + 1))
                        .hint("Name")
                        .id(ids(i).0)
                        .width(columns.name)
                        .show(ui);
                    changed |= response.changed();
                }
                let response = TextInput::new(&mut row.value)
                    .label(format!("{what} {} value", i + 1))
                    .hint("Value")
                    .id(ids(i).1)
                    .width(columns.value)
                    .show(ui);
                changed |= response.changed();
                if !fixed_names
                    && IconButton::new(IconId::Trash, format!("Remove {what} {}", i + 1))
                        .show(ui)
                        .clicked()
                {
                    remove = Some(i);
                }
            });
            if state.selected.contains(&i) {
                let bottom = ui.cursor().top() - ui.spacing().item_spacing.y;
                let row_rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=bottom);
                ui.painter().set(
                    background,
                    egui::Shape::rect_filled(
                        row_rect,
                        2.0,
                        if state.active {
                            p.bg_selected_focused
                        } else {
                            p.bg_selected
                        },
                    ),
                );
            }
        }
        if !fixed_names {
            // The empty row: typing in it adds one.
            let mut new_name = String::new();
            let mut new_value = String::new();
            Columns::row(ui, |ui| {
                ui.allocate_exact_size(egui::vec2(GUTTER, metrics.control), egui::Sense::hover());
                Columns::blank_check(ui);
                let n = TextInput::new(&mut new_name)
                    .label(format!("New {what} name"))
                    .hint(format!("Add {what}"))
                    .id(ids(rows.len()).0)
                    .width(columns.name)
                    .show(ui);
                let v = TextInput::new(&mut new_value)
                    .label(format!("New {what} value"))
                    .hint("Value")
                    .id(ids(rows.len()).1)
                    .width(columns.value)
                    .show(ui);
                if n.changed() || v.changed() {
                    rows.push(KeyValue::new(new_name.clone(), new_value.clone()));
                    changed = true;
                    // The row keeps the keyboard: its fields have these ids.
                }
            });
        }
    });
    if let Some(i) = remove {
        rows.remove(i);
        state.selected.clear();
        changed = true;
    }
    if let Some((i, modifiers)) = clicked_row {
        if modifiers.shift {
            let anchor = state.anchor.unwrap_or(i);
            state.selected = (anchor.min(i)..=anchor.max(i)).collect();
        } else if modifiers.command {
            if !state.selected.remove(&i) {
                state.selected.insert(i);
            }
            state.anchor = Some(i);
        } else {
            state.selected = [i].into();
            state.anchor = Some(i);
        }
        state.active = true;
        if let Some(f) = ui.ctx().memory(|m| m.focused()) {
            ui.ctx().memory_mut(|m| m.surrender_focus(f));
        }
    } else if ui.input(|i| i.pointer.any_pressed())
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !table.response.rect.contains(pos))
    {
        state.active = false;
    }
    if let Some(range) = select_after {
        state.selected = range.clone().collect();
        state.anchor = Some(range.start);
        state.active = true;
    }
    match focus_next {
        Some(id) if id != egui::Id::NULL => ui.ctx().memory_mut(|m| m.request_focus(id)),
        Some(_) => {
            if let Some(f) = ui.ctx().memory(|m| m.focused()) {
                ui.ctx().memory_mut(|m| m.surrender_focus(f));
            }
        }
        None => {}
    }
    if state.active {
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            enabled,
            ..KeyValue::new(name, value)
        }
    }

    #[test]
    fn bulk_text_as_bruno_writes_and_reads_it() {
        let rows = vec![
            row("Accept", "application/json", true),
            row("X-Off", "1", false),
            row("X-Url", "http://a:8080/x", true),
        ];
        let text = to_bulk(&rows);
        assert_eq!(
            text,
            "Accept:application/json\n//X-Off:1\nX-Url:http://a:8080/x"
        );
        assert_eq!(from_bulk(&text), rows);
        // Spaces, CRLF, comments with a space, lines without a colon.
        assert_eq!(
            from_bulk("  Accept :  text/html \r\n// X-Off: 2\nnot a row\n"),
            [row("Accept", "text/html", true), row("X-Off", "2", false)]
        );
    }

    #[test]
    fn pasted_text_becomes_rows() {
        // TSV as the response grid copies it, with its heading.
        assert_eq!(
            from_paste("Name\tValue\ncontent-type\tapplication/json\nx-id\t42\n"),
            [
                row("content-type", "application/json", true),
                row("x-id", "42", true)
            ]
        );
        // `Name: Value` lines (as a browser's devtools copy them), `a=b`.
        assert_eq!(
            from_paste("Accept: */*\n\n//X-Off: 1\npage=2\nflag"),
            [
                row("Accept", "*/*", true),
                row("X-Off", "1", false),
                row("page", "2", true),
                row("flag", "", true)
            ]
        );
        assert!(is_rows("a\tb"));
        assert!(is_rows("a: b\nc: d"));
        assert!(!is_rows("just text\n"));
    }

    #[test]
    fn paste_replaces_the_selection_or_the_row_being_edited() {
        let mut rows = vec![
            row("a", "1", true),
            row("b", "2", true),
            row("c", "3", true),
        ];
        rows[1].description = "kept".into();
        let pasted = vec![row("b", "20", true), row("d", "4", true)];
        // The selected rows go; the pasted ones take their place.
        let selected: BTreeSet<usize> = [1, 2].into();
        let range = paste_into(&mut rows, pasted.clone(), &selected, None, false);
        assert_eq!(range, 1..3);
        let names: Vec<(&str, &str)> = rows.iter().map(|r| (&r.name[..], &r.value[..])).collect();
        assert_eq!(names, [("a", "1"), ("b", "20"), ("d", "4")]);
        // A row of the same name keeps its description.
        assert_eq!(rows[1].description, "kept");
        // Editing row 0: the pasted rows go after it; an empty row is
        // replaced.
        let range = paste_into(&mut rows, pasted.clone(), &BTreeSet::new(), Some(0), false);
        assert_eq!(range, 1..3);
        assert_eq!(rows.len(), 5);
        rows.insert(0, row("", "", true));
        let range = paste_into(&mut rows, pasted.clone(), &BTreeSet::new(), Some(0), false);
        assert_eq!(range, 0..2);
        assert_eq!(rows.len(), 7);
        // In the add row: at the end.
        let range = paste_into(&mut rows, pasted.clone(), &BTreeSet::new(), Some(7), false);
        assert_eq!(range, 7..9);
        // Fixed names: only the values of the names there.
        let mut path = vec![row("id", "", true), row("slug", "", true)];
        paste_into(
            &mut path,
            vec![row("slug", "x", true), row("other", "y", true)],
            &BTreeSet::new(),
            None,
            true,
        );
        assert_eq!(path, [row("id", "", true), row("slug", "x", true)]);
        assert_eq!(
            to_tsv(&[&row("a", "1", true), &row("b", "", false)]),
            "a\t1\nb\t"
        );
    }
}
