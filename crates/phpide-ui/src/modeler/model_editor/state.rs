//! State of a model tab (Phase 38): the document read from the `.dbml`
//! file, its layout, the selection, the tool in hand, the view and the
//! history. No egui here (D33).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::SystemTime;

use phpide_schema::dbml::Document;
use phpide_schema::dbmodel::layout::{ModelLayout, NoteBox};
use phpide_schema::dbmodel::{Model, ModelTable};
use phpide_schema::diagram::{Metrics, Point, Relation};

use super::history::History;

static NEXT_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Zoom limits.
pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 2.5;
/// A new sticky note's size.
pub(crate) const NOTE_SIZE: (f32, f32) = (220.0, 132.0);

/// Something on the canvas that can be selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Item {
    Table(u32),
    /// A foreign key, by its relation style's id.
    Relation(u32),
    ManyToMany(u32),
    Area(u32),
    Note(u32),
    Enum(u32),
}

/// The tool in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Hand,
    Table,
    Relation,
    Area,
    Note,
}

impl Tool {
    pub(crate) const ALL: [Tool; 6] = [
        Tool::Select,
        Tool::Hand,
        Tool::Table,
        Tool::Relation,
        Tool::Area,
        Tool::Note,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Hand => "Hand",
            Tool::Table => "Table",
            Tool::Relation => "Relationship",
            Tool::Area => "Area",
            Tool::Note => "Note",
        }
    }

    /// The single key that picks the tool.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Tool::Select => "V",
            Tool::Hand => "H",
            Tool::Table => "T",
            Tool::Relation => "R",
            Tool::Area => "A",
            Tool::Note => "N",
        }
    }
}

/// What a new relationship is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cardinality {
    OneToMany,
    OneToOne,
    /// A junction table with a foreign key to each side.
    ManyToMany,
}

impl Cardinality {
    pub(crate) const ALL: [Cardinality; 3] = [
        Cardinality::OneToMany,
        Cardinality::OneToOne,
        Cardinality::ManyToMany,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Cardinality::OneToMany => "One to many",
            Cardinality::OneToOne => "One to one",
            Cardinality::ManyToMany => "Many to many",
        }
    }
}

/// A gesture on the canvas that the painter shows while it lasts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Gesture {
    /// A selection or area rectangle, on the plane.
    Marquee { from: Point, to: Point },
    /// A relationship being drawn from a table (and column) to a point.
    Link {
        table: u32,
        column: Option<String>,
        to: Point,
    },
}

/// A name being edited on the canvas itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rename {
    pub(crate) item: Item,
    /// A column of the table `item`, renamed in its row.
    pub(crate) column: Option<String>,
    pub(crate) text: String,
}

/// A message above the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) text: String,
    pub(crate) warning: bool,
    /// The file changed on disk while the tab had changes: offer Reload.
    pub(crate) reload: bool,
}

/// A line of the canvas: a foreign key (by its style) or a many-to-many
/// relation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub(crate) item: Item,
    pub(crate) relation: Relation,
}

/// A model open in a tab.
#[derive(Debug, Clone)]
pub(crate) struct ModelTab {
    pub(crate) path: PathBuf,
    pub(crate) title: String,
    pub(crate) doc: Document,
    pub(crate) layout: ModelLayout,
    pub(crate) dirty: bool,
    pub(crate) history: History,
    pub(crate) selection: BTreeSet<Item>,
    pub(crate) tool: Tool,
    pub(crate) cardinality: Cardinality,
    pub(crate) zoom: f32,
    /// The plane's point at the canvas's top-left corner.
    pub(crate) pan: Point,
    /// Box sizes by qualified table name, at the layout's detail.
    pub(crate) sizes: BTreeMap<String, (f32, f32)>,
    pub(crate) relations: Vec<Line>,
    pub(crate) metrics: Metrics,
    pub(crate) gesture: Option<Gesture>,
    pub(crate) rename: Option<Rename>,
    pub(crate) notice: Option<Notice>,
    /// The Outline's filter.
    pub(crate) filter: String,
    pub(crate) outline_open: bool,
    pub(crate) inspector_open: bool,
    pub(crate) fit_pending: bool,
    /// The file's modification time when last read or written.
    pub(crate) disk: Option<SystemTime>,
    /// Counts the changes to the model and the layout (each `measure`).
    pub(crate) revision: u64,
    /// Tells this tab from one opened later on the same file (the view
    /// state kept by path follows it).
    pub(crate) uid: u64,
    /// The DBML panel (39.1).
    pub(crate) text: super::text::TextState,
    /// A connected schema instead of a file (41.3).
    pub(crate) live: Option<super::live::Live>,
}

