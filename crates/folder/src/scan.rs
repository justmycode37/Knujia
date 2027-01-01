//! Looking at a directory: many threads, and only what may have changed is read.

use crate::disk::{self, Stat, Way, What};
use crate::ignore::{Ignore, MOST_RULES};
use crate::index::{Dir, Entry, Now};
use crate::private;
use crate::watch::{Dirty, EVERYTHING};
use knujia_core::objects::{Kind, MAX_FILE};
use knujia_core::paths::{fold_name, is_env, is_mine, is_private_key, is_reserved_name, is_secret, path_problem, runs_by_itself};
use knujia_core::{Hash, Result, fail};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use unicode_normalization::UnicodeNormalization;

/// Contents that are kept until they are sent. What is beyond is read again.
const KEEP: u64 = 64 << 20;

const SECRET: &str = "looks like a secret, so it stays on this computer";

pub type Contents = HashMap<Hash, Arc<[u8]>>;

/// What is different from what the index says.
#[derive(Default)]
pub struct Found {
    pub change: Dir,
    pub left_out: Vec<(String, String)>,
    pub contents: Contents,
    /// Links that are ignored, and ignored directories that programs know. Nobody hears of them, but programs go
    /// through them.
    pub links: BTreeSet<String>,
    /// Private keys that aren't what the snapshot has, because by their names nobody would take them for secrets. And
    /// what is only for this person.
    pub secrets: Vec<String>,
}

struct Look<'a> {
    /// Files changed after this are read again the next time.
    settled: i64,
    kept: AtomicU64,
    contents: Mutex<Contents>,
    left_out: Mutex<Vec<(String, String)>>,
    links: Mutex<BTreeSet<String>>,
    /// What stays here, though no `.gitignore` says so any more.
    private: &'a HashMap<String, String>,
    /// Whether secrets are sealed before they leave the directory. Otherwise they stay here.
    seals: bool,
    secrets: Mutex<Vec<String>>,
}

/// What became of one name in a directory.
enum Seen {
    Same,
    Changed(Entry),
    /// It was there a moment ago.
    Vanished,
}

/// Looks only where `dirty` says, and what isn't looked at counts as unchanged. Every directory on
/// the way there is listed, because only the list has the true names.
pub fn look(root: impl AsFd, known: &Dir, dirty: &Dirty, private: &HashMap<String, String>, seals: bool) -> Result<Found> {
    let look = Look { settled: disk::settled(), kept: AtomicU64::new(0), contents: Mutex::default(), left_out: Mutex::default(), links: Mutex::default(), private, seals, secrets: Mutex::default() };
    let change = match look.dir(root.as_fd(), "", known, &Ignore::defaults(), false, dirty) {
        Ok(change) => change,
        Err(e) => fail!("unreadable", "The directory can't be read: {e}."),
    };
    let mut left_out = look.left_out.into_inner().unwrap_or_default();
    left_out.sort();
    left_out.dedup();
    Ok(Found { change, left_out, contents: look.contents.into_inner().unwrap_or_default(), links: look.links.into_inner().unwrap_or_default(), secrets: look.secrets.into_inner().unwrap_or_default() })
}

