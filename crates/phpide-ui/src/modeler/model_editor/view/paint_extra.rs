//! The rest of the canvas: areas behind the tables, sticky notes above
//! them, the marquee and the relationship being drawn, and the minimap.

use eframe::egui::{self, Align2, CornerRadius, FontId, Pos2, Stroke};
use phpide_schema::diagram::geometry::Rect;
use phpide_schema::diagram::Point;

use super::super::geometry::{Hit, AREA_LABEL};
use super::super::state::{Gesture, Item, ModelTab};
use super::paint::{model_color, Frame};
use crate::design::fonts;
use crate::modeler::diagram::canvas::Colors;

pub(crate) fn areas(painter: &egui::Painter, frame: &Frame) {
    let zoom = frame.tab.zoom;
    for group in &frame.tab.model().groups {
        let Some(rect) = frame.tab.area_rect(group.id) else {
            continue;
        };
        let on_screen = frame.screen_rect(&rect);
        if !on_screen.intersects(frame.clip) {
            continue;
        }
        let color = model_color(group.color.as_deref()).unwrap_or(frame.colors.accent);
        let selected = frame.tab.selection.contains(&Item::Area(group.id));
        let hovered = matches!(frame.hovered, Some(Hit::AreaLabel(id)) if *id == group.id);
        let radius = CornerRadius::same((12.0 * zoom).clamp(2.0, 16.0) as u8);
        painter.rect_filled(on_screen, radius, color.gamma_multiply(0.07));
        let stroke = if selected {
            Stroke::new(2.0, frame.colors.accent)
        } else {
            Stroke::new(1.0, color.gamma_multiply(if hovered { 0.9 } else { 0.45 }))
        };
        painter.rect_stroke(on_screen, radius, stroke, egui::StrokeKind::Inside);
        if zoom < 0.3 {
            continue;
        }
        let renaming = frame
            .tab
            .rename
            .as_ref()
            .is_some_and(|r| r.item == Item::Area(group.id));
        if !renaming {
            let label = Pos2::new(
                on_screen.min.x + 14.0 * zoom,
                on_screen.min.y + AREA_LABEL / 2.0 * zoom + 2.0 * zoom,
            );
            painter.text(
                label,
                Align2::LEFT_CENTER,
                &group.name,
                FontId::new(13.0 * zoom, fonts::family(fonts::UI_SEMIBOLD)),
                color,
            );
        }
    }
}

pub(crate) fn notes(painter: &egui::Painter, frame: &Frame) {
    let zoom = frame.tab.zoom;
    for note in &frame.tab.model().notes {
        let Some(rect) = frame.tab.note_rect(&note.name) else {
            continue;
        };
        let on_screen = frame.screen_rect(&rect);
        if !on_screen.intersects(frame.clip) {
            continue;
        }
        let color = model_color(note.color.as_deref()).unwrap_or(note_yellow(frame.dark));
        let selected = frame.tab.selection.contains(&Item::Note(note.id));
        let radius = CornerRadius::same((6.0 * zoom).clamp(1.0, 8.0) as u8);
        painter.rect_filled(on_screen, radius, frame.colors.card);
        painter.rect_filled(on_screen, radius, color.gamma_multiply(0.22));
        let fold =
            egui::Rect::from_min_size(on_screen.min, egui::vec2(on_screen.width(), 4.0 * zoom));
        painter.rect_filled(fold, radius, color);
        let stroke = if selected {
            Stroke::new(2.0, frame.colors.accent)
        } else {
            Stroke::new(1.0, color.gamma_multiply(0.6))
        };
        painter.rect_stroke(on_screen, radius, stroke, egui::StrokeKind::Inside);
        if zoom >= 0.4 {
            let inner = painter.with_clip_rect(on_screen.shrink(8.0 * zoom).intersect(frame.clip));
            let (text, tone) = if note.text.trim().is_empty() {
                ("Empty note", frame.colors.muted)
            } else {
                (note.text.as_str(), frame.colors.text)
            };
            let galley = painter.layout(
                text.to_string(),
                FontId::proportional(12.5 * zoom),
                tone,
                (on_screen.width() - 20.0 * zoom).max(10.0),
            );
            inner.galley(on_screen.min + egui::vec2(10.0, 12.0) * zoom, galley, tone);
        }
        if selected {
            let grip = on_screen.right_bottom() - egui::vec2(5.0, 5.0);
            painter.circle_filled(grip, 3.5, frame.colors.accent);
        }
    }
}

/// The default color of a sticky note.
fn note_yellow(dark: bool) -> egui::Color32 {
    let (on_dark, on_light) = crate::design::tokens::source_colors::YELLOW;
    if dark {
        on_dark
    } else {
        on_light
    }
}

pub(crate) fn gesture(painter: &egui::Painter, frame: &Frame) {
    match &frame.tab.gesture {
        Some(Gesture::Marquee { from, to }) => {
            let rect = egui::Rect::from_two_pos(frame.screen(*from), frame.screen(*to));
            painter.rect_filled(
                rect,
                CornerRadius::same(2),
                frame.colors.accent.gamma_multiply(0.08),
            );
            painter.rect_stroke(
                rect,
                CornerRadius::same(2),
                Stroke::new(1.0, frame.colors.accent),
                egui::StrokeKind::Inside,
            );
        }
        Some(Gesture::Link { table, column, to }) => {
            link(painter, frame, *table, column.as_deref(), *to)
        }
        None => {}
    }
}

fn link(painter: &egui::Painter, frame: &Frame, table: u32, column: Option<&str>, to: Point) {
    let tab = frame.tab;
    let Some(rect) = tab.table_rect(table) else {
        return;
    };
    let y = column
        .and_then(|c| tab.row_center(table, c))
        .unwrap_or(rect.min.y + tab.metrics.header / 2.0);
    let x = if to.x < rect.center().x {
        rect.min.x
    } else {
        rect.max.x
    };
    let from = frame.screen(Point::new(x, y));
    let end = frame.screen(to);
    let stroke = Stroke::new(2.0, frame.colors.accent);
    painter.extend(egui::Shape::dashed_line(&[from, end], stroke, 7.0, 5.0));
    painter.circle_filled(from, 4.0, frame.colors.accent);
    painter.circle_stroke(end, 5.0, stroke);
    if let Some(Hit::Table { id, .. }) = frame.hovered {
        if let Some(target) = tab.table_rect(*id) {
            let target = frame.screen_rect(&target).expand(3.0);
            painter.rect_stroke(
                target,
                CornerRadius::same(10),
                Stroke::new(2.0, frame.colors.accent),
                egui::StrokeKind::Outside,
            );
        }
    }
}

/// The minimap: tables as blocks, the view as a frame. Returns the map's
/// transform for clicks (`plane = min + (screen - rect.min) / scale`).
pub(crate) fn minimap(
    painter: &egui::Painter,
    tab: &ModelTab,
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
    let block = |r: Rect| egui::Rect::from_min_max(to(r.min), to(r.max));
    for group in &tab.model().groups {
        if let Some(r) = tab.area_rect(group.id) {
            let color = model_color(group.color.as_deref()).unwrap_or(colors.accent);
            inner.rect_filled(block(r), CornerRadius::same(2), color.gamma_multiply(0.15));
        }
    }
    for table in &tab.model().tables {
        if let Some(r) = tab.rect(&table.qualified()) {
            let fill = if tab.selection.contains(&Item::Table(table.id)) {
                colors.accent
            } else {
                model_color(table.header_color()).unwrap_or(colors.muted.gamma_multiply(0.55))
            };
            inner.rect_filled(block(r), CornerRadius::same(1), fill);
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
