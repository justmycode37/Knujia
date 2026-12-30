//! The hub: one place where a team's code, tasks and conversations come together. Everything about
//! a project is in one SQLite file, and everything that happens goes through [`Project::call`].
//!
//! ```text
//! hub        a call: edits in, the command, what the directory should hold
//! team       who belongs to the team, and who is here
//! desk       an agent's directory follows its work
//! work       who is on what: start, save, undo
//! tasks      tasks, and the wishes of people that they come from
//! landing    the way to trunk        reviews    second opinions that repair
//! checking   what checks found out   proof      what shows that work does what it should
//! crew       agents that the hub itself brings in and keeps going
//! preview    the product itself, to try it
//! talk       messages and news       near       who is in whose way
//! mind       what each agent has read, and what of it is no longer true
//! show       looking things up       names      names in texts
//! merging    merges with names, reasons and a list of what is left to settle
//! view       what people see
//! versions   what differs between two versions of a file
//! project    reading and writing     db, store, rows, bell    what that stands on
//! server     the hub as a process, and over HTTP
//! ```

pub mod bell;
mod checking;
pub mod crew;
mod db;
mod desk;
pub mod hub;
pub mod landing;
mod merging;
mod mind;
mod names;
mod near;
mod preview;
pub mod project;
mod proof;
mod reviews;
pub mod rows;
pub mod server;
mod show;
mod store;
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
