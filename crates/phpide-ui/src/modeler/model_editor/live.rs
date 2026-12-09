//! A connected schema in the model tab (41.3, D39): Diagram… on a schema
//! opens the same editor, its tables read from the explorer's catalog and
//! changed only through the table dialog, which runs DDL (D23). What the
//! tab keeps is the layout, saved as it changes in
//! `.phpide/diagrams/<source>.<schema>.json` (the file of Phase 26), and
//! Save as Model… writes the schema to a `.dbml` file. No egui here (D33).

use std::path::PathBuf;

use phpide_schema::dbml::Document;
use phpide_schema::dbmodel::import::from_tables;
use phpide_schema::dbmodel::layout::ModelLayout;
use phpide_schema::dbmodel::Model;
use phpide_schema::{Dialect, Table};

use super::history::History;
use super::state::{Cardinality, Gesture, Item, ModelTab, Notice, Tool};
use super::update::{Action, Effect};

/// The schema a tab shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Live {
    pub(crate) source: String,
    pub(crate) source_name: String,
    pub(crate) schema: String,
    pub(crate) dialect: Dialect,
    /// Where the layout is kept.
    pub(crate) layout: PathBuf,
    /// The catalog revision the tables were read at; `None`: not yet.
    pub(crate) revision: Option<u64>,
    /// The layout read from the file, kept until the tables arrive (an
    /// empty model would drop its places).
    pub(crate) saved: Option<ModelLayout>,
}

/// What a tab on a connected schema asks of the services.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LiveEffect {
    /// Modify Table… (the table dialog runs the DDL).
    Modify(String),
    NewTable,
    /// Modify Table… of `child` with a foreign key to `parent` filled in
    /// (from `column` when the line started on one).
    Link {
        child: String,
        column: Option<String>,
        parent: String,
    },
    OpenData(String),
    /// Read the schema again.
    Refresh,
    SaveLayout,
    SaveAsModel,
}

/// The tools of a connected schema: no areas or notes, which the database
/// would not keep.
const LIVE_TOOLS: [Tool; 4] = [Tool::Select, Tool::Hand, Tool::Table, Tool::Relation];

const READ_ONLY: &str = "These are the database's own tables: change them with Modify Table… (double click) or New Table…, or use Save as Model… to edit a copy.";

impl ModelTab {
    /// A tab on `live`'s schema, empty until its tables are read.
    pub(crate) fn connected(mut live: Live, path: PathBuf, layout: ModelLayout) -> Self {
        let doc = Document::new(Model::new(live.dialect));
        live.saved = Some(layout.clone());
        let mut tab = ModelTab::new(path, doc, layout);
        tab.title = format!("{} diagram", live.schema);
        tab.live = Some(live);
        tab
    }

    /// The tools of the dock.
    pub(crate) fn tools(&self) -> &'static [Tool] {
        if self.live.is_some() {
            &LIVE_TOOLS
        } else {
            &Tool::ALL
        }
    }

    /// The schema's tables as the explorer read them at `revision`; the
    /// selection follows the tables by name.
    pub(crate) fn tables_read(&mut self, tables: Vec<Table>, revision: u64) {
        let selected: Vec<String> = self
            .selected_tables()
            .into_iter()
            .filter_map(|id| self.name_of(id))
            .collect();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let first = live.revision.is_none();
        live.revision = Some(revision);
        if let Some(saved) = live.saved.take() {
            self.layout = saved;
        }
        self.doc = Document::new(from_tables(live.dialect, tables));
        self.history = History::default();
        self.rename = None;
        self.gesture = None;
        self.measure();
        self.selection = selected
            .iter()
            .filter_map(|name| self.model().table(name))
            .map(|t| Item::Table(t.id))
            .collect();
        if first && self.layout.view.is_none() {
            self.fit_pending = true;
        }
    }

    /// An action on a connected schema: `None` lets it through (the view,
    /// the selection, the layout); otherwise what it asks for instead.
    pub(crate) fn live_act(&mut self, action: &Action) -> Option<Vec<Effect>> {
        self.live.as_ref()?;
        let effect = match action {
            Action::OpenTable(Some(id))
            | Action::StartRename(Item::Table(id))
            | Action::StartColumnRename { id, .. } => {
                LiveEffect::Modify(self.name_of(*id).unwrap_or_default())
            }
            Action::OpenTable(None) | Action::PlaceTable(_) => {
                self.tool = Tool::Select;
                LiveEffect::NewTable
            }
            Action::LinkEnd { target } => return Some(self.live_link(target.as_ref())),
            Action::Reload => LiveEffect::Refresh,
            Action::Live(effect) => effect.clone(),
            Action::Save | Action::KeepMine => return Some(Vec::new()),
            Action::SetTool(tool) if !LIVE_TOOLS.contains(tool) => return Some(Vec::new()),
            other if changes_the_model(other) => {
                self.notice = Some(Notice {
                    text: READ_ONLY.into(),
                    warning: false,
                    reload: false,
                });
                return Some(Vec::new());
            }
            _ => return None,
        };
        Some(vec![Effect::Live(effect)])
    }

    /// A relationship drawn on a connected schema: Modify Table… of the
    /// table it started from.
    fn live_link(&mut self, target: Option<&(u32, Option<String>)>) -> Vec<Effect> {
        let Some(Gesture::Link { table, column, .. }) = self.gesture.take() else {
            return Vec::new();
        };
        let to = target.and_then(|(id, _)| self.name_of(*id));
        match (self.name_of(table), to) {
            (Some(child), Some(parent)) => vec![Effect::Live(LiveEffect::Link {
                child,
                column,
                parent,
            })],
            _ => Vec::new(),
        }
    }

    /// After an action on a connected schema: the layout is saved when it
    /// changed, once a drag is over.
    pub(crate) fn live_settle(&mut self, moving: bool) -> Option<Effect> {
        if self.live.is_none() || !self.dirty || moving {
            return None;
        }
        self.dirty = false;
        Some(Effect::Live(LiveEffect::SaveLayout))
    }
}

/// What would change the tables themselves, which only DDL does here.
fn changes_the_model(action: &Action) -> bool {
    matches!(
        action,
        Action::Delete
            | Action::Duplicate
            | Action::Cut
            | Action::Paste(_)
            | Action::GroupSelection
            | Action::Color(_)
            | Action::Edit(_)
            | Action::StartRename(_)
            | Action::StartColumnRename { .. }
            | Action::AddColumn(_)
            | Action::AddEnum
            | Action::PlaceNote(_)
            | Action::ResizeNote { .. }
            | Action::TextEdited(_)
            | Action::OpenImport
            | Action::Import(..)
            | Action::OpenSync { .. }
            | Action::FromDatabase(_)
            | Action::SetCardinality(Cardinality::ManyToMany)
    )
}
