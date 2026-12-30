//! Looking at a directory: many threads, and only what may have changed is read.

use crate::disk::{self, Stat, Way, What};
use crate::ignore::Ignore;
use crate::index::{Dir, Entry, Now};
use crate::watch::{Dirty, EVERYTHING};
use knujia_core::objects::{Kind, MAX_FILE};
use knujia_core::paths::{fold_name, is_reserved_name, path_problem};
use knujia_core::{Hash, Result, fail};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;

/// A file changed this recently may change once more and look the same. Clocks of file systems
/// don't tick more often than every ten milliseconds everywhere.
const TICK: i64 = 20_000_000;
/// Contents that are kept until they are sent. What is beyond is read again.
const KEEP: u64 = 64 << 20;

pub type Contents = HashMap<Hash, Arc<[u8]>>;

/// What is different from what the index says.
#[derive(Default)]
pub struct Found {
    pub change: Dir,
    pub left_out: Vec<(String, String)>,
    pub contents: Contents,
}

struct Look {
    /// Files changed after this are read again the next time.
    settled: i64,
    kept: AtomicU64,
    contents: Mutex<Contents>,
    left_out: Mutex<Vec<(String, String)>>,
}

/// What became of one name in a directory.
enum Seen {
    Same,
    Changed(Entry),
    /// It was there a moment ago.
    Vanished,
}

/// Looks only where `dirty` says, and what isn't looked at counts as unchanged.
pub fn look(root: &OwnedFd, known: &Dir, dirty: &Dirty) -> Result<Found> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64);
    let look = Look { settled: now - TICK, kept: AtomicU64::new(0), contents: Mutex::default(), left_out: Mutex::default() };
    let change = match look.dir(root.as_fd(), "", known, &Ignore::defaults(), false, dirty) {
        Ok(change) => change,
        Err(e) => fail!("unreadable", "The directory can't be read: {e}."),
    };
    let mut left_out = look.left_out.into_inner().unwrap_or_default();
    left_out.sort();
    left_out.dedup();
    Ok(Found { change, left_out, contents: look.contents.into_inner().unwrap_or_default() })
}

/// Whether a scan would pass over a new file.
pub fn is_ignored(root: BorrowedFd, path: &str) -> bool {
    let mut way = Way::new(root);
    let mut ignore = Ignore::defaults();
    let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
    let mut start = 0;
    for end in ends {
        if let Ok(Some((dir, _))) = way.to(&path[..end])
            && let Ok(Some((_, rules))) = disk::read(dir, ".gitignore")
        {
            ignore = ignore.with(&path[..start], &rules);
        }
        if ignore.ignores(&path[..end], end < path.len()) {
            return true;
        }
        start = end + 1;
    }
    false
}

impl Look {
    /// `path` is "" or ends with a slash. In an `ignored` directory only known files count.
    fn dir(&self, dir: BorrowedFd, path: &str, known: &Dir, ignore: &Arc<Ignore>, ignored: bool, dirty: &Dirty) -> Result<Dir, Errno> {
        // Something may vanish between looking and reading: a program that replaces a file, or a
        // build. That doesn't mean it was deleted, so look again.
        let mut dirty = Cow::Borrowed(dirty);
        for _ in 0..50 {
            if let Some(change) = self.dir_once(dir, path, known, ignore, ignored, &dirty)? {
                return Ok(change);
            }
            dirty.to_mut().here = true;
        }
        self.leave_out(path.trim_end_matches('/'), "changes all the time");
        Ok(Dir::default())
    }

