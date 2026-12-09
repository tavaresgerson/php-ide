//! Core of the database modeler (PLANO-3X).
//!
//! * [`model`] — the editable table model, one per dialect;
//! * [`catalog`] — the model built from the introspection of `phpide-db`,
//!   with the server's quirks smoothed out (MariaDB's display widths and
//!   JSON checks, PostgreSQL's `serial`, MySQL's unquoted defaults);
//! * [`diff`] — the smallest list of changes between two versions of a table;
//! * [`ddl`] — `CREATE`, `ALTER` and `DROP` per dialect (Strategy), with
//!   SQLite's table rebuild where it cannot alter in place;
//! * [`ddl_file`], [`compare`], [`diagram`] — DDL files, schema comparison
//!   and diagrams (Phases 26 and 27);
//! * [`dbmodel`] and [`dbml`] — the project's model kept as a DBML file,
//!   with its layout, its SQL and its import (Phase 37).
//!
//! No UI and no connection (D21): everything here is pure and tested without
//! a server; `tests/round_trip.rs` applies the DDL to real servers.

pub mod catalog;
pub mod compare;
pub mod dbml;
pub mod dbmodel;
pub mod ddl;
pub mod ddl_file;
pub mod diagram;
pub mod diff;
pub mod model;
mod sql;

pub use ddl::{alter_script, generator, DdlDialect, Script};
pub use diff::{diff_tables, Change, ColumnChange};
pub use model::*;
