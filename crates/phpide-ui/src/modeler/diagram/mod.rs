//! Diagrams of a schema (Phase 26): a tab in place of the editor with the
//! tables as boxes and the foreign keys as lines, laid out automatically
//! or by hand, saved in the project (D22) and exported as PNG or SVG
//! (D25). `state` and `update` know nothing of egui; `view` and `canvas`
//! only draw and return actions; `service` runs the effects. The tab itself
//! lives in `modeler::tabs`.

pub(crate) mod canvas;
pub(crate) mod service;
pub(crate) mod state;
pub(crate) mod update;
pub(crate) mod view;

#[cfg(test)]
mod tests;
