//! The hub: one place where a team's code, tasks and conversations come together. Everything about
//! a project is in one SQLite file, and everything that happens goes through [`Project::call`].
//!
//! ```text
//! hub        a call: edits in, the command, what the directory should hold
//! team       who belongs to the team, and who is here       called     what they are called
//! desk       an agent's directory follows its work
//! work       who is on what: start, save, undo
//! tasks      what is to do, and who is on it
//! landing    the way to trunk        reviews    second opinions that repair
//! checking   what checks found out   proof      what shows that work does what it should
//! talk       what is said, who hears it and when       chat       reading it
//! near       who is in whose way
//! mind       what each agent has read, and what of it is no longer true
//! show       looking things up       names      names in texts
//! merging    merges with names, reasons and a list of what is left to settle
//! view       what people see
//! versions   what differs between two versions of a file
//! doors      every address, and what somebody needs there
//! people     who somebody is, whose a project is, and who is in it
//! project    reading and writing     db, store, rows, bell    what that stands on
//! counts     how much changed
//! care       keeps a project small, and a good copy of it
//! mirror     where it came from in Git, and where it goes
//! server     the hub as a process, and over HTTP
//! ```

pub mod bell;
mod called;
pub mod care;
pub mod chat;
pub mod checking;
pub mod counts;
mod db;
mod desk;
pub mod doors;
pub mod hub;
pub mod landing;
mod merging;
mod mind;
mod mirror;
mod models;
mod names;
mod near;
pub mod people;
pub mod project;
pub mod profile;
mod proof;
mod reviews;
pub mod rows;
mod running;
pub mod server;
pub mod show;
mod store;
mod taken;
mod talk;
mod tasks;
pub mod team;
pub mod view;
mod versions;
mod work;

pub use bell::Topic;
pub use hub::{Answer, Caller, Hub};
pub use project::Project;
pub use team::Newcomer;

#[cfg(test)]
extern crate self as knujia_hub;
#[cfg(test)]
#[path = "../tests/it/main.rs"]
mod it;
