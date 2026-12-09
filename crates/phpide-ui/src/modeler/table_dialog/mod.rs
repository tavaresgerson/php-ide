//! New Table… and Modify Table… (25.1): tabs for columns, keys, foreign
//! keys, indexes and checks, with the DDL preview always in sight; Execute
//! (D23) or Open in Console. `state` and `update` know nothing of egui;
//! `view` and `grids` only draw and return actions.

mod grids;
pub(crate) mod state;
pub(crate) mod update;
pub(crate) mod view;

pub(crate) use state::TableDialog;
pub(crate) use update::{Effect, Event};

#[cfg(test)]
mod tests;
