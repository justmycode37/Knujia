//! What two versions of a file differ in. Two hundred agents want to know the same about the same
//! landing, so it is worked out once.

use crate::project::View;
use knujia_code::{Symbol, SymbolChange};
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::objects::Source;
use knujia_core::{Hash, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

/// Answers that stay true for good, as they are about contents.
pub struct Known<T>(Mutex<HashMap<Hash, Arc<T>>>);

impl<T> Default for Known<T> {
    fn default() -> Known<T> {
        Known(Mutex::default())
    }
}

const REMEMBERED: usize = 20_000;

impl<T> Known<T> {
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
        if known.len() >= REMEMBERED {
            known.clear();
        }
        known.insert(key, answer.clone());
        Ok(answer)
    }
}

#[derive(Default)]
pub struct Versions {
    outlines: Known<Vec<Symbol>>,
    uses: Known<HashMap<String, usize>>,
    /// Where the edits of two agents don't merge (near.rs).
    pub collisions: Known<Option<String>>,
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
        Ok(knujia_code::changes(&self.outline(path, before)?, &self.outline(path, after)?))
    }

    /// Whether a file could be read before an edit, and can't be any more.
    pub fn is_broken(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<bool> {
        Ok(after.is_some() && knujia_code::broken(path, &self.content(before)?, &self.content(after)?).is_some())
    }

    /// The names on lines that are new in `after`, each with the first of them: what somebody has
    /// just begun to rely on.
    pub fn new_uses(&self, path: &str, before: Option<Hash>, after: Option<Hash>) -> Result<Arc<HashMap<String, usize>>> {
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
            // The first one counts, so it has to be put in last.
            let uses: Vec<_> = knujia_code::uses(path, &after).into_iter().filter(|u| is_new(u.line)).collect();
            Ok(uses.into_iter().rev().map(|u| (u.name, u.line)).collect())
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
