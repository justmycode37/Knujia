//! Snapshots. A file is known by the hash of its content, and a directory by the hash of its
//! entries. So a directory that didn't change is shared between snapshots, and skipped when they
//! are compared.

use crate::paths::fold_name;
use crate::{Error, Hash, Result, words};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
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
    pub name: Box<str>,
    pub node: Node,
}

/// One directory. Its entries are sorted by the bytes of their names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    entries: Vec<Entry>,
}

/// The directory with nothing in it.
pub static EMPTY_TREE: LazyLock<Hash> = LazyLock::new(|| Tree::default().hash());

impl Tree {
    pub fn new(mut entries: Vec<Entry>) -> Tree {
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Tree { entries }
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
            let (letter, hash) = match e.node {
                Node::Dir(hash) => (b'd', hash),
                Node::File(file) => (file.kind.word().as_bytes()[0], file.hash),
            };
            out.push(letter);
            out.extend_from_slice(e.name.as_bytes());
            out.push(0);
            out.extend_from_slice(&hash.0);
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
        Ok(Tree { entries })
    }

    pub fn hash(&self) -> Hash {
        Hash::of_parts(&[b"tree\0", &self.encode()])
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

    pub fn put_tree(&mut self, tree: Tree) -> Hash {
        let hash = tree.hash();
        self.new.trees.insert(hash, Arc::new(tree));
        hash
    }

    /// Applies edits to a snapshot, rebuilding only the directories they touch.
    pub fn apply(&mut self, tree: Hash, edits: &Edits) -> Result<Applied> {
        let mut collisions = BTreeSet::new();
        let edits: Vec<Step> = edits.iter().map(|(path, file)| Step { path, rest: path, file: *file }).collect();
        let root = self.apply_below(Some(tree), &edits, &mut collisions)?;
        let tree = match root {
            Some(root) => root,
            None => self.put_tree(Tree::default()),
        };
        Ok(Applied { tree, collisions: collisions.into_iter().map(String::from).collect() })
    }

    /// `edits` are sorted by path, so everything about one name is next to each other, except that
    /// "a-b" comes between "a" and "a/b". Grouping by name takes care of that.
    fn apply_below<'e>(&mut self, tree: Option<Hash>, edits: &[Step<'e>], collisions: &mut BTreeSet<&'e str>) -> Result<Option<Hash>> {
        let current = tree.map(|t| self.tree(t)).transpose()?.unwrap_or_default();
        let mut entries: BTreeMap<&str, Node> = current.entries.iter().map(|e| (&*e.name, e.node)).collect();
        let mut by_name: BTreeMap<&'e str, Vec<Step<'e>>> = BTreeMap::new();
        for step in edits {
            by_name.entry(step.rest.split('/').next().unwrap_or_default()).or_default().push(*step);
        }
        for (name, steps) in &by_name {
            let own = steps.iter().rfind(|s| s.rest.len() == name.len());
            let below: Vec<Step> = steps.iter().filter(|s| s.rest.len() > name.len()).map(|s| Step { rest: &s.rest[name.len() + 1..], ..*s }).collect();
            if own.is_some_and(|s| s.file.is_none()) && matches!(entries.get(name), Some(Node::File(_))) {
                entries.remove(name);
            }
            if !below.is_empty() {
                match entries.get(name).copied() {
                    Some(Node::File(_)) => collisions.extend(below.iter().filter(|s| s.file.is_some()).map(|s| s.path)),
                    dir => {
                        let dir = dir.map(|node| if let Node::Dir(hash) = node { hash } else { *EMPTY_TREE });
                        match self.apply_below(dir, &below, collisions)? {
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
            // Two names that differ only by case would be one file on macOS and Windows.
            if let Some(twin) = folded.insert(fold_name(name), name) {
                for name in [twin, name] {
                    collisions.extend(by_name.get(name).into_iter().flatten().filter(|s| s.file.is_some()).map(|s| s.path));
                }
            }
        }
        if entries.is_empty() {
            return Ok(None);
        }
        let tree = Tree { entries: entries.into_iter().map(|(name, node)| Entry { name: name.into(), node }).collect() };
        Ok(Some(self.put_tree(tree)))
    }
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
}
