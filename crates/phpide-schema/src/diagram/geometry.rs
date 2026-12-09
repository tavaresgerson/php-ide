//! Where the lines go: orthogonal routes from the key column of the child
//! table to the referenced column of the parent, and the crow's foot
//! marks at their ends. The screen and the SVG draw exactly this.

use super::{visible_columns, Detail, Metrics, Point, Relation};
use crate::model::Table;

/// An axis-aligned box on the plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub fn from_size(min: Point, width: f32, height: f32) -> Self {
        Rect {
            min,
            max: Point::new(min.x + width, min.y + height),
        }
    }

    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    pub fn center(&self) -> Point {
        Point::new(
            (self.min.x + self.max.x) / 2.0,
            (self.min.y + self.max.y) / 2.0,
        )
    }

    pub fn contains(&self, point: Point) -> bool {
        (self.min.x..=self.max.x).contains(&point.x) && (self.min.y..=self.max.y).contains(&point.y)
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.min.x <= other.max.x
            && other.min.x <= self.max.x
            && self.min.y <= other.max.y
            && other.min.y <= self.max.y
    }

    /// The smallest box holding both.
    pub fn union(&self, other: &Rect) -> Rect {
        Rect {
            min: Point::new(self.min.x.min(other.min.x), self.min.y.min(other.min.y)),
            max: Point::new(self.max.x.max(other.max.x), self.max.y.max(other.max.y)),
        }
    }
}

/// The height, on the plane, of the row of `column` in a box at `rect`;
/// the header's middle when the row is not shown.
pub fn row_y(
    table: &Table,
    detail: Detail,
    metrics: &Metrics,
    rect: &Rect,
    column: Option<&str>,
) -> f32 {
    let (shown, _) = visible_columns(table, detail);
    match column.and_then(|name| shown.iter().position(|c| c.name == name)) {
        Some(at) => rect.min.y + metrics.header + at as f32 * metrics.row + metrics.row / 2.0,
        None => rect.min.y + metrics.header / 2.0,
    }
}

/// Which side of a box a line leaves from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A line from the child box (first point) to the parent box (last).
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub points: Vec<Point>,
    pub child_side: Side,
    pub parent_side: Side,
}

/// Room for the marks before a line turns.
const STUB: f32 = 28.0;

/// The orthogonal route between two boxes, from row `child_y` of the
/// child to row `parent_y` of the parent.
pub fn route(child: &Rect, child_y: f32, parent: &Rect, parent_y: f32) -> Route {
    // The vertical leg runs in the gap beside the child: across several
    // columns, a leg halfway would cross the boxes of the columns between.
    let horizontal = |x0: f32, x1: f32, side0: Side, side1: Side| {
        let toward = if x1 < x0 { -1.0 } else { 1.0 };
        let mid = x0 + toward * (STUB * 1.5).min((x1 - x0).abs() / 2.0);
        Route {
            points: vec![
                Point::new(x0, child_y),
                Point::new(mid, child_y),
                Point::new(mid, parent_y),
                Point::new(x1, parent_y),
            ],
            child_side: side0,
            parent_side: side1,
        }
    };
    if parent.max.x + 2.0 * STUB <= child.min.x {
        return horizontal(child.min.x, parent.max.x, Side::Left, Side::Right);
    }
    if child.max.x + 2.0 * STUB <= parent.min.x {
        return horizontal(child.max.x, parent.min.x, Side::Right, Side::Left);
    }
    // One above the other (or the same box): around the right sides.
    let x = child.max.x.max(parent.max.x) + STUB * 1.5;
    Route {
        points: vec![
            Point::new(child.max.x, child_y),
            Point::new(x, child_y),
            Point::new(x, parent_y),
            Point::new(parent.max.x, parent_y),
        ],
        child_side: Side::Right,
        parent_side: Side::Right,
    }
}

/// A stroke of a cardinality mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Line(Point, Point),
    /// Center and radius (hollow).
    Circle(Point, f32),
}

/// Crow's foot marks: at the child, "zero or many" (a circle and the foot)
/// or "zero or one" for a one-to-one key; at the parent, "exactly one"
/// (two bars) or "zero or one" when the key may be NULL.
pub fn marks(route: &Route, relation: &Relation) -> Vec<Mark> {
    let mut marks = Vec::new();
    let child = route.points[0];
    let parent = *route.points.last().unwrap_or(&child);
    // Away from the box, along the line.
    let out = |side: Side| if side == Side::Left { -1.0 } else { 1.0 };
    let (cx, px) = (out(route.child_side), out(route.parent_side));
    if relation.one_to_one {
        marks.push(bar(child, cx * 10.0));
    } else {
        let tip = Point::new(child.x + cx * 12.0, child.y);
        marks.push(Mark::Line(tip, Point::new(child.x, child.y - 6.0)));
        marks.push(Mark::Line(tip, Point::new(child.x, child.y + 6.0)));
        marks.push(Mark::Line(tip, child));
    }
    marks.push(Mark::Circle(Point::new(child.x + cx * 20.0, child.y), 4.0));
    marks.push(bar(parent, px * 8.0));
    if relation.optional {
        marks.push(Mark::Circle(
            Point::new(parent.x + px * 18.0, parent.y),
            4.0,
        ));
    } else {
        marks.push(bar(parent, px * 14.0));
    }
    marks
}

fn bar(end: Point, offset: f32) -> Mark {
    let x = end.x + offset;
    Mark::Line(Point::new(x, end.y - 6.0), Point::new(x, end.y + 6.0))
}
