//! Undo and redo of a model tab (38.6), as whole snapshots of the document
//! and its layout (Command pattern over snapshots: every edit is one step).
//! The document keeps the text each block was read from, so undoing an
//! edit made in the DBML panel (39.1) gives back the text as it was typed.
//! Typing in a field joins the steps of the same field into one, and a
//! drag is one step however many frames it lasts.

use phpide_schema::dbml::Document;
use phpide_schema::dbmodel::layout::ModelLayout;
use phpide_schema::dbmodel::Model;

use super::state::ModelTab;

/// How many steps are kept.
const LIMIT: usize = 200;

#[derive(Debug, Clone)]
struct Snapshot {
    doc: Document,
    layout: ModelLayout,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The field the last step came from: typing in it again joins it.
    last_key: Option<String>,
}

impl History {
    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

impl ModelTab {
    /// One step: the state before `edit` is kept for undo.
    pub(crate) fn change(&mut self, edit: impl FnOnce(&mut Model, &mut ModelLayout)) {
        self.checkpoint(None);
        self.apply(edit);
    }

    /// A step that joins the previous one when it came from the same field
    /// (`key`), so typing a note is one step and not one per letter.
    pub(crate) fn change_joined(
        &mut self,
        key: &str,
        edit: impl FnOnce(&mut Model, &mut ModelLayout),
    ) {
        if self.history.last_key.as_deref() != Some(key) {
            self.checkpoint(Some(key.to_string()));
        }
        self.apply(edit);
    }

    /// Keeps the current state for undo (the start of a drag).
    pub(crate) fn checkpoint(&mut self, key: Option<String>) {
        self.history.undo.push(Snapshot {
            doc: self.doc.clone(),
            layout: self.layout.clone(),
        });
        if self.history.undo.len() > LIMIT {
            self.history.undo.remove(0);
        }
        self.history.redo.clear();
        self.history.last_key = key;
    }

    /// One step that replaces the whole document (the DBML panel's text).
    pub(crate) fn replace_doc(&mut self, doc: Document) {
        self.checkpoint(None);
        self.doc = doc;
        self.dirty = true;
        self.measure();
    }

    fn apply(&mut self, edit: impl FnOnce(&mut Model, &mut ModelLayout)) {
        edit(&mut self.doc.model, &mut self.layout);
        self.dirty = true;
        self.measure();
    }

    pub(crate) fn undo(&mut self) {
        let Some(previous) = self.history.undo.pop() else {
            return;
        };
        let current = self.swap(previous);
        self.history.redo.push(current);
    }

    pub(crate) fn redo(&mut self) {
        let Some(next) = self.history.redo.pop() else {
            return;
        };
        let current = self.swap(next);
        self.history.undo.push(current);
    }

    fn swap(&mut self, snapshot: Snapshot) -> Snapshot {
        let current = Snapshot {
            doc: std::mem::replace(&mut self.doc, snapshot.doc),
            layout: std::mem::replace(&mut self.layout, snapshot.layout),
        };
        self.history.last_key = None;
        self.dirty = true;
        self.rename = None;
        self.measure();
        current
    }

    /// Ends a joined run (a field lost focus).
    pub(crate) fn end_joined(&mut self) {
        self.history.last_key = None;
    }
}
