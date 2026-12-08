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
//! before the disabled ones. The same grid ([`grid`]) for the tables with
//! more columns: an environment's variables (with secret: its value is
//! not copied), the assertions (expression, operator, value) and the
//! multipart form (name, text or file, value) — Bulk Edit only where
//! Bruno has it (headers and parameters, here every key/value table).

use std::collections::BTreeSet;

use eframe::egui::{self, Event, Key, Modifiers};
use phpide_http::model::{
    Assertion, EnvVar, KeyValue, MultipartField, ASSERT_OPERATORS, UNARY_ASSERT_OPERATORS,
};
use phpide_icons::IconId;

use super::request_view::{name, tick, Columns};
use crate::design::components::{Button, ButtonKind, IconButton, Select, TextInput};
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

/// Where pasted rows go: in place of the selected rows, or after the row
/// of the cell being edited (in its place when `blank`), or at the end.
/// Returns the rows to select.
pub(crate) fn place<R>(
    rows: &mut Vec<R>,
    pasted: Vec<R>,
    selected: &BTreeSet<usize>,
    editing: Option<usize>,
    blank: impl Fn(&R) -> bool,
) -> std::ops::Range<usize> {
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
        if blank(&rows[row]) {
            rows.remove(row);
            row
        } else {
            row + 1
        }
    } else {
        rows.len()
    };
    let count = pasted.len();
    rows.splice(at..at, pasted);
    at..at + count
}

/// What pasting `pasted` does to `rows` ([`place`]; what Bulk Edit and
/// paste do not show is kept). Tables of fixed names (path parameters)
/// take the values of the names they have.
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
    let pasted = keep_metadata(pasted, rows);
    place(rows, pasted, selected, editing, |r| {
        r.name.trim().is_empty() && r.value.trim().is_empty()
    })
}

/// What pasting text does to a table's rows (they changed, and these
/// are to be selected): the selected rows and the row being edited.
pub(crate) type Paste<'a, R> =
    &'a dyn Fn(&mut Vec<R>, &str, &BTreeSet<usize>, Option<usize>) -> std::ops::Range<usize>;

/// Draws the row that adds one; the row it adds.
pub(crate) type AddRow<'a, R> = &'a mut dyn FnMut(&mut egui::Ui) -> Option<R>;

/// What the grid needs of a table: how its rows are named, enabled,
/// copied and pasted, and the ids of their text cells.
pub(crate) struct Spec<'a, R> {
    /// `header`, `variable`… in the controls' names.
    pub what: &'a str,
    /// The ids of row `i`'s text cells, left to right (the empty row that
    /// adds one has those of the row it becomes).
    pub ids: &'a dyn Fn(usize) -> Vec<egui::Id>,
    pub enabled: fn(&R) -> bool,
    pub set_enabled: fn(&mut R, bool),
    /// Text cell `k` as Ctrl+C copies it when nothing in it is selected
    /// (`None`: it is not copied — a secret).
    pub cell: fn(&R, usize) -> Option<String>,
    /// A row as Ctrl+C copies it (TSV).
    pub tsv: fn(&R) -> String,
    /// What pasting `text` does (it changed the rows, and these are to be
    /// selected); `None`: the rows cannot be pasted here.
    pub paste: Option<Paste<'a, R>>,
    /// Rows can be removed (Delete, Ctrl+X).
    pub removable: bool,
}

/// What drawing a row's cells did.
#[derive(Default)]
pub(crate) struct Drawn {
    pub changed: bool,
    pub remove: bool,
}

