//! The bridge to Git. A project can come from Git, and it can live there at the same time: every
//! change of trunk becomes a commit in a repository of its own, a [`Mirror`], which can keep a
//! branch on GitHub up to date. What people push to that branch comes back as work to land.
//!
//! The same trunk gives the same commits on every computer, so a mirror that was lost grows back,
//! and nobody ever has to force a push. That is why the form of a commit must never change.
//!
//! Git is called as a program. Without it everything else works, and a mirror says `no_git`.

mod far;
mod import;
mod mirror;
mod objects;
mod open;
mod pack;
mod past;
mod program;
mod write;

pub use far::{Link, Look, is_newest, look, origin};
pub use import::Arrived;
pub use mirror::{Came, Mirror, Old};
pub use open::{Ask, Open, PART, refusal};
pub use pack::{Packed, addresses, pack};
pub use past::{Past, is_all_in};
pub use program::{no_room, size};

use knujia_core::Hash;
use knujia_core::ids::{ChangeId, TaskId};
use knujia_core::objects::NewObjects;
use knujia_core::time::Millis;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A change of trunk on its way out.
#[derive(Clone, Debug)]
pub struct Change {
    pub id: ChangeId,
    pub tree: Hash,
    /// A person's name or an agent's.
    pub author: String,
    pub person: bool,
    /// In whose name it goes out, as in "Pat <pat@example.org>". Without one it has an address that
    /// belongs to nobody, and services that deploy only for people they know leave it alone. An author
    /// with another name is named, too.
    pub on_behalf_of: Option<String>,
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
    /// How far its clock was ahead of UTC.
    pub zone: Millis,
    /// The address of its author, in small letters. Only to find out whose it is, and never to be stored.
    pub address: String,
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
    /// Where its `origin` is, if that isn't another folder.
    pub remote: Option<String>,
}

/// Where a person's repository is shared with others.
#[derive(Debug, PartialEq, Eq)]
pub struct Shared {
    pub remote: String,
    pub branch: String,
    /// Who they are in its commits.
    pub person: Option<String>,
}

/// Where the `origin` of a repository is, if whoever sits here may push to it right now, and has in
/// front of them what everybody gets there: its main branch, not something half done. Trunk holds what is
/// in the folder, so where Git has something else for that, a submodule or what a filter makes of a file
/// (Git LFS, git-crypt, another encoding), it would be replaced there, and what is encrypted could be read by everybody.
/// Nothing is pushed, nobody is asked for a password, and it takes seconds at most.
///
/// An origin that is another folder isn't one. It may have come along with this one, and Git runs programs that are
/// named there when somebody pushes. Whoever wants that can still say so.
pub fn shared(dir: &Path) -> Option<Shared> {
    let line = |args: &[&str]| program::ask(dir, args).map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
    let Repository { branch: Some(branch), .. } = repository(dir)? else { return None };
    for makes in ["filter", "ident", "working-tree-encoding"] {
        let made = program::ask(dir, &["ls-files", "--", &format!(":(exclude,attr:!{makes})"), &format!(":(exclude,attr:-{makes})")])?;
        if !made.is_empty() {
            return None;
        }
    }
    if !with_other_ends(dir).is_empty() || program::ask(dir, &["ls-files", "--stage"])?.lines().any(|line| line.starts_with("160000 ")) {
        return None;
    }
    let remote = line(&["remote", "get-url", "--push", "origin"])?;
    let head = program::ask_far(dir, &["ls-remote", "--symref", "--", &remote, "HEAD"])?;
    let main = head.lines().find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"));
    if main.is_some_and(|main| main != branch) {
        return None;
    }
    program::ask_far(dir, &["push", "--dry-run", "--no-verify", "--quiet", "--recurse-submodules=no", "--", &remote, &format!("{}:refs/heads/knujia-may-push", line(&["rev-parse", "HEAD"])?)])?;
    let person = line(&["config", "user.name"]).zip(line(&["config", "user.email"])).map(|(name, address)| format!("{name} <{address}>"));
    Some(Shared { remote, branch, person })
}

