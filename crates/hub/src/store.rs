//! Contents of files, and directories: compressed, each only once, and checked when they are read.

use crate::forget::GONE;
use crate::project::{Tx, View};
use knujia_core::objects::{EMPTY_TREE, NewObjects, Node, SMALL, Source, Tree, find, missing};
use knujia_core::sealed::shown;
use knujia_core::{Error, Hash, Result, err};
use parking_lot::Mutex;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Directories that were used lately. Comparing two snapshots reads the same ones over and over.
#[derive(Default)]
pub struct Cache(Mutex<HashMap<Hash, Arc<Tree>>>);

const CACHED_TREES: usize = 50_000;

impl Cache {
    fn get(&self, hash: Hash) -> Option<Arc<Tree>> {
        self.0.lock().get(&hash).cloned()
    }

    pub fn clear(&self) {
        self.0.lock().clear();
    }

    fn put(&self, hash: Hash, tree: Arc<Tree>) {
        let mut trees = self.0.lock();
        if trees.len() >= CACHED_TREES {
            trees.clear();
        }
        trees.insert(hash, tree);
    }
}

/// New objects, ready to be written. Compressing takes long, so it happens before.
#[derive(Default)]
pub struct Packed {
    new: Vec<(Hash, bool, usize, Vec<u8>)>,
    /// These were there already, and have to be there still when the rest is written.
    known: Vec<(Hash, bool)>,
    /// How often objects had been deleted then.
    sweeps: i64,
}

impl Packed {
    /// A snapshot that was there already, and that something will refer to.
    pub fn relies_on(&mut self, tree: Hash) {
        self.known.push((tree, true));
    }

    pub fn is_empty(&self) -> bool {
        self.new.is_empty() && self.known.is_empty()
    }
}

/// Small things and those that hardly get smaller stay as they are. Of a film, two samples say so.
fn compress(data: &[u8]) -> Result<Vec<u8>> {
    const SAMPLE: usize = 64 << 10;
    let gets_smaller = |data: &[u8]| Ok::<_, std::io::Error>(Some(zstd::bulk::compress(data, 1)?).filter(|small| small.len() < data.len() / 10 * 9));
    if data.len() < SMALL {
        return Ok(data.into());
    }
    if data.len() > 8 * SAMPLE && gets_smaller(&data[..SAMPLE])?.is_none() && gets_smaller(&data[data.len() / 2..][..SAMPLE])?.is_none() {
        return Ok(data.into());
    }
    Ok(gets_smaller(data)?.unwrap_or_else(|| data.into()))
}

/// Begins what is stored for a content that the Git repository of the project's past has. Nothing
/// that is compressed begins like this, and nothing that isn't has another length than it says.
const IN_GIT: &[u8] = b"git:";

impl View<'_> {
    /// A file of a snapshot as text, if it is there.
    pub fn text(&self, tree: Hash, path: &str) -> Option<String> {
        Some(String::from_utf8_lossy(&shown(self, find(self, tree, path).ok()??).ok()?).into_owned())
    }

    /// The files right in a directory of a snapshot, such as "" or "src/". None if it isn't there.
    pub fn names(&self, tree: Hash, dir: &str) -> Vec<String> {
        let tree = self.dir(tree, dir).and_then(|hash| self.tree(hash).ok());
        tree.iter().flat_map(|tree| tree.entries()).filter(|e| matches!(e.node, Node::File(_))).map(|e| e.name.to_string()).collect()
    }

    fn dir(&self, tree: Hash, dir: &str) -> Option<Hash> {
        dir.split_terminator('/').try_fold(tree, |at, name| match self.tree(at).ok()?.get(name)? {
            Node::Dir(hash) => Some(hash),
            Node::File(_) => None,
        })
    }

    pub fn has_dir(&self, tree: Hash, dir: &str) -> bool {
        self.dir(tree, dir).is_some()
    }

    pub fn has(&self, hash: Hash, is_tree: bool) -> Result<bool> {
        if is_tree && hash == *EMPTY_TREE {
            return Ok(true);
        }
        Ok(self.value::<i64>("SELECT 1 FROM objects WHERE hash = ?1 AND is_tree = ?2", (hash, is_tree))?.is_some())
    }

    fn object(&self, hash: Hash, is_tree: bool) -> Result<Option<Vec<u8>>> {
        let row: Option<(i64, Vec<u8>)> = self.row("SELECT size, data FROM objects WHERE hash = ?1 AND is_tree = ?2", (hash, is_tree))?;
        if let Some((size, data)) = &row
            && let Some(word) = data.strip_prefix(GONE).filter(|_| data.len() as i64 != *size)
        {
            return Ok(Some(word.into()));
        }
        let row = row.map(|(size, data)| match data.strip_prefix(IN_GIT).filter(|_| data.len() as i64 != size) {
            Some(name) => Ok((size, self.project.past.content(&String::from_utf8_lossy(name))?)),
            None => Ok::<_, Error>((size, data)),
        });
        row.transpose()?.map(|(size, data)| unpacked(hash, is_tree, size, data)).transpose()
    }

    /// Reads an object to see whether that still works. Git looks after its own.
    pub fn check(&self, id: i64) -> Result<()> {
        let row: Option<(Hash, bool, i64, Vec<u8>)> = self.row("SELECT hash, is_tree, size, data FROM objects WHERE id = ?1", (id,))?;
        let row = row.filter(|(.., size, data)| data.len() as i64 == *size || ![IN_GIT, GONE].iter().any(|begins| data.starts_with(begins)));
        row.map(|(hash, is_tree, size, data)| unpacked(hash, is_tree, size, data)).transpose().map(drop)
    }

    /// A directory, straight from the disk, or nothing if there is none with this hash.
    pub fn stored_tree(&self, hash: Hash) -> Result<Option<Tree>> {
        self.object(hash, true)?.map(|data| Tree::decode(&data)).transpose()
    }

    /// How often objects have been deleted.
    pub fn sweeps(&self) -> Result<i64> {
        Ok(self.value("SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'sweeps'", ())?.unwrap_or(0))
    }
}

