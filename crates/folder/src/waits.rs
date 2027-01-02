//! Files of the project that aren't here yet, because this computer's person has to say yes first.
//!
//! What was there before stays, and nobody hears of a difference: to the hub it looks as if the file had
//! come. The list is written before the index, so after a crash there is at most a line too many.

use crate::disk::{Way, What};
use crate::index::{Dir, Entry, Now};
use crate::reach::{IN_A_ROW, Link, Reach, plainly, reach};
use crate::watch::Dirty;
use crate::scan::Found;
use crate::seals::List;
use crate::{Locked, Own, Put, disk, disk_error, own, private, put, scan};
use knujia_core::objects::{EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::paths::{fold_name, is_env, is_reserved_name, is_secret, leading, path_problem, runs_as_a_link, runs_by_itself, shown};
use knujia_core::wire::{Blobs, Move};
use knujia_core::{Hash, Result, err};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
#[cfg(not(target_os = "macos"))]
use rustix::fs::{Dir as RawDir, FileType, SeekFrom};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

const LIST: &str = "waits";
/// How many names nobody else knows of are looked at in one go.
const MOST_HIDDEN: usize = 2000;
/// Uncached child probes in one directory before listing its subdirectories once.
const LIST_AFTER: u8 = 4;
/// Maximum open directory descriptors retained in [`PushesCache`].
const MAX_OPEN_FDS: usize = 64;
/// Maximum cached parent paths or directory nodes before resetting [`PushesCache`].
const MAX_CACHED_PATHS: usize = 65_536;
/// Maximum total subdirectory names cached across all listed directories.
const MAX_CACHED_SUBDIRS: usize = 65_536;

/// Cached outcome of resolving an ancestor prefix (everything before the last `/`).
#[derive(Clone)]
enum PathState {
    Dir(usize),
    None,
    Blocked(Box<str>),
}

enum ChildDir {
    Yes,
    No,
    #[cfg(target_os = "macos")]
    Unknown,
}

/// Complete set of child subdirectory names for a directory obtained via [`disk::list`].
struct ListedDir {
    subdirs: HashSet<Box<str>>,
    #[cfg(target_os = "macos")]
    has_non_ascii_dirs: bool,
}

impl ListedDir {
    #[inline]
    fn check(&self, name: &str) -> ChildDir {
        if self.subdirs.is_empty() {
            return ChildDir::No;
        }
        if self.subdirs.contains(name) {
            return ChildDir::Yes;
        }
        #[cfg(target_os = "macos")]
        if self.has_non_ascii_dirs && !name.is_ascii() {
            return ChildDir::Unknown;
        }
        ChildDir::No
    }
}

struct DirNode {
    parent: Option<usize>,
    name: Box<str>,
    probes: u8,
    listed: Option<ListedDir>,
}

/// Lazily populated directory and ancestor cache for [`Locked::pushes_away`], cleared on every
/// mutation of disk, `index`, or `waits`.
#[derive(Default)]
pub(crate) struct PushesCache {
    /// Node `0` is the folder root (`""`), created lazily on first use.
    nodes: Vec<DirNode>,
    by_path: HashMap<Box<str>, PathState>,
    last_parent: String,
    last_state: Option<PathState>,
    open_fds: HashMap<usize, OwnedFd>,
    open_order: VecDeque<usize>,
    cached_subdirs: usize,
}

impl PushesCache {
    pub(crate) fn clear(&mut self) {
        if !self.nodes.is_empty() || !self.by_path.is_empty() || self.last_state.is_some() {
            self.nodes.clear();
            self.by_path.clear();
            self.last_parent.clear();
            self.last_state = None;
            self.open_fds.clear();
            self.open_order.clear();
            self.cached_subdirs = 0;
        }
    }

    fn maybe_reset(&mut self) {
        if self.by_path.len() >= MAX_CACHED_PATHS || self.nodes.len() >= MAX_CACHED_PATHS {
            self.clear();
        }
        if self.nodes.is_empty() {
            self.nodes.push(DirNode { parent: None, name: "".into(), probes: 0, listed: None });
        }
    }

    fn set_last_parent(&mut self, parent: &str, state: &PathState) {
        self.last_parent.clear();
        self.last_parent.push_str(parent);
        self.last_state = Some(state.clone());
    }

    fn push_node(&mut self, parent: usize, name: &str, fd: OwnedFd) -> usize {
        let id = self.nodes.len();
        self.nodes.push(DirNode { parent: Some(parent), name: name.into(), probes: 0, listed: None });
        self.insert_fd(id, fd);
        id
    }

    fn insert_fd(&mut self, node: usize, fd: OwnedFd) {
        if node == 0 {
            return;
        }
        if let MapEntry::Occupied(mut entry) = self.open_fds.entry(node) {
            entry.insert(fd);
            return;
        }
        while self.open_fds.len() >= MAX_OPEN_FDS {
            let Some(oldest) = self.open_order.pop_front() else { break };
            self.open_fds.remove(&oldest);
        }
        self.open_fds.insert(node, fd);
        self.open_order.push_back(node);
    }

    /// Returns a borrowed fd for `node`, re-opening any evicted ancestors along its chain from root.
    fn open_node<'a>(&'a mut self, root: BorrowedFd<'a>, node: usize) -> Option<BorrowedFd<'a>> {
        if node == 0 {
            return Some(root);
        }
        if !self.open_fds.contains_key(&node) {
            let mut chain = Vec::new();
            let mut cur = node;
            while cur != 0 && !self.open_fds.contains_key(&cur) {
                chain.push(cur);
                cur = self.nodes[cur].parent?;
            }
            for id in chain.into_iter().rev() {
                let parent_id = self.nodes[id].parent?;
                let parent_fd = if parent_id == 0 { root } else { self.open_fds.get(&parent_id)?.as_fd() };
                let name = &self.nodes[id].name;
                #[cfg(target_os = "macos")]
                if !matches!(disk::stat(parent_fd, name), Ok(Some((What::Dir, _)))) {
                    return None;
                }
                let fd = disk::open_dir(parent_fd, name.as_ref()).ok()??;
                self.insert_fd(id, fd);
            }
        }
        self.open_fds.get(&node).map(AsFd::as_fd)
    }

    /// Checks `name` against `node`'s cached subdirectory listing, populating it lazily once
    /// `node` has seen `LIST_AFTER` uncached child probes.
    #[inline]
    fn check_listed(&mut self, root: BorrowedFd<'_>, node: usize, name: &str) -> Option<ChildDir> {
        if let Some(listed) = &self.nodes[node].listed {
            return Some(listed.check(name));
        }
        self.maybe_list(root, node)?;
        self.nodes[node].listed.as_ref().map(|listed| listed.check(name))
    }

    #[cold]
    fn maybe_list(&mut self, root: BorrowedFd<'_>, node: usize) -> Option<()> {
        let probes = &mut self.nodes[node].probes;
        *probes = probes.saturating_add(1);
        if *probes < LIST_AFTER || self.cached_subdirs >= MAX_CACHED_SUBDIRS {
            return None;
        }
        let fd = self.open_node(root, node)?;
        let mut subdirs = HashSet::new();
        #[cfg(target_os = "macos")]
        let mut has_non_ascii_dirs = false;
        visit_dir_entries(fd, |name, kind| {
            if kind == EntryKind::Dir {
                #[cfg(target_os = "macos")]
                if !name.is_ascii() {
                    has_non_ascii_dirs = true;
                }
                subdirs.insert(Box::from(name));
            }
            true
        })?;
        if self.cached_subdirs + subdirs.len() > MAX_CACHED_SUBDIRS {
            return None;
        }
        self.cached_subdirs += subdirs.len();
        self.nodes[node].listed = Some(ListedDir {
            subdirs,
            #[cfg(target_os = "macos")]
            has_non_ascii_dirs,
        });
        Some(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Dir,
    Link,
    Other,
}

/// Visits UTF-8 entries of `fd` without redundant per-file `statat` calls on Linux, while using
/// direct `getattrlistbulk` via [`disk::list`] on macOS. Stops early if `visit` returns `false`.
/// Returns `None` if reading the directory fails.
#[cfg(target_os = "macos")]
fn visit_dir_entries(fd: BorrowedFd<'_>, mut visit: impl FnMut(&str, EntryKind) -> bool) -> Option<()> {
    let entries = disk::list(fd).ok()?;
    for (raw, what, _) in entries {
        let Ok(name) = std::str::from_utf8(&raw) else { continue };
        let kind = match what {
            What::Dir => EntryKind::Dir,
            What::File(Kind::Link) => EntryKind::Link,
            _ => EntryKind::Other,
        };
        if !visit(name, kind) {
            break;
        }
    }
    Some(())
}

#[cfg(not(target_os = "macos"))]
fn visit_dir_entries(fd: BorrowedFd<'_>, mut visit: impl FnMut(&str, EntryKind) -> bool) -> Option<()> {
    rustix::fs::seek(fd, SeekFrom::Start(0)).ok()?;
    let entries = RawDir::read_from(fd).ok()?;
    for entry in entries {
        let entry = entry.ok()?;
        let raw = entry.file_name().to_bytes();
        if matches!(raw, b"." | b"..") {
            continue;
        }
        let Ok(name) = std::str::from_utf8(raw) else { continue };
        let kind = match entry.file_type() {
            FileType::Directory => EntryKind::Dir,
            FileType::Symlink => EntryKind::Link,
            FileType::Unknown => match disk::stat(fd, name) {
                Ok(Some((What::Dir, _))) => EntryKind::Dir,
                Ok(Some((What::File(Kind::Link), _))) => EntryKind::Link,
                Ok(Some(_)) => EntryKind::Other,
                _ => continue,
            },
            _ => EntryKind::Other,
        };
        if !visit(name, kind) {
            break;
        }
    }
    Some(())
}

struct ScanFrame<'a> {
    fd: OwnedFd,
    dir_len: usize,
    known: Option<&'a Dir>,
    subdirs: Vec<String>,
}
/// What was there when it came, if nobody knows that any more.
const UNKNOWN: FileRef = FileRef { kind: Kind::File, hash: Hash([0; 32]) };
const EDITED: &str = "was changed here while another version of it waits for the yes of your person, so this one stays on this computer; if it isn't needed, delete it";
const DELETED: &str = "was deleted here while another version of it waits for the yes of your person, so the project still has it; after the yes that version comes, and can be deleted";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    pub path: String,
    /// What the project has. None if somebody has deleted it there.
    pub file: Option<FileRef>,
    /// What was here when it came.
    pub had: Option<FileRef>,
    /// Whose it is, in words for whoever reads this.
    pub by: String,
    /// Where it leads, if it is a link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

impl Wait {
    /// Whether something else is in its place in the directory `dir` than what was there when it came.
    pub fn is_edited(&self, dir: &Path) -> bool {
        ![None, self.had, self.file].contains(&what_is(dir, &self.path))
    }
}

pub type Waits = BTreeMap<String, Wait>;

/// Those of the folder that keeps what it knows in `state`. If the list is gone or makes no sense, the next
/// look finds out again what was in it.
pub fn waits(state: &Path, own: &Own) -> Result<Waits> {
    let list: Vec<Wait> = match own.read(LIST) {
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        Ok(text) => serde_json::from_slice(&text).unwrap_or_default(),
        Err(e) => {
            let list = state.join(LIST);
            return Err(err!("unreadable", "The list of the files that wait for the yes of a person can't be read ({e}): {}.", list.display())
                .status(500)
                .next(format!("Move it away: mv '{0}' '{0}.old'. Then do the same again.", list.display())));
        }
    };
    Ok(list.into_iter().filter(|wait| path_problem(&wait.path).is_none()).map(|wait| (wait.path.clone(), wait)).collect())
}

/// Which of these, by [`fold_name`], is above or below this path, or has the same name on a Mac.
pub fn in_the_way<'a>(stays: &'a BTreeMap<String, String>, path: &str) -> Option<&'a String> {
    if stays.is_empty() {
        return None;
    }
    let path = fold_name(path);
    if let Some(found) = path
        .match_indices('/')
        .map(|(end, _)| &path[..end])
        .chain(cfg!(target_os = "macos").then_some(&*path))
        .find_map(|above| stays.get(above))
    {
        return Some(found);
    }
    let mut buf = [0u8; 256];
    if path.len() < buf.len() {
        buf[..path.len()].copy_from_slice(path.as_bytes());
        buf[path.len()] = b'/';
        if let Ok(below) = std::str::from_utf8(&buf[..path.len() + 1]) {
            return stays
                .range::<str, _>((std::ops::Bound::Included(below), std::ops::Bound::Unbounded))
                .next()
                .filter(|(stays, _)| stays.starts_with(below))
                .map(|(_, stays)| stays);
        }
    }
    let below = format!("{path}/");
    stays
        .range::<str, _>((std::ops::Bound::Included(below.as_str()), std::ops::Bound::Unbounded))
        .next()
        .filter(|(stays, _)| stays.starts_with(&below))
        .map(|(_, stays)| stays)
}

