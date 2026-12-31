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
mod scan;
mod watch;
#[cfg(test)]
mod tests;

pub use own::{Own, open_or_make};

use index::{Dir, Entry, Index, Place, Step};
use knujia_core::ids::WorkspaceId;
use knujia_core::objects::{self, Edits, FileRef, Source};
use knujia_core::paths::{check_path, path_problem};
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err, fail};
use put::Mover;
use watch::{Dirty, Watch};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{FlockOperation, OFlags};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

pub struct Folder {
    root: PathBuf,
    state: PathBuf,
    /// Another directory of the same project, which new files are cloned from.
    other: Option<PathBuf>,
    /// Nothing in here that the hub hasn't got is ever moved away.
    is_persons: bool,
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
        let folder = Folder { root, state, other: None, is_persons: false, index: Mutex::default(), watch: OnceLock::new() };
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

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// From now on a scan only looks where something happened, for a process that stays. That takes
    /// a millisecond, no matter how many files there are. Does nothing where the system can't tell.
    pub fn watch(&self) {
        self.watch.get_or_init(|| Watch::start(&self.root, &self.state));
    }

    /// Copies what is ignored in the other directory, such as `node_modules`, if this one doesn't have
    /// it, once. That can take a while, and doesn't keep anybody from working.
    pub fn bring(&self) -> Result<()> {
        let Some(other) = &self.other else { return Ok(()) };
        let own = self.own()?;
        if disk::stat(own.as_fd(), "brought").map_err(|e| disk_error(&self.state, e.into()))?.is_some() {
            return Ok(());
        }
        let done = bring::bring(other, &self.root, &own).map_err(|e| disk_error(&self.root, e));
        _ = disk::create(own.as_fd(), "brought", objects::Kind::File, b"");
        done
    }

    /// Everything else needs the lock. It is gone when it is dropped, or when the process dies, and
    /// whoever gets it next repairs what was left half done. Fails with `busy` after `wait`.
    pub fn lock(&self, wait: Duration) -> Result<Locked<'_>> {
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
        let root = disk::open_root(&self.root).map_err(|e| no_directory(&self.root, e))?;
        let mut locked = Locked { folder: self, own: own.clone(), index, root, contents: BTreeMap::new(), unfit: BTreeSet::new(), kept: None, _lock: lock };
        locked.index.refresh(own).map_err(|e| disk_error(&self.state, e))?;
        locked.repair()?;
        Ok(locked)
    }
}

