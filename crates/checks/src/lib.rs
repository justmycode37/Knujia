//! Runs a project's commands on snapshots: its checks, its measurements, and the product itself.
//! Each runs in a slot, a directory that is brought to the snapshot and stays warm for the next
//! one, inside a sandbox. This crate remembers nothing: what a result means is for the hub to say.
//!
//! ```ignore
//! let slots = Slots::new(&hub.join("slots/shop"), 4, &std::env::home_dir()?, &[&knujia_home])?;
//! let slot = slots.take(&store, tree, &stop)?;           // waits for a free one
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

pub use connection::Entrance;
pub use product::{Preview, Products, Running, start};
pub use run::{Ended, Outcome, Stop, run};
pub use group::Group;
pub use sandbox::{Walls, confine, inside, sweep, tools};
pub use slots::{Slot, Slots, lay_out, spare};