impl ModelTab {
    pub(crate) fn new(path: PathBuf, doc: Document, layout: ModelLayout) -> Self {
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model.dbml".into());
        let mut tab = ModelTab {
            path,
            title,
            doc,
            layout,
            dirty: false,
            history: History::default(),
            selection: BTreeSet::new(),
            tool: Tool::Select,
            cardinality: Cardinality::OneToMany,
            zoom: 1.0,
            pan: Point::default(),
            sizes: BTreeMap::new(),
            relations: Vec::new(),
            metrics: Metrics::default(),
            gesture: None,
            rename: None,
            notice: None,
            filter: String::new(),
            outline_open: true,
            inspector_open: true,
            fit_pending: true,
            disk: None,
            revision: 0,
            uid: NEXT_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            text: Default::default(),
            live: None,
        };
        if let Some(view) = tab.layout.view {
            tab.zoom = view.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
            tab.pan = Point::new(view.x, view.y);
            tab.fit_pending = false;
        }
        tab.measure();
        tab
    }

    pub(crate) fn model(&self) -> &Model {
        &self.doc.model
    }

    /// Sizes, lines, places for new tables and boxes for new notes, after
    /// any change to the model or the layout.
    pub(crate) fn measure(&mut self) {
        self.revision += 1;
        self.doc.model.ensure_styles();
        self.layout.reconcile(&self.doc.model);
        self.sizes = self.layout.sizes(&self.doc.model);
        self.relations = lines(&self.doc.model);
        let bounds = self.bounds();
        let names: Vec<String> = self
            .doc
            .model
            .notes
            .iter()
            .map(|n| n.name.clone())
            .collect();
        for (at, name) in names.iter().enumerate() {
            if !self.layout.notes.contains_key(name) {
                let (x, y) = bounds
                    .map(|b| (b.max.x + 48.0, b.min.y + at as f32 * 160.0))
                    .unwrap_or((0.0, at as f32 * 160.0));
                self.layout.notes.insert(
                    name.clone(),
                    NoteBox {
                        x,
                        y,
                        width: NOTE_SIZE.0,
                        height: NOTE_SIZE.1,
                    },
                );
            }
        }
        let present = self.items();
        self.selection.retain(|item| present.contains(item));
    }

    /// Every selectable item of the model.
    pub(crate) fn items(&self) -> BTreeSet<Item> {
        let model = self.model();
        let mut items: BTreeSet<Item> = model.tables.iter().map(|t| Item::Table(t.id)).collect();
        items.extend(self.relations.iter().map(|line| line.item));
        items.extend(model.groups.iter().map(|g| Item::Area(g.id)));
        items.extend(model.notes.iter().map(|n| Item::Note(n.id)));
        items.extend(model.enums.iter().map(|e| Item::Enum(e.id)));
        items
    }

    pub(crate) fn table(&self, id: u32) -> Option<&ModelTable> {
        self.model().table_by_id(id)
    }

    /// The qualified name of table `id`.
    pub(crate) fn name_of(&self, id: u32) -> Option<String> {
        self.table(id).map(ModelTable::qualified)
    }

    /// The selected tables, in model order.
    pub(crate) fn selected_tables(&self) -> Vec<u32> {
        self.model()
            .tables
            .iter()
            .filter(|t| self.selection.contains(&Item::Table(t.id)))
            .map(|t| t.id)
            .collect()
    }

    /// The only selected item, if exactly one is.
    pub(crate) fn single(&self) -> Option<Item> {
        (self.selection.len() == 1)
            .then(|| self.selection.iter().next().copied())
            .flatten()
    }

    /// Screen offset (from the canvas corner) → plane.
    pub(crate) fn to_plane(&self, x: f32, y: f32) -> Point {
        Point::new(self.pan.x + x / self.zoom, self.pan.y + y / self.zoom)
    }

    /// Plane → screen offset from the canvas corner.
    pub(crate) fn to_screen(&self, point: Point) -> (f32, f32) {
        (
            (point.x - self.pan.x) * self.zoom,
            (point.y - self.pan.y) * self.zoom,
        )
    }
}

/// The canvas lines of a model.
pub(crate) fn lines(model: &Model) -> Vec<Line> {
    let mut found = Vec::new();
    for relation in model.relations() {
        let id = model
            .style(&relation.child, &relation.child_columns)
            .map(|style| style.id);
        if let Some(id) = id {
            found.push(Line {
                item: Item::Relation(id),
                relation,
            });
        }
    }
    for many in &model.many_to_many {
        found.push(Line {
            item: Item::ManyToMany(many.id),
            relation: Relation {
                child: many.left.clone(),
                child_columns: many.left_columns.clone(),
                parent: many.right.clone(),
                parent_columns: many.right_columns.clone(),
                optional: true,
                one_to_one: false,
                name: many.name.clone(),
            },
        });
    }
    found
}
