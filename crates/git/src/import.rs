//! Turns commits into changes.

use crate::objects::{AT_ONCE, RawChange, Reader, each_step, files_of, main_line};
use crate::write::quote;
use crate::{Commit, Origin};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, NewObjects, SMALL, Source, find};
use knujia_core::paths::path_problem;
use knujia_core::{Error, Hash, Result, err};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, PoisonError};

/// Contents are handed over when they get larger than this, so that no repository fills the memory.
const MANY_BYTES: usize = 64 << 20;

/// So many files that differ are looked at together, as the first commit or a thousand small ones.
const MANY_CHANGES: usize = 5_000;

/// Reads the history up to a commit. `keep` gets everything that is new, and a commit whenever one
/// is complete; from then on `store` must have it. Gives the paths that had to be left out.
pub fn history<S: Source>(repo: &Path, head: &str, store: &mut S, mut keep: impl FnMut(&mut S, NewObjects, Option<Commit>) -> Result<()>) -> Result<Vec<String>> {
    let line = main_line(repo, &[head])?;
    let mut contents = Contents::open(repo)?;
    let now: HashSet<String> = files_of(repo, head)?;
    let mut left_out = BTreeSet::new();
    let mut tree = *EMPTY_TREE;
    let mut some = |store: &mut S, steps: &mut Vec<(String, Vec<RawChange>)>| {
        let mut new = NewObjects::default();
        let mut size = 0;
        contents.fetch(steps.iter().flat_map(|(_, changes)| changes), &mut |found| {
            // What nobody has in front of them any more is in Git already.
            if found.data.len() >= SMALL && !now.contains(&found.object) {
                new.in_git.insert(found.hash, (found.data.len(), found.object));
                return Ok(());
            }
            size += found.data.len();
            new.blobs.insert(found.hash, found.data);
            if size > MANY_BYTES {
                size = 0;
                keep(store, std::mem::take(&mut new), None)?;
            }
            Ok(())
        })?;
        let commits = contents.reader.commits(&steps.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>())?;
        for ((name, changes), raw) in steps.drain(..).zip(commits) {
            let mut draft = Draft::new(&*store);
            let step = contents.apply(&mut draft, tree, &changes)?;
            new.trees = draft.new.trees;
            tree = step.tree;
            left_out.extend(step.unseen.into_iter().filter(|(_, object)| object.is_some()).map(|(path, _)| path));
            let (summary, why) = message(&raw.message);
            let origin = Origin { commit: name, tree, unseen: BTreeMap::new() };
            keep(store, std::mem::take(&mut new), Some(Commit { author: raw.author, at: raw.at, summary, why, tree, origin }))?;
        }
        Ok::<_, Error>(())
    };
    let (mut steps, mut size) = (vec![], 0);
    each_step(repo, &line, |name, changes| {
        size += changes.len() + 1;
        steps.push((name.to_string(), changes));
        if size > MANY_CHANGES {
            size = 0;
            some(store, &mut steps)?;
        }
        Ok(())
    })?;
    some(store, &mut steps)?;
    Ok(left_out.into_iter().collect())
}

/// Reads files out of a repository, and remembers under which hash Knujia knows them.
pub struct Contents {
    repo: PathBuf,
    pub reader: Reader,
    known: HashMap<String, Hash>,
}

pub struct Found {
    pub object: String,
    pub hash: Hash,
    pub data: Arc<[u8]>,
}

pub struct Step {
    pub tree: Hash,
    /// What of it Knujia can't hold, by quoted path: see [`Origin::unseen`].
    pub unseen: BTreeMap<String, Option<(String, String)>>,
}

impl Contents {
    pub fn open(repo: &Path) -> Result<Contents> {
        Ok(Contents { repo: repo.into(), reader: Reader::open(repo)?, known: HashMap::new() })
    }

