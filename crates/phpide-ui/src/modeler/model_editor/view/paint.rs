//! Paints a model: the dot grid, the areas behind, the lines with their
//! crow's feet, the tables and, on top, the sticky notes and the gesture
//! in progress. Only what is in sight is drawn; small zooms draw less.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Stroke};
use phpide_icons::IconId;
use phpide_schema::dbmodel::ModelTable;
use phpide_schema::diagram::geometry::{marks, Mark, Rect};
use phpide_schema::diagram::{column_role, visible_columns, ColumnRole, Point};

use super::super::geometry::{Hit, TablePart, HANDLE};
use super::super::state::{Item, Line, ModelTab, Tool};
use super::colors::Colors;
use crate::design::components::paint_icon;
use crate::design::fonts;

/// Where and how to paint.
pub(crate) struct Frame<'a> {
    pub(crate) tab: &'a ModelTab,
    /// The screen point of the canvas's top-left corner.
    pub(crate) origin: Pos2,
    pub(crate) clip: egui::Rect,
    pub(crate) hovered: Option<&'a Hit>,
    pub(crate) colors: Colors,
    /// The color of the dark or light theme for a swatch.
    pub(crate) dark: bool,
    /// The dot grid (off in exports).
    pub(crate) grid: bool,
    /// The background (off in a transparent PNG).
    pub(crate) fill: bool,
}

impl Frame<'_> {
    pub(crate) fn screen(&self, point: Point) -> Pos2 {
        let (x, y) = self.tab.to_screen(point);
        Pos2::new(self.origin.x + x, self.origin.y + y)
    }

    pub(crate) fn screen_rect(&self, rect: &Rect) -> egui::Rect {
        egui::Rect::from_min_max(self.screen(rect.min), self.screen(rect.max))
    }

    fn zoom(&self) -> f32 {
        self.tab.zoom
    }
}

/// A color written in the model (`#rrggbb`).
pub(crate) fn model_color(text: Option<&str>) -> Option<Color32> {
    text.and_then(crate::design::tokens::parse_hex_color)
}

pub(crate) fn paint(painter: &egui::Painter, frame: &Frame) {
    let painter = painter.with_clip_rect(frame.clip);
    if frame.fill {
        painter.rect_filled(frame.clip, CornerRadius::ZERO, frame.colors.background);
    }
    if frame.grid {
        dots(&painter, frame);
    }
    super::paint_extra::areas(&painter, frame);
    for line in &frame.tab.relations {
        relation(&painter, frame, line);
    }
    for table in &frame.tab.model().tables {
        if let Some(rect) = frame.tab.rect(&table.qualified()) {
            let on_screen = frame.screen_rect(&rect);
            if on_screen.expand(HANDLE * 2.0).intersects(frame.clip) {
                table_box(&painter, frame, table, on_screen);
            }
        }
    }
    super::paint_extra::notes(&painter, frame);
    super::paint_extra::gesture(&painter, frame);
}

/// A quiet dot every 24 points of the plane.
fn dots(painter: &egui::Painter, frame: &Frame) {
    let zoom = frame.zoom();
    if zoom < 0.35 {
        return;
    }
    let step = 24.0 * zoom;
    let start_x = frame.origin.x - (frame.tab.pan.x * zoom).rem_euclid(step);
    let start_y = frame.origin.y - (frame.tab.pan.y * zoom).rem_euclid(step);
    let mut y = start_y;
    while y < frame.clip.max.y {
        let mut x = start_x;
        while x < frame.clip.max.x {
            painter.circle_filled(Pos2::new(x, y), 1.0, frame.colors.dot);
            x += step;
        }
        y += step;
    }
}

/// Whether `item` is selected or under the pointer.
fn lit(frame: &Frame, item: Item) -> (bool, bool) {
    let selected = frame.tab.selection.contains(&item);
    let hovered = match (frame.hovered, item) {
        (Some(Hit::Line(hit)), item) => *hit == item,
        (Some(Hit::Table { id, .. }), Item::Table(t)) => *id == t,
        _ => false,
    };
    (selected, hovered)
}

