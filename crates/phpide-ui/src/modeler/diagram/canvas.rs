//! Paints a diagram: the dot grid, the routed lines with their crow's
//! feet, and the boxes. Only what is in sight is drawn, and small zooms
//! draw less (no row text below 45%), so hundreds of tables stay fluid.
//! With a focus (the hovered or selected table) its neighborhood is drawn
//! in the accent color and the rest steps back.

use std::collections::HashSet;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Stroke};
use phpide_icons::IconId;
use phpide_schema::diagram::geometry::{marks, route, row_y, Mark, Rect};
use phpide_schema::diagram::{column_role, visible_columns, ColumnRole, Point, Relation};
use phpide_schema::Table;

use super::state::DiagramTab;
use crate::design::components::paint_icon;
use crate::design::{fonts, Theme};

/// Colors of the canvas, from the theme.
#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) background: Color32,
    pub(crate) dot: Color32,
    pub(crate) card: Color32,
    pub(crate) header: Color32,
    pub(crate) border: Color32,
    pub(crate) text: Color32,
    pub(crate) muted: Color32,
    pub(crate) line: Color32,
    pub(crate) accent: Color32,
    pub(crate) primary_key: Color32,
    pub(crate) foreign_key: Color32,
}

impl Colors {
    pub(crate) fn of(theme: &Theme) -> Self {
        let p = theme.palette;
        Colors {
            background: p.bg_editor,
            dot: p.border_subtle,
            card: p.bg_elevated,
            header: p.bg_panel,
            border: p.border_strong,
            text: p.text_primary,
            muted: p.text_muted,
            line: p.text_secondary,
            accent: p.accent,
            primary_key: p.warning,
            foreign_key: p.info,
        }
    }
}

/// Where and how to paint.
pub(crate) struct Frame<'a> {
    pub(crate) tab: &'a DiagramTab,
    /// The screen point of the canvas's top-left corner.
    pub(crate) origin: Pos2,
    pub(crate) clip: egui::Rect,
    /// The hovered or selected table: its neighborhood stands out.
    pub(crate) focus: Option<&'a str>,
    pub(crate) colors: Colors,
    /// The dot grid (off in exports).
    pub(crate) grid: bool,
}

impl Frame<'_> {
    fn screen(&self, point: Point) -> Pos2 {
        let tab = self.tab;
        Pos2::new(
            self.origin.x + (point.x - tab.pan.x) * tab.zoom,
            self.origin.y + (point.y - tab.pan.y) * tab.zoom,
        )
    }

    fn screen_rect(&self, rect: &Rect) -> egui::Rect {
        egui::Rect::from_min_max(self.screen(rect.min), self.screen(rect.max))
    }
}

pub(crate) fn paint(painter: &egui::Painter, frame: &Frame) {
    let painter = painter.with_clip_rect(frame.clip);
    painter.rect_filled(frame.clip, CornerRadius::ZERO, frame.colors.background);
    if frame.grid {
        dots(&painter, frame);
    }
    let near: HashSet<&str> = frame
        .focus
        .map(|name| frame.tab.neighborhood(name).into_iter().collect())
        .unwrap_or_default();
    for relation in &frame.tab.relations {
        line(&painter, frame, relation);
    }
    for table in &frame.tab.tables {
        let Some(rect) = frame.tab.rect(&table.name) else {
            continue;
        };
        let on_screen = frame.screen_rect(&rect);
        if on_screen.intersects(frame.clip) {
            let dim = frame.focus.is_some() && !near.contains(table.name.as_str());
            table_box(&painter, frame, table, on_screen, dim);
        }
    }
}

/// A quiet dot every 24 points of the plane.
fn dots(painter: &egui::Painter, frame: &Frame) {
    let zoom = frame.tab.zoom;
    if zoom < 0.35 {
        return;
    }
    let step = 24.0 * zoom;
    let start_x = frame.origin.x - (frame.tab.pan.x * zoom).rem_euclid(step);
    let start_y = frame.origin.y - (frame.tab.pan.y * zoom).rem_euclid(step);
    let color = frame.colors.dot;
    let mut y = start_y;
    while y < frame.clip.max.y {
        let mut x = start_x;
        while x < frame.clip.max.x {
            painter.circle_filled(Pos2::new(x, y), 1.0, color);
            x += step;
        }
        y += step;
    }
}

