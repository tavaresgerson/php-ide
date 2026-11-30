//! A console or `.sql` file in the editor (Phase 16): the SQL toolbar above
//! it (Execute, Cancel, transactions, history, data source and schema), the
//! results panel below it (one tab per result set, pinnable, and the
//! execution log), and the questions asked before a run.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use eframe::egui;
use phpide_db::Value;
use phpide_icons::IconId;
use phpide_sql::{caret_target, split_statements, CaretTarget};

use super::console::{
    millis, CloseGuard, GuardProgress, GuardedClose, LogKind, PendingRun, ResultView, SqlPrompt,
    RESULT_LIMITS,
};
use super::Link;
use crate::design::components::{
    paint_icon, splitter, Button, ButtonKind, DataGrid, Dialog, GridCell, GridSource, IconButton,
    ListRow, Select, Spinner, SplitAxis, Tab, TextInput,
};
use crate::design::tokens::{space, typography};
use crate::editor_area::Pane;
use crate::PhpIdeApp;

const TOOLBAR_HEIGHT: f32 = 30.0;
const STRIP_HEIGHT: f32 = 30.0;

pub(crate) fn is_sql(detected: &phpide_php::filetype::Detected) -> bool {
    matches!(detected, phpide_php::filetype::Detected::Known(t) if t.id == "sql")
}

/// A cell of a result or table page.
pub(crate) fn value_cell(value: Option<&Value>) -> GridCell<'static> {
    match value {
        None | Some(Value::Null) => GridCell::null(),
        Some(value @ (Value::Int(_) | Value::Float(_) | Value::Decimal(_))) => {
            GridCell::number(value.display())
        }
        Some(value) => {
            // One line per cell: a newline would hide the rest.
            let text = value.display();
            if text.contains('\n') {
                GridCell::text(text.replace('\n', "⏎"))
            } else {
                GridCell::text(text)
            }
        }
    }
}

struct RowsSource<'a> {
    columns: &'a [String],
    rows: &'a [Vec<Value>],
}

impl GridSource for RowsSource<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn column_count(&self) -> usize {
        self.columns.len()
    }

    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.columns[column].as_str())
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        value_cell(self.rows.get(row).and_then(|values| values.get(column)))
    }
}

enum SqlAction {
    Execute,
    Explain(bool),
    Cancel,
    History,
    BindSource(Option<String>),
    BindSchema(Option<String>),
    Manual(bool),
    Commit,
    Rollback,
    View(ResultView),
    CloseResult(u64),
    TogglePin(u64),
    HidePanel,
    FetchMore(u64),
    Limit(u64),
    Export(u64),
}

const LIMIT_LABELS: [&str; 5] = [
    "Limit 100",
    "Limit 500",
    "Limit 1000",
    "Limit 5000",
    "Limit 10000",
];

/// First line of a statement, for lists and the log.
fn first_line(sql: &str, max: usize) -> String {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let more = sql.trim().lines().count() > 1;
    let mut text: String = line.chars().take(max).collect();
    if more || line.chars().count() > max {
        text.push('…');
    }
    text
}

impl PhpIdeApp {
    /// The buffer in the focused pane.
    fn focused_buffer(&self) -> Option<usize> {
        let pane = if self.editors.split.is_some() {
            self.editors.focus
        } else {
            Pane::Primary
        };
        self.editors.pane_buffer(pane, &self.ws)
    }

    /// Execute (Ctrl+Enter): the selection, or the statement under the
    /// caret (asked when the caret is between two).
    pub(crate) fn execute_sql(&mut self) {
        let Some(index) = self.focused_buffer() else {
            return;
        };
        if !is_sql(&self.editors.detect(&self.ws.buffers[index])) {
            self.ws.message = "Execute runs SQL files and database consoles".into();
            return;
        }
        let Some(path) = self.ws.buffers[index].path.clone() else {
            self.ws.message = "Save the file, then choose its data source above the editor".into();
            return;
        };
        if self.db.sql_binding(&path).is_none() {
            self.ws.message = "Choose a data source for this file (above the editor)".into();
            return;
        }
        if self.db.sql.is_console(&path) && self.ws.buffers[index].dirty {
            self.save_buffer_at(index);
        }
        let dialect = self.db.sql_dialect(&path);
        let rope = self.ws.buffers[index].document.rope().clone();
        let text = rope.to_string();
        let len = rope.len_chars();
        let (start, end) = self.editors.selection(&self.ws).unwrap_or((0, 0));
        let (start, end) = (start.min(len), end.min(len));
        let statements = if start != end {
            let (a, b) = (rope.char_to_byte(start), rope.char_to_byte(end));
            split_statements(&text[a..b], dialect)
        } else {
            match caret_target(&text, dialect, rope.char_to_byte(start)) {
                CaretTarget::Nothing => {
                    self.ws.message = "Nothing to execute".into();
                    return;
                }
                CaretTarget::Statement(range) => vec![text[range].to_string()],
                CaretTarget::Between(before, after) => {
                    self.db.sql.file(&path).prompt = Some(SqlPrompt::Choose {
                        before: before.map(|range| text[range].to_string()),
                        after: after.map(|range| text[range].to_string()),
                        all: split_statements(&text, dialect),
                    });
                    return;
                }
            }
        };
        self.run_statements(&path, PendingRun::new(statements));
    }

