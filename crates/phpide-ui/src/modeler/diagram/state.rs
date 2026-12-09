//! State of a diagram tab (26.1–26.3): the tables read from the database,
//! where each box is, the view (zoom and pan), the selection and the link
//! being drawn. No egui here.

use std::collections::BTreeMap;
use std::path::PathBuf;

use phpide_schema::diagram::geometry::Rect;
use phpide_schema::diagram::{box_size, relations, DiagramFile, Metrics, Point, Relation};
use phpide_schema::{Dialect, Table};

/// Zoom limits.
pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 2.5;

/// One diagram, shown in place of the editor.
#[derive(Debug, Clone)]
pub(crate) struct DiagramTab {
    pub(crate) source: String,
    pub(crate) schema: String,
    pub(crate) dialect: Dialect,
    pub(crate) title: String,
    /// What is saved (D22): detail and positions.
    pub(crate) file: DiagramFile,
    /// `.phpide/diagrams/<name>.json` in the project.
    pub(crate) path: PathBuf,
    pub(crate) tables: Vec<Table>,
    pub(crate) relations: Vec<Relation>,
    /// Width and height of each box at the current detail.
    pub(crate) sizes: BTreeMap<String, (f32, f32)>,
    pub(crate) metrics: Metrics,
    pub(crate) zoom: f32,
    /// The plane's point at the canvas's top-left corner.
    pub(crate) pan: Point,
    pub(crate) selected: Option<String>,
    pub(crate) search: String,
    /// Link Tables mode: `Some(None)` waits for the referencing table,
    /// `Some(Some(t))` for the referenced one.
    pub(crate) linking: Option<Option<String>>,
    /// Shown above the canvas until dismissed (tables removed, an export).
    pub(crate) notice: Option<String>,
    /// The catalog revision the tables were read at; `None`: not yet.
    pub(crate) revision: Option<u64>,
    /// Fit the view to the tables on the next frame (the canvas size is
    /// known only then).
    pub(crate) fit_pending: bool,
}

impl DiagramTab {
    pub(crate) fn new(
        source: &str,
        schema: &str,
        dialect: Dialect,
        title: String,
        file: DiagramFile,
        path: PathBuf,
    ) -> Self {
        DiagramTab {
            source: source.to_string(),
            schema: schema.to_string(),
            dialect,
            title,
            file,
            path,
            tables: Vec::new(),
            relations: Vec::new(),
            sizes: BTreeMap::new(),
            metrics: Metrics::default(),
            zoom: 1.0,
            pan: Point::default(),
            selected: None,
            search: String::new(),
            linking: None,
            notice: None,
            revision: None,
            fit_pending: true,
        }
    }

    /// Sizes and relations after the tables or the detail changed.
    pub(crate) fn measure(&mut self) {
        self.sizes = self
            .tables
            .iter()
            .map(|table| {
                (
                    table.name.clone(),
                    box_size(table, self.file.detail, &self.metrics),
                )
            })
            .collect();
        self.relations = relations(&self.tables);
    }

    pub(crate) fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// The box of `name` on the plane.
    pub(crate) fn rect(&self, name: &str) -> Option<Rect> {
        let point = self.file.positions.get(name)?;
        let (w, h) = self.sizes.get(name)?;
        Some(Rect::from_size(*point, *w, *h))
    }

    /// The box under a point of the plane (the last drawn wins).
    pub(crate) fn table_at(&self, point: Point) -> Option<&str> {
        self.tables
            .iter()
            .rev()
            .map(|table| table.name.as_str())
            .find(|name| self.rect(name).is_some_and(|rect| rect.contains(point)))
    }

    /// All boxes together.
    pub(crate) fn bounds(&self) -> Option<Rect> {
        self.tables
            .iter()
            .filter_map(|table| self.rect(&table.name))
            .reduce(|a, b| a.union(&b))
    }

    /// Screen offset (from the canvas corner) → plane.
    pub(crate) fn to_plane(&self, x: f32, y: f32) -> Point {
        Point::new(self.pan.x + x / self.zoom, self.pan.y + y / self.zoom)
    }

    /// Tables linked to `name` by a line, and `name` itself.
    pub(crate) fn neighborhood<'a>(&'a self, name: &'a str) -> Vec<&'a str> {
        let mut names = vec![name];
        for relation in &self.relations {
            if relation.child == name {
                names.push(&relation.parent);
            } else if relation.parent == name {
                names.push(&relation.child);
            }
        }
        names
    }

    /// The first table whose name contains `text` (any case).
    pub(crate) fn find(&self, text: &str) -> Option<&str> {
        let needle = text.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        let mut names: Vec<&str> = self.tables.iter().map(|t| t.name.as_str()).collect();
        names.sort_by_key(|name| (!name.to_lowercase().starts_with(&needle), name.len()));
        names
            .into_iter()
            .find(|name| name.to_lowercase().contains(&needle))
    }
}
