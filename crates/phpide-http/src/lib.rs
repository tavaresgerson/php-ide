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
//!   reordering folders, requests and environments.
//! - [`vars`], [`secrets`] and [`prepare`]: variables by Bruno's
//!   precedence, secret values kept out of Git, and a request turned into
//!   the bytes to send; [`oauth2`] gets the tokens.
//! - [`sign`]: the auth modes that sign or answer a challenge besides
//!   Digest and OAuth 2 — [`ntlm`], [`aws`] (Signature v4), [`oauth1`],
//!   [`wsse`] and [`edgegrid`] (L-25).
//! - [`client`], [`cookies`] and [`digest`]: the HTTP transport, with
//!   [`h2`] (HTTP/2) and [`h3`] (HTTP/3), [`tls`] (CA and client
//!   certificates), [`proxy`] (HTTP, HTTPS, SOCKS) and [`body`] (bodies
//!   beyond memory, in a temporary file); [`config`] reads the
//!   collection's and the IDE's transport settings.
//! - [`graphql`]: the schema by introspection and completion from it.
//! - [`convert`] and [`postman`]: cURL in and out, PHP out, Postman in;
//!   [`json`] formats responses.
//! - [`script`] and [`exec`]: Bruno's scripts, assertions and tests in
//!   QuickJS, a request's whole run (scripts, auth, send, checks) and
//!   [`runner`]'s collection and folder runs, with [`run_data`]'s
//!   iterations and [`report`]'s JUnit, HTML and JSON reports;
//!   [`script_node`] resolves npm packages and backs the Node shims.
//! - [`store`] and [`globals`]: what a collection's session keeps between
//!   runs of the IDE (cookies, tokens, runtime variables) and Bruno's
//!   global environments.
//! - [`testing`]: an HTTP server for tests.

#[cfg(test)]
mod auth_tests;
pub mod aws;
pub mod body;
pub mod bru;
pub mod bru_example;
pub mod bru_map;
pub mod client;
pub mod collection;
pub mod config;
pub mod convert;
pub mod cookies;
pub mod digest;
pub mod docs;
pub mod edgegrid;
pub mod exec;
pub mod globals;
pub mod graphql;
pub mod h2;
pub mod h3;
pub mod json;
pub mod model;
pub mod ntlm;
pub mod oauth1;
pub mod oauth2;
pub mod ops;
pub mod pac;
pub mod postman;
pub mod prepare;
pub mod proxy;
pub mod report;
pub mod run_data;
pub mod runner;
pub mod script;
pub mod script_crypto;
pub mod script_node;
pub mod secrets;
pub mod sign;
pub mod store;
#[doc(hidden)]
pub mod testing;
pub mod tls;
#[cfg(test)]
mod transport_tests;
pub mod vars;
mod wire;
pub mod wsse;
pub mod yaml;
pub mod yaml_map;
