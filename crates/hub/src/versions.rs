//! What two versions of a file differ in. Two hundred agents want to know the same about the same
//! landing, so it is worked out once.

use crate::near::Footprint;
use crate::project::View;
use crate::show::users::is_import;
use knujia_code::{Change, Symbol, SymbolChange};
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::objects::Source;
use knujia_core::{Hash, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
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
    pub fn get(&self, path: &str, versions: &[Option<Hash>], work_out: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
        let mut key = path.as_bytes().to_vec();
        for version in versions {
            key.push(0);
            key.extend(version.iter().flat_map(|hash| hash.0));
        }
        let key = Hash::of(&key);
        if let Some(known) = self.0.lock().get(&key) {
            return Ok(known.clone());
        }
        let answer = Arc::new(work_out()?);
        let mut known = self.0.lock();
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(key, answer.clone());
        Ok(answer)
    }
}

#[derive(Default)]
pub struct Versions {
    outlines: Known<Vec<Symbol>>,
    uses: Known<HashMap<String, Vec<usize>>>,
    /// Where the edits of two agents don't merge (near.rs).
    pub collisions: Known<Option<String>>,
    pub footprints: Known<Footprint, 1000>,
}

impl Versions {
    /// What is in a version of a file whose text is at hand, for those who look into many at once.
    pub fn outline(&self, path: &str, version: Hash, text: &[u8]) -> Arc<Vec<Symbol>> {
        self.outlines.get(path, &[Some(version)], || Ok(knujia_code::outline(path, text))).unwrap_or_default()
    }
}

impl View<'_> {
    fn content(&self, version: Option<Hash>) -> Result<Arc<[u8]>> {
        version.map_or_else(|| Ok(Arc::default()), |hash| self.blob(hash))
    }

    /// What is in a version of a file. Nothing if there is none, or if the language isn't known.
    pub fn outline(&self, path: &str, version: Option<Hash>) -> Result<Arc<Vec<Symbol>>> {
        let Some(hash) = version else { return Ok(Arc::default()) };
        self.project.versions.outlines.get(path, &[version], || Ok(knujia_code::outline(path, &self.blob(hash)?)))
    }

    /// What changed between two versions, function by function.
    pub fn changes_between(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<Vec<SymbolChange>> {
        let mut changes = knujia_code::changes(&self.outline(path, before)?, &self.outline(path, after)?);
        if changes.iter().any(|c| c.change == Change::Removed) {
            // `pub use read::uses` in its place is as good.
            let text = self.content(after)?;
            let text = String::from_utf8_lossy(&text);
            let handed_on: Vec<&str> = text.lines().filter(|line| is_import(line)).collect();
            changes.retain(|c| c.change != Change::Removed || !handed_on.iter().any(|line| line.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == c.name)));
        }
        Ok(changes)
    }

    /// Whether a file could be read before an edit, and can't be any more.
    pub fn is_broken(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<bool> {
        Ok(after.is_some() && knujia_code::breaks(path, &self.content(before)?, &self.content(after)?))
    }

    /// The names on lines that are new in `after`, each with those lines: what somebody has just
    /// begun to rely on.
    pub fn new_uses(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<Arc<HashMap<String, Vec<usize>>>> {
        self.project.versions.uses.get(path, &[before, after], || {
            let after = self.content(after)?;
            let new = differing(&self.content(before)?, &after);
            let mut at = 0;
            let mut is_new = |line: usize| {
                while at < new.len() && *new[at].1.end() < line {
                    at += 1;
                }
                new.get(at).is_some_and(|(_, new)| new.contains(&line))
            };
            let mut uses: HashMap<String, Vec<usize>> = HashMap::new();
            for u in knujia_code::uses(path, &after).into_iter().filter(|u| is_new(u.line)) {
                uses.entry(u.name).or_default().push(u.line);
            }
            Ok(uses)
        })
    }

    /// Which lines became which. Lines count from 1.
    pub fn changed_lines(&self, before: Hash, after: Hash) -> Result<Vec<(RangeInclusive<usize>, RangeInclusive<usize>)>> {
        Ok(differing(&self.blob(before)?, &self.blob(after)?))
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