    /// Calls `each` for every content it hasn't seen before, in any order.
    pub fn fetch<'a>(&mut self, changes: impl IntoIterator<Item = &'a RawChange>, each: &mut dyn FnMut(Found) -> Result<()>) -> Result<()> {
        let mut new: Vec<&str> = vec![];
        let mut seen = HashSet::new();
        for c in changes {
            if c.kind().is_some() && usable(&c.path).is_some() && !self.known.contains_key(&c.object) && seen.insert(&*c.object) {
                new.push(&c.object);
            }
        }
        // Git unpacks with one core only, and it has most of the work.
        let readers = std::thread::available_parallelism().map_or(1, |cores| cores.get()).min(8).min(new.len() / AT_ONCE);
        let known = &mut self.known;
        let mut keep = |found: Found| {
            known.insert(found.object.clone(), found.hash);
            each(found)
        };
        if readers < 2 {
            return read_all(&mut self.reader, &new, &mut keep);
        }
        let batches = Mutex::new(new.chunks(AT_ONCE));
        let (says, hears) = sync_channel::<Result<Found>>(readers);
        std::thread::scope(|scope| {
            for _ in 0..readers {
                let (says, batches, repo) = (says.clone(), &batches, &self.repo);
                scope.spawn(move || {
                    let next = || batches.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let read = || {
                        let mut reader = Reader::open(repo)?;
                        while let Some(batch) = next() {
                            read_all(&mut reader, batch, &mut |found| says.send(Ok(found)).map_err(|_| err!("stopped", "Nobody listens.")))?;
                        }
                        Ok(())
                    };
                    if let Err(error) = read() {
                        _ = says.send(Err(error));
                    }
                });
            }
            drop(says);
            hears.into_iter().try_for_each(|found| keep(found?))
        })
    }

    /// Applies what a commit changed to a snapshot. Its contents must have been fetched.
    pub fn apply(&self, draft: &mut Draft, tree: Hash, changes: &[RawChange]) -> Result<Step> {
        let mut edits: Edits = changes
            .iter()
            .filter_map(|c| {
                let path = usable(&c.path)?.to_string();
                // What becomes a submodule is no file any more.
                Some((path, c.kind().and_then(|kind| Some(FileRef { kind, hash: *self.known.get(&c.object)? }))))
            })
            .collect();
        let after = loop {
            let applied = draft.apply(tree, &edits)?;
            if applied.collisions.is_empty() {
                break applied.tree;
            }
            // Git holds "a" and "A" side by side. We can't, so the ones that were there stay.
            applied.collisions.iter().for_each(|path| _ = edits.remove(path));
        };
        let mut unseen = BTreeMap::new();
        for c in changes {
            // Whatever Git has and the snapshot hasn't, before a deletion and after anything else.
            let at = if c.mode.is_none() { tree } else { after };
            let seen = match usable(&c.path) {
                Some(path) => find(draft, at, path)?.is_some(),
                None => false,
            };
            if !seen {
                unseen.insert(quote(&c.path), c.mode.clone().map(|mode| (mode, c.object.clone())));
            }
        }
        Ok(Step { tree: after, unseen })
    }
}

fn read_all(reader: &mut Reader, objects: &[&str], each: &mut dyn FnMut(Found) -> Result<()>) -> Result<()> {
    reader.each(objects, |object, data| {
        let data = data.ok_or_else(|| crate::objects::missing(object))?;
        each(Found { object: object.into(), hash: Hash::of(&data), data: data.into() })
    })
}

fn usable(path: &[u8]) -> Option<&str> {
    std::str::from_utf8(path).ok().filter(|path| path_problem(path).is_none())
}

/// Splits a commit's message into its point and the reason. Lines at its end that only programs
/// read, such as "Co-Authored-By: …", would cost every reader something and tell them nothing.
pub fn message(text: &str) -> (String, String) {
    let mut lines: Vec<&str> = text.trim().lines().map(str::trim_end).collect();
    while lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty() || is_noise(line)) {
        lines.pop();
    }
    let Some((summary, body)) = lines.split_first() else { return ("(no message)".into(), String::new()) };
    let body = body.join("\n").trim().to_string();
    // GitHub's own first line says only where it came from. The title is below it.
    if let Some(number) = summary.strip_prefix("Merge pull request #").and_then(|rest| rest.split(' ').next())
        && let Some(title) = body.lines().next()
    {
        return (format!("{title} (#{number})"), body[title.len()..].trim().into());
    }
    (summary.to_string(), body)
}

fn is_noise(line: &str) -> bool {
    let line = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    line.starts_with("generated with ")
        || line.split_once(": ").is_some_and(|(key, _)| key.starts_with("knujia-") || ["change-id", "cc", "reviewed-on"].contains(&key) || key.ends_with("-by") && !key.contains(' '))
}

#[cfg(test)]
mod tests {
    use super::message;

    #[test]
    fn messages_lose_what_only_programs_read() {
        let split = |text| {
            let (summary, why) = message(text);
            format!("{summary}|{why}")
        };
        assert_eq!(split("Fix it\n\nBecause.\n\n🤖 Generated with [Claude Code](x)\n\nCo-Authored-By: A <a@b>\nSigned-off-by: B <b@b>\n"), "Fix it|Because.");
        assert_eq!(split("Fix it\nNote: this stays\n"), "Fix it|Note: this stays");
        assert_eq!(split("Fixed by: ann"), "Fixed by: ann|");
        assert_eq!(split("Signed-off-by: B <b@b>"), "Signed-off-by: B <b@b>|");
        assert_eq!(split("a\n\nwas found by: ann"), "a|was found by: ann");
        assert_eq!(split(" \n"), "(no message)|");
        assert_eq!(split("Merge pull request #12 from x/y\n\nAdd login\n\nWith a key."), "Add login (#12)|With a key.");
        assert_eq!(split("Merge pull request #12 from x/y"), "Merge pull request #12 from x/y|");
    }
}
