//! HTTP Client: Bruno collections in both of Bruno's formats (D14).
//!
//! - [`yaml`]: OpenCollection YAML (`opencollection.yml`), read into an
//!   order-keeping tree and written the way Bruno writes it.
//! - [`bru`]: the `.bru` format (`bruno.json`), kept block by block so what
//!   the IDE does not change is written back as it was.
//! - [`model`]: requests, folders and environments apart from the format;
//!   [`bru_map`] and [`yaml_map`] read them from and write them to each.
//! - [`collection`]: collections on disk, their tree, and files that save
//!   only what changed.
//! - [`ops`]: finding collections in a project, adding, renaming and
//!   reordering folders and requests.

pub mod bru;
pub mod bru_map;
pub mod collection;
pub mod model;
pub mod ops;
pub mod yaml;
pub mod yaml_map;
