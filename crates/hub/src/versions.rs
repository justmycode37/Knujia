//! What two versions of a file differ in. Two hundred agents want to know the same about the same
//! landing, so it is worked out once.

use crate::near::Footprint;
use crate::project::View;
use crate::show::users::is_import;
use knujia_code::{Change, File, SymbolChange};
use knujia_core::diff::{Hunk, hunks, is_text, lines};
use knujia_core::ids::ChangeId;
use knujia_core::kept::Kept;
use knujia_core::objects::{FileRef, Source, portion};
use knujia_core::{Hash, Result};
use parking_lot::Mutex;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::{Arc, LazyLock};

fn key(path: &str, versions: &[Option<Hash>]) -> Hash {
    let mut key = path.as_bytes().to_vec();
    for version in versions {
        key.push(0);
        key.extend(version.iter().flat_map(|hash| hash.0));
    }
    Hash::of(&key)
}

/// Answers that stay true for good, as they are about contents.
pub struct Known<T, const MOST: usize = 20_000>(Mutex<HashMap<Hash, Arc<T>>>);

impl<T, const MOST: usize> Default for Known<T, MOST> {
    fn default() -> Self {
        Known(Mutex::default())
    }
}

impl<T, const MOST: usize> Known<T, MOST> {
    pub fn peek(&self, path: &str, versions: &[Option<Hash>]) -> Option<Arc<T>> {
        self.0.lock().get(&key(path, versions)).cloned()
    }

    pub fn insert(&self, path: &str, versions: &[Option<Hash>], value: T) -> Arc<T> {
        let answer = Arc::new(value);
        let mut known = self.0.lock();
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(key(path, versions), answer.clone());
        answer
    }

    pub fn get(&self, path: &str, versions: &[Option<Hash>], work_out: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
        if let Some(known) = self.peek(path, versions) {
            return Ok(known);
        }
        Ok(self.insert(path, versions, work_out()?))
    }
}

/// What an edit is on top of another version, with its text if that is new. `None` if they collide.
type Moved = Option<(FileRef, Option<Arc<[u8]>>)>;

/// One side of a collision brought onto the other's base.
pub struct Rebased(Kept<Hash, Moved>);

impl Default for Rebased {
    fn default() -> Self {
        Rebased(Kept::new(256, 4 << 20))
    }
}

impl Rebased {
    pub fn get(&self, path: &str, versions: &[Option<Hash>], work_out: impl FnOnce() -> Result<Moved>) -> Result<Moved> {
        let key = key(path, versions);
        if let Some(known) = self.0.get(&key) {
            return Ok(known);
        }
        let moved = work_out()?;
        let size = moved.as_ref().and_then(|(_, text)| text.as_ref()).map_or(0, |text| text.len());
        self.0.put(key, moved.clone(), size);
        Ok(moved)
    }
}

/// Which change last touched each line of a file (0-based; `None` for blank lines or lines past the step cap).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blame {
    pub origins: Vec<Option<ChangeId>>,
    /// How many history revisions were inspected to compute `origins`.
    pub steps: usize,
    /// Whether the walk terminated before hitting the revision cap.
    pub complete: bool,
}

impl Blame {
    fn size(&self) -> usize {
        size_of::<Blame>() + self.origins.len() * size_of::<Option<ChangeId>>()
    }
}

fn blame_key(path: &str, last_change: ChangeId, file_hash: Hash, sealed: bool, since: ChangeId) -> Hash {
    let mut buf = Vec::with_capacity(path.len() + 1 + 8 + 8 + 32 + 1);
    buf.extend_from_slice(path.as_bytes());
    buf.push(0);
    buf.extend_from_slice(&last_change.0.to_le_bytes());
    buf.extend_from_slice(&since.0.to_le_bytes());
    buf.extend_from_slice(&file_hash.0);
    buf.push(u8::from(sealed));
    Hash::of(&buf)
}

/// Bounded per-line blame cache (at most 256 entries / 8 MiB), dropped on `Project::forget_versions()`.
pub struct Blames(Kept<Hash, Arc<Blame>>);

impl Default for Blames {
    fn default() -> Self {
        Blames(Kept::new(256, 8 << 20))
    }
}

impl Blames {
    pub fn get(&self, path: &str, last_change: ChangeId, file_hash: Hash, sealed: bool, since: ChangeId) -> Option<Arc<Blame>> {
        self.0.get(&blame_key(path, last_change, file_hash, sealed, since))
    }

    pub fn put(&self, path: &str, last_change: ChangeId, file_hash: Hash, sealed: bool, since: ChangeId, blame: Arc<Blame>) {
        let size = blame.size();
        self.0.put(blame_key(path, last_change, file_hash, sealed, since), blame, size);
    }
}