fn relation(painter: &egui::Painter, frame: &Frame, line: &Line) {
    let Some(route) = frame.tab.route_of(line) else {
        return;
    };
    let points: Vec<Pos2> = route.points.iter().map(|p| frame.screen(*p)).collect();
    let extent = points
        .iter()
        .fold(egui::Rect::NOTHING, |r, p| {
            r.union(egui::Rect::from_pos(*p))
        })
        .expand(48.0);
    if !extent.intersects(frame.clip) {
        return;
    }
    let (selected, hovered) = lit(frame, line.item);
    let near_selected_table = frame.tab.selection.iter().any(|item| match item {
        Item::Table(id) => frame
            .tab
            .name_of(*id)
            .is_some_and(|n| n == line.relation.child || n == line.relation.parent),
        _ => false,
    });
    let custom = line_color(frame, line.item);
    let color = if selected || hovered {
        frame.colors.accent
    } else if near_selected_table {
        frame.colors.accent.gamma_multiply(0.8)
    } else {
        custom.unwrap_or(frame.colors.line.gamma_multiply(0.75))
    };
    let width = if selected {
        2.25
    } else if hovered {
        1.75
    } else {
        1.25
    };
    let stroke = Stroke::new(width * frame.zoom().clamp(0.6, 1.4), color);
    if matches!(line.item, Item::ManyToMany(_)) {
        let dashes = egui::Shape::dashed_line(&points, stroke, 6.0, 4.0);
        painter.extend(dashes);
    } else {
        painter.add(egui::Shape::line(points, stroke));
    }
    for mark in marks(&route, &line.relation) {
        match mark {
            Mark::Line(a, b) => {
                painter.line_segment([frame.screen(a), frame.screen(b)], stroke);
            }
            Mark::Circle(center, radius) => {
                painter.circle(
                    frame.screen(center),
                    radius * frame.zoom(),
                    frame.colors.background,
                    stroke,
                );
            }
        }
    }
}

fn line_color(frame: &Frame, item: Item) -> Option<Color32> {
    let model = frame.tab.model();
    match item {
        Item::Relation(id) => model_color(model.refs.iter().find(|s| s.id == id)?.color.as_deref()),
        Item::ManyToMany(id) => model_color(
            model
                .many_to_many
                .iter()
                .find(|m| m.id == id)?
                .color
                .as_deref(),
        ),
        _ => None,
    }
}

fn table_box(painter: &egui::Painter, frame: &Frame, table: &ModelTable, rect: egui::Rect) {
    let zoom = frame.zoom();
    let (selected, hovered) = lit(frame, Item::Table(table.id));
    let radius = CornerRadius::same((8.0 * zoom).clamp(1.0, 12.0) as u8);
    if selected {
        painter.rect_filled(
            rect.expand(4.0),
            CornerRadius::same(radius.nw.saturating_add(4)),
            frame.colors.accent.gamma_multiply(0.18),
        );
    }
    painter.rect_filled(rect, radius, frame.colors.card);
    let header_height = frame.tab.metrics.header * zoom;
    let header = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), header_height));
    let top = CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    };
    let tint = model_color(table.header_color());
    painter.rect_filled(header, top, frame.colors.header);
    if let Some(tint) = tint {
        painter.rect_filled(header, top, tint.gamma_multiply(0.16));
        let bar =
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 3.0 * zoom.max(0.6)));
        painter.rect_filled(bar, top, tint);
    }
    let collapsed = frame.tab.layout.collapsed.contains(&table.qualified());
    if !collapsed {
        painter.line_segment(
            [header.left_bottom(), header.right_bottom()],
            Stroke::new(1.0, frame.colors.border.gamma_multiply(0.6)),
        );
    }
    let border = if selected {
        Stroke::new(2.0, frame.colors.accent)
    } else if hovered {
        Stroke::new(1.25, frame.colors.accent.gamma_multiply(0.6))
    } else {
        Stroke::new(1.0, frame.colors.border)
    };
    painter.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
    let inner = painter.with_clip_rect(rect.shrink(1.0).intersect(frame.clip));
    title(&inner, frame, table, header, collapsed);
    if !collapsed {
        rows(&inner, frame, table, rect);
        handles(painter, frame, table, rect);
    }
}

fn title(
    painter: &egui::Painter,
    frame: &Frame,
    table: &ModelTable,
    header: egui::Rect,
    collapsed: bool,
) {
    let zoom = frame.zoom();
    let pad = frame.tab.metrics.padding * zoom;
    let renaming = frame
        .tab
        .rename
        .as_ref()
        .is_some_and(|r| r.item == Item::Table(table.id));
    let icon = egui::Rect::from_center_size(
        Pos2::new(header.min.x + pad + 7.0 * zoom, header.center().y),
        egui::vec2(14.0 * zoom, 14.0 * zoom),
    );
    if zoom >= 0.3 {
        paint_icon(painter, icon, IconId::Table, frame.colors.muted);
    }
    if !renaming {
        let font = FontId::new((13.5 * zoom).max(1.0), fonts::family(fonts::UI_SEMIBOLD));
        painter.text(
            Pos2::new(icon.max.x + 6.0 * zoom, header.center().y),
            Align2::LEFT_CENTER,
            table.qualified(),
            font,
            frame.colors.text,
        );
    }
    if collapsed && zoom >= 0.45 {
        let count = table.table.columns.len();
        painter.text(
            Pos2::new(header.max.x - pad, header.center().y),
            Align2::RIGHT_CENTER,
            format!("{count}"),
            FontId::proportional(11.5 * zoom),
            frame.colors.muted,
        );
    }
}

