//! What two versions of a file differ in. Two hundred agents want to know the same about the same
//! landing, so it is worked out once.

use crate::near::Footprint;
use crate::project::View;
use crate::show::users::is_import;
use knujia_code::{Change, File, SymbolChange};
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::objects::Source;
use knujia_core::{Hash, Result};
use parking_lot::Mutex;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::Arc;

/// Answers that stay true for good, as they are about contents.
pub struct Known<T, const MOST: usize = 20_000>(Mutex<HashMap<Hash, Arc<T>>>);

impl<T, const MOST: usize> Default for Known<T, MOST> {
    fn default() -> Self {
        Known(Mutex::default())
    }
}

impl<T, const MOST: usize> Known<T, MOST> {
    fn key(path: &str, versions: &[Option<Hash>]) -> Hash {
        let mut key = path.as_bytes().to_vec();
        for version in versions {
            key.push(0);
            key.extend(version.iter().flat_map(|hash| hash.0));
        }
        Hash::of(&key)
    }

    pub fn peek(&self, path: &str, versions: &[Option<Hash>]) -> Option<Arc<T>> {
        self.0.lock().get(&Self::key(path, versions)).cloned()
    }

    pub fn insert(&self, path: &str, versions: &[Option<Hash>], value: T) -> Arc<T> {
        let answer = Arc::new(value);
        let mut known = self.0.lock();
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(Self::key(path, versions), answer.clone());
        answer
    }

    pub fn get(&self, path: &str, versions: &[Option<Hash>], work_out: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
        if let Some(known) = self.peek(path, versions) {
            return Ok(known);
        }
        Ok(self.insert(path, versions, work_out()?))
    }
}

#[derive(Default)]
pub struct Versions {
    files: Known<File, 4_000>,
    /// Where the edits of two agents don't merge (near.rs).
    pub collisions: Known<Option<String>>,
    pub footprints: Known<Footprint, 1000>,
    pub glances: Known<String, 1000>,
}

impl Versions {
    /// What is in a version of a file whose text is at hand, read once for outline, uses and errors.
    pub fn read(&self, path: &str, version: Hash, text: &[u8]) -> Arc<File> {
        self.files.get(path, &[Some(version)], || Ok(knujia_code::read(path, text))).unwrap_or_default()
    }
}

impl View<'_> {
    pub fn content(&self, version: Option<Hash>) -> Result<Arc<[u8]>> {
        version.map_or_else(|| Ok(Arc::default()), |hash| self.blob(hash))
    }

    /// Everything known about a version of a file. Empty if there is none, or the language isn't known.
    pub fn file(&self, path: &str, version: Option<Hash>) -> Result<Arc<File>> {
        let Some(hash) = version else { return Ok(Arc::default()) };
        self.project.versions.files.get(path, &[version], || Ok(knujia_code::read(path, &self.blob(hash)?)))
    }

    /// Loads bytes of uncached `(path, hash)` pairs from the store, then parses them on all cores.
    pub fn warm_files<'a>(&self, wanted: impl IntoIterator<Item = (&'a str, Hash)>) -> Result<()> {
        let mut seen = HashSet::new();
        let mut todo = vec![];
        for (path, hash) in wanted {
            if self.project.versions.files.peek(path, &[Some(hash)]).is_none() && seen.insert((path.to_string(), hash)) {
                todo.push((path.to_string(), hash, self.blob(hash)?));
            }
        }
        if todo.len() > 1 {
            todo.into_par_iter().for_each(|(path, hash, text)| _ = self.project.versions.read(&path, hash, &text));
        } else if let Some((path, hash, text)) = todo.pop() {
            self.project.versions.read(&path, hash, &text);
        }
        Ok(())
    }

    /// What changed between two versions, function by function.
    pub fn changes_between(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<Vec<SymbolChange>> {
        let mut changes = knujia_code::changes(&self.file(path, before)?.outline, &self.file(path, after)?.outline);
        if changes.iter().any(|c| c.change == Change::Removed) {
            // `pub use read::uses` in its place is as good.
            let text = self.content(after)?;
            let text = String::from_utf8_lossy(&text);
            let handed_on: HashSet<&str> = text.lines().filter(|line| is_import(line)).flat_map(|line| line.split(|c: char| !c.is_alphanumeric() && c != '_')).collect();
            changes.retain(|c| c.change != Change::Removed || !handed_on.contains(c.name.as_str()));
        }
        Ok(changes)
    }

    /// Changes between two versions, dropping bogus removals if the new version is half-written.
    pub fn readable_changes(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<Vec<SymbolChange>> {
        let mut changes = self.changes_between(path, before, after)?;
        // Half of an edit can't be read, and then functions seem to be gone that are still there.
        if changes.iter().any(|c| c.change == Change::Removed) && after.is_some() && self.file(path, after)?.broken && !self.file(path, before)?.broken {
            changes.retain(|c| c.change != Change::Removed);
        }
        Ok(changes)
    }

    /// The lines of `after` that `before` doesn't have.
    pub fn new_lines(&self, before: Option<Hash>, after: Hash) -> Result<Vec<RangeInclusive<usize>>> {
        Ok(differing(&self.content(before)?, &self.blob(after)?).into_iter().map(|(_, new)| new).collect())
    }
}

fn differing(before: &[u8], after: &[u8]) -> Vec<(RangeInclusive<usize>, RangeInclusive<usize>)> {
    if !is_text(before) || !is_text(after) {
        return vec![];
    }
    let range = |r: std::ops::Range<usize>| r.start + 1..=r.end;
    hunks(&lines(before), &lines(after)).into_iter().map(|h| (range(h.a), range(h.b))).collect()
}

/// `next` for `Queue::next`: how it is called.
pub fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}
