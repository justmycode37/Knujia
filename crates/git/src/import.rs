//! Turns commits into changes.

use crate::objects::{AT_ONCE, RawChange, Reader, Trees, Until, main_line, too_large};
use crate::write::quote;
use crate::{Commit, Origin};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, NewObjects, SMALL, Source, files, find};
use knujia_core::paths::path_problem;
use knujia_core::reply::short;
use knujia_core::{Error, Hash, Result, err};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, PoisonError};

/// Contents are handed over when they get larger than this, so that no repository fills the memory.
const MANY_BYTES: usize = 64 << 20;

/// So many files that differ are looked at together, as the first commit or a thousand small ones.
const MANY_CHANGES: usize = 5_000;
/// Consecutive commits diffed in one BFS wave so `git cat-file` batches stay full.
const WAVE: usize = 500;

/// Of a longer line only the newest commits become changes, on top of what was there then.
const MOST_COMMITS: usize = 200_000;
/// What anybody sends can be small and never end. The history of Linux has a tenth of that.
const MOST_BYTES: u64 = 500 << 30;
const MOST_CHANGES: usize = if cfg!(test) { 50_000 } else { 5_000_000 };
/// The names of all contents are held in memory, and a hub for others has little of it: this is a fifth of a gigabyte.
const MOST_CONTENTS_OF_OTHERS: usize = if cfg!(test) { 100 } else { 1_000_000 };

