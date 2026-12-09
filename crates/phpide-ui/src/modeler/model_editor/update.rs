//! `update` of a model tab: what the view and the services send, and what
//! the tab asks of the services. The edits themselves are in `edits.rs`,
//! `inspect.rs` and `clipboard.rs`. No egui here (D33).

use std::path::PathBuf;
use std::time::SystemTime;

use phpide_schema::dbml;
use phpide_schema::dbmodel::layout::View;
use phpide_schema::dbmodel::merge::Conflict;
use phpide_schema::diagram::{Detail, Point};
use phpide_schema::{Dialect, Table};

use super::inspect::Field;
use super::state::{Cardinality, Item, ModelTab, Notice, Tool, MAX_ZOOM, MIN_ZOOM};
use crate::modeler::mvu::{Component, Msg};

pub(crate) use super::kinds::{Align, Canvas, ExportKind};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    // The view.
    ZoomBy {
        factor: f32,
        anchor: Point,
    },
    ZoomTo {
        zoom: f32,
        canvas: Canvas,
    },
    Pan {
        dx: f32,
        dy: f32,
    },
    Fit(Canvas),
    SetDetail(Detail),
    ToggleOutline,
    ToggleInspector,
    SetFilter(String),
    /// Shows or hides the DBML panel (39.1).
    ToggleText,
    /// The DBML panel's text after a pause in typing.
    TextEdited(String),
    SetTool(Tool),
    SetCardinality(Cardinality),
    // Selection.
    Select {
        item: Option<Item>,
        additive: bool,
    },
    SelectAll,
    /// Shows an item of the Outline: selects and centers it.
    Reveal {
        item: Item,
        canvas: Canvas,
    },
    Marquee {
        from: Point,
        to: Point,
    },
    MarqueeEnd {
        additive: bool,
    },
    // Moving.
    MoveStart,
    /// Moves the selection by a distance on the plane.
    Move {
        dx: f32,
        dy: f32,
    },
    MoveEnd,
    /// Puts what a drag moved on the grid (before MoveEnd).
    Snap,
    /// The arrow keys: one step each.
    Nudge {
        dx: f32,
        dy: f32,
    },
    /// Drags a sticky note's lower right corner.
    ResizeNote {
        id: u32,
        dx: f32,
        dy: f32,
    },
    // Creating.
    PlaceTable(Point),
    PlaceNote(Point),
    LinkStart {
        table: u32,
        column: Option<String>,
        at: Point,
    },
    LinkMove(Point),
    /// Drops a relationship on a table (and column), or on nothing.
    LinkEnd {
        target: Option<(u32, Option<String>)>,
    },
    GroupSelection,
    // Editing.
    Delete,
    Duplicate,
    Arrange(Canvas),
    Align(Align),
    Color(Option<String>),
    ToggleCollapse(u32),
    Undo,
    Redo,
    Edit(Field),
    /// A field lost focus: the next keystroke is a new step.
    EndTyping,
    StartRename(Item),
    /// Renames a column in its row on the canvas (double click).
    StartColumnRename {
        id: u32,
        column: String,
    },
    RenameText(String),
    CommitRename,
    CancelRename,
    AddColumn(u32),
    AddEnum,
    // Asking the services.
    OpenTable(Option<u32>),
    Copy,
    Cut,
    Paste(String),
    CopySql(Option<Dialect>),
    /// The whole model as DBML, to the clipboard.
    CopyDbml,
    Export(ExportKind),
    /// Import… (40.1): the dialog that brings tables in.
    OpenImport,
    /// Tables brought in by the Import dialog, as one step.
    Import(Box<phpide_schema::dbmodel::Model>, Conflict),
    /// Create in Database… or Synchronize… (41.1, 41.2).
    OpenSync {
        creating: bool,
    },
    /// What Synchronize… brings from the database, as one step.
    FromDatabase(Box<super::clipboard::FromDatabase>),
    /// A connected schema's own requests (Open Data, Save as Model…).
    Live(super::live::LiveEffect),
    Save,
    Reload,
    KeepMine,
    DismissNotice,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    /// The table dialog's Apply: a new table (`id` None) or table `id`.
    TableEdited {
        id: Option<u32>,
        table: Box<Table>,
        renames: Vec<(String, String)>,
    },
    Saved(Result<SystemTime, String>),
    /// An export was written (what to tell), or why not.
    Exported(Result<String, String>),
    /// The file changed on disk.
    Changed {
        text: String,
        modified: SystemTime,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    /// Write the model and its layout.
    Write {
        path: PathBuf,
        dbml: String,
        layout: String,
    },
    /// The table dialog in model mode for table `id` (None: a new one).
    EditTable {
        id: Option<u32>,
        table: Table,
        tables: Vec<String>,
        dialect: Dialect,
    },
    Clipboard(String),
    /// Read the file again.
    Reload,
    Export(ExportKind),
    OpenImport,
    OpenSync {
        creating: bool,
    },
    /// What a tab on a connected schema asks for (41.3).
    Live(super::live::LiveEffect),
}

