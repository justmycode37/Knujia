//! Runs a project's commands on snapshots: its checks, its measurements, and the product itself.
//! Each runs in a slot, a directory that is brought to the snapshot and stays warm for the next
//! one, inside a sandbox. This crate remembers nothing: what a result means is for the hub to say.
//!
//! ```ignore
//! let slots = Slots::new(&hub.join("slots/shop"), 4, &std::env::home_dir()?, &[&knujia_home])?;
//! let slot = slots.take(&store, tree, was_trunk, &stop)?;  // waits for a free one
//! let outcome = run(&slot, &policy.checks[0], &stop);    // never fails: see `Ended`
//! let product = start(slot, &preview, &stop)?;           // `product.entrance.connect()` leads there
//! ```

mod connection;
mod group;
pub mod guess;
mod load;
mod output;
mod product;
mod run;
mod sandbox;
mod slots;

pub use connection::{Entrance, can_look, is_over, taker};
pub use product::{Preview, Products, Running, start};
pub use run::{Ended, Outcome, Stop, run};
pub use group::Group;
pub use sandbox::{PASSED_ON, Walls, confine, guard, inside, is_blind_in, processes, sweep, tools};
pub use slots::{Slot, Slots, lay_out, spare};
pub use knujia_folder::remove_all;

#[cfg(test)]
extern crate self as knujia_checks;
#[cfg(test)]
#[path = "../tests/it/main.rs"]
mod it;
