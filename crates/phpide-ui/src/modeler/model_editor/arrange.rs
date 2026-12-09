//! The edits of a model tab that arrange what is there (38.4): the grid
//! that drags and new items snap to, aligning and spacing tables, coloring
//! items and collapsing tables to their header. Each is one undo step.

use std::collections::BTreeMap;

use phpide_schema::dbmodel::layout::ModelLayout;
use phpide_schema::diagram::Point;

use super::state::{Item, ModelTab};
use super::update::Align;

/// Half the spacing of the canvas's dots: drags and new items land on it;
/// the arrow keys still move in finer steps.
pub(crate) const GRID: f32 = 12.0;

/// A point on the grid.
pub(crate) fn on_grid(point: Point) -> Point {
    Point::new(
        (point.x / GRID).round() * GRID,
        (point.y / GRID).round() * GRID,
    )
}

impl ModelTab {
    /// Puts the dragged tables and notes on the grid, in the drag's step.
    pub(super) fn snap_selection(&mut self) {
        let mut names: Vec<String> = self
            .selected_tables()
            .into_iter()
            .filter_map(|id| self.name_of(id))
            .collect();
        for group in &self.model().groups {
            if self.selection.contains(&Item::Area(group.id)) {
                names.extend(group.tables.iter().cloned());
            }
        }
        for name in &names {
            if let Some(point) = self.layout.positions.get_mut(name) {
                *point = on_grid(*point);
            }
        }
        let notes: Vec<String> = self
            .model()
            .notes
            .iter()
            .filter(|n| self.selection.contains(&Item::Note(n.id)))
            .map(|n| n.name.clone())
            .collect();
        for name in &notes {
            if let Some(note) = self.layout.notes.get_mut(name) {
                let snapped = on_grid(Point::new(note.x, note.y));
                (note.x, note.y) = (snapped.x, snapped.y);
            }
        }
    }

    pub(super) fn align(&mut self, how: Align) {
        let names: Vec<String> = self
            .selected_tables()
            .into_iter()
            .filter_map(|id| self.name_of(id))
            .collect();
        if names.len() < 2 {
            return;
        }
        let sizes = self.sizes.clone();
        self.change(|_, layout| align_boxes(layout, &sizes, &names, how));
    }

    pub(super) fn color(&mut self, color: Option<String>) {
        let selection = self.selection.clone();
        self.change(|model, _| {
            for item in &selection {
                match *item {
                    Item::Table(id) => {
                        if let Some(t) = model.tables.iter_mut().find(|t| t.id == id) {
                            t.color = color.clone();
                        }
                    }
                    Item::Area(id) => {
                        if let Some(g) = model.groups.iter_mut().find(|g| g.id == id) {
                            g.color = color.clone();
                        }
                    }
                    Item::Note(id) => {
                        if let Some(n) = model.notes.iter_mut().find(|n| n.id == id) {
                            n.color = color.clone();
                        }
                    }
                    Item::Relation(id) => {
                        if let Some(s) = model.refs.iter_mut().find(|s| s.id == id) {
                            s.color = color.clone();
                        }
                    }
                    Item::ManyToMany(_) | Item::Enum(_) => {}
                }
            }
        });
    }

    pub(super) fn toggle_collapse(&mut self, id: u32) {
        let Some(name) = self.name_of(id) else {
            return;
        };
        self.change(|_, layout| {
            if !layout.collapsed.remove(&name) {
                layout.collapsed.insert(name);
            }
        });
    }
}

/// Lines up boxes by an edge, or spaces them evenly.
fn align_boxes(
    layout: &mut ModelLayout,
    sizes: &BTreeMap<String, (f32, f32)>,
    names: &[String],
    how: Align,
) {
    let boxes: Vec<(String, Point, (f32, f32))> = names
        .iter()
        .filter_map(|n| Some((n.clone(), *layout.positions.get(n)?, *sizes.get(n)?)))
        .collect();
    let min_x = boxes.iter().map(|b| b.1.x).fold(f32::MAX, f32::min);
    let min_y = boxes.iter().map(|b| b.1.y).fold(f32::MAX, f32::min);
    let max_x = boxes
        .iter()
        .map(|b| b.1.x + b.2 .0)
        .fold(f32::MIN, f32::max);
    let max_y = boxes
        .iter()
        .map(|b| b.1.y + b.2 .1)
        .fold(f32::MIN, f32::max);
    match how {
        Align::Left | Align::Top | Align::Right | Align::Bottom => {
            for (name, _, (w, h)) in &boxes {
                if let Some(p) = layout.positions.get_mut(name) {
                    match how {
                        Align::Left => p.x = min_x,
                        Align::Top => p.y = min_y,
                        Align::Right => p.x = max_x - w,
                        _ => p.y = max_y - h,
                    }
                }
            }
        }
        Align::DistributeHorizontally | Align::DistributeVertically => {
            let horizontal = how == Align::DistributeHorizontally;
            let mut sorted = boxes.clone();
            sorted.sort_by(|a, b| {
                let (ka, kb) = if horizontal {
                    (a.1.x, b.1.x)
                } else {
                    (a.1.y, b.1.y)
                };
                ka.total_cmp(&kb)
            });
            let total: f32 = sorted
                .iter()
                .map(|b| if horizontal { b.2 .0 } else { b.2 .1 })
                .sum();
            let span = if horizontal {
                max_x - min_x
            } else {
                max_y - min_y
            };
            let gap = ((span - total) / (sorted.len() - 1) as f32).max(16.0);
            let mut at = if horizontal { min_x } else { min_y };
            for (name, _, (w, h)) in &sorted {
                if let Some(p) = layout.positions.get_mut(name) {
                    if horizontal {
                        p.x = at;
                        at += w + gap;
                    } else {
                        p.y = at;
                        at += h + gap;
                    }
                }
            }
        }
    }
}
