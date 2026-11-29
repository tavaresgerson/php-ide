//! Data grid: rows × columns of a [`GridSource`], virtualized.
//!
//! Base of query results, the table editor (Phase 17), import previews and
//! HTTP headers. Only the visible cells are asked for and painted, so the
//! row count does not matter. The vertical position is kept in rows as an
//! `f64` and the grid paints its own scroll bars: a million rows of 24 pt
//! are 24 million points, past the integer precision of egui's `f32`
//! coordinates.
//!
//! Columns can be resized (drag the header's right edge), reordered (drag a
//! header) and hidden (header menu). Cells, rows (row numbers), columns
//! (headers) and everything (corner, Ctrl+A) can be selected with the mouse
//! or the keyboard; Ctrl+C copies the selection as TSV.

use std::borrow::Cow;

use eframe::egui::{
    self, Align2, CornerRadius, CursorIcon, Event, FontId, Key, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind,
};

use super::{galley_truncated, label_font, menu_item, menu_separator, theme};
use crate::design::tokens::{space, typography};
use phpide_icons::IconId;

/// What a grid shows. Only visible cells are asked for.
pub trait GridSource {
    fn row_count(&self) -> usize;
    fn column_count(&self) -> usize;
    fn header(&self, column: usize) -> Cow<'_, str>;
    fn cell(&self, row: usize, column: usize) -> GridCell<'_>;
    fn cell_state(&self, _row: usize, _column: usize) -> CellState {
        CellState::Normal
    }
    fn row_state(&self, _row: usize) -> RowState {
        RowState::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Text,
    /// Right-aligned.
    Number,
    /// Shown (and copied) as `NULL`, muted.
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell<'a> {
    pub text: Cow<'a, str>,
    pub kind: CellKind,
}

impl<'a> GridCell<'a> {
    pub fn text(text: impl Into<Cow<'a, str>>) -> Self {
        GridCell {
            text: text.into(),
            kind: CellKind::Text,
        }
    }

    pub fn number(text: impl Into<Cow<'a, str>>) -> Self {
        GridCell {
            text: text.into(),
            kind: CellKind::Number,
        }
    }

    pub fn null() -> Self {
        GridCell {
            text: Cow::Borrowed("NULL"),
            kind: CellKind::Null,
        }
    }
}

/// Pending-edit state of a cell (Phase 17 uses them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellState {
    Normal,
    Changed,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Normal,
    Inserted,
    Deleted,
}

/// A cell position: source row and *display* column (among the visible
/// columns, in display order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridPos {
    pub row: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Cells,
    Rows,
    Columns,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: GridPos,
    pub cursor: GridPos,
    pub kind: SelectionKind,
}

impl Selection {
    fn cell(pos: GridPos) -> Self {
        Selection {
            anchor: pos,
            cursor: pos,
            kind: SelectionKind::Cells,
        }
    }

    /// Selected rows and display columns (inclusive), given the grid size.
    pub fn bounds(&self, rows: usize, columns: usize) -> (usize, usize, usize, usize) {
        let last_row = rows.saturating_sub(1);
        let last_column = columns.saturating_sub(1);
        let (r0, r1) = minmax(self.anchor.row, self.cursor.row);
        let (c0, c1) = minmax(self.anchor.column, self.cursor.column);
        match self.kind {
            SelectionKind::Cells => (r0, r1.min(last_row), c0, c1.min(last_column)),
            SelectionKind::Rows => (r0, r1.min(last_row), 0, last_column),
            SelectionKind::Columns => (0, last_row, c0, c1.min(last_column)),
            SelectionKind::All => (0, last_row, 0, last_column),
        }
    }

    pub fn contains(&self, pos: GridPos, rows: usize, columns: usize) -> bool {
        let (r0, r1, c0, c1) = self.bounds(rows, columns);
        (r0..=r1).contains(&pos.row) && (c0..=c1).contains(&pos.column)
    }
}