impl Component for ModelTab {
    type Action = Action;
    type Event = Event;
    type Effect = Effect;

    fn update(&mut self, msg: Msg<Action, Event>) -> Vec<Effect> {
        let moving = matches!(msg, Msg::Action(Action::Move { .. }));
        let mut effects = match msg {
            Msg::Action(action) => self.act(action),
            Msg::Event(event) => self.on_event(event),
        };
        effects.extend(self.live_settle(moving));
        self.sync_text();
        effects
    }
}

impl ModelTab {
    fn act(&mut self, action: Action) -> Vec<Effect> {
        if let Some(effects) = self.live_act(&action) {
            return effects;
        }
        match action {
            Action::ZoomBy { .. }
            | Action::ZoomTo { .. }
            | Action::Pan { .. }
            | Action::Fit(_)
            | Action::ToggleOutline
            | Action::ToggleInspector
            | Action::SetFilter(_)
            | Action::SetTool(_)
            | Action::SetCardinality(_)
            | Action::DismissNotice => self.view_action(action),
            Action::Select { .. }
            | Action::SelectAll
            | Action::Reveal { .. }
            | Action::Marquee { .. }
            | Action::MarqueeEnd { .. } => self.select_action(action),
            Action::Save => return vec![self.save()],
            Action::Reload => return vec![Effect::Reload],
            Action::KeepMine => self.notice = None,
            Action::ToggleText => self.toggle_text(),
            Action::TextEdited(text) => self.text_edited(text),
            Action::OpenTable(id) => return self.open_table(id),
            Action::Copy => return self.copy().into_iter().collect(),
            Action::Cut => {
                let effects: Vec<Effect> = self.copy().into_iter().collect();
                self.delete_selection();
                return effects;
            }
            Action::Paste(text) => self.paste(&text),
            Action::CopySql(dialect) => return vec![Effect::Clipboard(self.sql(dialect))],
            Action::CopyDbml => {
                let text = dbml::render_model(self.model());
                return vec![Effect::Clipboard(text)];
            }
            Action::Export(kind) => return vec![Effect::Export(kind)],
            Action::OpenImport => return vec![Effect::OpenImport],
            Action::Import(model, conflict) => self.import(*model, conflict),
            Action::OpenSync { creating } => return vec![Effect::OpenSync { creating }],
            Action::FromDatabase(sync) => self.bring_from_database(*sync),
            other => self.edit_action(other),
        }
        Vec::new()
    }

    fn view_action(&mut self, action: Action) {
        match action {
            Action::ZoomBy { factor, anchor } => self.zoom_by(factor, anchor),
            Action::ZoomTo { zoom, canvas } => {
                let center = Point::new(canvas.width / 2.0, canvas.height / 2.0);
                self.zoom_by(zoom / self.zoom, center);
            }
            Action::Pan { dx, dy } => {
                self.pan.x -= dx / self.zoom;
                self.pan.y -= dy / self.zoom;
            }
            Action::Fit(canvas) => self.fit(canvas),
            Action::ToggleOutline => self.outline_open = !self.outline_open,
            Action::ToggleInspector => self.inspector_open = !self.inspector_open,
            Action::SetFilter(text) => self.filter = text,
            Action::SetTool(tool) => {
                self.tool = tool;
                self.gesture = None;
            }
            Action::SetCardinality(cardinality) => {
                self.cardinality = cardinality;
                self.tool = Tool::Relation;
            }
            Action::DismissNotice => self.notice = None,
            _ => {}
        }
    }

    fn select_action(&mut self, action: Action) {
        match action {
            Action::Select { item, additive } => self.select(item, additive),
            Action::SelectAll => {
                self.selection = self
                    .model()
                    .tables
                    .iter()
                    .map(|t| Item::Table(t.id))
                    .chain(self.model().notes.iter().map(|n| Item::Note(n.id)))
                    .collect();
            }
            Action::Reveal { item, canvas } => {
                self.selection = [item].into();
                self.center_on(item, canvas);
            }
            Action::Marquee { from, to } => {
                self.gesture = Some(super::state::Gesture::Marquee { from, to });
            }
            Action::MarqueeEnd { additive } => self.marquee_end(additive),
            _ => {}
        }
    }

    pub(crate) fn select(&mut self, item: Option<Item>, additive: bool) {
        match (item, additive) {
            (Some(item), true) => {
                if !self.selection.remove(&item) {
                    self.selection.insert(item);
                }
            }
            (Some(item), false) => {
                if !self.selection.contains(&item) {
                    self.selection = [item].into();
                }
            }
            (None, false) => self.selection.clear(),
            (None, true) => {}
        }
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point) {
        let before = self.to_plane(anchor.x, anchor.y);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = Point::new(
            before.x - anchor.x / self.zoom,
            before.y - anchor.y / self.zoom,
        );
        self.remember_view();
    }

