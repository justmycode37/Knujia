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
use zstd::bulk::{Compressor, Decompressor};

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

/// Fast zstd level for stored objects.
const LEVEL: i32 = 1;
/// Cap on idle zstd contexts kept in each pool across worker threads.
const POOL_MAX: usize = 16;
/// Don't keep a context that grew for a multi-megabyte object parked in the pool.
const POOL_BODY_MAX: usize = 1 << 20;
/// Size of each compressibility probe taken from large files.
const SAMPLE: usize = 64 << 10;

static COMPRESSORS: Mutex<Vec<Compressor<'static>>> = Mutex::new(Vec::new());
static DECOMPRESSORS: Mutex<Vec<Decompressor<'static>>> = Mutex::new(Vec::new());

/// Borrows at most one pooled compressor and reuses one probe scratch buffer across calls.
struct CompressWorker {
    compressor: Option<Compressor<'static>>,
    probe: Vec<u8>,
    reusable: bool,
}

impl CompressWorker {
    fn new() -> Self {
        Self { compressor: None, probe: Vec::new(), reusable: true }
    }

    fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        if data.len() < SMALL {
            return Ok(data.into());
        }
        let compressor = match &mut self.compressor {
            Some(c) => c,
            None => {
                let c = match COMPRESSORS.lock().pop() {
                    Some(c) => c,
                    None => Compressor::new(LEVEL)?,
                };
                self.compressor.insert(c)
            }
        };
        let prev = self.reusable;
        self.reusable = false;
        let out = compress_with(compressor, &mut self.probe, data)?;
        self.reusable = prev && data.len() <= POOL_BODY_MAX;
        Ok(out)
    }
}

impl Drop for CompressWorker {
    fn drop(&mut self) {
        if self.reusable
            && let Some(compressor) = self.compressor.take()
        {
            let mut pool = COMPRESSORS.lock();
            if pool.len() < POOL_MAX {
                pool.push(compressor);
            }
        }
    }
}

/// Small things and those that hardly get smaller stay as they are. Of a film, two samples say so.
fn compress_with(compressor: &mut Compressor<'static>, probe: &mut Vec<u8>, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < SMALL {
        return Ok(data.into());
    }
    let probe_smaller = |compressor: &mut Compressor<'static>, probe: &mut Vec<u8>, sample: &[u8]| -> std::io::Result<bool> {
        probe.clear();
        probe.reserve(zstd::compress_bound(sample.len()));
        let len = compressor.compress_to_buffer(sample, probe)?;
        Ok(len < sample.len() / 10 * 9)
    };
    if data.len() > 8 * SAMPLE
        && !probe_smaller(compressor, probe, &data[..SAMPLE])?
        && !probe_smaller(compressor, probe, &data[data.len() / 2..][..SAMPLE])?
    {
        return Ok(data.into());
    }
    let small = compressor.compress(data)?;
    Ok(if small.len() < data.len() / 10 * 9 { small } else { data.into() })
}

