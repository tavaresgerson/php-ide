//! Table data in editor tabs (Phase 17): "Open Data" (F4) shows a table in
//! the data grid of the design system, in place of the editor.
//!
//! - 17.1: server-side `WHERE` and `ORDER BY` typed above the grid (column
//!   names complete there), sorting from the header menu, pages of 100 to
//!   5000 rows, an explicit Count, and foreign keys followed both ways.
//! - 17.2: cells, new, cloned and deleted rows wait as pending changes
//!   (highlighted, with the SQL they become) until Submit (Ctrl+Enter); a
//!   failure points at its row. Tables without a key to find a row again
//!   are read-only, and say why.
//! - 17.3: the value panel shows long text, JSON (formatted and checked),
//!   binary as hexadecimal with an image preview, and dates as the server
//!   writes them.
//! - 17.4: Copy As (CSV, TSV, JSON, INSERT, UPDATE, Markdown, HTML) and
//!   pasting TSV/CSV as new rows.
//!
//! Each tab reads and writes on a connection of its own (D9): a slow page
//! or count never blocks the explorer, and a Submit runs in its own
//! transaction.

use std::borrow::Cow;

use eframe::egui;
use phpide_db::datasource::{DataSource, SourceColor};
use phpide_db::formats::{self, Format, SqlTarget, TextOptions};
use phpide_db::grid::{quote_ident, sql_literal, GridPage, TableQuery};
use phpide_db::introspect::Table;
use phpide_db::{DriverKind, Value};
use phpide_icons::IconId;

use super::table_edits::{RowError, RowRef, TableEdits};
use super::worker::{self, ApplyFailure};
use super::DatabaseState;
use crate::design::components::{
    Button, ButtonKind, CellKind, CellState, DataGrid, DataGridState, EmptyState, GridCell,
    GridMenu, GridPos, GridSource, IconButton, RowState, Select, SelectionKind, Spinner, Tab,
    TextInput,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

pub(crate) const PAGE_SIZES: [u64; 4] = [100, 500, 1000, 5000];
/// Images smaller than this are shown enlarged in the value panel.
const SMALL_IMAGE: f32 = 96.0;
const PAGE_LABELS: [&str; 4] = ["100 rows", "500 rows", "1000 rows", "5000 rows"];

/// A cell being typed into, over the grid.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InlineEdit {
    pub row: RowRef,
    /// Source column.
    pub column: usize,
    pub text: String,
    /// Focus asked for (the first frame).
    focused: bool,
    /// Frames spent waiting for the cell to scroll into view.
    waited: u8,
}

/// Completion of a WHERE / ORDER BY field.
#[derive(Debug, Default, Clone)]
struct Completion {
    items: Vec<String>,
    selected: usize,
}

pub(crate) struct DataTab {
    pub id: u64,
    pub source_id: String,
    pub schema: String,
    pub table: String,
    pub title: String,
    pub color: Option<SourceColor>,
    pub grid: DataGridState,
    pub page: u64,
    pub page_size: u64,
    pub data: Option<GridPage>,
    pub loading: bool,
    pub error: Option<String>,
    /// WHERE and ORDER BY as typed; `applied` is what the page shows.
    pub filter: String,
    pub order: String,
    pub applied: TableQuery,
    /// Header sort (column name, ascending) behind the ORDER BY text.
    sort: Option<(String, bool)>,
    pub count: Option<Result<u64, String>>,
    pub counting: bool,
    pub edits: TableEdits,
    pub editing: Option<InlineEdit>,
    pub submitting: bool,
    /// Rows of the operations sent, to point at a failure.
    submitted: Vec<RowRef>,
    pub preview_open: bool,
    pub value_open: bool,
    /// The cell the value panel shows, and its text being edited.
    value_cell: Option<(RowRef, usize)>,
    pub value_text: String,
    value_hex: bool,
    image: Option<(u64, Option<egui::TextureHandle>)>,
    /// A message above the grid: (is an error, text).
    pub notice: Option<(bool, String)>,
    /// Asked before closing with pending changes.
    pub confirm_close: bool,
    completion: [Option<Completion>; 2],
    worker: Option<worker::Worker>,
    /// Where the grid was drawn last (tests click cells and headers).
    pub geometry: Option<crate::design::components::GridGeometry>,
    /// A Redis key or console, or a MongoDB collection or console, shown
    /// instead of a table (Phase 22).
    pub nosql: Option<Box<super::nosql_tabs::NosqlTab>>,
}

impl DataTab {
    fn query(&self) -> TableQuery {
        let mut query = TableQuery::new(Some(&self.schema), &self.table);
        query.filter = Some(self.filter.trim().to_string()).filter(|text| !text.is_empty());
        query.order = Some(self.order.trim().to_string()).filter(|text| !text.is_empty());
        query
    }

    /// Drops the image preview's texture, so the next frame uploads it
    /// again (review images render with their own textures).
    #[cfg(test)]
    pub(crate) fn forget_textures(&mut self) {
        self.image = None;
    }

    pub(crate) fn page_rows(&self) -> usize {
        self.data.as_ref().map_or(0, |page| page.rows.len())
    }
}

#[derive(Default)]
pub(crate) struct DataTabs {
    pub tabs: Vec<DataTab>,
    /// The tab shown instead of the editor.
    pub active: Option<usize>,
    next_id: u64,
    /// File tab active when the data tab was shown: switching to another
    /// file tab hides the data.
    shown_over: Option<Option<u64>>,
    /// A close of the project or the window held for pending changes.
    pub(crate) close_guard: Option<super::GuardedClose>,
}

/// Keys the data grid uses (F2 edits, Delete deletes rows…), which the
/// IDE's shortcuts must leave to it while it has the keyboard.
pub(crate) fn owns_shortcut(shortcut: &egui::KeyboardShortcut) -> bool {
    use egui::{Key, Modifiers};
    let ctrl_alt = Modifiers::COMMAND | Modifiers::ALT;
    [
        (Modifiers::NONE, Key::F2),
        (Modifiers::NONE, Key::F5),
        (Modifiers::NONE, Key::Delete),
        (Modifiers::NONE, Key::Enter),
        (Modifiers::SHIFT, Key::Enter),
        (Modifiers::COMMAND, Key::Enter),
        (Modifiers::ALT, Key::Insert),
        (Modifiers::COMMAND, Key::D),
        (ctrl_alt, Key::N),
        (ctrl_alt, Key::Z),
    ]
    .iter()
    .any(|(modifiers, key)| {
        shortcut.logical_key == *key && shortcut.modifiers.matches_exact(*modifiers)
    })
}

impl DataTabs {
    /// Opens (or focuses) the data of `schema.table`; `(index, newly opened)`.
    pub fn open(
        &mut self,
        source: &DataSource,
        schema: &str,
        table: &str,
        active_buffer: Option<u64>,
    ) -> (usize, bool) {
        self.shown_over = Some(active_buffer);
        if let Some(index) = self.tabs.iter().position(|tab| {
            tab.source_id == source.id && tab.schema == schema && tab.table == table
        }) {
            self.active = Some(index);
            return (index, false);
        }
        self.next_id += 1;
        self.tabs.push(DataTab {
            id: self.next_id,
            source_id: source.id.clone(),
            schema: schema.to_string(),
            table: table.to_string(),
            title: format!("{table} [{}]", source.name),
            color: source.color,
            grid: DataGridState::new(),
            page: 0,
            page_size: 500,
            data: None,
            loading: false,
            error: None,
            filter: String::new(),
            order: String::new(),
            applied: TableQuery::new(Some(schema), table),
            sort: None,
            count: None,
            counting: false,
            edits: TableEdits::default(),
            editing: None,
            submitting: false,
            submitted: Vec::new(),
            preview_open: false,
            value_open: false,
            value_cell: None,
            value_text: String::new(),
            value_hex: false,
            image: None,
            notice: None,
            confirm_close: false,
            completion: [None, None],
            worker: None,
            geometry: None,
            nosql: None,
        });
        self.active = Some(self.tabs.len() - 1);
        (self.tabs.len() - 1, true)
    }

    /// Opens (or focuses) a Redis or MongoDB tab; `(index, newly opened)`.
    pub fn open_nosql(
        &mut self,
        source: &DataSource,
        tab: super::nosql_tabs::NosqlTab,
        active_buffer: Option<u64>,
    ) -> (usize, bool) {
        if let Some(index) = self.tabs.iter().position(|open| {
            open.source_id == source.id
                && open
                    .nosql
                    .as_ref()
                    .is_some_and(|nosql| nosql.target == tab.target)
        }) {
            self.focus(index, active_buffer);
            return (index, false);
        }
        let label = tab.target.label(source.driver);
        let schema = tab.target.database();
        let (index, _) = self.open(source, &schema, &format!("\u{0}{label}"), active_buffer);
        let opened = &mut self.tabs[index];
        opened.table = label.clone();
        opened.title = format!("{label} [{}]", source.name);
        opened.nosql = Some(Box::new(tab));
        (index, true)
    }

    /// The open tab of a Redis key, collection or console.
    pub fn nosql_tab_mut(
        &mut self,
        source_id: &str,
        target: &super::nosql_tabs::Target,
    ) -> Option<&mut super::nosql_tabs::NosqlTab> {
        self.tabs
            .iter_mut()
            .filter(|tab| tab.source_id == source_id)
            .filter_map(|tab| tab.nosql.as_deref_mut())
            .find(|nosql| &nosql.target == target)
    }

