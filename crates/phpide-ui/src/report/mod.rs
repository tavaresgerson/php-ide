//! Help › Report a Problem… (step 30.1 of the stabilization plan, decision
//! D30): a dialog with the text of a GitHub issue — what the user writes,
//! plus the version, the system, how the IDE was installed, the PHP
//! language server and the last log lines or the crash report — which the
//! user reads and edits. "Open Issue on GitHub" opens the repository's issue
//! form in the browser, already filled in. Nothing is sent from the IDE:
//! the user submits the form on GitHub, or not.
//!
//! Model–View–Update (D33): [`state`] is the model, [`view`] draws it and
//! returns actions, [`update`] turns actions into effects (and builds the
//! issue URL), [`service`] gathers the facts and runs the effects (the
//! browser and the clipboard).

pub(crate) mod service;
pub(crate) mod state;
pub(crate) mod update;
pub(crate) mod view;

#[cfg(test)]
mod tests;

pub(crate) use state::{Kind, ReportDialog};