/// A folder that nobody else moves right now. People and agents still edit the files in it.
pub struct Locked<'a> {
    folder: &'a Folder,
    own: Arc<Own>,
    index: MutexGuard<'a, Index>,
    root: OwnedFd,
    /// What the last scan has read.
    contents: BTreeMap<Hash, Arc<[u8]>>,
    /// What it has left out.
    unfit: BTreeSet<String>,
    /// Where the repair put what was in the way.
    kept: Option<PathBuf>,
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

    /// The snapshot that the edits are on top of. The empty one in a new folder.
    pub fn tree(&self) -> Hash {
        self.index.place.tree
    }

    /// The work the directory was last used for.
    pub fn workspace(&self) -> Option<WorkspaceId> {
        self.index.place.workspace
    }

    /// What the hub gets to hear, except for what the agent has read.
    pub fn desk(&self, edits: Edits) -> Desk {
        let Place { tree, workspace, stamp, turn } = self.index.place;
        Desk { workspace, tree, stamp, turn, edits, read: vec![], stays: false }
    }

    /// Whether the hub knows this version of a file, or gets it with the next edits.
    pub fn has(&self, path: &str, hash: Hash) -> bool {
        let entry = self.index.files().get(path);
        entry.base.into_iter().chain(entry.now.map(|now| now.file)).any(|file| file.hash == hash)
    }

    /// For a hub that says it has heard something later from here.
    pub fn later(&mut self) {
        self.index.turn(&Dir::default());
    }

    /// Finds the edits since the snapshot. When `touched` is given, drains whatever events have
    /// already arrived and checks those paths instead of waiting on the event queue.
    pub fn scan(&mut self, touched: Option<&[String]>) -> Result<Scan> {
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
        let private = private::listed(&self.own).map_err(|e| disk_error(&self.folder.state, e.into()))?;
        let mut found = scan::look(&self.root, self.index.files(), &self.index.dirty, &private)?;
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
        self.index.learn(&found.change);
        self.contents = found.contents.into_iter().collect();
        self.index.dirty = Dirty::default();
        // What can't be stored is looked at every time, so that it isn't forgotten.
        found.left_out.iter().for_each(|(path, _)| self.index.dirty.add(path, true));
        self.unfit = found.left_out.iter().map(|(path, _)| path.clone()).collect();
        Ok(Scan { edits: self.index.edits().clone(), left_out: found.left_out })
    }

    /// The content of an edited file, exactly as the last scan saw it. Fails with `changed` if that
    /// is no longer there.
    pub fn read(&self, hash: Hash) -> Result<Arc<[u8]>> {
        if let Some(data) = self.contents.get(&hash) {
            return Ok(data.clone());
        }
        let edits = self.index.edits();
        let mut way = disk::Way::new(self.root.as_fd());
        for (path, _) in edits.iter().filter(|(_, file)| file.is_some_and(|f| f.hash == hash)) {
            if let Ok(Some((dir, name))) = way.to(path)
                && let Ok(Some((file, data))) = disk::read(dir, name)
                && file.hash == hash
            {
                return Ok(data.into());
            }
        }
        fail!("changed", "A file has changed since the last scan.")
    }

    /// Puts in place what the hub answered to the edits of the last scan. `content` gets a
    /// list of what is needed, in order, and gives as much as it likes, but at least the first of
    /// it. The hub hasn't heard of the edits in `untold`, so they stay edits.
    pub fn put(&mut self, to: &Move, untold: &[String], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        // A hub could be anybody's, and it must not write outside of the directory.
        to.files.keys().try_for_each(|path| check_path(path))?;
        let step = |(path, after): (&String, &Option<FileRef>)| Step { path: path.clone(), after: *after };
        let mut steps: Vec<Step> = to.files.iter().filter(|(path, _)| !untold.contains(path)).map(step).collect();
        let mut left_out: Vec<Step> = to.left_out.iter().map(step).collect();
        left_out.extend(untold.iter().map(|path| Step { path: path.clone(), after: to.files.get(path).copied().unwrap_or(self.index.files().get(path).base) }));
        // What can't be read isn't what the hub thinks it is, so nobody may write over it.
        let mut way = disk::Way::new(self.root.as_fd());
        let mut is_unread = |path: &str| {
            let known = self.index.files().get(path).now.map(|now| now.file);
            self.unfit.contains(path) && known.is_some() && put::read_at(&mut way, path).ok() != Some(known)
        };
        let unread: Vec<Step> = steps.extract_if(.., |step| is_unread(&step.path)).collect();
        if !unread.is_empty() {
            let mut change = Dir::default();
            for Step { path, .. } in &unread {
                change.set(path, Entry::hiding(self.index.files().get(path).base));
            }
            private::add(&self.own, &unread.iter().map(|step| step.path.clone()).collect::<Vec<_>>()).map_err(|e| disk_error(&self.folder.state, e.into()))?;
            self.index.learn(&change);
            left_out.extend(unread);
        }
        // Nobody has looked yet at what is there instead.
        left_out.iter().for_each(|step| self.index.dirty.add(&step.path, true));
        self.go(Place::new(to.tree, to.workspace), steps, &left_out, content)
    }

    /// Makes the directory hold exactly a snapshot, for places where nobody works: edits are thrown
    /// away. Ignored files stay, so what was installed or built before is still there.
    pub fn fill(&mut self, source: &dyn Source, tree: Hash) -> Result<()> {
        for _ in 0..5 {
            let Scan { edits, left_out } = self.scan(None)?;
            if !left_out.is_empty() {
                // It would count as unchanged. Nobody needs it here, so it goes.
                left_out.iter().for_each(|(path, _)| force_away(&self.root, path));
                continue;
            }
            let mut target: BTreeMap<String, Option<FileRef>> = BTreeMap::new();
            match objects::diff_trees(source, self.tree(), tree) {
                Ok(deltas) => {
                    for path in edits.into_keys() {
                        let file = objects::find(source, tree, &path)?;
                        target.insert(path, file);
                    }
                    target.extend(deltas.into_iter().map(|d| (d.path, d.after)));
                }
                // The snapshot it held is no longer known.
                Err(e) if e.is("missing_object") => {
                    self.index.files().walk(&mut |path, _| _ = target.insert(path.into(), None));
                    target.extend(objects::files(source, tree)?.into_iter().map(|(path, file)| (path, Some(file))));
                }
                Err(e) => return Err(e),
            }
            target.retain(|path, file| self.index.files().get(path).now.map(|now| now.file) != *file);
            let steps = target.into_iter().map(|(path, after)| Step { path, after }).collect();
            if let Put::Done { .. } = self.go(Place::new(tree, None), steps, &[], &mut |next| Ok([(next[0], source.blob(next[0])?)].into()))? {
                return Ok(());
            }
        }
        fail!("busy", "Something keeps writing files in {}.", self.root().display())
    }

    /// Forgets which snapshot the directory holds, for a hub that doesn't know it: from now on every
    /// file is an edit of an empty directory. It is still for the same work.
    pub fn start_over(&mut self) -> Result<()> {
        let mut change = Dir::default();
        self.index.files().walk(&mut |path, entry| change.set(path, Entry { base: None, ..*entry }));
        let place = Place::new(*objects::EMPTY_TREE, self.workspace());
        self.index.commit(place, None, &change).map_err(|e| disk_error(&self.folder.state, e))
    }

    fn go(&mut self, place: Place, steps: Vec<Step>, left_out: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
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
        let Folder { root: root_path, state, other, is_persons, .. } = self.folder;
        put::open(&self.own).and_then(|(waiting, new)| run(&mut Mover {
            index: &mut self.index, root: self.root.as_fd(), state, own: &self.own, other: other.as_deref(), is_persons: *is_persons, kept: &mut self.kept, waiting: waiting.as_fd(), new: new.as_fd(), made: vec![], hides: false, whole: None,
        })).map_err(|e| disk_error(root_path, e))
    }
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
