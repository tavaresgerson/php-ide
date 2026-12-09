//! The model editor (PLANO-3X, Phase 38, D37–D39): a `.dbml` model of the
//! project open in a tab — tables, relationships, enums, areas and notes on
//! a canvas, with the Outline and the Inspector beside it — drawn from
//! scratch or imported from SQL, with no database needed; or a connected
//! schema in the same editor (`live`, 41.3), changed through DDL.
//!
//! `state`, `update` and the edits (`edits`, `arrange`, `links`,
//! `inspect`, `clipboard`, `history`, `text`) know nothing of egui; `view` only draws and
//! returns actions; `service` reads and writes the files and runs the
//! effects. The tool window listing the models is `panel`; New Model… is
//! `new_model`; Create in Database… and
//! Synchronize… are `sync`.

mod arrange;
pub(crate) mod clipboard;
pub(crate) mod edits;
mod export;
pub(crate) mod geometry;
pub(crate) mod history;
pub(crate) mod inspect;
mod kinds;
mod links;
pub(crate) mod live;
pub(crate) mod live_service;
pub(crate) mod new_model;
pub(crate) mod panel;
pub(crate) mod service;
pub(crate) mod state;
pub(crate) mod sync;
pub(crate) mod text;
pub(crate) mod update;
pub(crate) mod view;

pub(crate) use view::input::owns_shortcut;

/// Whether `path` is a model the Modeler opens (`.dbml`).
pub(crate) fn is_model(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dbml"))
}

#[cfg(test)]
mod tests;
