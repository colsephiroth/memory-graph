//! A local graph memory for Claude.
//!
//! Memories are nodes and links say how they relate. There are two ways to read:
//! [`Store::scan`] returns one-line summaries and changes nothing, while
//! [`Store::open`] returns the full memory and strengthens it.

#[cfg(feature = "server")]
pub mod access;
mod error;
mod log;
pub mod mcp;
mod meaning;
#[cfg(feature = "meaning")]
pub mod minilm;
mod model;
pub mod project;
mod query;
pub mod render;
mod search;
#[cfg(feature = "server")]
pub mod server;
mod store;
pub mod strength;
pub mod time;

pub use error::{Error, Result};
pub use meaning::Model;
pub use model::{Id, Label, Link, Memory, Review, Tally, Use, Version};
pub use query::Table;
pub use store::{
    Backup, Correction, Hit, Neighbour, NewMemory, Opened, ProjectStats, Saved, Start, Stats,
    Store, Tidied, Tier, Via, Weighed, WeighedLink,
};
