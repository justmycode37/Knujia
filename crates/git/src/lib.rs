//! The bridge to Git. A project can come from Git, and it can live there at the same time: every
//! change of trunk becomes a commit in a repository of its own, a [`Mirror`], which can keep a
//! branch on GitHub up to date. What people push to that branch comes back as work to land.
//!
//! The same trunk gives the same commits on every computer, so a mirror that was lost grows back,
//! and nobody ever has to force a push. That is why the form of a commit must never change.
//!
//! Git is called as a program. Without it everything else works, and a mirror says `no_git`.

mod import;
mod mirror;
mod objects;
mod program;
mod write;

pub use mirror::Mirror;

use knujia_core::Hash;
use knujia_core::ids::{ChangeId, TaskId};
use knujia_core::objects::NewObjects;
use knujia_core::time::Millis;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// A change of trunk on its way out.
#[derive(Clone, Debug)]
pub struct Change {
    pub id: ChangeId,
    pub tree: Hash,
    /// A person's name or an agent's.
    pub author: String,
    pub person: bool,
    /// Empty if unknown.
    pub model: String,
    pub at: Millis,
    pub summary: String,
    pub why: String,
    pub ruled_out: String,
    pub task: Option<TaskId>,
    pub reviewers: Vec<String>,
    /// What came with the change if it brings commits in.
    pub origin: Option<Origin>,
}

/// A commit on its way in, or several that were pushed together.
#[derive(Clone, Debug)]
pub struct Commit {
    pub author: String,
    pub at: Millis,
    pub summary: String,
    /// The rest of the message, without lines that only programs read.
    pub why: String,
    pub tree: Hash,
    /// Has to be stored with the change that this becomes.
    pub origin: Origin,
}

/// Which commit a change comes from. Whoever stores changes keeps this as it is, and hands it back
/// in [`Change`]. Without it the mirror would tell the same thing a second time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    commit: String,
    /// The snapshot of that commit. A change with another one was merged or repaired on its way in.
    tree: Hash,
    /// What the commit changed and Knujia can't hold, such as submodules: mode and object by path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    unseen: BTreeMap<String, Option<(String, String)>>,
}

impl Origin {
    pub fn commit(&self) -> &str {
        &self.commit
    }
}

/// Work that people pushed. Merging `commit.tree` into trunk with `base` as the common ancestor
/// brings it in.
///
/// Some change has to carry `commit.origin` in the end, whatever comes of it: also if there is
/// nothing to merge, or if the work is left out. Until then nothing can be pushed.
#[derive(Debug)]
pub struct Incoming {
    pub base: Hash,
    pub commit: Commit,
    pub objects: NewObjects,
}

/// A Git repository of a person, as far as setting up a project needs to know.
#[derive(Debug, PartialEq, Eq)]
pub struct Repository {
    /// The branch it is on.
    pub branch: Option<String>,
    /// Where its `origin` is.
    pub remote: Option<String>,
}

/// Looks at a directory. `None` if it isn't the top of a Git repository with at least one commit.
pub fn repository(dir: &Path) -> Option<Repository> {
    let ask = |args: &[&str]| program::ask(dir, args);
    // The way up to the top of the repository is empty at the top.
    let top = ask(&["rev-parse", "--show-cdup", "--verify", "HEAD"])?;
    top.starts_with('\n').then(|| {
        let line = |args| ask(args).map(|text| text.trim_end().to_string());
        Repository { branch: line(&["symbolic-ref", "--short", "HEAD"]), remote: line(&["remote", "get-url", "origin"]) }
    })
}