fn line(painter: &egui::Painter, frame: &Frame, relation: &Relation) {
    let tab = frame.tab;
    let (Some(child), Some(parent)) = (tab.table(&relation.child), tab.table(&relation.parent))
    else {
        return;
    };
    let (Some(child_rect), Some(parent_rect)) = (tab.rect(&child.name), tab.rect(&parent.name))
    else {
        return;
    };
    let extent = frame
        .screen_rect(&child_rect.union(&parent_rect))
        .expand(48.0 * tab.zoom);
    if !extent.intersects(frame.clip) {
        return;
    }
    let detail = tab.file.detail;
    let cy = row_y(
        child,
        detail,
        &tab.metrics,
        &child_rect,
        relation.child_columns.first().map(String::as_str),
    );
    let py = row_y(
        parent,
        detail,
        &tab.metrics,
        &parent_rect,
        relation.parent_columns.first().map(String::as_str),
    );
    let path = route(&child_rect, cy, &parent_rect, py);
    let lit = frame.focus == Some(relation.child.as_str())
        || frame.focus == Some(relation.parent.as_str());
    let color = match (frame.focus.is_some(), lit) {
        (_, true) => frame.colors.accent,
        (true, false) => frame.colors.line.gamma_multiply(0.25),
        (false, _) => frame.colors.line.gamma_multiply(0.8),
    };
    let stroke = Stroke::new(
        if lit { 2.0 } else { 1.25 } * tab.zoom.clamp(0.6, 1.4),
        color,
    );
    let points: Vec<Pos2> = path.points.iter().map(|p| frame.screen(*p)).collect();
    painter.add(egui::Shape::line(points, stroke));
    for mark in marks(&path, relation) {
        match mark {
            Mark::Line(a, b) => {
                painter.line_segment([frame.screen(a), frame.screen(b)], stroke);
            }
            Mark::Circle(center, radius) => {
                let at = frame.screen(center);
                painter.circle(at, radius * tab.zoom, frame.colors.background, stroke);
            }
        }
    }
}

fn table_box(painter: &egui::Painter, frame: &Frame, table: &Table, rect: egui::Rect, dim: bool) {
    let tab = frame.tab;
    let zoom = tab.zoom;
    let fade = |color: Color32| {
        if dim {
            color.gamma_multiply(0.35)
        } else {
            color
        }
    };
    let selected = tab.selected.as_deref() == Some(table.name.as_str());
    let radius = CornerRadius::same((8.0 * zoom).clamp(1.0, 12.0) as u8);
    painter.rect_filled(rect, radius, fade(frame.colors.card));
    let header = egui::Rect::from_min_size(
        rect.min,
        egui::vec2(rect.width(), tab.metrics.header * zoom),
    );
    let top = CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    };
    painter.rect_filled(header, top, fade(frame.colors.header));
    painter.line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0, fade(frame.colors.border.gamma_multiply(0.6))),
    );
    let border = if selected {
        Stroke::new(2.0, frame.colors.accent)
    } else {
        Stroke::new(1.0, fade(frame.colors.border))
    };
    painter.rect_stroke(rect, radius, border, egui::StrokeKind::Inside);
    let inner = painter.with_clip_rect(rect.shrink(1.0).intersect(frame.clip));
    let pad = tab.metrics.padding * zoom;
    let title = FontId::new((13.5 * zoom).max(1.0), fonts::family(fonts::UI_SEMIBOLD));
    let icon = egui::Rect::from_center_size(
        Pos2::new(rect.min.x + pad + 7.0 * zoom, header.center().y),
        egui::vec2(14.0 * zoom, 14.0 * zoom),
    );
    if zoom >= 0.3 {
        paint_icon(&inner, icon, IconId::Table, fade(frame.colors.muted));
    }
    inner.text(
        Pos2::new(icon.max.x + 6.0 * zoom, header.center().y),
        Align2::LEFT_CENTER,
        &table.name,
        title,
        fade(frame.colors.text),
    );
    rows(&inner, frame, table, rect, &fade);
}

