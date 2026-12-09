//! Schema comparison and migration (Phase 27): two sides (two data
//! sources, two schemas, or a schema and a DDL file), the differences by
//! table and by change with check boxes, the DDL of both sides, and the
//! migration script, editable and run on the target (D23). `state` and
//! `update` know nothing of egui; `view` and `rows` only draw.

pub(crate) mod describe;
mod pickers;
pub(crate) mod rows;
pub(crate) mod service;
pub(crate) mod state;
pub(crate) mod update;
pub(crate) mod view;

#[cfg(test)]
mod tests;
