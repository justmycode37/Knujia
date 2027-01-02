//! Files that lie open in the directory and are sealed everywhere else.
//!
//! The index, the moves, and whoever repairs them after a crash only know what is on the disk. Edits are
//! sealed on their way out, and what a snapshot has is opened before it goes to its place. Only here are
//! both known.

use crate::disk::{self, Way};
use crate::own::Own;
use knujia_core::{Hash, err};
use knujia_core::objects::{FileRef, Kind};
use knujia_core::paths::is_env;
use knujia_core::sealed::{self, Keys};
use rustix::fd::AsFd;
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Result};
use std::path::Path;
use std::sync::Arc;

/// What sealing needs from outside. A folder without secrets never asks.
pub struct Sealing {
    /// The keys of the project that are on this computer. With `true` the first one is made, if the project has
    /// none yet.
    pub keys: Box<dyn Fn(bool) -> knujia_core::Result<Keys> + Send + Sync>,
    /// What those are called that are here, without asking anybody else.
    pub known: Box<dyn Fn() -> knujia_core::Result<Vec<String>> + Send + Sync>,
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
    /// What the snapshot has where it has no file.
    pub const NOTHING: Version = Version { sealed: None, open: None };

    fn is_locked(&self) -> bool {
        self.sealed.is_some() && self.open.is_none()
    }
}

/// The files that are never sent as they are. Of each there is the version that lies in the directory, and
/// behind it the one that is about to come, because nobody knows whether a move gets to its end. One in between
/// is what this computer can't open.
#[derive(Default)]
pub struct List(pub BTreeMap<String, Vec<Version>>);

impl List {
    pub fn read(own: &Own) -> knujia_core::Result<List> {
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
            let Some((version, path)) = version.filter(|_| text.len() as u64 <= MOST) else {
                return Err(err!("damaged", "The list .knujia/desk/{LIST} is damaged, so this directory doesn't know any more which of its files have secrets in them. Nothing leaves it until it does.")
                    .next(format!("Take files with secrets that nobody would know by their names out of it. Then delete .knujia/desk/{LIST} and .knujia/desk/index, and do the same again: every file stays, and is compared anew.")));
            };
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

    /// What the snapshot has for a file that is `open` in the directory. If the directory doesn't know that, it is the
    /// last that was heard.
    pub fn find(&self, path: &str, open: Option<Hash>) -> Option<Version> {
        let versions = self.0.get(path)?;
        versions.iter().rfind(|version| open.is_some() && version.open == open).or(versions.last()).copied()
    }

    /// Another version is about to come, while the directory has `base`. If there is none, it will be a file
    /// like any other.
    pub fn set(&mut self, path: &str, base: Option<Hash>, new: Option<Version>) {
        let versions = self.0.entry(path.into()).or_default();
        let fits = versions.iter().rposition(|version| version.open == base);
        let locked = versions.len().checked_sub(1).filter(|last| versions[*last].is_locked() && fits != Some(*last));
        *versions = [fits, locked].into_iter().flatten().map(|i| versions[i]).chain(new).collect();
    }

    /// Forgets what has come to its end: older versions than the one that is there, and the files that are gone or
    /// like any other now. `there` says what the directory has of the snapshot, and whether anything lies there.
    pub fn tidy(&mut self, there: impl Fn(&str) -> (Option<FileRef>, bool)) {
        self.0.retain(|path, versions| {
            let (base, is_there) = there(path);
            let fits = versions.iter().rposition(|version| version.open == base.map(|base| base.hash));
            versions.drain(..fits.unwrap_or_default());
            let is_ours = match base {
                None => is_there,
                // It waits for a yes, and is opened after that.
                Some(FileRef { kind: Kind::Sealed, .. }) => {
                    versions.retain(|version| !version.is_locked());
                    true
                }
                // Otherwise the hub would be asked for a `.env` that isn't sealed.
                Some(_) => fits.is_some() || is_env(path),
            };
            !versions.is_empty() && (is_ours || versions.iter().any(Version::is_locked))
        });
    }

    /// What the project has and this computer can't open. What lies there instead was never compared with it, or
    /// it is the last version that it could open.
    pub fn locked(&self) -> impl Iterator<Item = &String> {
        self.0.iter().filter(|(_, versions)| versions.iter().any(Version::is_locked)).map(|(path, _)| path)
    }

    pub fn is_locked(&self, path: &str) -> bool {
        self.0.get(path).is_some_and(|versions| versions.iter().any(Version::is_locked))
    }
}

/// The files with secrets that lie in a directory, for whoever looks out that nothing of them gets away. Nothing,
/// if this process may not go there: then nobody in it has read them either.
pub fn secrets(root: &Path) -> knujia_core::Result<Vec<(String, Vec<u8>)>> {
    let wrong = |e: std::io::Error| crate::disk_error(root, e.into());
    let (own, at) = match Own::open(root, Path::new(".knujia/desk")).and_then(|own| Ok((own, disk::open_root(root)?))) {
        Err(Errno::NOENT | Errno::ACCESS | Errno::PERM) => return Ok(vec![]),
        found => found.map_err(|e| wrong(e.into()))?,
    };
    let list = List::read(&own).map_err(|e| crate::disk_error(root, e))?;
    let mut way = Way::new(at.as_fd());
    // One that can't be read right now isn't given away either.
    let mut read = |path: &str| {
        let (dir, name) = way.to(path).ok()??;
        Some(disk::read(dir, name).ok()??.1).filter(|data| data.len() <= sealed::MOST)
    };
    Ok(list.0.into_keys().filter_map(|path| read(&path).map(|data| (path, data))).collect())
}
