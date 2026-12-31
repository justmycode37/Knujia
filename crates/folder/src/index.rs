//! What a folder knows about its files, in memory and on disk.
//!
//! The file is a log. Each record says where the folder is and which files changed, and has a
//! checksum. So a small change is a small write, a record that was cut off by a crash doesn't
//! count, and another process that knows the beginning only reads what is new.

use crate::disk::Stat;
use crate::open_own;
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::{Hash, Result};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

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

impl Entry {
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

    pub fn set(&mut self, path: &str, entry: Entry) {
        let (above, name) = path.rsplit_once('/').map_or((None, path), |(above, name)| (Some(above), name));
        let dir = above.into_iter().flat_map(|a| a.split('/')).fold(self, |dir, name| dir.dirs.entry(name.into()).or_default());
        dir.files.insert(name.into(), entry);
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
    pub intent: Option<Intent>,
    path: PathBuf,
    /// Which file this was read from, and how far.
    inode: u64,
    read: u64,
    /// The size of the last full copy. The log starts over when it is much longer than that.
    full: u64,
}

const FORMAT: u8 = 1;
const HEAD: usize = 12;

impl Index {
    pub fn new(path: PathBuf) -> Index {
        Index { path, ..Index::default() }
    }

    pub fn files(&self) -> &Dir {
        &self.files
    }

    pub fn edits(&self) -> &Edits {
        &self.edits
    }

    fn apply(&mut self, change: &Dir) {
        self.files.apply(change);
        change.walk(&mut |path, entry| match entry.edit() {
            Some(edit) => _ = self.edits.insert(path.into(), edit),
            None => _ = self.edits.remove(path),
        });
    }

    /// Reads what others have written since the last time. A damaged file is like none at all: then
    /// every file counts as an edit, and the hub finds out which ones it knows. Says whether this is
    /// a beginning, so that nothing that was known before counts.
    pub fn refresh(&mut self) -> Result<bool> {
        let mut file = match open_own(&self.path, File::options().read(true)) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                *self = Index::new(std::mem::take(&mut self.path));
                return Ok(true);
            }
            file => file?,
        };
        let meta = file.metadata()?;
        let is_new = meta.ino() != self.inode || meta.len() < self.read;
        if is_new {
            *self = Index { inode: meta.ino(), ..Index::new(std::mem::take(&mut self.path)) };
        }
        if meta.len() == self.read {
            return Ok(is_new);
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
                self.files = change;
                self.full = (HEAD + record.len()) as u64;
            } else {
                self.apply(&change);
            }
            self.read += (HEAD + record.len()) as u64;
            rest = after;
        }
        Ok(is_new)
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
        place.turn = (place.turn + 1).max(knujia_core::time::now().max(0) as u64);
        if self.commit(place, self.intent.clone(), change).is_err() {
            self.apply(change);
            self.place = place;
            // The file doesn't know this, so the next one to be written has everything.
            self.read = 0;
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
            let new = self.path.with_extension("new");
            crate::step()?;
            let mut file = open_own(&new, File::options().write(true).create(true).truncate(true))?;
            file.write_all(&record)?;
            self.inode = file.metadata()?.ino();
            crate::step()?;
            std::fs::rename(&new, &self.path)?;
            (self.read, self.full) = (record.len() as u64, record.len() as u64);
        } else {
            crate::step()?;
            let mut file = open_own(&self.path, File::options().write(true))?;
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
        self.apply(change);
        (self.place, self.intent) = (place, intent);
        Ok(())
    }
}

// --- The records ---

fn encode(place: Place, intent: Option<&Intent>, change: &Dir) -> Result<Vec<u8>> {
    let mut out = vec![0; HEAD];
    out.push(FORMAT);
    put_place(&mut out, place);
    out.push(intent.is_some() as u8);
    if let Some(intent) = intent {
        put_place(&mut out, intent.place);
        for steps in [&intent.steps, &intent.left_out] {
            put_number(&mut out, steps.len());
            for step in steps {
                put_text(&mut out, &step.path);
                put_file(&mut out, step.after);
            }
        }
    }
    put_dir(&mut out, change);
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

fn decode(record: &[u8]) -> Option<(Place, Option<Intent>, Dir)> {
    let mut r = Reader(record);
    if r.byte()? != FORMAT {
        return None;
    }
    let place = r.place()?;
    let intent = match r.byte()? {
        0 => None,
        _ => Some(Intent { place: r.place()?, steps: r.steps()?, left_out: r.steps()? }),
    };
    Some((place, intent, r.dir()?))
}

/// Finds out whether a record is complete. It doesn't have to withstand anybody.
fn checksum(data: &[u8]) -> u64 {
    let (words, rest) = data.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    words.iter().chain([&last]).fold(data.len() as u64, |sum, word| (sum ^ u64::from_le_bytes(*word)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29))
}

fn put_number(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&(n as u32).to_le_bytes());
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u16).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

