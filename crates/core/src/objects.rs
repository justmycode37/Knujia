//! Snapshots. A file is known by the hash of its content, and a directory by the hash of its
//! entries. So a directory that didn't change is shared between snapshots, and skipped when they
//! are compared.

use crate::paths::fold_name;
use crate::{Error, Hash, Result, words};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};

words! {
    pub enum Kind {
        File = "f",
        Executable = "x",
        /// Its content is where it points to.
        Link = "l",
        /// Only the people of the project can read it. Its content is what `sealed.rs` makes of the file.
        Sealed = "s",
    }
}

/// No file in a project can be larger. Everybody who has the project holds it, and most of what is
/// done with a file has all of it in memory.
pub const MAX_FILE: u64 = 64 << 20;

/// A file in a snapshot. Travels as `["f", "<hash>"]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileRef {
    pub kind: Kind,
    pub hash: Hash,
}

impl Serialize for FileRef {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (self.kind, self.hash).serialize(s)
    }
}

impl<'de> Deserialize<'de> for FileRef {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<FileRef, D::Error> {
        <(Kind, Hash)>::deserialize(d).map(|(kind, hash)| FileRef { kind, hash })
    }
}

/// The new state of each edited path, or `None` if it was deleted.
pub type Edits = BTreeMap<String, Option<FileRef>>;

/// How a path differs between two snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    pub path: String,
    pub before: Option<FileRef>,
    pub after: Option<FileRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    File(FileRef),
    Dir(Hash),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: Arc<str>,
    pub node: Node,
}

/// Number of sorted entries between saved SHA-256 prefix states on large directories.
const CHECKPOINT_STRIDE: usize = 128;

/// One directory. Its entries are sorted by the bytes of their names.
#[derive(Clone, Default)]
pub struct Tree {
    entries: Vec<Entry>,
    /// Intermediate SHA-256 states after hashing `b"tree\0"` and the first `k * CHECKPOINT_STRIDE`
    /// entries, so an edit near the middle or end of a large directory skips rehashing its prefix.
    checkpoints: Option<Arc<[Sha256]>>,
}

impl std::fmt::Debug for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tree").field("entries", &self.entries).finish()
    }
}

impl PartialEq for Tree {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Eq for Tree {}

/// The directory with nothing in it.
pub static EMPTY_TREE: LazyLock<Hash> = LazyLock::new(|| Tree::default().hash());

impl Tree {
    pub fn new(mut entries: Vec<Entry>) -> Tree {
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Tree { entries, checkpoints: None }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get(&self, name: &str) -> Option<Node> {
        self.entries.binary_search_by(|e| (*e.name).cmp(name)).ok().map(|i| self.entries[i].node)
    }

    /// The stored form: for each entry a letter for its kind, the name, a zero byte and the hash.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.entries.iter().map(|e| e.name.len() + 34).sum());
        for e in &self.entries {
            let (letter, hash) = entry_parts(&e.node);
            out.push(letter);
            out.extend_from_slice(e.name.as_bytes());
            out.push(0);
            out.extend_from_slice(hash);
        }
        out
    }

    pub fn decode(mut data: &[u8]) -> Result<Tree> {
        let broken = || crate::err!("damaged", "A stored directory is damaged.").status(500);
        let mut entries = vec![];
        while let Some((letter, rest)) = data.split_first() {
            let end = rest.iter().position(|c| *c == 0).ok_or_else(broken)?;
            let name = std::str::from_utf8(&rest[..end]).map_err(|_| broken())?;
            let hash = Hash(rest.get(end + 1..end + 33).ok_or_else(broken)?.try_into().map_err(|_: std::array::TryFromSliceError| broken())?);
            let file = |kind| Node::File(FileRef { kind, hash });
            let node = match letter {
                b'd' => Node::Dir(hash),
                b'f' => file(Kind::File),
                b'x' => file(Kind::Executable),
                b'l' => file(Kind::Link),
                b's' => file(Kind::Sealed),
                _ => return Err(broken()),
            };
            entries.push(Entry { name: name.into(), node });
            data = &rest[end + 33..];
        }
        Ok(Tree { entries, checkpoints: None })
    }

    /// Hashes the stored form directly into SHA-256 through a stack buffer, without allocating `encode()`.
    pub fn hash(&self) -> Hash {
        hash_entries(&self.entries, 0, Sha256::new(), None)
    }

    /// Hashes `self` and saves SHA-256 prefix checkpoints for large directories, reusing `prev`'s
    /// checkpoints for any unchanged prefix before `first_changed`.
    fn hash_from(&mut self, prev: Option<&Tree>, first_changed: usize) -> Hash {
        let total_cps = self.entries.len() / CHECKPOINT_STRIDE;
        if total_cps == 0 {
            self.checkpoints = None;
            return hash_entries(&self.entries, 0, Sha256::new(), None);
        }
        let prev_cps = prev.and_then(|p| p.checkpoints.as_deref());
        let reuse = prev_cps.map_or(0, |cps| (first_changed / CHECKPOINT_STRIDE).min(cps.len()).min(total_cps));
        let mut cps = Vec::with_capacity(total_cps);
        let (start, sha) = match prev_cps.filter(|_| reuse > 0) {
            Some(prev_cps) => {
                cps.extend_from_slice(&prev_cps[..reuse]);
                (reuse * CHECKPOINT_STRIDE, prev_cps[reuse - 1].clone())
            }
            None => (0, Sha256::new()),
        };
        let hash = hash_entries(&self.entries, start, sha, Some(&mut cps));
        self.checkpoints = Some(cps.into());
        hash
    }
}

#[inline]
fn hash_entries(entries: &[Entry], start: usize, mut sha: Sha256, mut checkpoints: Option<&mut Vec<Sha256>>) -> Hash {
    let mut buf = [0u8; 4096];
    let mut pos = 0;
    if start == 0 {
        buf[..5].copy_from_slice(b"tree\0");
        pos = 5;
    }
    for chunk in entries[start..].chunks(CHECKPOINT_STRIDE) {
        for e in chunk {
            let (letter, hash) = entry_parts(&e.node);
            let name = e.name.as_bytes();
            let need = name.len() + 34;
            if need > buf.len() - pos {
                sha.update(&buf[..pos]);
                pos = 0;
                if need > buf.len() {
                    sha.update([letter]);
                    sha.update(name);
                    sha.update([0]);
                    sha.update(hash);
                    continue;
                }
            }
            let next = pos + need;
            let dst = &mut buf[pos..next];
            dst[0] = letter;
            dst[1..1 + name.len()].copy_from_slice(name);
            dst[1 + name.len()] = 0;
            dst[2 + name.len()..].copy_from_slice(hash);
            pos = next;
        }
        if let Some(cps) = checkpoints.as_deref_mut()
            && chunk.len() == CHECKPOINT_STRIDE
        {
            if pos > 0 {
                sha.update(&buf[..pos]);
                pos = 0;
            }
            cps.push(sha.clone());
        }
    }
    if pos > 0 {
        sha.update(&buf[..pos]);
    }
    Hash(sha.finalize().into())
}

fn entry_parts(node: &Node) -> (u8, &[u8; 32]) {
    match node {
        Node::Dir(hash) => (b'd', &hash.0),
        Node::File(file) => {
            let letter = match file.kind {
                Kind::File => b'f',
                Kind::Executable => b'x',
                Kind::Link => b'l',
                Kind::Sealed => b's',
            };
            (letter, &file.hash.0)
        }
    }
}

/// Where files and directories come from: the hub's database, or a [`Draft`] on top of it.
pub trait Source {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>>;
    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>>;
    /// The size of a file's content.
    fn size(&self, hash: Hash) -> Result<u64> {
        Ok(self.blob(hash)?.len() as u64)
    }
}

/// So many bytes of contents are in memory at once, however many files somebody asks about.
pub const PORTION: u64 = 16 << 20;

/// The first of these whose contents fit into a [`PORTION`], and at least one. Whoever needs many
/// files takes them one portion after the other.
pub fn portion<T>(left: &[T], size: impl Fn(&T) -> Result<u64>) -> Result<&[T]> {
    let mut room = PORTION;
    for (at, one) in left.iter().enumerate() {
        match room.checked_sub(size(one)?) {
            Some(rest) => room = rest,
            None => return Ok(&left[..at.max(1)]),
        }
    }
    Ok(left)
}

pub fn missing(what: &str, hash: Hash) -> Error {
    crate::err!("missing_object", "{what} {} is not in the store.", hash.short()).status(404)
}

/// New files and directories that aren't stored yet. Merging and applying edits write only here,
/// so that trying something out leaves nothing behind.
pub struct Draft<'a> {
    source: &'a dyn Source,
    pub new: NewObjects,
}

