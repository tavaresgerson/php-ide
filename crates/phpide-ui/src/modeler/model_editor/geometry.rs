//! Where things are on the plane of a model tab, and what is under a
//! point: boxes, their rows and connection handles, sticky notes, the
//! labels of areas and the lines. Shared by the painter and the input.

use phpide_schema::diagram::geometry::{route, row_y, Rect, Route};
use phpide_schema::diagram::{visible_columns, Point};

use super::state::{Item, Line, ModelTab};

/// Room around the tables of an area, and its label strip above them.
pub(crate) const AREA_PAD: f32 = 28.0;
pub(crate) const AREA_LABEL: f32 = 30.0;
/// The radius of a connection handle, in screen points.
pub(crate) const HANDLE: f32 = 6.0;

/// Which part of a table box a point is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TablePart {
    Header,
    /// A column's row.
    Column(String),
    /// A connection handle at the end of a column's row.
    Handle(String),
}

/// What is under a point, topmost first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Hit {
    Note(u32),
    Table { id: u32, part: TablePart },
    Line(Item),
    AreaLabel(u32),
}

impl ModelTab {
    /// The box of a table, by qualified name.
    pub(crate) fn rect(&self, qualified: &str) -> Option<Rect> {
        let point = self.layout.positions.get(qualified)?;
        let (w, h) = self.sizes.get(qualified)?;
        Some(Rect::from_size(*point, *w, *h))
    }

    pub(crate) fn table_rect(&self, id: u32) -> Option<Rect> {
        self.rect(&self.name_of(id)?)
    }

    pub(crate) fn note_rect(&self, name: &str) -> Option<Rect> {
        let note = self.layout.notes.get(name)?;
        Some(Rect::from_size(
            Point::new(note.x, note.y),
            note.width,
            note.height,
        ))
    }

    /// The area around the tables of group `id`, its label strip
    /// included; `None` when none of its tables is placed.
    pub(crate) fn area_rect(&self, id: u32) -> Option<Rect> {
        let group = self.model().groups.iter().find(|g| g.id == id)?;
        let inner = group
            .tables
            .iter()
            .filter_map(|name| self.rect(name))
            .reduce(|a, b| a.union(&b))?;
        Some(Rect {
            min: Point::new(inner.min.x - AREA_PAD, inner.min.y - AREA_PAD - AREA_LABEL),
            max: Point::new(inner.max.x + AREA_PAD, inner.max.y + AREA_PAD),
        })
    }

    /// Everything drawn.
    pub(crate) fn bounds(&self) -> Option<Rect> {
        let tables = self
            .model()
            .tables
            .iter()
            .filter_map(|t| self.rect(&t.qualified()));
        let notes = self
            .model()
            .notes
            .iter()
            .filter_map(|n| self.note_rect(&n.name));
        let areas = self
            .model()
            .groups
            .iter()
            .filter_map(|g| self.area_rect(g.id));
        tables.chain(notes).chain(areas).reduce(|a, b| a.union(&b))
    }

    /// The route of a line.
    pub(crate) fn route_of(&self, line: &Line) -> Option<Route> {
        let relation = &line.relation;
        let child = self.model().table(&relation.child)?;
        let parent = self.model().table(&relation.parent)?;
        let child_rect = self.rect(&relation.child)?;
        let parent_rect = self.rect(&relation.parent)?;
        let detail = self.layout.detail;
        let child_column = (!self.layout.collapsed.contains(&relation.child))
            .then(|| relation.child_columns.first().map(String::as_str))
            .flatten();
        let parent_column = (!self.layout.collapsed.contains(&relation.parent))
            .then(|| relation.parent_columns.first().map(String::as_str))
            .flatten();
        let cy = row_y(
            &child.table,
            detail,
            &self.metrics,
            &child_rect,
            child_column,
        );
        let py = row_y(
            &parent.table,
            detail,
            &self.metrics,
            &parent_rect,
            parent_column,
        );
        Some(route(&child_rect, cy, &parent_rect, py))
    }

    /// The columns a box shows, in order (none when collapsed).
    pub(crate) fn shown_columns(&self, id: u32) -> Vec<String> {
        let Some(table) = self.table(id) else {
            return Vec::new();
        };
        if self.layout.collapsed.contains(&table.qualified()) {
            return Vec::new();
        }
        visible_columns(&table.table, self.layout.detail)
            .0
            .iter()
            .map(|c| c.name.clone())
            .collect()
    }

