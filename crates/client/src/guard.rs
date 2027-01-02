//! Nothing that an agent or a folder sends has a secret in it. Everything of theirs goes through here right
//! before it leaves: files, what somebody says, why something lands, and what proves it.

use crate::local::{self, Config};
use crate::project_of;
use knujia_core::leaks::{Leaks, Value};
use knujia_core::{Error, Hash, Result, err};
use knujia_folder::{Own, secrets};
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

/// The home of the process that looks after all folders on this computer. Only that one can go to those of other
/// projects without a question to the person, and all files go through it.
pub static ALL: OnceLock<PathBuf> = OnceLock::new();

/// Matches `knujia_folder::seals::MOST`: nobody has a larger sealed list.
const SEALED_MOST: u64 = 16 << 20;
/// Matches `knujia_folder::disk::settled`: wait past coarse filesystem clock ticks before trusting timestamps.
const SETTLE_NS: i64 = 20_000_000;

const MAX_PLACES: usize = 16;
const MAX_DIRS: usize = 512;
const MAX_ASSEMBLED: usize = 64;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

/// What has to stay here, for somebody who works in `dir`. Cached across calls and stat-validated
/// against disk on every call so edits, replacements, deletions, and new projects are seen at once.
pub fn leaks(dir: Option<&Path>) -> Result<Arc<Leaks>> {
    leaks_for(dir, ALL.get().map(PathBuf::as_path), &[])
}

/// Like [`leaks`], plus `extra` `(path, text)` files no longer on disk (such as secrets just deleted
/// in this directory).
pub fn leaks_with(dir: Option<&Path>, extra: &[(String, Arc<[u8]>)]) -> Result<Arc<Leaks>> {
    leaks_for(dir, ALL.get().map(PathBuf::as_path), extra)
}

#[cfg(test)]
fn leaks_with_home(dir: Option<&Path>, home: Option<&Path>) -> Result<Arc<Leaks>> {
    leaks_for(dir, home, &[])
}

fn leaks_for(dir: Option<&Path>, home: Option<&Path>, extra: &[(String, Arc<[u8]>)]) -> Result<Arc<Leaks>> {
    let own: BTreeSet<&Path> = dir.into_iter().chain(dir.and_then(project_of)).collect();
    let other_dirs = home.map(resolve_places);
    let other: Vec<&Path> = other_dirs.as_deref().unwrap_or_default().iter().map(PathBuf::as_path).filter(|dir| !own.contains(dir)).collect();

    // Grab every cached `DirEntry` in one short lock so steady-state hits do not lock per project.
    let (own_cached, other_cached) = {
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        let tick = cache.tick();
        let mut get = |dir: &Path| {
            cache.dirs.get_mut(dir).map(|slot| {
                slot.used = tick;
                slot.value.clone()
            })
        };
        let own_cached: Vec<Option<Arc<DirEntry>>> = own.iter().map(|dir| get(dir)).collect();
        let other_cached: Vec<Option<Arc<DirEntry>>> = other.iter().map(|dir| get(dir)).collect();
        (own_cached, other_cached)
    };

    let mut own_entries = Vec::with_capacity(own.len());
    for (dir, cached) in own.iter().zip(own_cached) {
        if let Some(entry) = resolve_dir(dir, cached, true)?
            && !entry.entries.is_empty()
        {
            own_entries.push(entry);
        }
    }
    let mut other_entries = Vec::with_capacity(other.len());
    for (dir, cached) in other.iter().zip(other_cached) {
        if let Some(entry) = resolve_dir(dir, cached, false)?
            && !entry.entries.is_empty()
        {
            other_entries.push((dir, entry));
        }
    }

    // Each `DirEntry::version` is globally unique per `(dir, entries)`, so version lists alone
    // identify both the contributing directories and their exact byte contents.
    let key = AssembledKey {
        own: own_entries.iter().map(|entry| entry.version).collect(),
        other: other_entries.iter().map(|(_, entry)| entry.version).collect(),
        extra: extra.iter().map(|(path, text)| (path.clone(), Hash::of(text))).collect(),
    };
    {
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        let tick = cache.tick();
        if let Some(slot) = cache.assembled.get_mut(&key) {
            slot.used = tick;
            return Ok(slot.value.clone());
        }
    }
    let mut leaks = Leaks::default();
    for entry in &own_entries {
        entry.entries.iter().for_each(|(path, text)| leaks.add(path, text));
    }
    for (dir, entry) in &other_entries {
        entry.entries.iter().for_each(|(path, text)| leaks.add(&dir.join(path).display().to_string(), text));
    }
    extra.iter().for_each(|(path, text)| leaks.add(path, text));
    let leaks = Arc::new(leaks);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let tick = cache.tick();
    insert_bounded(&mut cache.assembled, MAX_ASSEMBLED, key, leaks.clone(), tick);
    Ok(leaks)
}

// --- Stat-validated cache ---

#[derive(Default)]
struct Cache {
    clock: u64,
    next_version: u64,
    places: HashMap<(PathBuf, Option<PathBuf>), Slot<Arc<PlacesEntry>>>,
    dirs: HashMap<PathBuf, Slot<Arc<DirEntry>>>,
    assembled: HashMap<AssembledKey, Slot<Arc<Leaks>>>,
}