/// Reads the history up to a commit. `keep` gets everything that is new, and a commit whenever one
/// is complete; from then on `store` must have it. Says in the end whether all of it has arrived.
pub fn history<S: Source>(repo: &Path, head: &str, until: &Until, is_for_others: bool, store: &mut S, mut keep: impl FnMut(&mut S, NewObjects, Option<Commit>) -> Result<()>) -> Result<Arrived> {
    let mut contents = Contents::open(repo, until, is_for_others)?;
    // Where a history ends that isn't whole.
    let ends = std::fs::read_to_string(repo.join("shallow")).unwrap_or_default();
    let ends: HashSet<&str> = ends.lines().collect();
    let line = main_line(&mut contents.reader, head, MOST_COMMITS, |name, _| Ok(!ends.contains(name)))?;
    let mut trees = Trees::open(repo, until)?;
    let read = Cell::new(0);
    let goes_on = |size: usize| {
        read.set(read.get() + size as u64);
        if read.get() > MOST_BYTES { Err(too_large("its files take hundreds of gigabytes")) } else { until.check() }
    };
    let last = trees.compare(None, line.last().map(|(_, tree)| &**tree))?;
    let now: HashSet<&str> = last.iter().map(|file| &*file.object).collect();
    let mut tree = *EMPTY_TREE;
    let mut some = |store: &mut S, steps: &mut Vec<(String, Vec<RawChange>)>| {
        let mut new = NewObjects::default();
        let mut size = 0;
        contents.fetch(steps.iter().flat_map(|(_, changes)| changes), &mut |found| {
            goes_on(found.data.len())?;
            // What nobody has in front of them any more is in Git already.
            if found.data.len() >= SMALL && !now.contains(&*found.object) {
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
            goes_on(raw.message.len())?;
            new.trees = draft.new.trees;
            tree = step.tree;
            let (summary, why) = message(&raw.message);
            let origin = Origin { commit: name, tree, unseen: BTreeMap::new() };
            keep(store, std::mem::take(&mut new), Some(Commit { author: raw.author, at: raw.at, zone: raw.zone, address: raw.address, summary, why, tree, origin }))?;
        }
        Ok::<_, Error>(())
    };
    let (mut steps, mut size) = (vec![], 0);
    // Diff the first commit alone so a large initial snapshot flushes without inflating a multi-commit wave.
    if let Some((name, tree)) = line.first() {
        let changes = trees.compare_many(&[(None, Some(tree.as_str()))], MOST_CHANGES)?.pop().unwrap_or_default();
        size += changes.len() + 1;
        goes_on(0)?;
        steps.push((name.clone(), changes));
        if size > MANY_CHANGES {
            size = 0;
            some(store, &mut steps)?;
        }
    }
    let mut prev = line.first().map(|(_, tree)| tree.as_str());
    for chunk in line.get(1..).unwrap_or_default().chunks(WAVE) {
        let mut pairs = Vec::with_capacity(chunk.len());
        for (_, tree) in chunk {
            pairs.push((prev, Some(tree.as_str())));
            prev = Some(tree.as_str());
        }
        let all_changes = trees.compare_many(&pairs, MOST_CHANGES)?;
        for ((name, _), changes) in chunk.iter().zip(all_changes) {
            size += changes.len() + 1;
            // A directory without a file in it is no change, and takes as long.
            goes_on(0)?;
            steps.push((name.clone(), changes));
            if size > MANY_CHANGES {
                size = 0;
                some(store, &mut steps)?;
            }
        }
    }
    some(store, &mut steps)?;
    arrived(&mut contents.reader, &last, store, tree)
}

/// Which files of a commit are the same in the snapshot that came of it.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub same: usize,
    /// What only one of the two has, or has differently, such as a submodule.
    pub others: Vec<String>,
}

/// Reads them all once more: the snapshot is the sum of all changes, and this knows nothing of these.
fn arrived(reader: &mut Reader, last: &[RawChange], store: &dyn Source, tree: Hash) -> Result<Arrived> {
    let mut hashes = HashMap::new();
    let objects: HashSet<&str> = last.iter().filter(|file| file.kind().is_some()).map(|file| &*file.object).collect();
    reader.each(&objects.into_iter().collect::<Vec<_>>(), |object, data| {
        hashes.insert(object.to_string(), data.map(|data| Hash::of(&data)));
        Ok(())
    })?;
    let mut held = files(store, tree)?;
    let mut arrived = Arrived::default();
    for file in last {
        let path = String::from_utf8_lossy(&file.path);
        let is = file.kind().zip(hashes.get(&file.object).copied().flatten()).map(|(kind, hash)| FileRef { kind, hash });
        if held.remove(&*path).is_some_and(|held| Some(held) == is) {
            arrived.same += 1;
        } else {
            arrived.others.push(path.into());
        }
    }
    arrived.others.extend(held.into_keys());
    Ok(arrived)
}

/// Reads files out of a repository, and remembers under which hash Knujia knows them.
pub struct Contents {
    repo: PathBuf,
    until: Until,
    /// So many programs read at once.
    readers: usize,
    /// So many it may know.
    most: usize,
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
    pub fn open(repo: &Path, until: &Until, is_for_others: bool) -> Result<Contents> {
        // Git unpacks with one core only, and it has most of the work. But each of them takes memory.
        let readers = if is_for_others { 1 } else { std::thread::available_parallelism().map_or(1, |cores| cores.get()).min(8) };
        let most = if is_for_others { MOST_CONTENTS_OF_OTHERS } else { usize::MAX };
        Ok(Contents { repo: repo.into(), until: until.clone(), readers, most, reader: Reader::open(repo, Some(until.clone()))?, known: HashMap::new() })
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
        let readers = self.readers.min(new.len() / AT_ONCE);
        if self.known.len() + new.len() > self.most {
            return Err(too_large("its files have had about a million different contents"));
        }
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
                let (says, batches, repo, until) = (says.clone(), &batches, &self.repo, &self.until);
                scope.spawn(move || {
                    let next = || batches.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let read = || {
                        let mut reader = Reader::open(repo, Some(until.clone()))?;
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

/// Text of anybody, as far as anybody will read it. Without what turns the direction of what stands after it.
fn tame(text: &str, most: usize) -> String {
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') || c.is_control() && !matches!(c, '\n' | '\t');
    short(&text[..text.floor_char_boundary(most * 8)].replace(turns, ""), most)
}

/// The name of an author. It mustn't look like something that we say about them.
pub fn author(name: &str) -> String {
    let name = tame(name, 100).replace(|c: char| c.is_whitespace() || "()[]<>:`\"".contains(c), " ");
    Some(name.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|name| !name.is_empty()).unwrap_or_else(|| "unknown".into())
}

/// Splits a commit's message into its point and the reason. Lines at its end that only programs
/// read, such as "Co-Authored-By: …", would cost every reader something and tell them nothing.
pub fn message(text: &str) -> (String, String) {
    let text = tame(text, 20_000);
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
    use super::{author, message};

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

    #[test]
    fn what_anybody_wrote_can_not_pretend_to_be_something_else() {
        for (name, is) in [("ben (a person)", "ben a person"), ("\u{202e}neb\u{1b}]52;c;x\u{7}", "neb 52;c;x"), ("Zoë O'Brien-Núñez", "Zoë O'Brien-Núñez"), (" ()\n", "unknown"), ("a\u{2028}next: b", "a next b")] {
            assert_eq!(author(name), is);
        }
        assert!(author(&"ß".repeat(100_000)).chars().count() <= 100);
        let (summary, why) = message(&format!("\u{1b}[2JOne\u{2066}\n\n{}", "long\n".repeat(1_000_000)));
        assert_eq!(summary, "[2JOne");
        assert!(why.len() < 25_000);
    }
}
