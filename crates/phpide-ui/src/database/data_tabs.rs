//! Table data in editor tabs ("Open Data", F4), drawn with the data grid of
//! the design system (14.6) in place of the editor, like the diff tabs.
//! Read-only here; editing comes with Phase 17.

use std::borrow::Cow;

use eframe::egui;
use phpide_db::datasource::{DataSource, SourceColor};
use phpide_db::grid::GridPage;
use phpide_db::Value;
use phpide_icons::IconId;

use crate::design::components::{
    DataGrid, DataGridState, EmptyState, GridCell, GridSource, IconButton, Select, Spinner, Tab,
};
use crate::design::tokens::{space, typography};
use crate::PhpIdeApp;

pub(crate) const PAGE_SIZES: [u64; 4] = [100, 500, 1000, 5000];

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
        });
        self.active = Some(self.tabs.len() - 1);
        (self.tabs.len() - 1, true)
    }

    pub fn focus(&mut self, index: usize, active_buffer: Option<u64>) {
        if index < self.tabs.len() {
            self.active = Some(index);
            self.shown_over = Some(active_buffer);
        }
    }

    pub fn close(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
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

    pub fn loaded(&mut self, id: u64, result: Result<GridPage, String>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.loading = false;
            match result {
                Ok(page) => {
                    tab.data = Some(page);
                    tab.error = None;
                }
                Err(error) => tab.error = Some(error),
            }
        }
    }

    pub fn failed(&mut self, source_id: &str, error: &str) {
        for tab in self
            .tabs
            .iter_mut()
            .filter(|tab| tab.source_id == source_id && tab.loading)
        {
            tab.loading = false;
            tab.error = Some(error.to_string());
        }
    }
}

/// Tab strip action for a data tab.
pub(crate) enum StripAction {
    Focus(usize),
    Close(usize),
}

/// The data tabs in the editor's tab strip, after the file tabs.
pub(crate) fn strip_tabs(app: &PhpIdeApp, ui: &mut egui::Ui) -> Vec<StripAction> {
    let theme = crate::design::current(ui.ctx());
    let palette = theme.palette;
    let mut actions = Vec::new();
    for (index, tab) in app.db.tabs.tabs.iter().enumerate() {
        let active = app.db.tabs.active == Some(index);
        let tint = tab.color.map_or(palette.accent, |color| {
            super::explorer::source_color(&theme, color)
        });
        let shown = Tab::new(&tab.title)
            .icon(IconId::Table, tint)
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

/// One page of rows as the grid's source.
struct PageSource<'a>(&'a GridPage);

impl GridSource for PageSource<'_> {
    fn row_count(&self) -> usize {
        self.0.rows.len()
    }

    fn column_count(&self) -> usize {
        self.0.columns.len()
    }

    fn header(&self, column: usize) -> Cow<'_, str> {
        Cow::Borrowed(self.0.columns[column].as_str())
    }

    fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
        match self.0.rows.get(row).and_then(|values| values.get(column)) {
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
}

/// The active data tab, in place of the editor.
pub(crate) fn show_data_tab(app: &mut PhpIdeApp, ui: &mut egui::Ui) {
    let Some(index) = app.db.tabs.active else {
        return;
    };
    let theme = crate::design::current(ui.ctx());
    let p = theme.palette;
    let mut refresh = false;
    let mut page_change: Option<u64> = None;
    let source_name = app
        .db
        .tabs
        .tabs
        .get(index)
        .and_then(|tab| app.db.source(&tab.source_id))
        .map(|source| source.name.clone())
        .unwrap_or_default();
    let Some(tab) = app.db.tabs.tabs.get_mut(index) else {
        return;
    };
    // Toolbar.
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        ui.add_space(space::S3);
        if IconButton::new(IconId::Refresh, "Reload Page")
            .shortcut("F5")
            .show(ui)
            .clicked()
        {
            refresh = true;
        }
        let rows = tab.data.as_ref().map_or(0, |page| page.rows.len() as u64);
        if IconButton::new(IconId::ChevronLeft, "Previous Page")
            .enabled(tab.page > 0 && !tab.loading)
            .show(ui)
            .clicked()
        {
            page_change = Some(tab.page - 1);
        }
        let first = tab.page * tab.page_size;
        let label = if rows == 0 {
            "No rows".to_string()
        } else {
            format!("Rows {}–{}", first + 1, first + rows)
        };
        ui.label(
            egui::RichText::new(label)
                .size(typography::SMALL)
                .color(p.text_secondary),
        );
        if IconButton::new(IconId::ChevronRight, "Next Page")
            .enabled(rows == tab.page_size && !tab.loading)
            .show(ui)
            .clicked()
        {
            page_change = Some(tab.page + 1);
        }
        let mut size = PAGE_SIZES
            .iter()
            .position(|size| *size == tab.page_size)
            .unwrap_or(1);
        let labels = ["100 rows", "500 rows", "1000 rows", "5000 rows"];
        if Select::new(("db-page-size", tab.id), &mut size, &labels)
            .width(110.0)
            .show(ui)
            .changed()
        {
            tab.page_size = PAGE_SIZES[size];
            page_change = Some(0);
        }
        if tab.loading {
            let _ = Spinner::show(ui, 14.0);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(space::S4);
            ui.label(
                egui::RichText::new(format!("{source_name} · {}.{}", tab.schema, tab.table))
                    .size(typography::SMALL)
                    .color(p.text_muted),
            );
        });
    });
    ui.add_space(space::S2);
    if let Some(error) = &tab.error {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(space::S4);
            ui.label(egui::RichText::new(error).color(p.error));
        });
    }
    let loading = tab.loading;
    let DataTab {
        id,
        grid,
        data,
        table,
        ..
    } = tab;
    match data {
        Some(page) => {
            DataGrid::new(("db-data", *id), grid, &PageSource(page))
                .label(format!("Data of {table}"))
                .show(ui);
        }
        None if loading => {
            ui.centered_and_justified(|ui| {
                let _ = Spinner::show(ui, 20.0);
            });
        }
        None => {
            EmptyState::new(IconId::Table, "No data")
                .description("Reload the page to read the table again.")
                .show(ui);
        }
    }
    if ui.input(|input| input.key_pressed(egui::Key::F5)) {
        refresh = true;
    }
    if let Some(page) = page_change {
        if let Some(tab) = app.db.tabs.tabs.get_mut(index) {
            tab.page = page;
        }
        refresh = true;
    }
    if refresh {
        app.db.request_page(index);
    }
}