fn minmax(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ColumnLayout {
    width: f32,
    hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Resize {
        column: usize,
        start_width: f32,
        start_x: f32,
    },
    Header {
        display: usize,
        start_x: f32,
        moved: bool,
    },
    Cells,
    Rows,
    VerticalBar {
        grab: f32,
    },
    HorizontalBar {
        grab: f32,
    },
}

/// Layout, scroll position and selection of a grid. Owned by the caller,
/// kept between frames.
#[derive(Debug, Clone, Default)]
pub struct DataGridState {
    columns: Vec<ColumnLayout>,
    /// Source columns in display order (hidden ones included).
    order: Vec<usize>,
    /// First visible row, fractional.
    top: f64,
    /// Horizontal scroll, points.
    left: f32,
    selection: Option<Selection>,
    drag: Option<Drag>,
}

pub const DEFAULT_COLUMN_WIDTH: f32 = 140.0;
pub const MIN_COLUMN_WIDTH: f32 = 36.0;
const RESIZE_HANDLE: f32 = 4.0;
const SCROLL_BAR: f32 = 10.0;
const MIN_THUMB: f32 = 24.0;

impl DataGridState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adapts to the source's column count (new columns get the default
    /// width; a different count resets the order and the selection).
    pub fn sync(&mut self, columns: usize) {
        if self.columns.len() != columns {
            self.columns = vec![
                ColumnLayout {
                    width: DEFAULT_COLUMN_WIDTH,
                    hidden: false,
                };
                columns
            ];
            self.order = (0..columns).collect();
            self.selection = None;
            self.left = 0.0;
        }
    }

    /// Visible source columns, in display order.
    pub fn visible_columns(&self) -> Vec<usize> {
        self.order
            .iter()
            .copied()
            .filter(|column| !self.columns[*column].hidden)
            .collect()
    }

    pub fn width(&self, column: usize) -> f32 {
        self.columns[column].width
    }

    pub fn set_width(&mut self, column: usize, width: f32) {
        self.columns[column].width = width.max(MIN_COLUMN_WIDTH);
    }

    pub fn hide_column(&mut self, column: usize) {
        // Never hide the last visible column.
        if self.visible_columns().len() > 1 {
            self.columns[column].hidden = true;
            self.selection = None;
        }
    }

    pub fn show_all_columns(&mut self) {
        for column in &mut self.columns {
            column.hidden = false;
        }
        self.selection = None;
    }

    /// Moves the visible column at display index `from` to display index
    /// `to` (both among the visible columns).
    pub fn move_column(&mut self, from: usize, to: usize) {
        let visible = self.visible_columns();
        if from >= visible.len() || to >= visible.len() || from == to {
            return;
        }
        let source = visible[from];
        let target = visible[to];
        let at = self.order.iter().position(|c| *c == source).unwrap();
        self.order.remove(at);
        let target_at = self.order.iter().position(|c| *c == target).unwrap();
        let insert = if to > from { target_at + 1 } else { target_at };
        self.order.insert(insert, source);
        self.selection = None;
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub fn select(&mut self, selection: Option<Selection>) {
        self.selection = selection;
    }

    pub fn select_all(&mut self) {
        let origin = GridPos { row: 0, column: 0 };
        self.selection = Some(Selection {
            anchor: origin,
            cursor: origin,
            kind: SelectionKind::All,
        });
    }

    pub fn top_row(&self) -> f64 {
        self.top
    }

    /// Scrolls so that `row` is the first visible row.
    pub fn scroll_to_top_row(&mut self, row: f64) {
        self.top = row.max(0.0);
    }

    /// The selection as tab-separated values (rows by line, visible columns
    /// in display order). Fields with a tab, line break or quote are quoted.
    pub fn selection_tsv(&self, source: &dyn GridSource) -> Option<String> {
        let selection = self.selection?;
        let visible = self.visible_columns();
        if source.row_count() == 0 || visible.is_empty() {
            return None;
        }
        let (r0, r1, c0, c1) = selection.bounds(source.row_count(), visible.len());
        let mut out = String::new();
        for row in r0..=r1 {
            for (index, display) in (c0..=c1).enumerate() {
                if index > 0 {
                    out.push('\t');
                }
                let cell = source.cell(row, visible[display]);
                push_tsv_field(&mut out, &cell.text);
            }
            out.push('\n');
        }
        Some(out)
    }
}

fn push_tsv_field(out: &mut String, text: &str) {
    if text.contains(['\t', '\n', '\r', '"']) {
        out.push('"');
        out.push_str(&text.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(text);
    }
}

/// An entry the caller adds to the grid's context menu, shown above the
/// grid's own ones (copy, columns).
#[derive(Debug, Clone, PartialEq)]
pub enum GridMenu {
    Item {
        id: String,
        label: String,
        shortcut: String,
        icon: Option<IconId>,
        enabled: bool,
        /// Shown when the menu opens on a header; otherwise on a cell.
        on_header: bool,
    },
    Submenu {
        label: String,
        enabled: bool,
        on_header: bool,
        items: Vec<GridMenu>,
    },
    Separator {
        on_header: bool,
    },
}

impl GridMenu {
    /// A cell menu item.
    pub fn item(id: impl Into<String>, label: impl Into<String>) -> Self {
        GridMenu::Item {
            id: id.into(),
            label: label.into(),
            shortcut: String::new(),
            icon: None,
            enabled: true,
            on_header: false,
        }
    }

    pub fn shortcut(mut self, text: impl Into<String>) -> Self {
        if let GridMenu::Item { shortcut, .. } = &mut self {
            *shortcut = text.into();
        }
        self
    }

    pub fn icon(mut self, value: IconId) -> Self {
        if let GridMenu::Item { icon, .. } = &mut self {
            *icon = Some(value);
        }
        self
    }

    pub fn enabled(mut self, value: bool) -> Self {
        match &mut self {
            GridMenu::Item { enabled, .. } | GridMenu::Submenu { enabled, .. } => *enabled = value,
            GridMenu::Separator { .. } => {}
        }
        self
    }

    /// Shown on headers instead of cells.
    pub fn header(mut self) -> Self {
        match &mut self {
            GridMenu::Item { on_header, .. }
            | GridMenu::Submenu { on_header, .. }
            | GridMenu::Separator { on_header } => *on_header = true,
        }
        self
    }

    pub fn submenu(label: impl Into<String>, items: Vec<GridMenu>) -> Self {
        GridMenu::Submenu {
            label: label.into(),
            enabled: true,
            on_header: false,
            items,
        }
    }

    pub fn separator() -> Self {
        GridMenu::Separator { on_header: false }
    }

    fn on_header(&self) -> bool {
        match self {
            GridMenu::Item { on_header, .. }
            | GridMenu::Submenu { on_header, .. }
            | GridMenu::Separator { on_header } => *on_header,
        }
    }
}

/// A caller's menu entry chosen this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridMenuAction {
    pub id: String,
    /// The header's source column when the menu opened on a header.
    pub column: Option<usize>,
}

/// Draws caller entries; the id of the one clicked.
fn show_entries(ui: &mut egui::Ui, entries: &[&GridMenu]) -> Option<String> {
    let mut chosen = None;
    for entry in entries {
        match entry {
            GridMenu::Item {
                id,
                label,
                shortcut,
                icon,
                enabled,
                ..
            } => {
                if menu_item(ui, *icon, label, shortcut, *enabled).clicked() {
                    chosen = Some(id.clone());
                    ui.close();
                }
            }
            GridMenu::Submenu {
                label,
                enabled,
                items,
                ..
            } => {
                let items: Vec<&GridMenu> = items.iter().collect();
                if let Some(Some(id)) =
                    super::menu_submenu(ui, None, label, *enabled, |ui| show_entries(ui, &items))
                {
                    chosen = Some(id);
                    ui.close();
                }
            }
            GridMenu::Separator { .. } => menu_separator(ui),
        }
    }
    chosen
}

/// What happened in the grid this frame.
pub struct DataGridResponse {
    pub response: Response,
    /// Double-clicked, or Enter on the cursor cell (source row, display
    /// column).
    pub activated: Option<GridPos>,
    /// TSV put on the clipboard this frame (Ctrl+C or the menu).
    pub copied: Option<String>,
    /// A caller's context-menu entry chosen this frame.
    pub menu_action: Option<GridMenuAction>,
    /// Rows painted this frame (the tests check the virtualization).
    pub painted_rows: usize,
    /// Where things were drawn this frame (for tests and callers that
    /// place editors or popups over cells).
    pub geometry: GridGeometry,
}

/// Screen geometry of the last frame.
#[derive(Debug, Clone)]
pub struct GridGeometry {
    pub body: Rect,
    pub corner: Rect,
    header: Rect,
    numbers: Rect,
    row_height: f32,
    top: f64,
    /// Visible columns in display order: (left x, width).
    columns: Vec<(f32, f32)>,
}

impl GridGeometry {
    /// The cell at source `row` and display `column` (it may be off view).
    pub fn cell_rect(&self, row: usize, column: usize) -> Option<Rect> {
        let (left, width) = *self.columns.get(column)?;
        let y = self.body.top() + ((row as f64 - self.top) * f64::from(self.row_height)) as f32;
        Some(Rect::from_min_size(
            egui::pos2(left, y),
            egui::vec2(width, self.row_height),
        ))
    }

    pub fn header_rect(&self, column: usize) -> Option<Rect> {
        let (left, width) = *self.columns.get(column)?;
        Some(Rect::from_min_size(
            egui::pos2(left, self.header.top()),
            egui::vec2(width, self.row_height),
        ))
    }

    pub fn row_number_rect(&self, row: usize) -> Rect {
        let y = self.body.top() + ((row as f64 - self.top) * f64::from(self.row_height)) as f32;
        Rect::from_min_size(
            egui::pos2(self.numbers.left(), y),
            egui::vec2(self.numbers.width(), self.row_height),
        )
    }
}

pub struct DataGrid<'a> {
    id_salt: egui::Id,
    state: &'a mut DataGridState,
    source: &'a dyn GridSource,
    label: String,
    /// Source column and ascending, for the header's arrow.
    sort: Option<(usize, bool)>,
    menu: Vec<GridMenu>,
}

/// Geometry of one frame, in screen coordinates.
struct Layout {
    header: Rect,
    numbers: Rect,
    corner: Rect,
    body: Rect,
    vbar: Rect,
    hbar: Rect,
    row_height: f32,
    rows: usize,
    /// Visible columns in display order: (source column, left x, width).
    columns: Vec<(usize, f32, f32)>,
    content_width: f32,
    /// Rows that fit in the body (fractional).
    page: f64,
}