struct Slot<T> {
    value: T,
    used: u64,
}

impl Cache {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn alloc_version(&mut self) -> u64 {
        self.next_version += 1;
        self.next_version
    }
}

fn insert_bounded<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, Slot<V>>, limit: usize, key: K, value: V, used: u64) {
    map.insert(key, Slot { value, used });
    if map.len() > limit {
        let cutoff = map.values().map(|slot| slot.used).min().unwrap_or(0);
        let mut evicted = false;
        map.retain(|_, slot| {
            if !evicted && slot.used == cutoff {
                evicted = true;
                false
            } else {
                true
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    /// 0 = file, 1 = dir, 2 = symlink, 3 = other.
    kind: u8,
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl FileStamp {
    fn from_meta(meta: &fs::Metadata) -> FileStamp {
        let ft = meta.file_type();
        let kind = if ft.is_file() { 0 } else if ft.is_dir() { 1 } else if ft.is_symlink() { 2 } else { 3 };
        FileStamp {
            kind,
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            size: meta.size(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }
    }

    fn dir_id(&self) -> DirId {
        DirId { dev: self.dev, ino: self.ino, mode: self.mode, uid: self.uid, gid: self.gid }
    }

    fn is_settled(&self, cutoff: (i64, i64)) -> bool {
        self.mtime < cutoff && self.ctime < cutoff
    }
}

/// Identity and permissions of a traversed directory, ignoring `mtime`/`ctime` so unrelated sibling
/// edits in a project root or `.knujia/desk` do not invalidate cached secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirId {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl DirId {
    fn from_meta(meta: &fs::Metadata) -> DirId {
        DirId { dev: meta.dev(), ino: meta.ino(), mode: meta.mode(), uid: meta.uid(), gid: meta.gid() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathState<T> {
    Present(T),
    Missing,
    Denied,
    /// Symlink where a real directory is required, or an unexpected I/O error: never cached as a hit.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Watch {
    /// Directory checked with `lstat`, ignoring timestamps.
    Dir(PathBuf, PathState<DirId>),
    /// File, symlink, or non-directory entry checked with `lstat` (NOFOLLOW), including timestamps.
    Lstat(PathBuf, PathState<FileStamp>),
    /// Path checked with `stat` (following symlinks), matching `fs::read`/`fs::read_dir`.
    Stat(PathBuf, PathState<FileStamp>),
}

impl Watch {
    fn matches(&self) -> bool {
        match self {
            Watch::Dir(path, expected) => !matches!(expected, PathState::Other) && lstat_dir(path) == *expected,
            Watch::Lstat(path, expected) => !matches!(expected, PathState::Other) && lstat_file(path) == *expected,
            Watch::Stat(path, expected) => !matches!(expected, PathState::Other) && stat_follow(path) == *expected,
        }
    }

    fn is_settled(&self, cutoff: (i64, i64)) -> bool {
        match self {
            Watch::Dir(_, PathState::Other) | Watch::Lstat(_, PathState::Other) | Watch::Stat(_, PathState::Other) => false,
            Watch::Dir(_, _) => true,
            Watch::Lstat(_, PathState::Present(stamp)) | Watch::Stat(_, PathState::Present(stamp)) => stamp.is_settled(cutoff),
            Watch::Lstat(_, PathState::Missing | PathState::Denied) | Watch::Stat(_, PathState::Missing | PathState::Denied) => true,
        }
    }
}

fn settled_cutoff() -> (i64, i64) {
    #[cfg(target_os = "linux")]
    let clock = rustix::time::ClockId::RealtimeCoarse;
    #[cfg(not(target_os = "linux"))]
    let clock = rustix::time::ClockId::Realtime;
    let now = rustix::time::clock_gettime(clock);
    let (mut sec, mut nsec) = (now.tv_sec, now.tv_nsec - SETTLE_NS);
    if nsec < 0 {
        sec = sec.saturating_sub(1);
        nsec += 1_000_000_000;
    }
    (sec, nsec)
}

fn stat_follow(path: &Path) -> PathState<FileStamp> {
    match fs::metadata(path) {
        Ok(meta) => PathState::Present(FileStamp::from_meta(&meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => PathState::Missing,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => PathState::Denied,
        Err(_) => PathState::Other,
    }
}

fn lstat_file(path: &Path) -> PathState<FileStamp> {
    match fs::symlink_metadata(path) {
        Ok(meta) => PathState::Present(FileStamp::from_meta(&meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => PathState::Missing,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => PathState::Denied,
        Err(_) => PathState::Other,
    }
}

fn lstat_dir(path: &Path) -> PathState<DirId> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => PathState::Present(DirId::from_meta(&meta)),
        Ok(_) => PathState::Other,
        Err(e) if e.kind() == ErrorKind::NotFound => PathState::Missing,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => PathState::Denied,
        Err(_) => PathState::Other,
    }
}

fn watches_match(watches: &[Watch]) -> bool {
    watches.iter().all(Watch::matches)
}

fn all_settled(watches: &[Watch], cutoff: (i64, i64)) -> bool {
    watches.iter().all(|w| w.is_settled(cutoff))
}

// --- Layer 1: registered project folders ---

struct PlacesEntry {
    watches: Vec<Watch>,
    settled: bool,
    dirs: Arc<[PathBuf]>,
}

fn resolve_places(home: &Path) -> Arc<[PathBuf]> {
    let key_home = local::home().ok();
    let cache_key = (home.to_path_buf(), key_home.clone());
    let cached = {
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        let tick = cache.tick();
        cache.places.get_mut(&cache_key).map(|slot| {
            slot.used = tick;
            slot.value.clone()
        })
    };
    if let Some(entry) = cached
        && entry.settled
        && watches_match(&entry.watches)
    {
        return entry.dirs.clone();
    }
    let entry = Arc::new(load_places(home, key_home.as_deref()));
    let dirs = entry.dirs.clone();
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let tick = cache.tick();
    insert_bounded(&mut cache.places, MAX_PLACES, cache_key, entry, tick);
    dirs
}

fn load_places(home: &Path, key_home: Option<&Path>) -> PlacesEntry {
    let cutoff = settled_cutoff();
    let mut watches = Vec::new();
    let mut has_mark_key = false;
    if let Some(kh) = key_home {
        let mark_path = kh.join("mark.json");
        let mark_state = stat_follow(&mark_path);
        if matches!(mark_state, PathState::Present(_)) {
            has_mark_key = fs::read(&mark_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).ok())
                .and_then(|map| map.get("key")?.as_str().map(|_| ()))
                .is_some();
        }
        watches.push(Watch::Stat(mark_path, mark_state));
    }

    let places_dir = home.join("places");
    let places_state = stat_follow(&places_dir);
    let places_present = matches!(places_state, PathState::Present(s) if s.kind == 1);
    watches.push(Watch::Stat(places_dir.clone(), places_state));

    let mut dirs = Vec::new();
    if places_present {
        let mut place_paths: Vec<PathBuf> = fs::read_dir(&places_dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        place_paths.sort_unstable();
        let mut raw_dirs = Vec::new();
        for path in place_paths {
            let state = stat_follow(&path);
            watches.push(Watch::Stat(path.clone(), state));
            if let Ok(bytes) = fs::read(&path)
                && let Ok(dir) = serde_json::from_slice::<PathBuf>(&bytes)
            {
                raw_dirs.push(dir);
            }
        }
        let mut seen = HashSet::new();
        for dir in raw_dirs {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let own = dir.join(".knujia");
            let own_is_dir = match lstat_file(&own) {
                PathState::Present(stamp) if stamp.kind == 1 => {
                    watches.push(Watch::Dir(own.clone(), PathState::Present(stamp.dir_id())));
                    true
                }
                PathState::Present(stamp) => {
                    watches.push(Watch::Lstat(own.clone(), PathState::Present(stamp)));
                    false
                }
                PathState::Missing => {
                    watches.push(Watch::Dir(own.clone(), PathState::Missing));
                    false
                }
                PathState::Denied => {
                    watches.push(Watch::Dir(own.clone(), PathState::Denied));
                    false
                }
                PathState::Other => {
                    watches.push(Watch::Dir(own.clone(), PathState::Other));
                    false
                }
            };
            if own_is_dir {
                let cfg = own.join("config.json");
                watches.push(Watch::Lstat(cfg.clone(), lstat_file(&cfg)));
            }
            // Without a key in `mark.json`, `Config::read` falls back to checking `note("places", dir)`.
            if !has_mark_key
                && let Some(kh) = key_home
                && kh != home
            {
                let note = kh.join("places").join(&Hash::of(dir.as_os_str().as_encoded_bytes()).to_string()[..16]);
                watches.push(Watch::Stat(note.clone(), stat_follow(&note)));
            }
            if Config::read(&dir).ok().flatten().is_some() {
                dirs.push(dir);
            }
        }
    }
    let settled = watches_match(&watches) && all_settled(&watches, cutoff);
    PlacesEntry { watches, settled, dirs: Arc::from(dirs) }
}

// --- Layer 2: per-directory secrets ---

struct DirEntry {
    watches: Vec<Watch>,
    settled: bool,
    version: u64,
    entries: Vec<(String, Vec<u8>)>,
}

fn resolve_dir(dir: &Path, cached: Option<Arc<DirEntry>>, propagate_err: bool) -> Result<Option<Arc<DirEntry>>> {
    if let Some(entry) = cached
        && entry.settled
        && watches_match(&entry.watches)
    {
        return Ok(Some(entry));
    }
    let cutoff = settled_cutoff();
    let watches = probe_dir_watches(dir);
    let entries = match secrets(dir) {
        Ok(entries) => entries,
        Err(e) => {
            CACHE.lock().unwrap_or_else(PoisonError::into_inner).dirs.remove(dir);
            return if propagate_err { Err(e) } else { Ok(None) };
        }
    };
    let settled = watches_match(&watches) && all_settled(&watches, cutoff);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let tick = cache.tick();
    let version = match cache.dirs.get(dir) {
        Some(old) if old.value.entries == entries => old.value.version,
        _ => cache.alloc_version(),
    };
    let entry = Arc::new(DirEntry { watches, settled, version, entries });
    insert_bounded(&mut cache.dirs, MAX_DIRS, dir.to_path_buf(), entry.clone(), tick);
    Ok(Some(entry))
}

fn probe_dir_watches(root: &Path) -> Vec<Watch> {
    let mut watches = Vec::new();
    let knujia = root.join(".knujia");
    let desk = knujia.join("desk");
    for dir in [root, &knujia, &desk] {
        let state = lstat_dir(dir);
        let is_dir = matches!(state, PathState::Present(_));
        watches.push(Watch::Dir(dir.to_path_buf(), state));
        if !is_dir {
            return watches;
        }
    }
    let sealed_path = desk.join("sealed");
    let sealed_state = lstat_file(&sealed_path);
    match sealed_state {
        PathState::Missing | PathState::Denied => {
            watches.push(Watch::Lstat(sealed_path, sealed_state));
            return watches;
        }
        PathState::Present(stamp) if stamp.kind == 0 => {
            watches.push(Watch::Lstat(sealed_path.clone(), PathState::Present(stamp)));
        }
        _ => {
            watches.push(Watch::Lstat(sealed_path, PathState::Other));
            return watches;
        }
    }
    let paths = match read_sealed_paths(root) {
        Ok(Some(paths)) => paths,
        Ok(None) => return watches,
        Err(_) => {
            watches.push(Watch::Lstat(sealed_path, PathState::Other));
            return watches;
        }
    };
    let mut dir_reached: HashMap<PathBuf, bool> = HashMap::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    for path in paths {
        // Matches `knujia_folder::disk::Way::to` component-for-component without letting a leading `/` escape `root`.
        if path.split('/').any(|part| matches!(part, "." | "..")) {
            continue;
        }
        let (above, name) = path.rsplit_once('/').unwrap_or(("", &path));
        if name.is_empty() {
            continue;
        }
        let mut cur = root.to_path_buf();
        let mut reached = true;
        for part in above.split('/').filter(|part| !part.is_empty()) {
            cur.push(part);
            let is_dir = *dir_reached.entry(cur.clone()).or_insert_with(|| match lstat_file(&cur) {
                PathState::Present(stamp) if stamp.kind == 1 => {
                    watches.push(Watch::Dir(cur.clone(), PathState::Present(stamp.dir_id())));
                    true
                }
                PathState::Present(stamp) => {
                    watches.push(Watch::Lstat(cur.clone(), PathState::Present(stamp)));
                    false
                }
                PathState::Missing => {
                    watches.push(Watch::Dir(cur.clone(), PathState::Missing));
                    false
                }
                PathState::Denied => {
                    watches.push(Watch::Dir(cur.clone(), PathState::Denied));
                    false
                }
                PathState::Other => {
                    watches.push(Watch::Dir(cur.clone(), PathState::Other));
                    false
                }
            });
            if !is_dir {
                reached = false;
                break;
            }
        }
        if reached {
            cur.push(name);
            if seen_files.insert(cur.clone()) {
                watches.push(Watch::Lstat(cur.clone(), lstat_file(&cur)));
            }
        }
    }
    watches
}

fn read_sealed_paths(root: &Path) -> std::result::Result<Option<BTreeSet<String>>, Errno> {
    let own = match Own::open(root, Path::new(".knujia/desk")) {
        Err(Errno::NOENT | Errno::ACCESS | Errno::PERM) => return Ok(None),
        own => own?,
    };
    let mut text = String::new();
    match own.file("sealed", OFlags::RDONLY) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(file) => {
            if file.take(SEALED_MOST + 1).read_to_string(&mut text).is_err() || text.len() as u64 > SEALED_MOST {
                return Err(Errno::INVAL);
            }
        }
        Err(_) => return Err(Errno::INVAL),
    }
    let mut paths = BTreeSet::new();
    for line in text.lines() {
        let Some(path) = line.splitn(3, ' ').nth(2) else { return Err(Errno::INVAL) };
        paths.insert(path.to_string());
    }
    Ok(Some(paths))
}

// --- Layer 3: assembled `Arc<Leaks>` key ---

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AssembledKey {
    own: Vec<u64>,
    other: Vec<u64>,
    extra: Vec<(String, Hash)>,
}

/// `what` has a secret in it.
pub fn gives_away(what: &str, value: &Value) -> Error {
    let Value { path, name } = value;
    let Some(name) = name else {
        return err!("gives_away", "{what} has a part of {path} in it, and that never leaves this computer.").next(format!("Name the file instead of what is in it: {path}."));
    };
    err!("gives_away", "{what} has the value of {name} in it, and that never leaves this computer.")
        .next(format!("Write {name} instead. Code reads it from the environment, and {path} has it in every directory."))
        .next(format!("If everybody may read it, write \"# public: {name}=value\" into {path} as a line of its own, with the value itself for \"value\"."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Config;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::time::{Duration, Instant};

    /// Deterministic high-entropy secret without `+`/`/` so it stays one whole token.
    fn secret_value(mut state: u64) -> String {
        let mut letter = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHijklmnopqrSTUVWXyz0123456789abcdefghIJKLMNOPQRstuvwxYZ90"[(state >> 58) as usize] as char
        };
        let mut out = String::from("sk");
        for _ in 0..38 {
            out.push(letter());
        }
        out
    }

    fn write_sealed(dir: &Path, paths: &[&str]) {
        let desk = dir.join(".knujia/desk");
        fs::create_dir_all(&desk).unwrap();
        let content: String = paths.iter().map(|path| format!("- - {path}\n")).collect();
        fs::write(desk.join("sealed"), content).unwrap();
    }

    fn register_project(home: &Path, id: &str, dir: &Path) {
        Config { hub: "http://127.0.0.1:7420".into(), project: id.into(), agent: None, token: None }.write(dir).unwrap();
        let places = home.join("places");
        fs::create_dir_all(&places).unwrap();
        fs::write(places.join(id), serde_json::to_vec(dir).unwrap()).unwrap();
    }

    fn make_env(seed_base: u64, count: usize) -> (String, Vec<String>) {
        let mut text = String::new();
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            let val = secret_value(seed_base + i as u64 + 1);
            text.push_str(&format!("SECRET_{i}={val}\n"));
            values.push(val);
        }
        (text, values)
    }

    fn found_in(leaks: &Leaks, secret: &str) -> Option<(String, Option<String>)> {
        leaks.find(secret.as_bytes()).next().map(|(v, ..)| (v.path.clone(), v.name.clone()))
    }

    #[test]
    fn editing_a_secret_in_own_or_other_project_is_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let agent = own_proj.join(".knujia/agents/ann");
        fs::create_dir_all(&agent).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let (s1, s2, s3, s4) = (secret_value(10), secret_value(20), secret_value(30), secret_value(40));
        assert_eq!(s1.len(), s2.len());
        assert_eq!(s3.len(), s4.len());

        write_sealed(&agent, &[".env"]);
        fs::write(agent.join(".env"), format!("OWN_KEY={s1}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTHER_KEY={s3}\n")).unwrap();

        let first = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&first, &s1), Some((".env".into(), Some("OWN_KEY".into()))));
        assert_eq!(found_in(&first, &s3), Some((other_proj.join(".env").display().to_string(), Some("OTHER_KEY".into()))));
        assert_eq!(found_in(&first, &s2), None);

        // Same-length in-place overwrite in own dir (zero stale window, even within same tick).
        fs::write(agent.join(".env"), format!("OWN_KEY={s2}\n")).unwrap();
        let second = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&second, &s2), Some((".env".into(), Some("OWN_KEY".into()))));
        assert_eq!(found_in(&second, &s1), None);

        // Same-length in-place overwrite in another project (zero stale window).
        fs::write(other_proj.join(".env"), format!("OTHER_KEY={s4}\n")).unwrap();
        let third = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&third, &s4), Some((other_proj.join(".env").display().to_string(), Some("OTHER_KEY".into()))));
        assert_eq!(found_in(&third, &s3), None);
    }

    #[test]
    fn adding_secret_to_sealed_and_adding_or_removing_projects_is_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let extra_proj = root.path().join("extra");
        fs::create_dir_all(&own_proj).unwrap();
        fs::create_dir_all(&extra_proj).unwrap();
        register_project(&home, "own", &own_proj);

        let (s1, s2, s3) = (secret_value(100), secret_value(200), secret_value(300));
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("A={s1}\n")).unwrap();
        fs::write(own_proj.join(".env.local"), format!("B={s2}\n")).unwrap();

        let l1 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l1, &s1).is_some());
        assert!(found_in(&l1, &s2).is_none());

        // Adding a new secret file to `.knujia/desk/sealed` is detected immediately.
        write_sealed(&own_proj, &[".env", ".env.local"]);
        let l2 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l2, &s2), Some((".env.local".into(), Some("B".into()))));

        // Adding a project in `places/` is detected immediately.
        write_sealed(&extra_proj, &[".env"]);
        fs::write(extra_proj.join(".env"), format!("C={s3}\n")).unwrap();
        register_project(&home, "extra", &extra_proj);
        let l3 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l3, &s3), Some((extra_proj.join(".env").display().to_string(), Some("C".into()))));

        // Removing the project from `places/` is detected immediately.
        fs::remove_file(home.join("places/extra")).unwrap();
        let l4 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l4, &s3).is_none());
    }

    #[test]
    fn atomic_replacement_deletion_and_recreation_of_secret_file_are_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(&proj).unwrap();
        register_project(&home, "proj", &proj);

        let (s1, s2, s3) = (secret_value(400), secret_value(500), secret_value(600));
        assert_eq!(s1.len(), s2.len());
        write_sealed(&proj, &[".env", "missing.env"]);
        fs::write(proj.join(".env"), format!("K={s1}\n")).unwrap();
        let ino1 = fs::symlink_metadata(proj.join(".env")).unwrap().ino();

        let l1 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l1, &s1).is_some());
        assert!(found_in(&l1, &s3).is_none());

        // Atomic replacement (same byte length, new inode via rename).
        let tmp = proj.join(".env.tmp");
        fs::write(&tmp, format!("K={s2}\n")).unwrap();
        fs::rename(&tmp, proj.join(".env")).unwrap();
        let ino2 = fs::symlink_metadata(proj.join(".env")).unwrap().ino();
        assert_ne!(ino1, ino2);
        let l2 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l2, &s2).is_some());
        assert!(found_in(&l2, &s1).is_none());

        // Deletion of `.env`.
        fs::remove_file(proj.join(".env")).unwrap();
        let l3 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l3, &s2).is_none());

        // Previously missing file listed in `sealed` now created on disk without touching `sealed`.
        fs::write(proj.join("missing.env"), format!("M={s3}\n")).unwrap();
        let l4 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l4, &s3), Some(("missing.env".into(), Some("M".into()))));
    }

    #[test]
    fn errors_in_own_dir_propagate_while_broken_other_project_is_skipped() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        fs::create_dir_all(&own_proj).unwrap();
        fs::create_dir_all(&other_proj).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let (s_own, s_other) = (secret_value(700), secret_value(800));
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("OWN={s_own}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTH={s_other}\n")).unwrap();

        // Warm both projects.
        let ok = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&ok, &s_own).is_some());
        assert!(found_in(&ok, &s_other).is_some());

        // Corrupt other project's `sealed`: skipped cleanly without failing `own`.
        fs::write(other_proj.join(".knujia/desk/sealed"), "not a valid sealed line\n").unwrap();
        let skipped = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&skipped, &s_own).is_some());
        assert!(found_in(&skipped, &s_other).is_none());

        // Unreadable other project's `sealed`: also skipped cleanly.
        write_sealed(&other_proj, &[".env"]);
        fs::set_permissions(other_proj.join(".knujia/desk/sealed"), fs::Permissions::from_mode(0o000)).unwrap();
        let unread = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&unread, &s_own).is_some());
        assert!(found_in(&unread, &s_other).is_none());
        fs::set_permissions(other_proj.join(".knujia/desk/sealed"), fs::Permissions::from_mode(0o600)).unwrap();

        // Repairing other project brings its secret back immediately.
        let repaired = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&repaired, &s_other).is_some());

        // Corrupting `own` project's `sealed` MUST return Err.
        fs::write(own_proj.join(".knujia/desk/sealed"), "broken\n").unwrap();
        assert!(leaks_with_home(Some(&own_proj), Some(&home)).err().unwrap().is("damaged"));

        // Replacing `own`'s `.knujia/desk` with a symlink MUST return Err.
        let real_desk = root.path().join("elsewhere");
        fs::create_dir_all(&real_desk).unwrap();
        fs::remove_dir_all(own_proj.join(".knujia/desk")).unwrap();
        symlink(&real_desk, own_proj.join(".knujia/desk")).unwrap();
        assert!(leaks_with_home(Some(&own_proj), Some(&home)).is_err());
    }

    #[test]
    fn own_dirs_take_priority_over_other_projects_for_matching_secrets() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let agent = own_proj.join(".knujia/agents/ann");
        fs::create_dir_all(&agent).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let shared = secret_value(900);
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("MY_KEY={shared}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("THEIR_KEY={shared}\n")).unwrap();

        // Own project's relative path + name must win over other project's full path + name.
        for _ in 0..3 {
            let leaks = leaks_with_home(Some(&agent), Some(&home)).unwrap();
            assert_eq!(found_in(&leaks, &shared), Some((".env".into(), Some("MY_KEY".into()))));
        }
    }

    #[test]
    fn nested_secret_paths_and_symlinked_intermediate_dirs_are_validated() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(proj.join("sub/a")).unwrap();
        register_project(&home, "proj", &proj);

        let s1 = secret_value(1000);
        write_sealed(&proj, &["sub/a/.env"]);
        fs::write(proj.join("sub/a/.env"), format!("NESTED={s1}\n")).unwrap();

        let l1 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l1, &s1), Some(("sub/a/.env".into(), Some("NESTED".into()))));

        // Swapping intermediate dir `sub` for a symlink makes `Way::to` ignore it immediately.
        let outside = root.path().join("outside");
        fs::create_dir_all(outside.join("a")).unwrap();
        fs::write(outside.join("a/.env"), format!("NESTED={s1}\n")).unwrap();
        fs::remove_dir_all(proj.join("sub")).unwrap();
        symlink(&outside, proj.join("sub")).unwrap();

        let l2 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l2, &s1).is_none());
    }

    #[test]
    fn steady_state_calls_reuse_same_arc_even_across_unrelated_file_churn() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let agent = own_proj.join(".knujia/agents/ann");
        fs::create_dir_all(&agent).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let (s1, s2, s3) = (secret_value(1100), secret_value(1200), secret_value(1300));
        write_sealed(&agent, &[".env"]);
        fs::write(agent.join(".env"), format!("OWN={s1}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTH={s2}\n")).unwrap();

        std::thread::sleep(Duration::from_millis(40));

        let l1 = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        let l2 = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert!(Arc::ptr_eq(&l1, &l2));

        // Unrelated file writes in project root, agent root, other project, and `.knujia/desk`
        // (such as `lock`, `index`, `slips`, `on`) must not bust the cache.
        fs::write(agent.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(own_proj.join("README.md"), "hello\n").unwrap();
        fs::write(other_proj.join("scratch.txt"), "data\n").unwrap();
        fs::write(agent.join(".knujia/desk/unrelated_slip"), "slip\n").unwrap();
        fs::write(other_proj.join(".knujia/desk/unrelated_slip"), "slip\n").unwrap();

        let l3 = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert!(Arc::ptr_eq(&l1, &l3));

        // Editing a secret in another project immediately produces a new `Arc<Leaks>`.
        fs::write(other_proj.join(".env"), format!("OTH={s3}\n")).unwrap();
        let l4 = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert!(!Arc::ptr_eq(&l1, &l4));
        assert!(found_in(&l4, &s3).is_some());
        assert!(found_in(&l4, &s2).is_none());
    }

    #[test]
    fn config_tampering_place_edit_and_symlinked_knujia_are_handled_cleanly() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let third_proj = root.path().join("third");
        let symlink_proj = root.path().join("symlinked");
        for d in [&own_proj, &other_proj, &third_proj, &symlink_proj] {
            fs::create_dir_all(d).unwrap();
        }
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);
        Config { hub: "http://127.0.0.1:7420".into(), project: "third".into(), agent: None, token: None }.write(&third_proj).unwrap();

        // A project whose `.knujia` is a symlink is ignored by `Config::read`, and must not prevent settling.
        symlink(other_proj.join(".knujia"), symlink_proj.join(".knujia")).unwrap();
        fs::write(home.join("places/symlinked"), serde_json::to_vec(&symlink_proj).unwrap()).unwrap();

        let (s_other, s_third, s_sym) = (secret_value(1400), secret_value(1500), secret_value(1600));
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTH={s_other}\n")).unwrap();
        write_sealed(&third_proj, &[".env"]);
        fs::write(third_proj.join(".env"), format!("THD={s_third}\n")).unwrap();

        std::thread::sleep(Duration::from_millis(40));
        let l1 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        let l2 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(Arc::ptr_eq(&l1, &l2));
        assert!(found_in(&l1, &s_other).is_some());
        assert!(found_in(&l1, &s_third).is_none());

        // Tampering with `other_proj/.knujia/config.json` invalidates its mark -> immediately excluded.
        let cfg_path = other_proj.join(".knujia/config.json");
        let good_cfg = fs::read_to_string(&cfg_path).unwrap();
        fs::write(&cfg_path, good_cfg.replace("\"other\"", "\"tampered\"")).unwrap();
        let l3 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l3, &s_other).is_none());

        // Restoring valid config brings it back immediately.
        fs::write(&cfg_path, good_cfg).unwrap();
        let l4 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l4, &s_other).is_some());

        // Overwriting `home/places/other` in-place to point at `third_proj` is detected immediately.
        fs::write(home.join("places/other"), serde_json::to_vec(&third_proj).unwrap()).unwrap();
        let l5 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l5, &s_third).is_some());
        assert!(found_in(&l5, &s_other).is_none());

        // Replacing `symlink_proj/.knujia` symlink with a real valid project is detected immediately.
        fs::remove_file(symlink_proj.join(".knujia")).unwrap();
        Config { hub: "http://127.0.0.1:7420".into(), project: "symlinked".into(), agent: None, token: None }.write(&symlink_proj).unwrap();
        write_sealed(&symlink_proj, &[".env"]);
        fs::write(symlink_proj.join(".env"), format!("SYM={s_sym}\n")).unwrap();
        let l6 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l6, &s_sym).is_some());
    }

    #[test]
    fn leaks_with_extra_caches_deleted_secrets_and_preserves_priority() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(&proj).unwrap();
        register_project(&home, "proj", &proj);

        let (s_own, s_gone, s_gone2) = (secret_value(1700), secret_value(1800), secret_value(1900));
        write_sealed(&proj, &[".env"]);
        fs::write(proj.join(".env"), format!("OWN={s_own}\n")).unwrap();
        std::thread::sleep(Duration::from_millis(40));

        let extra1 = vec![
            ("deleted.env".into(), Arc::from(format!("GONE={s_gone}\nDUP={s_own}\n").into_bytes())),
        ];
        let l1 = leaks_for(Some(&proj), Some(&home), &extra1).unwrap();
        let l2 = leaks_for(Some(&proj), Some(&home), &extra1).unwrap();
        assert!(Arc::ptr_eq(&l1, &l2));
        assert_eq!(found_in(&l1, &s_own), Some((".env".into(), Some("OWN".into()))));
        assert_eq!(found_in(&l1, &s_gone), Some(("deleted.env".into(), Some("GONE".into()))));

        let extra2 = vec![
            ("deleted.env".into(), Arc::from(format!("GONE2={s_gone2}\n").into_bytes())),
        ];
        let l3 = leaks_for(Some(&proj), Some(&home), &extra2).unwrap();
        assert!(!Arc::ptr_eq(&l1, &l3));
        assert!(found_in(&l3, &s_gone2).is_some());
        assert!(found_in(&l3, &s_gone).is_none());

        let l4 = leaks_for(Some(&proj), Some(&home), &[]).unwrap();
        assert!(found_in(&l4, &s_own).is_some());
        assert!(found_in(&l4, &s_gone2).is_none());
    }

    #[test]
    fn assembled_cache_stays_bounded_under_many_distinct_dirs() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        for i in 0..(MAX_ASSEMBLED + 20) {
            let dir = root.path().join(format!("d-{i}"));
            fs::create_dir_all(&dir).unwrap();
            let secret = secret_value(20_000 + i as u64);
            write_sealed(&dir, &[".env"]);
            fs::write(dir.join(".env"), format!("K={secret}\n")).unwrap();
            let leaks = leaks_with_home(Some(&dir), None).unwrap();
            assert!(found_in(&leaks, &secret).is_some());
        }
        let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(cache.assembled.len() <= MAX_ASSEMBLED, "assembled cache exceeded limit: {}", cache.assembled.len());
        assert!(cache.dirs.len() <= MAX_DIRS, "dirs cache exceeded limit: {}", cache.dirs.len());
        assert!(cache.places.len() <= MAX_PLACES, "places cache exceeded limit: {}", cache.places.len());
    }

    #[test]
    fn concurrent_reads_and_writes_never_see_stale_secret_after_write_completes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(&proj).unwrap();
        register_project(&home, "proj", &proj);

        let initial = secret_value(30_000);
        write_sealed(&proj, &[".env"]);
        fs::write(proj.join(".env"), format!("K={initial}\n")).unwrap();

        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let (proj, home, done) = (&proj, &home, &done);
                scope.spawn(move || {
                    while !done.load(Ordering::Relaxed) {
                        let _ = leaks_with_home(Some(proj), Some(home)).unwrap();
                    }
                });
            }
            let mut prev = initial;
            for step in 1..=25u64 {
                let next = secret_value(30_000 + step);
                if step % 2 == 0 {
                    let tmp = proj.join(".env.tmp");
                    fs::write(&tmp, format!("K={next}\n")).unwrap();
                    fs::rename(&tmp, proj.join(".env")).unwrap();
                } else {
                    fs::write(proj.join(".env"), format!("K={next}\n")).unwrap();
                }
                let seen = leaks_with_home(Some(&proj), Some(&home)).unwrap();
                assert!(found_in(&seen, &next).is_some(), "missed new secret at step {step}");
                assert!(found_in(&seen, &prev).is_none(), "saw stale secret at step {step}");
                prev = next;
            }
            done.store(true, Ordering::Relaxed);
        });
    }

    #[test]
    #[ignore]
    fn bench_guard_leaks_20_projects() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let mut projects = Vec::with_capacity(20);
        let mut sample_secrets = Vec::new();
        for i in 0..20usize {
            let dir = root.path().join(format!("project-{i:02}"));
            fs::create_dir_all(&dir).unwrap();
            register_project(&home, &format!("project-{i:02}"), &dir);
            write_sealed(&dir, &[".env"]);
            let (env, values) = make_env(10_000 + i as u64 * 100, 20);
            fs::write(dir.join(".env"), env).unwrap();
            sample_secrets.push(values[0].clone());
            projects.push(dir);
        }
        let agent_dir = projects[0].join(".knujia/agents/ann");
        fs::create_dir_all(&agent_dir).unwrap();
        write_sealed(&agent_dir, &[".env"]);
        let (agent_env, agent_values) = make_env(50_000, 20);
        fs::write(agent_dir.join(".env"), agent_env).unwrap();

        // Let filesystem timestamps settle past coarse tick window (steady-state production condition).
        std::thread::sleep(Duration::from_millis(40));

        // Sanity check that all projects' secrets and agent secrets are indexed.
        let check = leaks_with_home(Some(&agent_dir), Some(&home)).unwrap();
        assert!(found_in(&check, &agent_values[0]).is_some());
        for s in &sample_secrets {
            assert!(found_in(&check, s).is_some());
        }

        let iterations = 200u32;
        let start = Instant::now();
        let mut hits = 0usize;
        for _ in 0..iterations {
            let leaks = leaks_with_home(Some(&agent_dir), Some(&home)).unwrap();
            if leaks.find(sample_secrets[19].as_bytes()).next().is_some() {
                hits += 1;
            }
        }
        let elapsed = start.elapsed();
        assert_eq!(hits, iterations as usize);
        let per_call_us = elapsed.as_secs_f64() * 1e6 / iterations as f64;
        eprintln!(
            "bench_guard_leaks_20_projects: {iterations} calls in {:.2} ms ({:.1} us/call, {:.3} ms/call)",
            elapsed.as_secs_f64() * 1e3,
            per_call_us,
            per_call_us / 1e3,
        );
    }
}
