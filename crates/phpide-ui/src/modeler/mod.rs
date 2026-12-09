//! The database modeler's interface (PLANO-3X, D21): the table dialog of
//! Phase 25, the diagrams of Phase 26 and the schema comparison of Phase 27, in Model–View–Update form (D33) over the `phpide-schema`
//! crate. Only the public API of the Database tool window is used.

pub(crate) mod compare;
pub(crate) mod diagram;
pub(crate) mod model_editor;
pub(crate) mod mvu;
pub(crate) mod script_runner;
pub(crate) mod service;
pub(crate) mod table_dialog;
pub(crate) mod tabs;
