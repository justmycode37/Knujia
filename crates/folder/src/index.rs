//! What a folder knows about its files, in memory and on disk.
//!
//! The file is a log. Each record says where the folder is and which files changed, and has a
//! checksum. So a small change is a small write, a record that was cut off by a crash doesn't
//! count, and another process that knows the beginning only reads what is new.

use crate::disk::Stat;
use crate::own::Own;
use crate::watch::Dirty;
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::paths::{MOST_DIRS, path_problem, runs_as_a_link};
use knujia_core::{Hash, Result, fail};
use std::collections::{BTreeMap, BTreeSet};
use rustix::fs::OFlags;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

/// A directory, or a change to one: then it has only the entries that are different.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dir {
    pub files: BTreeMap<Box<str>, Entry>,
    pub dirs: BTreeMap<Box<str>, Dir>,
}

/// An entry with neither is gone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    /// In the snapshot.
    pub base: Option<FileRef>,
    /// On disk, when we last looked.
    pub now: Option<Now>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Now {
    pub file: FileRef,
    /// `None` if the file could change again without looking different. Then it is read every time.
    pub stat: Option<Stat>,
}

/// No file looks like this. The snapshot's file isn't here, but another one under its name that stays here.
pub const ANOTHER: Option<Stat> = Some(Stat { size: u64::MAX, mtime: 0, ctime: 0, inode: 0 });

impl Entry {
    /// The same with another file on the disk that nobody hears of.
    pub fn hiding(base: Option<FileRef>) -> Entry {
        Entry { base, now: base.map(|file| Now { file, stat: ANOTHER }) }
    }

    pub fn is_hiding(&self) -> bool {
        self.now.is_some_and(|now| now.stat == ANOTHER)
    }

    /// What it is now, if that is different from the snapshot.
    pub fn edit(&self) -> Option<Option<FileRef>> {
        let now = self.now.map(|now| now.file);
        (now != self.base).then_some(now)
    }
}

impl Dir {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.dirs.is_empty()
    }

    pub fn get(&self, path: &str) -> Entry {
        let (above, name) = path.rsplit_once('/').map_or((None, path), |(above, name)| (Some(above), name));
        let dir = above.into_iter().flat_map(|a| a.split('/')).try_fold(self, |dir, name| dir.dirs.get(name));
        dir.and_then(|dir| dir.files.get(name)).copied().unwrap_or_default()
    }

    /// The directory under this path.
    pub fn dir(&self, path: &str) -> Option<&Dir> {
        path.split('/').filter(|name| !name.is_empty()).try_fold(self, |dir, name| dir.dirs.get(name))
    }

    pub fn set(&mut self, path: &str, entry: Entry) {
        let (above, name) = path.rsplit_once('/').map_or((None, path), |(above, name)| (Some(above), name));
        let dir = above.into_iter().flat_map(|a| a.split('/')).fold(self, |dir, name| dir.dirs.entry(name.into()).or_default());
        dir.files.insert(name.into(), entry);
    }

    pub fn remove(&mut self, path: &str) {
        let Some((name, rest)) = path.split_once('/') else {
            self.files.remove(path);
            return;
        };
        if let Some(dir) = self.dirs.get_mut(name) {
            dir.remove(rest);
            if dir.is_empty() {
                self.dirs.remove(name);
            }
        }
    }

    /// Takes over what `change` says. Nothing empty stays.
    pub fn apply(&mut self, change: &Dir) {
        for (name, entry) in &change.files {
            match entry {
                Entry { base: None, now: None } => _ = self.files.remove(name),
                _ => _ = self.files.insert(name.clone(), *entry),
            }
        }
        for (name, below) in &change.dirs {
            let dir = self.dirs.entry(name.clone()).or_default();
            dir.apply(below);
            if dir.is_empty() {
                self.dirs.remove(name);
            }
        }
    }

    /// The same files, all of them gone from the disk.
    pub fn gone(&self) -> Dir {
        let files = self.files.iter().filter(|(_, e)| e.now.is_some()).map(|(name, e)| (name.clone(), Entry { now: None, ..*e }));
        let dirs = self.dirs.iter().map(|(name, dir)| (name.clone(), dir.gone())).filter(|(_, dir)| !dir.is_empty());
        Dir { files: files.collect(), dirs: dirs.collect() }
    }

    /// Calls `each` for every file.
    pub fn walk(&self, each: &mut dyn FnMut(&str, &Entry)) {
        fn below(dir: &Dir, path: &mut String, each: &mut dyn FnMut(&str, &Entry)) {
            let len = path.len();
            for (name, entry) in &dir.files {
                path.push_str(name);
                each(path, entry);
                path.truncate(len);
            }
            for (name, dir) in &dir.dirs {
                path.push_str(name);
                path.push('/');
                below(dir, path, each);
                path.truncate(len);
            }
        }
        below(self, &mut String::new(), each);
    }

    /// What is different on disk from the snapshot.
    pub fn edits(&self) -> Edits {
        let mut out = Edits::new();
        self.walk(&mut |path, entry| {
            if let Some(edit) = entry.edit() {
                out.insert(path.into(), edit);
            }
        });
        out
    }
}

