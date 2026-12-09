//! The modeler's tabs — schema diagrams (Phase 26), schema comparisons
//! (Phase 27) and models (Phase 38) — shown in place of the editor, after
//! the file, diff, data and request tabs in the strip.

use eframe::egui;
use phpide_icons::IconId;

use super::compare::state::CompareTab;
use super::diagram::state::DiagramTab;
use super::model_editor::state::ModelTab;
use crate::design::components::Tab;

pub(crate) enum ModelerTab {
    Diagram(Box<DiagramTab>),
    Compare(Box<CompareTab>),
    Model(Box<ModelTab>),
}

impl ModelerTab {
    pub(crate) fn title(&self) -> &str {
        match self {
            ModelerTab::Diagram(tab) => &tab.title,
            ModelerTab::Compare(tab) => &tab.title,
            ModelerTab::Model(tab) => &tab.title,
        }
    }

    fn icon(&self) -> IconId {
        match self {
            ModelerTab::Diagram(_) => IconId::Schema,
            ModelerTab::Compare(_) => IconId::Diff,
            ModelerTab::Model(_) => IconId::Modeler,
        }
    }

    /// Unsaved changes (a model's).
    pub(crate) fn dirty(&self) -> bool {
        matches!(self, ModelerTab::Model(tab) if tab.dirty)
    }

    pub(crate) fn diagram(&self) -> Option<&DiagramTab> {
        match self {
            ModelerTab::Diagram(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn diagram_mut(&mut self) -> Option<&mut DiagramTab> {
        match self {
            ModelerTab::Diagram(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn compare_mut(&mut self) -> Option<&mut CompareTab> {
        match self {
            ModelerTab::Compare(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn model(&self) -> Option<&ModelTab> {
        match self {
            ModelerTab::Model(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn model_mut(&mut self) -> Option<&mut ModelTab> {
        match self {
            ModelerTab::Model(tab) => Some(tab),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct ModelerTabs {
    pub(crate) tabs: Vec<ModelerTab>,
    /// The tab shown instead of the editor.
    pub(crate) active: Option<usize>,
    /// File tab active when the modeler tab was shown: switching to another
    /// file tab hides it.
    shown_over: Option<Option<u64>>,
}

/// What the strip asks for.
pub(crate) enum StripAction {
    Focus(usize),
    Close(usize),
}

impl ModelerTabs {
    /// The diagram of `source` and `schema`, if open.
    pub(crate) fn find_diagram(&self, source: &str, schema: &str) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.diagram()
                .is_some_and(|d| d.source == source && d.schema == schema)
        })
    }

    /// The model of file `path`, if open.
    pub(crate) fn find_model(&self, path: &std::path::Path) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.model().is_some_and(|m| m.path == path))
    }

    /// Adds `tab` and shows it.
    pub(crate) fn push(&mut self, tab: ModelerTab, active_buffer: Option<u64>) -> usize {
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        self.focus(index, active_buffer);
        index
    }

    pub(crate) fn focus(&mut self, index: usize, active_buffer: Option<u64>) {
        if index < self.tabs.len() {
            self.active = Some(index);
            self.shown_over = Some(active_buffer);
        }
    }

    pub(crate) fn close(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        self.active = match self.active {
            Some(active) if active == index => {
                (!self.tabs.is_empty()).then(|| index.min(self.tabs.len() - 1))
            }
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
    }

    /// Hides the tab when another file tab became active.
    pub(crate) fn follow_editor(&mut self, active_buffer: Option<u64>) {
        if self.active.is_some() && self.shown_over.is_some_and(|shown| shown != active_buffer) {
            self.active = None;
        }
    }
}

/// The modeler's tabs of the strip; `shown` says whether the active one is
/// the view in front.
pub(crate) fn strip_tabs(tabs: &ModelerTabs, shown: bool, ui: &mut egui::Ui) -> Vec<StripAction> {
    let palette = crate::design::current(ui.ctx()).palette;
    let mut actions = Vec::new();
    for (index, tab) in tabs.tabs.iter().enumerate() {
        let active = shown && tabs.active == Some(index);
        let response = Tab::new(tab.title())
            .icon(tab.icon(), palette.accent)
            .active(active)
            .modified(tab.dirty())
            .show(ui);
        if active {
            response.response.scroll_to_me(None);
        }
        if response.close_clicked {
            actions.push(StripAction::Close(index));
        } else if response.response.clicked() {
            actions.push(StripAction::Focus(index));
        }
    }
    actions
}
