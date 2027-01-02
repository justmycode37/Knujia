//! What every part of Knujia shares: names for things, snapshots, diffs, merges, and the one
//! table that says which commands there are. Nothing in here touches a disk or a network.

pub mod commands;
pub mod computer;
pub mod diff;
pub mod error;
pub mod hash;
pub mod ids;
pub mod kept;
pub mod keys;
pub mod leaks;
pub mod merge;
pub mod objects;
pub mod paths;
pub mod plug;
pub mod policy;
pub mod reply;
pub mod sealed;
pub mod time;
pub mod wire;
pub mod words;

pub use error::{Error, Result};
pub use hash::Hash;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
extern crate self as knujia_core;
#[cfg(test)]
#[path = "../tests/blocks.rs"]
mod blocks;
#[cfg(test)]
#[path = "../tests/same_place.rs"]
mod same_place;
