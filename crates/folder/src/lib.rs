//! A directory on disk that holds a snapshot and knows what was edited in it.
//!
//! Three promises. An edit is never overwritten and never forgotten, also not by `kill -9`, a full
//! disk or somebody who types at the wrong moment. Nobody ever sees half a file. And what didn't
//! change isn't read again.

mod bring;
mod disk;
mod ignore;
mod index;
mod own;
mod private;
mod put;
mod reach;
mod scan;
mod waits;
mod seals;
mod watch;
#[cfg(test)]
mod tests;

pub use own::{Own, open_or_make};
pub use reach::{Link, Reach};
pub use seals::{Sealing, secrets};
pub use waits::{Wait, Waits, in_the_way, waits};

use index::{Dir, Entry, Index, Now, Place, Step};
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{self, Edits, FileRef, Kind, Source};
use knujia_core::paths::{check_path, is_env, is_mine, is_private_key, is_secret, path_problem};
use knujia_core::merge::has_markers;
use knujia_core::sealed::in_the_open;
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err, fail};
use put::Mover;
use seals::{List, Version};
use watch::{Dirty, Watch};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{FlockOperation, OFlags};
use rustix::io::Errno;
use std::cell::RefCell;
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub struct Folder {
    root: PathBuf,
    state: PathBuf,
    /// Another directory of the same project, which new files are cloned from.
    other: Option<PathBuf>,
    /// Nothing in here that the hub hasn't got is ever moved away.
    is_persons: bool,
    sealing: Option<Sealing>,
    /// The keys that were here when something last couldn't be opened.
    tried: Mutex<Option<Vec<String>>>,
    /// Stays in memory, so a process that lives longer reads only what others have added.
    index: Mutex<Index>,
    /// Knows where something happened, if somebody asked for it.
    watch: OnceLock<Option<Watch>>,
}

impl Folder {
    /// `state` is where the folder keeps what it knows about `root`. It must be on the same disk,
    /// and may lie inside `root` if it is called `.knujia`. Both are made if they aren't there.
    pub fn open(root: impl Into<PathBuf>, state: impl Into<PathBuf>) -> Result<Folder> {
        // A thread that waits for another one begins something else meanwhile, on top of what it is in.
        static THREADS: Once = Once::new();
        THREADS.call_once(|| _ = rayon::ThreadPoolBuilder::new().stack_size(16 << 20).build_global());
        let (root, state) = (root.into(), state.into());
        let folder = Folder { root, state, other: None, is_persons: false, sealing: None, tried: Mutex::default(), index: Mutex::default(), watch: OnceLock::new() };
        for dir in [&folder.root, folder.above().0] {
            std::fs::create_dir_all(dir).map_err(|e| disk_error(dir, e.into()))?;
        }
        folder.own()?;
        Ok(folder)
    }

    /// Where `state` is: in the root, or on its own.
    fn above(&self) -> (&Path, &Path) {
        self.state.strip_prefix(&self.root).map_or((&self.state, Path::new("")), |below| (&self.root, below))
    }

    fn own(&self) -> Result<Own> {
        let (root, below) = self.above();
        Own::make(root, below).map_err(|e| no_directory(&self.state, e))
    }

    /// The first files are clones of those in another directory of the same project, as far as it has
    /// the same ones, on macOS.
    pub fn beside(self, other: &Path) -> Folder {
        Folder { other: Some(other.into()), ..self }
    }

    /// A person has their own things in it, which nobody else moves.
    pub fn of_a_person(self) -> Folder {
        Folder { is_persons: true, ..self }
    }

    /// Files with secrets are sealed on their way out. Without this they don't leave the directory.
    pub fn sealing(self, sealing: Sealing) -> Folder {
        Folder { sealing: Some(sealing), ..self }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// From now on a scan only looks where something happened, for a process that stays. That takes
    /// a millisecond, no matter how many files there are. Does nothing where the system can't tell.
    pub fn watch(&self) {
        self.watch.get_or_init(|| Watch::start(&self.root, &self.state));
    }

    /// Whether anything may have happened since the last time that somebody asked this, here or in what is known
    /// about it. Always where the system can't tell, and else once a minute, in case that it doesn't any more.
    pub fn take_news(&self) -> bool {
        self.watch.get().and_then(Option::as_ref).is_none_or(Watch::take_news)
    }

    /// Copies what is ignored in the other directory, such as `node_modules`, if this one doesn't have
    /// it, once. That can take a while, and doesn't keep anybody from working.
    pub fn bring(&self) -> Result<()> {
        let Some(other) = &self.other else { return Ok(()) };
        let own = self.own()?;
        if disk::stat(own.as_fd(), "brought").map_err(|e| disk_error(&self.state, e.into()))?.is_some() {
            return Ok(());
        }
        let done = bring::bring(other, &self.root, &own, self.sealing.is_some()).map_err(|e| disk_error(&self.root, e));
        _ = disk::create(own.as_fd(), "brought", objects::Kind::File, b"");
        done
    }

    /// Acquires the exclusive folder lock and index mutex, waiting up to `wait`.
    fn acquire(&self, wait: Duration) -> Result<(Arc<Own>, Lock, MutexGuard<'_, Index>)> {
        let until = Instant::now() + wait;
        let mut nap = Duration::from_micros(200);
        let own = Arc::new(self.own()?);
        let file = own.file("lock", OFlags::WRONLY | OFlags::CREATE).map_err(|e| disk_error(&self.state, e.into()))?;
        while let Err(e) = rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
            if !matches!(e, Errno::WOULDBLOCK | Errno::INTR) {
                return Err(disk_error(&self.state, e.into()));
            }
            if Instant::now() >= until {
                return Err(err!("busy", "Another command is using {}.", self.root.display()).status(503).next("Try again."));
            }
            std::thread::sleep(nap);
            nap = (nap * 2).min(Duration::from_millis(10));
        }
        let lock = Lock(file);
        // Whoever has the file has this too. If somebody panicked, only the file of the index counts,
        // as after a crash.
        let index = self.index.lock().unwrap_or_else(|e| {
            self.index.clear_poison();
            let mut index = e.into_inner();
            *index = Index::default();
            index
        });
        Ok((own, lock, index))
    }

    fn open_locked<'a>(&'a self, own: Arc<Own>, lock: Lock, index: MutexGuard<'a, Index>) -> Result<Locked<'a>> {
        let root = disk::open_root(&self.root).map_err(|e| no_directory(&self.root, e))?;
        let mut locked = Locked { folder: self, waits: waits(&self.state, &own)?, taken: vec![], own: own.clone(), index, root, contents: BTreeMap::new(), read_cache: RefCell::default(), pushes_cache: RefCell::default(), unfit: BTreeSet::new(), sent: BTreeMap::new(), unsealed: BTreeSet::new(), opened: Blobs::new(), shut: BTreeSet::new(), kept: None, _lock: lock };
        locked.index.refresh(own).map_err(|e| disk_error(&self.state, e))?;
        locked.repair()?;
        Ok(locked)
    }

    /// Everything else needs the lock. It is gone when it is dropped, or when the process dies, and
    /// whoever gets it next repairs what was left half done. Fails with `busy` after `wait`.
    pub fn lock(&self, wait: Duration) -> Result<Locked<'_>> {
        let (own, lock, index) = self.acquire(wait)?;
        self.open_locked(own, lock, index)
    }

    /// Whether the folder already holds a workspace or non-empty snapshot, without decoding the
    /// full file tree from the index. Repairs an interrupted move before answering.
    pub fn has_files(&self, wait: Duration) -> Result<bool> {
        let (own, lock, mut index) = self.acquire(wait)?;
        match index.peek_place(&own).map_err(|e| disk_error(&self.state, e))? {
            None => Ok(false),
            Some((place, false)) => Ok(place.has_files()),
            Some((_, true)) => {
                let locked = self.open_locked(own, lock, index)?;
                Ok(locked.workspace().is_some() || locked.tree() != *objects::EMPTY_TREE)
            }
        }
    }
}

/// Lazily built edit lookup and open parent directories for [`Locked::read`].
#[derive(Default)]
struct ReadCache {
    /// Keyed by `index.place` so mutations through any method invalidate stale entries.
    by_hash: Option<(Place, HashMap<Hash, ((Kind, Box<str>), Vec<(Kind, Box<str>)>)>)>,
    way: disk::WayCache,
}

/// A folder that nobody else moves right now. People and agents still edit the files in it.
pub struct Locked<'a> {
    folder: &'a Folder,
    own: Arc<Own>,
    index: MutexGuard<'a, Index>,
    root: OwnedFd,
    /// What the last scan has read.
    contents: BTreeMap<Hash, Arc<[u8]>>,
    read_cache: RefCell<ReadCache>,
    pushes_cache: RefCell<waits::PushesCache>,
    /// What it has left out.
    unfit: BTreeSet<String>,
    /// The files that it has sealed, and what they are now.
    sent: BTreeMap<String, Hash>,
    /// Those that it couldn't seal. They stay edits.
    unsealed: BTreeSet<String>,
    /// What was sealed in the snapshot that is about to come, and where it goes.
    opened: Blobs,
    shut: BTreeSet<String>,
    /// Where the repair put what was in the way.
    kept: Option<PathBuf>,
    /// What has to wait for a yes.
    waits: Waits,
    /// What has waited until somebody did the same here themselves.
    taken: Vec<Wait>,
    _lock: Lock,
}

struct Lock(File);

/// Closing the file isn't enough: a program that this process starts at the same moment has it open
/// too, until it runs its own code.
impl Drop for Lock {
    fn drop(&mut self) {
        _ = rustix::fs::flock(&self.0, FlockOperation::Unlock);
    }
}

/// Where a directory gets its snapshots from: a store, or a hub far away.
pub trait Origin {
    /// Every file in which the second snapshot differs from the first, as the second one has it. What is
    /// in them comes along, as far as that is no trouble.
    fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)>;
    /// The contents of files: as many as it likes, but at least the first one.
    fn contents(&self, wanted: &[Hash]) -> Result<Blobs>;
}

/// Maximum bytes read in a single local `Source` batch.
const ORIGIN_BATCH_BYTES: usize = 32 << 20;

impl<S: Source> Origin for S {
    fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)> {
        Ok((objects::diff_trees(self, from, to)?.into_iter().map(|d| (d.path, d.after)).collect(), Blobs::new()))
    }

    fn contents(&self, wanted: &[Hash]) -> Result<Blobs> {
        let Some(&first) = wanted.first() else { return Ok(Blobs::new()) };
        let data = self.blob(first)?;
        let mut size = data.len();
        let mut blobs = Blobs::with_capacity(wanted.len().min(put::FETCH_WINDOW));
        blobs.insert(first, data);
        for &hash in wanted[1..].iter().take(put::FETCH_WINDOW - 1) {
            if size >= ORIGIN_BATCH_BYTES {
                break;
            }
            if blobs.contains_key(&hash) {
                continue;
            }
            let Ok(data) = self.blob(hash) else { break };
            size += data.len();
            blobs.insert(hash, data);
        }
        Ok(blobs)
    }
}

/// What a look at the directory found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    /// What differs from the snapshot.
    pub edits: Edits,
    /// Files that can't be stored, and why: "can't be read", "contains a control character". The
    /// ones that are part of the snapshot count as unchanged.
    pub left_out: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
pub enum Put {
    /// The directory holds what it should. Ignored files that were in the way lie in `kept` now.
    Done { kept: Option<PathBuf> },
    /// Files were edited after the scan, so they stay as they are. Scan and ask again.
    Changed,
}

