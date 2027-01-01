//! Files that lie open in the directory and are sealed everywhere else.
//!
//! The index, the moves, and whoever repairs them after a crash only know what is on the disk. Edits are
//! sealed on their way out, and what a snapshot has is opened before it goes to its place. Only here are
//! both known.

use crate::own::Own;
use knujia_core::Hash;
use knujia_core::sealed::Keys;
use rustix::fs::OFlags;
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Read, Result};
use std::sync::Arc;

/// What sealing needs from outside. A folder without secrets never asks.
pub struct Sealing {
    /// The keys of the project that are on this computer. With `true` the first one is made, if the project has
    /// none yet.
    pub keys: Box<dyn Fn(bool) -> knujia_core::Result<Keys> + Send + Sync>,
    /// A text that the hub has.
    pub text: Box<dyn Fn(Hash) -> knujia_core::Result<Arc<[u8]>> + Send + Sync>,
}

/// Next to the index.
const LIST: &str = "sealed";
/// Nobody has as many secrets. With half of the list, the other half would leave the computer.
const MOST: u64 = 16 << 20;

/// A version of a file that the snapshot had.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Version {
    /// `None` if the snapshot has nothing under this name yet.
    pub sealed: Option<Hash>,
    /// `None` if this computer couldn't open it.
    pub open: Option<Hash>,
}

impl Version {
    fn is_locked(&self) -> bool {
        self.sealed.is_some() && self.open.is_none()
    }
}

/// The files that are never sent as they are. Of each there is the version that lies in the directory, and
/// behind it the one that is about to come, because nobody knows whether a move gets to its end.
#[derive(Default)]
pub struct List(pub BTreeMap<String, Vec<Version>>);

impl List {
    pub fn read(own: &Own) -> Result<List> {
        let mut text = String::new();
        match own.file(LIST, OFlags::RDONLY) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(List::default()),
            file => _ = file?.take(MOST + 1).read_to_string(&mut text)?,
        }
        let hash = |word: &str| if word == "-" { Some(None) } else { word.parse().ok().map(Some) };
        let mut list = List::default();
        for line in text.lines() {
            let mut words = line.splitn(3, ' ');
            let version = (|| Some((Version { sealed: hash(words.next()?)?, open: hash(words.next()?)? }, words.next()?)))();
            let Some((version, path)) = version.filter(|_| text.len() as u64 <= MOST) else { return Err(Error::other(format!("the list \"{LIST}\" is damaged"))) };
            list.0.entry(path.into()).or_default().push(version);
        }
        Ok(list)
    }

    pub fn write(&self, own: &Own) -> Result<()> {
        let word = |hash: Option<Hash>| hash.map_or("-".into(), |hash| hash.to_string());
        let lines = self.0.iter().flat_map(|(path, versions)| versions.iter().map(move |version| format!("{} {} {path}\n", word(version.sealed), word(version.open))));
        own.write(LIST, lines.collect::<String>().as_bytes())?;
        // Without it, what is sealed today would leave the computer after a power cut.
        own.file(LIST, OFlags::RDONLY)?.sync_all()
    }

    /// What the snapshot has for a file that is `open` in the directory, or else the last that was heard.
    pub fn find(&self, path: &str, open: Option<Hash>) -> Option<Version> {
        let versions = self.0.get(path)?;
        versions.iter().rev().find(|version| open.is_some() && version.open == open).or(versions.last()).copied()
    }

    /// Another version is about to come, while the directory has `base`.
    pub fn set(&mut self, path: &str, base: Option<Hash>, new: Option<Version>) {
        let versions = self.0.entry(path.into()).or_default();
        *versions = versions.iter().rfind(|version| version.open == base).copied().into_iter().chain(new).collect();
        if new.is_none() {
            self.0.remove(path);
        }
    }

    /// What the project has and this computer can't open. As long as nothing of it is in the directory, what
    /// lies there instead was never compared with it.
    pub fn locked(&self) -> impl Iterator<Item = &String> {
        self.0.iter().filter(|(_, versions)| versions.iter().any(Version::is_locked)).map(|(path, _)| path)
    }

    pub fn is_locked(&self, path: &str) -> bool {
        self.0.get(path).is_some_and(|versions| versions.iter().any(Version::is_locked))
    }

    /// Forgets that those were locked which `is_here` knows by now.
    pub fn unlock(&mut self, is_here: impl Fn(&str) -> bool) {
        self.0.iter_mut().filter(|(path, versions)| versions.iter().any(Version::is_locked) && is_here(path)).for_each(|(_, versions)| versions.retain(|version| !version.is_locked()));
    }
}