fn put_place(out: &mut Vec<u8>, place: Place) {
    out.extend_from_slice(&place.tree.0);
    out.extend_from_slice(&place.workspace.map_or(0, |w| w.0).to_le_bytes());
    out.extend_from_slice(&place.stamp.to_le_bytes());
    out.extend_from_slice(&place.turn.to_le_bytes());
}

fn put_file(out: &mut Vec<u8>, file: Option<FileRef>) {
    let Some(file) = file else { return out.push(0) };
    out.push(match file.kind {
        Kind::File => 1,
        Kind::Executable => 2,
        Kind::Link => 3,
    });
    out.extend_from_slice(&file.hash.0);
}

const SAME: u8 = 1;
const STAT: u8 = 2;

fn put_dir(out: &mut Vec<u8>, dir: &Dir) {
    put_number(out, dir.files.len());
    for (name, entry) in &dir.files {
        put_text(out, name);
        put_file(out, entry.base);
        // Most files are as they are in the snapshot.
        let now = entry.now.map(|now| now.file);
        let stat = entry.now.and_then(|now| now.stat);
        out.push(if now == entry.base { SAME } else { 0 } | if stat.is_some() { STAT } else { 0 });
        if now != entry.base {
            put_file(out, now);
        }
        if let Some(s) = stat {
            [s.size, s.mtime as u64, s.ctime as u64, s.inode].iter().for_each(|n| out.extend_from_slice(&n.to_le_bytes()));
        }
    }
    put_number(out, dir.dirs.len());
    for (name, dir) in &dir.dirs {
        put_text(out, name);
        put_dir(out, dir);
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn number(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn text(&mut self) -> Option<&'a str> {
        let size = u16::from_le_bytes(self.take()?) as usize;
        let (text, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        std::str::from_utf8(text).ok()
    }

    fn place(&mut self) -> Option<Place> {
        let tree = Hash(self.take()?);
        let workspace = i64::from_le_bytes(self.take()?);
        let mut next = || self.take().map(u64::from_le_bytes);
        Some(Place { tree, workspace: (workspace != 0).then_some(WorkspaceId(workspace)), stamp: next()?, turn: next()? })
    }

    fn file(&mut self) -> Option<Option<FileRef>> {
        let kind = match self.byte()? {
            0 => return Some(None),
            1 => Kind::File,
            2 => Kind::Executable,
            3 => Kind::Link,
            _ => return None,
        };
        Some(Some(FileRef { kind, hash: Hash(self.take()?) }))
    }

    fn steps(&mut self) -> Option<Vec<Step>> {
        (0..self.number()?).map(|_| Some(Step { path: self.text()?.into(), after: self.file()? })).collect()
    }

    fn entry(&mut self) -> Option<Entry> {
        let base = self.file()?;
        let flags = self.byte()?;
        let file = if flags & SAME != 0 { base } else { self.file()? };
        let stat = if flags & STAT != 0 {
            let mut next = || self.take().map(u64::from_le_bytes);
            Some(Stat { size: next()?, mtime: next()? as i64, ctime: next()? as i64, inode: next()? })
        } else {
            None
        };
        Some(Entry { base, now: file.map(|file| Now { file, stat }) })
    }

    fn dir(&mut self) -> Option<Dir> {
        let files = (0..self.number()?).map(|_| Some((self.text()?.into(), self.entry()?))).collect::<Option<Vec<_>>>()?;
        let dirs = (0..self.number()?).map(|_| Some((self.text()?.into(), self.dir()?))).collect::<Option<Vec<_>>>()?;
        Some(Dir { files: files.into_iter().collect(), dirs: dirs.into_iter().collect() })
    }
}
