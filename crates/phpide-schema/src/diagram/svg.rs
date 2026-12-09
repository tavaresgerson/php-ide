//! The diagram as SVG (26.5, D25), written from the same geometry the IDE
//! draws: boxes, rows, key marks, the routed lines and their crow's feet.
//! Colors come from the caller (the active theme), as `#rrggbb`.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::geometry::{marks, route, row_y, Mark, Rect};
use super::{
    box_size, column_role, relations, visible_columns, ColumnRole, Detail, Metrics, Point,
};
use crate::model::Table;

/// The theme's colors for the export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgStyle {
    pub background: String,
    pub card: String,
    pub header: String,
    pub border: String,
    pub text: String,
    pub muted: String,
    pub line: String,
    pub primary_key: String,
    pub foreign_key: String,
}

/// Margin around the drawing.
const MARGIN: f32 = 32.0;

/// The whole diagram as an SVG document.
pub fn export(
    tables: &[Table],
    positions: &BTreeMap<String, Point>,
    detail: Detail,
    metrics: &Metrics,
    style: &SvgStyle,
) -> String {
    let rects: BTreeMap<&str, Rect> = tables
        .iter()
        .filter_map(|table| {
            let point = positions.get(&table.name)?;
            let (w, h) = box_size(table, detail, metrics);
            Some((table.name.as_str(), Rect::from_size(*point, w, h)))
        })
        .collect();
    let Some(bounds) = rects.values().copied().reduce(|a, b| a.union(&b)) else {
        return empty(style);
    };
    let (width, height) = (
        bounds.width() + MARGIN * 4.0,
        bounds.height() + MARGIN * 2.0,
    );
    let mut out = String::new();
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" \
         viewBox=\"{:.1} {:.1} {width:.1} {height:.1}\" font-family=\"Inter, sans-serif\">",
        bounds.min.x - MARGIN * 2.0,
        bounds.min.y - MARGIN,
    );
    let _ = writeln!(
        out,
        "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"100%\" height=\"100%\" fill=\"{}\"/>",
        bounds.min.x - MARGIN * 2.0,
        bounds.min.y - MARGIN,
        style.background
    );
    lines(&mut out, tables, &rects, detail, metrics, style);
    for table in tables {
        if let Some(rect) = rects.get(table.name.as_str()) {
            table_box(&mut out, table, rect, detail, metrics, style);
        }
    }
    out.push_str("</svg>\n");
    out
}

fn empty(style: &SvgStyle) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"80\">\
         <rect width=\"100%\" height=\"100%\" fill=\"{}\"/></svg>\n",
        style.background
    )
}

fn lines(
    out: &mut String,
    tables: &[Table],
    rects: &BTreeMap<&str, Rect>,
    detail: Detail,
    metrics: &Metrics,
    style: &SvgStyle,
) {
    let find = |name: &str| tables.iter().find(|table| table.name == name);
    for relation in relations(tables) {
        let (Some(child), Some(parent)) = (find(&relation.child), find(&relation.parent)) else {
            continue;
        };
        let (Some(child_rect), Some(parent_rect)) = (
            rects.get(child.name.as_str()),
            rects.get(parent.name.as_str()),
        ) else {
            continue;
        };
        let cy = row_y(
            child,
            detail,
            metrics,
            child_rect,
            relation.child_columns.first().map(String::as_str),
        );
        let py = row_y(
            parent,
            detail,
            metrics,
            parent_rect,
            relation.parent_columns.first().map(String::as_str),
        );
        let path = route(child_rect, cy, parent_rect, py);
        let points: Vec<String> = path
            .points
            .iter()
            .map(|p| format!("{:.1},{:.1}", p.x, p.y))
            .collect();
        let _ = writeln!(
            out,
            "<polyline points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.5\"/>",
            points.join(" "),
            style.line
        );
        for mark in marks(&path, &relation) {
            match mark {
                Mark::Line(a, b) => {
                    let _ = writeln!(
                        out,
                        "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\" stroke-width=\"1.5\"/>",
                        a.x, a.y, b.x, b.y, style.line
                    );
                }
                Mark::Circle(c, r) => {
                    let _ = writeln!(
                        out,
                        "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"{r:.1}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"1.5\"/>",
                        c.x, c.y, style.background, style.line
                    );
                }
            }
        }
    }
}

fn table_box(
    out: &mut String,
    table: &Table,
    rect: &Rect,
    detail: Detail,
    metrics: &Metrics,
    style: &SvgStyle,
) {
    let (x, y, w, h) = (rect.min.x, rect.min.y, rect.width(), rect.height());
    let _ = writeln!(
        out,
        "<g><rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"8\" fill=\"{}\" stroke=\"{}\"/>",
        style.card, style.border
    );
    let _ = writeln!(
        out,
        "<path d=\"M{x:.1},{:.1} v-{:.1} a8,8 0 0 1 8,-8 h{:.1} a8,8 0 0 1 8,8 v{:.1} z\" fill=\"{}\"/>",
        y + metrics.header,
        metrics.header - 8.0,
        w - 16.0,
        metrics.header - 8.0,
        style.header
    );
    let _ = writeln!(
        out,
        "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"13\" font-weight=\"600\" fill=\"{}\">{}</text>",
        x + metrics.padding,
        y + metrics.header / 2.0 + 4.5,
        style.text,
        escape(&table.name)
    );
    let (columns, hidden) = visible_columns(table, detail);
    for (at, column) in columns.iter().enumerate() {
        let row = y + metrics.header + at as f32 * metrics.row + metrics.row / 2.0;
        key_mark(
            out,
            column_role(table, column),
            Point::new(x + metrics.padding + 5.0, row),
            style,
        );
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"12.5\" fill=\"{}\">{}</text>\
             <text x=\"{:.1}\" y=\"{:.1}\" font-size=\"11.5\" font-family=\"JetBrains Mono, monospace\" \
             text-anchor=\"end\" fill=\"{}\">{}</text>",
            x + metrics.padding + 18.0,
            row + 4.0,
            style.text,
            escape(&column.name),
            x + w - metrics.padding,
            row + 4.0,
            style.muted,
            escape(&column.data_type)
        );
    }
    if hidden > 0 {
        let row = y + metrics.header + columns.len() as f32 * metrics.row + metrics.row / 2.0;
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" font-size=\"12\" fill=\"{}\">{hidden} more {}</text>",
            x + metrics.padding + 18.0,
            row + 4.0,
            style.muted,
            if hidden == 1 { "column" } else { "columns" }
        );
    }
    out.push_str("</g>\n");
}

/// A filled dot for a primary key, a hollow diamond for a foreign key.
fn key_mark(out: &mut String, role: ColumnRole, at: Point, style: &SvgStyle) {
    match role {
        ColumnRole::PrimaryKey => {
            let _ = writeln!(
                out,
                "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"3.5\" fill=\"{}\"/>",
                at.x, at.y, style.primary_key
            );
        }
        ColumnRole::ForeignKey => {
            let _ = writeln!(
                out,
                "<path d=\"M{:.1},{:.1} l4,4 l-4,4 l-4,-4 z\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.4\"/>",
                at.x,
                at.y - 4.0,
                style.foreign_key
            );
        }
        ColumnRole::Plain => {}
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