#[derive(Clone, Debug, Default)]
pub struct NewObjects {
    pub trees: HashMap<Hash, Arc<Tree>>,
    pub blobs: HashMap<Hash, Arc<[u8]>>,
    /// Contents that a Git repository keeps: how long they are, and what they are called there. None
    /// is [`SMALL`].
    pub in_git: HashMap<Hash, (usize, String)>,
}

/// Whatever is shorter than this isn't worth any trouble, neither compressing it nor looking for it
/// somewhere else.
pub const SMALL: usize = 100;

impl<'a> Draft<'a> {
    pub fn new(source: &'a dyn Source) -> Draft<'a> {
        Draft { source, new: NewObjects::default() }
    }

    pub fn put_blob(&mut self, data: impl Into<Arc<[u8]>>) -> Hash {
        let data = data.into();
        let hash = Hash::of(&data);
        self.new.blobs.insert(hash, data);
        hash
    }

    pub fn put_tree(&mut self, mut tree: Tree) -> Hash {
        let hash = tree.hash_from(None, 0);
        self.new.trees.insert(hash, Arc::new(tree));
        hash
    }

    fn put_tree_from(&mut self, entries: Vec<Entry>, prev: &Tree, first_changed: usize) -> Hash {
        let mut tree = Tree { entries, checkpoints: None };
        let hash = tree.hash_from(Some(prev), first_changed);
        self.new.trees.insert(hash, Arc::new(tree));
        hash
    }

    /// Applies edits to a snapshot, rebuilding only the directories they touch.
    pub fn apply(&mut self, tree: Hash, edits: &Edits) -> Result<Applied> {
        let mut collisions = BTreeSet::new();
        let root = match edits.len() {
            0 => self.apply_below(Some(tree), &[], &mut collisions)?,
            1 => {
                if let Some((path, file)) = edits.iter().next() {
                    self.apply_below(Some(tree), &[Step { path, rest: path, file: *file }], &mut collisions)?
                } else {
                    self.apply_below(Some(tree), &[], &mut collisions)?
                }
            }
            _ => {
                let steps: Vec<Step> = edits.iter().map(|(path, file)| Step { path, rest: path, file: *file }).collect();
                self.apply_below(Some(tree), &steps, &mut collisions)?
            }
        };
        let tree = match root {
            Some(root) => root,
            None => self.put_tree(Tree::default()),
        };
        Ok(Applied { tree, collisions: collisions.into_iter().map(String::from).collect() })
    }

    fn resolve_entry<'e>(
        &mut self,
        old_node: Option<Node>,
        own: Option<Step<'e>>,
        below: &[Step<'e>],
        collisions: &mut BTreeSet<&'e str>,
    ) -> Result<Option<Node>> {
        let mut node = old_node;
        if own.is_some_and(|s| s.file.is_none()) && matches!(node, Some(Node::File(_))) {
            node = None;
        }
        if !below.is_empty() {
            match node {
                Some(Node::File(_)) => collisions.extend(below.iter().filter(|s| s.file.is_some()).map(|s| s.path)),
                dir => {
                    let dir = dir.map(|node| if let Node::Dir(hash) = node { hash } else { *EMPTY_TREE });
                    node = self.apply_below(dir, below, collisions)?.map(Node::Dir);
                }
            }
        }
        if let Some(Step { path, file: Some(file), .. }) = own {
            match node {
                Some(Node::Dir(_)) => _ = collisions.insert(path),
                _ => node = Some(Node::File(file)),
            }
        }
        Ok(node)
    }

    /// `edits` are sorted by path, so everything about one name is next to each other, except that
    /// "a-b" comes between "a" and "a/b". Grouping by name takes care of that.
    fn apply_below<'e>(&mut self, tree: Option<Hash>, edits: &[Step<'e>], collisions: &mut BTreeSet<&'e str>) -> Result<Option<Hash>> {
        let current = tree.map(|t| self.tree(t)).transpose()?.unwrap_or_default();
        if edits.is_empty() {
            return Ok(if current.entries.is_empty() { None } else { tree });
        }

        // Single-edit fast path: avoids BTreeMap and Vec<Step> allocations at every directory level.
        if let [step] = edits {
            let (name, own, below_arr) = match step.rest.split_once('/') {
                Some((name, rest)) => (name, None, [Step { path: step.path, rest, file: step.file }]),
                None => (step.rest, Some(*step), [*step]),
            };
            let below = if own.is_none() { &below_arr[..] } else { &[] };
            let found = current.entries.binary_search_by(|e| (*e.name).cmp(name));
            let old_node = found.ok().map(|i| current.entries[i].node);
            let new_node = self.resolve_entry(old_node, own, below, collisions)?;

            if new_node == old_node {
                if step.file.is_some() && new_node.is_some() && has_case_twin(&current.entries, name) {
                    collisions.insert(step.path);
                }
                return Ok(if current.entries.is_empty() { None } else { tree });
            }

            let (entries, first_changed) = match (found, new_node) {
                (Ok(idx), Some(node)) => {
                    let mut next = current.entries.clone();
                    next[idx].node = node;
                    (next, idx)
                }
                (Ok(idx), None) => {
                    if current.entries.len() == 1 {
                        return Ok(None);
                    }
                    let mut next = Vec::with_capacity(current.entries.len() - 1);
                    next.extend_from_slice(&current.entries[..idx]);
                    next.extend_from_slice(&current.entries[idx + 1..]);
                    (next, idx)
                }
                (Err(idx), Some(node)) => {
                    let mut next = Vec::with_capacity(current.entries.len() + 1);
                    next.extend_from_slice(&current.entries[..idx]);
                    next.push(Entry { name: Arc::from(name), node });
                    next.extend_from_slice(&current.entries[idx..]);
                    (next, idx)
                }
                (Err(_), None) => return Ok(if current.entries.is_empty() { None } else { tree }),
            };

            if step.file.is_some() && new_node.is_some() && has_case_twin(&entries, name) {
                collisions.insert(step.path);
            }
            return Ok(Some(self.put_tree_from(entries, &current, first_changed)));
        }