fn now(file: Option<FileRef>) -> Option<Now> {
    file.map(|file| Now { file, stat: None })
}

fn what_is(root: &Path, path: &str) -> Option<FileRef> {
    put::read_at(&mut Way::new(disk::open_root(root).ok()?.as_fd()), path).ok()?
}

impl Locked<'_> {
    pub fn waits(&self) -> &Waits {
        &self.waits
    }

    /// What has waited until somebody did the same here themselves.
    pub fn taken(&self) -> &[Wait] {
        &self.taken
    }

    /// Whether this content is here already. What is in the person's folder runs there, but of that only its name is
    /// proof: their links may be others.
    pub fn is_here(&self, path: &str, file: FileRef) -> bool {
        let runs = || runs_by_itself(path) || file.kind == Kind::Link && runs_as_a_link(path);
        self.what_is_at(path) == Some(file) || self.folder.other.as_deref().is_some_and(|other| runs() && what_is(other, path) == Some(file))
    }

    pub fn what_is_at(&self, path: &str) -> Option<FileRef> {
        put::read_at(&mut Way::new(self.root.as_fd()), path).ok()?
    }

    /// Whether the disk takes two names that differ in their capitals for the same, and the file is there.
    pub fn is_one_file(&self, path: &str, other: &str) -> bool {
        let inode = |path: &str| std::fs::symlink_metadata(self.root().join(path)).ok().map(|meta| meta.ino());
        inode(path).is_some_and(|file| inode(other) == Some(file))
    }

    /// What the last snapshot has under this name.
    pub fn base(&self, path: &str) -> Option<FileRef> {
        self.index.files().get(path).base
    }

    /// Where the link leads that is here under this name.
    pub fn leads(&self, path: &str) -> Option<String> {
        let mut way = Way::new(self.root.as_fd());
        let (dir, name) = way.to(path).ok()??;
        let (_, to) = disk::read(dir, name).ok()?.filter(|(file, _)| file.kind == Kind::Link)?;
        Some(String::from_utf8_lossy(&to).into_owned())
    }

    /// Whether one that isn't here yet says plainly where it leads, together with those here that it leads through, and
    /// programs find only what the project has.
    pub fn leads_plainly(&self, path: &str, to: &str) -> bool {
        let Ok(private) = private::listed(&self.own) else { return false };
        let is_part = |path: &str| path.is_empty() || !scan::is_ignored(self.root.as_fd(), path, &private, self.folder.sealing.is_some());
        let mut next = plainly(path, to);
        for _ in 0..IN_A_ROW {
            let Some(to) = next else { return false };
            if !is_part(&to) || !is_part(&format!("{to}/x")) {
                return false;
            }
            let ends = to.match_indices('/').map(|(end, _)| end).chain([to.len()]);
            let Some((end, through)) = ends.into_iter().find_map(|end| Some((end, self.leads(&to[..end])?))) else { return true };
            next = plainly(&to[..end], &through).map(|there| format!("{there}{}", &to[end..]).trim_start_matches('/').into());
        }
        false
    }

    /// Looks for links that are ignored, for whoever hasn't scanned the directory.
    pub fn find_links(&mut self) -> Result<()> {
        let private = private::listed(&self.own)?;
        self.index.ignored = scan::look(&self.root, self.index.files(), &Dirty::everything(), &private, false)?.links;
        Ok(())
    }

    pub(crate) fn is_waiting(&self, path: &str, file: Option<FileRef>) -> bool {
        self.waits.get(path).is_some_and(|wait| wait.file == file)
    }

    /// What programs find through the links here, except for those in `without`, and through these, and in the
    /// directories `from`.
    pub fn reach(&self, coming: &[Link], from: &[PathBuf], without: &Edits) -> Reach {
        let mut here = self.index.links.clone();
        let waits = self.waits.values().filter(|wait| wait.had.is_some_and(|had| had.kind == Kind::Link)).map(|wait| &wait.path);
        // Not every look finds out that one is gone.
        let ignored = self.index.ignored.iter().filter(|path| self.root().join(path).symlink_metadata().is_ok());
        here.extend(ignored.chain(waits).map(|path| (path.clone(), runs_as_a_link(path))));
        let root = self.root().canonicalize().unwrap_or(self.root().into());
        reach(&root, &here, coming, from, without, &|dir| self.hidden_links(dir))
    }

    /// What programs come to in the person's folder from the directories `from`, as paths in there.
    pub fn reach_in_other(&self, from: &[PathBuf]) -> Reach {
        let Some(root) = self.folder.other.as_ref().and_then(|other| other.canonicalize().ok()).filter(|_| !from.is_empty()) else { return Reach::default() };
        reach(&root, &BTreeMap::new(), &[], from, &Edits::new(), &|_| vec![])
    }

    /// The links in a directory that the index doesn't have. No program looks for something that lies deeper, and
    /// what the project has takes nothing away from the number of names. Those at the top come first.
    fn hidden_links(&self, dir: &str) -> Vec<String> {
        let (mut links, mut left, mut todo) = (vec![], MOST_HIDDEN, VecDeque::from([(dir.to_string(), self.index.files().dir(dir), 1u8)]));
        let mut way = Way::new(self.root.as_fd());
        let mut probe = String::new();
        while let Some((dir, known, depth)) = todo.pop_front() {
            probe.clear();
            if !dir.is_empty() {
                probe.push_str(&dir);
                probe.push('/');
            }
            let prefix_len = probe.len();
            probe.push('x');
            let Ok(Some((at, _))) = way.to(&probe) else { continue };
            let inside = &probe[..prefix_len];
            let mut stopped = false;
            let _ = visit_dir_entries(at, |name, kind| {
                if is_reserved_name(name) || known.is_some_and(|known| known.files.contains_key(name)) {
                    return true;
                }
                let below = known.and_then(|known| known.dirs.get(name));
                left -= usize::from(below.is_none());
                if left == 0 {
                    stopped = true;
                    return false;
                }
                match kind {
                    EntryKind::Link => {
                        let mut full = String::with_capacity(prefix_len + name.len());
                        full.push_str(inside);
                        full.push_str(name);
                        links.push(full);
                    }
                    EntryKind::Dir if depth < 3 => {
                        let mut full = String::with_capacity(prefix_len + name.len());
                        full.push_str(inside);
                        full.push_str(name);
                        todo.push_back((full, below, depth + 1));
                    }
                    _ => {}
                }
                true
            });
            if stopped {
                return links;
            }
        }
        links
    }

    fn is_hidden(&self, path: &str) -> bool {
        self.index.files().get(path) == Entry::default() && !self.waits.contains_key(path)
    }

    /// What this path would push away that nobody hears of: something that runs, and is ignored. Or so much that nobody
    /// can tell.
    pub fn pushes_away(&self, path: &str) -> Option<String> {
        // In a person's folder it stays.
        if self.folder.is_persons {
            return None;
        }
        if path.is_empty() || path.starts_with('/') || path.ends_with('/') {
            return self.pushes_away_verbatim(path);
        }
        let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
        let leaf_fd = {
            let mut cache = self.pushes_cache.borrow_mut();
            cache.maybe_reset();
            let parent_node = match self.resolve_parent(&mut cache, parent) {
                PathState::Dir(node) => node,
                PathState::None => return None,
                PathState::Blocked(above) => return Some(above.into_string()),
            };
            if leaf == "." || leaf == ".." {
                return None;
            }
            let root = self.root.as_fd();
            match cache.check_listed(root, parent_node, leaf) {
                Some(ChildDir::No) => return None,
                Some(ChildDir::Yes) => {
                    let parent_fd = cache.open_node(root, parent_node)?;
                    disk::open_dir(parent_fd, leaf).ok()??
                }
                _ => {
                    let parent_fd = cache.open_node(root, parent_node)?;
                    #[cfg(target_os = "macos")]
                    if !matches!(disk::stat(parent_fd, leaf), Ok(Some((What::Dir, _)))) {
                        return None;
                    }
                    disk::open_dir(parent_fd, leaf).ok()??
                }
            }
        };
        self.scan_pushed_dir(path, leaf_fd)
    }

    fn resolve_parent(&self, cache: &mut PushesCache, parent: &str) -> PathState {
        if parent.is_empty() {
            return PathState::Dir(0);
        }
        if let Some(state) = &cache.last_state
            && cache.last_parent == parent
        {
            return state.clone();
        }
        if let Some(state) = cache.by_path.get(parent).cloned() {
            cache.set_last_parent(parent, &state);
            return state;
        }
        let mut cur_node = 0usize;
        let mut start = 0usize;
        for (end, _) in parent.match_indices('/').chain(std::iter::once((parent.len(), "/"))) {
            let seg = &parent[start..end];
            let prefix = &parent[..end];
            start = end + 1;
            if seg.is_empty() || seg == "." || seg == ".." {
                let state = PathState::None;
                cache.by_path.insert(parent.into(), state.clone());
                cache.set_last_parent(parent, &state);
                return state;
            }
            if let Some(cached) = cache.by_path.get(prefix) {
                match cached {
                    PathState::Dir(next) => {
                        cur_node = *next;
                        continue;
                    }
                    other => {
                        let state = other.clone();
                        if prefix.len() < parent.len() {
                            cache.by_path.insert(parent.into(), state.clone());
                        }
                        cache.set_last_parent(parent, &state);
                        return state;
                    }
                }
            }
            let next_state = self.resolve_child_ancestor(cache, cur_node, prefix, seg);
            cache.by_path.insert(prefix.into(), next_state.clone());
            match next_state {
                PathState::Dir(next) => cur_node = next,
                other => {
                    if prefix.len() < parent.len() {
                        cache.by_path.insert(parent.into(), other.clone());
                    }
                    cache.set_last_parent(parent, &other);
                    return other;
                }
            }
        }
        let state = PathState::Dir(cur_node);
        cache.set_last_parent(parent, &state);
        state
    }

    fn resolve_child_ancestor(&self, cache: &mut PushesCache, parent_node: usize, prefix: &str, seg: &str) -> PathState {
        let root = self.root.as_fd();
        if let Some(check) = cache.check_listed(root, parent_node, seg) {
            match check {
                ChildDir::Yes => {
                    let Some(parent_fd) = cache.open_node(root, parent_node) else { return PathState::None };
                    let Ok(Some(child_fd)) = disk::open_dir(parent_fd, seg) else { return PathState::None };
                    let id = cache.push_node(parent_node, seg, child_fd);
                    return PathState::Dir(id);
                }
                ChildDir::No => {
                    if !runs_as_a_link(prefix) || !self.is_hidden(prefix) {
                        return PathState::None;
                    }
                }
                #[cfg(target_os = "macos")]
                ChildDir::Unknown => {}
            }
        }
        let Some(parent_fd) = cache.open_node(root, parent_node) else { return PathState::None };
        match disk::stat(parent_fd, seg) {
            Ok(Some((What::Dir, _))) => {
                let Ok(Some(child_fd)) = disk::open_dir(parent_fd, seg) else { return PathState::None };
                let id = cache.push_node(parent_node, seg, child_fd);
                PathState::Dir(id)
            }
            Ok(Some(_)) => {
                if self.is_hidden(prefix) && runs_as_a_link(prefix) {
                    PathState::Blocked(prefix.into())
                } else {
                    PathState::None
                }
            }
            _ => PathState::None,
        }
    }

    /// Walks an existing directory at `path` in exact LIFO DFS order while stepping through
    /// `self.index.files()` in lockstep and closing finished parent fds before descending.
    fn scan_pushed_dir(&self, path: &str, first_fd: OwnedFd) -> Option<String> {
        let has_waits = !self.waits.is_empty();
        let mut left = MOST_HIDDEN;
        let mut path_buf = String::with_capacity(path.len() + 64);
        path_buf.push_str(path);
        let mut stack: Vec<ScanFrame<'_>> = Vec::new();
        let mut cur_fd = first_fd;
        let mut cur_known = self.index.files().dir(path);

        loop {
            let dir_len = path_buf.len();
            let mut subdirs = Vec::new();
            let mut found = false;
            let _ = visit_dir_entries(cur_fd.as_fd(), |name, kind| {
                if kind == EntryKind::Dir {
                    if !matches!(name, "." | "..") {
                        subdirs.push(name.to_string());
                    }
                    return true;
                }
                let in_index = cur_known.is_some_and(|dir| dir.files.get(name).is_some_and(|entry| *entry != Entry::default()));
                if in_index {
                    return true;
                }
                path_buf.push('/');
                path_buf.push_str(name);
                if has_waits && self.waits.contains_key(path_buf.as_str()) {
                    path_buf.truncate(dir_len);
                    return true;
                }
                left -= 1;
                if left == 0 || runs_as_a_link(&path_buf) {
                    found = true;
                    return false;
                }
                path_buf.truncate(dir_len);
                true
            });
            if found {
                return Some(path_buf);
            }
            if !subdirs.is_empty() {
                stack.push(ScanFrame { fd: cur_fd, dir_len, known: cur_known, subdirs });
            }

            loop {
                let frame = stack.last_mut()?;
                let Some(child) = frame.subdirs.pop() else {
                    stack.pop();
                    continue;
                };
                let parent_dir_len = frame.dir_len;
                let child_known = frame.known.and_then(|dir| dir.dirs.get(child.as_str()));
                let opened = disk::open_dir(frame.fd.as_fd(), &child);
                if frame.subdirs.is_empty() {
                    stack.pop();
                }
                if let Ok(Some(next_fd)) = opened {
                    path_buf.truncate(parent_dir_len);
                    path_buf.push('/');
                    path_buf.push_str(&child);
                    cur_fd = next_fd;
                    cur_known = child_known;
                    break;
                }
            }
        }
    }

    /// Fallback for empty or leading/trailing-slash paths, preserving exact verbatim behavior.
    #[cold]
    fn pushes_away_verbatim(&self, path: &str) -> Option<String> {
        let mut way = Way::new(self.root.as_fd());
        for (end, _) in path.match_indices('/') {
            let Ok(Some((dir, name))) = way.to(&path[..end]) else { return None };
            match disk::stat(dir, name) {
                Ok(Some((What::Dir, _))) => {}
                Ok(Some(_)) => return Some(path[..end].to_string()).filter(|above| self.is_hidden(above) && runs_as_a_link(above)),
                _ => return None,
            }
        }
        let (mut left, mut todo) = (MOST_HIDDEN, vec![path.to_string()]);
        while let Some(dir) = todo.pop() {
            let Ok(Some((at, _))) = way.to(&format!("{dir}/x")) else { continue };
            for (name, what, _) in disk::list(at).unwrap_or_default() {
                let Ok(name) = String::from_utf8(name) else { continue };
                let below = format!("{dir}/{name}");
                if matches!(what, What::Dir) {
                    todo.push(below);
                } else if self.is_hidden(&below) {
                    left -= 1;
                    if left == 0 || runs_as_a_link(&below) {
                        return Some(below);
                    }
                }
            }
        }
        None
    }

    /// Whether nothing was here before, except for what the person's folder has.
    pub fn is_new(&self) -> bool {
        self.folder.other.is_some() && self.index.files().is_empty() && self.waits.is_empty()
    }

    /// What the person's folder has under this name.
    pub fn what_other_has(&self, path: &str) -> Option<FileRef> {
        self.folder.other.as_deref().and_then(|other| what_is(other, path))
    }

    /// A new directory gets what the person's folder still has, while that waits for a yes.
    pub fn bring_guards(&mut self, guards: Waits) -> Result<()> {
        let Some(other) = self.folder.other.as_deref().filter(|_| !guards.is_empty()) else { return Ok(()) };
        self.invalidate_read_cache();
        let (root, mut waits) = (disk::open_root(other)?, self.waits.clone());
        waits.extend(guards.clone());
        self.write_waits(waits)?;
        let (mut from, mut to) = (Way::new(root.as_fd()), Way::new(self.root.as_fd()));
        for (path, wait) in guards {
            let Some((dir, name)) = from.to(&path)? else { continue };
            let Some((file, data)) = disk::read(dir, name)?.filter(|(file, _)| Some(*file) == wait.had) else { continue };
            to.make(&path)?;
            if let Some((dir, name)) = to.to(&path)? && disk::stat(dir, name)?.is_none() {
                disk::create(dir, name, file.kind, &data)?;
            }
        }
        self.invalidate_read_cache();
        Ok(())
    }

    /// Which of the files that will be here when `coming` is `are` something, as the hub knows them: not even by
    /// its hash does it hear of what is sealed, or stays here.
    pub fn those(&self, coming: &Edits, are: &dyn Fn(&str) -> bool) -> Result<BTreeMap<String, FileRef>> {
        let (mut all, sealed) = (BTreeMap::new(), self.sealed()?);
        self.index.files().walk(&mut |path, entry| {
            let file = if entry.is_hiding() { self.waits.get(path).and_then(|wait| wait.had) } else { entry.now.map(|now| now.file) };
            if let Some(file) = file.filter(|_| !coming.contains_key(path) && are(path)).and_then(|file| self.as_known(&sealed, path, file)) {
                all.insert(path.into(), file);
            }
        });
        all.extend(coming.iter().filter(|(path, _)| are(path)).filter_map(|(path, file)| Some((path.clone(), (*file)?))));
        Ok(all)
    }

    fn as_known(&self, sealed: &List, path: &str, file: FileRef) -> Option<FileRef> {
        if self.unsealed.contains(path) {
            return None;
        }
        if let Some(hash) = self.sent.get(path) {
            return Some(FileRef { kind: Kind::Sealed, hash: *hash });
        }
        if sealed.0.contains_key(path) {
            let hash = sealed.find(path, Some(file.hash)).filter(|version| version.open == Some(file.hash))?.sealed?;
            return Some(if hash == file.hash { file } else { FileRef { kind: Kind::Sealed, hash } });
        }
        (self.base(path) == Some(file) || !is_env(path) && !is_secret(path)).then_some(file)
    }

    /// Keeps what is in `holds` out of a move. What waited before, comes now if it isn't in there any more,
    /// unless somebody has edited what is in its place. The hub hasn't heard of the edits in `untold`, so they are
    /// nowhere else.
    pub fn hold(&mut self, to: &mut Move, holds: Waits, untold: &[String]) -> Result<()> {
        if holds.is_empty() && self.waits.is_empty() {
            return Ok(());
        }
        let (mut change, mut way) = (Dir::default(), Way::new(self.root.as_fd()));
        let mut waits = self.waits.clone();
        for wait in waits.values_mut() {
            let there = put::read_at(&mut way, &wait.path).map_err(drop);
            let Some(after) = to.files.get(&wait.path).copied() else {
                if wait.file.is_some() && to.left_out.get(&wait.path) == Some(&None) {
                    // A hub that has forgotten everything doesn't have it any more, so what is here counts.
                    change.set(&wait.path, Entry { base: None, now: now(there.unwrap_or_default()) });
                }
                continue;
            };
            let is_edited = ![Ok(None), Ok(wait.had), Ok(after)].contains(&there) && !(after.is_none() && wait.had == Some(UNKNOWN));
            let base = self.index.files().get(&wait.path).base;
            let hold = holds.get(&wait.path);
            if after.is_none() && wait.had == Some(UNKNOWN) {
                wait.had = there.unwrap_or_default();
            }
            if hold.is_some() && (after.is_some() || wait.had.is_some()) || is_edited && after.is_some() {
                to.files.remove(&wait.path);
                to.left_out.insert(wait.path.clone(), after);
                let new = hold.unwrap_or(wait).clone();
                *wait = Wait { file: after, had: wait.had, ..new };
            } else if is_edited {
                // The project's file is gone, so theirs is a new one.
                to.files.remove(&wait.path);
                to.left_out.insert(wait.path.clone(), None);
                change.set(&wait.path, Entry { base, now: None });
            } else {
                change.set(&wait.path, Entry { base, now: now(there.unwrap_or_default()) });
            }
        }
        let untold: HashSet<&String> = untold.iter().collect();
        let had = |path: &String| self.index.files().get(path).now.map(|now| now.file).filter(|_| !self.unsealed.contains(path) && !untold.contains(path));
        // Where only the case of a name changes, the old file may be in the place of the new one.
        let old: HashMap<String, Option<FileRef>> = holds.keys().filter(|path| to.files.get(*path) == Some(&None)).map(|path| (fold_name(path).into(), had(path))).collect();
        for (path, hold) in holds {
            if !waits.contains_key(&path) && let Some(file) = to.files.remove(&path) {
                to.left_out.insert(path.clone(), file);
                let had = had(&path).or_else(|| old.get(&*fold_name(&path)).copied().flatten());
                waits.insert(path, Wait { file, had, ..hold });
            }
        }
        // Whatever would take the place of something that stays has to wait with it.
        let stays: BTreeMap<String, String> = waits.values().filter(|wait| wait.file.is_none() && !to.files.contains_key(&wait.path)).map(|wait| (fold_name(&wait.path).into(), wait.path.clone())).collect();
        if !stays.is_empty() {
            let in_its_place: Vec<(String, String)> = to.files.iter().filter(|(_, file)| file.is_some()).filter_map(|(path, _)| Some((path.clone(), in_the_way(&stays, path)?.clone()))).collect();
            for (path, stays) in in_its_place {
                let (file, had) = (to.files.remove(&path).flatten(), had(&path));
                to.left_out.insert(path.clone(), file);
                waits.insert(path.clone(), Wait { path, file, had, by: format!("it would take the place of {}", shown(&leading(&stays))), to: None });
            }
        }
        self.write_waits(waits)?;
        self.index.learn(&change);
        self.invalidate_read_cache();
        Ok(())
    }

    /// Puts files in place that have waited, if `may` says so. The hub believes that they are there already.
    pub fn release(&mut self, may: &dyn Fn(&Wait) -> bool, content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        let (mut change, mut way, mut files) = (Dir::default(), Way::new(self.root.as_fd()), Edits::new());
        for wait in self.waits.values().filter(|wait| may(wait) && self.index.files().get(&wait.path).base == wait.file) {
            let Ok(there) = put::read_at(&mut way, &wait.path) else { continue };
            if there.is_none() || there == wait.had {
                change.set(&wait.path, Entry { base: wait.file, now: now(there) });
                files.insert(wait.path.clone(), wait.file);
            }
        }
        if files.is_empty() {
            return Ok(Put::Done { kept: None });
        }
        // Everything else that is an edit stays one.
        let edits: Vec<String> = self.index.edits().keys().cloned().collect();
        self.index.learn(&change);
        let to = Move { workspace: self.workspace(), tree: self.tree(), files, left_out: Edits::new(), on: None };
        // They are sent after this.
        let (sent, unsealed) = (self.sent.clone(), self.unsealed.clone());
        let done = self.put(&to, &edits, content)?;
        (self.sent, self.unsealed) = (sent, unsealed);
        if done != Put::Changed {
            let mut waits = self.waits.clone();
            waits.retain(|path, _| !to.files.contains_key(path));
            self.write_waits(waits)?;
        }
        Ok(done)
    }

    /// Takes what waits out of what a look has found, and forgets what doesn't wait any more.
    pub(crate) fn look_at_waits(&mut self, found: &mut Found, private: &HashMap<String, String>) -> Result<()> {
        let is_lost = self.tree() == *EMPTY_TREE;
        let (mut waits, mut way) = (self.waits.clone(), Way::new(self.root.as_fd()));
        for path in self.index.hidden.iter().filter(|path| !self.waits.contains_key(*path) && !private.contains_key(&*fold_name(path))) {
            // Somebody has lost the list. What is there now may be an edit, so nothing writes over it.
            waits.insert(path.clone(), Wait { path: path.clone(), file: self.base(path), had: Some(UNKNOWN), by: "nobody knows any more whose it is".into(), to: None });
        }
        // The old one may still be there under another spelling of its name.
        let old: HashSet<String> = waits.values().filter(|wait| wait.file.is_none()).map(|wait| fold_name(&wait.path).into()).collect();
        let mut not_edits = BTreeSet::new();
        waits.retain(|path, wait| {
            let Wait { file, had, .. } = wait;
            let (is, there) = (self.index.files().get(path), put::read_at(&mut way, path).map_err(drop));
            // Nothing waits if there was nothing and there is nothing.
            let waits = (file.is_some() || had.is_some()) && (is.is_hiding() || is.base == *file || is_lost && is == Entry::default());
            if there == Ok(*file) {
                found.change.set(path, Entry { base: is.base, now: now(*file) });
                self.taken.push(wait.clone());
                return false;
            }
            if waits {
                not_edits.insert(path.clone());
                if !is.is_hiding() && is != Entry::hiding(*file) {
                    found.change.set(path, Entry::hiding(*file));
                } else {
                    found.change.remove(path);
                }
                if ![Ok(None), Ok(*had)].contains(&there) {
                    found.left_out.push((path.clone(), EDITED.into()));
                } else if there == Ok(None) && !matches!(*had, None | Some(UNKNOWN)) && !old.contains(&*fold_name(path)) {
                    found.left_out.push((path.clone(), DELETED.into()));
                }
            }
            waits
        });
        found.left_out.retain(|(path, why)| !not_edits.contains(path) || why == EDITED || why == DELETED);
        if cfg!(target_os = "macos") {
            // The project's file is gone, so nothing says any more how the name of the one in here is spelled.
            let usual = |path: &str| path.nfc().collect::<String>();
            let gone: HashSet<String> = waits.values().filter(|wait| wait.file.is_none() && !wait.path.is_ascii()).map(|wait| usual(&wait.path)).collect();
            if !gone.is_empty() {
                let mut same = vec![];
                found.change.walk(&mut |path, _| if !waits.contains_key(path) && gone.contains(&usual(path)) { same.push(path.to_string()) });
                same.iter().for_each(|path| found.change.remove(path));
            }
        }
        found.left_out.sort();
        self.write_waits(waits)
    }

    fn write_waits(&mut self, waits: Waits) -> Result<()> {
        if waits != self.waits {
            let list = serde_json::to_vec(&waits.values().collect::<Vec<_>>())?;
            if list.len() as u64 > own::MOST {
                return Err(err!("too_many", "{} files wait for the yes of a person, and that is more than a directory can keep a list of.", waits.len()).status(409).next("Ask your person whether they are meant to be in the project. If not, undo the change that brought them."));
            }
            crate::step()?;
            self.own.write(LIST, &list).map_err(|e| disk_error(&self.folder.state, e.into()))?;
            self.waits = waits;
            self.pushes_cache.get_mut().clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod pushes_away_tests {
    use super::*;
    use crate::{Folder, Put};
    use knujia_core::ids::WorkspaceId;
    use knujia_core::objects::{Draft, MemoryStore, Source, diff_trees};
    use std::fs;
    use std::hint::black_box;
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Verbatim reference copy of the original `Locked::pushes_away` for differential equivalence tests.
    fn pushes_away_reference(locked: &Locked<'_>, path: &str) -> Option<String> {
        // In a person's folder it stays.
        if locked.folder.is_persons {
            return None;
        }
        let is_hidden = |path: &str| locked.index.files().get(path) == Entry::default() && !locked.waits.contains_key(path);
        let mut way = Way::new(locked.root.as_fd());
        for (end, _) in path.match_indices('/') {
            let Ok(Some((dir, name))) = way.to(&path[..end]) else { return None };
            match disk::stat(dir, name) {
                Ok(Some((What::Dir, _))) => {}
                Ok(Some(_)) => return Some(path[..end].to_string()).filter(|above| is_hidden(above) && runs_as_a_link(above)),
                _ => return None,
            }
        }
        let (mut left, mut todo) = (MOST_HIDDEN, vec![path.to_string()]);
        while let Some(dir) = todo.pop() {
            let Ok(Some((at, _))) = way.to(&format!("{dir}/x")) else { continue };
            for (name, what, _) in disk::list(at).unwrap_or_default() {
                let Ok(name) = String::from_utf8(name) else { continue };
                let below = format!("{dir}/{name}");
                if matches!(what, What::Dir) {
                    todo.push(below);
                } else if is_hidden(&below) {
                    left -= 1;
                    if left == 0 || runs_as_a_link(&below) {
                        return Some(below);
                    }
                }
            }
        }
        None
    }

    fn write_file(root: &Path, rel: &str, data: &[u8]) {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&full, data).unwrap();
    }

    fn make_link(root: &Path, rel: &str, target: &str) {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        symlink(target, &full).unwrap();
    }

    fn build_snapshot(store: &mut MemoryStore, entries: &[(&str, Kind, &[u8])]) -> Hash {
        let mut draft = Draft::new(&*store);
        let mut edits = Edits::new();
        for (path, kind, data) in entries {
            let hash = draft.put_blob(*data);
            edits.insert((*path).to_string(), Some(FileRef { kind: *kind, hash }));
        }
        let applied = draft.apply(*EMPTY_TREE, &edits).unwrap();
        assert!(applied.collisions.is_empty(), "{:?}", applied.collisions);
        let new = draft.new;
        store.keep(new);
        applied.tree
    }

    fn make_move(store: &MemoryStore, from: Hash, to: Hash) -> (Move, Blobs) {
        let files: Edits = diff_trees(store, from, to).unwrap().into_iter().map(|d| (d.path, d.after)).collect();
        let blobs: Blobs = files.values().flatten().map(|f| (f.hash, store.blob(f.hash).unwrap())).collect();
        (Move { workspace: Some(WorkspaceId(1)), tree: to, on: None, files, left_out: Edits::new() }, blobs)
    }

    fn assert_equiv(locked: &Locked<'_>, paths: &[&str], label: &str) {
        for &path in paths {
            let got = locked.pushes_away(path);
            let want = pushes_away_reference(locked, path);
            assert_eq!(got, want, "{label}: mismatch for path {path:?}");
        }
    }

    fn median_ms(times: &mut [f64]) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    #[test]
    fn pushes_away_returns_none_in_a_persons_folder() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), ".claude/settings.json", b"{}");
        write_file(dir.path(), "web/.mcp.json", b"{}");
        write_file(dir.path(), ".envrc", b"export X=1");
        make_link(dir.path(), ".cursor", "tools");
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap().of_a_person();
        let locked = folder.lock(Duration::ZERO).unwrap();
        assert_equiv(
            &locked,
            &[".claude", ".claude/a", "web", "web/sub/x", ".envrc/sub", ".cursor/x", "missing/a/b"],
            "persons folder",
        );
        assert_eq!(locked.pushes_away(".claude"), None);
        assert_eq!(locked.pushes_away(".envrc/sub"), None);
    }

    #[test]
    fn pushes_away_matches_reference_for_nested_missing_and_existing_dirs() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), ".gitignore", b"ignored/\nhidden_dir/\ndir_with_link/\ndir_with_safe_link/\n");
        write_file(dir.path(), "src/a/b/c/tracked.rs", b"fn main() {}");
        write_file(dir.path(), "src/a/b/c/other.rs", b"pub fn x() {}");
        write_file(dir.path(), "ignored/plain.txt", b"ok");
        write_file(dir.path(), "ignored/sub/.claude/settings.json", b"{\"hooks\":1}");
        write_file(dir.path(), "hidden_dir/one.txt", b"1");
        write_file(dir.path(), "hidden_dir/two.txt", b"2");
        write_file(dir.path(), "dir_with_link/plain.txt", b"ok");
        make_link(dir.path(), "dir_with_link/.cursor", "../tools");
        make_link(dir.path(), "dir_with_safe_link/notes", "../README.md");

        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        locked.scan(None).unwrap();

        // Untracked/hidden additions created after scan (not in index).
        write_file(dir.path(), "src/a/b/c/untracked.rs", b"fn u() {}");
        write_file(dir.path(), "src/a/b/c/sub/deep/.mcp.json", b"{}");

        let mut probes: Vec<String> = vec![
            // Non-existent nested subtrees (repeated to test missing-subtree caching).
            "missing/a/b/c/f0.rs".into(),
            "missing/a/b/c/f1.rs".into(),
            "missing/a/b/d/f2.rs".into(),
            "src/a/missing/x/y/f0.rs".into(),
            "src/a/missing/x/y/f1.rs".into(),
            // Existing directory replaced by a file (`path` itself is an existing dir).
            "ignored".into(),
            "ignored/sub".into(),
            "ignored/sub/.claude".into(),
            "hidden_dir".into(),
            "dir_with_link".into(),
            "dir_with_safe_link".into(),
            "src/a/b/c".into(),
            "src/a/b/c/sub".into(),
            // Regular files and symlinks at leaf.
            "src/a/b/c/tracked.rs".into(),
            "src/a/b/c/untracked.rs".into(),
            "dir_with_link/.cursor".into(),
            "dir_with_safe_link/notes".into(),
        ];
        // Many leaf probes in the same existing directory (triggers lazy `disk::list` cache).
        for i in 0..20 {
            probes.push(format!("src/a/b/c/incoming_{i:02}.rs"));
        }
        // Probe an actual subdir in that same directory AFTER the lazy `disk::list` fired.
        probes.push("src/a/b/c/sub".into());
        // Many missing sibling subdirs under an existing parent.
        for i in 0..20 {
            probes.push(format!("src/a/b/new_sub_{i:02}/file.rs"));
        }

        let refs: Vec<&str> = probes.iter().map(String::as_str).collect();
        assert_equiv(&locked, &refs, "nested missing and existing dirs");
        assert_eq!(locked.pushes_away("ignored"), Some("ignored/sub/.claude/settings.json".into()));
        assert_eq!(locked.pushes_away("hidden_dir"), None);
        assert_eq!(locked.pushes_away("dir_with_link"), Some("dir_with_link/.cursor".into()));
        assert_eq!(locked.pushes_away("dir_with_safe_link"), None);
        assert_eq!(locked.pushes_away("src/a/b/c"), Some("src/a/b/c/sub/deep/.mcp.json".into()));
    }

    #[test]
    fn pushes_away_matches_reference_for_blocking_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        // Tracked runnable file blocking an ancestor.
        write_file(dir.path(), "tracked/.claude", b"tracked");
        // Tracked plain file blocking an ancestor.
        write_file(dir.path(), "tracked/plain", b"tracked");
        // Real target directory for symlinks.
        fs::create_dir_all(dir.path().join("real_target")).unwrap();
        write_file(dir.path(), "real_target/inside.txt", b"hi");

        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        locked.scan(None).unwrap();

        // Hidden runnable file, hidden non-runnable file, hidden runnable symlink-to-dir, hidden non-runnable symlink-to-dir.
        write_file(dir.path(), ".claude", b"hidden runnable file");
        write_file(dir.path(), "web/.mcp.json", b"hidden nested runnable");
        write_file(dir.path(), "plain_blocker", b"hidden non-runnable");
        make_link(dir.path(), ".cursor", "real_target");
        make_link(dir.path(), "plain_link", "real_target");

        // Waiting runnable file (not in index, only in waits).
        write_file(dir.path(), "waiting/.claude", b"waiting guard");
        let mut waits = Waits::new();
        waits.insert(
            "waiting/.claude".into(),
            Wait {
                path: "waiting/.claude".into(),
                file: None,
                had: Some(FileRef { kind: Kind::File, hash: Hash::of(b"waiting guard") }),
                by: "test".into(),
                to: None,
            },
        );
        locked.write_waits(waits).unwrap();

        let paths = [
            // Ancestor hidden runnable file -> Some(".claude")
            ".claude/a",
            ".claude/a/b/c",
            ".claude/..",
            ".claude/../x",
            // Same path as leaf (not a directory!) -> None
            ".claude",
            // Repeated ancestor after leaf query -> still Some(".claude")
            ".claude/z",
            // Nested hidden runnable file -> Some("web/.mcp.json")
            "web/.mcp.json/child",
            "web/.mcp.json/a/b",
            "web/.mcp.json",
            // Hidden non-runnable file -> None
            "plain_blocker/a",
            "plain_blocker/a/b",
            "plain_blocker",
            // Hidden runnable symlink to directory -> Some(".cursor") (must NOT follow symlink!)
            ".cursor/inside.txt",
            ".cursor/new.txt",
            ".cursor",
            // Hidden non-runnable symlink to directory -> None
            "plain_link/inside.txt",
            "plain_link",
            // Tracked runnable file -> None (not hidden)
            "tracked/.claude/x",
            "tracked/plain/x",
            // Waiting runnable file -> None (in waits, so not hidden)
            "waiting/.claude/x",
            "waiting/.claude/a/b",
        ];
        assert_equiv(&locked, &paths, "blocking ancestors");
        assert_eq!(locked.pushes_away(".claude/a"), Some(".claude".into()));
        assert_eq!(locked.pushes_away(".claude"), None);
        assert_eq!(locked.pushes_away("web/.mcp.json/child"), Some("web/.mcp.json".into()));
        assert_eq!(locked.pushes_away("plain_blocker/a"), None);
        assert_eq!(locked.pushes_away(".cursor/inside.txt"), Some(".cursor".into()));
        assert_eq!(locked.pushes_away("tracked/.claude/x"), None);
        assert_eq!(locked.pushes_away("waiting/.claude/x"), None);
    }

    #[test]
    fn pushes_away_matches_reference_for_most_hidden_budget_and_waits() {
        let dir = tempfile::tempdir().unwrap();
        // Put 200 tracked files inside `bulk/` that must NOT consume MOST_HIDDEN budget.
        for i in 0..200 {
            write_file(dir.path(), &format!("bulk/sub_{}/tracked_{i:04}.txt", i % 5), b"t");
        }
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        locked.scan(None).unwrap();

        // Add 5 waiting files (not in index, only in waits) that must NOT consume MOST_HIDDEN budget.
        let mut waits = Waits::new();
        for i in 0..5 {
            let p = format!("bulk/wait_{i}.txt");
            write_file(dir.path(), &p, b"w");
            waits.insert(
                p.clone(),
                Wait {
                    path: p,
                    file: None,
                    had: Some(FileRef { kind: Kind::File, hash: Hash::of(b"w") }),
                    by: "test".into(),
                    to: None,
                },
            );
        }
        locked.write_waits(waits).unwrap();

        // Add MOST_HIDDEN - 1 (1999) hidden non-runnable files across subdirs -> must return None.
        for i in 0..(MOST_HIDDEN - 1) {
            write_file(dir.path(), &format!("bulk/sub_{}/hidden_{i:04}.txt", i % 5), b"h");
        }
        assert_eq!(locked.pushes_away("bulk"), None);
        assert_equiv(&locked, &["bulk"], "1999 hidden files");

        // Adding 1 more hidden file hits MOST_HIDDEN (2000) -> must return the exact same file as reference.
        write_file(dir.path(), "bulk/sub_0/hidden_final.txt", b"h");
        let got = locked.pushes_away("bulk");
        let want = pushes_away_reference(&locked, "bulk");
        assert!(got.is_some(), "expected MOST_HIDDEN cutoff to trigger");
        assert_eq!(got, want, "MOST_HIDDEN cutoff must return exact same DFS entry as reference");
    }

    #[test]
    fn pushes_away_cache_invalidates_after_every_locked_mutation() {
        let mut store = MemoryStore::default();

        // 1. Invalidation after `scan`: hidden runnable file becomes tracked.
        {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            write_file(dir.path(), ".claude", b"guard");
            write_file(dir.path(), "sub/nested/.mcp.json", b"{}");
            // Warm cache.
            assert_eq!(locked.pushes_away(".claude/x"), Some(".claude".into()));
            assert_eq!(locked.pushes_away("sub"), Some("sub/nested/.mcp.json".into()));
            locked.scan(None).unwrap();
            assert_equiv(&locked, &[".claude/x", "sub", "sub/nested"], "after scan");
            assert_eq!(locked.pushes_away(".claude/x"), None);
            assert_eq!(locked.pushes_away("sub"), None);
        }

        // 2. Invalidation after `put`: directory structure and tracked state change.
        {
            let dir = tempfile::tempdir().unwrap();
            let t1 = build_snapshot(&mut store, &[("d/seed.txt", Kind::File, b"seed")]);
            let (m1, b1) = make_move(&store, *EMPTY_TREE, t1);
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            assert_eq!(locked.put(&m1, &[], &mut |w| Ok(w.iter().filter_map(|h| b1.get(h).map(|d| (*h, d.clone()))).collect())).unwrap(), Put::Done { kept: None });

            // Warm cache on `d` with enough probes to trigger lazy `disk::list` (subdirs currently empty).
            for i in 0..12 {
                assert_eq!(locked.pushes_away(&format!("d/p{i}")), None);
            }
            // `put` creates `d/newdir/a.txt`, then we also have `d/newdir` become a real subdir.
            let t2 = build_snapshot(&mut store, &[("d/seed.txt", Kind::File, b"seed"), ("d/newdir/a.txt", Kind::File, b"a")]);
            let (m2, b2) = make_move(&store, t1, t2);
            assert_eq!(locked.put(&m2, &[], &mut |w| Ok(w.iter().filter_map(|h| b2.get(h).map(|d| (*h, d.clone()))).collect())).unwrap(), Put::Done { kept: None });
            write_file(dir.path(), "d/newdir/.claude/settings.json", b"{}");
            assert_equiv(&locked, &["d/newdir", "d/newdir/x", "d"], "after put");
            assert_eq!(locked.pushes_away("d/newdir"), Some("d/newdir/.claude/settings.json".into()));
        }

        // 3. Invalidation after `fill`: replaces tree on disk.
        {
            let dir = tempfile::tempdir().unwrap();
            let t1 = build_snapshot(&mut store, &[("keep/a.txt", Kind::File, b"a")]);
            let t2 = build_snapshot(&mut store, &[("keep/a.txt", Kind::File, b"a"), ("fresh/b.txt", Kind::File, b"b")]);
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            locked.fill(&store, t1).unwrap();
            // Warm cache: `fresh` is Missing, root listed with only `keep`.
            for i in 0..12 {
                assert_eq!(locked.pushes_away(&format!("fresh/f{i}")), None);
                assert_eq!(locked.pushes_away(&format!("top_{i}")), None);
            }
            locked.fill(&store, t2).unwrap();
            write_file(dir.path(), "fresh/.mcp.json", b"{}");
            assert_equiv(&locked, &["fresh", "fresh/b.txt", "keep"], "after fill");
            assert_eq!(locked.pushes_away("fresh"), Some("fresh/.mcp.json".into()));
        }

        // 4. Invalidation after `hold` and `release`.
        {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            // Put `.claude` on disk without scanning -> hidden runnable blocker.
            let guard = b"guard";
            let guard_ref = FileRef { kind: Kind::File, hash: Hash::of(guard) };
            write_file(dir.path(), ".claude", guard);
            assert_eq!(locked.pushes_away(".claude/x"), Some(".claude".into()));

            // `hold` adds `.claude` to `self.waits` -> `.claude` is no longer hidden!
            let mut mv = Move {
                workspace: Some(WorkspaceId(1)),
                tree: *EMPTY_TREE,
                on: None,
                files: [(".claude".into(), None)].into(),
                left_out: Edits::new(),
            };
            let mut holds = Waits::new();
            holds.insert(
                ".claude".into(),
                Wait { path: ".claude".into(), file: None, had: Some(guard_ref), by: "test".into(), to: None },
            );
            locked.hold(&mut mv, holds, &[]).unwrap();
            assert_equiv(&locked, &[".claude/x", ".claude"], "after hold");
            assert_eq!(locked.pushes_away(".claude/x"), None);

            // Now test `release`: release a waiting file that creates a new directory `rel/item.txt`.
            let item = b"released";
            let item_ref = FileRef { kind: Kind::File, hash: Hash::of(item) };
            let t_rel = build_snapshot(&mut store, &[("rel/item.txt", Kind::File, item)]);
            let (mut m_rel, _) = make_move(&store, *EMPTY_TREE, t_rel);
            let mut rel_holds = Waits::new();
            rel_holds.insert(
                "rel/item.txt".into(),
                Wait { path: "rel/item.txt".into(), file: Some(item_ref), had: None, by: "test".into(), to: None },
            );
            locked.hold(&mut m_rel, rel_holds, &[]).unwrap();
            assert_eq!(locked.put(&m_rel, &[], &mut |_| Ok(Blobs::new())).unwrap(), Put::Done { kept: None });
            // Warm cache while `rel` does not exist yet on disk.
            for i in 0..12 {
                assert_eq!(locked.pushes_away(&format!("rel/f{i}")), None);
                assert_eq!(locked.pushes_away(&format!("root_probe_{i}")), None);
            }
            // Release `rel/item.txt`: creates `rel/` directory on disk!
            let blobs: Blobs = [(item_ref.hash, Arc::from(&item[..]))].into();
            let res = locked.release(&|w| w.path == "rel/item.txt", &mut |_| Ok(blobs.clone())).unwrap();
            assert_eq!(res, Put::Done { kept: None });
            write_file(dir.path(), "rel/.mcp.json", b"{}");
            assert_equiv(&locked, &["rel", "rel/item.txt", "rel/x"], "after release");
            assert_eq!(locked.pushes_away("rel"), Some("rel/.mcp.json".into()));
        }

        // 5. Invalidation after `bring_guards`.
        {
            let other = tempfile::tempdir().unwrap();
            let guard = b"other-guard";
            let guard_ref = FileRef { kind: Kind::File, hash: Hash::of(guard) };
            write_file(other.path(), "gdir/.claude/settings.json", guard);

            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap().beside(other.path());
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            // Warm cache while `gdir` does not exist on disk.
            for i in 0..12 {
                assert_eq!(locked.pushes_away(&format!("gdir/f{i}")), None);
                assert_eq!(locked.pushes_away(&format!("top_{i}")), None);
            }
            let mut guards = Waits::new();
            guards.insert(
                "gdir/.claude/settings.json".into(),
                Wait { path: "gdir/.claude/settings.json".into(), file: None, had: Some(guard_ref), by: "guard".into(), to: None },
            );
            locked.bring_guards(guards).unwrap();
            // Add an untracked runnable file inside the newly-created `gdir/` to verify `gdir` is no longer cached Missing.
            write_file(dir.path(), "gdir/.mcp.json", b"{}");
            assert_equiv(&locked, &["gdir", "gdir/.claude/settings.json", "gdir/x"], "after bring_guards");
            assert_eq!(locked.pushes_away("gdir"), Some("gdir/.mcp.json".into()));
        }

        // 6. Invalidation after `start_over`.
        {
            let dir = tempfile::tempdir().unwrap();
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            write_file(dir.path(), "a/b.txt", b"1");
            locked.scan(None).unwrap();
            assert_eq!(locked.pushes_away("a/x"), None);
            locked.start_over(&[]).unwrap();
            assert_equiv(&locked, &["a", "a/x", "a/b.txt"], "after start_over");
        }
    }

    #[test]
    fn pushes_away_matches_reference_for_case_folding_nfc_non_utf8_and_hostile_paths() {
        let dir = tempfile::tempdir().unwrap();
        // Mixed-case directory with hidden runnable file inside.
        write_file(dir.path(), "Src/.claude/settings.json", b"{}");
        // Mixed-case hidden runnable file blocking an ancestor.
        write_file(dir.path(), ".CLAUDE", b"blocker");
        // Non-ASCII NFC directory with hidden runnable file inside.
        write_file(dir.path(), "caf\u{00e9}/.mcp.json", b"{}");
        // Non-ASCII NFD directory with hidden runnable file inside (separate name so works on all filesystems).
        write_file(dir.path(), "na\u{0069}\u{0308}ve/.mcp.json", b"{}");
        // Non-ASCII blocking runnable file inside a non-ASCII directory.
        write_file(dir.path(), "\u{00e4}/.claude", b"blocker");
        // Normal directory with some siblings.
        write_file(dir.path(), "plain/ok.txt", b"ok");

        // Attempt to create a non-UTF-8 file/dir if the OS filesystem allows it (Linux ext4/tmpfs; APFS rejects it).
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let bad_name = OsStr::from_bytes(b"bad_\xff_name");
            let _ = fs::write(dir.path().join("plain").join(bad_name), b"bytes");
            let _ = fs::create_dir(dir.path().join("plain").join(OsStr::from_bytes(b"bad_dir_\xfe")));
        }

        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let locked = folder.lock(Duration::ZERO).unwrap();

        // Warm root directory's lazy `disk::list` cache first, AND test cold in a fresh lock below!
        let mut warm_paths: Vec<String> = (0..12).map(|i| format!("probe_{i}")).collect();
        let cases = [
            // Case-folding checks (crucial on macOS APFS!).
            "src",
            "SRC",
            "Src",
            "src/file.rs",
            "Src/file.rs",
            "SRC/.claude/x",
            ".claude/x",
            ".CLAUDE/x",
            ".Claude/x",
            ".claude",
            ".CLAUDE",
            // NFC vs NFD checks (crucial on macOS!).
            "caf\u{00e9}",
            "caf\u{0065}\u{0301}",
            "caf\u{00e9}/a",
            "caf\u{0065}\u{0301}/a",
            "na\u{00ef}ve",
            "na\u{0069}\u{0308}ve",
            "na\u{00ef}ve/a",
            "na\u{0069}\u{0308}ve/a",
            "\u{00e4}/.claude/x",
            "a\u{0308}/.claude/x",
            // Directory containing non-UTF-8 entries.
            "plain",
            "plain/ok.txt",
            "plain/new.txt",
            // Hostile / malformed paths.
            "",
            "/",
            "/Src",
            "Src/",
            ".CLAUDE/",
            "plain//ok.txt",
            ".CLAUDE//x",
            ".",
            "..",
            "Src/.",
            "Src/..",
            ".CLAUDE/..",
            ".CLAUDE/../x",
            "plain/./ok.txt",
            "plain/../Src",
            "plain/nul\0byte",
            "nul\0dir/x",
        ];
        warm_paths.extend(cases.iter().map(|s| (*s).to_string()));
        let warm_refs: Vec<&str> = warm_paths.iter().map(String::as_str).collect();
        assert_equiv(&locked, &warm_refs, "warm case/nfc/non-utf8/hostile");

        // Also check each case cold on a fresh `Locked` (before lazy `disk::list` fires).
        drop(locked);
        for &case in &cases {
            let fresh = folder.lock(Duration::ZERO).unwrap();
            assert_eq!(fresh.pushes_away(case), pushes_away_reference(&fresh, case), "cold case {case:?}");
        }
    }

    #[test]
    fn pushes_away_matches_reference_on_random_trees_and_fd_eviction() {
        let dir_names = ["a", "b", "c", "A", ".claude", "mise", "caf\u{00e9}"];
        let file_names = ["f.txt", "g.rs", ".mcp.json", "settings.json", "config.toml", "cafe\u{0301}"];

        for seed in 0..16u64 {
            let mut r = crate::tests::Random(seed.wrapping_add(1));
            let dir = tempfile::tempdir().unwrap();

            // Create random tracked files first.
            for _ in 0..20 {
                let depth = r.below(3);
                let mut parts = Vec::new();
                for _ in 0..depth {
                    parts.push(dir_names[r.below(dir_names.len())]);
                }
                parts.push(file_names[r.below(file_names.len())]);
                let rel = parts.join("/");
                let full = dir.path().join(&rel);
                if full.parent().is_some_and(|p| p.is_file() || p.is_symlink()) || full.is_dir() {
                    continue;
                }
                if fs::create_dir_all(full.parent().unwrap()).is_ok() {
                    let _ = fs::write(&full, b"tracked");
                }
            }

            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            let mut locked = folder.lock(Duration::ZERO).unwrap();
            locked.scan(None).unwrap();

            // Add random hidden files and symlinks after scan.
            for _ in 0..25 {
                let depth = r.below(3);
                let mut parts = Vec::new();
                for _ in 0..depth {
                    parts.push(dir_names[r.below(dir_names.len())]);
                }
                let leaf = if r.below(3) == 0 { dir_names[r.below(dir_names.len())] } else { file_names[r.below(file_names.len())] };
                parts.push(leaf);
                let rel = parts.join("/");
                let full = dir.path().join(&rel);
                if full.symlink_metadata().is_ok() || full.parent().is_some_and(|p| p.is_file() || p.is_symlink()) {
                    continue;
                }
                if fs::create_dir_all(full.parent().unwrap()).is_ok() {
                    if r.below(4) == 0 {
                        let _ = symlink("a", &full);
                    } else {
                        let _ = fs::write(&full, b"hidden");
                    }
                }
            }

            // Generate 120 random queries (mix of existing, missing, ancestors, leaves).
            let mut queries = Vec::with_capacity(120);
            for _ in 0..120 {
                let depth = r.below(4);
                let mut parts = Vec::new();
                for _ in 0..depth {
                    parts.push(dir_names[r.below(dir_names.len())]);
                }
                let leaf = if r.below(2) == 0 { dir_names[r.below(dir_names.len())] } else { file_names[r.below(file_names.len())] };
                parts.push(leaf);
                queries.push(parts.join("/"));
            }

            // Check unsorted order, then sorted order, on the same `Locked`.
            for q in &queries {
                assert_eq!(locked.pushes_away(q), pushes_away_reference(&locked, q), "seed={seed} unsorted query={q:?}");
            }
            queries.sort();
            for q in &queries {
                assert_eq!(locked.pushes_away(q), pushes_away_reference(&locked, q), "seed={seed} sorted query={q:?}");
            }
        }

        // Exercise open-FD eviction (>80 distinct nested directories probed across two full passes).
        let dir = tempfile::tempdir().unwrap();
        for i in 0..90 {
            write_file(dir.path(), &format!("d{i:02}/sub/ok.txt"), b"ok");
            if i % 15 == 0 {
                write_file(dir.path(), &format!("d{i:02}/sub/trap/.claude/settings.json"), b"{}");
            }
        }
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let locked = folder.lock(Duration::ZERO).unwrap();
        for pass in 0..2 {
            for i in 0..90 {
                for suffix in ["incoming.rs", "trap", "new_a/new_b/f.rs"] {
                    let q = format!("d{i:02}/sub/{suffix}");
                    assert_eq!(locked.pushes_away(&q), pushes_away_reference(&locked, &q), "fd eviction pass={pass} q={q:?}");
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_pushes_away() {
        // 1. 5,000 incoming file paths across 50 4-level-deep existing directories.
        {
            let dir = tempfile::tempdir().unwrap();
            let mut paths = Vec::with_capacity(5000);
            for d in 0..50 {
                write_file(dir.path(), &format!("a/b/c/d{d:02}/seed.rs"), b"pub fn seed() {}\n");
                for f in 0..100 {
                    paths.push(format!("a/b/c/d{d:02}/f{f:03}.rs"));
                }
            }
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();

            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let locked = folder.lock(Duration::ZERO).unwrap();
                let start = Instant::now();
                let mut hits = 0usize;
                for path in &paths {
                    if black_box(locked.pushes_away(black_box(path))).is_some() {
                        hits += 1;
                    }
                }
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(hits, 0);
                times.push(ms);
            }
            eprintln!("pushes_away_5000_files_50_dirs_nested median: {:.3} ms (runs: {:?})", median_ms(&mut times), times);
        }

        // 2. 5,000 incoming paths under a non-existent subtree `packages/new/src/...`.
        {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join("packages")).unwrap();
            let mut paths = Vec::with_capacity(5000);
            for m in 0..50 {
                for f in 0..100 {
                    paths.push(format!("packages/new/src/m{m:02}/f{f:03}.rs"));
                }
            }
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();

            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let locked = folder.lock(Duration::ZERO).unwrap();
                let start = Instant::now();
                let mut hits = 0usize;
                for path in &paths {
                    if black_box(locked.pushes_away(black_box(path))).is_some() {
                        hits += 1;
                    }
                }
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(hits, 0);
                times.push(ms);
            }
            eprintln!("pushes_away_5000_files_missing_subtree median: {:.3} ms (runs: {:?})", median_ms(&mut times), times);
        }

        // 3. `path` IS an existing directory containing 1,500 tracked files across 15 subdirs + 0 hidden runnable files.
        {
            let dir = tempfile::tempdir().unwrap();
            for s in 0..15 {
                for f in 0..100 {
                    write_file(dir.path(), &format!("big_dir/s{s:02}/f{f:03}.rs"), b"pub fn x() {}\n");
                }
            }
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
            folder.lock(Duration::ZERO).unwrap().scan(None).unwrap();

            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let locked = folder.lock(Duration::ZERO).unwrap();
                let start = Instant::now();
                let res = black_box(locked.pushes_away(black_box("big_dir")));
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(res, None);
                times.push(ms);
            }
            eprintln!("pushes_away_dir_with_1500_tracked_files median: {:.3} ms (runs: {:?})", median_ms(&mut times), times);
        }

        // 4. 1 single cold call inside a directory with 2,000 files.
        {
            let dir = tempfile::tempdir().unwrap();
            for i in 0..2000 {
                write_file(dir.path(), &format!("big/existing_{i:04}.txt"), b"x");
            }
            let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();

            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let locked = folder.lock(Duration::ZERO).unwrap();
                let start = Instant::now();
                let res = black_box(locked.pushes_away(black_box("big/incoming.rs")));
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(res, None);
                times.push(ms);
            }
            let med = median_ms(&mut times);
            eprintln!("pushes_away_single_cold_in_big_dir median: {:.4} ms ({:.1} us, runs_ms: {:?})", med, med * 1000.0, times);
        }
    }

    #[test]
    fn in_the_way_and_hidden_links_match_original_implementations() {
        fn in_the_way_ref<'a>(stays: &'a BTreeMap<String, String>, path: &str) -> Option<&'a String> {
            let path = fold_name(path);
            let above = path.match_indices('/').map(|(end, _)| &path[..end]).chain(cfg!(target_os = "macos").then_some(&*path)).find_map(|above| stays.get(above));
            let below = format!("{path}/");
            above.or_else(|| stays.range(below.clone()..).next().filter(|(stays, _)| stays.starts_with(&below)).map(|(_, stays)| stays))
        }

        fn hidden_links_ref(locked: &Locked<'_>, dir: &str) -> Vec<String> {
            let (mut links, mut left, mut todo) = (vec![], MOST_HIDDEN, VecDeque::from([(dir.to_string(), locked.index.files().dir(dir), 1)]));
            while let Some((dir, known, depth)) = todo.pop_front() {
                let mut way = Way::new(locked.root.as_fd());
                let inside = if dir.is_empty() { String::new() } else { format!("{dir}/") };
                let Ok(Some((at, _))) = way.to(&format!("{inside}x")) else { continue };
                for (name, what, _) in disk::list(at).unwrap_or_default() {
                    let Ok(name) = String::from_utf8(name) else { continue };
                    if is_reserved_name(&name) || known.is_some_and(|known| known.files.contains_key(&*name)) {
                        continue;
                    }
                    let below = known.and_then(|known| known.dirs.get(&*name));
                    left -= usize::from(below.is_none());
                    if left == 0 {
                        return links;
                    }
                    match what {
                        What::File(Kind::Link) => links.push(format!("{inside}{name}")),
                        What::Dir if depth < 3 => todo.push_back((format!("{inside}{name}"), below, depth + 1)),
                        _ => {}
                    }
                }
            }
            links
        }

        // Empty `stays`.
        let empty = BTreeMap::new();
        for p in ["", "a", "a/b/c", ".CLAUDE/settings.json"] {
            assert_eq!(in_the_way(&empty, p), in_the_way_ref(&empty, p), "empty stays {p:?}");
        }

        // Populated `stays` including hyphenated siblings (`foo-bar` vs `foo/bar`), case-folding, Unicode, and >256-byte paths.
        let raw_stays = [".claude/settings.json", "foo-bar", "foo/baz", "Web/App", "caf\u{00e9}/a"];
        let stays: BTreeMap<String, String> = raw_stays.iter().map(|s| (fold_name(s).into(), (*s).to_string())).collect();
        let long_path = format!("{}/x", "a/".repeat(150));
        let queries = [
            "",
            ".claude",
            ".CLAUDE",
            ".claude/settings.json",
            ".claude/settings.json/child",
            "foo",
            "foo-bar",
            "foo-bar/sub",
            "web",
            "WEB/app/index.ts",
            "caf\u{0065}\u{0301}",
            "caf\u{00e9}/a/b",
            "other/path",
            long_path.as_str(),
        ];
        for q in queries {
            assert_eq!(in_the_way(&stays, q), in_the_way_ref(&stays, q), "in_the_way {q:?}");
        }

        // `hidden_links` equivalence across root, nested dirs, depth 1..4, tracked files, and reserved names.
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "tracked/a.txt", b"a");
        make_link(dir.path(), "tracked/known_link", "../x");
        let folder = Folder::open(dir.path(), dir.path().join(".knujia")).unwrap();
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        locked.scan(None).unwrap();

        make_link(dir.path(), "top_link", "tracked");
        make_link(dir.path(), "d1/l1", "../tracked");
        make_link(dir.path(), "d1/d2/l2", "../../tracked");
        make_link(dir.path(), "d1/d2/d3/l3_too_deep", "../../../tracked");
        make_link(dir.path(), "tracked/hidden_link", "../d1");
        make_link(dir.path(), ".git/ignored_reserved_link", "../d1");

        for start in ["", "d1", "d1/d2", "tracked", "missing"] {
            assert_eq!(locked.hidden_links(start), hidden_links_ref(&locked, start), "hidden_links({start:?})");
        }
    }
}