    /// Closes the tab of a key, collection or console (dropped or renamed).
    pub fn close_nosql(&mut self, source_id: &str, target: &super::nosql_tabs::Target) {
        while let Some(index) = self.tabs.iter().position(|tab| {
            tab.source_id == source_id
                && tab
                    .nosql
                    .as_ref()
                    .is_some_and(|nosql| &nosql.target == target)
        }) {
            self.close(index);
        }
    }

    /// The data source changed: its Redis and MongoDB tabs connect again.
    pub fn reset_nosql(&mut self, source: &DataSource) {
        for tab in &mut self.tabs {
            if tab.source_id == source.id {
                if let Some(nosql) = tab.nosql.as_deref_mut() {
                    nosql.reset(source.clone());
                }
            }
        }
    }

    pub fn focus(&mut self, index: usize, active_buffer: Option<u64>) {
        if index < self.tabs.len() {
            self.active = Some(index);
            self.shown_over = Some(active_buffer);
        }
    }

    /// Closes the tab, asking first when it has pending changes.
    pub fn request_close(&mut self, index: usize) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if tab.edits.is_empty() {
            self.close(index);
        } else {
            tab.confirm_close = true;
            self.active = Some(index);
        }
    }

    pub fn close(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let mut tab = self.tabs.remove(index);
        if let Some(mut worker) = tab.worker.take() {
            worker.shutdown();
        }
        if let Some(nosql) = tab.nosql.as_deref_mut() {
            nosql.shutdown();
        }
        self.active = match self.active {
            Some(active) if active == index => None,
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
    }

    pub fn close_source(&mut self, source_id: &str) {
        while let Some(index) = self.tabs.iter().position(|tab| tab.source_id == source_id) {
            self.close(index);
        }
    }

    pub fn shutdown(&mut self) {
        for tab in &mut self.tabs {
            if let Some(mut worker) = tab.worker.take() {
                worker.shutdown();
            }
            if let Some(nosql) = tab.nosql.as_deref_mut() {
                nosql.shutdown();
            }
        }
    }

    /// Tabs with changes not yet submitted.
    pub fn pending(&self) -> Vec<(String, usize)> {
        self.tabs
            .iter()
            .filter(|tab| !tab.edits.is_empty())
            .map(|tab| (tab.title.clone(), tab.edits.count()))
            .collect()
    }

    pub fn discard_all(&mut self) {
        for tab in &mut self.tabs {
            tab.edits.clear();
            tab.editing = None;
        }
    }

    /// Hides the data when another file tab was activated meanwhile.
    pub fn follow_editor(&mut self, active_buffer: Option<u64>) {
        if self.active.is_some() && self.shown_over.is_some_and(|shown| shown != active_buffer) {
            self.active = None;
        }
    }

    #[cfg(test)]
    pub fn active_tab(&self) -> Option<&DataTab> {
        self.active.and_then(|index| self.tabs.get(index))
    }

    #[cfg(test)]
    pub fn active_tab_mut(&mut self) -> Option<&mut DataTab> {
        self.active.and_then(|index| self.tabs.get_mut(index))
    }

    fn by_id(&mut self, id: u64) -> Option<&mut DataTab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }
}

impl DatabaseState {
    /// Opens the data of a table, showing only the rows of `filter`.
    pub(crate) fn open_data_filtered(
        &mut self,
        id: &str,
        schema: &str,
        table: &str,
        filter: Option<String>,
        active_buffer: Option<u64>,
    ) {
        let Some(source) = self.source(id).cloned() else {
            return;
        };
        let (index, new) = self.tabs.open(&source, schema, table, active_buffer);
        let tab = &mut self.tabs.tabs[index];
        if let Some(filter) = filter {
            if !tab.edits.is_empty() {
                tab.notice = Some((
                    true,
                    "Submit or revert the pending changes before filtering".into(),
                ));
                return;
            }
            tab.filter = filter;
            tab.page = 0;
            tab.applied = tab.query();
            tab.count = None;
        } else if !new {
            return;
        }
        self.request_page(index);
    }

    /// Sends a command on the tab's own connection, opening it first.
    fn send_data(&mut self, index: usize, command: worker::Command) {
        let Some(tab) = self.tabs.tabs.get_mut(index) else {
            return;
        };
        if tab.worker.is_none() {
            let Some(source) = self.store.find(&tab.source_id).cloned() else {
                return;
            };
            tab.worker = Some(worker::Worker::console(
                source,
                self.root.clone(),
                self.secrets.clone(),
            ));
        }
        let sent = tab
            .worker
            .as_ref()
            .is_some_and(|worker| worker.send(command));
        if !sent {
            tab.worker = None;
            tab.loading = false;
            tab.counting = false;
            tab.submitting = false;
            tab.error = Some("The connection was closed; reload to connect again".into());
        }
    }

    pub(crate) fn request_page(&mut self, index: usize) {
        let Some(tab) = self.tabs.tabs.get_mut(index) else {
            return;
        };
        tab.loading = true;
        tab.error = None;
        let command = worker::Command::Page {
            query: tab.applied.clone(),
            page: tab.page,
            size: tab.page_size,
        };
        self.send_data(index, command);
    }

    fn request_count(&mut self, index: usize) {
        let Some(tab) = self.tabs.tabs.get_mut(index) else {
            return;
        };
        tab.counting = true;
        let command = worker::Command::Count(tab.applied.clone());
        self.send_data(index, command);
    }

    /// Reads the events of the data tabs' connections.
    pub(super) fn poll_data_tabs(&mut self) {
        let mut events = Vec::new();
        for tab in &self.tabs.tabs {
            if let Some(worker) = &tab.worker {
                while let Ok(event) = worker.events.try_recv() {
                    events.push((tab.id, event));
                }
            }
        }
        let mut reload = Vec::new();
        for (id, event) in events {
            let Some(tab) = self.tabs.by_id(id) else {
                continue;
            };
            match event {
                worker::Event::Connected(Err(error)) => {
                    tab.worker = None;
                    tab.loading = false;
                    tab.counting = false;
                    tab.submitting = false;
                    tab.error = Some(error);
                }
                worker::Event::Page(result) => {
                    tab.loading = false;
                    match result {
                        Ok(page) => {
                            tab.grid.sync(page.columns.len());
                            tab.data = Some(page);
                            tab.error = None;
                            tab.value_cell = None;
                        }
                        Err(error) => tab.error = Some(error),
                    }
                }
                worker::Event::Count(result) => {
                    tab.counting = false;
                    tab.count = Some(result);
                }
                worker::Event::Applied(result) => {
                    tab.submitting = false;
                    match result {
                        Ok(saved) => {
                            tab.edits.clear();
                            tab.notice = Some((false, format!("{saved} change(s) saved")));
                            let refresh_count = tab.count.is_some();
                            reload.push((id, refresh_count));
                        }
                        Err(ApplyFailure {
                            index,
                            message,
                            outcome,
                        }) => {
                            if let Some(row) = tab.submitted.get(index).copied() {
                                tab.edits.error = Some(RowError {
                                    row,
                                    message: message.clone(),
                                });
                            }
                            tab.notice = Some((true, format!("{message}\n{outcome}")));
                        }
                    }
                }
                _ => {}
            }
        }
        for (id, count) in reload {
            if let Some(index) = self.tabs.tabs.iter().position(|tab| tab.id == id) {
                self.request_page(index);
                if count {
                    self.request_count(index);
                }
            }
        }
    }

    /// The catalog entry of a tab's table, when the schema has been read.
    fn table_meta(&self, index: usize) -> Option<&Table> {
        let tab = self.tabs.tabs.get(index)?;
        self.catalogs
            .get(&tab.source_id)?
            .schemas
            .get(&tab.schema)?
            .table(&tab.table)
    }
}

/// Tab strip action for a data tab.
pub(crate) enum StripAction {
    Focus(usize),
    Close(usize),
}

/// The data tabs in the editor's tab strip, after the file tabs. A tab with
/// pending changes is marked like a modified file.
pub(crate) fn strip_tabs(app: &PhpIdeApp, ui: &mut egui::Ui) -> Vec<StripAction> {
    let theme = crate::design::current(ui.ctx());
    let palette = theme.palette;
    let mut actions = Vec::new();
    for (index, tab) in app.db.tabs.tabs.iter().enumerate() {
        let active = app.db.tabs.active == Some(index);
        let tint = tab.color.map_or(palette.accent, |color| {
            super::explorer::source_color(&theme, color)
        });
        let title = if tab.edits.is_empty() {
            Cow::Borrowed(tab.title.as_str())
        } else {
            Cow::Owned(format!("*{}", tab.title))
        };
        let icon = tab
            .nosql
            .as_ref()
            .map_or(IconId::Table, |nosql| nosql.target.icon());
        let shown = Tab::new(title.as_ref())
            .icon(icon, tint)
            .active(active)
            .show(ui);
        if active {
            shown.response.scroll_to_me(None);
        }
        if shown.close_clicked {
            actions.push(StripAction::Close(index));
        } else if shown.response.clicked() {
            actions.push(StripAction::Focus(index));
        }
    }
    actions
}

/// The page with its pending changes, as the grid's source.
struct EditSource<'a> {
    page: &'a GridPage,
    edits: &'a TableEdits,
}