/// Whether a program says of this directory that it can make everything in it again, as cargo, pytest,
/// ruff and many others do: https://bford.info/cachedir
fn is_cache(dir: BorrowedFd) -> bool {
    disk::read(dir, "CACHEDIR.TAG").is_ok_and(|tag| tag.is_some_and(|(_, text)| text.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55")))
}

/// Whether a scan would pass over a new file.
pub fn is_ignored(root: BorrowedFd, path: &str, private: &HashMap<String, String>, seals: bool) -> bool {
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
        if start > 0 && way.to(&path[..end]).is_ok_and(|to| to.is_some_and(|(dir, _)| is_cache(dir))) {
            return true;
        }
        let is_file = end == path.len();
        if private::is_listed(private, &path[..end]) || !(seals && is_file && is_env(path)) && ignore.ignores(&path[..end], !is_file) {
            return true;
        }
        if !(seals && is_file && !is_mine(path))
            && let Ok(Some((dir, name))) = way.to(&path[..end])
            && private::is_secret(dir, name)
        {
            return true;
        }
        start = end + 1;
    }
    false
}

impl Look<'_> {
    /// `path` is "" or ends with a slash. In an `ignored` directory only known files count.
    fn dir(&self, dir: BorrowedFd, path: &str, known: &Dir, ignore: &Arc<Ignore>, ignored: bool, dirty: &Dirty) -> Result<Dir, Errno> {
        // Something may vanish between looking and reading: a program that replaces a file, or a
        // build. That doesn't mean it was deleted, so look again.
        for _ in 0..50 {
            if let Some(change) = self.dir_once(dir, path, known, ignore, ignored, dirty)? {
                return Ok(change);
            }
        }
        self.leave_out(path.trim_end_matches('/'), "changes all the time");
        Ok(Dir::default())
    }

    fn dir_once(&self, dir: BorrowedFd, path: &str, known: &Dir, ignore: &Arc<Ignore>, ignored: bool, dirty: &Dirty) -> Result<Option<Dir>, Errno> {
        let inside = |name: &str| if dirty.all { Some(&EVERYTHING) } else { dirty.below.get(&*fold_name(name)) };
        let list = disk::list(dir)?;
        let ignored = ignored || !path.is_empty() && list.iter().any(|(name, ..)| name == b"CACHEDIR.TAG") && is_cache(dir);
        let mut ignore = Cow::Borrowed(ignore);
        if !ignored && list.iter().any(|(name, what, _)| name == b".gitignore" && matches!(what, What::File(kind) if *kind != Kind::Link)) {
            match disk::read(dir, ".gitignore") {
                Ok(Some((_, rules))) => {
                    ignore = Cow::Owned(ignore.with(path, &rules));
                    if ignore.is_cut {
                        self.leave_out(&format!("{path}.gitignore"), &format!("has too many rules: only the first {MOST_RULES} count, together with those of the directories above, and the others hide nothing"));
                    }
                }
                Ok(None) => return Ok(None),
                // It will be left out with the reason. Without its rules too much would be kept.
                Err(_) => return Err(Errno::ACCESS),
            }
        }
        let ignores = |name: &str, kind: Option<Kind>| {
            let (path, seals) = (format!("{path}{name}"), self.seals && kind.is_some_and(|kind| kind != Kind::Link));
            if seals && !ignored && is_mine(name) && is_secret(name) {
                self.secret(path.clone());
            }
            if ignored || is_reserved_name(name) || !(seals && is_env(&path)) && ignore.ignores(&path, kind.is_none()) {
                return true;
            }
            let why = if is_secret(name) && (!seals || is_mine(name)) {
                SECRET
            } else if private::is_listed(self.private, &path) {
                "was ignored until the .gitignore changed, so it stays on this computer; to share it, delete its line in .knujia/desk/private"
            } else {
                return false;
            };
            self.leave_out(&path, why);
            true
        };
        // Which directories to look into, and where in them. A new one can hold anything.
        let enter = |name, inside| {
            let name = known_name(name, &known.dirs);
            let (entry, ignored) = (known.dirs.get(&*name), ignores(&name, None));
            if ignored && entry.is_none() && !is_reserved_name(&name) && runs_by_itself(&format!("{path}{name}/x")) {
                self.links.lock().expect("nobody panics while holding this").insert(format!("{path}{name}"));
            }
            (entry.is_some() || !ignored).then_some((name, entry, ignored, if entry.is_some() { inside } else { Some(&EVERYTHING) }))
        };
        let mut files = vec![];
        let mut dirs = vec![];
        let mut files_there = 0;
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
                    if entry.is_some() || !ignores(&name, Some(*kind)) {
                        files.push((name, *kind, *stat, entry.copied().unwrap_or_default()));
                    } else if *kind == Kind::Link {
                        self.links.lock().expect("nobody panics while holding this").insert(format!("{path}{name}"));
                    }
                }
                What::Dir => dirs.extend(enter(name, inside(name))),
                What::Other => {}
            }
        }

        let mut change = Dir::default();
        // Files that are known and not in the list are deleted.
        if files_there < known.files.len() {
            let there = list.iter().filter(|(_, what, _)| matches!(what, What::File(_))).filter_map(|(name, ..)| std::str::from_utf8(name).ok());
            let there: HashSet<Cow<str>> = there.map(|name| known_name(name, &known.files)).collect();
            let gone = known.files.iter().filter(|(name, entry)| entry.now.is_some() && !there.contains(&***name));
            change.files.extend(gone.map(|(name, entry)| (name.clone(), Entry { now: None, ..*entry })));
        }
        if dirs.iter().filter(|(_, entry, ..)| entry.is_some()).count() < known.dirs.len() {
            let there: HashSet<&str> = dirs.iter().map(|(name, ..)| &**name).collect();
            change.dirs.extend(known.dirs.iter().filter(|(name, _)| !there.contains(&***name)).map(|(name, below)| (name.clone(), below.gone())));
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
            let change = match disk::open_dir(dir, &*name) {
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
        if entry.base != Some(file) && (self.seals || entry.base.is_none()) && is_private_key(name, &data) {
            if !self.seals {
                self.leave_out(&path, SECRET);
                return if entry.now.is_none() { Seen::Same } else { Seen::Changed(Entry { now: None, ..entry }) };
            }
            self.secret(path);
        }
        // Where a link leads is read so quickly that there is no need to remember how it looks.
        let settled = kind != Kind::Link && file.kind == kind && stat.mtime < self.settled && stat.ctime < self.settled;
        let now = Now { file, stat: settled.then_some(stat) };
        if entry.base != Some(file) && self.kept.fetch_add(data.len() as u64, Ordering::Relaxed) + data.len() as u64 <= KEEP {
            self.contents.lock().expect("nobody panics while holding this").insert(file.hash, data.into());
        }
        if entry.now == Some(now) { Seen::Same } else { Seen::Changed(Entry { now: Some(now), ..entry }) }
    }

    fn secret(&self, path: String) {
        self.secrets.lock().expect("nobody panics while holding this").push(path);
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