/// The column rows; below 45% only a faint bar per row.
fn rows(
    painter: &egui::Painter,
    frame: &Frame,
    table: &Table,
    rect: egui::Rect,
    fade: &dyn Fn(Color32) -> Color32,
) {
    let tab = frame.tab;
    let zoom = tab.zoom;
    let metrics = &tab.metrics;
    let (columns, hidden) = visible_columns(table, tab.file.detail);
    let pad = metrics.padding * zoom;
    let name_font = FontId::proportional(12.5 * zoom);
    let type_font = FontId::monospace(11.5 * zoom);
    for (at, column) in columns.iter().enumerate() {
        let y = rect.min.y + (metrics.header + at as f32 * metrics.row + metrics.row / 2.0) * zoom;
        if zoom < 0.45 {
            let bar = egui::Rect::from_min_size(
                Pos2::new(rect.min.x + pad, y - 2.0 * zoom),
                egui::vec2(rect.width() * 0.6, 4.0 * zoom),
            );
            painter.rect_filled(
                bar,
                CornerRadius::ZERO,
                fade(frame.colors.muted.gamma_multiply(0.35)),
            );
            continue;
        }
        let role = column_role(table, column);
        let icon = egui::Rect::from_center_size(
            Pos2::new(rect.min.x + pad + 6.0 * zoom, y),
            egui::vec2(12.0 * zoom, 12.0 * zoom),
        );
        match role {
            ColumnRole::PrimaryKey => {
                paint_icon(painter, icon, IconId::Key, fade(frame.colors.primary_key))
            }
            ColumnRole::ForeignKey => {
                paint_icon(painter, icon, IconId::Link, fade(frame.colors.foreign_key))
            }
            ColumnRole::Plain => {}
        }
        painter.text(
            Pos2::new(icon.max.x + 6.0 * zoom, y),
            Align2::LEFT_CENTER,
            &column.name,
            name_font.clone(),
            fade(frame.colors.text),
        );
        painter.text(
            Pos2::new(rect.max.x - pad, y),
            Align2::RIGHT_CENTER,
            &column.data_type,
            type_font.clone(),
            fade(frame.colors.muted),
        );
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
            fade(frame.colors.muted),
        );
    }
}

/// The minimap: every box as a block, the view as a frame. Returns the
/// map's transform for clicks (`plane = min + (screen - rect.min) / scale`).
pub(crate) fn minimap(
    painter: &egui::Painter,
    tab: &DiagramTab,
    rect: egui::Rect,
    view: egui::Rect,
    colors: &Colors,
) -> Option<(Point, f32)> {
    let bounds = tab.bounds()?;
    let scale =
        ((rect.width() - 12.0) / bounds.width()).min((rect.height() - 12.0) / bounds.height());
    let offset = egui::vec2(
        (rect.width() - bounds.width() * scale) / 2.0,
        (rect.height() - bounds.height() * scale) / 2.0,
    );
    let to = |p: Point| {
        rect.min + offset + egui::vec2((p.x - bounds.min.x) * scale, (p.y - bounds.min.y) * scale)
    };
    painter.rect(
        rect,
        CornerRadius::same(6),
        colors.card.gamma_multiply(0.94),
        Stroke::new(1.0, colors.border),
        egui::StrokeKind::Inside,
    );
    let inner = painter.with_clip_rect(rect.shrink(1.0));
    for table in &tab.tables {
        if let Some(r) = tab.rect(&table.name) {
            let selected = tab.selected.as_deref() == Some(table.name.as_str());
            let fill = if selected {
                colors.accent
            } else {
                colors.muted.gamma_multiply(0.55)
            };
            inner.rect_filled(
                egui::Rect::from_min_max(to(r.min), to(r.max)),
                CornerRadius::same(1),
                fill,
            );
        }
    }
    let plane_min = tab.to_plane(0.0, 0.0);
    let plane_max = tab.to_plane(view.width(), view.height());
    let frame = egui::Rect::from_min_max(to(plane_min), to(plane_max));
    inner.rect_stroke(
        frame,
        CornerRadius::same(2),
        Stroke::new(1.5, colors.accent),
        egui::StrokeKind::Inside,
    );
    Some((
        Point::new(
            bounds.min.x - offset.x / scale,
            bounds.min.y - offset.y / scale,
        ),
        scale,
    ))
}