/// A move that has begun. The new contents already lie next to the index, so whoever finds this
/// after a crash can finish it.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub place: Place,
    /// Files that go come first, so there is room for those that come.
    pub steps: Vec<Step>,
    /// Edits that didn't become part of the snapshot, with what it has instead.
    pub left_out: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub path: String,
    pub after: Option<FileRef>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub tree: Hash,
    pub workspace: Option<WorkspaceId>,
    /// See `Desk` in `wire.rs`. Zero in a folder that nobody has looked at yet.
    pub stamp: u64,
    pub turn: u64,
}

impl Place {
    /// A place that nobody was at before.
    pub fn new(tree: Hash, workspace: Option<WorkspaceId>) -> Place {
        let mut stamp = [0; 8];
        getrandom::fill(&mut stamp).expect("the system has random numbers");
        Place { tree, workspace, stamp: u64::from_le_bytes(stamp).max(1), turn: 0 }
    }

    pub fn has_files(self) -> bool {
        self.workspace.is_some() || self.tree != *EMPTY_TREE
    }
}

impl Default for Place {
    fn default() -> Place {
        Place { tree: *EMPTY_TREE, workspace: None, stamp: 0, turn: 0 }
    }
}

#[derive(Default)]
pub struct Index {
    pub place: Place,
    files: Dir,
    /// What is different on disk from the snapshot. Kept up to date, because looking for it takes
    /// longer than everything else if there are many files.
    edits: Edits,
    /// Whose place something else has that stays here.
    pub hidden: BTreeSet<String>,
    /// The links among the files, and whether programs follow them because of their names.
    pub links: BTreeMap<String, bool>,
    /// Links that nobody hears of because they are ignored, and ignored directories that programs know. Since the
    /// last full look.
    pub ignored: BTreeSet<String>,
    pub intent: Option<Intent>,
    /// Where nobody has looked since something happened there.
    pub dirty: Dirty,
    /// Where the file is. Whoever has the lock has opened it.
    own: Option<Arc<Own>>,
    /// Which file this was read from, and how far.
    inode: u64,
    read: u64,
    /// The size of the last full copy. The log starts over when it is much longer than that.
    full: u64,
    /// Cached result of the last header-only peek, invalidated whenever file metadata changes.
    peeked: Option<Peeked>,
}

#[derive(Clone, Copy)]
struct Peeked {
    inode: u64,
    read: u64,
    stamp: (i64, i64, i64, i64),
    place: Place,
}

fn file_stamp(meta: &std::fs::Metadata) -> (i64, i64, i64, i64) {
    (meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec())
}

const FORMAT: u8 = 1;
const HEAD: usize = 12;
/// `FORMAT` (1) + `Place` (32 + 8 + 8 + 8) + `has_intent` (1).
const RECORD_HEAD: usize = 1 + 32 + 24 + 1;
/// Shortest valid payload when `has_intent == false`: header + empty `Dir` (`files_len` + `dirs_len`).
const MIN_NO_INTENT: usize = RECORD_HEAD + 8;
/// Shortest valid payload when `has_intent == true`: header + `Intent::place` + empty steps + empty `Dir`.
const MIN_WITH_INTENT: usize = RECORD_HEAD + 56 + 8 + 8;
/// Fixed streaming buffer size for header-only index peeking.
const PEEK_BUF: usize = 64 << 10;
/// Room for some million files. More than that isn't from us, and all of it would be in memory.
pub(crate) const MOST: u64 = 512 << 20;
/// A name that says nothing takes a few bytes in the file, and thirty times as many in memory.
const MOST_NAMES: u32 = 5_000_000;

