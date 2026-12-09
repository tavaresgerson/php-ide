//! The model as a picture (40.2): its tables at their places, with the
//! areas around them and the sticky notes, as SVG — for the export and
//! for the documentation.

use std::collections::BTreeMap;

use super::layout::{ModelLayout, AREA_LABEL, AREA_MARGIN};
use super::Model;
use crate::diagram::geometry::Rect;
use crate::diagram::svg::{export_with, Backdrop, SvgStyle};
use crate::diagram::{Metrics, Point};
use crate::model::Table;

/// The tables under their qualified names, their keys pointing at them.
fn tables(model: &Model) -> Vec<Table> {
    model
        .tables
        .iter()
        .map(|t| {
            let mut table = t.table.clone();
            table.name = t.qualified();
            for key in &mut table.foreign_keys {
                if let Some(parent) = model.parent_of(t, key) {
                    key.referenced_table = parent;
                    key.referenced_schema = None;
                }
            }
            table
        })
        .collect()
}

/// The areas and notes, from the places of the tables.
fn backdrops(model: &Model, layout: &ModelLayout) -> Vec<Backdrop> {
    let sizes = layout.sizes(model);
    let rect_of = |name: &String| {
        let at = layout.positions.get(name)?;
        let (w, h) = sizes.get(name)?;
        Some(Rect::from_size(*at, *w, *h))
    };
    let mut found: Vec<Backdrop> = model
        .groups
        .iter()
        .filter_map(|group| {
            let inner = group
                .tables
                .iter()
                .filter_map(rect_of)
                .reduce(|a, b| a.union(&b))?;
            Some(area(inner, group.name.clone(), group.color.clone()))
        })
        .collect();
    // Notes not placed yet go to the right of the tables, as the canvas
    // puts them.
    let right = layout
        .positions
        .keys()
        .filter_map(rect_of)
        .reduce(|a, b| a.union(&b))
        .map_or(Point::new(0.0, 0.0), |b| {
            Point::new(b.max.x + 48.0, b.min.y)
        });
    for (at, note) in model.notes.iter().enumerate() {
        let rect = match layout.notes.get(&note.name) {
            Some(b) => Rect::from_size(Point::new(b.x, b.y), b.width, b.height),
            None => Rect::from_size(
                Point::new(right.x, right.y + at as f32 * 160.0),
                220.0,
                132.0,
            ),
        };
        found.push(Backdrop {
            rect,
            title: String::new(),
            text: note.text.clone(),
            color: note.color.clone().or_else(|| Some("#e0b62e".into())),
            note: true,
        });
    }
    found
}

/// An area around its tables' boxes, with room for its label.
fn area(inner: Rect, title: String, color: Option<String>) -> Backdrop {
    let rect = Rect {
        min: Point::new(
            inner.min.x - AREA_MARGIN,
            inner.min.y - AREA_MARGIN - AREA_LABEL,
        ),
        max: Point::new(inner.max.x + AREA_MARGIN, inner.max.y + AREA_MARGIN),
    };
    Backdrop {
        rect,
        title,
        text: String::new(),
        color,
        note: false,
    }
}

/// The model as an SVG document, in `style`'s colors.
pub fn svg(model: &Model, layout: &ModelLayout, style: &SvgStyle) -> String {
    let positions: BTreeMap<String, Point> = layout.positions.clone();
    export_with(
        &tables(model),
        &positions,
        (layout.detail, &Metrics::default()),
        style,
        &backdrops(model, layout),
    )
}