/// Bounded `(a, b)` line-hunk diff cache (at most 512 entries / 16 MiB), dropped on `Project::forget_versions()`.
pub struct Hunks(Kept<(Hash, Hash), Arc<Vec<Hunk>>>);

static EMPTY_HUNKS: LazyLock<Arc<Vec<Hunk>>> = LazyLock::new(Arc::default);

impl Default for Hunks {
    fn default() -> Self {
        Hunks(Kept::new(512, 16 << 20))
    }
}

impl Hunks {
    pub fn get(&self, a: Hash, b: Hash) -> Option<Arc<Vec<Hunk>>> {
        self.0.get(&(a, b))
    }

    pub fn put(&self, a: Hash, b: Hash, hunks: Arc<Vec<Hunk>>) {
        let size = size_of::<Vec<Hunk>>() + hunks.len() * size_of::<Hunk>();
        self.0.put((a, b), hunks, size);
    }

    /// Returns cached hunks for `(a, b)`, computing once on miss. Identical hashes short-circuit
    /// without touching the cache or invoking `compute`.
    pub fn get_or(&self, a: Hash, b: Hash, compute: impl FnOnce() -> Vec<Hunk>) -> Arc<Vec<Hunk>> {
        if a == b {
            return EMPTY_HUNKS.clone();
        }
        if let Some(known) = self.get(a, b) {
            return known;
        }
        let computed = Arc::new(compute());
        self.put(a, b, computed.clone());
        computed
    }
}

/// What was worked out about a project until now. Whatever looks at it goes on with the one that there was when it
/// began, so nothing that is forgotten meanwhile gets into the next one.
pub struct Versions {
    files: Kept<Hash, Arc<File>>,
    /// Where the edits of two agents don't merge (near.rs).
    pub collisions: Known<Option<String>>,
    /// (near.rs)
    pub rebased: Rebased,
    /// Per-line blame cache for `show/story.rs` and `show/sheet.rs`.
    pub blames: Blames,
    /// Bounded `(a, b)` line-hunk diff cache for `show/points.rs` and `View::new_lines`.
    pub hunks: Hunks,
    /// Whether some version of a file still has an edit that somebody took along.
    pub still: Known<bool>,
    pub footprints: Known<Footprint, 1000>,
    pub glances: Known<String, 1000>,
    /// Whether merging a workspace onto trunk collides and whether edits remain (taken.rs).
    pub merges: Known<(bool, bool), 4_000>,
    /// How much of each language is in a directory (view/made.rs).
    pub weights: Known<BTreeMap<usize, u64>, 50_000>,
}

impl Default for Versions {
    fn default() -> Self {
        Versions {
            files: Kept::new(4_000, 64 << 20),
            collisions: Known::default(),
            rebased: Rebased::default(),
            blames: Blames::default(),
            hunks: Hunks::default(),
            still: Known::default(),
            footprints: Known::default(),
            glances: Known::default(),
            merges: Known::default(),
            weights: Known::default(),
        }
    }
}

/// Nobody works on with texts from before.
impl Drop for Versions {
    fn drop(&mut self) {
        knujia_code::forget();
    }
}

impl Versions {
    fn file(&self, path: &str, version: Hash, work_out: impl FnOnce() -> Result<File>) -> Result<Arc<File>> {
        let key = key(path, &[Some(version)]);
        if let Some(known) = self.files.get(&key) {
            return Ok(known);
        }
        let file = Arc::new(work_out()?);
        self.files.put(key, file.clone(), file.size());
        Ok(file)
    }

    /// What is in a version of a file whose text is at hand, read once for outline, uses and errors.
    pub fn read(&self, path: &str, version: Hash, text: &[u8]) -> Arc<File> {
        self.file(path, version, || Ok(knujia_code::read(path, text))).unwrap_or_default()
    }
}