impl GridSource for EditSource<'_> {
    fn row_count(&self) -> usize {
        self.page.rows.len() + self.edits.new_rows()
    }

    fn column_count(&self) -> usize {
        self.page.columns.len()
    }

    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.page.columns[column].as_str())
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        let Some(row) = self.edits.row_ref(self.page.rows.len(), row) else {
            return GridCell::null();
        };
        match self.edits.value(self.page, row, column) {
            Some(value) => super::sql_pane::value_cell(Some(value)),
            None => GridCell {
                text: Cow::Borrowed("DEFAULT"),
                kind: CellKind::Null,
            },
        }
    }

    fn cell_state(&self, row: usize, column: usize) -> CellState {
        let Some(row) = self.edits.row_ref(self.page.rows.len(), row) else {
            return CellState::Normal;
        };
        match (
            self.edits.is_changed(row, column),
            self.edits.has_error(row),
        ) {
            (true, true) => CellState::Error,
            (true, false) => CellState::Changed,
            _ => CellState::Normal,
        }
    }

    fn row_state(&self, row: usize) -> RowState {
        match self.edits.row_ref(self.page.rows.len(), row) {
            Some(RowRef::New(_)) => RowState::Inserted,
            Some(row) if self.edits.is_deleted(row) => RowState::Deleted,
            _ => RowState::Normal,
        }
    }
}

/// What the tab knows of its table, read before drawing.
struct TableInfo {
    kind: DriverKind,
    source_name: String,
    /// Key columns (page indexes), or why the data is read-only.
    key: Result<Vec<usize>, String>,
    /// Columns the server fills (identity, serial, generated): left out of
    /// cloned rows.
    generated: Vec<usize>,
    /// Column types by page index (empty until the schema is read).
    types: Vec<String>,
    /// Foreign keys of the table: (columns, referenced schema, table,
    /// referenced columns).
    foreign: Vec<(Vec<String>, String, String, Vec<String>)>,
    /// Foreign keys of other tables pointing here: (schema, table, their
    /// columns, our columns).
    referencing: Vec<(String, String, Vec<String>, Vec<String>)>,
}