impl Index {
    /// Knows nothing yet.
    fn new(own: Arc<Own>) -> Index {
        Index { own: Some(own), dirty: Dirty::everything(), ..Index::default() }
    }

    fn own(&self) -> Arc<Own> {
        self.own.clone().expect("nobody gets the lock without a refresh")
    }

    pub fn files(&self) -> &Dir {
        &self.files
    }

    pub fn edits(&self) -> &Edits {
        &self.edits
    }

    fn apply(&mut self, change: &Dir) {
        self.files.apply(change);
        change.walk(&mut |path, entry| {
            self.note_link(path, entry);
            if entry.is_hiding() { self.hidden.insert(path.into()) } else { self.hidden.remove(path) };
            match entry.edit() {
                Some(edit) => _ = self.edits.insert(path.into(), edit),
                None => _ = self.edits.remove(path),
            }
        });
    }

    fn note_link(&mut self, path: &str, entry: &Entry) {
        if entry.now.is_some_and(|now| now.file.kind == Kind::Link) && !entry.is_hiding() {
            self.links.insert(path.into(), runs_as_a_link(path));
        } else if !self.links.is_empty() {
            self.links.remove(path);
        }
    }

    /// Reads what others have written since the last time. A damaged file is like none at all: then
    /// every file counts as an edit, and the hub finds out which ones it knows.
    pub fn refresh(&mut self, own: Arc<Own>) -> Result<()> {
        self.own = Some(own.clone());
        self.peeked = None;
        let Some((mut file, meta)) = open_index(&own)? else {
            *self = Index::new(own);
            return Ok(());
        };
        // Nothing was read yet, or the last change couldn't be written down: then the file knows less.
        if meta.ino() != self.inode || meta.len() < self.read || self.read == 0 {
            *self = Index { inode: meta.ino(), ..Index::new(own) };
        }
        if meta.len() == self.read {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.read))?;
        let mut data = Vec::with_capacity((meta.len() - self.read) as usize);
        file.read_to_end(&mut data)?;
        let mut rest = data.as_slice();
        while let Some((record, after)) = cut(rest) {
            let Some((place, intent, change)) = decode(record) else { break };
            (self.place, self.intent) = (place, intent);
            if self.read == 0 {
                self.edits = change.edits();
                self.hidden.clear();
                self.links.clear();
                change.walk(&mut |path, entry| {
                    self.note_link(path, entry);
                    if entry.is_hiding() { self.hidden.insert(path.into()); }
                });
                self.files = change;
                self.full = (HEAD + record.len()) as u64;
            } else {
                self.apply(&change);
            }
            self.read += (HEAD + record.len()) as u64;
            rest = after;
        }
        Ok(())
    }

    /// Reads the latest valid `(place, has_intent)` without decoding file trees, reusing cached
    /// state when the file has not changed or seeking past already-validated records on append.
    pub(crate) fn peek_place(&mut self, own: &Own) -> Result<Option<(Place, bool)>> {
        let Some((mut file, meta)) = open_index(own)? else {
            self.peeked = None;
            return Ok(None);
        };
        let (ino, len, stamp) = (meta.ino(), meta.len(), file_stamp(&meta));
        if self.read > 0 && ino == self.inode && len >= self.read {
            if len == self.read {
                return Ok(Some((self.place, self.intent.is_some())));
            }
            if let Some(peek) = self.peeked.filter(|p| p.inode == ino && p.read == len && p.stamp == stamp) {
                return Ok(Some((peek.place, false)));
            }
            file.seek(SeekFrom::Start(self.read))?;
            let (result, consumed) = peek_records(&mut file, len - self.read, Some((self.place, self.intent.is_some())))?;
            self.peeked = match result {
                Some((place, false)) => Some(Peeked { inode: ino, read: self.read + consumed, stamp, place }),
                _ => None,
            };
            return Ok(result);
        }
        if let Some(peek) = self.peeked.filter(|p| p.inode == ino && p.read == len && p.stamp == stamp) {
            return Ok(Some((peek.place, false)));
        }
        let (result, consumed) = peek_records(&mut file, len, None)?;
        self.peeked = match result {
            Some((place, false)) if consumed > 0 => Some(Peeked { inode: ino, read: consumed, stamp, place }),
            _ => None,
        };
        Ok(result)
    }

    /// Takes over what a scan has found. It would find it again, so a full disk is no reason to stop.
    pub fn learn(&mut self, change: &Dir) {
        if !change.is_empty() || self.place.stamp == 0 {
            self.turn(change);
        }
    }

    /// Takes over a change, and makes sure that the hub sees it as later than everything before.
    pub fn turn(&mut self, change: &Dir) {
        let mut place = if self.place.stamp == 0 { Place::new(self.place.tree, self.place.workspace) } else { self.place };
        // The clock makes sure that it goes up even if the last one couldn't be written down.
        place.turn = place.turn.saturating_add(1).max(knujia_core::time::now().max(0) as u64);
        if self.commit(place, self.intent.clone(), change).is_err() {
            self.apply(change);
            self.place = place;
            // The file doesn't know this, so the next one to be written has everything.
            self.read = 0;
            self.peeked = None;
        }
    }

    /// Takes over a change and writes it down. If that fails, nothing has changed.
    pub fn commit(&mut self, place: Place, intent: Option<Intent>, change: &Dir) -> Result<()> {
        let mut record = encode(place, intent.as_ref(), change)?;
        if self.read == 0 || self.read + record.len() as u64 > 2 * self.full + (1 << 20) {
            // Beginning a new file, and one that was damaged, is the same thing.
            let mut files = self.files.clone();
            files.apply(change);
            record = encode(place, intent.as_ref(), &files)?;
            drop(files);
            crate::step()?;
            let mut file = self.own().file("index.new", OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC)?;
            file.write_all(&record)?;
            self.inode = file.metadata()?.ino();
            crate::step()?;
            self.own().rename("index.new", "index")?;
            (self.read, self.full) = (record.len() as u64, record.len() as u64);
        } else {
            crate::step()?;
            let mut file = self.own().file("index", OFlags::WRONLY)?;
            // Whatever comes after the last good record was cut off by a crash.
            file.set_len(self.read)?;
            file.seek(SeekFrom::Start(self.read))?;
            #[cfg(test)]
            {
                // Dying in the middle of a write leaves half a record.
                file.write_all(&record[..record.len() / 2])?;
                crate::step()?;
                file.seek(SeekFrom::Start(self.read))?;
            }
            file.write_all(&record)?;
            self.read += record.len() as u64;
        }
        self.peeked = None;
        self.apply(change);
        (self.place, self.intent) = (place, intent);
        Ok(())
    }
}