/// The grid of a table (L-32): each row its number (click, Shift+click,
/// Ctrl+click and Ctrl+A select; ↑↓ Shift, Space toggles, Delete removes,
/// Enter edits, Esc), its enable check and its cells (`draw`); rows
/// copied as TSV (Ctrl+C, Ctrl+X), a cell copied whole, rows pasted
/// (Ctrl+V), ↑↓ between the rows of a column. `add` draws the row that
/// adds one (its fields with the ids of the row it becomes). Returns
/// whether a row changed.
pub(crate) fn grid<R>(
    ui: &mut egui::Ui,
    state_id: egui::Id,
    rows: &mut Vec<R>,
    spec: &Spec<R>,
    header: &mut dyn FnMut(&mut egui::Ui),
    draw: &mut dyn FnMut(&mut egui::Ui, usize, &mut R) -> Drawn,
    mut add: Option<AddRow<'_, R>>,
) -> bool {
    let what = spec.what;
    let ids = spec.ids;
    let mut state: State = ui.ctx().data(|d| d.get_temp(state_id)).unwrap_or_default();
    state.selected.retain(|i| *i < rows.len());
    let mut changed = false;
    let addable = add.is_some();

    // Which cell has the keyboard.
    let focused = ui.ctx().memory(|m| m.focused());
    let editing = focused.and_then(|f| {
        (0..=rows.len()).find_map(|i| ids(i).iter().position(|c| *c == f).map(|k| (i, k)))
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
    if let (Some(text), Some(paste)) = (rows_paste.filter(|_| ours), spec.paste) {
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Paste(_))));
        let before = rows.len();
        let range = paste(rows, &text, &state.selected, editing.map(|(r, _)| r));
        changed = true;
        if !range.is_empty() || rows.len() != before {
            select_after = Some(range);
            focus_next = Some(egui::Id::NULL);
        }
    }
    if let Some((row, column)) = editing {
        // Ctrl+C in a cell with nothing selected copies the whole cell.
        let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Copy)));
        if copy {
            let cell = ids(row)[column];
            let empty = egui::TextEdit::load_state(ui.ctx(), cell)
                .and_then(|s| s.cursor.char_range())
                .is_none_or(|r| r.is_empty());
            if let Some(text) = rows.get(row).and_then(|r| (spec.cell)(r, column)) {
                if empty {
                    ui.ctx().copy_text(text);
                }
            }
        }
        // ↑↓ go to the same column of the row above or below.
        let (up, down) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        let last = if addable {
            rows.len()
        } else {
            rows.len().saturating_sub(1)
        };
        let target = if up {
            row.checked_sub(1)
        } else if down {
            (row < last).then_some(row + 1)
        } else {
            None
        };
        if let Some(target) = target {
            let cells = ids(target);
            focus_next = cells.get(column).or(cells.last()).copied();
        }
        state.active = false;
    } else if state.active {
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                Event::Copy | Event::Cut if !state.selected.is_empty() => {
                    let picked: Vec<String> = state
                        .selected
                        .iter()
                        .filter_map(|i| rows.get(*i).map(spec.tsv))
                        .collect();
                    ui.ctx().copy_text(picked.join("\n"));
                    if matches!(event, Event::Cut) && spec.removable {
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
                                .all(|i| rows.get(*i).is_some_and(spec.enabled));
                            for i in &state.selected {
                                if let Some(r) = rows.get_mut(*i) {
                                    (spec.set_enabled)(r, on);
                                    changed = true;
                                }
                            }
                        }
                        Key::Delete | Key::Backspace if spec.removable => {
                            for i in state.selected.iter().rev() {
                                rows.remove(*i);
                            }
                            state.selected.clear();
                            changed = true;
                        }
                        Key::Enter => {
                            if let Some(first) = state.selected.iter().next() {
                                focus_next = ids(*first).first().copied();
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
    let mut remove = None;
    let mut clicked_row: Option<(usize, Modifiers)> = None;
    let table = ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S3;
            ui.allocate_exact_size(egui::vec2(GUTTER, 18.0), egui::Sense::hover());
            header(ui);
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
                let mut on = (spec.enabled)(row);
                if tick(ui, &mut on, &format!("Enable {what} {}", i + 1)) {
                    (spec.set_enabled)(row, on);
                    changed = true;
                }
                let drawn = draw(ui, i, row);
                changed |= drawn.changed;
                if drawn.remove {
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
        if let Some(add) = add.as_mut() {
            // The empty row: typing in it adds one.
            Columns::row(ui, |ui| {
                ui.allocate_exact_size(egui::vec2(GUTTER, metrics.control), egui::Sense::hover());
                Columns::blank_check(ui);
                if let Some(row) = add(ui) {
                    rows.push(row);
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

/// The key/value table (headers, parameters, form fields, variables):
/// Bulk Edit (Bruno's, for all but fixed names) over the grid. Returns
/// whether a row changed.
pub(crate) fn table(
    ui: &mut egui::Ui,
    id: (u64, &str),
    rows: &mut Vec<KeyValue>,
    what: &str,
    fixed_names: bool,
) -> bool {
    let state_id = egui::Id::new(("http-kv-grid", id.0, id.1));
    let mut state: State = ui.ctx().data(|d| d.get_temp(state_id)).unwrap_or_default();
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
    ui.ctx().data_mut(|d| d.insert_temp(state_id, state));

    let row_ids = |i| super::request_view::row_ids(("http-kv", id.0, id.1), i);
    let ids = move |i| {
        let (n, v) = row_ids(i);
        if fixed_names {
            vec![v]
        } else {
            vec![n, v]
        }
    };
    let paste = move |rows: &mut Vec<KeyValue>,
                      text: &str,
                      selected: &BTreeSet<usize>,
                      editing: Option<usize>| {
        paste_into(rows, from_paste(text), selected, editing, fixed_names)
    };
    let spec = Spec {
        what,
        ids: &ids,
        enabled: |r: &KeyValue| r.enabled,
        set_enabled: |r: &mut KeyValue, on| r.enabled = on,
        cell: if fixed_names {
            |r: &KeyValue, _| Some(r.value.clone())
        } else {
            |r: &KeyValue, k| {
                Some(if k == 0 {
                    r.name.clone()
                } else {
                    r.value.clone()
                })
            }
        },
        tsv: |r: &KeyValue| to_tsv(&[r]),
        paste: Some(&paste),
        removable: !fixed_names,
    };
    let mut columns = Columns::new(ui, 320.0, 0.0, usize::from(!fixed_names));
    columns.value = (columns.value - GUTTER - space::S3).max(80.0);
    let p = crate::design::current(ui.ctx()).palette;
    let metrics = crate::design::current(ui.ctx()).metrics;
    let mut header = |ui: &mut egui::Ui| columns.header(ui, "Name", "", "Value");
    let mut draw = |ui: &mut egui::Ui, i: usize, row: &mut KeyValue| {
        let mut drawn = Drawn::default();
        let (n, v) = row_ids(i);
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
            drawn.changed |= TextInput::new(&mut row.name)
                .label(format!("{what} {} name", i + 1))
                .hint("Name")
                .id(n)
                .width(columns.name)
                .show(ui)
                .changed();
        }
        drawn.changed |= TextInput::new(&mut row.value)
            .label(format!("{what} {} value", i + 1))
            .hint("Value")
            .id(v)
            .width(columns.value)
            .show(ui)
            .changed();
        drawn.remove = !fixed_names
            && IconButton::new(IconId::Trash, format!("Remove {what} {}", i + 1))
                .show(ui)
                .clicked();
        drawn
    };
    let count = rows.len();
    let mut add = |ui: &mut egui::Ui| {
        let (n, v) = row_ids(count);
        let mut new_name = String::new();
        let mut new_value = String::new();
        let a = TextInput::new(&mut new_name)
            .label(format!("New {what} name"))
            .hint(format!("Add {what}"))
            .id(n)
            .width(columns.name)
            .show(ui);
        let b = TextInput::new(&mut new_value)
            .label(format!("New {what} value"))
            .hint("Value")
            .id(v)
            .width(columns.value)
            .show(ui);
        (a.changed() || b.changed()).then(|| KeyValue::new(new_name, new_value))
    };
    changed |= grid(
        ui,
        state_id,
        rows,
        &spec,
        &mut header,
        &mut draw,
        if fixed_names { None } else { Some(&mut add) },
    );
    changed
}

/// The cells of a pasted line: TSV, or `name: value` (with `//` or `~`
/// before a disabled one), or `name=value`; a line with none is a name.
/// A `Name\t…` heading is no row. `None`: an empty line.
fn line_cells(line: &str, first: bool) -> Option<(Vec<String>, bool)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.trim().is_empty() {
        return None;
    }
    if line.contains('\t') {
        let cells: Vec<String> = line.split('\t').map(|c| c.trim().to_string()).collect();
        let is = |k: usize, words: &[&str]| {
            cells
                .get(k)
                .is_some_and(|c| words.iter().any(|w| c.eq_ignore_ascii_case(w)))
        };
        let heading =
            is(0, &["name", "expression", "variable"]) && is(1, &["value", "operator", "type"]);
        if first && heading {
            return None;
        }
        return Some((cells, true));
    }
    let trimmed = line.trim_start();
    let (enabled, clean) = match trimmed
        .strip_prefix("//")
        .or_else(|| trimmed.strip_prefix('~'))
    {
        Some(rest) => (false, rest.trim_start()),
        None => (true, trimmed),
    };
    let cells = if let Some((name, value)) = clean.split_once(':') {
        vec![name.trim().to_string(), value.trim().to_string()]
    } else if let Some((name, value)) = clean.split_once('=') {
        vec![name.trim().to_string(), value.trim().to_string()]
    } else {
        vec![clean.trim().to_string(), String::new()]
    };
    Some((cells, enabled))
}

/// The rows of a pasted text, as cells.
fn pasted_cells(text: &str) -> Vec<(Vec<String>, bool)> {
    text.lines()
        .enumerate()
        .filter_map(|(i, line)| line_cells(line, i == 0))
        .collect()
}

fn is_yes(cell: Option<&String>) -> bool {
    cell.is_some_and(|c| {
        ["secret", "true", "yes", "1", "x"]
            .iter()
            .any(|y| c.eq_ignore_ascii_case(y))
    })
}

// -- Environment variables ---------------------------------------------------

/// Variables pasted into an environment: TSV (name, value, `secret`) or
/// `name: value` lines; a variable pasted over a secret of the same name
/// stays secret.
pub(crate) fn env_vars_from_paste(text: &str, original: &[EnvVar]) -> Vec<EnvVar> {
    pasted_cells(text)
        .into_iter()
        .map(|(cells, enabled)| {
            let name = cells.first().cloned().unwrap_or_default();
            let mut var = original
                .iter()
                .find(|v| v.name == name)
                .cloned()
                .unwrap_or_else(|| EnvVar::new(name.clone(), ""));
            var.value = cells.get(1).cloned().unwrap_or_default();
            var.enabled = enabled;
            if cells.len() > 2 {
                var.secret = is_yes(cells.get(2));
            }
            var
        })
        .collect()
}

/// A variable as Ctrl+C copies it: name, value (empty for a secret: it
/// stays on this machine) and `secret`.
pub(crate) fn env_var_tsv(v: &EnvVar) -> String {
    if v.secret {
        format!("{}\t\tsecret", v.name)
    } else {
        format!("{}\t{}", v.name, v.value)
    }
}

/// The environment's variables (name, value, secret) as a grid. Returns
/// whether a row changed.
pub(crate) fn env_table(ui: &mut egui::Ui, vars: &mut Vec<EnvVar>) -> bool {
    let row_ids = |i| super::request_view::row_ids("http-env", i);
    let ids = |i| {
        let (n, v) = row_ids(i);
        vec![n, v]
    };
    let paste =
        |rows: &mut Vec<EnvVar>, text: &str, selected: &BTreeSet<usize>, editing: Option<usize>| {
            let pasted = env_vars_from_paste(text, rows);
            place(rows, pasted, selected, editing, |v| {
                v.name.trim().is_empty() && v.value.is_empty()
            })
        };
    let spec = Spec {
        what: "variable",
        ids: &ids,
        enabled: |v: &EnvVar| v.enabled,
        set_enabled: |v: &mut EnvVar, on| v.enabled = on,
        cell: |v: &EnvVar, k| match k {
            0 => Some(v.name.clone()),
            _ if v.secret => None,
            _ => Some(v.value.clone()),
        },
        tsv: env_var_tsv,
        paste: Some(&paste),
        removable: true,
    };
    let mut columns = Columns::new(ui, 220.0, 0.0, 2);
    columns.value = (columns.value - GUTTER - space::S3).max(80.0);
    let mut header = |ui: &mut egui::Ui| columns.header(ui, "Variable", "", "Value");
    let mut draw = |ui: &mut egui::Ui, i: usize, var: &mut EnvVar| {
        let mut drawn = Drawn::default();
        let (n, v) = row_ids(i);
        drawn.changed |= TextInput::new(&mut var.name)
            .label(format!("Variable {} name", i + 1))
            .hint("Name")
            .id(n)
            .width(columns.name)
            .show(ui)
            .changed();
        drawn.changed |= TextInput::new(&mut var.value)
            .label(format!("Variable {} value", i + 1))
            .hint(if var.secret {
                "Secret value (this machine only)"
            } else {
                "Value"
            })
            .password(var.secret)
            .id(v)
            .width(columns.value)
            .show(ui)
            .changed();
        let secret = IconButton::new(IconId::Key, "Secret: the value stays on this machine")
            .selected(var.secret)
            .show(ui);
        name(ui, &secret, format!("Variable {} secret", i + 1));
        if secret.clicked() {
            var.secret = !var.secret;
            drawn.changed = true;
        }
        drawn.remove = IconButton::new(IconId::Trash, format!("Remove variable {}", i + 1))
            .show(ui)
            .clicked();
        drawn
    };
    let count = vars.len();
    let mut add = |ui: &mut egui::Ui| {
        let (n, v) = row_ids(count);
        let mut new_name = String::new();
        let mut new_value = String::new();
        let a = TextInput::new(&mut new_name)
            .label("New variable name")
            .hint("Add variable")
            .id(n)
            .width(columns.name)
            .show(ui);
        let b = TextInput::new(&mut new_value)
            .label("New variable value")
            .hint("Value")
            .id(v)
            .width(columns.value)
            .show(ui);
        (a.changed() || b.changed()).then(|| EnvVar::new(new_name, new_value))
    };
    grid(
        ui,
        egui::Id::new("http-env-grid"),
        vars,
        &spec,
        &mut header,
        &mut draw,
        Some(&mut add),
    )
}

// -- Assertions ---------------------------------------------------------------

/// Assertions pasted: TSV (expression, operator, value — or expression and
/// `eq 200`), or the lines of a `.bru` `assert` block (`res.status: eq
/// 200`, `~` before a disabled one).
pub(crate) fn assertions_from_paste(text: &str, original: &[Assertion]) -> Vec<Assertion> {
    pasted_cells(text)
        .into_iter()
        .map(|(cells, enabled)| {
            let expression = cells.first().cloned().unwrap_or_default();
            let value = match cells.len() {
                0 | 1 => String::new(),
                2 => cells[1].clone(),
                _ => Assertion::compose(&cells[1], Some(&cells[2]))
                    .trim_end()
                    .to_string(),
            };
            let mut a = original
                .iter()
                .find(|a| a.expression == expression)
                .cloned()
                .unwrap_or_default();
            a.expression = expression;
            a.value = value;
            a.enabled = enabled;
            a
        })
        .collect()
}

/// An assertion as Ctrl+C copies it: expression, operator, value.
pub(crate) fn assertion_tsv(a: &Assertion) -> String {
    let (op, value) = a.operator();
    format!("{}\t{op}\t{}", a.expression, value.unwrap_or_default())
}

/// The request's assertions (expression, operator, value) as a grid.
/// Returns whether a row changed.
pub(crate) fn assertion_table(ui: &mut egui::Ui, id: u64, list: &mut Vec<Assertion>) -> bool {
    let row_ids = |i| super::request_view::row_ids(("http-assert", id), i);
    let ids = |i| {
        let (n, v) = row_ids(i);
        vec![n, v]
    };
    let paste = |rows: &mut Vec<Assertion>,
                 text: &str,
                 selected: &BTreeSet<usize>,
                 editing: Option<usize>| {
        let pasted = assertions_from_paste(text, rows);
        place(rows, pasted, selected, editing, |a| {
            a.expression.trim().is_empty()
        })
    };
    let spec = Spec {
        what: "assertion",
        ids: &ids,
        enabled: |a: &Assertion| a.enabled,
        set_enabled: |a: &mut Assertion, on| a.enabled = on,
        cell: |a: &Assertion, k| {
            Some(if k == 0 {
                a.expression.clone()
            } else {
                a.operator().1.unwrap_or_default().to_string()
            })
        },
        tsv: assertion_tsv,
        paste: Some(&paste),
        removable: true,
    };
    let mut columns = Columns::new(ui, 340.0, 130.0, 1);
    columns.value = (columns.value - GUTTER - space::S3).max(80.0);
    let mut header = |ui: &mut egui::Ui| columns.header(ui, "Expression", "Operator", "Value");
    let mut draw = |ui: &mut egui::Ui, i: usize, a: &mut Assertion| {
        let mut drawn = Drawn::default();
        let (n, v) = row_ids(i);
        drawn.changed |= TextInput::new(&mut a.expression)
            .label(format!("Assertion {} expression", i + 1))
            .hint("res.status")
            .id(n)
            .width(columns.name)
            .show(ui)
            .changed();
        let (op, mut value) = {
            let (op, value) = a.operator();
            (op.to_string(), value.unwrap_or_default().to_string())
        };
        let mut index = ASSERT_OPERATORS.iter().position(|o| *o == op).unwrap_or(0);
        let response = Select::new(("http-assert-op", id, i), &mut index, &ASSERT_OPERATORS)
            .width(columns.middle)
            .show(ui);
        name(ui, &response, format!("Assertion {} operator", i + 1));
        let mut edited = response.changed();
        let operator = ASSERT_OPERATORS[index];
        if UNARY_ASSERT_OPERATORS.contains(&operator) {
            let height = crate::design::current(ui.ctx()).metrics.control;
            ui.allocate_exact_size(egui::vec2(columns.value, height), egui::Sense::hover());
        } else {
            edited |= TextInput::new(&mut value)
                .label(format!("Assertion {} value", i + 1))
                .hint("200")
                .id(v)
                .width(columns.value)
                .show(ui)
                .changed();
        }
        if edited {
            a.value = Assertion::compose(operator, Some(&value))
                .trim_end()
                .to_string();
            drawn.changed = true;
        }
        drawn.remove = IconButton::new(IconId::Trash, format!("Remove assertion {}", i + 1))
            .show(ui)
            .clicked();
        drawn
    };
    let mut changed = false;
    if !list.is_empty() {
        changed |= grid(
            ui,
            egui::Id::new(("http-assert-grid", id)),
            list,
            &spec,
            &mut header,
            &mut draw,
            None,
        );
    }
    changed
}

// -- Multipart form -----------------------------------------------------------

/// Fields pasted: TSV (name, `text` or `file`, value — a file's paths
/// with `|` between them), or `name: value` lines (`@file(path)` is a
/// file, as `.bru` writes it).
pub(crate) fn multipart_from_paste(text: &str, original: &[MultipartField]) -> Vec<MultipartField> {
    pasted_cells(text)
        .into_iter()
        .map(|(cells, enabled)| {
            let name = cells.first().cloned().unwrap_or_default();
            let (is_file, value) = match cells.len() {
                0 | 1 => (false, String::new()),
                2 => match cells[1]
                    .strip_prefix("@file(")
                    .and_then(|v| v.strip_suffix(')'))
                {
                    Some(paths) => (true, paths.to_string()),
                    None => (false, cells[1].clone()),
                },
                _ => (cells[1].eq_ignore_ascii_case("file"), cells[2].clone()),
            };
            let mut f = original
                .iter()
                .find(|f| f.name == name)
                .cloned()
                .unwrap_or_default();
            f.name = name;
            f.enabled = enabled;
            f.is_file = is_file;
            if is_file {
                f.files = value
                    .split('|')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect();
                f.value = String::new();
            } else {
                f.value = value;
                f.files = Vec::new();
            }
            f
        })
        .collect()
}

/// A field as Ctrl+C copies it: name, `text` or `file`, value.
pub(crate) fn multipart_tsv(f: &MultipartField) -> String {
    if f.is_file {
        format!("{}\tfile\t{}", f.name, f.files.join("|"))
    } else {
        format!("{}\ttext\t{}", f.name, f.value)
    }
}

/// The multipart form's fields (name, text or file, value) as a grid,
/// and the buttons that add one. Returns whether a row changed.
pub(crate) fn multipart_table(
    ui: &mut egui::Ui,
    id: u64,
    fields: &mut Vec<MultipartField>,
) -> bool {
    let row_ids = |i| super::request_view::row_ids(("http-mp", id), i);
    let ids = |i| {
        let (n, v) = row_ids(i);
        vec![n, v]
    };
    let paste = |rows: &mut Vec<MultipartField>,
                 text: &str,
                 selected: &BTreeSet<usize>,
                 editing: Option<usize>| {
        let pasted = multipart_from_paste(text, rows);
        place(rows, pasted, selected, editing, |f| {
            f.name.trim().is_empty() && f.value.is_empty() && f.files.is_empty()
        })
    };
    let spec = Spec {
        what: "field",
        ids: &ids,
        enabled: |f: &MultipartField| f.enabled,
        set_enabled: |f: &mut MultipartField, on| f.enabled = on,
        cell: |f: &MultipartField, k| {
            Some(match k {
                0 => f.name.clone(),
                _ if f.is_file => f.files.join("|"),
                _ => f.value.clone(),
            })
        },
        tsv: multipart_tsv,
        paste: Some(&paste),
        removable: true,
    };
    let mut columns = Columns::new(ui, 260.0, 80.0, 1);
    columns.value = (columns.value - GUTTER - space::S3).max(80.0);
    let mut header = |ui: &mut egui::Ui| columns.header(ui, "Name", "Type", "Value");
    let mut draw = |ui: &mut egui::Ui, i: usize, field: &mut MultipartField| {
        let mut drawn = Drawn::default();
        let (n, v) = row_ids(i);
        drawn.changed |= TextInput::new(&mut field.name)
            .label(format!("Field {} name", i + 1))
            .hint("Name")
            .id(n)
            .width(columns.name)
            .show(ui)
            .changed();
        let mut kind = usize::from(field.is_file);
        let response = Select::new(("http-mp-kind", id, i), &mut kind, &["Text", "File"])
            .width(columns.middle)
            .show(ui);
        name(ui, &response, format!("Field {} type", i + 1));
        if response.changed() {
            field.is_file = kind == 1;
            drawn.changed = true;
        }
        if field.is_file {
            let mut path = field.files.join("|");
            if TextInput::new(&mut path)
                .label(format!("Field {} file", i + 1))
                .hint("Path, absolute or from the collection (| between several)")
                .id(v)
                .width(columns.value)
                .show(ui)
                .changed()
            {
                field.files = path.split('|').map(str::to_string).collect();
                drawn.changed = true;
            }
        } else {
            drawn.changed |= TextInput::new(&mut field.value)
                .label(format!("Field {} value", i + 1))
                .hint("Value")
                .id(v)
                .width(columns.value)
                .show(ui)
                .changed();
        }
        drawn.remove = IconButton::new(IconId::Trash, format!("Remove field {}", i + 1))
            .show(ui)
            .clicked();
        drawn
    };
    let mut changed = false;
    if !fields.is_empty() {
        changed |= grid(
            ui,
            egui::Id::new(("http-mp-grid", id)),
            fields,
            &spec,
            &mut header,
            &mut draw,
            None,
        );
    }
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        for (label, is_file) in [("Add Text Field", false), ("Add File Field", true)] {
            if Button::new(label)
                .icon(IconId::Plus)
                .kind(ButtonKind::Ghost)
                .show(ui)
                .clicked()
            {
                fields.push(MultipartField {
                    enabled: true,
                    is_file,
                    ..MultipartField::default()
                });
                changed = true;
            }
        }
    });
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

    #[test]
    fn rows_with_more_columns_pasted_and_copied() {
        // Variables: a heading is no row; a value pasted over a secret
        // keeps it secret; a third column says so.
        let secret = EnvVar {
            secret: true,
            annotations: vec!["@x".into()],
            ..EnvVar::new("token", "old")
        };
        let vars = env_vars_from_paste(
            "Variable\tValue\ntoken\tnew\nhost\tlocal\tsecret\n//off: 1",
            std::slice::from_ref(&secret),
        );
        let seen: Vec<(&str, &str, bool, bool)> = vars
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str(), v.secret, v.enabled))
            .collect();
        assert_eq!(
            seen,
            [
                ("token", "new", true, true),
                ("host", "local", true, true),
                ("off", "1", false, false)
            ]
        );
        assert_eq!(vars[0].annotations, ["@x"]);
        assert_eq!(env_var_tsv(&vars[0]), "token\t\tsecret");
        assert_eq!(env_var_tsv(&vars[2]), "off\t1");

        // Assertions: TSV of three or two columns, `.bru` lines.
        let list = assertions_from_paste(
            "res.status\teq\t200\nres.body\tisJson\t\nres.body.id\tneq 0\n~res.headers.x: isDefined",
            &[],
        );
        let seen: Vec<(&str, &str, bool)> = list
            .iter()
            .map(|a| (a.expression.as_str(), a.value.as_str(), a.enabled))
            .collect();
        assert_eq!(
            seen,
            [
                ("res.status", "eq 200", true),
                ("res.body", "isJson", true),
                ("res.body.id", "neq 0", true),
                ("res.headers.x", "isDefined", false)
            ]
        );
        assert_eq!(assertion_tsv(&list[0]), "res.status\teq\t200");

        // Multipart: text and file in TSV, `@file(…)` as `.bru` writes it.
        let fields = multipart_from_paste("a\ttext\t1\nb\tfile\tx.png|y.png\nc: @file(z.txt)", &[]);
        let seen: Vec<(&str, bool, &str, Vec<String>)> = fields
            .iter()
            .map(|f| {
                (
                    f.name.as_str(),
                    f.is_file,
                    f.value.as_str(),
                    f.files.clone(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("a", false, "1", vec![]),
                ("b", true, "", vec!["x.png".into(), "y.png".into()]),
                ("c", true, "", vec!["z.txt".into()])
            ]
        );
        assert_eq!(multipart_tsv(&fields[1]), "b\tfile\tx.png|y.png");
        // Placed as the key/value rows are.
        let mut rows = vec![1, 0, 3];
        let range = place(&mut rows, vec![7, 8], &BTreeSet::new(), Some(1), |r| {
            *r == 0
        });
        assert_eq!((rows, range), (vec![1, 7, 8, 3], 1..3));
    }
}