fn table_info(app: &mut PhpIdeApp, index: usize) -> TableInfo {
    let tab = &app.db.tabs.tabs[index];
    let (source_id, schema) = (tab.source_id.clone(), tab.schema.clone());
    let source = app.db.source(&source_id).cloned();
    let kind = source.as_ref().map_or(DriverKind::Sqlite, |s| s.driver);
    let read_only = source.as_ref().is_some_and(|s| s.read_only);
    // The keys come from the explorer's catalog: read the schema if needed.
    let loaded = app
        .db
        .catalogs
        .get(&source_id)
        .is_some_and(|catalog| catalog.schemas.contains_key(&schema));
    let loading = app
        .db
        .catalogs
        .get(&source_id)
        .is_some_and(|catalog| catalog.loading.contains(&schema));
    if !loaded && !loading {
        app.db.load_schema(&source_id, &schema);
    }
    let tab = &app.db.tabs.tabs[index];
    let columns: Vec<String> = tab
        .data
        .as_ref()
        .map(|page| page.columns.clone())
        .unwrap_or_default();
    let position = |name: &String| columns.iter().position(|column| column == name);
    let meta = app.db.table_meta(index);
    let key = if read_only {
        Err("the data source is read-only".to_string())
    } else if tab.data.is_none() {
        Err("loading".to_string())
    } else if kind == DriverKind::ClickHouse {
        // No unique keys: a row is found by the values of its plain columns
        // (the driver changes nothing unless exactly one row matches, L-36).
        match meta {
            None if loaded => Err("the table is not in the catalog; refresh the schema".into()),
            None => Err("reading the table's columns…".to_string()),
            Some(table) if table.kind != phpide_db::introspect::TableKind::Table => {
                Err(format!("a {} is read-only here", table.kind.label()))
            }
            Some(table) => {
                let plain = |type_name: &str| {
                    let inner = type_name
                        .strip_prefix("Nullable(")
                        .or_else(|| type_name.strip_prefix("LowCardinality("))
                        .unwrap_or(type_name);
                    ![
                        "Array", "Map", "Tuple", "Nested", "JSON", "Object", "Float", "Variant",
                        "Dynamic",
                    ]
                    .iter()
                    .any(|prefix| inner.starts_with(prefix))
                };
                let key: Vec<usize> = table
                    .columns
                    .iter()
                    .filter(|column| column.generated.is_none() && plain(&column.type_name))
                    .filter_map(|column| position(&column.name))
                    .collect();
                if key.is_empty() {
                    Err("no column finds a row again".into())
                } else {
                    Ok(key)
                }
            }
        }
    } else if tab.data.is_none() {
        Err("loading".to_string())
    } else {
        match meta {
            None if loaded => Err("the table is not in the catalog; refresh the schema".into()),
            None => Err("reading the table's keys…".to_string()),
            Some(table) => table.row_key().and_then(|key| {
                key.iter()
                    .map(|name| {
                        position(name)
                            .ok_or_else(|| format!("the key column {name} is not in the result"))
                    })
                    .collect()
            }),
        }
    };
    let generated = meta
        .map(|table| {
            table
                .columns
                .iter()
                .filter(|column| column.auto_increment || column.generated.is_some())
                .filter_map(|column| position(&column.name))
                .collect()
        })
        .unwrap_or_default();
    let types = columns
        .iter()
        .map(|name| {
            meta.and_then(|table| table.column(name))
                .map(|column| column.type_name.clone())
                .unwrap_or_default()
        })
        .collect();
    let foreign = meta
        .map(|table| {
            table
                .foreign_keys
                .iter()
                .map(|key| {
                    (
                        key.columns.clone(),
                        key.referenced_schema
                            .clone()
                            .unwrap_or_else(|| schema.clone()),
                        key.referenced_table.clone(),
                        key.referenced_columns.clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let referencing = app
        .db
        .catalogs
        .get(&source_id)
        .and_then(|catalog| catalog.schemas.get(&schema))
        .map(|catalog| {
            catalog
                .referencing(&tab.table)
                .map(|(table, key)| {
                    (
                        schema.clone(),
                        table.name.clone(),
                        key.columns.clone(),
                        key.referenced_columns.clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    TableInfo {
        kind,
        source_name: source.map(|s| s.name).unwrap_or_default(),
        key,
        generated,
        types,
        foreign,
        referencing,
    }
}

/// What the drawing asks the controller to do.
enum Action {
    Reload,
    Page(u64),
    PageSize(u64),
    ApplyFilter,
    Count,
    Submit,
    Close,
    Open {
        schema: String,
        table: String,
        filter: String,
    },
    Export,
    Import,
}

fn grid_rows(tab: &DataTab) -> usize {
    tab.page_rows() + tab.edits.new_rows()
}

/// Rows in the selection (all of them for cells, rows or columns).
fn selected_rows(tab: &DataTab) -> Vec<RowRef> {
    let Some(selection) = tab.grid.selection() else {
        return Vec::new();
    };
    let rows = grid_rows(tab);
    let columns = tab.grid.visible_columns().len();
    if rows == 0 || columns == 0 {
        return Vec::new();
    }
    let (r0, r1, _, _) = selection.bounds(rows, columns);
    (r0..=r1)
        .filter_map(|row| tab.edits.row_ref(tab.page_rows(), row))
        .collect()
}

/// Selected cells as (row, source column).
fn selected_cells(tab: &DataTab) -> Vec<(RowRef, usize)> {
    let Some(selection) = tab.grid.selection() else {
        return Vec::new();
    };
    let visible = tab.grid.visible_columns();
    let rows = grid_rows(tab);
    if rows == 0 || visible.is_empty() {
        return Vec::new();
    }
    let (r0, r1, c0, c1) = selection.bounds(rows, visible.len());
    let mut cells = Vec::new();
    for row in r0..=r1 {
        let Some(row) = tab.edits.row_ref(tab.page_rows(), row) else {
            continue;
        };
        for column in &visible[c0..=c1] {
            cells.push((row, *column));
        }
    }
    cells
}

/// The cursor cell as (row, source column).
fn cursor_cell(tab: &DataTab) -> Option<(RowRef, usize)> {
    let selection = tab.grid.selection()?;
    let visible = tab.grid.visible_columns();
    let row = tab.edits.row_ref(tab.page_rows(), selection.cursor.row)?;
    Some((row, *visible.get(selection.cursor.column)?))
}

/// Selects `row`'s cell in display column `display` and scrolls to it.
fn select_cell(tab: &mut DataTab, row: RowRef, display: usize) {
    let grid_row = tab.edits.grid_row(tab.page_rows(), row);
    let pos = GridPos {
        row: grid_row,
        column: display,
    };
    tab.grid.select(Some(crate::design::components::Selection {
        anchor: pos,
        cursor: pos,
        kind: SelectionKind::Cells,
    }));
    let top = tab.grid.top_row();
    if (grid_row as f64) < top || (grid_row as f64) > top + 10.0 {
        tab.grid.scroll_to_top_row((grid_row as f64 - 3.0).max(0.0));
    }
}

/// The word before the caret of a text field, and where it starts (chars).
fn word_before(text: &str, caret: usize) -> (usize, String) {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let mut start = caret;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    (start, chars[start..caret].iter().collect())
}

/// A WHERE or ORDER BY field: completes column names and keywords; true
/// when Enter applied it.
#[allow(clippy::too_many_arguments)]
fn query_field(
    ui: &mut egui::Ui,
    salt: (&str, u64),
    label: &str,
    hint: &str,
    width: f32,
    text: &mut String,
    completion: &mut Option<Completion>,
    words: &[String],
    field_id: &mut Option<egui::Id>,
) -> bool {
    use egui::text::{CCursor, CCursorRange};
    let ctx = ui.ctx().clone();
    let accept = |text: &mut String, id: egui::Id, word: &str| {
        let Some(mut state) = egui::text_edit::TextEditState::load(&ctx, id) else {
            return;
        };
        let caret = state
            .cursor
            .char_range()
            .map_or(text.chars().count(), |range| range.primary.index.into());
        let (start, _) = word_before(text, caret);
        let mut chars: Vec<char> = text.chars().collect();
        chars.splice(start..caret.min(chars.len()), word.chars());
        *text = chars.into_iter().collect();
        let at = start + word.chars().count();
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(at))));
        state.store(&ctx, id);
        ctx.memory_mut(|memory| memory.request_focus(id));
    };
    // Keys for an open completion, before the field sees them.
    let mut applied = false;
    if let (Some(open), Some(id)) = (completion.as_mut(), *field_id) {
        if ui.memory(|memory| memory.has_focus(id)) && !open.items.is_empty() {
            let pressed = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
            if pressed(egui::Key::ArrowDown) {
                open.selected = (open.selected + 1) % open.items.len();
            }
            if pressed(egui::Key::ArrowUp) {
                open.selected = (open.selected + open.items.len() - 1) % open.items.len();
            }
            if pressed(egui::Key::Escape) {
                *completion = None;
            } else if pressed(egui::Key::Tab) || pressed(egui::Key::Enter) {
                let word = open.items[open.selected].clone();
                accept(text, id, &word);
                *completion = None;
            }
        }
    }
    ui.label(
        egui::RichText::new(label)
            .size(typography::SMALL)
            .color(crate::design::current(ui.ctx()).palette.text_secondary),
    );
    let response = TextInput::new(text)
        .hint(hint)
        .width(width)
        .id_salt(salt)
        .label(if label == "WHERE" {
            "WHERE condition"
        } else {
            "ORDER BY columns"
        })
        .show(ui);
    *field_id = Some(response.id);
    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        applied = true;
    }
    if response.has_focus() {
        let caret = egui::text_edit::TextEditState::load(ui.ctx(), response.id)
            .and_then(|state| state.cursor.char_range())
            .map_or(text.chars().count(), |range| range.primary.index.into());
        let (_, word) = word_before(text, caret);
        let items: Vec<String> = if word.is_empty() {
            Vec::new()
        } else {
            let lower = word.to_lowercase();
            words
                .iter()
                .filter(|candidate| {
                    candidate.to_lowercase().starts_with(&lower) && **candidate != word
                })
                .take(8)
                .cloned()
                .collect()
        };
        if items.is_empty() {
            *completion = None;
        } else {
            let selected = completion
                .as_ref()
                .filter(|open| open.items == items)
                .map_or(0, |open| open.selected.min(items.len() - 1));
            *completion = Some(Completion { items, selected });
            // While the list is open, Tab, the arrows and Esc are its keys:
            // the field keeps the focus.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
    } else if !applied {
        *completion = None;
    }
    // The popup under the field.
    if let Some(open) = completion.clone() {
        let mut chosen = None;
        egui::Area::new(response.id.with("completion"))
            .order(egui::Order::Foreground)
            .fixed_pos(response.rect.left_bottom() + egui::vec2(0.0, 2.0))
            .show(ui.ctx(), |ui| {
                crate::design::components::menu_frame(ui).show(ui, |ui| {
                    ui.set_min_width(response.rect.width().min(260.0));
                    for (i, item) in open.items.iter().enumerate() {
                        let row = crate::design::components::menu_radio_item(
                            ui,
                            item,
                            i == open.selected,
                            true,
                        );
                        if row.clicked() {
                            chosen = Some(item.clone());
                        }
                    }
                });
            });
        if let Some(word) = chosen {
            accept(text, response.id, &word);
            *completion = None;
            response.request_focus();
        }
    }
    applied
}

/// Words the filter fields complete: the columns (quoted when they need
/// it) and the usual keywords.
fn completion_words(kind: DriverKind, columns: &[String], order: bool) -> Vec<String> {
    let mut words: Vec<String> = columns
        .iter()
        .map(|column| {
            let plain = column
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                && !column.starts_with(|c: char| c.is_ascii_digit());
            if plain {
                column.clone()
            } else {
                quote_ident(kind, column)
            }
        })
        .collect();
    let keywords: &[&str] = if order {
        &["ASC", "DESC", "NULLS FIRST", "NULLS LAST"]
    } else {
        &[
            "AND",
            "OR",
            "NOT",
            "IS NULL",
            "IS NOT NULL",
            "LIKE",
            "IN",
            "BETWEEN",
        ]
    };
    words.extend(keywords.iter().map(|k| k.to_string()));
    words
}

/// Bytes as hexadecimal, 16 per line.
fn hex_text(bytes: &[u8]) -> String {
    bytes
        .chunks(16)
        .map(|line| {
            line.iter()
                .map(|byte| format!("{byte:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Hexadecimal typed in the value panel (spaces, line breaks and a `0x`
/// prefix allowed).
fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let digits: String = text
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if !digits.len().is_multiple_of(2) {
        return Err("an odd number of hexadecimal digits".into());
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&digits[i..i + 2], 16)
                .map_err(|_| format!("not hexadecimal: {}", &digits[i..i + 2]))
        })
        .collect()
}

/// The kind of image in `bytes`, by its signature.
fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("PNG")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("JPEG")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("GIF")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("WebP")
    } else {
        None
    }
}

/// Values larger than this are shown, not edited, in the value panel.
const PANEL_EDIT_LIMIT: usize = 256 * 1024;

/// The value panel (17.3) for the cursor cell.
fn value_panel(ui: &mut egui::Ui, tab: &mut DataTab, info: &TableInfo, editable: bool) {
    let p = crate::design::current(ui.ctx()).palette;
    let Some(page) = tab.data.as_ref() else {
        return;
    };
    let Some((row, column)) = cursor_cell(tab) else {
        EmptyState::new(IconId::Table, "No cell")
            .description("Select a cell to see its whole value.")
            .show(ui);
        return;
    };
    let value = tab.edits.value(page, row, column).cloned();
    if tab.value_cell != Some((row, column)) {
        tab.value_cell = Some((row, column));
        tab.value_hex = matches!(value, Some(Value::Bytes(_)));
        tab.value_text = match &value {
            Some(Value::Bytes(bytes)) => hex_text(&bytes[..bytes.len().min(PANEL_EDIT_LIMIT)]),
            Some(Value::Null) | None => String::new(),
            Some(value) => value.display(),
        };
        tab.image = None;
    }
    let name = page.columns.get(column).cloned().unwrap_or_default();
    let ty = info.types.get(column).cloned().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(&name).strong());
        if !ty.is_empty() {
            ui.label(
                egui::RichText::new(&ty)
                    .size(typography::SMALL)
                    .color(p.text_muted),
            );
        }
        let state = match &value {
            None => "DEFAULT",
            Some(Value::Null) => "NULL",
            _ => "",
        };
        if !state.is_empty() {
            ui.label(
                egui::RichText::new(state)
                    .size(typography::SMALL)
                    .color(p.text_muted),
            );
        }
    });
    ui.add_space(space::S2);
    let mut apply: Option<Value> = None;
    let too_large = match &value {
        Some(Value::Bytes(bytes)) => bytes.len() > PANEL_EDIT_LIMIT,
        Some(other) => other.display().len() > PANEL_EDIT_LIMIT,
        None => false,
    };
    let can_edit = editable && !too_large;
    if let Some(Value::Bytes(bytes)) = &value {
        let kind = image_kind(bytes);
        ui.label(
            egui::RichText::new(match kind {
                Some(kind) => format!("{kind} image, {} bytes", bytes.len()),
                None => format!("{} bytes", bytes.len()),
            })
            .size(typography::SMALL)
            .color(p.text_secondary),
        );
        if kind.is_some() {
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                bytes.hash(&mut hasher);
                hasher.finish()
            };
            if tab.image.as_ref().map(|(h, _)| *h) != Some(hash) {
                let texture = image::load_from_memory(bytes).ok().map(|image| {
                    // `thumbnail` would also enlarge a small image.
                    let image = if image.width().max(image.height()) > 1024 {
                        image.thumbnail(1024, 1024)
                    } else {
                        image
                    }
                    .to_rgba8();
                    let size = [image.width() as usize, image.height() as usize];
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    // Small images are enlarged below: their pixels stay sharp.
                    let options = if size[0].max(size[1]) < SMALL_IMAGE as usize {
                        egui::TextureOptions::NEAREST
                    } else {
                        egui::TextureOptions::LINEAR
                    };
                    ui.ctx()
                        .load_texture(format!("db-value-{hash}"), color, options)
                });
                tab.image = Some((hash, texture));
            }
            match tab.image.as_ref().and_then(|(_, texture)| texture.as_ref()) {
                Some(texture) => {
                    let size = texture.size_vec2();
                    // Icons and thumbnails are enlarged (whole multiples) to
                    // be seen; large images shrink to the panel.
                    let largest = size.x.max(size.y).max(1.0);
                    let enlarge = (SMALL_IMAGE / largest).floor().max(1.0);
                    let scale = (ui.available_width() / size.x).min(enlarge);
                    ui.add(
                        egui::Image::new((texture.id(), size * scale))
                            .fit_to_exact_size(size * scale),
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new("The image could not be decoded for a preview.")
                            .size(typography::SMALL)
                            .color(p.text_muted),
                    );
                }
            }
            ui.add_space(space::S2);
        }
        if too_large {
            ui.label(
                egui::RichText::new(format!(
                    "Showing the first {} KiB; larger values are not edited here.",
                    PANEL_EDIT_LIMIT / 1024
                ))
                .size(typography::SMALL)
                .color(p.text_muted),
            );
        }
    } else if let Some(Value::Date(_) | Value::Time(_) | Value::Timestamp(_)) = &value {
        ui.label(
            egui::RichText::new("As the server writes it; the server converts what you type.")
                .size(typography::SMALL)
                .color(p.text_muted),
        );
    }
    // JSON: checked, and formatted on request.
    let looks_json = ty.to_lowercase().contains("json")
        || matches!(value, Some(Value::Json(_)))
        || (!tab.value_hex && {
            let trimmed = tab.value_text.trim_start();
            trimmed.starts_with('{') || trimmed.starts_with('[')
        });
    let mut parsed_json = None;
    if looks_json && !tab.value_hex && !tab.value_text.trim().is_empty() {
        match serde_json::from_str::<serde_json::Value>(&tab.value_text) {
            Ok(json) => {
                parsed_json = Some(json);
                ui.label(
                    egui::RichText::new("Valid JSON")
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
            }
            Err(error) => {
                ui.label(
                    egui::RichText::new(format!("Invalid JSON: {error}"))
                        .size(typography::SMALL)
                        .color(p.error),
                );
            }
        }
    }
    let available = (ui.available_height() - 40.0).max(60.0);
    egui::ScrollArea::vertical()
        .id_salt(("db-value-scroll", tab.id))
        .max_height(available)
        .show(ui, |ui| {
            ui.add_sized(
                [ui.available_width(), available],
                egui::TextEdit::multiline(&mut tab.value_text)
                    .id_salt(("db-value-text", tab.id))
                    .code_editor()
                    .interactive(can_edit),
            );
        });
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        let original = match &value {
            Some(Value::Bytes(bytes)) => hex_text(bytes),
            Some(Value::Null) | None => String::new(),
            Some(value) => value.display(),
        };
        if Button::primary("Apply")
            .enabled(can_edit && tab.value_text != original)
            .show(ui)
            .clicked()
        {
            if tab.value_hex {
                match parse_hex(&tab.value_text) {
                    Ok(bytes) => apply = Some(Value::Bytes(bytes)),
                    Err(error) => {
                        tab.notice = Some((true, format!("Not applied: {error}")));
                    }
                }
            } else {
                apply = Some(Value::Text(tab.value_text.clone()));
            }
        }
        if Button::new("Format JSON")
            .enabled(can_edit && parsed_json.is_some())
            .show(ui)
            .clicked()
        {
            if let Some(json) = &parsed_json {
                tab.value_text = serde_json::to_string_pretty(json).unwrap_or_default();
            }
        }
        if Button::new("Set NULL")
            .enabled(editable && !matches!(value, Some(Value::Null)))
            .show(ui)
            .clicked()
        {
            apply = Some(Value::Null);
        }
    });
    if let Some(new) = apply {
        if let Some(page) = tab.data.as_ref() {
            tab.edits.set(page, row, column, new);
        }
        tab.value_cell = None;
    }
}

/// The SQL the pending changes become.
fn preview_text(tab: &DataTab, info: &TableInfo) -> String {
    let (Some(page), Ok(key)) = (tab.data.as_ref(), info.key.as_ref()) else {
        return String::new();
    };
    let (ops, _) = tab.edits.ops(page, Some(&tab.schema), &tab.table, key);
    phpide_db::edit::preview_ops(&ops, info.kind)
}

/// The selection in a format (Copy As).
fn copy_as(tab: &DataTab, info: &TableInfo, format: Format) -> Result<String, String> {
    let page = tab.data.as_ref().ok_or("no data")?;
    let selection = tab.grid.selection().ok_or("nothing is selected")?;
    let visible = tab.grid.visible_columns();
    let rows = grid_rows(tab);
    if rows == 0 || visible.is_empty() {
        return Err("nothing to copy".into());
    }
    let (r0, r1, c0, c1) = selection.bounds(rows, visible.len());
    let mut columns: Vec<usize> = (c0..=c1).map(|display| visible[display]).collect();
    let key: Vec<usize> = info.key.clone().unwrap_or_default();
    if format == Format::SqlUpdate {
        if key.is_empty() {
            return Err("UPDATE statements need the table's key".into());
        }
        for column in key.iter().rev() {
            if !columns.contains(column) {
                columns.insert(0, *column);
            }
        }
    }
    let names: Vec<String> = columns
        .iter()
        .map(|column| page.columns[*column].clone())
        .collect();
    let values: Vec<Vec<Value>> = (r0..=r1)
        .filter_map(|row| tab.edits.row_ref(page.rows.len(), row))
        .map(|row| {
            columns
                .iter()
                .map(|column| {
                    tab.edits
                        .value(page, row, *column)
                        .cloned()
                        .unwrap_or(Value::Null)
                })
                .collect()
        })
        .collect();
    let options = TextOptions {
        null_text: if matches!(format, Format::Markdown | Format::Html) {
            "NULL".into()
        } else {
            String::new()
        },
        ..TextOptions::default()
    };
    let target = SqlTarget {
        kind: info.kind,
        schema: Some(tab.schema.clone()),
        table: tab.table.clone(),
        key: key
            .iter()
            .map(|column| page.columns[*column].clone())
            .collect(),
    };
    formats::to_text(format, options, Some(target), &names, &values).map_err(|e| e.to_string())
}

/// The selected rows and columns as shown (pending changes included); `None`
/// for one cell or none.
fn selection_rows(tab: &DataTab) -> Option<super::transfer::Rows> {
    let page = tab.data.as_ref()?;
    let selection = tab.grid.selection()?;
    let visible = tab.grid.visible_columns();
    let rows = grid_rows(tab);
    if rows == 0 || visible.is_empty() {
        return None;
    }
    let (r0, r1, c0, c1) = selection.bounds(rows, visible.len());
    if r0 == r1 && c0 == c1 {
        return None;
    }
    let columns: Vec<usize> = (c0..=c1).map(|display| visible[display]).collect();
    let names = columns
        .iter()
        .map(|column| page.columns[*column].clone())
        .collect();
    let values = (r0..=r1)
        .filter_map(|row| tab.edits.row_ref(page.rows.len(), row))
        .map(|row| {
            columns
                .iter()
                .map(|column| {
                    tab.edits
                        .value(page, row, *column)
                        .cloned()
                        .unwrap_or(Value::Null)
                })
                .collect()
        })
        .collect();
    Some((names, values))
}

/// A filter that finds the rows `columns` point at, with the values of
/// `ours` in `row`; `None` when one of them is NULL.
fn reference_filter(
    tab: &DataTab,
    kind: DriverKind,
    row: RowRef,
    ours: &[String],
    theirs: &[String],
) -> Option<String> {
    let page = tab.data.as_ref()?;
    let mut conditions = Vec::new();
    for (our, their) in ours.iter().zip(theirs) {
        let column = page.columns.iter().position(|name| name == our)?;
        let value = tab.edits.value(page, row, column)?;
        if value.is_null() {
            return None;
        }
        conditions.push(format!(
            "{} = {}",
            quote_ident(kind, their),
            sql_literal(kind, value)
        ));
    }
    Some(conditions.join(" AND "))
}

/// The active data tab, in place of the editor.
pub(crate) fn show_data_tab(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(index) = app.db.tabs.active else {
        return;
    };
    if index >= app.db.tabs.tabs.len() {
        app.db.tabs.active = None;
        return;
    }
    if app.db.tabs.tabs[index].nosql.is_some() {
        super::nosql_tabs::show(app, ui, index);
        return;
    }
    let info = table_info(app, index);
    let active_buffer = app.ws.active_buffer().map(|buffer| buffer.id);
    let mut actions = Vec::new();
    {
        let tab = &mut app.db.tabs.tabs[index];
        draw_tab(ui, tab, &info, &mut actions);
    }
    run_actions(app, index, &info, actions, active_buffer);
}

fn run_actions(
    app: &mut PhpIdeApp,
    index: usize,
    info: &TableInfo,
    actions: Vec<Action>,
    active_buffer: Option<u64>,
) {
    for action in actions {
        let Some(tab) = app.db.tabs.tabs.get_mut(index) else {
            return;
        };
        let changes_rows = matches!(
            action,
            Action::Reload | Action::Page(_) | Action::PageSize(_) | Action::ApplyFilter
        );
        if changes_rows && !tab.edits.is_empty() {
            tab.notice = Some((
                true,
                "Submit or revert the pending changes first".to_string(),
            ));
            continue;
        }
        match action {
            Action::Reload => {
                let count = tab.count.is_some();
                app.db.request_page(index);
                if count {
                    app.db.request_count(index);
                }
            }
            Action::Page(page) => {
                tab.page = page;
                app.db.request_page(index);
            }
            Action::PageSize(size) => {
                tab.page_size = size;
                tab.page = 0;
                app.db.request_page(index);
            }
            Action::ApplyFilter => {
                tab.applied = tab.query();
                tab.page = 0;
                tab.count = None;
                tab.notice = None;
                app.db.request_page(index);
            }
            Action::Count => app.db.request_count(index),
            Action::Submit => {
                let (Some(page), Ok(key)) = (tab.data.as_ref(), info.key.as_ref()) else {
                    continue;
                };
                let (ops, rows) = tab.edits.ops(page, Some(&tab.schema), &tab.table, key);
                if ops.is_empty() || tab.submitting {
                    continue;
                }
                tab.submitted = rows;
                tab.submitting = true;
                tab.notice = None;
                tab.edits.error = None;
                app.db.send_data(index, worker::Command::Apply(ops));
            }
            Action::Close => {
                app.db.tabs.close(index);
                return;
            }
            Action::Open {
                schema,
                table,
                filter,
            } => {
                let source = tab.source_id.clone();
                app.db
                    .open_data_filtered(&source, &schema, &table, Some(filter), active_buffer);
                return;
            }
            Action::Export => {
                let source_id = tab.source_id.clone();
                let sql = match tab.applied.select_sql(info.kind) {
                    Ok(sql) => sql,
                    Err(error) => {
                        tab.notice = Some((true, error.message));
                        continue;
                    }
                };
                let page = tab
                    .data
                    .as_ref()
                    .map(|page| (page.columns.clone(), page.rows.clone()));
                let key = match (&info.key, tab.data.as_ref()) {
                    (Ok(key), Some(page)) => key
                        .iter()
                        .filter_map(|column| page.columns.get(*column).cloned())
                        .collect(),
                    _ => Vec::new(),
                };
                let selection = selection_rows(tab);
                let (schema, table) = (tab.schema.clone(), tab.table.clone());
                let Some(source) = app.db.source(&source_id).cloned() else {
                    continue;
                };
                let dialog = super::transfer::ExportDialog::table(
                    source, &schema, &table, sql, key, page, selection,
                );
                app.db.open_export_dialog(dialog);
            }
            Action::Import => {
                let (source, schema, table) =
                    (tab.source_id.clone(), tab.schema.clone(), tab.table.clone());
                app.db.open_import(&source, &schema, Some(&table));
            }
        }
    }
}

fn draw_tab(ui: &mut egui::Ui, tab: &mut DataTab, info: &TableInfo, actions: &mut Vec<Action>) {
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let editable = info.key.is_ok() && !tab.submitting;
    let busy = tab.loading || tab.submitting;

    // Toolbar: it wraps, so no button falls off a narrow window (the margin
    // keeps every line indented alike).
    ui.add_space(space::S2);
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: space::S3 as i8,
            right: space::S3 as i8,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if IconButton::new(IconId::Refresh, "Reload Page")
                    .shortcut("F5")
                    .enabled(!busy)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Reload);
                }
                let rows = tab.page_rows() as u64;
                if IconButton::new(IconId::ChevronLeft, "Previous Page")
                    .enabled(tab.page > 0 && !busy)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Page(tab.page - 1));
                }
                let first = tab.page * tab.page_size;
                let mut label = if rows == 0 {
                    "No rows".to_string()
                } else {
                    format!("Rows {}–{}", first + 1, first + rows)
                };
                match &tab.count {
                    Some(Ok(total)) => label.push_str(&format!(" of {total}")),
                    Some(Err(_)) => label.push_str(" of ?"),
                    None => {}
                }
                ui.label(
                    egui::RichText::new(label)
                        .size(typography::SMALL)
                        .color(p.text_secondary),
                );
                if IconButton::new(IconId::ChevronRight, "Next Page")
                    .enabled(rows == tab.page_size && !busy)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Page(tab.page + 1));
                }
                let mut size = PAGE_SIZES
                    .iter()
                    .position(|size| *size == tab.page_size)
                    .unwrap_or(1);
                if Select::new(("db-page-size", tab.id), &mut size, &PAGE_LABELS)
                    .width(110.0)
                    .enabled(!busy)
                    .show(ui)
                    .changed()
                {
                    actions.push(Action::PageSize(PAGE_SIZES[size]));
                }
                if Button::new("Count Rows")
                    .enabled(!tab.counting)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Count);
                }
                if tab.counting || busy {
                    let _ = Spinner::show(ui, 14.0);
                }
                ui.separator();
                let has_rows = tab.data.is_some();
                if IconButton::new(IconId::Plus, "Add Row")
                    .shortcut("Alt+Insert")
                    .enabled(editable && has_rows)
                    .show(ui)
                    .clicked()
                {
                    add_row(tab, info);
                }
                let selected = !selected_rows(tab).is_empty();
                if IconButton::new(IconId::Minus, "Delete Rows")
                    .shortcut("Delete")
                    .enabled(editable && selected)
                    .show(ui)
                    .clicked()
                {
                    let rows = selected_rows(tab);
                    tab.edits.delete_rows(&rows);
                }
                if IconButton::new(IconId::Undo, "Revert Selected")
                    .shortcut("Ctrl+Alt+Z")
                    .enabled(!tab.edits.is_empty() && selected)
                    .show(ui)
                    .clicked()
                {
                    let rows = selected_rows(tab);
                    tab.edits.revert_rows(&rows);
                }
                if IconButton::new(IconId::Eye, "Preview Pending Changes")
                    .selected(tab.preview_open)
                    .show(ui)
                    .clicked()
                {
                    tab.preview_open = !tab.preview_open;
                }
                if IconButton::new(IconId::Code, "Value Panel")
                    .shortcut("Shift+Enter")
                    .selected(tab.value_open)
                    .show(ui)
                    .clicked()
                {
                    tab.value_open = !tab.value_open;
                    tab.value_cell = None;
                }
                let pending = tab.edits.count();
                let submit = if pending == 0 {
                    "Submit".to_string()
                } else {
                    format!("Submit ({pending})")
                };
                if Button::primary(submit)
                    .enabled(editable && pending > 0)
                    .show(ui)
                    .on_hover_text("Ctrl+Enter")
                    .clicked()
                {
                    actions.push(Action::Submit);
                }
                if Button::new("Revert All")
                    .kind(ButtonKind::Secondary)
                    .enabled(pending > 0 && !tab.submitting)
                    .show(ui)
                    .clicked()
                {
                    tab.edits.clear();
                    tab.editing = None;
                }
                ui.separator();
                if IconButton::new(IconId::Export, "Export Data…")
                    .enabled(tab.data.is_some())
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Export);
                }
                if IconButton::new(IconId::Import, "Import Data…")
                    .enabled(info.kind != DriverKind::Fake)
                    .show(ui)
                    .clicked()
                {
                    actions.push(Action::Import);
                }
                ui.add_space(space::S4);
                ui.label(
                    egui::RichText::new(format!(
                        "{} · {}.{}",
                        info.source_name, tab.schema, tab.table
                    ))
                    .size(typography::SMALL)
                    .color(p.text_muted),
                );
                if let Err(reason) = &info.key {
                    if reason != "loading" {
                        ui.label(
                            egui::RichText::new(format!("Read-only: {reason}"))
                                .size(typography::SMALL)
                                .color(p.text_muted),
                        );
                    }
                }
            })
        });

    // WHERE and ORDER BY.
    let columns: Vec<String> = tab
        .data
        .as_ref()
        .map(|page| page.columns.clone())
        .unwrap_or_default();
    ui.add_space(space::S1);
    ui.horizontal(|ui| {
        ui.add_space(space::S4);
        // Labels and gaps take about 200 points; the condition gets more.
        let room = (ui.available_width() - 200.0).max(240.0);
        let (where_width, order_width) = (room * 0.6, room * 0.4);
        let words = completion_words(info.kind, &columns, false);
        let [where_completion, order_completion] = &mut tab.completion;
        let mut ids = ui
            .memory(|memory| {
                memory
                    .data
                    .get_temp::<[Option<egui::Id>; 2]>(egui::Id::new(("db-fields", tab.id)))
            })
            .unwrap_or_default();
        let applied_where = query_field(
            ui,
            ("db-where", tab.id),
            "WHERE",
            "e.g. status = 'paid'",
            where_width,
            &mut tab.filter,
            where_completion,
            &words,
            &mut ids[0],
        );
        let words = completion_words(info.kind, &columns, true);
        let applied_order = query_field(
            ui,
            ("db-order", tab.id),
            "ORDER BY",
            "e.g. created_at DESC",
            order_width,
            &mut tab.order,
            order_completion,
            &words,
            &mut ids[1],
        );
        ui.memory_mut(|memory| {
            memory
                .data
                .insert_temp(egui::Id::new(("db-fields", tab.id)), ids)
        });
        if applied_where || applied_order {
            if !applied_order {
                // A sort chosen in the header menu is part of the ORDER BY
                // text; a typed order replaces it.
            }
            tab.sort = None;
            actions.push(Action::ApplyFilter);
        }
    });
    ui.add_space(space::S2);

    // Messages.
    let message = tab
        .error
        .clone()
        .map(|error| (true, error))
        .or_else(|| tab.notice.clone());
    if let Some((error, text)) = message {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S4);
            ui.label(egui::RichText::new(text).color(if error {
                p.error
            } else {
                p.text_secondary
            }));
            if tab.notice.is_some() && IconButton::new(IconId::Close, "Dismiss").show(ui).clicked()
            {
                tab.notice = None;
            }
        });
        ui.add_space(space::S1);
    }

    // Pending SQL below, the value on the right.
    if tab.preview_open {
        let text = preview_text(tab, info);
        egui::Panel::bottom(egui::Id::new(("db-preview", tab.id)))
            .resizable(true)
            .default_size(140.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Pending changes ({})", tab.edits.count()))
                            .size(typography::SMALL)
                            .color(p.text_secondary),
                    );
                    if IconButton::new(IconId::Copy, "Copy SQL")
                        .enabled(!text.is_empty())
                        .show(ui)
                        .clicked()
                    {
                        ui.ctx().copy_text(text.clone());
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt(("db-preview-scroll", tab.id))
                    .show(ui, |ui| {
                        let mut shown = if text.is_empty() {
                            "-- No pending changes".to_string()
                        } else {
                            text
                        };
                        ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .code_editor()
                                .interactive(false)
                                .desired_width(f32::INFINITY),
                        );
                    });
            });
    }
    if tab.value_open {
        egui::Panel::right(egui::Id::new(("db-value", tab.id)))
            .resizable(true)
            .default_size(320.0)
            .show(ui, |ui| {
                ui.add_space(space::S2);
                value_panel(ui, tab, info, editable);
            });
    }

    // The grid.
    let loading = tab.loading;
    let Some(page) = tab.data.as_ref() else {
        if loading {
            ui.centered_and_justified(|ui| {
                let _ = Spinner::show(ui, 20.0);
            });
        } else {
            EmptyState::new(IconId::Table, "No data")
                .description("Reload the page to read the table again.")
                .show(ui);
        }
        return;
    };
    let menu = grid_menu(tab, info, editable);
    let sorted = tab.sort.as_ref().and_then(|(name, asc)| {
        let expected = format!(
            "{} {}",
            quote_ident(info.kind, name),
            if *asc { "ASC" } else { "DESC" }
        );
        (tab.applied.order.as_deref() == Some(expected.as_str()))
            .then(|| page.columns.iter().position(|column| column == name))
            .flatten()
            .map(|column| (column, *asc))
    });
    let source = EditSource {
        page,
        edits: &tab.edits,
    };
    let focus_grid = ui.memory(|memory| {
        memory
            .data
            .get_temp::<bool>(egui::Id::new(("db-focus-grid", tab.id)))
            .unwrap_or(false)
    });
    let response = DataGrid::new(("db-data", tab.id), &mut tab.grid, &source)
        .label(format!("Data of {}", tab.table))
        .sorted(sorted)
        .menu(menu)
        .show(ui);
    if focus_grid {
        response.response.request_focus();
        ui.memory_mut(|memory| {
            memory
                .data
                .insert_temp(egui::Id::new(("db-focus-grid", tab.id)), false)
        });
    }
    let geometry = response.geometry.clone();
    tab.geometry = Some(geometry.clone());
    let grid_focused = response.response.has_focus();
    ui.memory_mut(|memory| {
        memory
            .data
            .insert_temp(egui::Id::new("db-grid-focused"), grid_focused)
    });

    // Context-menu entries.
    if let Some(action) = response.menu_action {
        menu_action(tab, info, &action.id, action.column, actions, ui.ctx());
    }

    // Keyboard (grid focused, no cell being typed into).
    if tab.editing.is_none() {
        let pressed = |ui: &mut egui::Ui, modifiers: egui::Modifiers, key: egui::Key| {
            ui.input_mut(|i| i.consume_key(modifiers, key))
        };
        if pressed(ui, egui::Modifiers::COMMAND, egui::Key::Enter) && editable {
            actions.push(Action::Submit);
        }
        if grid_focused {
            if pressed(ui, egui::Modifiers::NONE, egui::Key::F5) {
                actions.push(Action::Reload);
            }
            if pressed(ui, egui::Modifiers::SHIFT, egui::Key::Enter) {
                tab.value_open = !tab.value_open;
                tab.value_cell = None;
            }
            if editable {
                if pressed(ui, egui::Modifiers::NONE, egui::Key::F2) {
                    start_edit(tab, info);
                }
                if pressed(ui, egui::Modifiers::NONE, egui::Key::Delete) {
                    let rows = selected_rows(tab);
                    tab.edits.delete_rows(&rows);
                }
                if pressed(ui, egui::Modifiers::ALT, egui::Key::Insert) {
                    add_row(tab, info);
                }
                if pressed(ui, egui::Modifiers::COMMAND, egui::Key::D) {
                    clone_rows(tab, info);
                }
                if pressed(
                    ui,
                    egui::Modifiers::COMMAND | egui::Modifiers::ALT,
                    egui::Key::N,
                ) {
                    set_null(tab);
                }
                let pasted = ui.input(|i| {
                    i.events.iter().find_map(|event| match event {
                        egui::Event::Paste(text) => Some(text.clone()),
                        _ => None,
                    })
                });
                if let Some(text) = pasted {
                    paste_rows(tab, &text);
                }
            }
            if pressed(
                ui,
                egui::Modifiers::COMMAND | egui::Modifiers::ALT,
                egui::Key::Z,
            ) {
                let rows = selected_rows(tab);
                tab.edits.revert_rows(&rows);
            }
        }
        if let Some(pos) = response.activated {
            if editable {
                let visible = tab.grid.visible_columns();
                if let (Some(row), Some(column)) = (
                    tab.edits.row_ref(tab.page_rows(), pos.row),
                    visible.get(pos.column).copied(),
                ) {
                    begin_edit(tab, row, column);
                }
            } else {
                tab.value_open = true;
                tab.value_cell = None;
            }
        }
    }

    // The cell being typed into, over the grid.
    let mut finish: Option<(bool, bool)> = None; // (commit, next column)
    let page_rows = tab.page_rows();
    let visible = tab.grid.visible_columns();
    if let Some(edit) = tab.editing.as_mut() {
        let grid_row = tab.edits.grid_row(page_rows, edit.row);
        let rect = visible
            .iter()
            .position(|column| *column == edit.column)
            .and_then(|display| geometry.cell_rect(grid_row, display))
            .filter(|rect| geometry.body.intersects(*rect));
        match rect {
            Some(rect) => {
                let id = egui::Id::new(("db-cell-edit", tab.id));
                let response = ui.put(
                    rect,
                    egui::TextEdit::singleline(&mut edit.text)
                        .id(id)
                        .font(egui::FontId::monospace(typography::BODY))
                        .margin(egui::vec2(space::S2, 2.0)),
                );
                if !edit.focused {
                    response.request_focus();
                    edit.focused = true;
                } else if response.lost_focus() {
                    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    let next = ui.input(|i| i.key_pressed(egui::Key::Tab));
                    finish = Some((!escape, next));
                }
            }
            // A row just added or selected off view: the grid scrolls to
            // it on the next frames.
            None if !edit.focused && edit.waited < 3 => {
                edit.waited += 1;
                ui.ctx().request_repaint();
            }
            None => finish = Some((true, false)),
        }
    }
    if let Some((commit, next)) = finish {
        if let Some(edit) = tab.editing.take() {
            if commit {
                if let Some(page) = tab.data.as_ref() {
                    tab.edits
                        .set(page, edit.row, edit.column, Value::Text(edit.text));
                }
            }
            let visible = tab.grid.visible_columns();
            if let Some(display) = visible.iter().position(|column| *column == edit.column) {
                let display = if next {
                    (display + 1).min(visible.len().saturating_sub(1))
                } else {
                    display
                };
                select_cell(tab, edit.row, display);
                if next && commit {
                    if let Some(column) = visible.get(display).copied() {
                        begin_edit(tab, edit.row, column);
                    }
                }
            }
            tab.value_cell = None;
            ui.memory_mut(|memory| {
                memory
                    .data
                    .insert_temp(egui::Id::new(("db-focus-grid", tab.id)), true)
            });
        }
    }

    // Closing with pending changes.
    if tab.confirm_close {
        let count = tab.edits.count();
        let shown =
            crate::design::components::Confirm::new(("db-discard", tab.id), "Pending Changes")
                .kind(crate::design::components::ConfirmKind::Warning)
                .message(format!(
                    "{} has {count} change(s) not submitted. Close it and discard them?",
                    tab.title
                ))
                .detail("Submit them first to keep them in the database.")
                .button("Cancel", ButtonKind::Secondary)
                .button("Discard and Close", ButtonKind::Danger)
                .show(ui.ctx());
        let choice = match shown.chosen {
            Some(index) => Some(index == 1),
            None => shown.dismissed.then_some(false),
        };
        match choice {
            Some(true) => {
                tab.confirm_close = false;
                tab.edits.clear();
                actions.push(Action::Close);
            }
            Some(false) => tab.confirm_close = false,
            None => {}
        }
    }
}