fn unpacked(hash: Hash, is_tree: bool, size: i64, data: Vec<u8>) -> Result<Vec<u8>> {
    let size = usize::try_from(size)?;
    // What didn't get smaller was stored as it is.
    let data = if data.len() == size { Ok(data) } else { zstd::bulk::decompress(&data, size) };
    let is_right = |data: &Vec<u8>| hash == if is_tree { Hash::of_parts(&[b"tree\0", data]) } else { Hash::of(data) };
    data.ok().filter(is_right).ok_or_else(|| err!("damaged", "The stored object {} is damaged.", hash.short()).status(500).next("The disk may be failing. knujia restore <project> brings back the last good copy."))
}

impl Source for View<'_> {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        if hash == *EMPTY_TREE {
            return Ok(Arc::default());
        }
        if let Some(tree) = self.project.cache.get(hash) {
            return Ok(tree);
        }
        let data = self.object(hash, true)?.ok_or_else(|| missing("Directory", hash))?;
        let tree = Arc::new(Tree::decode(&data)?);
        self.project.cache.put(hash, tree.clone());
        Ok(tree)
    }

    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        Ok(self.object(hash, false)?.ok_or_else(|| missing("File content", hash))?.into())
    }

    fn size(&self, hash: Hash) -> Result<u64> {
        let size: Option<i64> = self.value("SELECT size FROM objects WHERE hash = ?1 AND is_tree = 0", (hash,))?;
        Ok(size.ok_or_else(|| missing("File content", hash))? as u64)
    }
}

impl View<'_> {
    /// How large the file is, with what isn't committed yet.
    pub fn bytes(&self) -> Result<u64> {
        let bytes: Option<i64> = self.value("SELECT page_count * page_size FROM pragma_page_count, pragma_page_size", ())?;
        Ok(bytes.unwrap_or(0) as u64)
    }

    pub fn pack(&self, new: NewObjects) -> Result<Packed> {
        let mut packed = Packed { sweeps: self.sweeps()?, ..Packed::default() };
        let mut todo: Vec<(Hash, bool, Arc<[u8]>)> = vec![];
        for (hash, data) in new.blobs {
            if self.has(hash, false)? { packed.known.push((hash, false)) } else { todo.push((hash, false, data)) }
        }
        for (hash, tree) in new.trees {
            if self.has(hash, true)? { packed.known.push((hash, true)) } else { todo.push((hash, true, tree.encode().into())) }
        }
        let pack = |(hash, is_tree, data): (Hash, bool, Arc<[u8]>)| Ok((hash, is_tree, data.len(), compress(&data)?));
        // Handing out the work costs more than a few small files.
        packed.new = if todo.len() < 32 && todo.iter().map(|(.., data)| data.len()).sum::<usize>() < 1 << 20 { todo.into_iter().map(pack).collect::<Result<_>>()? } else { todo.into_par_iter().map(pack).collect::<Result<_>>()? };
        for (hash, (size, name)) in new.in_git {
            if self.has(hash, false)? { packed.known.push((hash, false)) } else { packed.new.push((hash, false, size, [IN_GIT, name.as_bytes()].concat())) }
        }
        Ok(packed)
    }
}

impl Tx<'_> {
    /// Stores what isn't there yet. `false` if something was deleted since it was packed: pack again.
    pub fn put(&self, packed: &Packed) -> Result<bool> {
        // It may have been below something that was there, so looking at `known` isn't enough.
        if packed.sweeps != self.sweeps()? {
            return Ok(false);
        }
        self.project.care.uses(packed.known.iter().map(|(hash, _)| *hash).chain(packed.new.iter().map(|(hash, ..)| *hash)));
        for (hash, is_tree, size, data) in &packed.new {
            self.run("INSERT OR IGNORE INTO objects (hash, is_tree, size, data) VALUES (?1, ?2, ?3, ?4)", (hash, is_tree, *size as i64, data))?;
        }
        for (hash, is_tree) in &packed.known {
            if !self.has(*hash, *is_tree)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Remembers that objects were deleted.
    pub fn swept(&self) -> Result<()> {
        self.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('sweeps', ?1)", ((self.sweeps()? + 1).to_string(),))?;
        Ok(())
    }
}
