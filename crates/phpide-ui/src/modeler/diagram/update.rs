//! `update` of a diagram tab: the view, the layout, the selection and the
//! link mode change here; saving, reading the schema, exporting and the
//! table dialog are effects for the services. No egui here.

use std::path::PathBuf;

use phpide_schema::diagram::layout::{layered, place_new, Spacing};
use phpide_schema::diagram::{Detail, Point};
use phpide_schema::Table;

use super::state::{DiagramTab, MAX_ZOOM, MIN_ZOOM};
use crate::modeler::mvu::{Component, Msg};

/// The canvas's size, which a few actions need to keep things centered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Canvas {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    /// Multiplies the zoom, keeping the screen point `anchor` (from the
    /// canvas corner) over the same place of the plane.
    ZoomBy {
        factor: f32,
        anchor: Point,
    },
    /// Moves the view by a screen distance.
    Pan {
        dx: f32,
        dy: f32,
    },
    Fit(Canvas),
    SetDetail(Detail),
    AutoLayout(Canvas),
    /// Moves a box by a screen distance while dragging.
    Drag {
        table: String,
        dx: f32,
        dy: f32,
    },
    DragEnd,
    Select(Option<String>),
    Search {
        text: String,
        canvas: Canvas,
    },
    /// Enter in the search field: go to the match again.
    Locate(Canvas),
    /// Double click: Modify Table….
    Open(String),
    OpenData(String),
    NewTable,
    /// Starts or cancels Link Tables.
    ToggleLink,
    Export(ExportKind),
    Refresh,
    DismissNotice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportKind {
    Png,
    Svg,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    /// The schema as the explorer read it, at catalog `revision`.
    Tables {
        tables: Vec<Table>,
        revision: u64,
    },
    Exported(Result<PathBuf, String>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    Save,
    Reload,
    ModifyTable(String),
    OpenData(String),
    NewTable,
    /// A foreign key from `child` to `parent`, through the table dialog.
    Link {
        child: String,
        parent: String,
    },
    Export(ExportKind),
}

impl Component for DiagramTab {
    type Action = Action;
    type Event = Event;
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Event>) -> Vec<Effect> {
        match msg {
            Msg::Action(action) => self.act(action),
            Msg::Event(Event::Tables { tables, revision }) => self.read(tables, revision),
            Msg::Event(Event::Exported(result)) => {
                self.notice = Some(match result {
                    Ok(path) => format!("Exported to {}", path.display()),
                    Err(error) => format!("Could not export: {error}"),
                });
                Vec::new()
            }
        }
    }
}