/// Files that have other line endings in the folder than Git keeps for everybody, because its settings
/// say so (`eol=crlf`, `core.autocrlf`): Git takes the "\r" before a "\n" out of them.
pub fn with_other_ends(dir: &Path) -> Vec<String> {
    let always = program::ask(dir, &["config", "core.autocrlf"]).is_some_and(|set| ["true", "input"].contains(&set.trim()));
    let files = program::ask(dir, &["ls-files", "--eol", "-z", "--cached", "--others", "--exclude-standard"]).unwrap_or_default();
    let differs = |line: &str| {
        // "i/lf    w/crlf  attr/text eol=crlf      \trun.bat"
        let (info, path) = line.split_once('\t')?;
        let (kept, here, says) = (info.split_ascii_whitespace().next()?, info.split_ascii_whitespace().nth(1)?, info.split_once("attr/")?.1);
        let is_changed = says.starts_with("text") || says.trim().is_empty() && always;
        (is_changed && !["i/crlf", "i/mixed"].contains(&kept) && ["w/crlf", "w/mixed"].contains(&here)).then(|| path.to_string())
    };
    files.split_terminator('\0').filter_map(differs).collect()
}

/// Where the hooks of a person's repository are, whatever their configuration says.
pub fn hooks(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|above| above.join(".git").exists())?;
    let hooks = program::ask(dir, &["rev-parse", "--git-path", "hooks"])?;
    Some(dir.join(hooks.trim_end_matches('\n')))
}

/// An address without what stands before the @, for that may be a password. In one can be every
/// character that would end it elsewhere, so it rather hides too much.
pub fn without_password(address: &str) -> String {
    match address.split_once("://").and_then(|(kind, rest)| Some((kind, rest.rsplit_once('@')?.1))) {
        Some((kind, rest)) => format!("{kind}://…@{rest}"),
        None => address.into(),
    }
}

/// The same for every address in a text.
fn without_passwords(text: &str) -> String {
    text.split_inclusive(char::is_whitespace).map(without_password).collect()
}

/// Whether an address is none of a folder. For Git it is one if a slash comes before the first colon.
fn is_elsewhere(address: &str) -> bool {
    !address.starts_with("file:") && address.split('/').next().is_some_and(|first| first.contains(':'))
}

/// What people call the place that an address leads to.
pub fn place(remote: &str) -> String {
    let rest = remote.split_once("://").map_or(remote, |(_, rest)| rest);
    let host = rest.split_once('/').map_or(rest, |(host, _)| host);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host).split(':').next().unwrap_or_default();
    match host.to_lowercase() {
        host if host.contains("github") => "GitHub".into(),
        host if host.contains("gitlab") => "GitLab".into(),
        host if host.contains('.') && !host.starts_with('.') => host,
        _ => "your other copy".into(),
    }
}

/// Looks at a directory. `None` if it isn't the top of a Git repository with at least one commit.
pub fn repository(dir: &Path) -> Option<Repository> {
    let ask = |args: &[&str]| program::ask(dir, args);
    // The way up to the top of the repository is empty at the top.
    let top = ask(&["rev-parse", "--show-cdup", "--verify", "HEAD"])?;
    top.starts_with('\n').then(|| {
        let line = |args| ask(args).map(|text| text.trim_end().to_string());
        Repository { branch: line(&["symbolic-ref", "--short", "HEAD"]), remote: line(&["remote", "get-url", "origin"]).filter(|remote| is_elsewhere(remote)) }
    })
}

/// A file that Git has left out here because it was told to, as in a sparse checkout. It isn't deleted.
pub fn left_out(dir: &Path) -> Option<String> {
    let files = program::ask(dir, &["ls-files", "-t", "-z"])?;
    files.split('\0').filter_map(|line| line.strip_prefix("S ")).find(|path| dir.join(path).symlink_metadata().is_err()).map(String::from)
}

#[cfg(test)]
extern crate self as knujia_git;
#[cfg(test)]
#[path = "../tests/it/main.rs"]
mod it;