/// Starts typing into a cell (binary and long values open the value panel).
fn begin_edit(tab: &mut DataTab, row: RowRef, column: usize) {
    let Some(page) = tab.data.as_ref() else {
        return;
    };
    let value = tab.edits.value(page, row, column);
    let long = match value {
        Some(Value::Bytes(_)) => true,
        Some(value) => {
            let text = value.display();
            text.contains('\n') || text.len() > 200
        }
        None => false,
    };
    if long {
        tab.value_open = true;
        tab.value_cell = None;
        return;
    }
    let text = match value {
        Some(Value::Null) | None => String::new(),
        Some(value) => value.display(),
    };
    tab.editing = Some(InlineEdit {
        row,
        column,
        text,
        focused: false,
        waited: 0,
    });
}

fn start_edit(tab: &mut DataTab, _info: &TableInfo) {
    if let Some((row, column)) = cursor_cell(tab) {
        begin_edit(tab, row, column);
    }
}

fn add_row(tab: &mut DataTab, info: &TableInfo) {
    let Some(page) = tab.data.as_ref() else {
        return;
    };
    let row = tab.edits.add_row(page.columns.len());
    // The first column the server does not fill.
    let visible = tab.grid.visible_columns();
    let display = visible
        .iter()
        .position(|column| !info.generated.contains(column))
        .unwrap_or(0);
    select_cell(tab, row, display);
    if let Some(column) = visible.get(display).copied() {
        begin_edit(tab, row, column);
    }
}

