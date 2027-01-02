//! Turns commits into changes.

use crate::objects::{AT_ONCE, RawChange, Reader, Trees, Until, main_line, too_large};
use crate::write::quote;
use crate::{Commit, Origin};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, NewObjects, SMALL, Source, Tree, files, find};
use knujia_core::paths::path_problem;
use knujia_core::reply::short;
use knujia_core::{Error, Hash, Result, err};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    let line = main_line(repo, head, None, MOST_COMMITS, until)?;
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
            let step = contents.apply(&mut draft, tree, &changes, false)?;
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
    arrived(&mut contents, &last, store, tree)
}

/// Which files of a commit are the same in the snapshot that came of it.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub same: usize,
    /// What only one of the two has, or has differently, such as a submodule.
    pub others: Vec<String>,
}

/// Reads them all once more: the snapshot is the sum of all changes, and this knows nothing of these.
fn arrived(contents: &mut Contents, last: &[RawChange], store: &dyn Source, tree: Hash) -> Result<Arrived> {
    let mut seen = HashSet::with_capacity(last.len());
    let mut unique: Vec<&str> = Vec::with_capacity(last.len());
    for file in last {
        if file.kind().is_some() && seen.insert(file.object.as_str()) {
            unique.push(file.object.as_str());
        }
    }
    let mut hashes: HashMap<&str, Hash> = HashMap::with_capacity(unique.len());
    let workers = if unique.len() >= 128 { contents.readers.min(unique.len() / 64) } else { 1 };
    let mut held = if workers < 2 {
        contents.reader.each(&unique, |object, data| {
            if let Some(data) = data {
                hashes.insert(object, Hash::of(&data));
            }
            Ok(())
        })?;
        files(store, tree)?
    } else {
        contents.ensure_readers(workers)?;
        let chunk_size = (unique.len() / (workers * 2)).clamp(64, AT_ONCE);
        let batches = Mutex::new(unique.chunks(chunk_size));
        let abort = AtomicBool::new(false);
        let (worker_res, held_res) = std::thread::scope(|scope| {
            let active_readers = std::iter::once(&mut contents.reader).chain(contents.pool.iter_mut().take(workers - 1));
            let handles: Vec<_> = active_readers
                .map(|reader| {
                    let (batches, abort) = (&batches, &abort);
                    scope.spawn(move || {
                        let mut local: Vec<(&str, Hash)> = Vec::new();
                        while !abort.load(Ordering::Relaxed) {
                            let Some(batch) = batches.lock().unwrap_or_else(PoisonError::into_inner).next() else {
                                break;
                            };
                            if let Err(error) = reader.each(batch, |object, data| {
                                if let Some(data) = data {
                                    local.push((object, Hash::of(&data)));
                                }
                                Ok(())
                            }) {
                                abort.store(true, Ordering::Relaxed);
                                return Err(error);
                            }
                        }
                        Ok(local)
                    })
                })
                .collect();
            // Walk `store` on the main thread while workers independently read and hash HEAD blobs from Git.
            let held_res = files(store, tree);
            if held_res.is_err() {
                abort.store(true, Ordering::Relaxed);
            }
            let mut parts = Vec::with_capacity(handles.len());
            let mut first_err: Option<Error> = None;
            for handle in handles {
                match handle.join().unwrap_or_else(|_| Err(err!("internal", "Reading from Git failed.").status(500))) {
                    Ok(local) => parts.push(local),
                    Err(e) => {
                        abort.store(true, Ordering::Relaxed);
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            (first_err.map_or(Ok(parts), Err), held_res)
        });
        let parts = match worker_res {
            Ok(parts) => parts,
            Err(error) => {
                contents.pool.clear();
                return Err(error);
            }
        };
        for local in parts {
            hashes.extend(local);
        }
        held_res?
    };
    let mut arrived = Arrived::default();
    for file in last {
        let path = String::from_utf8_lossy(&file.path);
        let is = file.kind().zip(hashes.get(file.object.as_str()).copied()).map(|(kind, hash)| FileRef { kind, hash });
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
    /// Additional readers opened on demand and reused across `fetch` flushes and `arrived`.
    pool: Vec<Reader>,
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
        Ok(Contents {
            repo: repo.into(),
            until: until.clone(),
            readers,
            most,
            reader: Reader::open(repo, Some(until.clone()))?,
            pool: Vec::new(),
            known: HashMap::new(),
        })
    }

    /// Lazily grows the persistent reader pool so `1 + self.pool.len() >= count`.
    fn ensure_readers(&mut self, count: usize) -> Result<()> {
        let extra = count.saturating_sub(1);
        while self.pool.len() < extra {
            self.pool.push(Reader::open(&self.repo, Some(self.until.clone()))?);
        }
        Ok(())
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
        if self.known.len() + new.len() > self.most {
            return Err(too_large("its files have had about a million different contents"));
        }
        if new.is_empty() {
            return Ok(());
        }
        const MIN_PER_WORKER: usize = 50;
        let workers = self.readers.min(new.len() / MIN_PER_WORKER);
        if workers < 2 {
            let known = &mut self.known;
            return read_all(&mut self.reader, &new, &mut |found| {
                known.insert(found.object.clone(), found.hash);
                each(found)
            });
        }
        self.ensure_readers(workers)?;
        let chunk_size = (new.len() / (workers * 2)).clamp(MIN_PER_WORKER, AT_ONCE);
        let batches = Mutex::new(new.chunks(chunk_size));
        // Batch small blobs per channel send while capping buffered bytes so large blobs stream promptly.
        const CHUNK_ITEMS: usize = 64;
        const CHUNK_BYTES: usize = 1 << 20;
        let res = std::thread::scope(|scope| {
            let (says, hears) = sync_channel::<Result<Vec<Found>>>(workers * 2);
            let active_readers = std::iter::once(&mut self.reader).chain(self.pool.iter_mut().take(workers - 1));
            for reader in active_readers {
                let (says, batches) = (says.clone(), &batches);
                scope.spawn(move || {
                    let next = || batches.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let mut read = || {
                        let mut out = Vec::with_capacity(CHUNK_ITEMS);
                        let mut out_bytes = 0usize;
                        while let Some(batch) = next() {
                            read_all(reader, batch, &mut |found| {
                                out_bytes += found.data.len();
                                out.push(found);
                                if out.len() >= CHUNK_ITEMS || out_bytes >= CHUNK_BYTES {
                                    let send = std::mem::replace(&mut out, Vec::with_capacity(CHUNK_ITEMS));
                                    out_bytes = 0;
                                    says.send(Ok(send)).map_err(|_| err!("stopped", "Nobody listens."))?;
                                }
                                Ok(())
                            })?;
                        }
                        if !out.is_empty() {
                            says.send(Ok(out)).map_err(|_| err!("stopped", "Nobody listens."))?;
                        }
                        Ok(())
                    };
                    if let Err(error) = read() {
                        _ = says.send(Err(error));
                    }
                });
            }
            drop(says);
            let known = &mut self.known;
            for chunk in hears {
                for found in chunk? {
                    known.insert(found.object.clone(), found.hash);
                    each(found)?;
                }
            }
            Ok(())
        });
        if res.is_err() {
            self.pool.clear();
        }
        res
    }

    /// Applies what a commit changed to a snapshot. Its contents must have been fetched.
    /// Set `track_unseen` when the caller needs `Step::unseen` (for `Mirror::incoming`).
    pub fn apply(&self, draft: &mut Draft, tree: Hash, changes: &[RawChange], track_unseen: bool) -> Result<Step> {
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
        if track_unseen {
            let cached = CachedSource { source: draft, trees: RefCell::new(HashMap::new()) };
            for c in changes {
                // Whatever Git has and the snapshot hasn't, before a deletion and after anything else.
                let seen = match usable(&c.path) {
                    None => false,
                    Some(path) if c.mode.is_none() => tree != *EMPTY_TREE && find(&cached, tree, path)?.is_some(),
                    // Surviving `Some` entries in `edits` were placed into `after` without colliding.
                    Some(path) if c.kind().is_some() && edits.get(path).is_some_and(Option::is_some) => true,
                    Some(path) => find(&cached, after, path)?.is_some(),
                };
                if !seen {
                    unseen.insert(quote(&c.path), c.mode.clone().map(|mode| (mode, c.object.clone())));
                }
            }
        }
        Ok(Step { tree: after, unseen })
    }
}

/// Caches trees fetched from a [`Source`] during one `apply` so deep deletions read each ancestor once.
struct CachedSource<'a> {
    source: &'a dyn Source,
    trees: RefCell<HashMap<Hash, Arc<Tree>>>,
}

impl Source for CachedSource<'_> {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        if let Some(tree) = self.trees.borrow().get(&hash) {
            return Ok(tree.clone());
        }
        let tree = self.source.tree(hash)?;
        self.trees.borrow_mut().insert(hash, tree.clone());
        Ok(tree)
    }

    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        self.source.blob(hash)
    }

    fn size(&self, hash: Hash) -> Result<u64> {
        self.source.size(hash)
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
    use super::*;
    use crate::Mirror;
    use knujia_core::objects::{Kind, MemoryStore};
    use std::io::{BufWriter, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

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

    fn git_out(dir: &Path, args: &[&str], input: &[u8]) -> String {
        let mut child = Command::new("git")
            .args(["-c", "gc.auto=0", "-c", "core.ignoreCase=false"])
            .arg("--git-dir")
            .arg(dir)
            .args(args)
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Verbatim baseline `Contents::apply` used as differential oracle.
    fn apply_reference(known: &HashMap<String, Hash>, draft: &mut Draft, tree: Hash, changes: &[RawChange], track_unseen: bool) -> Result<Step> {
        let mut edits: Edits = changes
            .iter()
            .filter_map(|c| {
                let path = usable(&c.path)?.to_string();
                Some((path, c.kind().and_then(|kind| Some(FileRef { kind, hash: *known.get(&c.object)? }))))
            })
            .collect();
        let after = loop {
            let applied = draft.apply(tree, &edits)?;
            if applied.collisions.is_empty() {
                break applied.tree;
            }
            applied.collisions.iter().for_each(|path| _ = edits.remove(path));
        };
        let mut unseen = BTreeMap::new();
        if track_unseen {
            for c in changes {
                let at = if c.mode.is_none() { tree } else { after };
                let seen = match usable(&c.path) {
                    Some(path) => find(draft, at, path)?.is_some(),
                    None => false,
                };
                if !seen {
                    unseen.insert(quote(&c.path), c.mode.clone().map(|mode| (mode, c.object.clone())));
                }
            }
        }
        Ok(Step { tree: after, unseen })
    }

    fn assert_apply_equiv(contents: &Contents, store: &MemoryStore, tree: Hash, changes: &[RawChange], label: &str) {
        let mut d_got = Draft::new(store);
        let mut d_ref = Draft::new(store);
        let got = contents.apply(&mut d_got, tree, changes, true).unwrap();
        let want = apply_reference(&contents.known, &mut d_ref, tree, changes, true).unwrap();
        assert_eq!(got.tree, want.tree, "tree mismatch: {label}");
        assert_eq!(got.unseen, want.unseen, "unseen mismatch: {label}");
        assert_eq!(d_got.new.trees, d_ref.new.trees, "draft.new.trees mismatch: {label}");
        assert_eq!(d_got.new.blobs, d_ref.new.blobs, "draft.new.blobs mismatch: {label}");
    }

    #[test]
    fn contents_apply_track_unseen_matches_reference_across_all_edge_cases() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("r.git");
        git_out(&repo, &["init", "-q", "--bare", "-b", "main"], b"");
        let until = Until::new(Duration::from_secs(60), &Arc::new(AtomicBool::new(false)));
        let mut contents = Contents::open(&repo, &until, false).unwrap();

        let mut store = MemoryStore::default();
        let mut put = |oid: &str, data: &[u8]| -> Hash {
            let h = Hash::of(data);
            store.0.blobs.insert(h, Arc::from(data));
            contents.known.insert(oid.to_string(), h);
            h
        };
        let h1 = put("1111111111111111111111111111111111111111", b"one");
        let _h2 = put("2222222222222222222222222222222222222222", b"two");
        let _h3 = put("3333333333333333333333333333333333333333", b"three");
        let oid1 = "1111111111111111111111111111111111111111";
        let oid2 = "2222222222222222222222222222222222222222";
        let oid3 = "3333333333333333333333333333333333333333";
        let unknown_oid = "9999999999999999999999999999999999999999";

        let rc = |path: &[u8], mode: Option<&str>, oid: &str| RawChange {
            path: path.to_vec(),
            mode: mode.map(String::from),
            object: oid.to_string(),
        };

        // 1. Deletions against EMPTY_TREE (both usable and unusable paths).
        assert_apply_equiv(
            &contents,
            &store,
            *EMPTY_TREE,
            &[
                rc(b"a/b/c/d.txt", None, ""),
                rc(b"bad\xffutf8", None, ""),
                rc(b".git/config", None, ""),
            ],
            "deletes_on_empty_tree",
        );

        // Build an initial nested tree.
        let mut init_draft = Draft::new(&store);
        let init_edits: Edits = [
            "a/b/c/keep.txt",
            "a/b/c/del.txt",
            "a/b/c/mod.txt",
            "case/lower.txt",
            "dir/child.txt",
            "file_not_dir",
            "to_sub",
        ]
        .into_iter()
        .map(|p| (p.to_string(), Some(FileRef { kind: Kind::File, hash: h1 })))
        .collect();
        let base_tree = init_draft.apply(*EMPTY_TREE, &init_edits).unwrap().tree;
        store.keep(init_draft.new);

        // 2. Comprehensive mixed batch covering additions, mods, deletes, case collisions,
        //    file/dir collisions, submodules, unusable paths, and unfetched large blobs.
        let mixed = vec![
            // Normal deep additions & modifications
            rc(b"a/b/c/new.txt", Some("100644"), oid2),
            rc(b"a/b/c/exec.sh", Some("100755"), oid2),
            rc(b"a/b/c/sym", Some("120000"), oid2),
            rc(b"a/b/c/mod.txt", Some("100644"), oid3),
            // Deletions (existing + nonexistent)
            rc(b"a/b/c/del.txt", None, ""),
            rc(b"a/b/c/nonexistent.txt", None, ""),
            // Case collisions: new twin vs existing, and two new twins against each other
            rc(b"case/LOWER.txt", Some("100644"), oid2),
            rc(b"case/lower.txt", Some("100644"), oid3),
            rc(b"twin/foo.rs", Some("100644"), oid1),
            rc(b"twin/FOO.rs", Some("100644"), oid2),
            // File/dir collisions in both directions and within the same batch
            rc(b"dir", Some("100644"), oid2),
            rc(b"file_not_dir/sub.txt", Some("100644"), oid2),
            rc(b"both_fd", Some("100644"), oid1),
            rc(b"both_fd/inner", Some("100644"), oid2),
            // Submodules: new, replacing existing file, and deleting
            rc(b"sub_new", Some("160000"), oid1),
            rc(b"to_sub", Some("160000"), oid2),
            rc(b"gone_sub", None, ""),
            // Unusable paths (non-UTF8, backslash, reserved, empty)
            rc(b"bad\xffpath", Some("100644"), oid1),
            rc(b"bad\\slash", Some("100644"), oid1),
            rc(b".git/HEAD", Some("100644"), oid1),
            rc(b"bad\xffdel", None, ""),
            // Unfetched blob (e.g. > LARGEST)
            rc(b"huge/file.bin", Some("100644"), unknown_oid),
        ];
        assert_apply_equiv(&contents, &store, base_tree, &mixed, "comprehensive_mixed");

        // 3. Deleting every file in the tree (collapses back to EMPTY_TREE).
        let delete_all: Vec<RawChange> = init_edits.keys().map(|p| rc(p.as_bytes(), None, "")).collect();
        assert_apply_equiv(&contents, &store, base_tree, &delete_all, "delete_all_to_empty");

        // 4. Randomized differential fuzzing across 50 seeds.
        let pool_paths: &[&[u8]] = &[
            b"d0/d1/a.txt",
            b"d0/d1/A.txt",
            b"d0/d1/b.txt",
            b"d0/d2/c.txt",
            b"d0/d2",
            b"d0/D1/x.txt",
            b"top",
            b"top/nested",
            b"sub",
            b"bad\xffx",
            b".git/x",
            b"ok/deep/1/2/file.rs",
        ];
        let modes: &[Option<&str>] = &[None, Some("100644"), Some("100755"), Some("120000"), Some("160000")];
        let oids = [oid1, oid2, oid3, unknown_oid];
        for seed in 0..50u64 {
            let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut rand = |n: usize| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s as usize) % n
            };
            // Build random base tree.
            let mut d = Draft::new(&store);
            let mut base_edits = Edits::new();
            for _ in 0..rand(8) {
                let p = pool_paths[rand(pool_paths.len())];
                if let Some(u) = usable(p) {
                    base_edits.insert(u.to_string(), Some(FileRef { kind: Kind::File, hash: h1 }));
                }
            }
            let base = loop {
                let applied = d.apply(*EMPTY_TREE, &base_edits).unwrap();
                if applied.collisions.is_empty() {
                    break applied.tree;
                }
                applied.collisions.iter().for_each(|p| _ = base_edits.remove(p));
            };
            store.keep(d.new);

            let count = rand(18);
            let changes: Vec<RawChange> = (0..count)
                .map(|_| {
                    let p = pool_paths[rand(pool_paths.len())];
                    let m = modes[rand(modes.len())];
                    let o = if m.is_none() { "" } else { oids[rand(oids.len())] };
                    rc(p, m, o)
                })
                .collect();
            assert_apply_equiv(&contents, &store, base, &changes, &format!("seed {seed}"));
        }
    }

    #[test]
    fn history_and_arrived_verify_multi_flush_and_catch_corruption() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("r.git");
        git_out(&repo, &["init", "-q", "--bare", "-b", "main"], b"");

        // 150 files + 60 commits editing 100 files each => 6,150 changes > MANY_CHANGES (5,000),
        // exercising multiple flushes and persistent worker reuse while staying < 1s.
        let mut child = Command::new("git")
            .args(["-c", "gc.auto=0", "--git-dir"])
            .arg(&repo)
            .args(["fast-import", "--quiet", "--done"])
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufWriter::new(child.stdin.take().unwrap());
        // Include a duplicate blob shared across two paths and a submodule to verify `arrived`.
        writeln!(out, "blob\nmark :1\ndata 11\nshared_dup\n").unwrap();
        for c in 0..61usize {
            let msg = format!("Commit {c:03}");
            writeln!(out, "commit refs/heads/main\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}", 1_700_000_000 + c, msg.len()).unwrap();
            if c == 0 {
                for f in 0..150usize {
                    let body = format!("f{f:03}-c0-{}\n", "a".repeat(120));
                    write!(out, "M 100644 inline d{}/f{f:03}.txt\ndata {}\n{body}\n", f % 5, body.len()).unwrap();
                }
                writeln!(out, "M 100644 :1 shared/a.txt").unwrap();
                writeln!(out, "M 100644 :1 shared/b.txt").unwrap();
                writeln!(out, "M 160000 1111111111111111111111111111111111111111 sub").unwrap();
            } else {
                for k in 0..100usize {
                    let f = (c * 13 + k) % 150;
                    let body = format!("f{f:03}-c{c}-{}\n", "b".repeat(120));
                    write!(out, "M 100644 inline d{}/f{f:03}.txt\ndata {}\n{body}\n", f % 5, body.len()).unwrap();
                }
            }
            writeln!(out).unwrap();
        }
        out.write_all(b"done\n").unwrap();
        drop(out);
        assert!(child.wait().unwrap().success());

        let head = git_out(&repo, &["rev-parse", "main"], b"");
        let until = Until::new(Duration::from_secs(60), &Arc::new(AtomicBool::new(false)));

        let mut store = MemoryStore::default();
        let mut commits = Vec::new();
        let res = history(&repo, &head, &until, false, &mut store, |store: &mut MemoryStore, new, commit| {
            store.keep(new);
            commits.extend(commit);
            Ok(())
        })
        .unwrap();
        assert_eq!(commits.len(), 61);
        // 150 numbered files + 2 shared duplicate files = 152 same; 1 submodule in `others`.
        assert_eq!(res.same, 152);
        assert_eq!(res.others, vec!["sub".to_string()]);
        let final_tree = commits.last().unwrap().tree;

        // Verify `arrived` independently catches a corrupted blob hash and an extra file in `store`.
        let mut draft = Draft::new(&store);
        let bad_hash = draft.put_blob(b"corrupted content".as_slice());
        let bad_edits: Edits = BTreeMap::from([
            ("d0/f000.txt".to_string(), Some(FileRef { kind: Kind::File, hash: bad_hash })),
            ("extra.txt".to_string(), Some(FileRef { kind: Kind::File, hash: bad_hash })),
        ]);
        let corrupted_tree = draft.apply(final_tree, &bad_edits).unwrap().tree;
        store.keep(draft.new);

        let mut trees = Trees::open(&repo, &until).unwrap();
        let last = trees.compare(None, Some(&format!("{head}^{{tree}}"))).unwrap();
        let mut check_contents = Contents::open(&repo, &until, false).unwrap();
        let check = arrived(&mut check_contents, &last, &store, corrupted_tree).unwrap();
        assert_eq!(check.same, 151);
        assert!(check.others.contains(&"d0/f000.txt".to_string()), "{check:?}");
        assert!(check.others.contains(&"extra.txt".to_string()), "{check:?}");
        assert!(check.others.contains(&"sub".to_string()), "{check:?}");
        let mut single_contents = Contents::open(&repo, &until, true).unwrap();
        let check_single = arrived(&mut single_contents, &last, &store, corrupted_tree).unwrap();
        assert_eq!(check, check_single);

        // Single-reader (`is_for_others = true`) path produces identical tree and `Arrived`.
        let mut other_store = MemoryStore::default();
        let mut other_tree = *EMPTY_TREE;
        // Build a small repo under `MOST_CONTENTS_OF_OTHERS` (100 in cfg(test)).
        let small = dir.path().join("small.git");
        git_out(&small, &["init", "-q", "--bare", "-b", "main"], b"");
        let mut small_stream = String::from("commit refs/heads/main\ncommitter Ann <a@a> 1700000000 +0000\ndata 1\nx\n");
        for i in 0..40usize {
            let body = format!("v{i}\n");
            small_stream.push_str(&format!("M 100644 inline f{i:02}.txt\ndata {}\n{body}\n", body.len()));
        }
        small_stream.push_str("\ndone\n");
        git_out(&small, &["fast-import", "--quiet", "--done"], small_stream.as_bytes());
        let small_head = git_out(&small, &["rev-parse", "main"], b"");
        let small_arrived = history(&small, &small_head, &until, true, &mut other_store, |s: &mut MemoryStore, new, commit| {
            s.keep(new);
            if let Some(c) = commit {
                other_tree = c.tree;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(small_arrived, Arrived { same: 40, others: vec![] });
        assert_ne!(other_tree, *EMPTY_TREE);
    }

    /// Counting `Source` that re-decodes stored trees on every `tree()` miss (modeling SQLite+zstd).
    struct CountingSource {
        encoded_trees: HashMap<Hash, Vec<u8>>,
        blobs: HashMap<Hash, Arc<[u8]>>,
        tree_calls: Cell<usize>,
    }

    impl CountingSource {
        fn from_store(store: &MemoryStore) -> CountingSource {
            let encoded_trees = store.0.trees.iter().map(|(&h, t)| (h, t.encode())).collect();
            CountingSource { encoded_trees, blobs: store.0.blobs.clone(), tree_calls: Cell::new(0) }
        }

        fn reset(&self) {
            self.tree_calls.set(0);
        }

        fn calls(&self) -> usize {
            self.tree_calls.get()
        }
    }

    impl Source for CountingSource {
        fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
            self.tree_calls.set(self.tree_calls.get() + 1);
            if hash == *EMPTY_TREE {
                return Ok(Arc::default());
            }
            let raw = self.encoded_trees.get(&hash).ok_or_else(|| knujia_core::objects::missing("Directory", hash))?;
            Ok(Arc::new(Tree::decode(raw)?))
        }

        fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
            self.blobs.get(&hash).cloned().ok_or_else(|| knujia_core::objects::missing("File content", hash))
        }
    }

    fn run_bench(name: &str, reps: usize, mut run: impl FnMut(usize) -> String) {
        let mut runs = Vec::with_capacity(reps);
        let mut note = String::new();
        for i in 0..reps {
            let start = Instant::now();
            note = run(i);
            runs.push(start.elapsed());
        }
        runs.sort();
        let med = runs[runs.len() / 2];
        let detail: Vec<String> = runs.iter().map(|d| format!("{:.2}ms", d.as_secs_f64() * 1000.0)).collect();
        println!("{name:40} median={:>9.2}ms  runs=[{}]  {note}", med.as_secs_f64() * 1000.0, detail.join(", "));
    }

    #[test]
    #[ignore]
    fn bench_git_pulls_apply_and_import() {
        let dir = TempDir::new().unwrap();
        let until = Until::new(Duration::from_secs(3600), &Arc::new(AtomicBool::new(false)));
        let reps = 5;

        println!("\n=== Perf #53 Benchmarks (median of {reps} runs) ===");

        // Build local bare remote with 50 PR refs (`refs/pull/1/head` .. `refs/pull/50/head`).
        let pr_remote = dir.path().join("pr_remote.git");
        git_out(&pr_remote, &["init", "-q", "--bare", "-b", "main"], b"");
        {
            let mut child = Command::new("git")
                .args(["-c", "gc.auto=0", "--git-dir"])
                .arg(&pr_remote)
                .args(["fast-import", "--quiet", "--done"])
                .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let mut out = BufWriter::new(child.stdin.take().unwrap());
            writeln!(out, "commit refs/heads/main\nmark :1\ncommitter Ann <a@example.org> 1700000000 +0000\ndata 4\nBase\nM 100644 inline base.txt\ndata 5\nbase\n\n").unwrap();
            for n in 1..=50u32 {
                let msg = format!("PR {n}");
                let body = format!("pr body {n}\n");
                write!(
                    out,
                    "commit refs/pull/{n}/head\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}\nfrom :1\nM 100644 inline pr_{n}.txt\ndata {}\n{body}\n\n",
                    1_700_000_000 + n,
                    msg.len(),
                    body.len()
                )
                .unwrap();
            }
            out.write_all(b"done\n").unwrap();
            drop(out);
            assert!(child.wait().unwrap().success());
        }
        let pr_from = pr_remote.to_str().unwrap().to_string();

        // 1. mirror_pulls_50_local_prs
        {
            let prs_50: Vec<u32> = (1..=50).collect();
            let mirrors: Vec<Mirror> = (0..reps).map(|i| Mirror::open(&dir.path().join(format!("m50_{i}.git")), "main", None).unwrap()).collect();
            run_bench("mirror_pulls_50_local_prs", reps, |i| {
                let got = mirrors[i].pulls(&pr_from, &prs_50).unwrap();
                assert_eq!(got.len(), 50);
                format!("found={}", got.len())
            });
        }

        // 2. mirror_pulls_30_with_5_missing
        {
            let mut prs_30: Vec<u32> = (1..=25).collect();
            prs_30.extend([901, 902, 903, 904, 905]);
            let mirrors: Vec<Mirror> = (0..reps).map(|i| Mirror::open(&dir.path().join(format!("m30_{i}.git")), "main", None).unwrap()).collect();
            run_bench("mirror_pulls_30_with_5_missing", reps, |i| {
                let got = mirrors[i].pulls(&pr_from, &prs_30).unwrap();
                assert_eq!(got.len(), 25);
                format!("found={}", got.len())
            });
        }

        // 3 & 4. contents_apply_unseen_5000_deletes & contents_apply_unseen_5000_adds
        {
            let dummy_repo = dir.path().join("apply_dummy.git");
            git_out(&dummy_repo, &["init", "-q", "--bare", "-b", "main"], b"");
            let mut contents = Contents::open(&dummy_repo, &until, false).unwrap();
            let mut store = MemoryStore::default();
            let oid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
            let h = Hash::of(b"file-content");
            store.0.blobs.insert(h, Arc::from(b"file-content".as_slice()));
            contents.known.insert(oid.to_string(), h);

            // 5,000 files at depth 4: l0_{a}/l1_{b}/l2_{c}/f_{d}.txt (5 * 5 * 8 * 25 = 5,000; 1 + 5 + 25 + 200 = 231 unique trees).
            let mut paths = Vec::with_capacity(5_000);
            for a in 0..5 {
                for b in 0..5 {
                    for c in 0..8 {
                        for d in 0..25 {
                            paths.push(format!("l0_{a}/l1_{b}/l2_{c}/f_{d:02}.txt"));
                        }
                    }
                }
            }
            assert_eq!(paths.len(), 5_000);
            let mut draft = Draft::new(&store);
            let all_edits: Edits = paths.iter().map(|p| (p.clone(), Some(FileRef { kind: Kind::File, hash: h }))).collect();
            let full_tree = draft.apply(*EMPTY_TREE, &all_edits).unwrap().tree;
            store.keep(draft.new);
            let counting = CountingSource::from_store(&store);

            let del_changes: Vec<RawChange> = paths.iter().map(|p| RawChange { path: p.as_bytes().to_vec(), mode: None, object: String::new() }).collect();
            let add_changes: Vec<RawChange> = paths.iter().map(|p| RawChange { path: p.as_bytes().to_vec(), mode: Some("100644".into()), object: oid.into() }).collect();

            run_bench("contents_apply_unseen_5000_deletes", reps, |_| {
                counting.reset();
                let mut d = Draft::new(&counting);
                let step = contents.apply(&mut d, full_tree, &del_changes, true).unwrap();
                assert_eq!(step.tree, *EMPTY_TREE);
                assert!(step.unseen.is_empty());
                format!("source.tree()={}", counting.calls())
            });

            run_bench("contents_apply_unseen_5000_adds", reps, |_| {
                counting.reset();
                let mut d = Draft::new(&counting);
                let step = contents.apply(&mut d, *EMPTY_TREE, &add_changes, true).unwrap();
                assert_eq!(step.tree, full_tree);
                assert!(step.unseen.is_empty());
                format!("source.tree()={}", counting.calls())
            });
        }

        // 5. import_history_2000_files_100_commits & import_arrived_2000_files (~16 MiB, 100 commits, 3 flushes)
        {
            let imp_repo = dir.path().join("import_2000.git");
            git_out(&imp_repo, &["init", "-q", "--bare", "-b", "main"], b"");
            {
                let mut child = Command::new("git")
                    .args(["-c", "gc.auto=0", "--git-dir"])
                    .arg(&imp_repo)
                    .args(["fast-import", "--quiet", "--done"])
                    .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
                    .stdin(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut out = BufWriter::with_capacity(1 << 20, child.stdin.take().unwrap());
                // 2,000 files * ~8 KiB = ~16 MiB; 100 commits with 150 edits each => 16,850 changes (multiple MANY_CHANGES flushes).
                let pad = "0123456789abcdef".repeat(512); // 8,192 bytes
                for c in 0..100usize {
                    let msg = format!("Step {c:03}");
                    writeln!(out, "commit refs/heads/main\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}", 1_700_000_000 + c, msg.len()).unwrap();
                    if c == 0 {
                        for f in 0..2_000usize {
                            let body = format!("file {f:04} commit 0\n{pad}");
                            write!(out, "M 100644 inline d{:02}/f{f:04}.txt\ndata {}\n{body}\n", f % 20, body.len()).unwrap();
                        }
                    } else {
                        for k in 0..150usize {
                            let f = (c * 97 + k * 13) % 2_000;
                            let body = format!("file {f:04} commit {c:03} edit {k:03}\n{}", &pad[..1024]);
                            write!(out, "M 100644 inline d{:02}/f{f:04}.txt\ndata {}\n{body}\n", f % 20, body.len()).unwrap();
                        }
                    }
                    writeln!(out).unwrap();
                }
                out.write_all(b"done\n").unwrap();
                drop(out);
                assert!(child.wait().unwrap().success());
            }
            let head = git_out(&imp_repo, &["rev-parse", "main"], b"");

            let mut final_store = MemoryStore::default();
            let mut final_tree = *EMPTY_TREE;
            run_bench("import_history_2000_files_100_commits", reps, |_| {
                let mut store = MemoryStore::default();
                let mut count = 0usize;
                let mut tree = *EMPTY_TREE;
                let res = history(&imp_repo, &head, &until, false, &mut store, |s: &mut MemoryStore, new, commit| {
                    s.keep(new);
                    if let Some(c) = commit {
                        count += 1;
                        tree = c.tree;
                    }
                    Ok(())
                })
                .unwrap();
                assert_eq!(count, 100);
                assert_eq!(res.same, 2_000);
                assert!(res.others.is_empty());
                final_store = store;
                final_tree = tree;
                format!("same={}", res.same)
            });

            let mut trees = Trees::open(&imp_repo, &until).unwrap();
            let last = trees.compare(None, Some(&format!("{head}^{{tree}}"))).unwrap();
            assert_eq!(last.len(), 2_000);
            run_bench("import_arrived_2000_files", reps, |_| {
                let mut contents = Contents::open(&imp_repo, &until, false).unwrap();
                let res = arrived(&mut contents, &last, &final_store, final_tree).unwrap();
                assert_eq!(res.same, 2_000);
                assert!(res.others.is_empty());
                format!("same={}", res.same)
            });
            let mut warm_contents = Contents::open(&imp_repo, &until, false).unwrap();
            warm_contents.ensure_readers(warm_contents.readers).unwrap();
            run_bench("import_arrived_2000_files_warm_pool", reps, |_| {
                let res = arrived(&mut warm_contents, &last, &final_store, final_tree).unwrap();
                assert_eq!(res.same, 2_000);
                assert!(res.others.is_empty());
                format!("same={}", res.same)
            });
        }
    }
}