fn open_index(own: &Own) -> Result<Option<(std::fs::File, std::fs::Metadata)>> {
    let file = match own.file("index", OFlags::RDONLY) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let meta = file.metadata()?;
    if meta.len() > MOST {
        fail!("damaged", "The file \"index\" can't be this large.");
    }
    Ok(Some((file, meta)))
}

/// Reads the latest valid `(place, has_intent)` from the index log without decoding file trees.
#[allow(dead_code)]
pub(crate) fn peek_place(own: &Own) -> Result<Option<(Place, bool)>> {
    let Some((mut file, meta)) = open_index(own)? else { return Ok(None) };
    Ok(peek_records(&mut file, meta.len(), None)?.0)
}

/// Single-buffer sequential reader over an index file bounded to `budget` bytes.
struct PeekReader<'a> {
    file: &'a mut std::fs::File,
    buf: &'a mut [u8],
    pos: usize,
    filled: usize,
    budget: u64,
    eof: bool,
}

impl<'a> PeekReader<'a> {
    fn new(file: &'a mut std::fs::File, buf: &'a mut [u8], len: u64) -> Self {
        Self { file, buf, pos: 0, filled: 0, budget: len, eof: len == 0 }
    }

    fn max_remaining(&self) -> u64 {
        (self.filled - self.pos) as u64 + if self.eof { 0 } else { self.budget }
    }