    /// Explain Plan / Explain Analyze: the selected statement, or the one
    /// under the caret.
    pub(crate) fn explain_sql(&mut self, analyze: bool) {
        let Some(index) = self.focused_buffer() else {
            return;
        };
        if !is_sql(&self.editors.detect(&self.ws.buffers[index])) {
            self.ws.message = "Explain works in SQL files and database consoles".into();
            return;
        }
        let Some(path) = self.ws.buffers[index].path.clone() else {
            return;
        };
        if self.db.sql_binding(&path).is_none() {
            self.ws.message = "Choose a data source for this file (above the editor)".into();
            return;
        }
        let dialect = self.db.sql_dialect(&path);
        let rope = self.ws.buffers[index].document.rope().clone();
        let text = rope.to_string();
        let len = rope.len_chars();
        let (start, end) = self.editors.selection(&self.ws).unwrap_or((0, 0));
        let (start, end) = (start.min(len), end.min(len));
        let statement = if start != end {
            let (a, b) = (rope.char_to_byte(start), rope.char_to_byte(end));
            split_statements(&text[a..b], dialect).into_iter().next()
        } else {
            match caret_target(&text, dialect, rope.char_to_byte(start)) {
                CaretTarget::Statement(range) => Some(text[range].to_string()),
                _ => None,
            }
        };
        match statement {
            Some(statement) => self.run_statements(&path, PendingRun::explain(statement, analyze)),
            None => self.ws.message = "Put the caret on the statement to explain".into(),
        }
    }

    fn run_statements(&mut self, path: &Path, pending: PendingRun) {
        let before = self.db.status.clone();
        self.db.run_sql(path, pending);
        if self.db.status != before {
            self.ws.message = self.db.status.clone();
        }
    }

    /// Cancel (Ctrl+F2) of the SQL file in the focused pane; whether one ran.
    pub(crate) fn cancel_focused_sql(&mut self) -> bool {
        let Some(path) = self
            .focused_buffer()
            .and_then(|index| self.ws.buffers[index].path.clone())
        else {
            return false;
        };
        self.db.cancel_sql(&path)
    }

    /// Query history of the SQL file's data source.
    pub(crate) fn open_sql_history(&mut self, path: &Path) {
        let Some(binding) = self.db.sql_binding(path) else {
            self.ws.message = "Choose a data source first".into();
            return;
        };
        self.db.sql.history = Some(super::console::HistoryView {
            source: binding.source,
            path: path.to_path_buf(),
            query: String::new(),
            selected: 0,
        });
    }

    /// Puts `sql` at the caret of `path`'s buffer (replacing the selection).
    fn insert_sql(&mut self, path: &Path, sql: &str) {
        let Some(index) = self
            .ws
            .buffers
            .iter()
            .position(|buffer| buffer.path.as_deref() == Some(path))
        else {
            return;
        };
        self.ws.active = index;
        let (start, end) = self.editors.selection(&self.ws).unwrap_or((0, 0));
        let buffer = &mut self.ws.buffers[index];
        let len = buffer.document.len_chars();
        let (start, end) = (start.min(len), end.min(len));
        let mut text = sql.trim().to_string();
        if !text.ends_with(';') {
            text.push(';');
        }
        buffer.edit(
            phpide_core::ChangeSet::single(start, end, text.clone()),
            phpide_core::EditKind::Other,
            Vec::new(),
            Vec::new(),
        );
        buffer.break_undo_group();
        self.editors
            .set_caret(&mut self.ws, start + text.chars().count());
        self.editors.request_focus();
    }

