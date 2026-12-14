//! DBML, the model's file format (PLANO-3X, D38 and 37.2): the open format
//! of dbdiagram.io, also read and written by ChartDB.
//!
//! [`parse`] reads a file into a [`Document`]: the [`Model`] and, for each
//! top-level block, its original text. [`write()`] writes the model back
//! with the smallest change: a block whose content did not change comes
//! back byte for byte, with its comments; a changed one is written again
//! in the canonical form; new ones go at the end. Blocks the modeler does
//! not edit (`TablePartial`, `records`, `Metadata`…) are kept as read.

mod complete;
mod ids;
mod lexer;
mod parser;
mod refs;
mod render;
mod settings;
mod table;
mod writer;

use crate::dbmodel::Model;

pub use complete::{complete, Completions, Suggestion, SuggestionKind};
pub use writer::render_model;

/// A parse error, with the place it was found (1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Which element of the model a block of the file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Project,
    Table(u32),
    Ref(u32),
    ManyToMany(u32),
    Enum(u32),
    Group(u32),
    Note(u32),
    Raw(u32),
}

/// A top-level block as it was in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceItem {
    pub key: Key,
    /// Blank lines and comments before the block.
    pub leading: String,
    pub body: String,
}

/// A model and the text it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub model: Model,
    /// What the reader could not place (a ref to an unknown table…); the
    /// text is kept as it was.
    pub warnings: Vec<String>,
    pub(crate) items: Vec<SourceItem>,
    pub(crate) trailing: String,
    /// The model as last read or written: a block is written again only
    /// when its element differs from this.
    pub(crate) base: Model,
}

impl Document {
    /// A document with no text yet (a new model).
    pub fn new(model: Model) -> Self {
        Document {
            base: Model::new(model.dialect),
            model,
            warnings: Vec::new(),
            items: Vec::new(),
            trailing: String::new(),
        }
    }
}

/// Reads a DBML text.
pub fn parse(text: &str) -> Result<Document, ParseError> {
    parser::parse(text)
}

/// Reads `text` as a new version of `previous` (the text panel, 39.1):
/// what kept its name keeps its id, so a selection, the undo steps and
/// the minimal rewrite still recognize it.
pub fn reparse(text: &str, previous: &Model) -> Result<Document, ParseError> {
    let mut document = parser::parse(text)?;
    ids::keep_ids(&mut document, previous);
    Ok(document)
}

/// The document's text with the model's current content, written with the
/// smallest change; the document then remembers this text as its own.
pub fn write(document: &mut Document) -> String {
    writer::write(document)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