fn clone_rows(tab: &mut DataTab, info: &TableInfo) {
    let rows = selected_rows(tab);
    let Some(page) = tab.data.as_ref() else {
        return;
    };
    // Generated values and the key (when it is generated) are left to the
    // server; a typed key would repeat the original's.
    let mut skip = info.generated.clone();
    if let Ok(key) = &info.key {
        skip.extend(key.iter().filter(|column| info.generated.contains(column)));
    }
    let copies = tab.edits.clone_rows(page, &rows, &skip);
    if let Some(first) = copies.first() {
        select_cell(tab, *first, 0);
    }
}

fn set_null(tab: &mut DataTab) {
    let cells = selected_cells(tab);
    if let Some(page) = tab.data.as_ref() {
        for (row, column) in cells {
            tab.edits.set(page, row, column, Value::Null);
        }
    }
    tab.value_cell = None;
}

fn paste_rows(tab: &mut DataTab, text: &str) {
    let Some(page) = tab.data.as_ref() else {
        return;
    };
    let rows = formats::parse_delimited(text);
    if rows.is_empty() {
        return;
    }
    let visible = tab.grid.visible_columns();
    let start = tab.grid.selection().map_or(0, |selection| {
        selection.cursor.column.min(visible.len().saturating_sub(1))
    });
    let columns: Vec<usize> = visible[start..].to_vec();
    let added = tab.edits.paste(page, &columns, rows);
    tab.notice = Some((false, format!("{} row(s) pasted as new rows", added.len())));
    if let Some(first) = added.first() {
        select_cell(tab, *first, start);
    }
}