impl Locked<'_> {
    pub fn root(&self) -> &Path {
        &self.folder.root
    }

    /// The person's folder, if this is the directory of an agent.
    pub fn other(&self) -> Option<&Path> {
        self.folder.other.as_deref()
    }

    pub fn is_persons(&self) -> bool {
        self.folder.is_persons
    }

    /// The snapshot that the edits are on top of. The empty one in a new folder.
    pub fn tree(&self) -> Hash {
        self.index.place.tree
    }

    /// The work the directory was last used for.
    pub fn workspace(&self) -> Option<WorkspaceId> {
        self.index.place.workspace
    }

    /// What the hub gets to hear, except for what the agent has read.
    pub fn desk(&self, edits: Edits) -> Result<Desk> {
        let Place { tree, workspace, stamp, turn } = self.index.place;
        let mut not_offered = BTreeMap::new();
        if tree == *objects::EMPTY_TREE {
            let sealed = self.sealed()?;
            let file = |hash| FileRef { kind: Kind::Sealed, hash };
            not_offered.extend(sealed.locked().filter_map(|path| Some((path.clone(), file(sealed.find(path, None)?.sealed?)))));
            self.index.files().walk(&mut |path, entry| {
                if let Some(base) = entry.base {
                    let known = sealed.0.get(path).and_then(|_| sealed.find(path, Some(base.hash))?.sealed);
                    not_offered.insert(path.into(), known.map_or(base, |hash| if hash == base.hash { base } else { file(hash) }));
                }
            });
            not_offered.retain(|path, _| !edits.contains_key(path));
        }
        Ok(Desk { workspace, tree, stamp, turn, edits, not_offered, ..Desk::default() })
    }

    /// The files with secrets that are deleted here, as the project has them.
    pub fn deleted(&self, edits: &Edits) -> Result<Vec<(String, Hash)>> {
        let gone: Vec<_> = edits.iter().filter(|(_, file)| file.is_none()).map(|(path, _)| path).collect();
        let list = if gone.is_empty() { List::default() } else { self.sealed()? };
        let was = |path: &String| list.find(path, self.base(path).map(|base| base.hash)).filter(|version| version.open.is_some() && version.open != version.sealed)?.sealed;
        Ok(gone.into_iter().filter_map(|path| Some((path.clone(), was(path)?))).collect())
    }

    /// What the hub calls a version of a file that is here, if it knows it or gets it with the next edits.
    pub fn known_as(&self, path: &str, hash: Hash) -> Option<Hash> {
        let Entry { base, now } = self.index.files().get(path);
        if base.is_some_and(|file| file.hash == hash) {
            let list = self.sealed().ok()?;
            return if list.0.contains_key(path) { list.find(path, Some(hash)).filter(|version| version.open == Some(hash))?.sealed } else { Some(hash) };
        }
        now.filter(|now| now.file.hash == hash && !self.unsealed.contains(path))?;
        Some(self.sent.get(path).copied().unwrap_or(hash))
    }

    /// Whether the last scan couldn't seal this file, which others should have.
    pub fn is_held_back(&self, path: &str) -> bool {
        self.unsealed.contains(path)
    }

    pub(crate) fn invalidate_read_cache(&mut self) {
        let cache = self.read_cache.get_mut();
        cache.by_hash = None;
        cache.way.forget();
        self.pushes_cache.get_mut().clear();
    }

    /// For a hub that says it has heard something later from here.
    pub fn later(&mut self) {
        self.index.turn(&Dir::default());
        self.invalidate_read_cache();
    }

    /// Finds the edits since the snapshot. When `touched` is given, drains whatever events have
    /// already arrived and checks those paths instead of waiting on the event queue.
    pub fn scan(&mut self, touched: Option<&[String]>) -> Result<Scan> {
        self.invalidate_read_cache();
        match self.folder.watch.get() {
            Some(Some(watch)) => {
                let new = if touched.is_some() { watch.drain() } else { watch.take(&self.own) };
                self.index.dirty.and(new);
                for path in touched.unwrap_or_default() {
                    // Whoever says something strange has edited something all the same.
                    if path_problem(path).is_none() { self.index.dirty.add(path, false) } else { self.index.dirty = Dirty::everything() }
                }
            }
            _ => self.index.dirty = Dirty::everything(),
        }
        let private = private::listed(&self.own).map_err(|e| disk_error(&self.folder.state, e))?;
        let mut found = scan::look(&self.root, self.index.files(), &self.index.dirty, &private, self.folder.sealing.is_some())?;
        if !found.secrets.is_empty() {
            // Before anything else, because by its name nobody would know the next time.
            let mut list = self.sealed()?;
            let known = list.0.len();
            found.secrets.retain(|path| !list.0.contains_key(path));
            for path in found.secrets.drain(..) {
                let file = self.index.files().get(&path).base;
                let base = file.map(|file| file.hash);
                match self.text(base) {
                    // What the project has in the open as a key already may stay one.
                    Ok(before) if is_private_key(&path, &before) => {}
                    Ok(_) => _ = list.0.insert(path, vec![Version { sealed: base, open: base }]),
                    // Nobody knows that now. So it counts as unchanged, and is looked at again.
                    Err(e) => {
                        found.change.set(&path, Entry { base: file, now: file.map(|file| Now { file, stat: None }) });
                        found.left_out.push((path, stays(&e)));
                    }
                }
            }
            if list.0.len() > known {
                self.write_sealed(&list)?;
            }
        }
        // The project has a file under the name of one that stays here.
        let mut other = BTreeSet::new();
        for path in private.values() {
            let (is, new) = (self.index.files().get(path), found.change.get(path));
            // One that could be read, and is the same by now, is a file like any other.
            if !is.is_hiding() || new.now.is_some_and(|now| Some(now.file) == is.base) && !found.left_out.iter().any(|(left_out, _)| left_out == path) {
                continue;
            }
            found.change.remove(path);
            if is.base.is_none() {
                found.change.set(path, Entry::default());
            }
            other.insert(path.clone());
        }
        if !other.is_empty() {
            found.left_out.retain(|(path, _)| !other.contains(path));
            found.left_out.extend(other.into_iter().map(|path| (path, ANOTHER.into())));
            found.left_out.sort();
        }
        if self.index.dirty.all {
            self.index.ignored.clear();
        }
        self.index.ignored.append(&mut found.links);
        self.look_at_waits(&mut found, &private)?;
        self.index.learn(&found.change);
        self.invalidate_read_cache();
        self.contents = found.contents.into_iter().collect();
        self.index.dirty = Dirty::default();
        // What can't be stored is looked at every time, so that it isn't forgotten.
        found.left_out.iter().for_each(|(path, _)| self.index.dirty.add(path, true));
        self.unfit = found.left_out.iter().map(|(path, _)| path.clone()).collect();
        let edits = self.seal(&mut found.left_out)?;
        Ok(Scan { edits, left_out: found.left_out })
    }

    fn sealed(&self) -> Result<List> {
        List::read(&self.own).map_err(|e| disk_error(&self.folder.state, e))
    }

    fn write_sealed(&self, list: &List) -> Result<()> {
        list.write(&self.own).map_err(|e| disk_error(&self.folder.state, e.into()))
    }

    fn tidy(&self, list: &mut List) {
        list.tidy(|path| {
            let Entry { base, now } = self.index.files().get(path);
            // Nobody else hears of those that are only for this person, but what is in them is looked for.
            (base, now.is_some() || self.unfit.contains(path) || is_mine(path))
        });
    }

    /// The files that the project has and this computer can't open. What is here under their names stays as it is.
    pub fn locked(&self) -> Result<Vec<String>> {
        let mut list = self.sealed()?;
        self.tidy(&mut list);
        Ok(list.locked().cloned().collect())
    }

    /// What the snapshot has for a file.
    fn text(&self, hash: Option<Hash>) -> Result<Arc<[u8]>> {
        match hash.zip(self.folder.sealing.as_ref()).map(|(hash, sealing)| (sealing.text)(hash)) {
            None => Ok(Arc::default()),
            // Nothing may be in the open then.
            Some(Err(e)) if e.is("missing_object") => Ok(UNKNOWN.into()),
            Some(text) => text,
        }
    }

    /// The edits, with everything sealed that nobody else may read. What can't be sealed stays here.
    fn seal(&mut self, left_out: &mut Vec<(String, String)>) -> Result<Edits> {
        let (folder, mut edits) = (self.folder, self.index.edits().clone());
        (self.sent, self.unsealed) = Default::default();
        let Some(sealing) = &folder.sealing else { return Ok(edits) };
        let mut list = self.sealed()?;
        let was = list.0.clone();
        self.tidy(&mut list);
        let base = |path: &str| self.index.files().get(path).base.map(|base| base.hash);
        let is_secret = |path: &str| list.0.contains_key(path) || is_env(path) || is_secret(path) && base(path).is_none_or(|hash| hash == Hash::of(b""));
        let mut all: Vec<_> = edits.keys().map(|path| (!is_secret(path), path.clone())).collect();
        all.sort_unstable();
        // A copy is as secret as what it was made from, whatever it is called. Also one of what is sealed just now.
        let (mut hidden, mut keys, mut forget) = (HashMap::<Hash, bool>::new(), None, Dir::default());
        for (path, version) in list.0.iter().flat_map(|(path, versions)| versions.iter().map(move |version| (path, version))) {
            if let Some(open) = version.open.filter(|_| version.sealed != version.open) {
                *hidden.entry(open).or_default() |= is_env(path);
            }
        }
        // What has only moved is what it was, also in the open.
        let gone = edits.iter().filter(|(_, edit)| edit.is_none()).filter_map(|(path, _)| {
            let open = base(path)?;
            Some((open, list.find(path, Some(open)).unwrap_or(Version { sealed: Some(open), open: Some(open) }))).filter(|(_, was)| was.open == Some(open))
        });
        let gone: HashMap<Hash, Version> = gone.collect();
        for (is_other, path) in all {
            if list.is_locked(&path) {
                // Nobody can compare it with what the project has, so from now on it is in the way of that.
                forget.set(&path, Entry::default());
                edits.remove(&path);
                continue;
            }
            let Some(file) = edits[&path].filter(|file| file.kind != Kind::Link && (!is_other || hidden.contains_key(&file.hash))) else { continue };
            // It has changed again, and the next look finds that.
            let Ok(data) = self.read(file.hash) else {
                self.unsealed.insert(path);
                continue;
            };
            let base = base(&path);
            let moved = gone.get(&file.hash).filter(|_| base.is_none());
            if moved.is_some_and(|was| was.sealed == was.open) {
                continue;
            }
            // From a file that was in the open until now, what is there already may stay so. From now on it is in the
            // list, so that no hub that has forgotten everything can say that nothing was there before.
            let before = list.find(&path, base).unwrap_or(Version { sealed: base, open: base });
            list.0.entry(path.clone()).or_insert_with(|| vec![before]);
            let before = moved.unwrap_or(&before).sealed;
            let in_lines = is_env(&path) || hidden.get(&file.hash).is_some_and(|in_lines| *in_lines);
            // First, so that a hub that is away is waited for only once, and not for the text of each.
            let keys = keys.get_or_insert_with(|| (sealing.keys)(true)).as_ref().map_err(Clone::clone);
            match keys.and_then(|keys| keys.seal(in_lines, &data, &self.text(before)?)) {
                Ok(text) => {
                    let hash = Hash::of(&text);
                    if hash != file.hash {
                        *hidden.entry(file.hash).or_default() |= in_lines;
                    }
                    self.contents.insert(hash, text.into());
                    self.sent.insert(path.clone(), hash);
                    edits.insert(path, Some(FileRef { kind: Kind::Sealed, hash }));
                }
                Err(e) => {
                    left_out.push((path.clone(), stays(&e)));
                    self.unsealed.insert(path);
                }
            }
        }
        if list.0 != was {
            self.write_sealed(&list)?;
        }
        edits.retain(|path, _| !self.unsealed.contains(path));
        if !forget.is_empty() {
            self.index.learn(&forget);
            self.invalidate_read_cache();
        }
        Ok(edits)
    }

    /// Opens what is sealed in the answer of the hub: from here on only the list knows that it was. Also
    /// gives what `content` has brought along.
    fn open(&mut self, to: &Move, untold: &BTreeSet<&String>, content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<(Move, Blobs)> {
        let (folder, mut to, mut have) = (self.folder, to.clone(), Blobs::new());
        (self.opened, self.shut) = Default::default();
        let is_sealed = |file: &Option<FileRef>| file.is_some_and(|file| file.kind == Kind::Sealed);
        let Some(sealing) = &folder.sealing else {
            // Nobody here could read it.
            [&mut to.files, &mut to.left_out].into_iter().for_each(|files| files.retain(|_, file| !is_sealed(file)));
            return Ok((to, have));
        };
        let mut list = self.sealed()?;
        let was = list.0.clone();
        // What the hub has taken as it was sent is in the snapshot now.
        let (held_back, sent): (BTreeMap<_, _>, _) = std::mem::take(&mut self.sent).into_iter().partition(|(path, _)| untold.contains(path));
        for (path, hash) in sent {
            if !to.left_out.contains_key(&path) {
                to.files.entry(path).or_insert(Some(FileRef { kind: Kind::Sealed, hash }));
            }
        }
        let mut locked: Vec<_> = list.locked().filter_map(|path| Some((path.clone(), list.0[path].last()?.sealed?))).collect();
        // Only another key opens that, so without one nobody has to be asked again.
        let known = if locked.is_empty() { None } else { Some((sealing.known)()?) };
        if known.is_some() && *folder.tried.lock().unwrap_or_else(PoisonError::into_inner) == known {
            locked.clear();
        }
        let is_ours = |(path, file): (&String, &Option<FileRef>)| is_sealed(file) || list.0.contains_key(path);
        if locked.is_empty() && !to.files.iter().chain(&to.left_out).any(is_ours) {
            return Ok((to, have));
        }
        let keys = (sealing.keys)(false)?;
        // Somebody may have brought the key meanwhile.
        if !keys.is_empty() {
            for (path, hash) in locked {
                to.files.entry(path).or_insert(Some(FileRef { kind: Kind::Sealed, hash }));
            }
        }
        let mut wanted = Vec::new();
        let mut seen = HashSet::new();
        for file in to.files.values().chain(to.left_out.values()).flatten() {
            if file.kind == Kind::Sealed && !self.contents.contains_key(&file.hash) && seen.insert(file.hash) {
                wanted.push(file.hash);
            }
        }
        fetch_all(&wanted, &mut have, content)?;
        let (mut forget, mut way, is_lost) = (Dir::default(), disk::Way::new(self.root.as_fd()), self.tree() == *objects::EMPTY_TREE);
        let stays: BTreeSet<String> = to.left_out.keys().cloned().chain(untold.iter().map(|path| path.to_string())).collect();
        for (path, file) in to.files.iter_mut().chain(&mut to.left_out) {
            let base = self.index.files().get(path).base.map(|base| base.hash);
            let Some(FileRef { kind, hash }) = *file else {
                // Until it is gone, somebody may still edit it. And for a hub that has forgotten everything nothing was there
                // before: but it was, and isn't sent as it is.
                if list.0.contains_key(path) && !(is_lost && stays.contains(path)) {
                    list.set(path, base, Some(Version::NOTHING));
                }
                continue;
            };
            if kind != Kind::Sealed {
                if list.0.contains_key(path) {
                    // A key that turns out to have been in the open all along is a file like any other.
                    let is_one = is_env(path) || !held_back.contains_key(path);
                    list.set(path, base, is_one.then_some(Version { sealed: Some(hash), open: Some(hash) }));
                }
                continue;
            }
            let text = self.contents.get(&hash).or_else(|| have.get(&hash)).ok_or_else(|| objects::missing("File content", hash))?;
            let here = way.to(path).ok().flatten().and_then(|(dir, name)| disk::read(dir, name).ok().flatten()).map(|(_, data)| data);
            let open = keys.open(text, &here.unwrap_or_default()).ok().map(|data| {
                let open = Hash::of(&data);
                self.opened.insert(open, data.into());
                open
            });
            list.set(path, base, Some(Version { sealed: Some(hash), open }));
            match open {
                Some(hash) => {
                    self.shut.insert(path.clone());
                    *file = Some(FileRef { kind: Kind::File, hash });
                }
                // Then it is as if the project didn't have it. Whatever lies here stays, and is never sent.
                None if stays.contains(path) => forget.set(path, Entry::default()),
                // What lies here is known, and as soon as this can be opened, it comes as always.
                None => {}
            }
        }
        [&mut to.files, &mut to.left_out].into_iter().for_each(|files| files.retain(|_, file| !is_sealed(file)));
        *folder.tried.lock().unwrap_or_else(PoisonError::into_inner) = known;
        if list.0 != was {
            self.write_sealed(&list)?;
        }
        self.index.learn(&forget);
        self.invalidate_read_cache();
        Ok((to, have))
    }

    /// The content of an edited file, exactly as the last scan saw it. Fails with `changed` if that
    /// is no longer there.
    pub fn read(&self, hash: Hash) -> Result<Arc<[u8]>> {
        if let Some(data) = self.contents.get(&hash) {
            return Ok(data.clone());
        }
        let mut cache = self.read_cache.borrow_mut();
        let ReadCache { by_hash, way } = &mut *cache;
        let place = self.index.place;
        let map = match by_hash {
            Some((cached_place, map)) if *cached_place == place => &*map,
            slot => {
                way.forget();
                let edits = self.index.edits();
                let mut map: HashMap<Hash, ((Kind, Box<str>), Vec<(Kind, Box<str>)>)> = HashMap::with_capacity(edits.len());
                for (path, file) in edits {
                    if let Some(file) = file {
                        let item = (file.kind, path.as_str().into());
                        match map.entry(file.hash) {
                            MapEntry::Vacant(entry) => { entry.insert((item, Vec::new())); }
                            MapEntry::Occupied(mut entry) => entry.get_mut().1.push(item),
                        }
                    }
                }
                &slot.insert((place, map)).1
            }
        };
        if let Some((first, rest)) = map.get(&hash) {
            let root = self.root.as_fd();
            for (kind, path) in std::iter::once(first).chain(rest) {
                let reused = way.shares(path);
                if let Ok(Some((dir, name))) = way.to(root, path)
                    && let Ok(Some(data)) = disk::read_blob(dir, name, *kind, hash)
                {
                    return Ok(data.into());
                }
                // A cached parent directory may have been replaced; retry once from root.
                if reused {
                    way.forget();
                    if let Ok(Some((dir, name))) = way.to(root, path)
                        && let Ok(Some(data)) = disk::read_blob(dir, name, *kind, hash)
                    {
                        return Ok(data.into());
                    }
                }
            }
        }
        fail!("changed", "A file has changed since the last scan.")
    }

    /// Gives as many of these contents as are in here, one after the other, and takes them off the list.
    pub fn give(&self, wanted: &mut HashSet<Hash>, take: &mut dyn FnMut(Hash, Arc<[u8]>) -> Result<()>) -> Result<()> {
        if wanted.is_empty() {
            return Ok(());
        }
        if !self.contents.is_empty() {
            let cached: Vec<Hash> = if wanted.len() <= self.contents.len() {
                wanted.iter().copied().filter(|hash| self.contents.contains_key(hash)).collect()
            } else {
                self.contents.keys().copied().filter(|hash| wanted.contains(hash)).collect()
            };
            for hash in cached {
                if let Some(data) = self.contents.get(&hash) && wanted.remove(&hash) {
                    take(hash, data.clone())?;
                }
            }
            if wanted.is_empty() {
                return Ok(());
            }
        }
        let mut paths = vec![];
        self.index.files().walk(&mut |path, entry| {
            if let Some(file) = entry.now.map(|now| now.file) && wanted.contains(&file.hash) {
                paths.push((path.to_string(), file.hash));
            }
        });
        if paths.is_empty() {
            return Ok(());
        }
        let mut way = disk::Way::new(self.root.as_fd());
        for (path, expected) in paths {
            if wanted.is_empty() {
                break;
            }
            if !wanted.contains(&expected) {
                continue;
            }
            if let Ok(Some((dir, name))) = way.to(&path)
                && let Ok(Some((file, data))) = disk::read(dir, name)
                && wanted.remove(&file.hash)
            {
                take(file.hash, data.into())?;
            }
        }
        Ok(())
    }

    /// Puts in place what the hub answered to the edits of the last scan. `content` gets a
    /// list of what is needed, in order, and gives as much as it likes, but at least the first of
    /// it. The hub hasn't heard of the edits in `untold`, so they stay edits.
    pub fn put(&mut self, to: &Move, untold: &[String], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        self.invalidate_read_cache();
        // A hub could be anybody's, and it must not write outside of the directory.
        to.files.keys().chain(to.left_out.keys()).try_for_each(|path| check_path(path))?;
        let unsealed = std::mem::take(&mut self.unsealed);
        let untold: BTreeSet<&String> = untold.iter().chain(&unsealed).collect();
        let step = |(path, after): (&String, &Option<FileRef>)| Step { path: path.clone(), after: *after };
        // To the index what waits is what the hub has, and that is sealed.
        let waiting: Vec<Step> = to.left_out.iter().filter(|(path, file)| self.is_waiting(path, **file)).map(step).collect();
        let (to, mut have) = self.open(to, &untold, content)?;
        // What the directory has as it should be, without having offered it.
        let is_done = |path: &str, after: Option<FileRef>| { let is = self.index.files().get(path); after.is_some() && is.base == after && is.edit().is_none() };
        let mut steps: Vec<Step> = to.files.iter().filter(|(path, after)| !untold.contains(path) && !is_done(path, **after) && !self.is_open_already(path, **after)).map(step).collect();
        let mut left_out: Vec<Step> = to.left_out.iter().map(step).collect();
        let waits: BTreeSet<&str> = waiting.iter().map(|step| step.path.as_str()).collect();
        left_out.extend(untold.iter().filter(|path| !waits.contains(path.as_str())).map(|path| Step { path: path.to_string(), after: to.files.get(*path).or(to.left_out.get(*path)).copied().unwrap_or(self.index.files().get(path).base) }));
        left_out.extend(waiting);
        // What can't be read isn't what the hub thinks it is, so nobody may write over it.
        let mut way = disk::Way::new(self.root.as_fd());
        let mut is_unread = |path: &str| {
            let known = self.index.files().get(path).now.map(|now| now.file);
            self.unfit.contains(path) && known.is_some() && put::read_at(&mut way, path).ok() != Some(known)
        };
        // Neither does anybody write two values between markers into the file that a person's product runs with.
        let is_torn = |step: &Step| self.folder.is_persons && step.after.and_then(|file| self.opened.get(&file.hash)).is_some_and(|data| has_markers(data));
        let unread: Vec<Step> = steps.extract_if(.., |step| is_unread(&step.path) || is_torn(step)).collect();
        if !unread.is_empty() {
            let mut change = Dir::default();
            for Step { path, .. } in &unread {
                change.set(path, Entry::hiding(self.index.files().get(path).base));
            }
            private::add(&self.own, &unread.iter().map(|step| step.path.clone()).collect::<Vec<_>>()).map_err(|e| disk_error(&self.folder.state, e.into()))?;
            self.index.learn(&change);
            self.invalidate_read_cache();
            left_out.extend(unread);
        }
        // Nobody has looked yet at what is there instead.
        left_out.iter().for_each(|step| self.index.dirty.add(&step.path, true));
        let opened = std::mem::take(&mut self.opened);
        self.go(Place::new(to.tree, to.workspace), steps, &left_out, &mut |wanted| {
            provide_content(wanted, &mut have, &opened, content)
        })
    }

    /// Another text in the project, and still the same file here.
    fn is_open_already(&self, path: &str, after: Option<FileRef>) -> bool {
        let now = self.index.files().get(path).now.map(|now| now.file.hash);
        after.is_some_and(|after| self.opened.contains_key(&after.hash) && now == Some(after.hash))
    }

    /// Makes the directory hold exactly a snapshot, for places where nobody works: edits are thrown
    /// away. Ignored files stay, so what was installed or built before is still there.
    pub fn fill(&mut self, origin: &dyn Origin, tree: Hash) -> Result<()> {
        // Whether the origin knows what is here. It doesn't know the snapshot any more, or never had a file as it was
        // put here: only what can be read of a sealed one.
        let mut is_known = true;
        for _ in 0..5 {
            let Scan { edits, left_out } = self.scan(None)?;
            if !left_out.is_empty() {
                // It would count as unchanged. Nobody needs it here, so it goes.
                self.invalidate_read_cache();
                left_out.iter().for_each(|(path, _)| force_away(&self.root, path));
                self.invalidate_read_cache();
                continue;
            }
            let mut target = Edits::new();
            let known = if is_known { origin.between(self.tree(), tree) } else { Err(objects::missing("Snapshot", self.tree())) };
            let (new, mut have) = match known {
                Err(e) if e.is("missing_object") => {
                    is_known = false;
                    self.index.files().walk(&mut |path, _| _ = target.insert(path.into(), None));
                    origin.between(*objects::EMPTY_TREE, tree)?
                }
                known => {
                    target.extend(edits.into_keys().map(|path| { let base = self.index.files().get(&path).base; (path, base) }));
                    known?
                }
            };
            target.extend(new);
            // Whoever has no key gets what everybody can read.
            let mut sealed_missing = Vec::new();
            let mut seen_sealed = HashSet::new();
            for file in target.values().flatten() {
                if file.kind == Kind::Sealed && !have.contains_key(&file.hash) && seen_sealed.insert(file.hash) {
                    sealed_missing.push(file.hash);
                }
            }
            fetch_all(&sealed_missing, &mut have, &mut |wanted| origin.contents(wanted))?;
            let mut open = Blobs::new();
            for file in target.values_mut() {
                let Some(sealed) = file.filter(|file| file.kind == Kind::Sealed) else { continue };
                let text = have.get(&sealed.hash).ok_or_else(|| objects::missing("File content", sealed.hash))?;
                *file = in_the_open(text).map(|text| {
                    let hash = Hash::of(&text);
                    open.insert(hash, text.into());
                    FileRef { kind: Kind::File, hash }
                });
            }
            target.retain(|path, file| self.index.files().get(path).now.map(|now| now.file) != *file);
            let steps = target.into_iter().map(|(path, after)| Step { path, after }).collect();
            let done = self.go(Place::new(tree, None), steps, &[], &mut |next| {
                provide_content(next, &mut have, &open, &mut |wanted| origin.contents(wanted))
            });
            match done {
                Err(e) if e.is("missing_object") && is_known => is_known = false,
                done => if let Put::Done { .. } = done? {
                    return Ok(());
                },
            }
        }
        fail!("busy", "Something keeps writing files in {}.", self.root().display())
    }

    /// Forgets which snapshot the directory holds, for a hub that doesn't know it: from now on every
    /// file is an edit of an empty directory. It is still for the same work. The hub won't hear of the edits in
    /// `untold`.
    pub fn start_over(&mut self, untold: &[String]) -> Result<()> {
        let mut change = Dir::default();
        // Whatever nobody can offer, or it would look as if somebody had deleted it. If a directory can't be read, that
        // is all below it.
        let stays = |path: &str| self.unfit.contains(path) || path.match_indices('/').any(|(end, _)| self.unfit.contains(&path[..end]));
        let untold: BTreeSet<&str> = untold.iter().chain(&self.unsealed).chain(self.waits.keys()).map(String::as_str).collect();
        self.index.files().walk(&mut |path, entry| change.set(path, Entry { base: entry.base.filter(|_| entry.is_hiding() || untold.contains(path) || stays(path)), ..*entry }));
        let place = Place::new(*objects::EMPTY_TREE, self.workspace());
        self.invalidate_read_cache();
        self.index.commit(place, None, &change).map_err(|e| disk_error(&self.folder.state, e))
    }

    fn go(&mut self, place: Place, steps: Vec<Step>, left_out: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        self.invalidate_read_cache();
        let is_there = (place.tree, place.workspace) == (self.index.place.tree, self.index.place.workspace);
        if steps.is_empty() && left_out.is_empty() && is_there && self.index.edits().is_empty() {
            return Ok(Put::Done { kept: self.kept.take() });
        }
        self.moving(|mover| mover.go(place, steps, left_out, content))
    }

    fn repair(&mut self) -> Result<()> {
        if self.index.intent.is_some() { self.moving(|mover| mover.repair()) } else { Ok(()) }
    }

    fn moving<T>(&mut self, run: impl FnOnce(&mut Mover) -> Result<T>) -> Result<T> {
        self.invalidate_read_cache();
        let Folder { root: root_path, state, other, is_persons, sealing, .. } = self.folder;
        let result = put::open(&self.own).and_then(|(waiting, new)| run(&mut Mover {
            index: &mut self.index, root: self.root.as_fd(), state, own: &self.own, other: other.as_deref(), is_persons: *is_persons, waits: &self.waits, seals: sealing.is_some(), shut: &self.shut, kept: &mut self.kept, waiting: waiting.as_fd(), new: new.as_fd(), made: vec![], hides: false, whole: None,
        })).map_err(|e| disk_error(root_path, e));
        self.invalidate_read_cache();
        result
    }
}

