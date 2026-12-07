//! Korgy: search and organize folders with stable IDs, aliases and tags.
//!
//! This library holds everything except the command line, which lives in
//! the `korgy-cli` crate (binary `gy`). See `SPEC.md` and `DESIGN.md`.

pub mod error;
pub mod fsops;
pub mod id;
pub mod index;
pub mod log;
pub mod name;
pub mod query;
pub mod root;
pub mod slug;
pub mod store;
pub mod time;

pub use error::{Error, ErrorKind, Result};

/// Version of the Korgy library.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
