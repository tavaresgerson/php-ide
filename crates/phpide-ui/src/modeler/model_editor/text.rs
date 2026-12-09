//! The DBML panel's side of a model tab (39.1), without egui: the text as
//! the canvas last left it, a text typed in the panel read into the model,
//! and where an element's block starts in the text.

use phpide_schema::dbml::{self, ParseError};

use super::state::{Item, ModelTab};

/// The DBML panel.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextState {
    pub(crate) open: bool,
    /// The model's text, as the canvas last left it or as it was typed.
    pub(crate) dbml: String,
    /// Bumped when `dbml` was written again from the model: the panel
    /// then shows it in place of what it has.
    pub(crate) version: u64,
    /// The model revision `dbml` describes.
    synced: u64,
    /// Why the text typed last does not read; the canvas keeps the model
    /// it had.
    pub(crate) error: Option<ParseError>,
    /// What the reader could not place in the text typed last.
    pub(crate) warnings: Vec<String>,
}

impl ModelTab {
    pub(crate) fn toggle_text(&mut self) {
        self.text.open = !self.text.open;
        self.text.synced = 0;
        self.sync_text();
    }

    /// Writes the text again after a change to the model, while the panel
    /// is open (writing is a pass over the model).
    pub(crate) fn sync_text(&mut self) {
        if !self.text.open || self.text.synced == self.revision {
            return;
        }
        let text = dbml::write(&mut self.doc);
        self.text.synced = self.revision;
        if text != self.text.dbml {
            self.text.dbml = text;
            self.text.version += 1;
            self.text.error = None;
            self.text.warnings.clear();
        }
    }

    /// The panel's text after a pause in typing: read into the model as
    /// one step, or kept aside with the reason it does not read.
    pub(crate) fn text_edited(&mut self, text: String) {
        if text == self.text.dbml {
            self.text.error = None;
            return;
        }
        match dbml::reparse(&text, self.model()) {
            Ok(doc) => {
                self.text.warnings = doc.warnings.clone();
                self.replace_doc(doc);
                self.text.dbml = text;
                self.text.synced = self.revision;
                self.text.error = None;
            }
            Err(error) => self.text.error = Some(error),
        }
    }

    /// The line (from 0) where the block of `item` starts in the text.
    pub(crate) fn block_line(&self, item: Item) -> Option<usize> {
        let model = self.model();
        let (keyword, names): (&str, Vec<String>) = match item {
            Item::Table(id) => {
                let table = self.table(id)?;
                ("Table", vec![table.qualified(), table.table.name.clone()])
            }
            Item::Enum(id) => {
                let found = model.enums.iter().find(|e| e.id == id)?;
                ("Enum", vec![found.qualified(), found.name.clone()])
            }
            Item::Area(id) => {
                let group = model.groups.iter().find(|g| g.id == id)?;
                ("TableGroup", vec![group.name.clone()])
            }
            Item::Note(id) => {
                let note = model.notes.iter().find(|n| n.id == id)?;
                ("Note", vec![note.name.clone()])
            }
            Item::Relation(_) | Item::ManyToMany(_) => return None,
        };
        self.text
            .dbml
            .lines()
            .position(|line| header_names(line, keyword).is_some_and(|n| names.contains(&n)))
    }
}

/// The name a block header line gives (`Table "core".users as u {`), when
/// the line starts with `keyword`.
pub(crate) fn header_names(line: &str, keyword: &str) -> Option<String> {
    let line = line.trim_start();
    let head = line.get(..keyword.len())?;
    let rest = &line[keyword.len()..];
    if !head.eq_ignore_ascii_case(keyword) || !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let name: String = rest
        .trim_start()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '[' && *c != '{')
        .filter(|c| *c != '"')
        .collect();
    (!name.is_empty()).then_some(name)
}