/// The caller's entries of the grid's context menu.
fn grid_menu(tab: &DataTab, info: &TableInfo, editable: bool) -> Vec<GridMenu> {
    let rows = selected_rows(tab);
    let has_rows = !rows.is_empty();
    let only_new = has_rows && rows.iter().all(|row| matches!(row, RowRef::New(_)));
    let mut entries = vec![
        GridMenu::item("edit", "Edit Cell")
            .shortcut("F2")
            .enabled(editable && has_rows),
        GridMenu::item("null", "Set NULL")
            .shortcut("Ctrl+Alt+N")
            .enabled(editable && has_rows),
        GridMenu::item("default", "Set DEFAULT").enabled(editable && only_new),
        GridMenu::separator(),
        GridMenu::item("add", "Add Row")
            .icon(IconId::Plus)
            .shortcut("Alt+Insert")
            .enabled(editable),
        GridMenu::item("clone", "Clone Rows")
            .shortcut("Ctrl+D")
            .enabled(editable && has_rows),
        GridMenu::item("delete", "Delete Rows")
            .icon(IconId::Minus)
            .shortcut("Delete")
            .enabled(editable && has_rows),
        GridMenu::item("revert", "Revert Selected")
            .icon(IconId::Undo)
            .shortcut("Ctrl+Alt+Z")
            .enabled(has_rows && !tab.edits.is_empty()),
        GridMenu::separator(),
        GridMenu::submenu(
            "Copy As",
            Format::ALL
                .iter()
                .enumerate()
                .map(|(index, format)| {
                    GridMenu::item(format!("copy:{index}"), format.label())
                        .enabled(!format.needs_key() || info.key.is_ok())
                })
                .collect(),
        )
        .enabled(has_rows),
        GridMenu::item("value", "Value Panel").shortcut("Shift+Enter"),
    ];
    // Foreign keys from the cursor's column, and keys pointing at this row.
    if let Some((_, column)) = cursor_cell(tab) {
        let name = tab
            .data
            .as_ref()
            .and_then(|page| page.columns.get(column))
            .cloned()
            .unwrap_or_default();
        let outgoing: Vec<GridMenu> = info
            .foreign
            .iter()
            .enumerate()
            .filter(|(_, (columns, ..))| columns.contains(&name))
            .map(|(index, (_, _, table, _))| {
                GridMenu::item(
                    format!("fk:{index}"),
                    format!("Go to Referenced Row ({table})"),
                )
            })
            .collect();
        if !outgoing.is_empty() || !info.referencing.is_empty() {
            entries.push(GridMenu::separator());
        }
        entries.extend(outgoing);
        if !info.referencing.is_empty() {
            entries.push(GridMenu::submenu(
                "Rows Referencing This",
                info.referencing
                    .iter()
                    .enumerate()
                    .map(|(index, (_, table, columns, _))| {
                        GridMenu::item(
                            format!("ref:{index}"),
                            format!("{table} ({})", columns.join(", ")),
                        )
                    })
                    .collect(),
            ));
        }
    }
    entries.extend([
        GridMenu::item("sort-asc", "Sort Ascending").header(),
        GridMenu::item("sort-desc", "Sort Descending").header(),
        GridMenu::item("sort-clear", "Clear Sort")
            .header()
            .enabled(tab.sort.is_some()),
    ]);
    entries
}