    fn refill(&mut self) -> std::io::Result<usize> {
        self.pos = 0;
        self.filled = 0;
        if self.eof || self.budget == 0 {
            self.eof = true;
            return Ok(0);
        }
        let want = self.budget.min(self.buf.len() as u64) as usize;
        loop {
            match self.file.read(&mut self.buf[..want]) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(n) => {
                    self.filled = n;
                    self.budget = self.budget.saturating_sub(n as u64);
                    return Ok(n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn read_exact_or_eof(&mut self, mut out: &mut [u8]) -> std::io::Result<bool> {
        while !out.is_empty() {
            let avail = self.filled - self.pos;
            if avail == 0 {
                if self.refill()? == 0 {
                    return Ok(false);
                }
                continue;
            }
            let take = avail.min(out.len());
            out[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            out = &mut out[take..];
        }
        Ok(true)
    }

    fn hash_bytes(&mut self, mut len: usize, checksum: &mut Checksum) -> std::io::Result<bool> {
        while len > 0 {
            let avail = self.filled - self.pos;
            if avail == 0 {
                if self.refill()? == 0 {
                    return Ok(false);
                }
                continue;
            }
            let take = avail.min(len);
            checksum.update(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            len -= take;
        }
        Ok(true)
    }
}

/// Streams records from `file` (at most `len` bytes), validating framing, header format, and
/// streaming checksums without decoding `Dir` trees. Returns `(last_valid, bytes_consumed)`.
fn peek_records(file: &mut std::fs::File, len: u64, mut last: Option<(Place, bool)>) -> Result<(Option<(Place, bool)>, u64)> {
    if len < HEAD as u64 {
        return Ok((last, 0));
    }
    let mut buf = [0u8; PEEK_BUF];
    let mut reader = PeekReader::new(file, &mut buf, len);
    let mut consumed = 0u64;
    let mut head = [0u8; HEAD];
    let mut rec_head = [0u8; RECORD_HEAD];
    while reader.max_remaining() >= HEAD as u64 {
        if !reader.read_exact_or_eof(&mut head)? {
            break;
        }
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let expected = u64::from_le_bytes([head[4], head[5], head[6], head[7], head[8], head[9], head[10], head[11]]);
        let size_u64 = u64::from(size);
        if size_u64 < MIN_NO_INTENT as u64 || size_u64 > reader.max_remaining() {
            break;
        }
        if !reader.read_exact_or_eof(&mut rec_head)? {
            break;
        }
        let mut r = Reader { rest: &rec_head, names: 0 };
        if r.take() != Some([FORMAT]) {
            break;
        }
        let Some(place) = r.place() else { break };
        let Some([intent_flag]) = r.take() else { break };
        let has_intent = intent_flag != 0;
        if has_intent && size_u64 < MIN_WITH_INTENT as u64 {
            break;
        }
        let mut sum = Checksum::new(size_u64);
        sum.update(&rec_head);
        let body_len = size as usize - RECORD_HEAD;
        if !reader.hash_bytes(body_len, &mut sum)? {
            break;
        }
        if sum.finish() != expected {
            break;
        }
        last = Some((place, has_intent));
        consumed += HEAD as u64 + size_u64;
    }
    Ok((last, consumed))
}

// --- The records ---

pub fn encode(place: Place, intent: Option<&Intent>, change: &Dir) -> Result<Vec<u8>> {
    let mut out = Writer(vec![0; HEAD]);
    out.put([FORMAT]);
    out.place(place);
    out.put([intent.is_some() as u8]);
    if let Some(intent) = intent {
        out.place(intent.place);
        for steps in [&intent.steps, &intent.left_out] {
            out.put((steps.len() as u32).to_le_bytes());
            for step in steps {
                out.text(&step.path);
                out.file(step.after);
            }
        }
    }
    out.dir(change);
    seal(out.0)
}

/// Fills in the head of a record.
pub fn seal(mut out: Vec<u8>) -> Result<Vec<u8>> {
    let size = u32::try_from(out.len() - HEAD)?;
    let sum = checksum(&out[HEAD..]);
    out[..4].copy_from_slice(&size.to_le_bytes());
    out[4..HEAD].copy_from_slice(&sum.to_le_bytes());
    Ok(out)
}

/// The first record, if it is complete, and what comes after it.
fn cut(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let (size, rest) = data.split_first_chunk::<4>()?;
    let (sum, rest) = rest.split_first_chunk::<8>()?;
    let (record, rest) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
    (checksum(record) == u64::from_le_bytes(*sum)).then_some((record, rest))
}

/// An agent can write anything into the file, and whoever reads it can do more than the agent. So what
/// we would never have written is damaged, and nothing is done with it.
fn decode(record: &[u8]) -> Option<(Place, Option<Intent>, Dir)> {
    let mut r = Reader { rest: record, names: MOST_NAMES };
    if r.take()? != [FORMAT] {
        return None;
    }
    let place = r.place()?;
    let intent = if r.take()? == [0] { None } else { Some(Intent { place: r.place()?, steps: r.steps()?, left_out: r.steps()? }) };
    Some((place, intent, r.dir(MOST_DIRS)?))
}

/// Streaming counterpart to [`checksum`], producing identical digests regardless of chunking.
struct Checksum {
    sum: u64,
    tail: [u8; 8],
    tail_len: usize,
}

impl Checksum {
    fn new(len: u64) -> Self {
        Self { sum: len, tail: [0; 8], tail_len: 0 }
    }

    #[inline]
    fn step(sum: u64, word: [u8; 8]) -> u64 {
        (sum ^ u64::from_le_bytes(word)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29)
    }

    fn update(&mut self, mut data: &[u8]) {
        if self.tail_len > 0 {
            let take = (8 - self.tail_len).min(data.len());
            self.tail[self.tail_len..self.tail_len + take].copy_from_slice(&data[..take]);
            self.tail_len += take;
            data = &data[take..];
            if self.tail_len == 8 {
                self.sum = Self::step(self.sum, self.tail);
                self.tail_len = 0;
            }
        }
        let (words, rest) = data.as_chunks::<8>();
        let mut sum = self.sum;
        for word in words {
            sum = Self::step(sum, *word);
        }
        self.sum = sum;
        if !rest.is_empty() {
            self.tail[..rest.len()].copy_from_slice(rest);
            self.tail_len = rest.len();
        }
    }

    fn finish(mut self) -> u64 {
        self.tail[self.tail_len..].fill(0);
        Self::step(self.sum, self.tail)
    }
}

/// Finds out whether a record is complete. It doesn't have to withstand anybody.
fn checksum(data: &[u8]) -> u64 {
    let (words, rest) = data.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    words.iter().chain([&last]).fold(data.len() as u64, |sum, word| Checksum::step(sum, *word))
}

/// Which file a file is: the place of its kind in here and its hash, or a zero if there is none.
const KINDS: [Kind; 3] = [Kind::File, Kind::Executable, Kind::Link];
/// Most files are as they are in the snapshot, so that is said with one bit.
const SAME: u8 = 1;
const STAT: u8 = 2;

struct Writer(Vec<u8>);

impl Writer {
    fn put<const N: usize>(&mut self, bytes: [u8; N]) {
        self.0.extend_from_slice(&bytes);
    }

    fn text(&mut self, text: &str) {
        self.put((text.len() as u16).to_le_bytes());
        self.0.extend_from_slice(text.as_bytes());
    }

    fn place(&mut self, place: Place) {
        self.put(place.tree.0);
        [place.workspace.map_or(0, |w| w.0 as u64), place.stamp, place.turn].into_iter().for_each(|n| self.put(n.to_le_bytes()));
    }

    fn file(&mut self, file: Option<FileRef>) {
        self.put([file.map_or(0, |file| KINDS.iter().position(|kind| *kind == file.kind).map_or(0, |at| at as u8 + 1))]);
        if let Some(file) = file {
            self.put(file.hash.0);
        }
    }

    fn dir(&mut self, dir: &Dir) {
        self.put((dir.files.len() as u32).to_le_bytes());
        for (name, Entry { base, now }) in &dir.files {
            self.text(name);
            self.file(*base);
            let (now, stat) = (now.map(|now| now.file), now.and_then(|now| now.stat));
            self.put([if now == *base { SAME } else { 0 } | if stat.is_some() { STAT } else { 0 }]);
            if now != *base {
                self.file(now);
            }
            if let Some(s) = stat {
                [s.size, s.mtime as u64, s.ctime as u64, s.inode].into_iter().for_each(|n| self.put(n.to_le_bytes()));
            }
        }
        self.put((dir.dirs.len() as u32).to_le_bytes());
        for (name, dir) in &dir.dirs {
            self.text(name);
            self.dir(dir);
        }
    }
}

struct Reader<'a> {
    rest: &'a [u8],
    /// How many more names there may be.
    names: u32,
}

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.rest.split_first_chunk::<N>()?;
        self.rest = rest;
        Some(*head)
    }

    fn number(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }

    /// One that leads nowhere but into the folder.
    fn path(&mut self) -> Option<&'a str> {
        self.names = self.names.checked_sub(1)?;
        let size = u16::from_le_bytes(self.take()?) as usize;
        let (text, rest) = self.rest.split_at_checked(size)?;
        self.rest = rest;
        std::str::from_utf8(text).ok().filter(|path| path_problem(path).is_none())
    }

    fn name(&mut self) -> Option<Box<str>> {
        self.path().filter(|name| !name.contains('/')).map(Into::into)
    }

    /// A list with its length in front.
    fn list<T>(&mut self, mut each: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..u32::from_le_bytes(self.take()?)).map(|_| each(self)).collect()
    }

    fn place(&mut self) -> Option<Place> {
        let tree = Hash(self.take()?);
        let workspace = Some(WorkspaceId(self.number()? as i64)).filter(|w| w.0 != 0);
        Some(Place { tree, workspace, stamp: self.number()?, turn: self.number()? })
    }

    fn file(&mut self) -> Option<Option<FileRef>> {
        let [kind] = self.take()?;
        let Some(at) = (kind as usize).checked_sub(1) else { return Some(None) };
        Some(Some(FileRef { kind: *KINDS.get(at)?, hash: Hash(self.take()?) }))
    }

    fn steps(&mut self) -> Option<Vec<Step>> {
        self.list(|r| Some(Step { path: r.path()?.into(), after: r.file()? }))
    }

    fn entry(&mut self) -> Option<Entry> {
        let base = self.file()?;
        let [flags] = self.take()?;
        let file = if flags & SAME != 0 { base } else { self.file()? };
        let stat = if flags & STAT == 0 { None } else {
            Some(Stat { size: self.number()?, mtime: self.number()? as i64, ctime: self.number()? as i64, inode: self.number()? })
        };
        Some(Entry { base, now: file.map(|file| Now { file, stat }) })
    }

    /// It calls itself, so `deeper` says how often.
    fn dir(&mut self, deeper: usize) -> Option<Dir> {
        let files = self.list(|r| Some((r.name()?, r.entry()?)))?;
        let dirs = self.list(|r| Some((r.name()?, r.dir(deeper.checked_sub(1)?)?)))?;
        Some(Dir { files: files.into_iter().collect(), dirs: dirs.into_iter().collect() })
    }
}

#[cfg(test)]
mod peek_tests {
    use super::*;
    use std::fs;