    /// The middle of a column's row, on the plane.
    pub(crate) fn row_center(&self, id: u32, column: &str) -> Option<f32> {
        let rect = self.table_rect(id)?;
        let at = self.shown_columns(id).iter().position(|c| c == column)?;
        Some(rect.min.y + self.metrics.header + (at as f32 + 0.5) * self.metrics.row)
    }

    /// What is under `point`, topmost first.
    pub(crate) fn hit(&self, point: Point) -> Option<Hit> {
        for note in self.model().notes.iter().rev() {
            if self
                .note_rect(&note.name)
                .is_some_and(|r| r.contains(point))
            {
                return Some(Hit::Note(note.id));
            }
        }
        for table in self.model().tables.iter().rev() {
            if let Some(part) = self.table_part(table.id, point) {
                return Some(Hit::Table { id: table.id, part });
            }
        }
        let reach = 5.0 / self.zoom;
        for line in self.relations.iter().rev() {
            let near = self
                .route_of(line)
                .is_some_and(|r| distance_to_path(point, &r.points) <= reach);
            if near {
                return Some(Hit::Line(line.item));
            }
        }
        for group in self.model().groups.iter().rev() {
            let on_label = self
                .area_rect(group.id)
                .is_some_and(|r| r.contains(point) && point.y <= r.min.y + AREA_LABEL);
            if on_label {
                return Some(Hit::AreaLabel(group.id));
            }
        }
        None
    }

    /// The part of table `id` under `point`; handles reach a little
    /// outside the box.
    fn table_part(&self, id: u32, point: Point) -> Option<TablePart> {
        let rect = self.table_rect(id)?;
        let reach = HANDLE * 1.6 / self.zoom;
        let columns = self.shown_columns(id);
        for column in &columns {
            let y = self.row_center(id, column)?;
            let near_y = (point.y - y).abs() <= self.metrics.row / 2.0;
            let near_edge =
                (point.x - rect.min.x).abs() <= reach || (point.x - rect.max.x).abs() <= reach;
            if near_y && near_edge {
                return Some(TablePart::Handle(column.clone()));
            }
        }
        if !rect.contains(point) {
            return None;
        }
        if point.y <= rect.min.y + self.metrics.header {
            return Some(TablePart::Header);
        }
        let row = ((point.y - rect.min.y - self.metrics.header) / self.metrics.row) as usize;
        Some(match columns.get(row) {
            Some(column) => TablePart::Column(column.clone()),
            None => TablePart::Header,
        })
    }

    /// Tables and notes inside a rectangle of the plane.
    pub(crate) fn items_in(&self, area: &Rect) -> Vec<Item> {
        let mut found: Vec<Item> = self
            .model()
            .tables
            .iter()
            .filter(|t| {
                self.rect(&t.qualified())
                    .is_some_and(|r| r.intersects(area))
            })
            .map(|t| Item::Table(t.id))
            .collect();
        found.extend(
            self.model()
                .notes
                .iter()
                .filter(|n| self.note_rect(&n.name).is_some_and(|r| r.intersects(area)))
                .map(|n| Item::Note(n.id)),
        );
        found
    }

    /// The box of a selected item, to center the view on it.
    pub(crate) fn item_rect(&self, item: Item) -> Option<Rect> {
        match item {
            Item::Table(id) => self.table_rect(id),
            Item::Note(id) => {
                let note = self.model().notes.iter().find(|n| n.id == id)?;
                self.note_rect(&note.name)
            }
            Item::Area(id) => self.area_rect(id),
            Item::Relation(_) | Item::ManyToMany(_) => {
                let line = self.relations.iter().find(|l| l.item == item)?;
                let points = self.route_of(line)?.points;
                let first = Rect {
                    min: points[0],
                    max: points[0],
                };
                Some(
                    points
                        .iter()
                        .fold(first, |r, p| r.union(&Rect { min: *p, max: *p })),
                )
            }
            Item::Enum(_) => None,
        }
    }
}

/// The distance from a point to a polyline.
pub(crate) fn distance_to_path(point: Point, path: &[Point]) -> f32 {
    path.windows(2)
        .map(|pair| distance_to_segment(point, pair[0], pair[1]))
        .fold(f32::MAX, f32::min)
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / length).clamp(0.0, 1.0)
    };
    let (x, y) = (a.x + t * dx, a.y + t * dy);
    ((p.x - x).powi(2) + (p.y - y).powi(2)).sqrt()
}
