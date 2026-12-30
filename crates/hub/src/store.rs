//! Contents of files, and directories: compressed, each only once, and checked when they are read.

use crate::project::{Tx, View};
use knujia_core::objects::{EMPTY_TREE, NewObjects, Source, Tree, missing};
use knujia_core::{Hash, Result, err};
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
}

impl Packed {
    pub fn is_empty(&self) -> bool {
        self.new.is_empty() && self.known.is_empty()
    }
}

/// Small things and those that hardly get smaller stay as they are.
fn compress(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 100 {
        return Ok(data.into());
    }
    let small = zstd::bulk::compress(data, 3)?;
    Ok(if small.len() < data.len() / 10 * 9 { small } else { data.into() })
}

impl View<'_> {
    pub fn has(&self, hash: Hash, is_tree: bool) -> Result<bool> {
        if is_tree && hash == *EMPTY_TREE {
            return Ok(true);
        }
        Ok(self.value::<i64>("SELECT 1 FROM objects WHERE hash = ?1 AND is_tree = ?2", (hash, is_tree))?.is_some())
    }

    fn object(&self, hash: Hash, is_tree: bool) -> Result<Option<Vec<u8>>> {
        let Some(size) = self.value::<i64>("SELECT size FROM objects WHERE hash = ?1 AND is_tree = ?2", (hash, is_tree))? else {
            return Ok(None);
        };
        let size = usize::try_from(size)?;
        let data: Vec<u8> = self.value("SELECT data FROM objects WHERE hash = ?1 AND is_tree = ?2", (hash, is_tree))?.unwrap_or_default();
        // What didn't get smaller was stored as it is.
        let data = if data.len() == size { data } else { zstd::bulk::decompress(&data, size)? };
        let actual = if is_tree { Hash::of_parts(&[b"tree\0", &data]) } else { Hash::of(&data) };
        if actual != hash {
            return Err(err!("damaged", "The stored object {} is damaged.", hash.short()).status(500).next("The disk may be failing. Restore the newest backup."));
        }
        Ok(Some(data))
    }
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
    pub fn pack(&self, new: NewObjects) -> Result<Packed> {
        let mut packed = Packed::default();
        let mut todo: Vec<(Hash, bool, Arc<[u8]>)> = vec![];
        for (hash, data) in new.blobs {
            if self.has(hash, false)? { packed.known.push((hash, false)) } else { todo.push((hash, false, data)) }
        }
        for (hash, tree) in new.trees {
            if self.has(hash, true)? { packed.known.push((hash, true)) } else { todo.push((hash, true, tree.encode().into())) }
        }
        let pack = |(hash, is_tree, data): (Hash, bool, Arc<[u8]>)| Ok((hash, is_tree, data.len(), compress(&data)?));
        // Handing out the work costs more than a few small files.
        packed.new = if todo.len() < 32 { todo.into_iter().map(pack).collect::<Result<_>>()? } else { todo.into_par_iter().map(pack).collect::<Result<_>>()? };
        Ok(packed)
    }
}

impl Tx<'_> {
    /// Stores what isn't there yet. `false` if something that was there is gone by now: pack again.
    pub fn put(&self, packed: &Packed) -> Result<bool> {
        for (hash, is_tree) in &packed.known {
            if !self.has(*hash, *is_tree)? {
                return Ok(false);
            }
        }
        for (hash, is_tree, size, data) in &packed.new {
            self.run("INSERT OR IGNORE INTO objects (hash, is_tree, size, data) VALUES (?1, ?2, ?3, ?4)", (hash, is_tree, *size as i64, data))?;
        }
        Ok(true)
    }
}