impl View<'_> {
    pub fn content(&self, version: Option<Hash>) -> Result<Arc<[u8]>> {
        version.map_or_else(|| Ok(Arc::default()), |hash| self.blob(hash))
    }

    /// Everything known about a version of a file. Empty if there is none, or nobody reads such a file.
    pub fn file(&self, path: &str, version: Option<Hash>) -> Result<Arc<File>> {
        let Some(hash) = version else { return Ok(Arc::default()) };
        self.versions.file(path, hash, || match knujia_code::will_read(path, self.size(hash)?) {
            true => Ok(knujia_code::read(path, &self.blob(hash)?)),
            false => Ok(File::default()),
        })
    }

    /// Reads those of these files that aren't known yet, on all cores.
    pub fn warm_files<'a>(&self, wanted: impl IntoIterator<Item = (&'a str, Hash)>) -> Result<()> {
        let mut seen = HashSet::new();
        let mut todo = vec![];
        for (path, hash) in wanted {
            if self.versions.files.get(&key(path, &[Some(hash)])).is_none() && seen.insert((path, hash)) {
                let size = self.size(hash)?;
                if knujia_code::will_read(path, size) {
                    todo.push((path, hash, size));
                }
            }
        }
        let mut left = &todo[..];
        while !left.is_empty() {
            let now = portion(left, |(.., size)| Ok(*size))?;
            left = &left[now.len()..];
            let texts = now.iter().map(|(_, hash, _)| self.blob(*hash)).collect::<Result<Vec<_>>>()?;
            let versions = &*self.versions;
            now.par_iter().zip(texts).for_each(|((path, hash, _), text)| _ = versions.read(path, *hash, &text));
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

    /// Line hunks turning `a` into `b`, cached by `(a, b)` in `Versions::hunks`.
    pub fn diff_hunks(&self, a: Hash, b: Hash, a_bytes: &[u8], b_bytes: &[u8]) -> Arc<Vec<Hunk>> {
        self.versions.hunks.get_or(a, b, || hunks(&lines(a_bytes), &lines(b_bytes)))
    }

    /// Same as [`View::diff_hunks`], reusing line slices the caller already split.
    pub fn diff_hunks_lines(&self, a: Hash, b: Hash, a_lines: &[&[u8]], b_lines: &[&[u8]]) -> Arc<Vec<Hunk>> {
        self.versions.hunks.get_or(a, b, || hunks(a_lines, b_lines))
    }

    /// The lines of `after` that `before` doesn't have.
    pub fn new_lines(&self, before: Option<Hash>, after: Hash) -> Result<Vec<RangeInclusive<usize>>> {
        let (before_bytes, after_bytes) = (self.content(before)?, self.blob(after)?);
        if !is_text(&before_bytes) || !is_text(&after_bytes) {
            return Ok(vec![]);
        }
        let h = match before {
            Some(b) => self.diff_hunks(b, after, &before_bytes, &after_bytes),
            None => Arc::new(hunks(&lines(&before_bytes), &lines(&after_bytes))),
        };
        Ok(h.iter().map(|h| h.b.start + 1..=h.b.end).collect())
    }
}

/// `next` for `Queue::next`: how it is called.
pub fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use knujia_core::objects::NewObjects;

    #[test]
    fn what_nobody_reads_is_not_even_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        let (code, large) = (b"fn a() {}\n".to_vec(), vec![b' '; knujia_code::MAX_TEXT + 1]);
        let [small, too_large] = [&code, &large].map(|text| Hash::of(text));
        let mut new = NewObjects::default();
        new.blobs.extend([(small, code.into()), (too_large, large.into())]);
        let packed = project.read(|view| view.pack(new)).unwrap();
        project.write(|tx| tx.put(&packed)).unwrap();
        // Whoever loads it finds out that it is damaged.
        project.write(|tx| tx.run("UPDATE objects SET data = x'00' WHERE hash = ?1", (too_large,))).unwrap();
        project.read(|view| {
            assert!(view.blob(too_large).is_err());
            view.warm_files([("a.rs", small), ("b.rs", too_large), ("c.md", too_large), ("d.bin", too_large)])?;
            assert!(view.versions.files.get(&key("a.rs", &[Some(small)])).is_some_and(|file| file.outline[0].name == "a"));
            assert!(view.file("b.rs", Some(too_large))?.outline.is_empty());
            Ok(())
        }).unwrap();
    }

    #[test]
    fn what_was_moved_is_kept_unless_it_is_too_long() {
        let versions = Versions::default();
        let known = |path: &str, length: usize| {
            let text = Arc::<[u8]>::from(vec![b'x'; length]);
            let file = FileRef { kind: knujia_core::objects::Kind::File, hash: Hash::of(&text) };
            let moved = |new: bool| versions.rebased.get(path, &[None], || Ok(new.then(|| (file, Some(text.clone()))))).unwrap().is_some();
            moved(true) && moved(false)
        };
        assert!(known("a.rs", 2 << 20) && !known("b.rs", (2 << 20) + 1));
    }

    #[test]
    fn work_that_began_before_something_was_forgotten_brings_nothing_back() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        let hash = Hash::of(b"fn a() {}");
        let other = Hash::of(b"fn b() {}");
        project.read(|before| {
            project.forget_versions();
            before.versions.read("a.rs", hash, b"fn a() {}");
            before.versions.still.insert("a.rs", &[Some(hash)], true);
            before.versions.merges.insert("", &[Some(hash), Some(hash), Some(hash)], (true, false));
            before.versions.blames.put("a.rs", ChangeId(2), hash, false, ChangeId(0), Arc::new(Blame { origins: vec![Some(ChangeId(2))], steps: 1, complete: true }));
            before.versions.hunks.put(hash, other, Arc::new(vec![Hunk { a: 0..1, b: 0..1 }]));
            project.read(|after| {
                assert!(
                    after.versions.files.get(&key("a.rs", &[Some(hash)])).is_none()
                        && after.versions.still.peek("a.rs", &[Some(hash)]).is_none()
                        && after.versions.merges.peek("", &[Some(hash), Some(hash), Some(hash)]).is_none()
                        && after.versions.blames.get("a.rs", ChangeId(2), hash, false, ChangeId(0)).is_none()
                        && after.versions.hunks.get(hash, other).is_none()
                );
                Ok(())
            })
        }).unwrap();
    }

    #[test]
    fn hunks_cache_is_bounded_and_short_circuits_equal_hashes() {
        let h = Hunks::default();
        let a = Hash::of(b"a\n");
        let b = Hash::of(b"b\n");
        // Equal hashes return empty immediately without touching cache or running `compute`.
        let mut called = false;
        let same = h.get_or(a, a, || {
            called = true;
            vec![Hunk { a: 0..1, b: 0..1 }]
        });
        assert!(!called && same.is_empty() && h.get(a, a).is_none());

        // Distinct hashes compute once and reuse the cached `Arc`.
        let first = h.get_or(a, b, || vec![Hunk { a: 0..1, b: 0..1 }]);
        let second = h.get_or(a, b, || panic!("should hit cache"));
        assert!(Arc::ptr_eq(&first, &second));

        // Over-sized entry (> half of 16 MiB budget) is not retained.
        let huge_count = (8 << 20) / size_of::<Hunk>() + 1;
        let huge = Arc::new(vec![Hunk { a: 0..1, b: 0..1 }; huge_count]);
        let ha = Hash::of(b"huge_a");
        let hb = Hash::of(b"huge_b");
        h.put(ha, hb, huge);
        assert!(h.get(ha, hb).is_none());

        // Evicts oldest entries beyond 512.
        for i in 0..600u32 {
            let ka = Hash::of(&i.to_le_bytes());
            let kb = Hash::of(&(i + 1_000_000).to_le_bytes());
            h.put(ka, kb, Arc::new(vec![Hunk { a: 0..1, b: 0..1 }]));
        }
        assert!(h.get(Hash::of(&0u32.to_le_bytes()), Hash::of(&1_000_000u32.to_le_bytes())).is_none());
        assert!(h.get(Hash::of(&599u32.to_le_bytes()), Hash::of(&1_000_599u32.to_le_bytes())).is_some());
    }

    #[test]
    fn blame_cache_is_bounded_and_isolated_by_since() {
        let blames = Blames::default();
        let hash = Hash::of(b"fn a() {}\n");
        let insider = Arc::new(Blame { origins: vec![Some(ChangeId(2))], steps: 1, complete: true });
        let outsider = Arc::new(Blame { origins: vec![Some(ChangeId(5))], steps: 1, complete: true });
        blames.put("a.rs", ChangeId(6), hash, false, ChangeId(0), insider.clone());
        blames.put("a.rs", ChangeId(6), hash, false, ChangeId(5), outsider.clone());
        assert_eq!(blames.get("a.rs", ChangeId(6), hash, false, ChangeId(0)), Some(insider));
        assert_eq!(blames.get("a.rs", ChangeId(6), hash, false, ChangeId(5)), Some(outsider));
        // Over-sized entry (> half of 8 MiB budget) is not retained.
        let huge = Arc::new(Blame { origins: vec![None; 300_000], steps: 1, complete: true });
        blames.put("huge.rs", ChangeId(7), hash, false, ChangeId(0), huge);
        assert!(blames.get("huge.rs", ChangeId(7), hash, false, ChangeId(0)).is_none());
        // Evicts oldest entries beyond 256.
        for i in 0..300i64 {
            let entry = Arc::new(Blame { origins: vec![Some(ChangeId(i))], steps: 1, complete: true });
            blames.put("many.rs", ChangeId(i), hash, false, ChangeId(0), entry);
        }
        assert!(blames.get("many.rs", ChangeId(0), hash, false, ChangeId(0)).is_none());
        assert!(blames.get("many.rs", ChangeId(299), hash, false, ChangeId(0)).is_some());
    }
}