        let mut by_name: BTreeMap<&'e str, Vec<Step<'e>>> = BTreeMap::new();
        for step in edits {
            by_name.entry(step.rest.split('/').next().unwrap_or_default()).or_default().push(*step);
        }

        enum Change<'e> {
            Replace(usize, Node),
            Remove(usize),
            Insert(usize, &'e str, Node),
        }

        let mut changes = Vec::new();
        let mut active: Vec<(&'e str, &[Step<'e>])> = Vec::new();
        let mut cursor = 0usize;
        let mut new_len = current.entries.len();

        for (name, steps) in &by_name {
            let found = find_from(&current.entries, &mut cursor, name);
            let old_node = found.ok().map(|i| current.entries[i].node);
            let own = steps.iter().rfind(|s| s.rest.len() == name.len()).copied();
            let below: Vec<Step<'e>> = steps
                .iter()
                .filter(|s| s.rest.len() > name.len())
                .map(|s| Step { rest: &s.rest[name.len() + 1..], ..*s })
                .collect();
            let new_node = self.resolve_entry(old_node, own, &below, collisions)?;

            if new_node.is_some() && steps.iter().any(|s| s.file.is_some()) {
                active.push((name, steps));
            }
            if new_node != old_node {
                match (found, new_node) {
                    (Ok(idx), Some(node)) => changes.push(Change::Replace(idx, node)),
                    (Ok(idx), None) => {
                        changes.push(Change::Remove(idx));
                        new_len -= 1;
                    }
                    (Err(idx), Some(node)) => {
                        changes.push(Change::Insert(idx, name, node));
                        new_len += 1;
                    }
                    (Err(_), None) => {}
                }
            }
        }

        if changes.is_empty() {
            check_case_collisions(&current.entries, &active, collisions);
            return Ok(if current.entries.is_empty() { None } else { tree });
        }
        if new_len == 0 {
            return Ok(None);
        }

        let first_changed = match changes[0] {
            Change::Replace(idx, _) | Change::Remove(idx) | Change::Insert(idx, ..) => idx,
        };
        let mut entries = Vec::with_capacity(new_len);
        let mut pos = 0usize;
        for change in changes {
            match change {
                Change::Replace(idx, node) => {
                    entries.extend_from_slice(&current.entries[pos..idx]);
                    entries.push(Entry { name: current.entries[idx].name.clone(), node });
                    pos = idx + 1;
                }
                Change::Remove(idx) => {
                    entries.extend_from_slice(&current.entries[pos..idx]);
                    pos = idx + 1;
                }
                Change::Insert(idx, name, node) => {
                    entries.extend_from_slice(&current.entries[pos..idx]);
                    entries.push(Entry { name: Arc::from(name), node });
                    pos = idx;
                }
            }
        }
        entries.extend_from_slice(&current.entries[pos..]);
        check_case_collisions(&entries, &active, collisions);
        Ok(Some(self.put_tree_from(entries, &current, first_changed)))
    }
}

/// Finds `name` in sorted `entries` starting from `cursor`, advancing `cursor` monotonically.
fn find_from(entries: &[Entry], cursor: &mut usize, name: &str) -> std::result::Result<usize, usize> {
    if let Some(entry) = entries.get(*cursor) {
        match (*entry.name).cmp(name) {
            std::cmp::Ordering::Equal => {
                let idx = *cursor;
                *cursor += 1;
                return Ok(idx);
            }
            std::cmp::Ordering::Greater => return Err(*cursor),
            std::cmp::Ordering::Less => {}
        }
        match entries[*cursor + 1..].binary_search_by(|e| (*e.name).cmp(name)) {
            Ok(off) => {
                let idx = *cursor + 1 + off;
                *cursor = idx + 1;
                Ok(idx)
            }
            Err(off) => {
                let idx = *cursor + 1 + off;
                *cursor = idx;
                Err(idx)
            }
        }
    } else {
        Err(*cursor)
    }
}

/// Records paths in `active` whose entry name shares `fold_name` with another entry in `entries`.
fn check_case_collisions<'e>(entries: &[Entry], active: &[(&'e str, &[Step<'e>])], collisions: &mut BTreeSet<&'e str>) {
    if active.is_empty() || entries.len() < 2 {
        return;
    }
    if active.len() <= 8 {
        let mut fallback = false;
        let mut budget = entries.len().max(64);
        for &(name, steps) in active {
            match has_case_twin_bounded(entries, name, &mut budget) {
                Some(true) => collisions.extend(steps.iter().filter(|s| s.file.is_some()).map(|s| s.path)),
                Some(false) => {}
                None => {
                    fallback = true;
                    break;
                }
            }
        }
        if !fallback {
            return;
        }
    }
    let active_map: HashMap<&str, &[Step<'e>]> = active.iter().copied().collect();
    let mut folded: HashMap<_, &str> = HashMap::with_capacity(entries.len());
    for e in entries {
        let name = &*e.name;
        // Two names that differ only by case would be one file on macOS and Windows.
        if let Some(twin) = folded.insert(fold_name(name), name) {
            for hit in [twin, name] {
                if let Some(steps) = active_map.get(hit) {
                    collisions.extend(steps.iter().filter(|s| s.file.is_some()).map(|s| s.path));
                }
            }
        }
    }
}

fn has_case_twin(entries: &[Entry], target: &str) -> bool {
    let mut budget = usize::MAX;
    has_case_twin_bounded(entries, target, &mut budget).unwrap_or(false)
}

/// Returns `Some(true)` if sorted `entries` has another name with the same `fold_name` as `target`,
/// `Some(false)` if not, or `None` if `budget` is exhausted.
fn has_case_twin_bounded(entries: &[Entry], target: &str, budget: &mut usize) -> Option<bool> {
    if entries.len() < 2 {
        return Some(false);
    }
    let folded = fold_name(target);
    if !folded.is_ascii() {
        if *budget < entries.len() {
            return None;
        }
        *budget -= entries.len();
        return Some(entries.iter().any(|e| !e.name.is_ascii() && &*e.name != target && fold_name(&e.name) == folded));
    }
    search_ascii_folded(entries, target, &folded, 0, budget)
}

/// Searches a byte-sorted slice whose entries share an ASCII prefix of length `depth` for any entry
/// `e.name != target` with `fold_name(&e.name) == folded` (where `folded` is all-ASCII lowercase).
fn search_ascii_folded(slice: &[Entry], target: &str, folded: &str, depth: usize, budget: &mut usize) -> Option<bool> {
    if slice.is_empty() {
        return Some(false);
    }
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    if slice.len() <= 8 {
        if *budget < slice.len() {
            return None;
        }
        *budget -= slice.len();
        return Some(slice.iter().any(|e| {
            &*e.name != target
                && if e.name.is_ascii() {
                    e.name.eq_ignore_ascii_case(folded)
                } else {
                    fold_name(&e.name) == folded
                }
        }));
    }
    let bytes = folded.as_bytes();
    if depth == bytes.len() {
        // Every entry here shares a `depth`-byte ASCII prefix folding to `folded`, so only an
        // exact-length match at `slice[0]` can fold to `folded`.
        return Some(slice[0].name.len() == depth && &*slice[0].name != target);
    }

    // Non-ASCII bytes at `depth` (e.g. "ß" -> "ss", "ﬁ" -> "fi") lie in a contiguous tail of `slice`.
    let ascii_slice = if slice.last().is_some_and(|e| e.name.as_bytes().get(depth).is_some_and(|&b| b >= 0x80)) {
        let start = slice.partition_point(|e| e.name.as_bytes().get(depth).is_none_or(|&b| b < 0x80));
        let tail = &slice[start..];
        if *budget < tail.len() {
            return None;
        }
        *budget -= tail.len();
        if tail.iter().any(|e| &*e.name != target && fold_name(&e.name) == folded) {
            return Some(true);
        }
        &slice[..start]
    } else {
        slice
    };
    if ascii_slice.is_empty() {
        return Some(false);
    }

    let lower = bytes[depth];
    if lower.is_ascii_lowercase() {
        let upper_slice = byte_range(ascii_slice, depth, lower.to_ascii_uppercase());
        if search_ascii_folded(upper_slice, target, folded, depth + 1, budget)? {
            return Some(true);
        }
    }
    let lower_slice = byte_range(ascii_slice, depth, lower);
    search_ascii_folded(lower_slice, target, folded, depth + 1, budget)
}

fn byte_range(slice: &[Entry], depth: usize, want: u8) -> &[Entry] {
    let first = slice[0].name.as_bytes().get(depth).copied();
    let last = slice[slice.len() - 1].name.as_bytes().get(depth).copied();
    if first == Some(want) && last == Some(want) {
        return slice;
    }
    if first.is_some_and(|b| b > want) || last.is_none_or(|b| b < want) {
        return &[];
    }
    let start = slice.partition_point(|e| e.name.as_bytes().get(depth) < Some(&want));
    if slice.get(start).and_then(|e| e.name.as_bytes().get(depth)) != Some(&want) {
        return &[];
    }
    let end = start + slice[start..].partition_point(|e| e.name.as_bytes().get(depth) == Some(&want));
    &slice[start..end]
}

impl Source for Draft<'_> {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        self.new.trees.get(&hash).cloned().map_or_else(|| self.source.tree(hash), Ok)
    }

    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        self.new.blobs.get(&hash).cloned().map_or_else(|| self.source.blob(hash), Ok)
    }

    fn size(&self, hash: Hash) -> Result<u64> {
        self.new.blobs.get(&hash).map_or_else(|| self.source.size(hash), |data| Ok(data.len() as u64))
    }
}