    fn dir_once(&self, dir: BorrowedFd, path: &str, known: &Dir, ignore: &Arc<Ignore>, ignored: bool, dirty: &Dirty) -> Result<Option<Dir>, Errno> {
        // A name that isn't known may be a new directory, one that is ignored, or a known one that
        // the system spells differently.
        let strange: HashSet<Cow<str>> = dirty.below.keys().filter(|name| !known.dirs.contains_key(*name)).map(|name| fold_name(name)).collect();
        let here = dirty.here || dirty.all || !strange.is_empty();
        let list = if here { disk::list(dir)? } else { vec![] };
        let mut ignore = Cow::Borrowed(ignore);
        if !ignored && (!here || list.iter().any(|(name, what, _)| name == b".gitignore" && matches!(what, What::File(kind) if *kind != Kind::Link))) {
            match disk::read(dir, ".gitignore") {
                Ok(None) if !here => {}
                Ok(Some((_, rules))) => ignore = Cow::Owned(ignore.with(path, &rules)),
                Ok(None) => return Ok(None),
                // It will be left out with the reason. Without its rules too much would be kept.
                Err(_) => return Err(Errno::ACCESS),
            }
        }
        let mut files = vec![];
        let mut dirs = vec![];
        let (mut files_there, mut dirs_there) = (0, 0);
        for (name, what, stat) in &list {
            let Ok(name) = std::str::from_utf8(name) else {
                if !ignored {
                    self.leave_out(&format!("{path}{}", String::from_utf8_lossy(name)), "has a name that isn't UTF-8");
                }
                continue;
            };
            match what {
                What::File(kind) => {
                    let name = known_name(name, &known.files);
                    let entry = known.files.get(&*name);
                    files_there += entry.is_some_and(|e| e.now.is_some()) as usize;
                    // Nearly always this is all there is to do.
                    if entry.is_some_and(|e| e.now.is_some_and(|now| now.file.kind == *kind && now.stat == Some(*stat))) {
                        continue;
                    }
                    if entry.is_some() || !ignored && !is_reserved_name(&name) && !ignore.ignores(&format!("{path}{name}"), false) {
                        files.push((name, *kind, *stat, entry.copied().unwrap_or_default()));
                    }
                }
                What::Dir => {
                    let name = known_name(name, &known.dirs);
                    let entry = known.dirs.get(&*name);
                    dirs_there += entry.is_some() as usize;
                    if is_reserved_name(&name) {
                        continue;
                    }
                    let ignored = ignored || ignore.ignores(&format!("{path}{name}"), true);
                    let inside = match entry {
                        Some(_) if !dirty.all => dirty.below.get(&*name).or_else(|| (!strange.is_empty() && strange.contains(&fold_name(&name))).then_some(&EVERYTHING)),
                        _ => Some(&EVERYTHING),
                    };
                    if entry.is_some() || !ignored {
                        dirs.push((name, entry, ignored, inside));
                    }
                }
                What::Other => {}
            }
        }
        if !here {
            let ignored = |name: &str| ignored || ignore.ignores(&format!("{path}{name}"), true);
            dirs.extend(dirty.below.iter().map(|(name, inside)| (Cow::Borrowed(&**name), known.dirs.get(name), ignored(name), Some(inside))));
        }

        let mut change = Dir::default();
        // Files that are known and not in the list are deleted.
        if here && (files_there < known.files.len() || dirs_there < known.dirs.len()) {
            let there: HashSet<Cow<str>> = list.iter().filter(|(_, what, _)| matches!(what, What::File(_)))
                .filter_map(|(name, ..)| std::str::from_utf8(name).ok()).map(|name| known_name(name, &known.files)).collect();
            for (name, entry) in &known.files {
                if entry.now.is_some() && !there.contains(&**name) {
                    change.files.insert(name.clone(), Entry { now: None, ..*entry });
                }
            }
            let there: HashSet<&str> = dirs.iter().map(|(name, ..)| &**name).collect();
            for (name, below) in &known.dirs {
                if !there.contains(&**name) {
                    change.dirs.insert(name.clone(), below.gone());
                }
            }
        }

        let seen: Vec<(Cow<str>, Seen)> = files.into_par_iter().map(|(name, kind, stat, entry)| {
            let seen = self.file(dir, path, &name, kind, stat, entry);
            (name, seen)
        }).collect();
        for (name, seen) in seen {
            match seen {
                Seen::Same => {}
                Seen::Changed(entry) => _ = change.files.insert(name.into(), entry),
                Seen::Vanished => return Ok(None),
            }
        }

        let nothing = Dir::default();
        let below: Vec<(Cow<str>, Result<Option<Dir>, Errno>)> = dirs.into_par_iter().filter_map(|(name, entry, ignored, inside)| Some((name, entry, ignored, inside?))).map(|(name, entry, ignored, inside)| {
            let path = format!("{path}{name}/");
            let known = entry.unwrap_or(&nothing);
            if let Some(problem) = path_problem(&path[..path.len() - 1]) {
                self.leave_out(&path[..path.len() - 1], &problem);
                return (name, Ok(Some(nothing.clone())));
            }
            let change = match disk::open_dir(dir, &name) {
                Ok(Some(dir)) => self.dir(dir.as_fd(), &path, known, &ignore, ignored, inside).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            };
            // What can't be read counts as unchanged. It is certainly not deleted.
            let change = change.or_else(|e| match e {
                Errno::MFILE | Errno::NFILE | Errno::NOMEM => Err(e),
                e => {
                    self.leave_out(&path[..path.len() - 1], &format!("can't be read: {e}"));
                    Ok(Some(Dir::default()))
                }
            });
            (name, change)
        }).collect();
        for (name, below) in below {
            match below? {
                None => return Ok(None),
                Some(below) if below.is_empty() => {}
                Some(below) => _ = change.dirs.insert(name.into(), below),
            }
        }
        change.dirs.retain(|_, below| !below.is_empty());
        Ok(Some(change))
    }