    fn make_pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i.wrapping_mul(131) ^ (i >> 3)).wrapping_add(17)) as u8).collect()
    }

    #[test]
    fn streaming_checksum_matches_batch_checksum_across_lengths_and_chunks() {
        let lengths = (0..=200usize).chain(65_530..=65_550);
        for len in lengths {
            let data = make_pattern(len);
            let expected = checksum(&data);

            // Single-shot update.
            let mut single = Checksum::new(len as u64);
            single.update(&data);
            assert_eq!(single.finish(), expected, "single-shot len={len}");

            // Varied chunk sizes crossing 8-byte word and 64 KiB buffer boundaries.
            let chunks: &[usize] = if len <= 200 { &[1, 2, 3, 7, 8, 9, 13, 58, 64] } else { &[58, 4093, 65_536] };
            for &chunk_size in chunks {
                let mut stream = Checksum::new(len as u64);
                for piece in data.chunks(chunk_size) {
                    stream.update(piece);
                }
                assert_eq!(stream.finish(), expected, "len={len} chunk={chunk_size}");
            }
        }
    }

    #[test]
    fn peek_place_matches_refresh_across_valid_truncated_corrupt_and_oversize_logs() {
        let dir = tempfile::tempdir().unwrap();
        let own = Arc::new(Own::make(dir.path(), "".as_ref()).unwrap());

        // Missing index -> None.
        assert_eq!(peek_place(&own).unwrap(), None);

        // Empty file -> None.
        fs::write(dir.path().join("index"), []).unwrap();
        assert_eq!(peek_place(&own).unwrap(), None);

        let p1 = Place { tree: Hash::of(b"tree-1"), workspace: Some(WorkspaceId(11)), stamp: 100, turn: 1 };
        let p2 = Place { tree: *EMPTY_TREE, workspace: Some(WorkspaceId(12)), stamp: 101, turn: 2 };
        let p3 = Place { tree: Hash::of(b"tree-3"), workspace: None, stamp: 102, turn: 3 };
        let intent = Intent {
            place: p3,
            steps: vec![Step { path: "a.txt".into(), after: Some(FileRef { kind: Kind::File, hash: Hash::of(b"hi") }) }],
            left_out: vec![],
        };

        let mut big = Dir::default();
        for i in 0..2_500usize {
            let f = FileRef { kind: Kind::File, hash: Hash::of(&i.to_le_bytes()) };
            big.set(
                &format!("d{}/long_component_name_{i:04}.rs", i % 20),
                Entry {
                    base: Some(f),
                    now: Some(Now { file: f, stat: Some(Stat { size: i as u64, mtime: i as i64, ctime: i as i64, inode: i as u64 }) }),
                },
            );
        }
        let rec1 = encode(p1, None, &big).unwrap();
        assert!(rec1.len() > PEEK_BUF * 2, "rec1 must span multiple 64 KiB peek buffers: {}", rec1.len());
        let rec2 = encode(p2, Some(&intent), &Dir::default()).unwrap();
        let rec3 = encode(p3, None, &Dir::default()).unwrap();

        let assert_eq_refresh = |bytes: &[u8], label: &str| {
            fs::write(dir.path().join("index"), bytes).unwrap();
            let peeked = peek_place(&own).unwrap();
            let mut idx = Index::default();
            idx.refresh(own.clone()).unwrap();
            let expected = (idx.read > 0).then_some((idx.place, idx.intent.is_some()));
            assert_eq!(peeked, expected, "{label}");
        };

        // Snapshot spanning > 2 * 64 KiB buffers.
        assert_eq_refresh(&rec1, "multi-buffer snapshot");
        // Snapshot + intent delta.
        assert_eq_refresh(&[rec1.as_slice(), rec2.as_slice()].concat(), "snapshot + intent");
        // Snapshot + intent + completion delta.
        assert_eq_refresh(&[rec1.as_slice(), rec2.as_slice(), rec3.as_slice()].concat(), "snapshot + intent + completion");

        // Bit flips right at 64 KiB buffer boundaries and final payload byte must invalidate the record.
        for flip_at in [HEAD + PEEK_BUF - 1, HEAD + PEEK_BUF, rec1.len() - 1] {
            let mut broken = rec1.clone();
            broken[flip_at] ^= 0x80;
            assert_eq_refresh(&broken, &format!("flip at {flip_at}"));
            assert_eq!(peek_place(&own).unwrap(), None, "flip at {flip_at}");
        }

        // Mid-log corruption stops at rec1 and never reads rec3.
        let mut bad_rec2 = rec2.clone();
        *bad_rec2.last_mut().unwrap() ^= 0x40;
        let mid_corrupt = [rec1.as_slice(), bad_rec2.as_slice(), rec3.as_slice()].concat();
        assert_eq_refresh(&mid_corrupt, "mid-log corrupt checksum");
        assert_eq!(peek_place(&own).unwrap(), Some((p1, false)));

        // Truncation at head / header / body boundaries.
        for cut in [1usize, 11, 12, 13, 69, 70, rec2.len() - 1] {
            let log = [rec1.as_slice(), &rec2[..cut]].concat();
            assert_eq_refresh(&log, &format!("truncated rec2 at {cut}"));
            assert_eq!(peek_place(&own).unwrap(), Some((p1, false)));
        }

        // Oversize file > MOST returns "damaged".
        fs::File::create(dir.path().join("index")).unwrap().set_len(MOST + 1).unwrap();
        assert!(peek_place(&own).unwrap_err().is("damaged"));
    }
}