impl Layout {
    fn new(
        state: &DataGridState,
        rect: Rect,
        row_height: f32,
        numbers_width: f32,
        rows: usize,
    ) -> Self {
        let header = Rect::from_min_max(
            egui::pos2(rect.left() + numbers_width, rect.top()),
            egui::pos2(rect.right() - SCROLL_BAR, rect.top() + row_height),
        );
        let numbers = Rect::from_min_max(
            egui::pos2(rect.left(), header.bottom()),
            egui::pos2(header.left(), rect.bottom() - SCROLL_BAR),
        );
        let body = Rect::from_min_max(
            header.left_bottom(),
            egui::pos2(header.right(), numbers.bottom()),
        );
        let mut x = body.left() - state.left;
        let mut columns = Vec::new();
        for column in state.visible_columns() {
            let width = state.width(column);
            columns.push((column, x, width));
            x += width;
        }
        Layout {
            header,
            numbers,
            corner: Rect::from_min_max(rect.left_top(), header.left_bottom()),
            body,
            vbar: Rect::from_min_max(body.right_top(), egui::pos2(rect.right(), body.bottom())),
            hbar: Rect::from_min_max(body.left_bottom(), egui::pos2(body.right(), rect.bottom())),
            row_height,
            rows,
            content_width: x - (body.left() - state.left),
            columns,
            page: f64::from(body.height() / row_height).max(1.0),
        }
    }

    /// Largest first row: the last row ends at the bottom of the body.
    fn max_top(&self) -> f64 {
        (self.rows as f64 - self.page).max(0.0)
    }

    fn max_left(&self) -> f32 {
        (self.content_width - self.body.width()).max(0.0)
    }

    fn row_at(&self, top: f64, y: f32) -> Option<usize> {
        let offset = (top - top.floor()) as f32 * self.row_height;
        let delta = ((y - self.body.top() + offset) / self.row_height).floor();
        let row = top.floor() as i64 + delta as i64;
        (row >= 0 && (row as usize) < self.rows).then_some(row as usize)
    }

    fn column_at(&self, x: f32) -> Option<usize> {
        self.columns
            .iter()
            .position(|(_, left, width)| x >= *left && x < left + width)
    }

    /// Screen y of the top of `row`.
    fn row_y(&self, top: f64, row: usize) -> f32 {
        self.body.top() + ((row as f64 - top) * f64::from(self.row_height)) as f32
    }

    fn vertical_thumb(&self, top: f64) -> Rect {
        let track = self.vbar;
        if self.rows == 0 || self.max_top() <= 0.0 {
            return Rect::from_min_size(track.min, egui::vec2(track.width(), track.height()));
        }
        let ratio = (self.page / self.rows as f64).min(1.0) as f32;
        let height = (track.height() * ratio).max(MIN_THUMB).min(track.height());
        let travel = track.height() - height;
        let y = track.top() + travel * (top / self.max_top()) as f32;
        Rect::from_min_size(
            egui::pos2(track.left(), y),
            egui::vec2(track.width(), height),
        )
    }

    fn horizontal_thumb(&self, left: f32) -> Rect {
        let track = self.hbar;
        if self.max_left() <= 0.0 {
            return track;
        }
        let ratio = (self.body.width() / self.content_width).min(1.0);
        let width = (track.width() * ratio).max(MIN_THUMB).min(track.width());
        let travel = track.width() - width;
        let x = track.left() + travel * (left / self.max_left());
        Rect::from_min_size(
            egui::pos2(x, track.top()),
            egui::vec2(width, track.height()),
        )
    }

    fn hit(&self, top: f64, pos: Pos2) -> Hit {
        if self.vbar.contains(pos) {
            return Hit::VerticalBar;
        }
        if self.hbar.contains(pos) {
            return Hit::HorizontalBar;
        }
        if self.corner.contains(pos) {
            return Hit::Corner;
        }
        if self.header.contains(pos) {
            // The resize handle straddles each column's right edge.
            for (column, left, width) in &self.columns {
                if (pos.x - (left + width)).abs() <= RESIZE_HANDLE {
                    return Hit::ResizeHandle { column: *column };
                }
            }
            return self
                .column_at(pos.x)
                .map_or(Hit::Nothing, |display| Hit::Header { display });
        }
        if self.numbers.contains(pos) {
            return self
                .row_at(top, pos.y)
                .map_or(Hit::Nothing, |row| Hit::RowNumber { row });
        }
        if self.body.contains(pos) {
            if let (Some(row), Some(column)) = (self.row_at(top, pos.y), self.column_at(pos.x)) {
                return Hit::Cell(GridPos { row, column });
            }
        }
        Hit::Nothing
    }