/// A text that says of nothing whether it was in the open.
const UNKNOWN: &[u8] = b"sealed:";

/// Fetches every hash in `wanted` not yet in `have`, batching up to `FETCH_WINDOW` hashes per call.
fn fetch_all(wanted: &[Hash], have: &mut Blobs, fetch: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<()> {
    let mut idx = 0;
    while idx < wanted.len() {
        if have.contains_key(&wanted[idx]) {
            idx += 1;
            continue;
        }
        let expected = wanted[idx];
        let window = &wanted[idx..wanted.len().min(idx + put::FETCH_WINDOW)];
        let fetched = if have.is_empty() {
            fetch(window)?
        } else {
            let missing: Vec<Hash> = window.iter().copied().filter(|hash| !have.contains_key(hash)).collect();
            fetch(&missing)?
        };
        if !fetched.contains_key(&expected) {
            return Err(objects::missing("File content", expected));
        }
        have.extend(fetched);
        idx += 1;
    }
    Ok(())
}

/// Serves `wanted` from pre-loaded `have` and decrypted `opened` blobs without cloning `opened`,
/// discarding `have`, filtering unbounded tails, or passing any `opened` hash to `fetch`.
fn provide_content(wanted: &[Hash], have: &mut Blobs, opened: &Blobs, fetch: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Blobs> {
    let Some(&first) = wanted.first() else { return Ok(Blobs::new()) };
    if opened.contains_key(&first) {
        let mut out = std::mem::take(have);
        for &hash in wanted.iter().take(put::FETCH_WINDOW) {
            if let Some(data) = opened.get(&hash) {
                out.entry(hash).or_insert_with(|| data.clone());
            } else if !out.contains_key(&hash) {
                break;
            }
        }
        return Ok(out);
    }
    if have.contains_key(&first) {
        return Ok(std::mem::take(have));
    }
    if opened.is_empty() && have.is_empty() {
        return fetch(&wanted[..wanted.len().min(put::FETCH_WINDOW)]);
    }
    // Nobody hears of what was opened, not even by its hash.
    let mut seen = HashSet::new();
    let missing: Vec<Hash> = wanted.iter().take(put::FETCH_WINDOW).copied().filter(|hash| !opened.contains_key(hash) && !have.contains_key(hash) && seen.insert(*hash)).collect();
    let fetched = fetch(&missing)?;
    if have.is_empty() {
        return Ok(fetched);
    }
    have.extend(fetched);
    Ok(std::mem::take(have))
}

const ANOTHER: &str = "stays as it is on this computer, and the project has another version of it; to share this one, delete its line in .knujia/desk/private";

/// Removes something that can't be read. If there is more of that below it, the next scan finds it.
fn force_away(root: &OwnedFd, path: &str) {
    if let Ok(Some((dir, name))) = disk::Way::new(root.as_fd()).to(path) {
        _ = disk::open_up(dir);
        _ = disk::remove_all(dir, name);
    }
}

/// Removes a file or directory that somebody else may have made, whatever is in it. It may still be
/// there after this, if somebody writes in it.
pub fn remove_all(path: &Path) {
    if let (Some(above), Some(name)) = (path.parent(), path.file_name())
        && let Ok(above) = rustix::fs::open(above, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, rustix::fs::Mode::empty())
    {
        _ = disk::remove_all(above.as_fd(), name);
    }
}

/// A link would have us change files somewhere else.
fn no_directory(dir: &Path, why: Errno) -> Error {
    match why {
        Errno::LOOP | Errno::NOTDIR => err!("not_a_directory", "{} is a link or a file. It has to be a directory, or files somewhere else would be changed.", dir.display())
            .status(409)
            .next("Move it away or delete it, then do the same again."),
        e => disk_error(dir, e.into()),
    }
}

/// Why nobody else gets a file with secrets yet.
fn stays(why: &Error) -> String {
    format!("stays on this computer. {} {}", why.message, why.next.join(" ")).trim_end().into()
}

/// Says what is wrong with the disk in a way that can be acted on.
fn disk_error(at: &Path, error: Error) -> Error {
    if !error.is("internal") {
        return error;
    }
    let message = error.message.trim_end_matches('.');
    err!("disk", "Files in {} can't be written: {message}.", at.display())
        .status(500)
        .next("Make room or give yourself the rights, then do the same again. No edit is lost.")
}

/// Every change to the disk goes through here first, so that a test can let the process die at each
/// of them, or somebody else edit a file.
#[cfg(not(test))]
fn step() -> Result<()> {
    knujia_core::plug::moment();
    Ok(())
}
#[cfg(test)]
use tests::step;

#[cfg(test)]
mod pipeline_tests {
    use super::*;
    use knujia_core::objects::{Draft, MemoryStore};
    use knujia_core::sealed::Keys;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingOrigin<'a> {
        store: &'a MemoryStore,
        calls: AtomicUsize,
        returned: AtomicUsize,
        asked: Mutex<Vec<Hash>>,
    }

    impl<'a> CountingOrigin<'a> {
        fn new(store: &'a MemoryStore) -> Self {
            Self { store, calls: AtomicUsize::new(0), returned: AtomicUsize::new(0), asked: Mutex::default() }
        }
    }

    impl Origin for CountingOrigin<'_> {
        fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)> {
            self.store.between(from, to)
        }

        fn contents(&self, wanted: &[Hash]) -> Result<Blobs> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.asked.lock().unwrap().extend_from_slice(wanted);
            let blobs = self.store.contents(wanted)?;
            self.returned.fetch_add(blobs.len(), Ordering::Relaxed);
            Ok(blobs)
        }
    }

    fn build_snapshot(store: &mut MemoryStore, entries: &[(String, Kind, Vec<u8>)]) -> Hash {
        let mut draft = Draft::new(&*store);
        let mut edits = Edits::new();
        for (path, kind, data) in entries {
            let hash = draft.put_blob(data.as_slice());
            edits.insert(path.clone(), Some(FileRef { kind: *kind, hash }));
        }
        let applied = draft.apply(*objects::EMPTY_TREE, &edits).unwrap();
        assert!(applied.collisions.is_empty(), "{:?}", applied.collisions);
        let new = draft.new;
        store.keep(new);
        applied.tree
    }

    fn median_ms(times: &mut [f64]) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    #[test]
    fn sealed_opened_hashes_are_never_passed_to_content_in_put() {
        let keys = Keys::new(&[[7; 32]]);
        let key_name = keys.newest().unwrap().to_string();
        let plain_a = b"PORT=3000\nAPI_KEY=secret_alpha_123456\n".to_vec();
        let plain_b = b"PORT=4000\nDB_PASS=secret_beta_789012\n".to_vec();
        let sealed_a = keys.seal(true, &plain_a, b"").unwrap();
        let sealed_b = keys.seal(true, &plain_b, b"").unwrap();
        let open_hash_a = Hash::of(&plain_a);
        let open_hash_b = Hash::of(&plain_b);
        let sealed_hash_a = Hash::of(&sealed_a);
        let sealed_hash_b = Hash::of(&sealed_b);

        let mut store = MemoryStore::default();
        let mut entries = vec![
            (".env".to_string(), Kind::Sealed, sealed_a.clone()),
            ("m/mid.env".to_string(), Kind::Sealed, sealed_b.clone()),
            // A non-sealed file whose plaintext hash collides with an opened secret stays local too.
            ("z/same_as_open.txt".to_string(), Kind::File, plain_a.clone()),
            ("z/tail.env".to_string(), Kind::Sealed, sealed_a.clone()),
        ];
        for i in 0..40 {
            entries.push((format!("dir/{i:02}/file.txt"), Kind::File, format!("regular-{i}").into_bytes()));
        }
        let tree = build_snapshot(&mut store, &entries);
        let store = Arc::new(store);
        let files: Edits = objects::diff_trees(&*store, *objects::EMPTY_TREE, tree).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let to = Move { workspace: Some(WorkspaceId(1)), tree, on: None, files, left_out: Edits::new() };

        let dir = tempfile::tempdir().unwrap();
        let store_for_text = store.clone();
        let key_name_clone = key_name.clone();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap().sealing(Sealing {
            keys: Box::new(move |_| Ok(Keys::new(&[[7; 32]]).of(vec![key_name_clone.clone()]))),
            known: Box::new(move || Ok(vec![key_name.clone()])),
            text: Box::new(move |hash| store_for_text.blob(hash)),
        });
        let mut locked = folder.lock(Duration::ZERO).unwrap();

        let mut asked = Vec::new();
        let result = locked.put(&to, &[], &mut |wanted| {
            asked.extend_from_slice(wanted);
            let mut out = Blobs::new();
            for &h in wanted.iter().take(4) {
                out.insert(h, store.blob(h)?);
            }
            Ok(out)
        }).unwrap();
        assert_eq!(result, Put::Done { kept: None });
        assert!(!asked.contains(&open_hash_a), "opened plaintext hash leaked to content callback");
        assert!(!asked.contains(&open_hash_b), "opened plaintext hash leaked to content callback");
        assert!(asked.contains(&sealed_hash_a));
        assert!(asked.contains(&sealed_hash_b));
        assert_eq!(fs::read(dir.path().join(".env")).unwrap(), plain_a);
        assert_eq!(fs::metadata(dir.path().join(".env")).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(dir.path().join("m/mid.env")).unwrap(), plain_b);
        assert_eq!(fs::read(dir.path().join("z/tail.env")).unwrap(), plain_a);
        assert_eq!(fs::read(dir.path().join("z/same_as_open.txt")).unwrap(), plain_a);
        assert_eq!(fs::read(dir.path().join("dir/39/file.txt")).unwrap(), b"regular-39");
    }

    #[test]
    fn sealed_in_the_open_hashes_are_never_passed_to_origin_in_fill() {
        let keys = Keys::new(&[[9; 32]]);
        let sealed_public = keys.seal(true, b"VITE_PORT=8080\nSECRET=hunter_alpha_999\n", b"").unwrap();
        let sealed_private_only = keys.seal(true, b"ONLY_SECRET=hunter_beta_888\n", b"").unwrap();
        let open_public = in_the_open(&sealed_public).unwrap();
        let open_public_hash = Hash::of(&open_public);

        let mut store = MemoryStore::default();
        let mut entries = vec![
            (".env".to_string(), Kind::Sealed, sealed_public.clone()),
            ("sub/dup.env".to_string(), Kind::Sealed, sealed_public.clone()),
            ("sub/hidden.env".to_string(), Kind::Sealed, sealed_private_only),
        ];
        for i in 0..30 {
            entries.push((format!("src/f{i:02}.txt"), Kind::File, format!("body-{i}").into_bytes()));
        }
        let tree = build_snapshot(&mut store, &entries);
        let origin = CountingOrigin::new(&store);

        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        folder.lock(Duration::ZERO).unwrap().fill(&origin, tree).unwrap();

        let asked = origin.asked.lock().unwrap();
        assert!(!asked.contains(&open_public_hash), "in-the-open hash leaked to origin.contents");
        assert_eq!(fs::read(dir.path().join(".env")).unwrap(), b"VITE_PORT=8080\n");
        assert_eq!(fs::read(dir.path().join("sub/dup.env")).unwrap(), b"VITE_PORT=8080\n");
        assert!(!dir.path().join("sub/hidden.env").exists());
        assert_eq!(fs::read(dir.path().join("src/f29.txt")).unwrap(), b"body-29");
    }

    #[test]
    fn duplicate_hashes_across_files_and_small_batches_are_written_correctly() {
        let mut store = MemoryStore::default();
        let dup_a = b"shared-payload-alpha".to_vec();
        let dup_b = b"shared-payload-beta".to_vec();
        let mut entries = Vec::new();
        for i in 0..120 {
            let (kind, data) = match i % 5 {
                0 => (Kind::File, dup_a.clone()),
                2 => (Kind::Executable, dup_b.clone()),
                _ => (Kind::File, format!("unique-{i}").into_bytes()),
            };
            entries.push((format!("d{}/f{i:03}.txt", i % 6), kind, data));
        }
        let tree = build_snapshot(&mut store, &entries);
        let files: Edits = objects::diff_trees(&store, *objects::EMPTY_TREE, tree).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let to = Move { workspace: Some(WorkspaceId(2)), tree, on: None, files, left_out: Edits::new() };

        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        let mut call = 0usize;
        let result = locked.put(&to, &[], &mut |wanted| {
            call += 1;
            let take = (call % 3) + 1;
            let mut out = Blobs::new();
            for &h in wanted.iter().take(take) {
                out.insert(h, store.blob(h)?);
            }
            Ok(out)
        }).unwrap();
        assert_eq!(result, Put::Done { kept: None });
        for (path, kind, data) in &entries {
            let full = dir.path().join(path);
            assert_eq!(fs::read(&full).unwrap(), *data, "{path}");
            let is_exec = fs::metadata(&full).unwrap().mode() & 0o100 != 0;
            assert_eq!(is_exec, *kind == Kind::Executable, "{path}");
        }
    }

    #[test]
    fn missing_first_blob_returns_missing_object_error() {
        let mut store = MemoryStore::default();
        let entries = vec![
            ("a.txt".to_string(), Kind::File, b"first".to_vec()),
            ("b.txt".to_string(), Kind::File, b"second".to_vec()),
        ];
        let tree = build_snapshot(&mut store, &entries);
        let files: Edits = objects::diff_trees(&store, *objects::EMPTY_TREE, tree).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let hash_a = files["a.txt"].unwrap().hash;
        let hash_b = files["b.txt"].unwrap().hash;
        let to = Move { workspace: Some(WorkspaceId(3)), tree, on: None, files, left_out: Edits::new() };

        // Empty map returned -> exact missing_object error for wanted[0].
        let expected_err = objects::missing("File content", hash_a);
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let err = folder.lock(Duration::ZERO).unwrap().put(&to, &[], &mut |_| Ok(Blobs::new())).unwrap_err();
        assert!(err.is("missing_object"), "{err:?}");
        assert_eq!(err.message, expected_err.message);

        // Map containing only another hash (missing wanted[0]) -> exact same error.
        let dir2 = tempfile::tempdir().unwrap();
        let folder2 = Folder::open(dir2.path(), dir2.path().join(".knujia")).unwrap();
        let blob_b = store.blob(hash_b).unwrap();
        let err2 = folder2.lock(Duration::ZERO).unwrap().put(&to, &[], &mut |_| Ok([(hash_b, blob_b.clone())].into())).unwrap_err();
        assert!(err2.is("missing_object"), "{err2:?}");
        assert_eq!(err2.message, expected_err.message);

        // Origin::contents on Source: missing wanted[0] errors; missing wanted[1] still returns wanted[0].
        let unknown = Hash::of(b"never-stored-anywhere");
        let err_origin = store.contents(&[unknown, hash_a]).unwrap_err();
        assert!(err_origin.is("missing_object"), "{err_origin:?}");
        let partial = store.contents(&[hash_a, unknown]).unwrap();
        assert_eq!(partial.get(&hash_a).map(|b| &**b), Some(&b"first"[..]));
    }

    #[test]
    fn place_handles_existing_dirs_missing_parents_and_blocking_entries() {
        let mut store = MemoryStore::default();
        // Step 1: create initial existing nested dirs and a .gitignore for untracked blockers.
        let initial = vec![
            (".gitignore".to_string(), Kind::File, b"blocked_file\nblocked_link\n".to_vec()),
            ("a/b/c/d/seed.txt".to_string(), Kind::File, b"seed".to_vec()),
        ];
        let t1 = build_snapshot(&mut store, &initial);
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        {
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            let files: Edits = objects::diff_trees(&store, *objects::EMPTY_TREE, t1).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
            let to = Move { workspace: Some(WorkspaceId(4)), tree: t1, on: None, files, left_out: Edits::new() };
            assert_eq!(locked.put(&to, &[], &mut |w| store.contents(w)).unwrap(), Put::Done { kept: None });
        }

        // Put ignored regular file and ignored symlink where ancestor directories will need to be created.
        fs::write(dir.path().join("blocked_file"), b"ignored-blocker").unwrap();
        symlink("nowhere", dir.path().join("blocked_link")).unwrap();

        // Step 2: add files into existing 4-level dir, brand-new nested dir, and behind both blockers.
        let mut second = initial.clone();
        second.extend([
            ("a/b/c/d/f1.txt".to_string(), Kind::File, b"one".to_vec()),
            ("a/b/c/d/f2.txt".to_string(), Kind::File, b"two".to_vec()),
            ("a/b/c/d/f3.txt".to_string(), Kind::File, b"three".to_vec()),
            ("x/y/z/new1.txt".to_string(), Kind::File, b"new1".to_vec()),
            ("x/y/z/new2.txt".to_string(), Kind::File, b"new2".to_vec()),
            ("blocked_file/sub/ok.txt".to_string(), Kind::File, b"past-file".to_vec()),
            ("blocked_link/sub/ok.txt".to_string(), Kind::File, b"past-link".to_vec()),
        ]);
        let t2 = build_snapshot(&mut store, &second);
        {
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            locked.scan(None).unwrap();
            let files: Edits = objects::diff_trees(&store, t1, t2).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
            let to = Move { workspace: Some(WorkspaceId(4)), tree: t2, on: None, files, left_out: Edits::new() };
            let res = locked.put(&to, &[], &mut |w| store.contents(w)).unwrap();
            assert!(matches!(res, Put::Done { kept: Some(_) }), "{res:?}");
        }
        assert_eq!(fs::read(dir.path().join("a/b/c/d/f3.txt")).unwrap(), b"three");
        assert_eq!(fs::read(dir.path().join("x/y/z/new2.txt")).unwrap(), b"new2");
        assert_eq!(fs::read(dir.path().join("blocked_file/sub/ok.txt")).unwrap(), b"past-file");
        assert_eq!(fs::read(dir.path().join("blocked_link/sub/ok.txt")).unwrap(), b"past-link");

        // Step 3: unignored edited file blocking an ancestor must return Put::Changed and keep the edit.
        fs::write(dir.path().join("edited_blocker"), b"precious").unwrap();
        let mut third = second;
        third.push(("edited_blocker/sub/file.txt".to_string(), Kind::File, b"new".to_vec()));
        let t3 = build_snapshot(&mut store, &third);
        {
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            let files: Edits = objects::diff_trees(&store, t2, t3).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
            let to = Move { workspace: Some(WorkspaceId(4)), tree: t3, on: None, files, left_out: Edits::new() };
            assert_eq!(locked.put(&to, &[], &mut |w| store.contents(w)).unwrap(), Put::Changed);
        }
        assert_eq!(fs::read(dir.path().join("edited_blocker")).unwrap(), b"precious");
    }

    #[test]
    fn origin_for_source_batches_blobs_and_stops_on_later_error() {
        let mut store = MemoryStore::default();
        let mut entries = Vec::new();
        for i in 0..10 {
            entries.push((format!("f{i}.txt"), Kind::File, format!("payload-{i}").into_bytes()));
        }
        let tree = build_snapshot(&mut store, &entries);
        let hashes: Vec<Hash> = objects::diff_trees(&store, *objects::EMPTY_TREE, tree)
            .unwrap()
            .into_iter()
            .filter_map(|d| Some(d.after?.hash))
            .collect();

        // Empty slice never panics.
        assert!(store.contents(&[]).unwrap().is_empty());

        // Normal batch returns all unique blobs in a single call.
        let batch = store.contents(&hashes).unwrap();
        assert_eq!(batch.len(), 10);

        // Missing hash at index 3 stops early without erroring, returning indices 0..3.
        let unknown = Hash::of(b"missing-mid-blob");
        let mut with_gap = hashes[..3].to_vec();
        with_gap.push(unknown);
        with_gap.extend_from_slice(&hashes[3..]);
        let partial = store.contents(&with_gap).unwrap();
        assert_eq!(partial.len(), 3);
        assert!(!partial.contains_key(&unknown));

        // Missing hash at index 0 propagates missing_object immediately.
        let err = store.contents(&[unknown, hashes[0]]).unwrap_err();
        assert!(err.is("missing_object"), "{err:?}");
    }

    #[test]
    fn fill_fetches_multiple_sealed_files_in_batches() {
        let keys = Keys::new(&[[11; 32]]);
        let mut store = MemoryStore::default();
        let mut entries = Vec::new();
        for i in 0..25 {
            let sealed = keys.seal(true, format!("VITE_ID={i}\nSECRET=hunter_batch_{i:02}_xyz\n").as_bytes(), b"").unwrap();
            entries.push((format!("s{i:02}.env"), Kind::Sealed, sealed));
        }
        for i in 0..20 {
            entries.push((format!("r{i:02}.txt"), Kind::File, format!("plain-{i}").into_bytes()));
        }
        let tree = build_snapshot(&mut store, &entries);

        // Full local origin: 1 batched call for all 25 sealed files + 1 batched call for all 20 regular files.
        let origin = CountingOrigin::new(&store);
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        folder.lock(Duration::ZERO).unwrap().fill(&origin, tree).unwrap();
        assert_eq!(origin.calls.load(Ordering::Relaxed), 2);
        assert_eq!(fs::read(dir.path().join("s00.env")).unwrap(), b"VITE_ID=0\n");
        assert_eq!(fs::read(dir.path().join("s24.env")).unwrap(), b"VITE_ID=24\n");

        // Partial-batch origin (cap 7 blobs per call): ceil(25/7) = 4 sealed calls + ceil(20/7) = 3 regular calls = 7.
        struct PartialOrigin<'a> {
            store: &'a MemoryStore,
            cap: usize,
            calls: AtomicUsize,
        }
        impl Origin for PartialOrigin<'_> {
            fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)> {
                self.store.between(from, to)
            }
            fn contents(&self, wanted: &[Hash]) -> Result<Blobs> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                let mut out = Blobs::new();
                for &h in wanted.iter().take(self.cap) {
                    out.insert(h, self.store.blob(h)?);
                }
                Ok(out)
            }
        }
        let partial = PartialOrigin { store: &store, cap: 7, calls: AtomicUsize::new(0) };
        let dir2 = tempfile::tempdir().unwrap();
        let folder2 = Folder::open(dir2.path(), dir2.path().join(".knujia")).unwrap();
        folder2.lock(Duration::ZERO).unwrap().fill(&partial, tree).unwrap();
        assert_eq!(partial.calls.load(Ordering::Relaxed), 7);
        assert_eq!(fs::read(dir2.path().join("s12.env")).unwrap(), b"VITE_ID=12\n");
        assert_eq!(fs::read(dir2.path().join("r19.txt")).unwrap(), b"plain-19");
    }

    #[test]
    fn mover_write_preserves_preloaded_have_across_misses_and_keeps_duplicates() {
        let mut store = MemoryStore::default();
        let shared = b"reused-across-entire-checkout".to_vec();
        let mut entries = Vec::new();
        for i in 0..300 {
            let data = if i == 0 || i == 150 || i == 299 { shared.clone() } else { format!("body-{i:04}").into_bytes() };
            entries.push((format!("d{}/f{i:04}.txt", i % 5), Kind::File, data));
        }
        let tree = build_snapshot(&mut store, &entries);
        let files: Edits = objects::diff_trees(&store, *objects::EMPTY_TREE, tree).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let ordered_hashes: Vec<Hash> = files.values().flatten().map(|f| f.hash).collect();
        let missing_a = ordered_hashes[50];
        let missing_b = ordered_hashes[220];

        // First call hands over every blob except two scattered misses; subsequent misses must ask
        // ONLY for those two hashes and never re-request any already-loaded blob.
        let mut preloaded: Blobs = ordered_hashes
            .iter()
            .copied()
            .filter(|&h| h != missing_a && h != missing_b)
            .map(|h| (h, store.blob(h).unwrap()))
            .collect();
        let mut calls = 0usize;
        let mut asked_after_preload = Vec::new();

        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let to = Move { workspace: Some(WorkspaceId(9)), tree, on: None, files, left_out: Edits::new() };
        let res = folder.lock(Duration::ZERO).unwrap().put(&to, &[], &mut |wanted| {
            calls += 1;
            if calls == 1 {
                return Ok(std::mem::take(&mut preloaded));
            }
            asked_after_preload.extend_from_slice(wanted);
            Ok([(wanted[0], store.blob(wanted[0])?)].into())
        }).unwrap();
        assert_eq!(res, Put::Done { kept: None });
        // Call 1 delivered preloaded blobs; call 2 asked for [missing_a, missing_b] and got missing_a;
        // call 3 asked only for [missing_b].
        assert_eq!(calls, 3);
        assert_eq!(asked_after_preload, vec![missing_a, missing_b, missing_b]);
        for (path, _, data) in &entries {
            assert_eq!(fs::read(dir.path().join(path)).unwrap(), *data, "{path}");
        }
    }

    #[test]
    #[ignore]
    fn bench_fill_20k_local_origin() {
        let keys = Keys::new(&[[3; 32]]);
        let sealed_templates: Vec<Vec<u8>> = (0..20)
            .map(|i| keys.seal(true, format!("VITE_PORT={}\nSECRET=hunter_bench_{i:04}_abcdef\n", 3000 + i).as_bytes(), b"").unwrap())
            .collect();
        let dup_templates: Vec<Vec<u8>> = (0..50)
            .map(|i| format!("shared-duplicate-payload-{i:03}-{}", "x".repeat(96)).into_bytes())
            .collect();

        let mut store = MemoryStore::default();
        let mut entries = Vec::with_capacity(20_000);
        for idx in 0..20_000usize {
            let l0 = idx / 4000;
            let l1 = (idx / 1000) % 4;
            let l2 = (idx / 200) % 5;
            let l3 = (idx / 50) % 4;
            let (path, kind, data) = if idx % 200 == 0 {
                (format!("l0_{l0}/l1_{l1}/l2_{l2}/l3_{l3}/s_{idx:05}.env"), Kind::Sealed, sealed_templates[(idx / 200) % sealed_templates.len()].clone())
            } else if idx % 5 == 1 {
                (format!("l0_{l0}/l1_{l1}/l2_{l2}/l3_{l3}/f_{idx:05}.txt"), Kind::File, dup_templates[(idx / 5) % dup_templates.len()].clone())
            } else {
                (format!("l0_{l0}/l1_{l1}/l2_{l2}/l3_{l3}/f_{idx:05}.txt"), Kind::File, format!("unique-file-{idx:05}-{}", "a".repeat(96)).into_bytes())
            };
            entries.push((path, kind, data));
        }
        let tree = build_snapshot(&mut store, &entries);

        let mut times = Vec::with_capacity(5);
        for run in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let origin = CountingOrigin::new(&store);
            let start = Instant::now();
            folder.lock(Duration::ZERO).unwrap().fill(&origin, tree).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let calls = origin.calls.load(Ordering::Relaxed);
            let returned = origin.returned.load(Ordering::Relaxed);
            eprintln!("bench_fill_20k_local_origin run {}: {:.2} ms (origin.contents calls={}, blobs={})", run + 1, ms, calls, returned);
            if run == 0 {
                assert_eq!(fs::read(dir.path().join("l0_0/l1_0/l2_0/l3_0/s_00000.env")).unwrap(), b"VITE_PORT=3000\n");
                assert_eq!(fs::read(dir.path().join("l0_0/l1_0/l2_0/l3_0/f_00001.txt")).unwrap(), dup_templates[0]);
                assert!(dir.path().join("l0_4/l1_3/l2_4/l3_3/f_19999.txt").is_file());
            }
            times.push(ms);
        }
        eprintln!("bench_fill_20k_local_origin median: {:.2} ms", median_ms(&mut times));
    }

    #[test]
    #[ignore]
    fn bench_put_nested_5k_existing_dirs() {
        let mut store = MemoryStore::default();
        let seed_entries: Vec<(String, Kind, Vec<u8>)> = (0..50)
            .map(|d| (format!("a/b/c/d{d:02}/seed.txt"), Kind::File, format!("seed-{d}").into_bytes()))
            .collect();
        let t_seed = build_snapshot(&mut store, &seed_entries);
        let seed_files: Edits = objects::diff_trees(&store, *objects::EMPTY_TREE, t_seed).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let to_seed = Move { workspace: Some(WorkspaceId(10)), tree: t_seed, on: None, files: seed_files, left_out: Edits::new() };

        let mut full_entries = seed_entries;
        for d in 0..50 {
            for f in 0..100 {
                let data = format!("nested-file-{d:02}-{f:03}-{}", "z".repeat(128)).into_bytes();
                full_entries.push((format!("a/b/c/d{d:02}/f{f:03}.txt"), Kind::File, data));
            }
        }
        let t_full = build_snapshot(&mut store, &full_entries);
        let add_files: Edits = objects::diff_trees(&store, t_seed, t_full).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let all_blobs: Blobs = add_files.values().flatten().map(|f| (f.hash, store.blob(f.hash).unwrap())).collect();
        let to_add = Move { workspace: Some(WorkspaceId(10)), tree: t_full, on: None, files: add_files, left_out: Edits::new() };

        let mut times = Vec::with_capacity(5);
        for run in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            assert_eq!(locked.put(&to_seed, &[], &mut |w| store.contents(w)).unwrap(), Put::Done { kept: None });

            let start = Instant::now();
            let res = locked.put(&to_add, &[], &mut |wanted| {
                let mut out = Blobs::new();
                for &h in wanted.iter().take(1000) {
                    if let Some(data) = all_blobs.get(&h) {
                        out.insert(h, data.clone());
                    }
                }
                Ok(out)
            }).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(res, Put::Done { kept: None });
            eprintln!("bench_put_nested_5k_existing_dirs run {}: {:.2} ms", run + 1, ms);
            if run == 0 {
                assert!(dir.path().join("a/b/c/d00/f000.txt").is_file());
                assert!(dir.path().join("a/b/c/d49/f099.txt").is_file());
            }
            times.push(ms);
        }
        eprintln!("bench_put_nested_5k_existing_dirs median: {:.2} ms", median_ms(&mut times));
    }
}