    fn file(&self, dir: BorrowedFd, above: &str, name: &str, kind: Kind, stat: Stat, entry: Entry) -> Seen {
        let path = format!("{above}{name}");
        if entry.base.is_none()
            && let Some(problem) = path_problem(&path)
        {
            self.leave_out(&path, &problem);
            return Seen::Same;
        }
        let (file, data) = match disk::read(dir, name) {
            Ok(Some(found)) => found,
            Ok(None) => return Seen::Vanished,
            Err(e) => {
                self.leave_out(&path, &match e {
                    Errno::FBIG => format!("is larger than {} MB", MAX_FILE >> 20),
                    e => format!("can't be read: {e}"),
                });
                // As it is in the snapshot, and to be looked at again.
                let unchanged = Entry { now: entry.base.map(|file| Now { file, stat: None }), ..entry };
                return if unchanged == entry { Seen::Same } else { Seen::Changed(unchanged) };
            }
        };
        // Where a link leads is read so quickly that there is no need to remember how it looks.
        let settled = kind != Kind::Link && file.kind == kind && stat.mtime < self.settled && stat.ctime < self.settled;
        let now = Now { file, stat: settled.then_some(stat) };
        if entry.base != Some(file) && self.kept.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64 <= KEEP {
            self.contents.lock().expect("nobody panics while holding this").insert(file.hash, data.into());
        }
        if entry.now == Some(now) { Seen::Same } else { Seen::Changed(Entry { now: Some(now), ..entry }) }
    }

    fn leave_out(&self, path: &str, why: &str) {
        self.left_out.lock().expect("nobody panics while holding this").push((path.into(), why.into()));
    }
}

/// "ä" can be one character or two. For macOS that is the same name, so a program that writes it
/// the other way hasn't renamed the file. New names get the usual form.
fn known_name<'a, T>(name: &'a str, known: &std::collections::BTreeMap<Box<str>, T>) -> Cow<'a, str> {
    if name.is_ascii() || !cfg!(target_os = "macos") || known.contains_key(name) {
        return name.into();
    }
    let usual: String = name.nfc().collect();
    let parts: String = name.nfd().collect();
    if known.contains_key(&*parts) && !known.contains_key(&*usual) { parts.into() } else { usual.into() }
}