fn menu_action(
    tab: &mut DataTab,
    info: &TableInfo,
    id: &str,
    column: Option<usize>,
    actions: &mut Vec<Action>,
    ctx: &egui::Context,
) {
    match id {
        "edit" => start_edit(tab, info),
        "null" => set_null(tab),
        "default" => {
            for (row, column) in selected_cells(tab) {
                tab.edits.set_default(row, column);
            }
        }
        "add" => add_row(tab, info),
        "clone" => clone_rows(tab, info),
        "delete" => {
            let rows = selected_rows(tab);
            tab.edits.delete_rows(&rows);
        }
        "revert" => {
            let rows = selected_rows(tab);
            tab.edits.revert_rows(&rows);
        }
        "value" => {
            tab.value_open = !tab.value_open;
            tab.value_cell = None;
        }
        "sort-asc" | "sort-desc" | "sort-clear" => {
            let name = column.and_then(|column| {
                tab.data
                    .as_ref()
                    .and_then(|page| page.columns.get(column))
                    .cloned()
            });
            match (id, name) {
                ("sort-clear", _) => {
                    tab.sort = None;
                    tab.order.clear();
                }
                (_, Some(name)) => {
                    let asc = id == "sort-asc";
                    tab.order = format!(
                        "{} {}",
                        quote_ident(info.kind, &name),
                        if asc { "ASC" } else { "DESC" }
                    );
                    tab.sort = Some((name, asc));
                }
                _ => return,
            }
            actions.push(Action::ApplyFilter);
        }
        _ => {
            if let Some(index) = id
                .strip_prefix("copy:")
                .and_then(|i| i.parse::<usize>().ok())
            {
                let format = Format::ALL[index];
                match copy_as(tab, info, format) {
                    Ok(text) => {
                        ctx.copy_text(text);
                        tab.notice = Some((false, format!("Copied as {}", format.label())));
                    }
                    Err(error) => tab.notice = Some((true, format!("Not copied: {error}"))),
                }
            } else if let Some(index) = id.strip_prefix("fk:").and_then(|i| i.parse::<usize>().ok())
            {
                let Some((ours, schema, table, theirs)) = info.foreign.get(index).cloned() else {
                    return;
                };
                let Some((row, _)) = cursor_cell(tab) else {
                    return;
                };
                match reference_filter(tab, info.kind, row, &ours, &theirs) {
                    Some(filter) => actions.push(Action::Open {
                        schema,
                        table,
                        filter,
                    }),
                    None => {
                        tab.notice = Some((false, "The reference is NULL".to_string()));
                    }
                }
            } else if let Some(index) = id
                .strip_prefix("ref:")
                .and_then(|i| i.parse::<usize>().ok())
            {
                let Some((schema, table, theirs, ours)) = info.referencing.get(index).cloned()
                else {
                    return;
                };
                let Some((row, _)) = cursor_cell(tab) else {
                    return;
                };
                if let Some(filter) = reference_filter(tab, info.kind, row, &ours, &theirs) {
                    actions.push(Action::Open {
                        schema,
                        table,
                        filter,
                    });
                }
            }
        }
    }
}

impl PhpIdeApp {
    /// Closing the project or the window with table changes not submitted:
    /// discard them or cancel (before the question about transactions).
    pub(crate) fn data_close_guard(&mut self, ctx: &egui::Context) {
        let Some(then) = self.db.tabs.close_guard.clone() else {
            return;
        };
        let pending = self.db.tabs.pending();
        if pending.is_empty() {
            self.db.tabs.close_guard = None;
            self.continue_close(then, ctx);
            return;
        }
        let names: Vec<String> = pending
            .iter()
            .map(|(title, count)| format!("{title} ({count})"))
            .collect();
        let before = if then == super::GuardedClose::Exit {
            "quitting"
        } else {
            "closing the project"
        };
        let shown = crate::design::components::Confirm::new("db-discard-all", "Pending Changes")
            .kind(crate::design::components::ConfirmKind::Warning)
            .width(480.0)
            .message(format!(
                "Table changes not submitted: {}. Discard them before {before}?",
                names.join(", ")
            ))
            .button("Cancel", ButtonKind::Secondary)
            .button("Discard", ButtonKind::Danger)
            .show(ctx);
        let choice = match shown.chosen {
            Some(index) => Some(index == 1),
            None => shown.dismissed.then_some(false),
        };
        match choice {
            Some(true) => {
                self.db.tabs.discard_all();
                self.db.tabs.close_guard = None;
                self.continue_close(then, ctx);
            }
            Some(false) => self.db.tabs.close_guard = None,
            None => {}
        }
    }
}