/// The column rows; below 45% only a faint bar per row.
fn rows(painter: &egui::Painter, frame: &Frame, table: &ModelTable, rect: egui::Rect) {
    let tab = frame.tab;
    let zoom = frame.zoom();
    let metrics = &tab.metrics;
    let (columns, hidden) = visible_columns(&table.table, tab.layout.detail);
    let pad = metrics.padding * zoom;
    let hovered_column = match frame.hovered {
        Some(Hit::Table {
            id,
            part: TablePart::Column(c) | TablePart::Handle(c),
        }) if *id == table.id => Some(c.as_str()),
        _ => None,
    };
    for (at, column) in columns.iter().enumerate() {
        let top = rect.min.y + (metrics.header + at as f32 * metrics.row) * zoom;
        let row = egui::Rect::from_min_size(
            Pos2::new(rect.min.x, top),
            egui::vec2(rect.width(), metrics.row * zoom),
        );
        if zoom < 0.45 {
            let bar = egui::Rect::from_min_size(
                Pos2::new(rect.min.x + pad, row.center().y - 2.0 * zoom),
                egui::vec2(rect.width() * 0.6, 4.0 * zoom),
            );
            painter.rect_filled(
                bar,
                CornerRadius::ZERO,
                frame.colors.muted.gamma_multiply(0.35),
            );
            continue;
        }
        if hovered_column == Some(column.name.as_str()) {
            painter.rect_filled(
                row,
                CornerRadius::ZERO,
                frame.colors.accent.gamma_multiply(0.08),
            );
        }
        column_row(painter, frame, table, column, row);
    }
    if hidden > 0 && zoom >= 0.45 {
        let y = rect.min.y
            + (metrics.header + columns.len() as f32 * metrics.row + metrics.row / 2.0) * zoom;
        let text = format!(
            "{hidden} more {}",
            if hidden == 1 { "column" } else { "columns" }
        );
        painter.text(
            Pos2::new(rect.min.x + pad + 18.0 * zoom, y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(12.0 * zoom),
            frame.colors.muted,
        );
    }
}

/// One column's row: its key icon, its name and its type.
fn column_row(
    painter: &egui::Painter,
    frame: &Frame,
    table: &ModelTable,
    column: &phpide_schema::Column,
    row: egui::Rect,
) {
    let zoom = frame.zoom();
    let pad = frame.tab.metrics.padding * zoom;
    let y = row.center().y;
    let icon = egui::Rect::from_center_size(
        Pos2::new(row.min.x + pad + 6.0 * zoom, y),
        egui::vec2(12.0 * zoom, 12.0 * zoom),
    );
    match column_role(&table.table, column) {
        ColumnRole::PrimaryKey => paint_icon(painter, icon, IconId::Key, frame.colors.primary_key),
        ColumnRole::ForeignKey => paint_icon(painter, icon, IconId::Link, frame.colors.foreign_key),
        ColumnRole::Plain => {}
    }
    painter.text(
        Pos2::new(icon.max.x + 6.0 * zoom, y),
        Align2::LEFT_CENTER,
        &column.name,
        FontId::proportional(12.5 * zoom),
        frame.colors.text,
    );
    let is_enum = frame.tab.model().enum_for(&column.data_type).is_some();
    // A nullable column's type ends in `?`, as in most schema languages.
    let mut type_text = column.data_type.clone();
    if column.nullable {
        type_text.push('?');
    }
    painter.text(
        Pos2::new(row.max.x - pad, y),
        Align2::RIGHT_CENTER,
        type_text,
        FontId::monospace(11.5 * zoom),
        if is_enum {
            frame.colors.foreign_key
        } else {
            frame.colors.muted
        },
    );
}

/// The connection handles of the hovered table's rows: drag one onto
/// another table to relate them.
fn handles(painter: &egui::Painter, frame: &Frame, table: &ModelTable, rect: egui::Rect) {
    let tab = frame.tab;
    let shown = matches!(frame.hovered, Some(Hit::Table { id, .. }) if *id == table.id)
        && matches!(tab.tool, Tool::Select | Tool::Relation)
        && tab.gesture.is_none()
        && frame.zoom() >= 0.45;
    if !shown {
        return;
    }
    let hot = match frame.hovered {
        Some(Hit::Table {
            part: TablePart::Handle(c),
            ..
        }) => Some(c.as_str()),
        _ => None,
    };
    for column in tab.shown_columns(table.id) {
        let Some(y) = tab.row_center(table.id, &column) else {
            continue;
        };
        let y = frame.screen(Point::new(0.0, y)).y;
        for x in [rect.min.x, rect.max.x] {
            let active = hot == Some(column.as_str());
            let radius = if active { HANDLE + 1.0 } else { HANDLE - 1.5 };
            painter.circle(
                Pos2::new(x, y),
                radius,
                if active {
                    frame.colors.accent
                } else {
                    frame.colors.card
                },
                Stroke::new(1.5, frame.colors.accent),
            );
        }
    }
}