#[cfg(test)]
mod has_files_tests {
    use super::*;
    use crate::disk::Stat;
    use crate::index::Intent;
    use std::fs;
    use std::path::Path;

    fn lock_has_files(folder: &Folder) -> Result<bool> {
        let locked = folder.lock(Duration::ZERO)?;
        Ok(locked.workspace().is_some() || locked.tree() != *objects::EMPTY_TREE)
    }

    fn non_empty_tree(seed: u8) -> Hash {
        Hash::of(&[seed; 32])
    }

    fn file_ref(data: &[u8]) -> FileRef {
        FileRef { kind: Kind::File, hash: Hash::of(data) }
    }

    fn sample_dir(prefix: &str, count: usize) -> Dir {
        let mut dir = Dir::default();
        for i in 0..count {
            let f = file_ref(format!("{prefix}-{i}").as_bytes());
            dir.set(
                &format!("d{}/f{i:03}.txt", i % 4),
                Entry {
                    base: Some(f),
                    now: Some(Now { file: f, stat: Some(Stat { size: 42, mtime: 100 + i as i64, ctime: 200 + i as i64, inode: 1000 + i as u64 }) }),
                },
            );
        }
        dir
    }

    fn write_index_atomic(state: &Path, bytes: &[u8]) {
        let tmp = state.join("index.tmp");
        fs::write(&tmp, bytes).unwrap();
        fs::rename(&tmp, state.join("index")).unwrap();
    }