    /// A console or `.sql` file: toolbar, editor and results.
    pub(crate) fn sql_pane(
        &mut self,
        ui: &mut egui::Ui,
        pane: Pane,
        index: usize,
        style: &phpide_editor::EditorStyle,
    ) {
        let Some(path) = self.ws.buffers[index].path.clone() else {
            self.editor_pane_inner(ui, pane, index, style);
            return;
        };
        let dialect = self.db.sql_dialect(&path);
        self.editors
            .syntax(&self.ws.buffers[index])
            .set_sql_dialect(dialect);
        self.sql_check(index, &path);
        let area = ui.available_rect_before_wrap();
        let toolbar = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), TOOLBAR_HEIGHT));
        let body = egui::Rect::from_min_max(egui::pos2(area.left(), toolbar.bottom()), area.max);
        let mut actions = Vec::new();
        ui.scope_builder(egui::UiBuilder::new().max_rect(toolbar), |ui| {
            self.sql_toolbar(ui, &path, toolbar, &mut actions)
        });
        let panel_open = self
            .db
            .sql
            .files
            .get(&path)
            .is_some_and(|file| file.panel_open);
        let fraction_id = egui::Id::new(("sql-results-fraction", &path));
        let fraction: f32 = ui.data(|d| d.get_temp(fraction_id)).unwrap_or(0.42);
        if panel_open && body.height() > 160.0 {
            let split = body.top() + body.height() * (1.0 - fraction);
            let editor = egui::Rect::from_min_max(body.min, egui::pos2(body.right(), split - 3.0));
            let handle = egui::Rect::from_min_max(
                egui::pos2(body.left(), split - 3.0),
                egui::pos2(body.right(), split + 3.0),
            );
            let results = egui::Rect::from_min_max(egui::pos2(body.left(), split + 3.0), body.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| {
                self.editor_pane_inner(ui, pane, index, style)
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(handle), |ui| {
                let response = splitter(ui, SplitAxis::Horizontal, handle.width(), None);
                if response.dragged() {
                    let next = (fraction - response.drag_delta().y / body.height().max(1.0))
                        .clamp(0.15, 0.85);
                    ui.data_mut(|d| d.insert_temp(fraction_id, next));
                }
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(results), |ui| {
                self.sql_results(ui, &path, results, &mut actions)
            });
        } else {
            ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                self.editor_pane_inner(ui, pane, index, style)
            });
        }
        self.sql_prompts(ui.ctx(), &path);
        if self.db.sql.history.as_ref().is_some_and(|h| h.path == path) {
            self.sql_history(ui.ctx());
        }
        for action in actions {
            self.apply_sql(&path, action);
        }
    }

    fn apply_sql(&mut self, path: &Path, action: SqlAction) {
        match action {
            SqlAction::Execute => {
                self.editors.request_focus();
                self.execute_sql();
            }
            SqlAction::Explain(analyze) => {
                self.editors.request_focus();
                self.explain_sql(analyze);
            }
            SqlAction::Cancel => {
                self.db.cancel_sql(path);
            }
            SqlAction::History => self.open_sql_history(path),
            SqlAction::BindSource(source) => self.db.bind_sql(path, source, None),
            SqlAction::BindSchema(schema) => {
                let source = self.db.sql_binding(path).map(|binding| binding.source);
                self.db.bind_sql(path, source, schema);
            }
            SqlAction::Manual(manual) => self.db.sql.file(path).manual = manual,
            SqlAction::Commit => self.db.end_transaction(path, true),
            SqlAction::Rollback => self.db.end_transaction(path, false),
            SqlAction::View(view) => {
                let file = self.db.sql.file(path);
                file.view = view;
                file.panel_open = true;
            }
            SqlAction::CloseResult(id) => self.db.sql.file(path).close_result(id),
            SqlAction::TogglePin(id) => {
                if let Some(tab) = self
                    .db
                    .sql
                    .file(path)
                    .results
                    .iter_mut()
                    .find(|tab| tab.id == id)
                {
                    tab.pinned = !tab.pinned;
                }
            }
            SqlAction::HidePanel => self.db.sql.file(path).panel_open = false,
            SqlAction::FetchMore(id) => self.db.fetch_more(path, id),
            SqlAction::Export(id) => self.db.open_result_export(path, id),
            SqlAction::Limit(rows) => {
                self.db.sql.max_rows = rows;
                self.settings.sql_result_rows = rows;
                self.persist_settings();
            }
        }
    }

    fn sql_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        rect: egui::Rect,
        actions: &mut Vec<SqlAction>,
    ) {
        let theme = crate::design::current(ui.ctx());
        let p = theme.palette;
        ui.painter().rect_filled(rect, 0.0, p.bg_panel);
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, p.border_subtle),
        );
        let binding = self.db.sql_binding(path);
        let console = self.db.sql.is_console(path);
        let sources: Vec<(String, String)> = self
            .db
            .store
            .list
            .iter()
            // Redis and MongoDB run no SQL (they have consoles of their own).
            .filter(|source| source.driver.is_sql())
            .map(|source| (source.id.clone(), source.name.clone()))
            .collect();
        let schemas: Vec<String> = binding
            .as_ref()
            .and_then(|binding| self.db.catalogs.get(&binding.source))
            .and_then(|catalog| catalog.list.as_ref())
            .map(|list| {
                list.schemas
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        // ClickHouse has no transactions: Auto-commit only.
        let transactions = binding
            .as_ref()
            .and_then(|binding| self.db.source(&binding.source))
            .is_none_or(|source| source.driver.has_transactions());
        let (running, progress, link, manual, in_transaction, panel_open) =
            match self.db.sql.files.get(path) {
                Some(file) => (
                    file.is_running(),
                    file.run
                        .as_ref()
                        .map(|run| (run.done, run.statements.len(), run.started.elapsed())),
                    file.link.clone(),
                    file.manual,
                    file.in_transaction,
                    file.panel_open,
                ),
                None => (false, None, None, false, false, false),
            };
        ui.horizontal_centered(|ui| {
            ui.add_space(space::S3);
            ui.spacing_mut().item_spacing.x = 2.0;
            if IconButton::new(IconId::Run, "Execute")
                .shortcut("Ctrl+Enter")
                .tint(p.success)
                .enabled(binding.is_some() && !running)
                .show(ui)
                .clicked()
            {
                actions.push(SqlAction::Execute);
            }
            if IconButton::new(IconId::Stop, "Cancel")
                .shortcut("Ctrl+F2")
                .enabled(running)
                .show(ui)
                .clicked()
            {
                actions.push(SqlAction::Cancel);
            }
            let explain = IconButton::new(IconId::Hierarchy, "Explain Plan")
                .enabled(binding.is_some() && !running)
                .show(ui);
            egui::Popup::menu(&explain).show(|ui| {
                use crate::design::components::menu_item;
                ui.set_min_width(200.0);
                if menu_item(ui, Some(IconId::Hierarchy), "Explain Plan", "", true).clicked() {
                    actions.push(SqlAction::Explain(false));
                    ui.close();
                }
                if menu_item(ui, None, "Explain Analyze…", "", true).clicked() {
                    actions.push(SqlAction::Explain(true));
                    ui.close();
                }
            });
            ui.add_space(space::S3);
            let mut mode = usize::from(manual && transactions);
            let modes = ["Auto-commit", "Manual commit"];
            let changed = Select::new(("sql-tx-mode", path), &mut mode, &modes)
                .width(128.0)
                .enabled(!in_transaction && !running && transactions)
                .show(ui)
                .on_hover_text(if !transactions {
                    "ClickHouse has no transactions: each statement takes effect on its own"
                } else if in_transaction {
                    "Commit or roll back the open transaction first"
                } else {
                    "Manual commit keeps a transaction open until Commit or Rollback"
                })
                .changed();
            if changed {
                actions.push(SqlAction::Manual(mode == 1));
            }
            if manual {
                let ready = in_transaction && !running;
                if IconButton::new(IconId::Commit, "Commit")
                    .enabled(ready)
                    .show(ui)
                    .clicked()
                {
                    actions.push(SqlAction::Commit);
                }
                if IconButton::new(IconId::Undo, "Rollback")
                    .enabled(ready)
                    .show(ui)
                    .clicked()
                {
                    actions.push(SqlAction::Rollback);
                }
                if in_transaction {
                    ui.label(
                        egui::RichText::new("Transaction open")
                            .size(typography::SMALL)
                            .color(p.warning),
                    );
                }
            }
            ui.add_space(space::S3);
            if IconButton::new(IconId::Clock, "Query History")
                .enabled(binding.is_some())
                .show(ui)
                .clicked()
            {
                actions.push(SqlAction::History);
            }
            if !panel_open
                && self
                    .db
                    .sql
                    .files
                    .get(path)
                    .is_some_and(|file| !file.log.is_empty())
                && IconButton::new(IconId::Table, "Show Results")
                    .show(ui)
                    .clicked()
            {
                actions.push(SqlAction::View(ResultView::Output));
            }
            if let Some((done, total, elapsed)) = progress {
                ui.add_space(space::S3);
                let _ = Spinner::show(ui, 14.0);
                let label = if total > 1 {
                    format!("Running {}/{total} · {}", done + 1, millis(elapsed))
                } else {
                    format!("Running · {}", millis(elapsed))
                };
                ui.label(
                    egui::RichText::new(label)
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(space::S3);
                // Schema.
                if let Some(binding) = &binding {
                    let mut names: Vec<&str> = vec!["Default schema"];
                    names.extend(schemas.iter().map(String::as_str));
                    if let Some(chosen) = &binding.schema {
                        if !schemas.contains(chosen) {
                            names.push(chosen.as_str());
                        }
                    }
                    let mut selected = binding
                        .schema
                        .as_ref()
                        .and_then(|chosen| names.iter().position(|name| name == chosen))
                        .unwrap_or(0);
                    if Select::new(("sql-schema", path), &mut selected, &names)
                        .width(140.0)
                        .enabled(!running)
                        .show(ui)
                        .changed()
                    {
                        let schema = (selected > 0).then(|| names[selected].to_string());
                        actions.push(SqlAction::BindSchema(schema));
                    }
                }
                // Data source.
                let mut names: Vec<&str> = vec!["No data source"];
                names.extend(sources.iter().map(|(_, name)| name.as_str()));
                let mut selected = binding
                    .as_ref()
                    .and_then(|binding| sources.iter().position(|(id, _)| *id == binding.source))
                    .map_or(0, |position| position + 1);
                let response = Select::new(("sql-source", path), &mut selected, &names)
                    .width(160.0)
                    .enabled(!console && !running && !in_transaction)
                    .show(ui);
                if response.changed() {
                    let source = (selected > 0).then(|| sources[selected - 1].0.clone());
                    actions.push(SqlAction::BindSource(source));
                }
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                let (icon, color, tip) = match &link {
                    Some(Link::Connected(version)) => {
                        (IconId::Connect, p.success, format!("Connected: {version}"))
                    }
                    Some(Link::Connecting) => (IconId::Connect, p.text_muted, "Connecting…".into()),
                    Some(Link::Failed(error)) => (IconId::Error, p.error, error.clone()),
                    None => (
                        IconId::Database,
                        p.text_muted,
                        if binding.is_some() {
                            "Connects on the first run".into()
                        } else {
                            "No data source: choose one to run this file".into()
                        },
                    ),
                };
                paint_icon(ui.painter(), rect, icon, color);
                response.on_hover_text(tip);
            });
        });
    }

    fn sql_results(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        rect: egui::Rect,
        actions: &mut Vec<SqlAction>,
    ) {
        let theme = crate::design::current(ui.ctx());
        let p = theme.palette;
        ui.painter().rect_filled(rect, 0.0, p.bg_panel);
        let strip = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), STRIP_HEIGHT));
        let body = egui::Rect::from_min_max(egui::pos2(rect.left(), strip.bottom()), rect.max);
        ui.painter().hline(
            strip.x_range(),
            strip.bottom() - 0.5,
            egui::Stroke::new(1.0, p.border_subtle),
        );
        let dialect = self.db.sql_dialect(path);
        let limit = self.db.sql.max_rows;
        let Some(file) = self.db.sql.files.get_mut(path) else {
            return;
        };
        let view = file.view;
        let running = file.is_running();
        ui.scope_builder(egui::UiBuilder::new().max_rect(strip), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let errors = file.log.iter().any(|line| line.kind == LogKind::Error);
                let output = Tab::new("Output")
                    .icon(
                        IconId::Terminal,
                        if errors { p.error } else { p.text_secondary },
                    )
                    .active(view == ResultView::Output)
                    .closable(false)
                    .show(ui);
                if output.response.clicked() {
                    actions.push(SqlAction::View(ResultView::Output));
                }
                for tab in &file.results {
                    let active = view == ResultView::Result(tab.id);
                    let icon = if tab.plan.is_some() {
                        IconId::Hierarchy
                    } else {
                        IconId::Table
                    };
                    let shown = Tab::new(&tab.title)
                        .icon(icon, p.accent)
                        .pinned(tab.pinned)
                        .active(active)
                        .show(ui);
                    let shown_response = shown.response.on_hover_text(first_line(&tab.sql, 120));
                    if shown.close_clicked {
                        actions.push(SqlAction::CloseResult(tab.id));
                    } else if shown_response.clicked() {
                        actions.push(SqlAction::View(ResultView::Result(tab.id)));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(space::S3);
                    if IconButton::new(IconId::ChevronDown, "Hide Results")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(SqlAction::HidePanel);
                    }
                    if let ResultView::Result(id) = view {
                        let pinned = file.result(id).is_some_and(|tab| tab.pinned);
                        if IconButton::new(
                            IconId::Pin,
                            if pinned {
                                "Unpin Result"
                            } else {
                                "Pin Result (kept on the next run)"
                            },
                        )
                        .selected(pinned)
                        .show(ui)
                        .clicked()
                        {
                            actions.push(SqlAction::TogglePin(id));
                        }
                    }
                });
            });
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| match view {
            ResultView::Output => {
                egui::ScrollArea::vertical()
                    .id_salt(("sql-log", path))
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add_space(space::S2);
                        if file.log.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add_space(space::S4);
                                ui.label(
                                    egui::RichText::new("Run a statement with Ctrl+Enter")
                                        .color(p.text_muted),
                                );
                            });
                        }
                        for line in &file.log {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(space::S4);
                                ui.label(
                                    egui::RichText::new(&line.time)
                                        .monospace()
                                        .size(typography::SMALL)
                                        .color(p.text_muted),
                                );
                                if let Some(sql) = &line.sql {
                                    ui.label(
                                        egui::RichText::new(first_line(sql, 100))
                                            .monospace()
                                            .color(p.text_primary),
                                    )
                                    .on_hover_text(sql);
                                }
                                let color = match line.kind {
                                    LogKind::Error => p.error,
                                    LogKind::Statement => p.text_secondary,
                                    LogKind::Info => p.text_muted,
                                };
                                ui.label(egui::RichText::new(&line.message).color(color));
                            });
                        }
                        ui.add_space(space::S2);
                    });
            }
            ResultView::Result(id) => {
                let Some(tab) = file.results.iter_mut().find(|tab| tab.id == id) else {
                    return;
                };
                if let Some(plan) = &tab.plan {
                    super::plan_view::show_plan(ui, tab.id, plan, &mut tab.diagram);
                    return;
                }
                ui.add_space(space::S2);
                ui.horizontal(|ui| {
                    ui.add_space(space::S4);
                    let count = tab.rows.len();
                    let rows = if tab.complete {
                        match count {
                            1 => "1 row".to_string(),
                            count => format!("{count} rows"),
                        }
                    } else {
                        format!("First {count} rows · more not read")
                    };
                    ui.label(
                        egui::RichText::new(format!("{rows} · {}", millis(tab.elapsed)))
                            .size(typography::SMALL)
                            .color(p.text_secondary),
                    );
                    if !tab.complete {
                        ui.add_space(space::S4);
                        let reads = phpide_sql::analysis::is_read_only(&tab.sql, dialect);
                        let fetch = Button::new("Fetch More")
                            .enabled(reads && !running)
                            .show(ui)
                            .on_hover_text(if reads {
                                format!("Run the query again and read {limit} rows more")
                            } else {
                                "Only a query that reads can run again: this one changes data"
                                    .to_string()
                            });
                        if fetch.clicked() {
                            actions.push(SqlAction::FetchMore(tab.id));
                        }
                    }
                    ui.add_space(space::S4);
                    if IconButton::new(IconId::Export, "Export Result…")
                        .show(ui)
                        .clicked()
                    {
                        actions.push(SqlAction::Export(tab.id));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(space::S4);
                        let mut index = RESULT_LIMITS
                            .iter()
                            .position(|rows| *rows == limit)
                            .unwrap_or(1);
                        if Select::new(("sql-limit", tab.id), &mut index, &LIMIT_LABELS)
                            .width(120.0)
                            .show(ui)
                            .on_hover_text("Rows read at first, and by each Fetch More")
                            .changed()
                        {
                            actions.push(SqlAction::Limit(RESULT_LIMITS[index]));
                        }
                    });
                });
                ui.add_space(space::S2);
                let source = RowsSource {
                    columns: &tab.columns,
                    rows: &tab.rows,
                };
                DataGrid::new(("sql-result", tab.id), &mut tab.grid, &source)
                    .label(format!("Result {}", tab.title))
                    .show(ui);
            }
        });
    }

    /// Questions before a run, as dialogs.
    fn sql_prompts(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(prompt) = self
            .db
            .sql
            .files
            .get(path)
            .and_then(|file| file.prompt.clone())
        else {
            return;
        };
        let p = crate::design::current(ctx).palette;
        let code = |ui: &mut egui::Ui, sql: &str| {
            egui::Frame::new()
                .fill(p.bg_inset)
                .inner_margin(egui::Margin::same(space::S4 as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(first_line(sql, 200))
                            .monospace()
                            .color(p.text_primary),
                    );
                });
        };
        let mut close = false;
        let mut run: Option<PendingRun> = None;
        let mut prompt_after = prompt.clone();
        match &prompt {
            SqlPrompt::Choose { before, after, all } => {
                let response = Dialog::new("sql-choose", "Execute which statement?")
                    .width(520.0)
                    .show(
                        ctx,
                        |ui| {
                            ui.label("The caret is between statements.");
                            for (label, sql) in [("Above", before), ("Below", after)] {
                                if let Some(sql) = sql {
                                    ui.add_space(space::S3);
                                    ui.label(
                                        egui::RichText::new(label)
                                            .size(typography::SMALL)
                                            .color(p.text_secondary),
                                    );
                                    code(ui, sql);
                                }
                            }
                        },
                        |ui| {
                            if Button::new("Cancel").show(ui).clicked() {
                                close = true;
                            }
                            if Button::new(format!("Whole File ({})", all.len()))
                                .show(ui)
                                .clicked()
                            {
                                run = Some(PendingRun::new(all.clone()));
                            }
                            if let Some(sql) = after {
                                if Button::new("Statement Below").show(ui).clicked() {
                                    run = Some(PendingRun::new(vec![sql.clone()]));
                                }
                            }
                            if let Some(sql) = before {
                                if Button::primary("Statement Above").show(ui).clicked() {
                                    run = Some(PendingRun::new(vec![sql.clone()]));
                                }
                            }
                        },
                    );
                close |= response.dismissed;
            }
            SqlPrompt::Analyze { pending } => {
                let statement = pending.statements.first().cloned().unwrap_or_default();
                let response = Dialog::new("sql-analyze", "Run EXPLAIN ANALYZE?")
                    .width(520.0)
                    .show(
                        ctx,
                        |ui| {
                            ui.label(
                                "EXPLAIN ANALYZE runs the statement to measure it. It runs in a \
                                 transaction that is rolled back, so no data changes, but it \
                                 takes as long as the statement itself.",
                            );
                            ui.add_space(space::S3);
                            code(ui, &statement);
                        },
                        |ui| {
                            if Button::new("Cancel").show(ui).clicked() {
                                close = true;
                            }
                            if Button::primary("Run and Explain").show(ui).clicked() {
                                let mut confirmed = pending.clone();
                                confirmed.confirmed = true;
                                run = Some(confirmed);
                            }
                        },
                    );
                close |= response.dismissed;
            }
            SqlPrompt::Unbounded {
                verb,
                statement,
                pending,
            } => {
                let response = Dialog::new("sql-unbounded", format!("{verb} without WHERE?"))
                    .width(520.0)
                    .show(
                        ctx,
                        |ui| {
                            ui.label("This statement changes every row of the table:");
                            ui.add_space(space::S3);
                            code(ui, statement);
                        },
                        |ui| {
                            if Button::new("Execute")
                                .kind(ButtonKind::Danger)
                                .show(ui)
                                .clicked()
                            {
                                let mut confirmed = pending.clone();
                                confirmed.confirmed = true;
                                run = Some(confirmed);
                            }
                            if Button::new("Cancel").show(ui).clicked() {
                                close = true;
                            }
                        },
                    );
                close |= response.dismissed;
            }
            SqlPrompt::Parameters {
                keys,
                values,
                pending,
            } => {
                let mut values = values.clone();
                let mut entered = false;
                let mut clicked = false;
                let response = Dialog::new("sql-parameters", "Query Parameters")
                    .width(480.0)
                    .show(
                        ctx,
                        |ui| {
                            ui.label(
                                egui::RichText::new(
                                    "Values go into the SQL as typed: 'text', 42, NULL.",
                                )
                                .color(p.text_secondary),
                            );
                            ui.add_space(space::S3);
                            egui::Grid::new("sql-parameter-grid")
                                .num_columns(2)
                                .spacing(egui::vec2(space::S4, space::S3))
                                .show(ui, |ui| {
                                    for (index, (key, value)) in
                                        keys.iter().zip(values.iter_mut()).enumerate()
                                    {
                                        ui.label(egui::RichText::new(key).monospace());
                                        let response = TextInput::new(value)
                                            .id_salt(("sql-parameter", index))
                                            .label(format!("Value of {key}"))
                                            .width(300.0)
                                            .show(ui);
                                        if index == 0 && ui.memory(|m| m.focused().is_none()) {
                                            response.request_focus();
                                        }
                                        if response.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            entered = true;
                                        }
                                        ui.end_row();
                                    }
                                });
                        },
                        |ui| {
                            if Button::new("Cancel").show(ui).clicked() {
                                close = true;
                            }
                            if Button::primary("Execute").show(ui).clicked() {
                                clicked = true;
                            }
                        },
                    );
                close |= response.dismissed;
                if entered || clicked {
                    let mut ready = pending.clone();
                    ready.values = Some(keys.iter().cloned().zip(values.iter().cloned()).collect());
                    run = Some(ready);
                } else {
                    prompt_after = SqlPrompt::Parameters {
                        keys: keys.clone(),
                        values,
                        pending: pending.clone(),
                    };
                }
            }
        }
        let file = self.db.sql.file(path);
        if close || run.is_some() {
            file.prompt = None;
        } else {
            file.prompt = Some(prompt_after);
        }
        if let Some(pending) = run {
            self.run_statements(path, pending);
        }
    }

    /// Query History: the data source's past statements, newest first.
    fn sql_history(&mut self, ctx: &egui::Context) {
        let Some(view) = self.db.sql.history.as_ref() else {
            return;
        };
        let (source, path) = (view.source.clone(), view.path.clone());
        let mut query = view.query.clone();
        let mut selected = view.selected;
        let name = self
            .db
            .source(&source)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let p = crate::design::current(ctx).palette;
        let entries: Vec<(String, String, u64)> = self
            .db
            .sql
            .history(&source)
            .search(&query)
            .take(200)
            .map(|entry| (entry.sql.clone(), entry.summary.clone(), entry.at))
            .collect();
        selected = selected.min(entries.len().saturating_sub(1));
        let mut chosen: Option<String> = None;
        let mut picked: Option<String> = None;
        let mut insert = false;
        let mut close = false;
        let (up, down, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if up {
            selected = selected.saturating_sub(1);
        }
        if down && selected + 1 < entries.len() {
            selected += 1;
        }
        if enter {
            chosen = entries.get(selected).map(|(sql, ..)| sql.clone());
        }
        let response = Dialog::new("sql-history", format!("Query History — {name}"))
            .width(680.0)
            .show(
                ctx,
                |ui| {
                    let search = TextInput::search(&mut query)
                        .id_salt("sql-history-search")
                        .hint("Search statements")
                        .label("Search history")
                        .show(ui);
                    if !search.has_focus() && ui.memory(|m| m.focused().is_none()) {
                        search.request_focus();
                    }
                    if search.changed() {
                        selected = 0;
                    }
                    ui.add_space(space::S3);
                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if entries.is_empty() {
                                ui.label(
                                    egui::RichText::new(if query.is_empty() {
                                        "No statements run on this data source yet"
                                    } else {
                                        "No statement matches"
                                    })
                                    .color(p.text_muted),
                                );
                            }
                            for (index, (sql, summary, at)) in entries.iter().enumerate() {
                                let when = if *at > 0 {
                                    crate::vcs_panel::format_time(*at as i64)
                                } else {
                                    String::new()
                                };
                                let row = ListRow::new(first_line(sql, 90))
                                    .icon(IconId::Code, p.text_secondary)
                                    .detail(summary)
                                    .trailing(when)
                                    .selected(index == selected)
                                    .show(ui)
                                    .on_hover_text(sql);
                                if index == selected && (up || down) {
                                    row.scroll_to_me(None);
                                }
                                if row.double_clicked() {
                                    picked = Some(sql.clone());
                                } else if row.clicked() {
                                    selected = index;
                                }
                            }
                        });
                },
                |ui| {
                    if Button::primary("Insert")
                        .enabled(!entries.is_empty())
                        .show(ui)
                        .clicked()
                    {
                        insert = true;
                    }
                    if Button::new("Close").show(ui).clicked() {
                        close = true;
                    }
                },
            );
        if insert {
            chosen = entries.get(selected).map(|(sql, ..)| sql.clone());
        }
        chosen = chosen.or(picked);
        if let Some(view) = self.db.sql.history.as_mut() {
            view.query = query;
            view.selected = selected;
        }
        if close || response.dismissed || chosen.is_some() {
            self.db.sql.history = None;
        }
        if let Some(sql) = chosen {
            self.insert_sql(&path, &sql);
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl PhpIdeApp {
    /// The paths of the editor tabs `closing` picks, by index.
    pub(crate) fn tab_paths(&self, closing: impl Fn(usize) -> bool) -> Vec<PathBuf> {
        self.ws
            .buffers
            .iter()
            .enumerate()
            .filter(|(index, _)| closing(*index))
            .filter_map(|(_, buffer)| buffer.path.clone())
            .collect()
    }

    /// Closing tabs whose consoles have a transaction open asks first
    /// (16.5): `true` when it asked; `then` goes on once every transaction
    /// was committed or rolled back. A question already shown keeps its
    /// close.
    pub(crate) fn guard_transactions(&mut self, closing: &[PathBuf], then: GuardedClose) -> bool {
        if self.db.sql.close_guard.is_some() || self.db.tabs.close_guard.is_some() {
            return true;
        }
        // Table changes not submitted ask first (17.2): closing the project
        // or the window closes the data tabs too.
        if matches!(
            then,
            GuardedClose::Home | GuardedClose::Project(_) | GuardedClose::Exit
        ) && !self.db.tabs.pending().is_empty()
        {
            self.db.tabs.close_guard = Some(then);
            return true;
        }
        let paths = self
            .db
            .sql
            .open_transactions(closing.iter().map(PathBuf::as_path));
        if paths.is_empty() {
            return false;
        }
        self.db.sql.close_guard = Some(CloseGuard {
            paths,
            then,
            ending: None,
        });
        true
    }

    /// The question about open transactions (Commit, Rollback or Cancel),
    /// then the close it held once the servers confirmed.
    pub(crate) fn sql_close_guard(&mut self, ctx: &egui::Context) {
        let Some(guard) = self.db.sql.close_guard.clone() else {
            return;
        };
        if guard.ending.is_some() {
            match self.db.sql.guard_progress(&guard) {
                GuardProgress::Waiting => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(30));
                }
                GuardProgress::Failed => {
                    self.db.sql.close_guard = None;
                    let failed: Vec<String> = guard
                        .paths
                        .iter()
                        .filter(|path| {
                            self.db
                                .sql
                                .files
                                .get(*path)
                                .is_some_and(|file| file.in_transaction)
                        })
                        .map(|path| file_name(path))
                        .collect();
                    self.ws.message = format!(
                        "{}: the transaction did not end (see Output); nothing was closed",
                        failed.join(", ")
                    );
                }
                GuardProgress::Done => {
                    self.db.sql.close_guard = None;
                    self.continue_close(guard.then, ctx);
                }
            }
            return;
        }
        let names: Vec<String> = guard.paths.iter().map(|path| file_name(path)).collect();
        let before = if guard.then == GuardedClose::Exit {
            "quitting"
        } else {
            "closing"
        };
        let text = if let [name] = names.as_slice() {
            format!(
                "{name} has changes in a transaction that is not committed. \
                 Commit or roll them back before {before}."
            )
        } else {
            format!(
                "{} consoles have changes in transactions that are not committed: {}. \
                 Commit or roll them back before {before}.",
                names.len(),
                names.join(", ")
            )
        };
        let all = if names.len() > 1 { " All" } else { "" };
        let mut choice: Option<Option<bool>> = None;
        let response = Dialog::new("sql-close-transaction", "Transaction open")
            .width(480.0)
            .show(
                ctx,
                |ui| {
                    ui.label(text);
                },
                |ui| {
                    if Button::new("Cancel").show(ui).clicked() {
                        choice = Some(None);
                    }
                    if Button::new(format!("Rollback{all}"))
                        .kind(ButtonKind::Danger)
                        .show(ui)
                        .clicked()
                    {
                        choice = Some(Some(false));
                    }
                    if Button::primary(format!("Commit{all}")).show(ui).clicked() {
                        choice = Some(Some(true));
                    }
                },
            );
        if response.dismissed {
            choice = Some(None);
        }
        let Some(choice) = choice else {
            return;
        };
        let Some(commit) = choice else {
            self.db.sql.close_guard = None;
            return;
        };
        for path in &guard.paths {
            self.db.end_transaction(path, commit);
        }
        if let Some(guard) = &mut self.db.sql.close_guard {
            guard.ending = Some(commit);
        }
        ctx.request_repaint();
    }

    /// The close a question about transactions held, asked again: dirty
    /// files still ask, and a transaction opened meanwhile asks again.
    pub(crate) fn continue_close(&mut self, then: GuardedClose, ctx: &egui::Context) {
        match then {
            GuardedClose::Tab(path) => {
                if let Some(index) = self
                    .ws
                    .buffers
                    .iter()
                    .position(|buffer| buffer.path.as_deref() == Some(path.as_path()))
                {
                    self.request_close_tab(index);
                }
            }
            GuardedClose::Others(keep) => self.request_close_others(keep),
            GuardedClose::All { keep_pinned } => self.request_close_all(keep_pinned),
            GuardedClose::Home => self.request_close_project(ctx),
            GuardedClose::Project(root) => self.request_load_project(root, ctx),
            GuardedClose::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }
}

/// Open SQL files, for closing the connections of the others.
pub(crate) fn open_paths(app: &PhpIdeApp) -> std::collections::HashSet<PathBuf> {
    app.ws
        .buffers
        .iter()
        .filter_map(|buffer| buffer.path.clone())
        .collect()
}