/// An edit on its way down through the directories. `rest` is the part of its path that is left.
#[derive(Clone, Copy)]
struct Step<'e> {
    path: &'e str,
    rest: &'e str,
    file: Option<FileRef>,
}

#[derive(Debug)]
pub struct Applied {
    pub tree: Hash,
    /// Edits that can't stand: a file where a directory is, or two names that differ only by case.
    pub collisions: Vec<String>,
}

/// The file at a path of a snapshot.
pub fn find(source: &dyn Source, tree: Hash, path: &str) -> Result<Option<FileRef>> {
    let mut at = tree;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        match (source.tree(at)?.get(part), parts.peek()) {
            (Some(Node::File(file)), None) => return Ok(Some(file)),
            (Some(Node::Dir(hash)), Some(_)) => at = hash,
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Calls `each` for every file of a snapshot, in the order of their paths.
pub fn walk(source: &dyn Source, tree: Hash, each: &mut dyn FnMut(&str, FileRef) -> Result<()>) -> Result<()> {
    fn below(source: &dyn Source, tree: Hash, path: &mut String, each: &mut dyn FnMut(&str, FileRef) -> Result<()>) -> Result<()> {
        let len = path.len();
        for e in source.tree(tree)?.entries() {
            path.push_str(&e.name);
            match e.node {
                Node::File(file) => each(path, file)?,
                Node::Dir(hash) => {
                    path.push('/');
                    below(source, hash, path, each)?;
                }
            }
            path.truncate(len);
        }
        Ok(())
    }
    below(source, tree, &mut String::new(), each)
}

/// Every file of a snapshot, by path.
pub fn files(source: &dyn Source, tree: Hash) -> Result<BTreeMap<String, FileRef>> {
    let mut out = BTreeMap::new();
    walk(source, tree, &mut |path, file| {
        out.insert(path.to_string(), file);
        Ok(())
    })?;
    Ok(out)
}

/// What differs between two snapshots, sorted by path. Skips every directory that is the same.
pub fn diff_trees(source: &dyn Source, from: Hash, to: Hash) -> Result<Vec<Delta>> {
    let mut out = vec![];
    diff_below(source, Some(from), Some(to), &mut String::new(), &mut out)?;
    out.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn diff_below(source: &dyn Source, from: Option<Hash>, to: Option<Hash>, path: &mut String, out: &mut Vec<Delta>) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let load = |hash: Option<Hash>| hash.map(|h| source.tree(h)).transpose().map(Option::unwrap_or_default);
    let (a, b) = (load(from)?, load(to)?);
    let (mut a, mut b) = (a.entries().iter().peekable(), b.entries().iter().peekable());
    let len = path.len();
    loop {
        // Both lists are sorted, so the smaller name of the two is next.
        let (x, y) = match (a.peek(), b.peek()) {
            (None, None) => return Ok(()),
            (Some(_), None) => (a.next(), None),
            (None, Some(_)) => (None, b.next()),
            (Some(x), Some(y)) => match x.name.cmp(&y.name) {
                std::cmp::Ordering::Less => (a.next(), None),
                std::cmp::Ordering::Greater => (None, b.next()),
                std::cmp::Ordering::Equal => (a.next(), b.next()),
            },
        };
        let (x_node, y_node) = (x.map(|e| e.node), y.map(|e| e.node));
        if x_node == y_node {
            continue;
        }
        let split = |node: Option<Node>| match node {
            Some(Node::File(file)) => (Some(file), None),
            Some(Node::Dir(hash)) => (None, Some(hash)),
            None => (None, None),
        };
        let ((before, x_dir), (after, y_dir)) = (split(x_node), split(y_node));
        path.push_str(x.or(y).map_or("", |e| &e.name));
        if before.is_some() || after.is_some() {
            out.push(Delta { path: path.clone(), before, after });
        }
        if x_dir.is_some() || y_dir.is_some() {
            path.push('/');
            diff_below(source, x_dir, y_dir, path, out)?;
        }
        path.truncate(len);
    }
}

/// Keeps objects in memory. For tests, and for merging without a hub.
#[derive(Default)]
pub struct MemoryStore(pub NewObjects);

impl MemoryStore {
    pub fn keep(&mut self, new: NewObjects) {
        self.0.trees.extend(new.trees);
        self.0.blobs.extend(new.blobs);
    }
}

impl Source for MemoryStore {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        if hash == *EMPTY_TREE {
            return Ok(Arc::default());
        }
        self.0.trees.get(&hash).cloned().ok_or_else(|| missing("Directory", hash))
    }

    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        self.0.blobs.get(&hash).cloned().ok_or_else(|| missing("File content", hash))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A snapshot made of paths and contents.
    pub fn snapshot(store: &mut MemoryStore, files: &[(&str, &str)]) -> Hash {
        let mut draft = Draft::new(store);
        let edits = files.iter().map(|(path, text)| (path.to_string(), Some(FileRef { kind: Kind::File, hash: draft.put_blob(text.as_bytes()) }))).collect();
        let applied = draft.apply(*EMPTY_TREE, &edits).unwrap();
        assert!(applied.collisions.is_empty(), "{:?}", applied.collisions);
        let new = draft.new;
        store.keep(new);
        applied.tree
    }

    fn edit(store: &mut MemoryStore, tree: Hash, edits: &[(&str, Option<&str>)]) -> Applied {
        let mut draft = Draft::new(store);
        let edits = edits.iter().map(|(p, text)| (p.to_string(), text.map(|t| FileRef { kind: Kind::File, hash: draft.put_blob(t.as_bytes()) }))).collect();
        let applied = draft.apply(tree, &edits).unwrap();
        let new = draft.new;
        store.keep(new);
        applied
    }

    fn paths(store: &MemoryStore, tree: Hash) -> Vec<String> {
        files(store, tree).unwrap().into_keys().collect()
    }

    #[test]
    fn portions_are_everything_once_and_none_is_larger_than_it_may_be() {
        let sizes = [0, PORTION / 2, PORTION / 2, 1, PORTION * 5, PORTION, 0, 7];
        let (mut left, mut all) = (&sizes[..], vec![]);
        while !left.is_empty() {
            let now = portion(left, |size| Ok(*size)).unwrap();
            assert!(now.len() == 1 || now.iter().sum::<u64>() <= PORTION, "{now:?}");
            all.push(now.len());
            left = &left[now.len()..];
        }
        assert_eq!(all, [3, 1, 1, 2, 1]);
    }

    #[test]
    fn trees_read_what_they_write() {
        let mut store = MemoryStore::default();
        let tree = snapshot(&mut store, &[("b/c", "1"), ("a", "2"), ("ä", "3"), ("b-c", "4")]);
        assert_eq!(paths(&store, tree), ["a", "b-c", "b/c", "ä"]);
        let root = store.tree(tree).unwrap();
        assert_eq!(Tree::decode(&root.encode()).unwrap(), *root);
        assert!(Tree::decode(&root.encode()[..20]).is_err());
        assert!(find(&store, tree, "b/c").unwrap().is_some());
        for path in ["b", "b/x", "a/b", "x", ""] {
            assert!(find(&store, tree, path).unwrap().is_none(), "{path}");
        }
    }

    #[test]
    fn the_same_files_have_the_same_hash() {
        let mut store = MemoryStore::default();
        let a = snapshot(&mut store, &[("a", "1"), ("b/c", "2")]);
        let b = snapshot(&mut store, &[("a", "1")]);
        assert_eq!(edit(&mut store, b, &[("b/c", Some("2"))]).tree, a);
        assert_eq!(edit(&mut store, a, &[("b/c", None)]).tree, b);
        assert_eq!(edit(&mut store, b, &[("a", None)]).tree, *EMPTY_TREE);
    }

    #[test]
    fn a_diff_lists_what_changed() {
        let mut store = MemoryStore::default();
        let a = snapshot(&mut store, &[("a", "1"), ("d/x", "1"), ("d/y", "1"), ("e", "1"), ("same/x", "1")]);
        let b = snapshot(&mut store, &[("a", "2"), ("d/x", "1"), ("d/z", "1"), ("e/f", "1"), ("same/x", "1")]);
        let list = diff_trees(&store, a, b).unwrap();
        let view: Vec<_> = list.iter().map(|d| (d.path.as_str(), d.before.is_some(), d.after.is_some())).collect();
        assert_eq!(view, [("a", true, true), ("d/y", true, false), ("d/z", false, true), ("e", true, false), ("e/f", false, true)]);
        let edits = list.into_iter().map(|d| (d.path, d.after)).collect();
        assert_eq!(Draft::new(&store).apply(a, &edits).unwrap().tree, b);
    }

    #[test]
    fn a_file_can_become_a_directory_and_back() {
        let mut store = MemoryStore::default();
        let a = snapshot(&mut store, &[("x", "1")]);
        let b = edit(&mut store, a, &[("x", None), ("x/y", Some("1"))]);
        assert!(b.collisions.is_empty());
        assert_eq!(paths(&store, b.tree), ["x/y"]);
        let c = edit(&mut store, b.tree, &[("x", Some("1")), ("x/y", None)]);
        assert!(c.collisions.is_empty());
        assert_eq!(c.tree, a);
    }

    #[test]
    fn names_that_clash_are_reported() {
        let mut store = MemoryStore::default();
        let tree = snapshot(&mut store, &[("README", "1"), ("dir/a", "1")]);
        assert_eq!(edit(&mut store, tree, &[("readme", Some("2"))]).collisions, ["readme"]);
        assert_eq!(edit(&mut store, tree, &[("dir", Some("2"))]).collisions, ["dir"]);
        assert_eq!(edit(&mut store, tree, &[("README/x", Some("2"))]).collisions, ["README/x"]);
        assert_eq!(edit(&mut store, tree, &[("DIR/b", Some("2"))]).collisions, ["DIR/b"]);
        assert_eq!(edit(&mut store, tree, &[("q", Some("2")), ("Q", Some("3"))]).collisions, ["Q", "q"]);
        assert!(edit(&mut store, tree, &[("README", None), ("readme", Some("1"))]).collisions.is_empty());
    }

    #[test]
    fn tree_hash_matches_encoded_bytes_for_all_shapes() {
        let h = |s: &[u8]| Hash::of(s);
        let check = |tree: Tree| {
            let expected = Hash::of_parts(&[b"tree\0", &tree.encode()]);
            assert_eq!(tree.hash(), expected);
        };
        check(Tree::default());
        check(Tree::new(vec![
            Entry { name: "dir".into(), node: Node::Dir(h(b"d")) },
            Entry { name: "file".into(), node: Node::File(FileRef { kind: Kind::File, hash: h(b"f") }) },
            Entry { name: "exec".into(), node: Node::File(FileRef { kind: Kind::Executable, hash: h(b"x") }) },
            Entry { name: "link".into(), node: Node::File(FileRef { kind: Kind::Link, hash: h(b"l") }) },
            Entry { name: "seal".into(), node: Node::File(FileRef { kind: Kind::Sealed, hash: h(b"s") }) },
            Entry { name: "Straße".into(), node: Node::File(FileRef { kind: Kind::File, hash: h(b"u") }) },
            Entry { name: "🦀".into(), node: Node::File(FileRef { kind: Kind::File, hash: h(b"e") }) },
        ]));
        // Crosses stack buffer boundaries repeatedly.
        let large: Vec<Entry> = (0..1_200u32)
            .map(|i| Entry {
                name: format!("file_{i:05}.rs").into(),
                node: Node::File(FileRef { kind: Kind::File, hash: h(&i.to_le_bytes()) }),
            })
            .collect();
        check(Tree::new(large));
        // Entry larger than a 4 KiB stack buffer must stream cleanly without panicking.
        check(Tree::new(vec![
            Entry { name: "a".into(), node: Node::File(FileRef { kind: Kind::File, hash: h(b"a") }) },
            Entry { name: "x".repeat(5_000).into(), node: Node::File(FileRef { kind: Kind::File, hash: h(b"big") }) },
            Entry { name: "z".into(), node: Node::Dir(h(b"z")) },
        ]));
    }

    #[test]
    fn prefix_checkpoint_hashing_matches_full_encode_at_every_boundary() {
        let mut store = MemoryStore::default();
        let file = |n: u64| FileRef { kind: Kind::File, hash: Hash::of(&n.to_le_bytes()) };
        let mut entries: Vec<Entry> = (0..400u64)
            .map(|i| {
                // Place an entry larger than the 4 KiB stack buffer right at CHECKPOINT_STRIDE - 1.
                let name = if i as usize == CHECKPOINT_STRIDE - 1 {
                    format!("e{i:04}_{}", "x".repeat(4_500))
                } else {
                    format!("e{i:04}")
                };
                Entry { name: name.into(), node: Node::File(file(i)) }
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut draft = Draft::new(&store);
        let mut cur = draft.put_tree(Tree::new(entries));
        let new = draft.new;
        store.keep(new);

        let verify = |draft: &Draft, hash: Hash| {
            let tree = draft.tree(hash).unwrap();
            assert_eq!(hash, Hash::of_parts(&[b"tree\0", &tree.encode()]));
            assert_eq!(hash, tree.hash());
        };

        let mut draft = Draft::new(&store);
        // Edit right before, at, and after checkpoint boundaries (0, 127, 128, 129, 255, 256, 257, 399).
        for idx in [0usize, CHECKPOINT_STRIDE - 1, CHECKPOINT_STRIDE, CHECKPOINT_STRIDE + 1, CHECKPOINT_STRIDE * 2 - 1, CHECKPOINT_STRIDE * 2, CHECKPOINT_STRIDE * 2 + 1, 399] {
            let name = draft.tree(cur).unwrap().entries()[idx].name.to_string();
            let edits = Edits::from([(name, Some(file(10_000 + idx as u64)))]);
            cur = draft.apply(cur, &edits).unwrap().tree;
            verify(&draft, cur);
        }
        // Insert at start, checkpoint boundary, and end.
        for (k, name) in ["a_first", "e0128_mid", "z_last"].into_iter().enumerate() {
            let edits = Edits::from([(name.to_string(), Some(file(20_000 + k as u64)))]);
            cur = draft.apply(cur, &edits).unwrap().tree;
            verify(&draft, cur);
        }
        // Shrink across checkpoint boundaries down to exactly CHECKPOINT_STRIDE and CHECKPOINT_STRIDE - 1.
        let all_names: Vec<String> = draft.tree(cur).unwrap().entries().iter().map(|e| e.name.to_string()).collect();
        let trim_to_stride: Edits = all_names[CHECKPOINT_STRIDE..].iter().map(|n| (n.clone(), None)).collect();
        cur = draft.apply(cur, &trim_to_stride).unwrap().tree;
        assert_eq!(draft.tree(cur).unwrap().entries().len(), CHECKPOINT_STRIDE);
        verify(&draft, cur);

        let one_more = Edits::from([(all_names[CHECKPOINT_STRIDE - 1].clone(), None)]);
        cur = draft.apply(cur, &one_more).unwrap().tree;
        assert_eq!(draft.tree(cur).unwrap().entries().len(), CHECKPOINT_STRIDE - 1);
        verify(&draft, cur);
    }

    #[test]
    fn hostile_collision_directories_match_reference_and_stay_cheap() {
        let mut store = MemoryStore::default();
        let file = |n: u64| FileRef { kind: Kind::File, hash: Hash::of(&n.to_le_bytes()) };

        // 1. All 256 case combinations of "aaaaaaaa" followed by '0', plus target "aaaaaaaa" (none match).
        let mut entries: Vec<Entry> = (0..256u32)
            .map(|mask| {
                let mut name = String::with_capacity(9);
                for bit in 0..8 {
                    name.push(if (mask >> bit) & 1 != 0 { 'A' } else { 'a' });
                }
                name.push('0');
                Entry { name: name.into(), node: Node::File(file(mask as u64)) }
            })
            .collect();
        // Add an actual twin at one branch and verify both hit and miss.
        entries.push(Entry { name: "AaAaAaAa".into(), node: Node::File(file(999)) });
        let base = {
            let mut draft = Draft::new(&store);
            let h = draft.put_tree(Tree::new(entries));
            let new = draft.new;
            store.keep(new);
            h
        };
        let edits = Edits::from([
            ("aaaaaaaa".to_string(), Some(file(1000))),
            ("bbbbbbbb".to_string(), Some(file(1001))),
        ]);
        let expected = reference_apply(&mut Draft::new(&store), base, &edits).unwrap();
        let actual = Draft::new(&store).apply(base, &edits).unwrap();
        assert_eq!(actual.collisions, expected.collisions);
        assert_eq!(actual.collisions, ["aaaaaaaa"]);
        assert_eq!(actual.tree, expected.tree);

        // 2. All-Unicode directory with a multi-name batch that exhausts the linear scan budget
        //    and falls back to the single-pass HashMap check.
        let unicode_entries: Vec<Entry> = (0..200u64)
            .map(|i| Entry { name: format!("ä_{i:04}").into(), node: Node::File(file(i)) })
            .chain(std::iter::once(Entry { name: "Straße".into(), node: Node::File(file(500)) }))
            .collect();
        let unicode_base = {
            let mut draft = Draft::new(&store);
            let h = draft.put_tree(Tree::new(unicode_entries));
            let new = draft.new;
            store.keep(new);
            h
        };
        let unicode_edits = Edits::from([
            ("Ä_0010".to_string(), Some(file(601))),
            ("Ä_0020".to_string(), Some(file(602))),
            ("STRASSE".to_string(), Some(file(603))),
            ("plain_new".to_string(), Some(file(604))),
        ]);
        let expected = reference_apply(&mut Draft::new(&store), unicode_base, &unicode_edits).unwrap();
        let actual = Draft::new(&store).apply(unicode_base, &unicode_edits).unwrap();
        assert_eq!(actual.collisions, expected.collisions);
        assert_eq!(actual.collisions, ["STRASSE", "Ä_0010", "Ä_0020"]);
        assert_eq!(actual.tree, expected.tree);
    }

    #[test]
    fn ascii_and_unicode_case_collisions_and_edge_cases_hold() {
        let mut store = MemoryStore::default();
        // ASCII: both modified and newly added colliding names are reported.
        let base = snapshot(&mut store, &[("README", "1"), ("keep", "1")]);
        assert_eq!(edit(&mut store, base, &[("README", Some("2")), ("readme", Some("3"))]).collisions, ["README", "readme"]);
        assert_eq!(edit(&mut store, base, &[("AA", Some("1")), ("Aa", Some("2")), ("aa", Some("3"))]).collisions, ["AA", "Aa", "aa"]);

        // Unicode case folds in both directions (ASCII existing + Unicode new, and vice versa).
        for (existing, incoming) in [
            ("Straße", "STRASSE"),
            ("STRASSE", "Straße"),
            ("straße", "Straße"),
            ("ß", "ẞ"),
            ("aß", "ASS"),
            ("ASS", "aß"),
            ("ä", "Ä"),
            ("ä", "A\u{308}"),
            ("A\u{308}", "ä"),
            ("ﬁx", "FIX"),
            ("FIX", "ﬁx"),
            ("aﬁx", "AFIX"),
            ("AFIX", "aﬁx"),
            ("ſrc", "src"),
            ("src", "ſrc"),
            ("\u{212a}", "k"),
            ("k", "\u{212a}"),
        ] {
            let t = snapshot(&mut store, &[(existing, "1"), ("other.rs", "1")]);
            let r = edit(&mut store, t, &[(incoming, Some("2"))]);
            assert_eq!(r.collisions, [incoming], "existing={existing:?} incoming={incoming:?}");
        }

        // Pre-colliding tree (already contains both README and readme): modifying or no-op editing
        // one of the twins still reports it, while deleting it or editing an unrelated file does not.
        let colliding = edit(&mut store, base, &[("readme", Some("2"))]);
        assert_eq!(colliding.collisions, ["readme"]);
        assert_eq!(edit(&mut store, colliding.tree, &[("readme", Some("2"))]).collisions, ["readme"]);
        assert_eq!(edit(&mut store, colliding.tree, &[("readme", Some("3"))]).collisions, ["readme"]);
        assert!(edit(&mut store, colliding.tree, &[("readme", None)]).collisions.is_empty());
        assert!(edit(&mut store, colliding.tree, &[("keep", Some("2"))]).collisions.is_empty());

        // Large batch (> 8 names) collision check.
        let batch_edits: Vec<(String, Option<&str>)> = (0..12)
            .map(|i| (format!("f{i:02}"), Some("v")))
            .chain(std::iter::once(("F05".to_string(), Some("v"))))
            .collect();
        let batch_refs: Vec<(&str, Option<&str>)> = batch_edits.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(edit(&mut store, base, &batch_refs).collisions, ["F05", "f05"]);

        // File vs dir deletions, empty-dir pruning, and no-op edits.
        let nested = snapshot(&mut store, &[("a", "1"), ("a-b", "2"), ("d/e/f", "3")]);
        // Deleting a file at a directory's path is a no-op.
        let del_dir_as_file = edit(&mut store, nested, &[("d", None)]);
        assert!(del_dir_as_file.collisions.is_empty());
        assert_eq!(del_dir_as_file.tree, nested);
        // Deleting a non-existent path inside a non-existent directory leaves tree unchanged.
        let del_missing = edit(&mut store, nested, &[("no/such/path", None)]);
        assert!(del_missing.collisions.is_empty());
        assert_eq!(del_missing.tree, nested);
        // Deleting under an existing file doesn't report deletions as collisions, only additions.
        let under_file = edit(&mut store, nested, &[("a/del", None), ("a/add", Some("x"))]);
        assert_eq!(under_file.collisions, ["a/add"]);
        // Deleting the last file in nested directories prunes all empty ancestors.
        let pruned = edit(&mut store, nested, &[("d/e/f", None)]);
        assert!(pruned.collisions.is_empty());
        assert_eq!(paths(&store, pruned.tree), ["a", "a-b"]);
        // Writing the exact same FileRef is a no-op.
        let noop = edit(&mut store, nested, &[("d/e/f", Some("3"))]);
        assert!(noop.collisions.is_empty());
        assert_eq!(noop.tree, nested);
        // Empty edits on non-empty tree and empty tree.
        let empty = edit(&mut store, nested, &[]);
        assert!(empty.collisions.is_empty());
        assert_eq!(empty.tree, nested);
        let empty_on_empty = edit(&mut store, *EMPTY_TREE, &[]);
        assert!(empty_on_empty.collisions.is_empty());
        assert_eq!(empty_on_empty.tree, *EMPTY_TREE);
        // Applying even empty edits to a missing tree hash must still fail.
        assert!(Draft::new(&store).apply(Hash::of(b"missing-tree"), &Edits::new()).is_err());
    }

    /// Reference implementation of `Draft::apply` matching the original `BTreeMap` + `HashMap`
    /// semantics, used to verify bit-for-bit equivalence under randomized inputs.
    fn reference_apply(draft: &mut Draft, tree: Hash, edits: &Edits) -> Result<Applied> {
        fn below<'e>(draft: &mut Draft, tree: Option<Hash>, edits: &[Step<'e>], collisions: &mut BTreeSet<&'e str>) -> Result<Option<Hash>> {
            let current = tree.map(|t| draft.tree(t)).transpose()?.unwrap_or_default();
            let mut entries: BTreeMap<&str, Node> = current.entries.iter().map(|e| (&*e.name, e.node)).collect();
            let mut by_name: BTreeMap<&'e str, Vec<Step<'e>>> = BTreeMap::new();
            for step in edits {
                by_name.entry(step.rest.split('/').next().unwrap_or_default()).or_default().push(*step);
            }
            for (name, steps) in &by_name {
                let own = steps.iter().rfind(|s| s.rest.len() == name.len());
                let sub: Vec<Step> = steps.iter().filter(|s| s.rest.len() > name.len()).map(|s| Step { rest: &s.rest[name.len() + 1..], ..*s }).collect();
                if own.is_some_and(|s| s.file.is_none()) && matches!(entries.get(name), Some(Node::File(_))) {
                    entries.remove(name);
                }
                if !sub.is_empty() {
                    match entries.get(name).copied() {
                        Some(Node::File(_)) => collisions.extend(sub.iter().filter(|s| s.file.is_some()).map(|s| s.path)),
                        dir => {
                            let dir = dir.map(|node| if let Node::Dir(hash) = node { hash } else { *EMPTY_TREE });
                            match below(draft, dir, &sub, collisions)? {
                                Some(hash) => entries.insert(name, Node::Dir(hash)),
                                None => entries.remove(name),
                            };
                        }
                    }
                }
                if let Some(Step { path, file: Some(file), .. }) = own {
                    match entries.get(name) {
                        Some(Node::Dir(_)) => _ = collisions.insert(path),
                        _ => _ = entries.insert(name, Node::File(*file)),
                    }
                }
            }
            let mut folded: HashMap<_, &str> = HashMap::with_capacity(entries.len());
            for name in entries.keys() {
                if let Some(twin) = folded.insert(fold_name(name), name) {
                    for name in [twin, name] {
                        collisions.extend(by_name.get(name).into_iter().flatten().filter(|s| s.file.is_some()).map(|s| s.path));
                    }
                }
            }
            if entries.is_empty() {
                return Ok(None);
            }
            let built = Tree { entries: entries.into_iter().map(|(name, node)| Entry { name: name.into(), node }).collect(), checkpoints: None };
            let hash = Hash::of_parts(&[b"tree\0", &built.encode()]);
            draft.new.trees.insert(hash, Arc::new(built));
            Ok(Some(hash))
        }

        let mut collisions = BTreeSet::new();
        let steps: Vec<Step> = edits.iter().map(|(path, file)| Step { path, rest: path, file: *file }).collect();
        let root = below(draft, Some(tree), &steps, &mut collisions)?;
        let tree = match root {
            Some(root) => root,
            None => {
                let hash = Hash::of_parts(&[b"tree\0", &Tree::default().encode()]);
                draft.new.trees.insert(hash, Arc::new(Tree::default()));
                hash
            }
        };
        Ok(Applied { tree, collisions: collisions.into_iter().map(String::from).collect() })
    }

    #[test]
    fn random_edits_match_reference_apply_bit_for_bit() {
        const SEED: u64 = 0x5eed_cafe_1616_2027;
        let mut rng = SEED;
        let mut next = |bound: usize| -> usize {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng as usize) % bound
        };
        let names = [
            "a", "A", "a-b", "b", "B", "dir", "DIR", "readme", "README",
            "Straße", "STRASSE", "aß", "ASS", "ä", "Ä", "A\u{308}", "ﬁx", "FIX", "ſrc", "src",
            "f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07", "f08", "f09",
        ];
        let kinds = [Kind::File, Kind::Executable, Kind::Link, Kind::Sealed];

        let mut store = MemoryStore::default();
        let mut blobs = vec![];
        for i in 0..8u8 {
            let mut draft = Draft::new(&store);
            let hash = draft.put_blob(vec![i; 4]);
            let new = draft.new;
            store.keep(new);
            blobs.push(hash);
        }

        let mut tree = *EMPTY_TREE;
        for step in 0..400 {
            let count = match next(10) {
                0 => 0,
                1..=4 => 1,
                5..=7 => 2 + next(5),
                _ => 9 + next(14),
            };
            let mut edits = Edits::new();
            for _ in 0..count {
                let depth = 1 + next(3);
                let path: String = (0..depth).map(|_| names[next(names.len())]).collect::<Vec<_>>().join("/");
                let value = if next(3) == 0 {
                    None
                } else {
                    Some(FileRef { kind: kinds[next(kinds.len())], hash: blobs[next(blobs.len())] })
                };
                edits.insert(path, value);
            }

            let mut ref_draft = Draft::new(&store);
            let expected = reference_apply(&mut ref_draft, tree, &edits).unwrap();

            let mut opt_draft = Draft::new(&store);
            let actual = opt_draft.apply(tree, &edits).unwrap();

            assert_eq!(actual.collisions, expected.collisions, "seed={SEED:#x} step={step} edits={edits:?}");
            assert_eq!(actual.tree, expected.tree, "seed={SEED:#x} step={step} edits={edits:?}");

            let opt_files = files(&opt_draft, actual.tree).unwrap();
            let ref_files = files(&ref_draft, expected.tree).unwrap();
            assert_eq!(opt_files, ref_files, "seed={SEED:#x} step={step}");

            let new = opt_draft.new;
            store.keep(new);
            // Keep evolving (occasionally even across colliding trees to exercise pre-colliding inputs).
            tree = actual.tree;
        }
    }

    #[test]
    #[ignore = "performance benchmark: run with cargo test -p knujia-core --release bench_core_objects -- --ignored --nocapture"]
    fn bench_core_objects() {
        use std::hint::black_box;
        use std::time::Instant;

        #[cfg(unix)]
        let cpu_now = || -> f64 {
            let ts = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
            ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
        };
        #[cfg(not(unix))]
        let cpu_now = {
            let epoch = Instant::now();
            move || epoch.elapsed().as_secs_f64()
        };
        let measure = |label: &str, ops: f64, f: &mut dyn FnMut()| {
            let wall0 = Instant::now();
            let cpu0 = cpu_now();
            f();
            let cpu_s = cpu_now() - cpu0;
            let wall_s = wall0.elapsed().as_secs_f64();
            println!(
                "{label:<27} wall {:>8.2} ms ({:>7.2} us/op) | cpu {:>8.2} ms ({:>7.2} us/op)",
                wall_s * 1e3,
                wall_s * 1e6 / ops,
                cpu_s * 1e3,
                cpu_s * 1e6 / ops,
            );
        };

        let make_blob = |i: usize| Hash::of(&i.to_le_bytes());
        let file = |i: usize| FileRef { kind: Kind::File, hash: make_blob(i) };

        // Build a 10,000-file flat directory bottom-up.
        let mut flat_store = MemoryStore::default();
        let flat_entries: Vec<Entry> = (0..10_000)
            .map(|i| Entry { name: format!("f{i:06}.rs").into(), node: Node::File(file(i)) })
            .collect();
        let flat_tree_obj = Tree::new(flat_entries);
        let flat_root = {
            let mut draft = Draft::new(&flat_store);
            let hash = draft.put_tree(flat_tree_obj);
            let new = draft.new;
            flat_store.keep(new);
            hash
        };

        // 1. 1,000 sequential 1-file edits in a 10,000-file directory.
        measure("bench_1_edit_10k_1000x:", 1_000.0, &mut || {
            let mut draft = Draft::new(&flat_store);
            let mut cur = flat_root;
            for i in 0..1_000 {
                let mut edits = Edits::new();
                edits.insert(format!("f{:06}.rs", i * 7 % 10_000), Some(file(100_000 + i)));
                cur = draft.apply(cur, &edits).unwrap().tree;
            }
            black_box(cur);
        });

        // 2. 1,000 sequential 1-file additions in a 10,000-file directory.
        measure("bench_2_add_10k_1000x:", 1_000.0, &mut || {
            let mut draft = Draft::new(&flat_store);
            let mut cur = flat_root;
            for i in 0..1_000 {
                let mut edits = Edits::new();
                edits.insert(format!("new_{i:06}.rs"), Some(file(200_000 + i)));
                cur = draft.apply(cur, &edits).unwrap().tree;
            }
            black_box(cur);
        });

        // 3. 1,000 sequential no-op edits (500 identical FileRef + 500 missing deletes) in a 10,000-file directory.
        measure("bench_3_noop_10k_1000x:", 1_000.0, &mut || {
            let mut draft = Draft::new(&flat_store);
            let mut cur = flat_root;
            for i in 0..500 {
                let mut edits = Edits::new();
                let idx = i * 13 % 10_000;
                edits.insert(format!("f{idx:06}.rs"), Some(file(idx)));
                cur = draft.apply(cur, &edits).unwrap().tree;
            }
            for i in 0..500 {
                let mut edits = Edits::new();
                edits.insert(format!("missing_{i:06}.rs"), None);
                cur = draft.apply(cur, &edits).unwrap().tree;
            }
            assert_eq!(cur, flat_root);
            black_box(cur);
        });

        // 4. 100 Tree::hash calls on a 10,000-entry directory.
        let root_obj = flat_store.tree(flat_root).unwrap();
        measure("bench_4_hash_10k_100x:", 100.0, &mut || {
            for _ in 0..100 {
                black_box(root_obj.hash());
            }
        });

        // 5. 500 1-file edits in a realistic nested 100,000-file tree (src/p00/a00/f000000.rs).
        // 10 p-dirs x 10 a-dirs x 1,000 files = 100,000 files.
        let mut nested_store = MemoryStore::default();
        let nested_root = {
            let mut draft = Draft::new(&nested_store);
            let mut p_entries = Vec::with_capacity(10);
            let mut id = 0usize;
            for p in 0..10 {
                let mut a_entries = Vec::with_capacity(10);
                for a in 0..10 {
                    let mut f_entries = Vec::with_capacity(1_000);
                    for _ in 0..1_000 {
                        f_entries.push(Entry {
                            name: format!("f{id:06}.rs").into(),
                            node: Node::File(file(id)),
                        });
                        id += 1;
                    }
                    let a_hash = draft.put_tree(Tree::new(f_entries));
                    a_entries.push(Entry { name: format!("a{a:02}").into(), node: Node::Dir(a_hash) });
                }
                let p_hash = draft.put_tree(Tree::new(a_entries));
                p_entries.push(Entry { name: format!("p{p:02}").into(), node: Node::Dir(p_hash) });
            }
            let src_hash = draft.put_tree(Tree::new(p_entries));
            let root_hash = draft.put_tree(Tree::new(vec![Entry { name: "src".into(), node: Node::Dir(src_hash) }]));
            let new = draft.new;
            nested_store.keep(new);
            root_hash
        };

        measure("bench_5_nested_100k_500x:", 500.0, &mut || {
            let mut draft = Draft::new(&nested_store);
            let mut cur = nested_root;
            for i in 0..500 {
                let p = i % 10;
                let a = (i / 10) % 10;
                let f = (p * 10 + a) * 1_000 + (i * 17 % 1_000);
                let mut edits = Edits::new();
                edits.insert(format!("src/p{p:02}/a{a:02}/f{f:06}.rs"), Some(file(500_000 + i)));
                cur = draft.apply(cur, &edits).unwrap().tree;
            }
            black_box(cur);
        });
    }
}