    /// Builds a realistic 50,000-file `.knujia/desk/index` (~6–7 MB) with a full snapshot record
    /// plus `deltas` appended delta records that update files and `Place`.
    fn build_large_index(file_count: usize, deltas: usize) -> Vec<u8> {
        let mut root = Dir::default();
        for i in 0..file_count {
            let l0 = i / 5000;
            let l1 = (i / 500) % 10;
            let l2 = (i / 100) % 5;
            let d0 = root.dirs.entry(format!("packages_{l0:02}").into()).or_default();
            let d1 = d0.dirs.entry(format!("module_{l1:02}").into()).or_default();
            let d2 = d1.dirs.entry(format!("sub_{l2:02}").into()).or_default();
            let base = FileRef { kind: Kind::File, hash: Hash::of(&i.to_le_bytes()) };
            let now_file = if i % 10 == 0 {
                FileRef { kind: Kind::File, hash: Hash::of(&(i as u64 ^ 0x5555_aaaa).to_le_bytes()) }
            } else {
                base
            };
            let stat = Stat { size: 512 + (i % 4096) as u64, mtime: 1_700_000_000_000 + i as i64, ctime: 1_700_000_000_000 + i as i64, inode: 10_000 + i as u64 };
            d2.files.insert(
                format!("component_handler_impl_{i:05}_source.rs").into(),
                Entry { base: Some(base), now: Some(Now { file: now_file, stat: Some(stat) }) },
            );
        }
        let place0 = Place { tree: non_empty_tree(1), workspace: Some(WorkspaceId(42)), stamp: 777, turn: 1 };
        let mut bytes = index::encode(place0, None, &root).unwrap();
        for d in 0..deltas {
            let mut delta = Dir::default();
            for j in 0..20 {
                let idx = (d * 20 + j) % file_count;
                let l0 = idx / 5000;
                let l1 = (idx / 500) % 10;
                let l2 = (idx / 100) % 5;
                let path = format!("packages_{l0:02}/module_{l1:02}/sub_{l2:02}/component_handler_impl_{idx:05}_source.rs");
                let f = FileRef { kind: Kind::File, hash: Hash::of(&(idx * 31 + d + 1).to_le_bytes()) };
                let stat = Stat { size: 600 + j as u64, mtime: 1_700_000_100_000 + d as i64, ctime: 1_700_000_100_000 + d as i64, inode: 50_000 + j as u64 };
                delta.set(&path, Entry { base: Some(f), now: Some(Now { file: f, stat: Some(stat) }) });
            }
            let place = Place { tree: non_empty_tree((d + 2) as u8), workspace: Some(WorkspaceId(42 + d as i64)), stamp: 777, turn: 2 + d as u64 };
            bytes.extend_from_slice(&index::encode(place, None, &delta).unwrap());
        }
        bytes
    }