impl DiagramTab {
    fn act(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::ZoomBy { factor, anchor } => self.zoom_by(factor, anchor),
            Action::Pan { dx, dy } => {
                self.pan.x -= dx / self.zoom;
                self.pan.y -= dy / self.zoom;
            }
            Action::Fit(canvas) => self.fit(canvas),
            Action::SetDetail(detail) if detail != self.file.detail => {
                self.file.detail = detail;
                self.measure();
                return vec![Effect::Save];
            }
            Action::SetDetail(_) => {}
            Action::AutoLayout(canvas) => {
                self.file.positions = layered(&self.sizes, &self.relations, &Spacing::default());
                self.fit(canvas);
                return vec![Effect::Save];
            }
            Action::Drag { table, dx, dy } => {
                if let Some(point) = self.file.positions.get_mut(&table) {
                    point.x += dx / self.zoom;
                    point.y += dy / self.zoom;
                }
                self.selected = Some(table);
            }
            Action::DragEnd => return vec![Effect::Save],
            Action::Select(name) => return self.select(name),
            Action::Search { text, canvas } => {
                self.search = text;
                self.locate(canvas);
            }
            Action::Locate(canvas) => self.locate(canvas),
            Action::Open(name) => return vec![Effect::ModifyTable(name)],
            Action::OpenData(name) => return vec![Effect::OpenData(name)],
            Action::NewTable => return vec![Effect::NewTable],
            Action::ToggleLink => {
                self.linking = if self.linking.is_some() {
                    None
                } else {
                    Some(None)
                };
            }
            Action::Export(kind) => return vec![Effect::Export(kind)],
            Action::Refresh => return vec![Effect::Reload],
            Action::DismissNotice => self.notice = None,
        }
        Vec::new()
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point) {
        let before = self.to_plane(anchor.x, anchor.y);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = Point::new(
            before.x - anchor.x / self.zoom,
            before.y - anchor.y / self.zoom,
        );
    }

    /// Every table in sight, at most at 100%.
    fn fit(&mut self, canvas: Canvas) {
        self.fit_pending = false;
        let Some(bounds) = self.bounds() else {
            return;
        };
        let margin = 48.0;
        let zoom_x = (canvas.width - margin * 2.0) / bounds.width().max(1.0);
        let zoom_y = (canvas.height - margin * 2.0) / bounds.height().max(1.0);
        self.zoom = zoom_x.min(zoom_y).clamp(MIN_ZOOM, 1.0);
        let center = bounds.center();
        self.pan = Point::new(
            center.x - canvas.width / 2.0 / self.zoom,
            center.y - canvas.height / 2.0 / self.zoom,
        );
    }

    /// A click on a table (or on nothing). In Link Tables, the first
    /// click picks the referencing table and the second the referenced one.
    fn select(&mut self, name: Option<String>) -> Vec<Effect> {
        match (self.linking.clone(), name.clone()) {
            (Some(None), Some(child)) => {
                self.linking = Some(Some(child.clone()));
                self.selected = Some(child);
                Vec::new()
            }
            (Some(Some(child)), Some(parent)) => {
                self.linking = None;
                self.selected = Some(child.clone());
                vec![Effect::Link { child, parent }]
            }
            (Some(_), None) => {
                self.linking = None;
                Vec::new()
            }
            (None, _) => {
                self.selected = name;
                Vec::new()
            }
        }
    }

    /// Centers the search's match and selects it.
    fn locate(&mut self, canvas: Canvas) {
        let Some(name) = self.find(&self.search).map(str::to_string) else {
            return;
        };
        if let Some(rect) = self.rect(&name) {
            let center = rect.center();
            self.zoom = self.zoom.max(0.6);
            self.pan = Point::new(
                center.x - canvas.width / 2.0 / self.zoom,
                center.y - canvas.height / 2.0 / self.zoom,
            );
        }
        self.selected = Some(name);
    }

    /// The schema read again: new tables get a place, removed ones go
    /// with a notice (26.2).
    fn read(&mut self, tables: Vec<Table>, revision: u64) -> Vec<Effect> {
        let first = self.revision.is_none();
        self.revision = Some(revision);
        let removed: Vec<String> = self
            .file
            .positions
            .keys()
            .filter(|name| !tables.iter().any(|table| &table.name == *name))
            .cloned()
            .collect();
        self.tables = tables;
        self.measure();
        for name in &removed {
            self.file.positions.remove(name);
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|name| self.table(name).is_none())
        {
            self.selected = None;
        }
        let mut changed = !removed.is_empty();
        if self.file.positions.is_empty() {
            self.file.positions = layered(&self.sizes, &self.relations, &Spacing::default());
            changed = true;
        } else {
            let added = place_new(&mut self.file.positions, &self.sizes, &Spacing::default());
            changed |= !added.is_empty();
            if !added.is_empty() && !first {
                self.notice = Some(format!("New in the database: {}", added.join(", ")));
            }
        }
        if !removed.is_empty() {
            self.notice = Some(format!(
                "No longer in the database, removed from the diagram: {}",
                removed.join(", ")
            ));
        }
        if changed {
            vec![Effect::Save]
        } else {
            Vec::new()
        }
    }
}
