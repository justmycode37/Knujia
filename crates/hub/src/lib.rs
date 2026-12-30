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
//! talk       messages and news       near       who is in whose way
//! promises   code that will exist    notes      what others should know
//! mind       what each agent has read, and what of it is no longer true
//! show       looking things up       names      names in texts
//! merging    merges with names, reasons and a list of what is left to settle
//! project    reading and writing     db, store, rows, bell    what that stands on
//! ```

pub mod bell;
mod db;
mod desk;
pub mod hub;
mod landing;
mod merging;
mod mind;
mod names;
mod near;
mod notes;
pub mod project;
mod promises;
mod reviews;
pub mod rows;
mod show;
mod store;
mod talk;
mod tasks;
pub mod team;
mod work;

pub use bell::Topic;
pub use hub::{Answer, Caller, Hub};
pub use project::Project;
pub use team::Newcomer;