#[cfg(test)]
fn compress(data: &[u8]) -> Result<Vec<u8>> {
    CompressWorker::new().compress(data)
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

fn decompress_pooled(data: &[u8], size: usize) -> std::io::Result<Vec<u8>> {
    let mut decompressor = match DECOMPRESSORS.lock().pop() {
        Some(d) => d,
        None => Decompressor::new()?,
    };
    let unpacked = decompressor.decompress(data, size);
    if unpacked.is_ok() && size <= POOL_BODY_MAX {
        let mut pool = DECOMPRESSORS.lock();
        if pool.len() < POOL_MAX {
            pool.push(decompressor);
        }
    }
    unpacked
}

fn unpacked(hash: Hash, is_tree: bool, size: i64, data: Vec<u8>) -> Result<Vec<u8>> {
    let size = usize::try_from(size)?;
    // What didn't get smaller was stored as it is.
    let data = if data.len() == size { Ok(data) } else { decompress_pooled(&data, size) };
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
        let pack_one = |worker: &mut CompressWorker, (hash, is_tree, data): (Hash, bool, Arc<[u8]>)| Ok((hash, is_tree, data.len(), worker.compress(&data)?));
        // Handing out the work costs more than a few small files.
        packed.new = if todo.len() < 32 && todo.iter().map(|(.., data)| data.len()).sum::<usize>() < 1 << 20 {
            let mut worker = CompressWorker::new();
            todo.into_iter().map(|item| pack_one(&mut worker, item)).collect::<Result<_>>()?
        } else {
            todo.into_par_iter().map_init(CompressWorker::new, pack_one).collect::<Result<_>>()?
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use knujia_core::objects::{Entry, FileRef, Kind};
    use std::hint::black_box;
    use std::time::Instant;

    const PROBE_SAMPLE: usize = 64 << 10;

    fn open_project() -> (tempfile::TempDir, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        (dir, project)
    }

    /// Deterministic splitmix64 byte stream with full entropy (incompressible by zstd).
    fn pseudorandom_bytes(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            let bytes = z.to_le_bytes();
            let take = (len - out.len()).min(8);
            out.extend_from_slice(&bytes[..take]);
        }
        out
    }

    /// Generates realistic Rust source code of roughly `target_len` bytes, unique per `index`.
    fn realistic_rust_source(index: usize, target_len: usize) -> Vec<u8> {
        let mut out = String::with_capacity(target_len + 256);
        let mut block = 0usize;
        while out.len() < target_len {
            out.push_str(&format!(
                "/// Handles item {index}_{block} in the snapshot store.\n\
                 pub fn process_entry_{index}_{block}(input: &[u8], limit: usize) -> Result<usize, &'static str> {{\n\
                     if input.is_empty() || input.len() > limit {{\n\
                         return Err(\"invalid entry length for item {index}_{block}\");\n\
                     }}\n\
                     let mut acc = {seed}usize;\n\
                     for (pos, &byte) in input.iter().enumerate() {{\n\
                         acc = acc.wrapping_mul(31).wrapping_add(byte as usize ^ pos);\n\
                     }}\n\
                     Ok(acc & 0xffff)\n\
                 }}\n\n",
                seed = index.wrapping_mul(131).wrapping_add(block * 17 + 1),
            ));
            block += 1;
        }
        out.truncate(target_len);
        out.into_bytes()
    }

    /// Reference implementation matching the original unpooled `compress` logic byte-for-byte.
    fn reference_compress(data: &[u8]) -> Vec<u8> {
        let gets_smaller = |chunk: &[u8]| Some(zstd::bulk::compress(chunk, 1).unwrap()).filter(|small| small.len() < chunk.len() / 10 * 9);
        if data.len() < SMALL {
            return data.into();
        }
        if data.len() > 8 * PROBE_SAMPLE && gets_smaller(&data[..PROBE_SAMPLE]).is_none() && gets_smaller(&data[data.len() / 2..][..PROBE_SAMPLE]).is_none() {
            return data.into();
        }
        gets_smaller(data).unwrap_or_else(|| data.into())
    }

    fn median_us_with_setup<T>(mut setup: impl FnMut() -> T, mut run: impl FnMut(T)) -> f64 {
        // Warmup run outside measurement.
        let warm = setup();
        run(warm);

        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let input = setup();
            let start = Instant::now();
            run(input);
            samples.push(start.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(f64::total_cmp);
        samples[2]
    }

    #[test]
    fn compress_and_unpacked_roundtrip_across_sizes_and_compressibility() {
        let half_compressible_mid = {
            let mut v = pseudorandom_bytes(8 * PROBE_SAMPLE + 4096, 0x101);
            let mid = v.len() / 2;
            v[mid..mid + PROBE_SAMPLE].fill(b'a');
            v
        };
        let half_compressible_start = {
            let mut v = pseudorandom_bytes(8 * PROBE_SAMPLE + 4096, 0x202);
            v[..PROBE_SAMPLE].fill(b'b');
            v
        };
        let only_tail_compressible = {
            let mut v = pseudorandom_bytes(8 * PROBE_SAMPLE + 16_384, 0x303);
            let start = v.len() - 8_192;
            v[start..].fill(b'c');
            v
        };

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("1_byte", vec![42]),
            ("below_small_99", vec![b'x'; SMALL - 1]),
            ("at_small_100_compressible", vec![b'x'; SMALL]),
            ("at_small_100_incompressible", pseudorandom_bytes(SMALL, 1)),
            ("compressible_200", realistic_rust_source(1, 200)),
            ("compressible_4kb", realistic_rust_source(2, 4096)),
            ("compressible_exact_8_sample", realistic_rust_source(3, 8 * PROBE_SAMPLE)),
            ("compressible_over_8_sample", realistic_rust_source(4, 8 * PROBE_SAMPLE + 1)),
            ("compressible_2mb", realistic_rust_source(5, 2 << 20)),
            ("incompressible_exact_8_sample", pseudorandom_bytes(8 * PROBE_SAMPLE, 10)),
            ("incompressible_over_8_sample_plus_1", pseudorandom_bytes(8 * PROBE_SAMPLE + 1, 11)),
            ("incompressible_520kb", pseudorandom_bytes(520 << 10, 12)),
            ("incompressible_2mb", pseudorandom_bytes(2 << 20, 13)),
            ("probe_start_random_mid_compressible", half_compressible_mid),
            ("probe_start_compressible_mid_random", half_compressible_start),
            ("probe_both_random_tail_compressible", only_tail_compressible),
        ];

        for (label, data) in cases {
            let expected = reference_compress(&data);
            let actual = compress(&data).unwrap();
            assert_eq!(actual, expected, "compress mismatch for {label}");

            if data.len() < SMALL {
                assert_eq!(actual.len(), data.len(), "{label} should stay uncompressed");
            }
            if actual.len() != data.len() {
                assert!(actual.len() < data.len() / 10 * 9, "{label} compressed must beat 90% threshold");
                assert!(!actual.starts_with(IN_GIT), "{label} compressed must never start with IN_GIT");
                assert!(!actual.starts_with(GONE), "{label} compressed must never start with GONE");
            }

            let blob_hash = Hash::of(&data);
            let decoded_blob = unpacked(blob_hash, false, data.len() as i64, actual.clone()).unwrap();
            assert_eq!(decoded_blob, data, "blob roundtrip mismatch for {label}");

            let tree_hash = Hash::of_parts(&[b"tree\0", &data]);
            let decoded_tree = unpacked(tree_hash, true, data.len() as i64, actual).unwrap();
            assert_eq!(decoded_tree, data, "tree roundtrip mismatch for {label}");
        }
    }

    #[test]
    fn uncompressed_blobs_with_sentinel_prefixes_keep_their_content() {
        let (_dir, project) = open_project();
        let git_prefixed = b"git:not-a-git-pointer-really-short".to_vec();
        let mut gone_prefixed = GONE.to_vec();
        gone_prefixed.extend_from_slice(b"short literal payload");
        assert!(git_prefixed.len() < SMALL && gone_prefixed.len() < SMALL);

        let h_git = Hash::of(&git_prefixed);
        let h_gone = Hash::of(&gone_prefixed);
        let mut new = NewObjects::default();
        new.blobs.insert(h_git, git_prefixed.clone().into());
        new.blobs.insert(h_gone, gone_prefixed.clone().into());

        let packed = project.read(|v| v.pack(new)).unwrap();
        assert!(project.write(|tx| tx.put(&packed)).unwrap());

        project
            .read(|v| {
                assert_eq!(&*v.blob(h_git)?, git_prefixed.as_slice());
                assert_eq!(&*v.blob(h_gone)?, gone_prefixed.as_slice());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn corrupt_truncated_and_oversized_frames_fail_cleanly_and_do_not_poison_later_reads() {
        let valid_small = realistic_rust_source(77, 4096);
        let valid_small_hash = Hash::of(&valid_small);
        let valid_small_packed = compress(&valid_small).unwrap();
        assert!(valid_small_packed.len() < valid_small.len());

        let valid_large = realistic_rust_source(88, 2 << 20);
        let valid_large_hash = Hash::of(&valid_large);
        let valid_large_packed = compress(&valid_large).unwrap();
        assert!(valid_large_packed.len() < valid_large.len());

        // Repeat beyond any pool capacity to ensure error paths never poison pooled contexts.
        for round in 0..32 {
            // 1. Garbage bytes claiming a different uncompressed size.
            let garbage = pseudorandom_bytes(128, 0xbad0 + round);
            let err = unpacked(valid_small_hash, false, valid_small.len() as i64, garbage).unwrap_err();
            assert_eq!(err.code, "damaged");
            assert_eq!(err.status, 500);

            // 2. Truncated frame (cut by 1 byte and cut in half).
            let cut_one = valid_small_packed[..valid_small_packed.len() - 1].to_vec();
            assert_eq!(unpacked(valid_small_hash, false, valid_small.len() as i64, cut_one).unwrap_err().code, "damaged");
            let cut_half = valid_small_packed[..valid_small_packed.len() / 2].to_vec();
            assert_eq!(unpacked(valid_small_hash, false, valid_small.len() as i64, cut_half).unwrap_err().code, "damaged");

            // 3. Bit-flipped compressed payload.
            let mut flipped = valid_small_packed.clone();
            let idx = flipped.len() / 2;
            flipped[idx] ^= 0xff;
            assert_eq!(unpacked(valid_small_hash, false, valid_small.len() as i64, flipped).unwrap_err().code, "damaged");

            // 4. Oversized frame: frame decompresses to 4096 bytes, metadata claims smaller size.
            let smaller_claim = valid_small_packed.len().saturating_sub(10).max(16) as i64;
            assert_ne!(smaller_claim as usize, valid_small_packed.len());
            assert_eq!(unpacked(valid_small_hash, false, smaller_claim, valid_small_packed.clone()).unwrap_err().code, "damaged");

            // 5. Wrong SHA-256 hash on valid compressed and uncompressed inputs.
            let wrong_hash = Hash::of(b"something else");
            assert_eq!(unpacked(wrong_hash, false, valid_small.len() as i64, valid_small_packed.clone()).unwrap_err().code, "damaged");
            assert_eq!(unpacked(wrong_hash, false, valid_small.len() as i64, valid_small.clone()).unwrap_err().code, "damaged");

            // 6. Negative size must error cleanly without panicking.
            assert!(unpacked(valid_small_hash, false, -1, valid_small_packed.clone()).is_err());

            // 7. Subsequent valid reads immediately succeed byte-for-byte.
            let restored = unpacked(valid_small_hash, false, valid_small.len() as i64, valid_small_packed.clone()).unwrap();
            assert_eq!(restored, valid_small);
        }

        // Large (> 1 MiB) decompression also succeeds cleanly after error storm and leaves pool healthy.
        assert_eq!(unpacked(valid_large_hash, false, valid_large.len() as i64, valid_large_packed).unwrap(), valid_large);
        assert_eq!(unpacked(valid_small_hash, false, valid_small.len() as i64, valid_small_packed).unwrap(), valid_small);
    }

    #[test]
    fn pack_and_view_roundtrip_for_sequential_and_parallel_batches() {
        let (_dir, project) = open_project();

        // Sequential batch (< 32 items and < 1 MiB total).
        let mut seq_blobs = Vec::new();
        let mut seq_new = NewObjects::default();
        for i in 0..8 {
            let data = match i {
                0 => Vec::new(),
                1 => b"tiny".to_vec(),
                2 => pseudorandom_bytes(256, 400 + i as u64),
                _ => realistic_rust_source(i, 4096),
            };
            let hash = Hash::of(&data);
            seq_new.blobs.insert(hash, Arc::from(data.as_slice()));
            seq_blobs.push((hash, data));
        }
        let seq_tree = Tree::new(
            seq_blobs
                .iter()
                .enumerate()
                .map(|(i, (hash, _))| Entry { name: format!("f{i}.rs").into(), node: Node::File(FileRef { kind: Kind::File, hash: *hash }) })
                .collect(),
        );
        let seq_tree_hash = seq_tree.hash();
        seq_new.trees.insert(seq_tree_hash, Arc::new(seq_tree.clone()));

        let packed_seq = project.read(|v| v.pack(seq_new)).unwrap();
        assert_eq!(packed_seq.new.len(), seq_blobs.len() + 1);
        assert!(packed_seq.known.is_empty());
        assert!(project.write(|tx| tx.put(&packed_seq)).unwrap());

        // Parallel batch (>= 32 items, mixing small, 4 KB, > 8*SAMPLE incompressible, and > 1 MiB compressible).
        let mut par_blobs = Vec::new();
        let mut par_new = NewObjects::default();
        for i in 0..40 {
            let data = match i {
                0 => vec![b'z'; 50],
                1 => pseudorandom_bytes(8 * PROBE_SAMPLE + 2048, 9001),
                2 => realistic_rust_source(9002, (1 << 20) + 65_536),
                _ => realistic_rust_source(100 + i, 4096),
            };
            let hash = Hash::of(&data);
            par_new.blobs.insert(hash, Arc::from(data.as_slice()));
            par_blobs.push((hash, data));
        }
        // Re-include one already-stored blob to verify `known` tracking.
        par_new.blobs.insert(seq_blobs[0].0, Arc::from(seq_blobs[0].1.as_slice()));

        let packed_par = project.read(|v| v.pack(par_new)).unwrap();
        assert_eq!(packed_par.new.len(), par_blobs.len());
        assert_eq!(packed_par.known, vec![(seq_blobs[0].0, false)]);
        assert!(project.write(|tx| tx.put(&packed_par)).unwrap());

        // Clear tree cache and verify every blob, tree, and `View::check`.
        project.cache.clear();
        project
            .read(|v| {
                for (hash, expected) in seq_blobs.iter().chain(&par_blobs) {
                    assert_eq!(&*v.blob(*hash)?, expected.as_slice());
                    assert_eq!(v.size(*hash)?, expected.len() as u64);
                }
                assert_eq!(v.stored_tree(seq_tree_hash)?, Some(seq_tree.clone()));
                assert_eq!(*v.tree(seq_tree_hash)?, seq_tree);
                let max_id: i64 = v.value("SELECT max(id) FROM objects", ())?.unwrap_or(0);
                for id in 1..=max_id {
                    v.check(id)?;
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn random_inputs_roundtrip_without_losing_data() {
        const SEED: u64 = 0x5eed_c0de_2027_0102;
        let (_dir, project) = open_project();
        let mut state = SEED;
        let mut next_u64 = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };

        let mut expected = Vec::new();
        let mut new = NewObjects::default();
        for i in 0..48 {
            let kind = next_u64() % 4;
            let len = match kind {
                0 => (next_u64() % 256) as usize,
                1 => (next_u64() % 16_384) as usize,
                2 => 8 * PROBE_SAMPLE + (next_u64() % 8_192) as usize,
                _ => 4096 + (next_u64() % 4096) as usize,
            };
            let data = if next_u64().is_multiple_of(2) {
                realistic_rust_source(i, len)
            } else {
                pseudorandom_bytes(len, next_u64())
            };
            assert_eq!(compress(&data).unwrap(), reference_compress(&data), "seed={SEED} case={i} len={len}");
            let hash = Hash::of(&data);
            if new.blobs.insert(hash, Arc::from(data.as_slice())).is_none() {
                expected.push((hash, data));
            }
        }

        let packed = project.read(|v| v.pack(new)).unwrap();
        assert!(project.write(|tx| tx.put(&packed)).unwrap(), "seed={SEED}");
        project
            .read(|v| {
                for (hash, want) in &expected {
                    let got = v.blob(*hash)?;
                    assert_eq!(&*got, want.as_slice(), "seed={SEED} hash={}", hash.short());
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn concurrent_compress_unpacked_and_pack_never_deadlock_or_corrupt() {
        let (_dir, project) = open_project();
        let samples: Arc<Vec<(Hash, Vec<u8>, Vec<u8>)>> = Arc::new(
            (0..24)
                .map(|i| {
                    let data = match i % 4 {
                        0 => vec![b'k'; 64],
                        1 => realistic_rust_source(500 + i, 4096),
                        2 => pseudorandom_bytes(8 * PROBE_SAMPLE + 512, 700 + i as u64),
                        _ => realistic_rust_source(900 + i, (1 << 20) + 1024),
                    };
                    let hash = Hash::of(&data);
                    let ref_packed = reference_compress(&data);
                    (hash, data, ref_packed)
                })
                .collect(),
        );

        std::thread::scope(|scope| {
            for tid in 0..8usize {
                let project = project.clone();
                let samples = samples.clone();
                scope.spawn(move || {
                    for iter in 0..6 {
                        let (hash, raw, ref_packed) = &samples[(tid * 3 + iter) % samples.len()];
                        let packed = compress(raw).unwrap();
                        assert_eq!(&packed, ref_packed);
                        let back = unpacked(*hash, false, raw.len() as i64, packed).unwrap();
                        assert_eq!(&back, raw);

                        // Interleave corrupt frames concurrently to verify clean isolation.
                        let bad = unpacked(*hash, false, (raw.len() + 37) as i64, b"not-zstd".to_vec());
                        assert!(bad.is_err());
                    }

                    // Exercise concurrent View::pack (both sequential and parallel batches).
                    let mut seq = NewObjects::default();
                    for j in 0..4 {
                        let raw = realistic_rust_source(tid * 100 + j, 4096);
                        seq.blobs.insert(Hash::of(&raw), raw.into());
                    }
                    let seq_packed = project.read(|v| v.pack(seq)).unwrap();
                    assert_eq!(seq_packed.new.len(), 4);

                    if tid < 2 {
                        let mut par = NewObjects::default();
                        for j in 0..36 {
                            let raw = realistic_rust_source(tid * 1000 + j, 4096);
                            par.blobs.insert(Hash::of(&raw), raw.into());
                        }
                        let par_packed = project.read(|v| v.pack(par)).unwrap();
                        assert_eq!(par_packed.new.len(), 36);
                    }
                });
            }
        });
    }

    #[test]
    fn worker_reuses_probe_buffer_and_drops_oversized_contexts() {
        let mut worker = CompressWorker::new();
        // Below SMALL: never touches compressor or probe buffer.
        assert_eq!(worker.compress(b"tiny").unwrap(), b"tiny");
        assert!(worker.compressor.is_none());
        assert_eq!(worker.probe.capacity(), 0);
        assert!(worker.reusable);

        // Normal 4 KB blob: acquires compressor, still never allocates probe buffer.
        let src = realistic_rust_source(1234, 4096);
        let packed = worker.compress(&src).unwrap();
        assert_eq!(packed, reference_compress(&src));
        assert!(worker.compressor.is_some());
        assert_eq!(worker.probe.capacity(), 0);
        assert!(worker.reusable);

        // > 8 * SAMPLE incompressible blob (<= POOL_BODY_MAX): allocates probe once and reuses it.
        let incomp = pseudorandom_bytes(8 * SAMPLE + 1024, 0x7777);
        assert_eq!(worker.compress(&incomp).unwrap(), incomp);
        let cap_after_first = worker.probe.capacity();
        assert!(cap_after_first >= zstd::compress_bound(SAMPLE));
        assert!(worker.reusable);

        // Second probe reuses the exact same allocation without growing.
        let incomp2 = pseudorandom_bytes(8 * SAMPLE + 2048, 0x8888);
        assert_eq!(worker.compress(&incomp2).unwrap(), incomp2);
        assert_eq!(worker.probe.capacity(), cap_after_first);
        assert!(worker.reusable);

        // > POOL_BODY_MAX (1 MiB) marks the worker non-reusable so its expanded CCtx is dropped.
        let large = realistic_rust_source(5678, POOL_BODY_MAX + 4096);
        let packed_large = worker.compress(&large).unwrap();
        assert_eq!(packed_large, reference_compress(&large));
        assert!(!worker.reusable);

        // Subsequent small object on the same worker must not re-enable pooling.
        assert_eq!(worker.compress(&src).unwrap(), packed);
        assert!(!worker.reusable);
        drop(worker);

        // Pools never exceed POOL_MAX even if more than POOL_MAX workers drop simultaneously.
        let workers: Vec<CompressWorker> = (0..POOL_MAX * 2)
            .map(|_| {
                let mut w = CompressWorker::new();
                w.compress(&src).unwrap();
                w
            })
            .collect();
        drop(workers);
        assert!(COMPRESSORS.lock().len() <= POOL_MAX);
        assert!(DECOMPRESSORS.lock().len() <= POOL_MAX);
    }

    /// Reproducible `--release` benchmark for hub store zstd hot paths (median of 5 runs):
    /// `cargo test -p knujia-hub --release --lib store::tests::bench_store_zstd_hot_paths -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_store_zstd_hot_paths() {
        // 1. 5,000 realistic 4 KB Rust source blobs through `compress`.
        let blobs_4kb: Vec<Vec<u8>> = (0..5_000).map(|i| realistic_rust_source(i, 4096)).collect();
        let compress_5000_us = median_us_with_setup(
            || (),
            |()| {
                let mut total = 0usize;
                for blob in &blobs_4kb {
                    total += compress(blob).unwrap().len();
                }
                black_box(total);
            },
        );

        // 2. 5,000 compressed 4 KB blobs through `unpacked` (clone setup outside timer).
        let compressed_4kb: Vec<(Hash, i64, Vec<u8>)> = blobs_4kb
            .iter()
            .map(|blob| {
                let packed = compress(blob).unwrap();
                assert!(packed.len() < blob.len(), "4 KB source blob should compress");
                (Hash::of(blob), blob.len() as i64, packed)
            })
            .collect();
        let unpacked_5000_us = median_us_with_setup(
            || compressed_4kb.clone(),
            |batch| {
                let mut total = 0usize;
                for (hash, size, packed) in batch {
                    total += unpacked(hash, false, size, packed).unwrap().len();
                }
                black_box(total);
            },
        );

        // 3. `View::pack` on 2,000 new 4 KB blobs (parallel Rayon branch).
        let (_pack_dir, pack_project) = open_project();
        let pack_entries: Vec<(Hash, Arc<[u8]>)> = blobs_4kb
            .iter()
            .take(2_000)
            .map(|blob| (Hash::of(blob), Arc::from(blob.as_slice())))
            .collect();
        let pack_2000_us = median_us_with_setup(
            || {
                let mut new = NewObjects::default();
                for (hash, data) in &pack_entries {
                    new.blobs.insert(*hash, data.clone());
                }
                new
            },
            |new| {
                let packed = pack_project.read(|v| v.pack(new)).unwrap();
                assert_eq!(packed.new.len(), 2_000);
                black_box(packed.new.len());
            },
        );

        // 4. 50 x >512 KB incompressible blobs exercising the 64 KB probe fast-reject.
        let incompressible_512kb: Vec<Vec<u8>> = (0..50)
            .map(|i| pseudorandom_bytes(8 * PROBE_SAMPLE + 1024, 0x5120_0000 + i as u64))
            .collect();
        let compress_50_incomp_us = median_us_with_setup(
            || (),
            |()| {
                let mut total = 0usize;
                for blob in &incompressible_512kb {
                    let out = compress(blob).unwrap();
                    assert_eq!(out.len(), blob.len());
                    total += out.len();
                }
                black_box(total);
            },
        );

        // 5. End-to-end `View::blob` on 2,000 stored 4 KB blobs with cold cache.
        let (_blob_dir, blob_project) = open_project();
        let mut seed_new = NewObjects::default();
        let mut blob_hashes = Vec::with_capacity(2_000);
        for (hash, data) in &pack_entries {
            seed_new.blobs.insert(*hash, data.clone());
            blob_hashes.push(*hash);
        }
        let seeded = blob_project.read(|v| v.pack(seed_new)).unwrap();
        assert!(blob_project.write(|tx| tx.put(&seeded)).unwrap());
        let view_blob_2000_us = median_us_with_setup(
            || blob_project.cache.clear(),
            |()| {
                let total = blob_project
                    .read(|v| {
                        let mut sum = 0usize;
                        for &hash in &blob_hashes {
                            sum += v.blob(hash)?.len();
                        }
                        Ok(sum)
                    })
                    .unwrap();
                black_box(total);
            },
        );

        eprintln!("BENCH store zstd hot paths (median of 5 runs):");
        eprintln!("  compress_5000_x_4kb_source:         {:10.2} ms ({:7.2} us/op)", compress_5000_us / 1e3, compress_5000_us / 5_000.0);
        eprintln!("  unpacked_5000_x_4kb_source:         {:10.2} ms ({:7.2} us/op)", unpacked_5000_us / 1e3, unpacked_5000_us / 5_000.0);
        eprintln!("  pack_2000_x_4kb_parallel:           {:10.2} ms ({:7.2} us/op)", pack_2000_us / 1e3, pack_2000_us / 2_000.0);
        eprintln!("  compress_50_x_512kb_incompressible: {:10.2} ms ({:7.2} us/op)", compress_50_incomp_us / 1e3, compress_50_incomp_us / 50.0);
        eprintln!("  view_blob_2000_uncached_reads:      {:10.2} ms ({:7.2} us/op)", view_blob_2000_us / 1e3, view_blob_2000_us / 2_000.0);
    }
}