    /// Everything in sight, at most at 100%.
    pub(crate) fn fit(&mut self, canvas: Canvas) {
        self.fit_pending = false;
        let Some(bounds) = self.bounds() else {
            self.pan = Point::new(-canvas.width / 2.0, -canvas.height / 3.0);
            return;
        };
        let margin = 56.0;
        let zoom_x = (canvas.width - margin * 2.0) / bounds.width().max(1.0);
        let zoom_y = (canvas.height - margin * 2.0) / bounds.height().max(1.0);
        self.zoom = zoom_x.min(zoom_y).clamp(MIN_ZOOM, 1.0);
        let center = bounds.center();
        self.pan = Point::new(
            center.x - canvas.width / 2.0 / self.zoom,
            center.y - canvas.height / 2.0 / self.zoom,
        );
        self.remember_view();
    }

    fn center_on(&mut self, item: Item, canvas: Canvas) {
        let Some(rect) = self.item_rect(item) else {
            return;
        };
        let center = rect.center();
        self.zoom = self.zoom.max(0.6);
        self.pan = Point::new(
            center.x - canvas.width / 2.0 / self.zoom,
            center.y - canvas.height / 2.0 / self.zoom,
        );
        self.remember_view();
    }

    /// The view goes into the layout file, without making the tab dirty.
    fn remember_view(&mut self) {
        self.layout.view = Some(View {
            zoom: (self.zoom * 100.0).round() / 100.0,
            x: self.pan.x.round(),
            y: self.pan.y.round(),
        });
    }

    fn marquee_end(&mut self, additive: bool) {
        let Some(super::state::Gesture::Marquee { from, to }) = self.gesture.take() else {
            return;
        };
        let area = phpide_schema::diagram::geometry::Rect {
            min: Point::new(from.x.min(to.x), from.y.min(to.y)),
            max: Point::new(from.x.max(to.x), from.y.max(to.y)),
        };
        let found = self.items_in(&area);
        if !additive {
            self.selection.clear();
        }
        self.selection.extend(found);
        if self.tool == Tool::Area {
            self.group_selection();
            self.tool = Tool::Select;
        }
    }

    fn on_event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::TableEdited { id, table, renames } => self.table_edited(id, *table, &renames),
            Event::Saved(Ok(modified)) => {
                self.dirty = false;
                self.disk = Some(modified);
            }
            Event::Saved(Err(error)) => {
                self.notice = Some(Notice {
                    text: format!("Could not save {}: {error}", self.title),
                    warning: true,
                    reload: false,
                });
            }
            Event::Changed { text, modified } => return self.changed_on_disk(&text, modified),
            Event::Exported(result) => {
                let (text, warning) = match result {
                    Ok(text) => (text, false),
                    Err(error) => (format!("Could not export: {error}"), true),
                };
                self.notice = Some(Notice {
                    text,
                    warning,
                    reload: false,
                });
            }
        }
        Vec::new()
    }

    /// The model and layout as files, written with the smallest change.
    fn save(&mut self) -> Effect {
        let text = dbml::write(&mut self.doc);
        self.end_joined();
        // What is on screen is what is in the file, to the unit.
        self.layout.round();
        Effect::Write {
            path: self.path.clone(),
            dbml: text,
            layout: self.layout.to_json(),
        }
    }

    fn changed_on_disk(&mut self, text: &str, modified: SystemTime) -> Vec<Effect> {
        if self.disk == Some(modified) {
            return Vec::new();
        }
        if self.dirty {
            self.notice = Some(Notice {
                text: format!("{} changed on disk.", self.title),
                warning: true,
                reload: true,
            });
            self.disk = Some(modified);
            return Vec::new();
        }
        match dbml::parse(text) {
            Ok(doc) => {
                self.doc = doc;
                self.disk = Some(modified);
                self.measure();
                self.notice = Some(Notice {
                    text: format!("{} was reloaded from disk.", self.title),
                    warning: false,
                    reload: false,
                });
            }
            Err(error) => {
                self.disk = Some(modified);
                self.notice = Some(Notice {
                    text: format!("{} changed on disk and does not read: {error}", self.title),
                    warning: true,
                    reload: false,
                });
            }
        }
        Vec::new()
    }

    fn open_table(&self, id: Option<u32>) -> Vec<Effect> {
        let tables = self
            .model()
            .tables
            .iter()
            .filter(|t| Some(t.id) != id)
            .map(|t| t.table.name.clone())
            .collect();
        let table = match id {
            Some(id) => match self.table(id) {
                Some(found) => found.table.clone(),
                None => return Vec::new(),
            },
            None => super::edits::new_table(self.model(), "new_table"),
        };
        vec![Effect::EditTable {
            id,
            table,
            tables,
            dialect: self.model().dialect,
        }]
    }
}
