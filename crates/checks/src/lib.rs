//! Runs a project's commands on snapshots: its checks and its measurements.
//! Each runs in a slot, a directory that is brought to the snapshot and stays warm for the next
//! one, inside a sandbox. This crate remembers nothing: what is to run, and what a result means, is for the hub
//! to say, which may be far away.
//!
//! ```ignore
//! let slots = Slots::new(&hub.join("slots/shop"), 4, &std::env::home_dir()?, &[&knujia_home])?;
//! let slot = slots.take(&store, tree, was_trunk, &stop)?;  // waits for a free one
//! let outcome = run(&slot, &policy.checks[0], &stop);    // never fails: see `Ended`
//! ```

pub mod guess;
mod line;
mod load;
mod output;
mod run;
mod runner;
mod sandbox;
mod slots;

pub use run::{Ended, Outcome, Stop, run};
pub use runner::{Hub, Runner};
pub use sandbox::{PASSED_ON, guard, inside, sweep};
pub use slots::{Slot, Slots};
pub use knujia_folder::Origin;

#[cfg(test)]
extern crate self as knujia_checks;
#[cfg(test)]
#[path = "../tests/it/main.rs"]
mod it;