    fn median_ms(times: &mut [f64]) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    #[test]
    fn has_files_matches_lock_for_empty_missing_and_place_variants() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");

        // Missing index.
        let folder = Folder::open(dir.path(), &state).unwrap();
        assert!(!folder.has_files(Duration::ZERO).unwrap());
        assert!(!lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap());

        // Empty 0-byte index.
        write_index_atomic(&state, &[]);
        assert!(!Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap());
        assert!(!lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap());

        let cases = [
            (Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 1, turn: 5 }, false),
            (Place { tree: *objects::EMPTY_TREE, workspace: Some(WorkspaceId(7)), stamp: 2, turn: 6 }, true),
            (Place { tree: non_empty_tree(3), workspace: None, stamp: 3, turn: 7 }, true),
            (Place { tree: non_empty_tree(4), workspace: Some(WorkspaceId(9)), stamp: 4, turn: 8 }, true),
        ];
        let files = sample_dir("base", 8);
        for (place, expected) in cases {
            let record = index::encode(place, None, &files).unwrap();
            write_index_atomic(&state, &record);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert_eq!(fast, expected, "{place:?}");
            assert_eq!(full, expected, "{place:?}");
        }
    }

    #[test]
    fn has_files_tracks_snapshot_and_appended_deltas_changing_place() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let long_lived = Folder::open(dir.path(), &state).unwrap();

        let sequence = [
            (Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 1, turn: 1 }, false),
            (Place { tree: non_empty_tree(10), workspace: Some(WorkspaceId(1)), stamp: 2, turn: 2 }, true),
            (Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 3, turn: 3 }, false),
            (Place { tree: non_empty_tree(20), workspace: None, stamp: 4, turn: 4 }, true),
            (Place { tree: *objects::EMPTY_TREE, workspace: Some(WorkspaceId(2)), stamp: 5, turn: 5 }, true),
            (Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 6, turn: 6 }, false),
        ];

        let mut log = Vec::new();
        for (step, (place, expected)) in sequence.into_iter().enumerate() {
            let change = sample_dir(&format!("step{step}"), 3);
            log.extend_from_slice(&index::encode(place, None, &change).unwrap());
            fs::write(state.join("index"), &log).unwrap();

            let fresh = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let cached = long_lived.has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert_eq!(fresh, expected, "step {step}");
            assert_eq!(cached, expected, "step {step}");
            assert_eq!(full, expected, "step {step}");
        }
    }

    #[test]
    fn has_files_stops_at_last_valid_record_on_truncation_and_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let _ = Folder::open(dir.path(), &state).unwrap();

        let p_true = Place { tree: non_empty_tree(1), workspace: Some(WorkspaceId(5)), stamp: 10, turn: 1 };
        let p_false = Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 11, turn: 2 };
        let rec1 = index::encode(p_true, None, &sample_dir("r1", 5)).unwrap();
        let rec2 = index::encode(p_false, None, &sample_dir("r2", 3)).unwrap();

        // First record truncated at every interesting offset -> false.
        for cut in [1usize, 4, 11, 12, 13, 40, 69, 70, rec1.len() - 1] {
            write_index_atomic(&state, &rec1[..cut]);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert_eq!(fast, full, "first record truncated at {cut}");
            assert!(!fast, "first record truncated at {cut}");
        }

        // Valid rec1 (true) + truncated rec2 (false) -> stops at rec1 (true).
        for cut in [1usize, 4, 11, 12, 13, 40, 69, 70, rec2.len() - 1] {
            let mut log = rec1.clone();
            log.extend_from_slice(&rec2[..cut]);
            write_index_atomic(&state, &log);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert!(fast, "trailing record truncated at {cut}");
            assert_eq!(fast, full, "trailing record truncated at {cut}");
        }

        // Valid rec1 (true) + corrupt checksum in rec2 (false) + valid rec3 (false) -> MUST stop at rec1 (true).
        let mut bad_rec2 = rec2.clone();
        *bad_rec2.last_mut().unwrap() ^= 0x01;
        let mut mid_corrupt = rec1.clone();
        mid_corrupt.extend_from_slice(&bad_rec2);
        mid_corrupt.extend_from_slice(&rec2);
        write_index_atomic(&state, &mid_corrupt);
        let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
        let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
        assert!(fast);
        assert_eq!(fast, full);

        // Valid rec1 (true) + re-sealed rec2 with wrong FORMAT byte + valid rec3 (false) -> stops at rec1 (true).
        for bad_format in [0u8, 2, 255] {
            let mut wrong_fmt = rec2.clone();
            wrong_fmt[12] = bad_format;
            let wrong_fmt = index::seal(wrong_fmt).unwrap();
            let mut log = rec1.clone();
            log.extend_from_slice(&wrong_fmt);
            log.extend_from_slice(&rec2);
            write_index_atomic(&state, &log);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert!(fast, "bad_format {bad_format}");
            assert_eq!(fast, full, "bad_format {bad_format}");
        }
    }

    #[test]
    fn has_files_repairs_interrupted_move_with_intent() {
        // Case A: crash mid-initial-checkout; pre-intent place is empty (false), post-repair place is populated (true).
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let _ = Folder::open(dir.path(), &state).unwrap();
        let content = b"repaired-content\n";
        let fref = file_ref(content);
        fs::create_dir_all(state.join("moving/new")).unwrap();
        fs::write(state.join("moving/new/a.txt"), content).unwrap();

        let target_place = Place { tree: non_empty_tree(99), workspace: Some(WorkspaceId(12)), stamp: 500, turn: 1 };
        let intent = Intent {
            place: target_place,
            steps: vec![Step { path: "a.txt".into(), after: Some(fref) }],
            left_out: vec![],
        };
        let rec = index::encode(Place::default(), Some(&intent), &Dir::default()).unwrap();
        write_index_atomic(&state, &rec);

        let folder = Folder::open(dir.path(), &state).unwrap();
        assert!(folder.has_files(Duration::ZERO).unwrap());
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), content);
        assert!(folder.has_files(Duration::ZERO).unwrap());
        assert!(lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap());

        // Case B: crash where staged file is missing; repair abandons move and keeps Place::default() (false).
        let dir2 = tempfile::tempdir().unwrap();
        let state2 = dir2.path().join(".knujia");
        let _ = Folder::open(dir2.path(), &state2).unwrap();
        let rec2 = index::encode(Place::default(), Some(&intent), &Dir::default()).unwrap();
        write_index_atomic(&state2, &rec2);

        let folder2 = Folder::open(dir2.path(), &state2).unwrap();
        assert!(!folder2.has_files(Duration::ZERO).unwrap());
        assert!(!lock_has_files(&Folder::open(dir2.path(), &state2).unwrap()).unwrap());

        // Case C: completed move (intent record followed by completion record clearing intent) -> no repair needed.
        let dir3 = tempfile::tempdir().unwrap();
        let state3 = dir3.path().join(".knujia");
        let _ = Folder::open(dir3.path(), &state3).unwrap();
        let mut completed = index::encode(Place::default(), Some(&intent), &Dir::default()).unwrap();
        completed.extend_from_slice(&index::encode(Place::default(), None, &Dir::default()).unwrap());
        write_index_atomic(&state3, &completed);
        assert!(!Folder::open(dir3.path(), &state3).unwrap().has_files(Duration::ZERO).unwrap());
        assert!(!dir3.path().join("a.txt").exists());
    }

    #[test]
    fn has_files_rejects_oversize_index_and_respects_lock_wait() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let folder = Folder::open(dir.path(), &state).unwrap();

        // Sparse file > MOST takes 0 disk blocks and must fail with "damaged".
        fs::File::create(state.join("index")).unwrap().set_len(index::MOST + 1).unwrap();
        let err_fast = folder.has_files(Duration::ZERO).unwrap_err();
        let err_lock = folder.lock(Duration::ZERO).err().unwrap();
        assert!(err_fast.is("damaged"), "{err_fast:?}");
        assert!(err_lock.is("damaged"), "{err_lock:?}");

        // Valid index + lock contention.
        let rec = index::encode(Place { tree: non_empty_tree(7), workspace: Some(WorkspaceId(3)), stamp: 1, turn: 1 }, None, &Dir::default()).unwrap();
        write_index_atomic(&state, &rec);

        let holder = Folder::open(dir.path(), &state).unwrap();
        let held = holder.lock(Duration::ZERO).unwrap();
        let busy = folder.has_files(Duration::from_millis(5)).unwrap_err();
        assert!(busy.is("busy"), "{busy:?}");

        std::thread::scope(|s| {
            let waiter = s.spawn(|| folder.has_files(Duration::from_secs(10)));
            std::thread::sleep(Duration::from_millis(5));
            drop(held);
            assert!(waiter.join().unwrap().unwrap());
        });
    }

    #[test]
    fn has_files_stays_in_sync_across_repeated_calls_append_compact_truncate_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let folder = Folder::open(dir.path(), &state).unwrap();

        // 1. Missing -> false.
        assert!(!folder.has_files(Duration::ZERO).unwrap());

        // 2. Write snapshot (false) and repeat.
        let r0 = index::encode(Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 1, turn: 1 }, None, &sample_dir("a", 2)).unwrap();
        write_index_atomic(&state, &r0);
        assert!(!folder.has_files(Duration::ZERO).unwrap());
        assert!(!folder.has_files(Duration::ZERO).unwrap());

        // 3. Append delta (true) on same inode and repeat.
        let mut log = r0.clone();
        let r1 = index::encode(Place { tree: non_empty_tree(5), workspace: Some(WorkspaceId(1)), stamp: 1, turn: 2 }, None, &sample_dir("b", 2)).unwrap();
        log.extend_from_slice(&r1);
        fs::write(state.join("index"), &log).unwrap();
        assert!(folder.has_files(Duration::ZERO).unwrap());
        assert!(folder.has_files(Duration::ZERO).unwrap());

        // 4. Load full index via lock(), then verify 0-I/O cache hit + subsequent external delta append.
        drop(folder.lock(Duration::ZERO).unwrap());
        assert!(folder.has_files(Duration::ZERO).unwrap());

        let r2 = index::encode(Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 1, turn: 3 }, None, &Dir::default()).unwrap();
        log.extend_from_slice(&r2);
        fs::write(state.join("index"), &log).unwrap();
        assert!(!folder.has_files(Duration::ZERO).unwrap());
        assert!(!folder.has_files(Duration::ZERO).unwrap());

        // 5. External compaction (new inode via atomic rename).
        let r3 = index::encode(Place { tree: non_empty_tree(8), workspace: None, stamp: 2, turn: 1 }, None, &Dir::default()).unwrap();
        write_index_atomic(&state, &r3);
        assert!(folder.has_files(Duration::ZERO).unwrap());

        // 6. External truncation to 0 bytes.
        fs::write(state.join("index"), []).unwrap();
        assert!(!folder.has_files(Duration::ZERO).unwrap());

        // 7. Delete index completely.
        fs::remove_file(state.join("index")).unwrap();
        assert!(!folder.has_files(Duration::ZERO).unwrap());
    }

    #[test]
    fn has_files_handles_hostile_and_random_corruptions_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let _ = Folder::open(dir.path(), &state).unwrap();

        // Explicit hostile payloads: tiny sizes, u32::MAX size, truncated sealed header, intent with short payload.
        let mut hostile: Vec<Vec<u8>> = vec![
            index::seal(vec![0; 12]).unwrap(),                      // size 0
            index::seal([vec![0; 12], vec![1]].concat()).unwrap(),  // size 1
            index::seal([vec![0; 12], vec![1; 57]].concat()).unwrap(), // size 57 (< 58)
            index::seal([vec![0; 12], vec![1; 58]].concat()).unwrap(), // size 58 (no Dir)
            index::seal([vec![0; 12], vec![1; 65]].concat()).unwrap(), // size 65 (< 66)
        ];
        // Valid 58-byte header with intent = 1 but total size 100 (< 130).
        let mut short_intent = vec![0; 12];
        short_intent.push(1); // FORMAT
        short_intent.extend_from_slice(&[0; 56]); // Place
        short_intent.push(1); // has_intent = true
        short_intent.extend_from_slice(&[0; 42]); // total payload = 100
        hostile.push(index::seal(short_intent).unwrap());
        // Huge declared size u32::MAX.
        let mut huge_size = vec![0xff, 0xff, 0xff, 0xff];
        huge_size.extend_from_slice(&[0u8; 32]);
        hostile.push(huge_size);

        for (i, data) in hostile.iter().enumerate() {
            write_index_atomic(&state, data);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert_eq!(fast, full, "hostile case {i}");
        }

        // Seeded random corruptions across a multi-record index.
        let base_log = [
            index::encode(Place { tree: non_empty_tree(1), workspace: Some(WorkspaceId(1)), stamp: 1, turn: 1 }, None, &sample_dir("a", 4)).unwrap(),
            index::encode(Place { tree: *objects::EMPTY_TREE, workspace: None, stamp: 1, turn: 2 }, None, &sample_dir("b", 2)).unwrap(),
            index::encode(Place { tree: non_empty_tree(2), workspace: None, stamp: 2, turn: 3 }, None, &sample_dir("c", 3)).unwrap(),
        ].concat();

        for seed in 0..32u64 {
            let mut r = crate::tests::Random(seed);
            let mut mutated = base_log.clone();
            let edits = 1 + r.below(4);
            for _ in 0..edits {
                if mutated.is_empty() {
                    break;
                }
                let at = r.below(mutated.len());
                match r.below(4) {
                    0 => mutated.truncate(at),
                    1 => mutated[at] ^= 1 << r.below(8),
                    2 => mutated[at..].iter_mut().take(12).for_each(|b| *b = 0xff),
                    _ => {
                        let end = (at + 1 + r.below(32)).min(mutated.len());
                        mutated.drain(at..end);
                    }
                }
            }
            write_index_atomic(&state, &mutated);
            let fast = Folder::open(dir.path(), &state).unwrap().has_files(Duration::ZERO).unwrap();
            let full = lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap();
            assert_eq!(fast, full, "random corruption seed {seed}");
        }
    }

    #[test]
    #[ignore]
    fn bench_has_files_50k_index() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let _ = Folder::open(dir.path(), &state).unwrap();
        let bytes = build_large_index(50_000, 5);
        write_index_atomic(&state, &bytes);
        eprintln!("bench_has_files_50k_index: index size = {:.2} MiB ({} bytes)", bytes.len() as f64 / (1024.0 * 1024.0), bytes.len());

        // Sanity check equivalence before timing.
        assert!(lock_has_files(&Folder::open(dir.path(), &state).unwrap()).unwrap());

        let mut times = Vec::with_capacity(5);
        for run in 0..5 {
            let start = Instant::now();
            let folder = Folder::open(dir.path(), &state).unwrap();
            let has = folder.has_files(Duration::ZERO).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            assert!(has);
            eprintln!("bench_has_files_50k_index run {}: {:.3} ms", run + 1, ms);
            times.push(ms);
        }
        eprintln!("bench_has_files_50k_index median: {:.3} ms", median_ms(&mut times));
    }

    #[test]
    #[ignore]
    fn bench_has_files_50_calls_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(".knujia");
        let _ = Folder::open(dir.path(), &state).unwrap();
        let bytes = build_large_index(50_000, 5);
        write_index_atomic(&state, &bytes);
        eprintln!("bench_has_files_50_calls_repeated: index size = {:.2} MiB ({} bytes)", bytes.len() as f64 / (1024.0 * 1024.0), bytes.len());

        let mut times = Vec::with_capacity(5);
        for run in 0..5 {
            let start = Instant::now();
            let folder = Folder::open(dir.path(), &state).unwrap();
            for _ in 0..50 {
                assert!(folder.has_files(Duration::ZERO).unwrap());
            }
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            eprintln!("bench_has_files_50_calls_repeated run {}: {:.3} ms", run + 1, ms);
            times.push(ms);
        }
        eprintln!("bench_has_files_50_calls_repeated median: {:.3} ms", median_ms(&mut times));
    }
}