    /// Display index a dragged header would land on.
    fn drop_target(&self, x: f32) -> Option<usize> {
        if self.columns.is_empty() {
            return None;
        }
        Some(self.column_at(x).unwrap_or(if x < self.body.left() {
            0
        } else {
            self.columns.len() - 1
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Hit {
    Corner,
    Header { display: usize },
    ResizeHandle { column: usize },
    RowNumber { row: usize },
    Cell(GridPos),
    VerticalBar,
    HorizontalBar,
    Nothing,
}

impl<'a> DataGrid<'a> {
    pub fn new(
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        state: &'a mut DataGridState,
        source: &'a dyn GridSource,
    ) -> Self {
        DataGrid {
            id_salt: egui::Id::new(id_salt),
            state,
            source,
            label: "Data grid".into(),
            sort: None,
            menu: Vec::new(),
        }
    }

    /// The column the rows are sorted by (an arrow in its header).
    pub fn sorted(mut self, sort: Option<(usize, bool)>) -> Self {
        self.sort = sort;
        self
    }

    /// Entries added to the context menu.
    pub fn menu(mut self, entries: Vec<GridMenu>) -> Self {
        self.menu = entries;
        self
    }

    /// Accessible name of the grid.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Fills the available space.
    pub fn show(self, ui: &mut egui::Ui) -> DataGridResponse {
        let DataGrid {
            id_salt,
            state,
            source,
            label,
            sort,
            menu,
        } = self;
        state.sync(source.column_count());
        let theme = theme(ui);
        let rows = source.row_count();
        let size = ui.available_size().max(egui::vec2(160.0, 96.0));
        let id = ui.make_persistent_id(id_salt);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &label));

        let font = FontId::monospace(typography::BODY);
        let row_height = theme.metrics.row;
        let digit = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
        let digits = rows.max(1).to_string().len().max(2) as f32;
        let numbers_width = (digits * digit + 2.0 * space::S4).ceil();
        let mut layout = Layout::new(state, rect, row_height, numbers_width, rows);

        let mut activated = None;
        let mut copied = None;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let (modifiers, pressed, down, released) = ui.input(|i| {
            (
                i.modifiers,
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
            )
        });

        // Wheel and the resize cursor.
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta);
            if delta != egui::Vec2::ZERO {
                state.top -= f64::from(delta.y / row_height);
                state.left -= delta.x;
            }
            let hover = ui.input(|i| i.pointer.hover_pos());
            if let Some(Hit::ResizeHandle { .. }) = hover.map(|pos| layout.hit(state.top, pos)) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
        }
        if matches!(state.drag, Some(Drag::Resize { .. })) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }

        // Press, drag, release.
        if pressed && response.hovered() {
            if let Some(pos) = pointer {
                response.request_focus();
                state.drag = press(state, &layout, pos, modifiers.shift);
            }
        }
        if let (Some(drag), Some(pos), true) = (state.drag, pointer, down) {
            drag_to(state, &layout, drag, pos);
            layout = Layout::new(state, rect, row_height, numbers_width, rows);
        }
        if released {
            if let Some(Drag::Header { display, moved, .. }) = state.drag {
                if moved {
                    if let Some(target) = pointer.and_then(|pos| layout.drop_target(pos.x)) {
                        state.move_column(display, target);
                    }
                } else {
                    select_column(state, display, modifiers.shift);
                }
            }
            state.drag = None;
        }
        if response.double_clicked() {
            if let Some(Hit::Cell(pos)) = pointer.map(|pos| layout.hit(state.top, pos)) {
                activated = Some(pos);
            }
        }

        // Keyboard.
        let columns = layout.columns.len();
        if response.has_focus() {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: false,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: false,
                    },
                )
            });
            if rows > 0 && columns > 0 {
                for event in ui.input(|i| i.events.clone()) {
                    match event {
                        Event::Copy => copied = state.selection_tsv(source),
                        Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            if key == Key::A && modifiers.command {
                                state.select_all();
                            } else if key == Key::Enter {
                                activated = state.selection.map(|s| s.cursor);
                            } else if let Some(cursor) = key_move(
                                key,
                                modifiers,
                                state.selection.map(|s| s.cursor),
                                rows,
                                columns,
                                layout.page,
                            ) {
                                match (&mut state.selection, modifiers.shift) {
                                    (Some(selection), true) => {
                                        selection.cursor = cursor;
                                        if selection.kind == SelectionKind::All {
                                            selection.kind = SelectionKind::Cells;
                                        }
                                    }
                                    (selection, _) => *selection = Some(Selection::cell(cursor)),
                                }
                                reveal(state, &layout, cursor);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        // Context menu: on a cell outside the selection it selects the cell;
        // on a header it offers to hide that column.
        let menu_column = id.with("menu-column");
        if response.secondary_clicked() {
            let mut column = None;
            match pointer.map(|pos| layout.hit(state.top, pos)) {
                Some(Hit::Header { display }) => column = layout.columns.get(display).map(|c| c.0),
                Some(Hit::Cell(pos))
                    if !state
                        .selection
                        .is_some_and(|s| s.contains(pos, rows, columns)) =>
                {
                    state.selection = Some(Selection::cell(pos));
                }
                _ => {}
            }
            ui.memory_mut(|memory| memory.data.insert_temp(menu_column, column));
        }
        let mut menu_copy = false;
        let mut menu_action = None;
        response.context_menu(|ui| {
            let column: Option<usize> = ui
                .memory(|memory| memory.data.get_temp(menu_column))
                .flatten();
            let entries: Vec<&GridMenu> = menu
                .iter()
                .filter(|entry| entry.on_header() == column.is_some())
                .collect();
            if !entries.is_empty() {
                if let Some(id) = show_entries(ui, &entries) {
                    menu_action = Some(GridMenuAction { id, column });
                }
                menu_separator(ui);
            }
            if menu_item(
                ui,
                Some(IconId::Copy),
                "Copy",
                "Ctrl+C",
                state.selection.is_some(),
            )
            .clicked()
            {
                menu_copy = true;
                ui.close();
            }
            if menu_item(ui, None, "Select All", "Ctrl+A", rows > 0).clicked() {
                state.select_all();
                ui.close();
            }
            menu_separator(ui);
            if let Some(column) = column {
                let name = source.header(column).into_owned();
                if menu_item(
                    ui,
                    None,
                    &format!("Hide Column \u{201c}{name}\u{201d}"),
                    "",
                    columns > 1,
                )
                .clicked()
                {
                    state.hide_column(column);
                    ui.close();
                }
            }
            if menu_item(
                ui,
                Some(IconId::Eye),
                "Show All Columns",
                "",
                columns < source.column_count(),
            )
            .clicked()
            {
                state.show_all_columns();
                ui.close();
            }
        });
        if menu_copy {
            copied = state.selection_tsv(source);
        }
        if let Some(text) = &copied {
            ui.ctx().copy_text(text.clone());
        }

        state.top = state.top.clamp(0.0, layout.max_top());
        state.left = state.left.clamp(0.0, layout.max_left());
        let layout = Layout::new(state, rect, row_height, numbers_width, rows);
        let painted_rows = paint(
            ui,
            &layout,
            state,
            source,
            &font,
            response.has_focus(),
            sort,
        );
        let geometry = GridGeometry {
            body: layout.body,
            corner: layout.corner,
            header: layout.header,
            numbers: layout.numbers,
            row_height: layout.row_height,
            top: state.top,
            columns: layout
                .columns
                .iter()
                .map(|(_, left, width)| (*left, *width))
                .collect(),
        };
        DataGridResponse {
            response,
            activated,
            copied,
            menu_action,
            painted_rows,
            geometry,
        }
    }
}

fn press(state: &mut DataGridState, layout: &Layout, pos: Pos2, shift: bool) -> Option<Drag> {
    match layout.hit(state.top, pos) {
        Hit::Corner => {
            state.select_all();
            None
        }
        Hit::ResizeHandle { column } => Some(Drag::Resize {
            column,
            start_width: state.width(column),
            start_x: pos.x,
        }),
        Hit::Header { display } => Some(Drag::Header {
            display,
            start_x: pos.x,
            moved: false,
        }),
        Hit::RowNumber { row } => {
            extend_or_start(
                state,
                GridPos { row, column: 0 },
                SelectionKind::Rows,
                shift,
            );
            Some(Drag::Rows)
        }
        Hit::Cell(cell) => {
            extend_or_start(state, cell, SelectionKind::Cells, shift);
            Some(Drag::Cells)
        }
        Hit::VerticalBar => {
            let thumb = layout.vertical_thumb(state.top);
            let grab = if thumb.contains(pos) {
                pos.y - thumb.top()
            } else {
                thumb.height() / 2.0
            };
            Some(Drag::VerticalBar { grab })
        }
        Hit::HorizontalBar => {
            let thumb = layout.horizontal_thumb(state.left);
            let grab = if thumb.contains(pos) {
                pos.x - thumb.left()
            } else {
                thumb.width() / 2.0
            };
            Some(Drag::HorizontalBar { grab })
        }
        Hit::Nothing => None,
    }
}

fn extend_or_start(state: &mut DataGridState, pos: GridPos, kind: SelectionKind, shift: bool) {
    match (&mut state.selection, shift) {
        (Some(selection), true) => {
            selection.cursor = pos;
            selection.kind = kind;
        }
        (selection, _) => {
            *selection = Some(Selection {
                anchor: pos,
                cursor: pos,
                kind,
            })
        }
    }
}

fn select_column(state: &mut DataGridState, display: usize, shift: bool) {
    extend_or_start(
        state,
        GridPos {
            row: 0,
            column: display,
        },
        SelectionKind::Columns,
        shift,
    );
}

fn drag_to(state: &mut DataGridState, layout: &Layout, drag: Drag, pos: Pos2) {
    match drag {
        Drag::Resize {
            column,
            start_width,
            start_x,
        } => state.set_width(column, start_width + pos.x - start_x),
        Drag::Header {
            display,
            start_x,
            moved,
        } => {
            if !moved && (pos.x - start_x).abs() > space::S2 {
                state.drag = Some(Drag::Header {
                    display,
                    start_x,
                    moved: true,
                });
            }
        }
        Drag::Cells | Drag::Rows => {
            // Past the edges, the grid scrolls (one row / some points per
            // frame) so the selection can grow beyond the view.
            if pos.y < layout.body.top() {
                state.top = (state.top - 1.0).max(0.0);
            } else if pos.y > layout.body.bottom() {
                state.top = (state.top + 1.0).min(layout.max_top());
            }
            if drag == Drag::Cells {
                if pos.x < layout.body.left() {
                    state.left = (state.left - 16.0).max(0.0);
                } else if pos.x > layout.body.right() {
                    state.left = (state.left + 16.0).min(layout.max_left());
                }
            }
            let y = pos.y.clamp(layout.body.top(), layout.body.bottom() - 1.0);
            let row = layout
                .row_at(state.top, y)
                .unwrap_or(layout.rows.saturating_sub(1));
            if let Some(selection) = &mut state.selection {
                selection.cursor.row = row;
                if drag == Drag::Cells {
                    let x = pos.x.clamp(layout.body.left(), layout.body.right() - 1.0);
                    if let Some(column) = layout.column_at(x) {
                        selection.cursor.column = column;
                    }
                }
            }
        }
        Drag::VerticalBar { grab } => {
            let thumb = layout.vertical_thumb(state.top);
            let travel = (layout.vbar.height() - thumb.height()).max(1.0);
            let ratio = ((pos.y - grab - layout.vbar.top()) / travel).clamp(0.0, 1.0);
            state.top = f64::from(ratio) * layout.max_top();
        }
        Drag::HorizontalBar { grab } => {
            let thumb = layout.horizontal_thumb(state.left);
            let travel = (layout.hbar.width() - thumb.width()).max(1.0);
            let ratio = ((pos.x - grab - layout.hbar.left()) / travel).clamp(0.0, 1.0);
            state.left = ratio * layout.max_left();
        }
    }
}

/// The cursor after a navigation key (`None`: not a navigation key).
fn key_move(
    key: Key,
    modifiers: egui::Modifiers,
    cursor: Option<GridPos>,
    rows: usize,
    columns: usize,
    page: f64,
) -> Option<GridPos> {
    let cursor = cursor.unwrap_or(GridPos { row: 0, column: 0 });
    let last_row = rows - 1;
    let last_column = columns - 1;
    let page = (page.floor() as usize).max(1);
    let (row, column) = (cursor.row.min(last_row), cursor.column.min(last_column));
    let moved = match key {
        Key::ArrowUp => (row.saturating_sub(1), column),
        Key::ArrowDown => ((row + 1).min(last_row), column),
        Key::ArrowLeft => (row, column.saturating_sub(1)),
        Key::ArrowRight => (row, (column + 1).min(last_column)),
        Key::PageUp => (row.saturating_sub(page), column),
        Key::PageDown => ((row + page).min(last_row), column),
        Key::Home if modifiers.command => (0, column),
        Key::End if modifiers.command => (last_row, column),
        Key::Home => (row, 0),
        Key::End => (row, last_column),
        _ => return None,
    };
    Some(GridPos {
        row: moved.0,
        column: moved.1,
    })
}

/// Scrolls the least needed to show `pos` entirely.
fn reveal(state: &mut DataGridState, layout: &Layout, pos: GridPos) {
    let row = pos.row as f64;
    if row < state.top {
        state.top = row;
    } else if row + 1.0 > state.top + layout.page {
        state.top = row + 1.0 - layout.page;
    }
    if let Some((_, left, width)) = layout.columns.get(pos.column) {
        let start = left - layout.body.left() + state.left;
        let end = start + width;
        if start < state.left {
            state.left = start;
        } else if end > state.left + layout.body.width() {
            state.left = end - layout.body.width();
        }
    }
}

/// Paints the grid; returns the number of body rows painted.
fn paint(
    ui: &egui::Ui,
    layout: &Layout,
    state: &DataGridState,
    source: &dyn GridSource,
    font: &FontId,
    focused: bool,
    sort: Option<(usize, bool)>,
) -> usize {
    let theme = theme(ui);
    let p = theme.palette;
    let painter = ui.painter();
    let grid_line = Stroke::new(1.0, p.border_subtle);
    let pad = space::S3;
    let columns = layout.columns.len();
    let selection = state.selection;
    let selected_fill = if focused {
        p.bg_selected_focused
    } else {
        p.bg_selected
    };
    let is_selected =
        |pos: GridPos| selection.is_some_and(|s| s.contains(pos, layout.rows, columns));

    painter.rect_filled(
        layout.body.union(layout.numbers).union(layout.header),
        CornerRadius::ZERO,
        p.bg_editor,
    );

    // Body rows.
    let first = state.top.floor() as usize;
    let last = ((state.top + layout.page).ceil() as usize).min(layout.rows);
    let body = painter.with_clip_rect(layout.body);
    let numbers = painter.with_clip_rect(layout.numbers);
    let mut painted = 0;
    for row in first..last {
        painted += 1;
        let y = layout.row_y(state.top, row);
        let row_state = source.row_state(row);
        let row_rect = Rect::from_min_size(
            egui::pos2(layout.body.left(), y),
            egui::vec2(layout.body.width(), layout.row_height),
        );
        match row_state {
            RowState::Inserted => {
                body.rect_filled(row_rect, CornerRadius::ZERO, p.diff_added_bg);
            }
            RowState::Deleted => {
                body.rect_filled(row_rect, CornerRadius::ZERO, p.diff_removed_bg);
            }
            RowState::Normal => {}
        }
        for (display, (column, left, width)) in layout.columns.iter().enumerate() {
            if left + width < layout.body.left() || *left > layout.body.right() {
                continue;
            }
            let cell_rect =
                Rect::from_min_size(egui::pos2(*left, y), egui::vec2(*width, layout.row_height));
            let pos = GridPos {
                row,
                column: display,
            };
            if is_selected(pos) {
                body.rect_filled(cell_rect, CornerRadius::ZERO, selected_fill);
            }
            let cell = source.cell(row, *column);
            let color = match (cell.kind, row_state) {
                (_, RowState::Deleted) => p.text_muted,
                (CellKind::Null, _) => p.text_muted,
                _ => p.text_primary,
            };
            let galley = galley_truncated(
                ui,
                cell.text.as_ref(),
                font.clone(),
                color,
                width - 2.0 * pad,
            );
            let text_pos = if cell.kind == CellKind::Number {
                egui::pos2(
                    left + width - pad - galley.size().x,
                    cell_rect.center().y - galley.size().y / 2.0,
                )
            } else {
                egui::pos2(left + pad, cell_rect.center().y - galley.size().y / 2.0)
            };
            let text_rect = Rect::from_min_size(text_pos, galley.size());
            body.galley(text_pos, galley, color);
            if row_state == RowState::Deleted {
                body.hline(
                    text_rect.x_range(),
                    text_rect.center().y,
                    Stroke::new(1.0, p.text_muted),
                );
            }
            match source.cell_state(row, *column) {
                CellState::Changed => {
                    body.rect_filled(
                        Rect::from_min_size(cell_rect.min, egui::vec2(2.0, layout.row_height)),
                        CornerRadius::ZERO,
                        p.git_modified,
                    );
                }
                CellState::Error => {
                    body.rect_stroke(
                        cell_rect.shrink(1.0),
                        CornerRadius::ZERO,
                        Stroke::new(1.0, p.error),
                        StrokeKind::Inside,
                    );
                }
                CellState::Normal => {}
            }
            body.vline(left + width - 0.5, cell_rect.y_range(), grid_line);
        }
        body.hline(row_rect.x_range(), row_rect.bottom() - 0.5, grid_line);

        // Row number.
        let number_rect = Rect::from_min_size(
            egui::pos2(layout.numbers.left(), y),
            egui::vec2(layout.numbers.width(), layout.row_height),
        );
        let row_selected = selection.is_some_and(|s| {
            let (r0, r1, _, _) = s.bounds(layout.rows, columns);
            (r0..=r1).contains(&row)
        });
        numbers.rect_filled(
            number_rect,
            CornerRadius::ZERO,
            if row_selected { p.bg_hover } else { p.bg_panel },
        );
        numbers.text(
            egui::pos2(number_rect.right() - space::S4, number_rect.center().y),
            Align2::RIGHT_CENTER,
            (row + 1).to_string(),
            font.clone(),
            p.editor_gutter_text,
        );
    }
    painter.vline(
        layout.numbers.right() - 0.5,
        layout.numbers.y_range(),
        grid_line,
    );

    // The cursor cell.
    if let Some(selection) = selection.filter(|_| focused) {
        let cursor = selection.cursor;
        if let Some((_, left, width)) = layout.columns.get(cursor.column) {
            if cursor.row < layout.rows && selection.kind == SelectionKind::Cells {
                let y = layout.row_y(state.top, cursor.row);
                body.rect_stroke(
                    Rect::from_min_size(
                        egui::pos2(*left, y),
                        egui::vec2(*width, layout.row_height),
                    )
                    .shrink(1.0),
                    CornerRadius::ZERO,
                    Stroke::new(2.0, p.focus_ring),
                    StrokeKind::Inside,
                );
            }
        }
    }

    // Header (sticky).
    let header = painter.with_clip_rect(layout.header);
    header.rect_filled(layout.header, CornerRadius::ZERO, p.bg_panel);
    let dragged = match state.drag {
        Some(Drag::Header {
            display,
            moved: true,
            ..
        }) => Some(display),
        _ => None,
    };
    for (display, (column, left, width)) in layout.columns.iter().enumerate() {
        let rect = Rect::from_min_size(
            egui::pos2(*left, layout.header.top()),
            egui::vec2(*width, layout.row_height),
        );
        let column_selected = selection.is_some_and(|s| {
            let (_, _, c0, c1) = s.bounds(layout.rows, columns);
            matches!(s.kind, SelectionKind::Columns | SelectionKind::All)
                && (c0..=c1).contains(&display)
        });
        if column_selected || dragged == Some(display) {
            header.rect_filled(rect, CornerRadius::ZERO, p.bg_hover);
        }
        // The sort arrow takes the right end of the header.
        let arrow = sort
            .filter(|(sorted, _)| sorted == column)
            .map(|(_, up)| up);
        let arrow_room = if arrow.is_some() { 12.0 } else { 0.0 };
        let galley = galley_truncated(
            ui,
            source.header(*column).as_ref(),
            label_font(),
            p.text_secondary,
            width - 2.0 * pad - arrow_room,
        );
        let at = egui::pos2(left + pad, rect.center().y - galley.size().y / 2.0);
        header.galley(at, galley, p.text_secondary);
        if let Some(up) = arrow {
            let c = egui::pos2(left + width - pad - 4.0, rect.center().y);
            let (tip, base) = if up { (-3.0, 2.0) } else { (3.0, -2.0) };
            header.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x, c.y + tip),
                    egui::pos2(c.x + 4.0, c.y + base),
                    egui::pos2(c.x - 4.0, c.y + base),
                ],
                p.accent,
                Stroke::NONE,
            ));
        }
        header.vline(left + width - 0.5, rect.y_range(), grid_line);
    }
    painter.hline(
        layout.corner.left()..=layout.header.right(),
        layout.header.bottom() - 0.5,
        Stroke::new(1.0, p.border_strong),
    );
    painter.rect_filled(layout.corner, CornerRadius::ZERO, p.bg_panel);
    painter.vline(
        layout.corner.right() - 0.5,
        layout.corner.y_range(),
        grid_line,
    );

    // Where a dragged header would land.
    if let (Some(_), Some(pos)) = (dragged, ui.input(|i| i.pointer.hover_pos())) {
        if let Some(target) = layout.drop_target(pos.x) {
            let (_, left, width) = layout.columns[target];
            let x = if pos.x > left + width / 2.0 {
                left + width
            } else {
                left
            };
            painter.vline(
                x,
                layout.header.top()..=layout.body.bottom(),
                Stroke::new(2.0, p.accent),
            );
        }
    }

    // Scroll bars.
    let bar = |rect: Rect| painter.rect_filled(rect, CornerRadius::ZERO, p.bg_panel);
    bar(layout.vbar);
    bar(layout.hbar);
    bar(Rect::from_min_max(
        layout.hbar.right_top(),
        layout.vbar.right_bottom() + egui::vec2(0.0, SCROLL_BAR),
    ));
    let thumb_color = |active: bool| {
        if active {
            p.text_secondary
        } else {
            p.border_strong
        }
    };
    if layout.max_top() > 0.0 {
        let thumb = layout
            .vertical_thumb(state.top)
            .shrink2(egui::vec2(2.0, 1.0));
        painter.rect_filled(
            thumb,
            CornerRadius::same(3),
            thumb_color(matches!(state.drag, Some(Drag::VerticalBar { .. }))),
        );
    }
    if layout.max_left() > 0.0 {
        let thumb = layout
            .horizontal_thumb(state.left)
            .shrink2(egui::vec2(1.0, 2.0));
        painter.rect_filled(
            thumb,
            CornerRadius::same(3),
            thumb_color(matches!(state.drag, Some(Drag::HorizontalBar { .. }))),
        );
    }
    painted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::{install, Theme};
    use egui::Modifiers;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    /// `rows` × 4 columns: id (number), name, note (NULL every 7th row),
    /// city. Rows 1 and 2 are inserted/deleted, cells (3, 1) and (4, 1)
    /// changed/with an error.
    struct Sample {
        rows: usize,
    }

    impl GridSource for Sample {
        fn row_count(&self) -> usize {
            self.rows
        }
        fn column_count(&self) -> usize {
            4
        }
        fn header(&self, column: usize) -> Cow<'_, str> {
            Cow::Borrowed(["id", "name", "note", "city"][column])
        }
        fn cell(&self, row: usize, column: usize) -> GridCell<'_> {
            match column {
                0 => GridCell::number((row + 1).to_string()),
                1 => GridCell::text(format!("user{row}")),
                2 if row % 7 == 6 => GridCell::null(),
                2 => GridCell::text(if row == 0 {
                    "tab\there \"q\"".to_string()
                } else {
                    format!("n{row}")
                }),
                _ => GridCell::text("São Paulo"),
            }
        }
        fn row_state(&self, row: usize) -> RowState {
            match row {
                1 => RowState::Inserted,
                2 => RowState::Deleted,
                _ => RowState::Normal,
            }
        }
        fn cell_state(&self, row: usize, column: usize) -> CellState {
            match (row, column) {
                (3, 1) => CellState::Changed,
                (4, 1) => CellState::Error,
                _ => CellState::Normal,
            }
        }
    }

    struct Host {
        grid: DataGridState,
        source: Sample,
        activated: Option<GridPos>,
        copied: Option<String>,
        painted: usize,
        geometry: Option<GridGeometry>,
        themed: bool,
    }

    fn harness(rows: usize) -> Harness<'static, Host> {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 360.0))
            // Frames 1/60 s apart, so two clicks in a row are a double click.
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, host: &mut Host| {
                    // Fonts installed now apply from the next frame.
                    if !host.themed {
                        install(ui.ctx(), Theme::default());
                        host.themed = true;
                        return;
                    }
                    let response = DataGrid::new("grid", &mut host.grid, &host.source)
                        .label("Results")
                        .show(ui);
                    if response.activated.is_some() {
                        host.activated = response.activated;
                    }
                    if response.copied.is_some() {
                        host.copied = response.copied;
                    }
                    host.painted = response.painted_rows;
                    host.geometry = Some(response.geometry);
                },
                Host {
                    grid: DataGridState::new(),
                    source: Sample { rows },
                    activated: None,
                    copied: None,
                    painted: 0,
                    geometry: None,
                    themed: false,
                },
            );
        harness.run_steps(3);
        harness
    }

    fn geometry(h: &Harness<'static, Host>) -> GridGeometry {
        h.state().geometry.clone().unwrap()
    }

    fn click(h: &mut Harness<'static, Host>, pos: Pos2, modifiers: Modifiers) {
        h.event(Event::ModifiersChanged(modifiers));
        h.hover_at(pos);
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            });
            h.step();
        }
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(1);
    }

    fn drag(h: &mut Harness<'static, Host>, from: Pos2, to: Pos2) {
        h.hover_at(from);
        h.drag_at(from);
        h.step();
        for t in 1..=5 {
            h.hover_at(from + (to - from) * (t as f32 / 5.0));
            h.step();
        }
        h.drop_at(to);
        h.run_steps(2);
    }

    fn key(h: &mut Harness<'static, Host>, modifiers: Modifiers, key: Key) {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(1);
    }

    #[test]
    fn the_grid_has_an_accessible_name() {
        let h = harness(10);
        assert!(h.query_by_label("Results").is_some());
    }

    #[test]
    fn cells_rows_columns_and_all_are_selected_and_copied_as_tsv() {
        let mut h = harness(30);
        let g = geometry(&h);
        click(&mut h, g.cell_rect(2, 1).unwrap().center(), Modifiers::NONE);
        click(
            &mut h,
            g.cell_rect(6, 2).unwrap().center(),
            Modifiers::SHIFT,
        );
        let selection = h.state().grid.selection().unwrap();
        assert_eq!(selection.kind, SelectionKind::Cells);
        assert_eq!(selection.bounds(30, 4), (2, 6, 1, 2));
        key(&mut h, Modifiers::COMMAND, Key::C);
        h.event(Event::Copy);
        h.run_steps(1);
        assert_eq!(
            h.state().copied.as_deref(),
            Some("user2\tn2\nuser3\tn3\nuser4\tn4\nuser5\tn5\nuser6\tNULL\n")
        );

        // Quoted when a field has a tab or a quote.
        click(&mut h, g.cell_rect(0, 2).unwrap().center(), Modifiers::NONE);
        h.event(Event::Copy);
        h.run_steps(1);
        assert_eq!(
            h.state().copied.as_deref(),
            Some("\"tab\there \"\"q\"\"\"\n")
        );

        // A row number selects whole rows; Shift extends.
        click(&mut h, g.row_number_rect(3).center(), Modifiers::NONE);
        click(&mut h, g.row_number_rect(4).center(), Modifiers::SHIFT);
        let selection = h.state().grid.selection().unwrap();
        assert_eq!(
            (selection.kind, selection.bounds(30, 4)),
            (SelectionKind::Rows, (3, 4, 0, 3))
        );
        h.event(Event::Copy);
        h.run_steps(1);
        assert_eq!(
            h.state().copied.as_deref(),
            Some("4\tuser3\tn3\tSão Paulo\n5\tuser4\tn4\tSão Paulo\n")
        );

        // A header selects the column.
        click(&mut h, g.header_rect(3).unwrap().center(), Modifiers::NONE);
        let selection = h.state().grid.selection().unwrap();
        assert_eq!(
            (selection.kind, selection.bounds(30, 4)),
            (SelectionKind::Columns, (0, 29, 3, 3))
        );

        // The corner and Ctrl+A select everything.
        click(&mut h, g.corner.center(), Modifiers::NONE);
        assert_eq!(h.state().grid.selection().unwrap().kind, SelectionKind::All);
        click(&mut h, g.cell_rect(0, 0).unwrap().center(), Modifiers::NONE);
        key(&mut h, Modifiers::COMMAND, Key::A);
        assert_eq!(h.state().grid.selection().unwrap().kind, SelectionKind::All);
    }

    #[test]
    fn the_keyboard_moves_and_extends_the_selection() {
        let mut h = harness(100);
        let g = geometry(&h);
        click(&mut h, g.cell_rect(0, 0).unwrap().center(), Modifiers::NONE);
        key(&mut h, Modifiers::NONE, Key::ArrowDown);
        key(&mut h, Modifiers::NONE, Key::ArrowRight);
        assert_eq!(
            h.state().grid.selection().unwrap().cursor,
            GridPos { row: 1, column: 1 }
        );
        key(&mut h, Modifiers::SHIFT, Key::ArrowDown);
        key(&mut h, Modifiers::SHIFT, Key::ArrowRight);
        assert_eq!(
            h.state().grid.selection().unwrap().bounds(100, 4),
            (1, 2, 1, 2)
        );
        // Ctrl+End goes to the last row and scrolls it into view.
        key(&mut h, Modifiers::COMMAND, Key::End);
        let selection = h.state().grid.selection().unwrap();
        assert_eq!(selection.cursor.row, 99);
        let g = geometry(&h);
        // The cursor stays in its column (2, after Shift+Right).
        assert_eq!(selection.cursor.column, 2);
        let last = g.cell_rect(99, 2).unwrap();
        assert!(
            g.body.contains_rect(last.shrink(1.0)),
            "{last:?} in {:?}",
            g.body
        );
        // Enter activates the cursor cell; so does a double click.
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(h.state().activated, Some(GridPos { row: 99, column: 2 }));
        key(&mut h, Modifiers::COMMAND, Key::Home);
        assert_eq!(h.state().grid.top_row(), 0.0);
        let g = geometry(&h);
        let cell = g.cell_rect(3, 2).unwrap().center();
        h.hover_at(cell);
        // Let the earlier click age out, or this would count as a triple click.
        h.run_steps(60);
        for _ in 0..2 {
            for pressed in [true, false] {
                h.event(Event::PointerButton {
                    pos: cell,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
                h.step();
            }
        }
        h.run_steps(1);
        assert_eq!(h.state().activated, Some(GridPos { row: 3, column: 2 }));
    }

    #[test]
    fn columns_are_resized_reordered_hidden_and_shown_again() {
        let mut h = harness(20);
        let g = geometry(&h);
        // Resize the first column by its header's right edge.
        let header = g.header_rect(0).unwrap();
        let edge = egui::pos2(header.right(), header.center().y);
        drag(&mut h, edge, edge + egui::vec2(60.0, 0.0));
        let width = h.state().grid.width(0);
        assert!(
            (width - (DEFAULT_COLUMN_WIDTH + 60.0)).abs() < 2.0,
            "{width}"
        );

        // Drag the "name" header onto "city": name becomes the last column.
        let g = geometry(&h);
        drag(
            &mut h,
            g.header_rect(1).unwrap().center(),
            g.header_rect(3).unwrap().center(),
        );
        assert_eq!(h.state().grid.visible_columns(), vec![0, 2, 3, 1]);

        // Hide "note" from its header's menu, then show everything again.
        let g = geometry(&h);
        let note = g.header_rect(1).unwrap().center();
        h.hover_at(note);
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos: note,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(2);
        h.get_by_label_contains("Hide Column").click();
        h.run_steps(2);
        assert_eq!(h.state().grid.visible_columns(), vec![0, 3, 1]);
        let g = geometry(&h);
        let cell = g.cell_rect(0, 0).unwrap().center();
        h.hover_at(cell);
        for pressed in [true, false] {
            h.event(Event::PointerButton {
                pos: cell,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(2);
        h.get_by_label("Show All Columns").click();
        h.run_steps(2);
        assert_eq!(h.state().grid.visible_columns(), vec![0, 2, 3, 1]);
    }

    #[test]
    fn a_million_rows_paint_only_what_is_visible() {
        let mut h = harness(1_000_000);
        let visible = h.state().painted;
        assert!(visible > 5 && visible < 20, "painted {visible} rows");

        // Drag the scroll bar thumb to the bottom: the last row shows,
        // with its number, and still only a screenful is painted.
        let g = geometry(&h);
        let bar_x = g.body.right() + SCROLL_BAR / 2.0;
        drag(
            &mut h,
            egui::pos2(bar_x, g.body.top() + 5.0),
            egui::pos2(bar_x, g.body.bottom() + 40.0),
        );
        let g = geometry(&h);
        let top = h.state().grid.top_row();
        assert!(top > 999_980.0, "top row {top}");
        let last = g.cell_rect(999_999, 0).unwrap();
        assert!(
            g.body.contains_rect(last.shrink(1.0)),
            "{last:?} in {:?}",
            g.body
        );
        assert!(h.state().painted < 20);

        // The wheel scrolls back up.
        h.hover_at(g.body.center());
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 30.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        });
        h.run_steps(30);
        assert!(
            h.state().grid.top_row() < top,
            "{} < {top}",
            h.state().grid.top_row()
        );
    }

    /// Frame cost while scrolling a million rows (layout, painting and
    /// tessellation, as in `phpide-editor`'s `editor_pipeline` bench). The
    /// 14.6 target is the editor's Phase 3 scroll numbers: 0.8 ms median,
    /// 1.13 ms worst; the hard limit is the 16.6 ms frame budget.
    ///
    /// Run: `cargo test --release -p phpide-ui data_grid_frame_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "measurement; run in release"]
    fn data_grid_frame_cost_scrolling_a_million_rows() {
        use std::time::{Duration, Instant};

        let ctx = egui::Context::default();
        install(&ctx, Theme::default());
        let source = Sample { rows: 1_000_000 };
        let mut grid = DataGridState::new();
        let mut time = 0.0;
        let mut frame = |grid: &mut DataGridState, events: Vec<Event>| -> Duration {
            time += 1.0 / 60.0;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let t0 = Instant::now();
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    DataGrid::new("bench", grid, &source).show(ui);
                });
            });
            let shapes = std::mem::take(&mut full.shapes);
            let primitives = ctx.tessellate(shapes, full.pixels_per_point);
            std::hint::black_box(primitives.len());
            t0.elapsed()
        };
        // Fonts apply from the next frame; warm the glyph cache.
        for _ in 0..5 {
            frame(
                &mut grid,
                vec![egui::Event::PointerMoved(egui::pos2(600.0, 400.0))],
            );
        }

        let report = |name: &str, mut samples: Vec<Duration>| {
            samples.sort();
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            let median = ms(samples[samples.len() / 2]);
            let worst = ms(*samples.last().unwrap());
            eprintln!("{name:<28} median {median:>6.3} ms   worst {worst:>6.3} ms");
            assert!(
                worst < 16.6,
                "{name}: worst frame {worst:.2} ms over budget"
            );
        };

        // Wheel scrolling, three lines per frame.
        let wheel: Vec<Duration> = (0..600)
            .map(|_| {
                frame(
                    &mut grid,
                    vec![Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0.0, -3.0),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                    }],
                )
            })
            .collect();
        assert!(
            grid.top_row() > 100.0,
            "the wheel scrolled to {}",
            grid.top_row()
        );
        report("wheel (3 lines/frame)", wheel);

        // Jumps across the whole table: every frame shows new rows.
        let jumps: Vec<Duration> = (0..600)
            .map(|i| {
                grid.scroll_to_top_row((i as f64 * 1_666.0) % 999_960.0);
                frame(&mut grid, Vec::new())
            })
            .collect();
        report("jumps (new rows each frame)", jumps);

        // Idle frames at the bottom of the table.
        grid.scroll_to_top_row(1e9);
        let idle: Vec<Duration> = (0..300).map(|_| frame(&mut grid, Vec::new())).collect();
        report("idle at row 999 999", idle);
    }

    #[test]
    fn selection_bounds_follow_the_kind() {
        let at = |row, column| GridPos { row, column };
        let cells = Selection {
            anchor: at(5, 3),
            cursor: at(2, 1),
            kind: SelectionKind::Cells,
        };
        assert_eq!(cells.bounds(10, 4), (2, 5, 1, 3));
        assert!(cells.contains(at(4, 2), 10, 4));
        assert!(!cells.contains(at(6, 2), 10, 4));
        let rows = Selection {
            kind: SelectionKind::Rows,
            ..cells
        };
        assert_eq!(rows.bounds(10, 4), (2, 5, 0, 3));
        let all = Selection {
            kind: SelectionKind::All,
            ..cells
        };
        assert_eq!(all.bounds(10, 4), (0, 9, 0, 3));
        // Hiding the last visible column is refused.
        let mut state = DataGridState::new();
        state.sync(2);
        state.hide_column(0);
        state.hide_column(1);
        assert_eq!(state.visible_columns(), vec![1]);
        state.move_column(0, 0);
        state.show_all_columns();
        state.move_column(1, 0);
        assert_eq!(state.visible_columns(), vec![1, 0]);
    }
}
