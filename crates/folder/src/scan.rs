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
    const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
    disk::read_prefix(dir, "CACHEDIR.TAG", TAG.len()).is_ok_and(|tag| tag.is_some_and(|(_, text)| text.starts_with(TAG)))
}

fn is_clean_rel_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.ends_with('/') && !path.contains("//") && !path.split('/').any(|part| matches!(part, "." | ".."))
}

/// Whether a scan would pass over a new file.
pub fn is_ignored(root: BorrowedFd, path: &str, private: &HashMap<String, String>, seals: bool) -> bool {
    if is_clean_rel_path(path) {
        return is_ignored_clean(root, path, private, seals);
    }
    let mut way = Way::new(root);
    let mut ignore = Ignore::defaults();
    let mut start = 0;
    for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
        let loc = way.to(&path[..end]).ok().flatten();
        if start > 0 && loc.is_some_and(|(dir, _)| is_cache(dir)) {
            return true;
        }
        if let Some((dir, _)) = loc
            && let Ok(Some((_, rules))) = disk::read_raw(dir, ".gitignore")
        {
            ignore = ignore.with(&path[..start], &rules);
        }
        let is_file = end == path.len();
        if private::is_listed(private, &path[..end]) || !(seals && is_file && is_env(path)) && ignore.ignores(&path[..end], !is_file) {
            return true;
        }
        if !(seals && is_file && !is_mine(path))
            && let Some((dir, name)) = loc
            && private::is_secret(dir, name)
        {
            return true;
        }
        start = end + 1;
    }
    false
}

/// Single-pass walk for clean relative paths, reusing each opened directory descriptor and
/// avoiding redundant `stat` calls on intermediate directory segments.
fn is_ignored_clean(root: BorrowedFd, path: &str, private: &HashMap<String, String>, seals: bool) -> bool {
    let mut ignore = Ignore::defaults();
    let mut open = None;
    let mut present = true;
    let mut start = 0;
    for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
        let dir = present.then(|| open.as_ref().map_or(root, AsFd::as_fd));
        if let Some(dir) = dir {
            if start > 0 && is_cache(dir) {
                return true;
            }
            if let Ok(Some((_, rules))) = disk::read_raw(dir, ".gitignore") {
                ignore = ignore.with(&path[..start], &rules);
            }
        }
        let is_file = end == path.len();
        if private::is_listed(private, &path[..end]) || !(seals && is_file && is_env(path)) && ignore.ignores(&path[..end], !is_file) {
            return true;
        }
        if let Some(dir) = dir {
            let name = &path[start..end];
            if is_file {
                if !(seals && !is_mine(path)) && private::is_secret(dir, name) {
                    return true;
                }
            } else {
                if is_secret(name) {
                    return true;
                }
                let next = match disk::stat(dir, name) {
                    Ok(Some((What::Dir, _))) => disk::open_dir(dir, name).ok().flatten(),
                    Ok(Some((What::File(_), _))) => {
                        if private::is_secret(dir, name) {
                            return true;
                        }
                        None
                    }
                    _ => None,
                };
                present = next.is_some();
                open = next;
            }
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
            match disk::read_raw(dir, ".gitignore") {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::hint::black_box;
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use std::time::Instant;

    const CACHE_SIG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

    /// Verbatim reference copy of original `scan::is_cache`.
    fn ref_is_cache(dir: BorrowedFd) -> bool {
        disk::read(dir, "CACHEDIR.TAG").is_ok_and(|tag| tag.is_some_and(|(_, text)| text.starts_with(CACHE_SIG)))
    }

    /// Verbatim reference copy of original `private::is_secret`.
    fn ref_is_secret(dir: BorrowedFd, name: &str) -> bool {
        is_secret(name) || matches!(disk::read(dir, name), Ok(Some((_, data))) if is_private_key(name, &data))
    }

    /// Verbatim reference copy of original `scan::is_ignored`.
    fn ref_is_ignored(root: BorrowedFd, path: &str, private: &HashMap<String, String>, seals: bool) -> bool {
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
            if start > 0 && way.to(&path[..end]).is_ok_and(|to| to.is_some_and(|(dir, _)| ref_is_cache(dir))) {
                return true;
            }
            let is_file = end == path.len();
            if private::is_listed(private, &path[..end]) || !(seals && is_file && is_env(path)) && ignore.ignores(&path[..end], !is_file) {
                return true;
            }
            if !(seals && is_file && !is_mine(path))
                && let Ok(Some((dir, name))) = way.to(&path[..end])
                && ref_is_secret(dir, name)
            {
                return true;
            }
            start = end + 1;
        }
        false
    }

    fn median_ms(times: &mut [f64]) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    #[test]
    fn is_ignored_and_is_cache_match_reference_across_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();

        fs::write(r.join(".gitignore"), "*.log\nbuild/\n!keep.env\n").unwrap();
        fs::write(r.join("CACHEDIR.TAG"), CACHE_SIG).unwrap();
        fs::write(r.join("normal.txt"), "hello").unwrap();
        fs::write(r.join("ignored.log"), "log").unwrap();
        fs::write(r.join(".env"), "A=1\n").unwrap();
        fs::write(r.join(".env.local"), "A=1\n").unwrap();
        fs::write(r.join(".env.example"), "A=\n").unwrap();
        fs::write(r.join("id_rsa"), "plain").unwrap();
        fs::write(r.join("key.txt"), "-----BEGIN RSA PRIVATE KEY-----\nabc\n").unwrap();
        fs::write(r.join("KEY.TXT"), "-----BEGIN RSA PRIVATE KEY-----\nabc\n").unwrap();
        fs::write(r.join("cert.pem"), "-----BEGIN CERTIFICATE-----\nabc\n").unwrap();
        fs::write(r.join("secret.pem"), "header\n-----BEGIN PRIVATE KEY-----\n").unwrap();
        fs::write(r.join("private_file"), "mine").unwrap();

        // Nested .gitignore overriding parent rule.
        fs::create_dir_all(r.join("sub/deep")).unwrap();
        fs::write(r.join("sub/.gitignore"), "!keep.log\n*.tmp\n").unwrap();
        fs::write(r.join("sub/keep.log"), "ok").unwrap();
        fs::write(r.join("sub/drop.log"), "no").unwrap();
        fs::write(r.join("sub/deep/a.tmp"), "tmp").unwrap();
        fs::write(r.join("sub/deep/ok.txt"), "ok").unwrap();
        fs::write(r.join("sub/deep/.env"), "X=1\n").unwrap();
        fs::write(r.join("sub/deep/.env.local"), "X=1\n").unwrap();

        // Valid CACHEDIR.TAG, bad CACHEDIR.TAG, wrong-case cachedir.tag, symlink CACHEDIR.TAG, >MAX_FILE CACHEDIR.TAG.
        fs::create_dir_all(r.join("cache_ok")).unwrap();
        fs::write(r.join("cache_ok/CACHEDIR.TAG"), [CACHE_SIG, b"\n# comment\n"].concat()).unwrap();
        fs::write(r.join("cache_ok/file.txt"), "x").unwrap();

        fs::create_dir_all(r.join("cache_bad")).unwrap();
        fs::write(r.join("cache_bad/CACHEDIR.TAG"), "Signature: wrong").unwrap();
        fs::write(r.join("cache_bad/file.txt"), "x").unwrap();

        fs::create_dir_all(r.join("cache_lower")).unwrap();
        fs::write(r.join("cache_lower/cachedir.tag"), CACHE_SIG).unwrap();
        fs::write(r.join("cache_lower/file.txt"), "x").unwrap();

        fs::create_dir_all(r.join("cache_link")).unwrap();
        symlink(std::str::from_utf8(CACHE_SIG).unwrap(), r.join("cache_link/CACHEDIR.TAG")).unwrap();
        fs::write(r.join("cache_link/file.txt"), "x").unwrap();

        fs::create_dir_all(r.join("cache_big")).unwrap();
        {
            let mut f = File::create(r.join("cache_big/CACHEDIR.TAG")).unwrap();
            f.write_all(CACHE_SIG).unwrap();
            f.set_len(MAX_FILE + 1).unwrap();
        }
        fs::write(r.join("cache_big/file.txt"), "x").unwrap();

        // Directory with uppercase .GITIGNORE on macOS.
        fs::create_dir_all(r.join("upper_ignore")).unwrap();
        fs::write(r.join("upper_ignore/.GITIGNORE"), "*.txt\n").unwrap();
        fs::write(r.join("upper_ignore/a.txt"), "x").unwrap();

        // Symlink .gitignore.
        fs::create_dir_all(r.join("link_ignore")).unwrap();
        symlink("*.txt\n", r.join("link_ignore/.gitignore")).unwrap();
        fs::write(r.join("link_ignore/a.txt"), "x").unwrap();

        // Large 4 MiB file in deep directory.
        fs::create_dir_all(r.join("a/b/c/d/e")).unwrap();
        fs::write(r.join("a/b/c/d/e/large.bin"), vec![b'Z'; 4 * 1024 * 1024]).unwrap();

        let root_fd = disk::open_root(r).unwrap();
        for sub in ["cache_ok", "cache_bad", "cache_lower", "cache_link", "cache_big"] {
            let sub_fd = disk::open_dir(root_fd.as_fd(), sub).unwrap().unwrap();
            assert_eq!(is_cache(sub_fd.as_fd()), ref_is_cache(sub_fd.as_fd()), "is_cache mismatch for {sub}");
        }
        assert!(is_cache(disk::open_dir(root_fd.as_fd(), "cache_ok").unwrap().unwrap().as_fd()));
        assert!(!is_cache(disk::open_dir(root_fd.as_fd(), "cache_bad").unwrap().unwrap().as_fd()));
        assert!(!is_cache(disk::open_dir(root_fd.as_fd(), "cache_lower").unwrap().unwrap().as_fd()));
        assert!(is_cache(disk::open_dir(root_fd.as_fd(), "cache_link").unwrap().unwrap().as_fd()));
        assert!(!is_cache(disk::open_dir(root_fd.as_fd(), "cache_big").unwrap().unwrap().as_fd()));

        let private: HashMap<String, String> = HashMap::from([
            (fold_name("private_file").into_owned(), "private_file".into()),
            (fold_name("sub/deep/private_nested").into_owned(), "sub/deep/private_nested".into()),
        ]);

        let paths = [
            "normal.txt",
            "ignored.log",
            "build/out.o",
            ".env",
            ".env.local",
            ".env.example",
            "id_rsa",
            "key.txt",
            "KEY.TXT",
            "Key.txt",
            "cert.pem",
            "secret.pem",
            "private_file",
            "PRIVATE_FILE",
            "sub/keep.log",
            "sub/drop.log",
            "sub/deep/a.tmp",
            "sub/deep/ok.txt",
            "sub/deep/.env",
            "sub/deep/.env.local",
            "sub/deep/private_nested",
            "cache_ok/file.txt",
            "cache_bad/file.txt",
            "cache_lower/file.txt",
            "cache_link/file.txt",
            "cache_big/file.txt",
            "upper_ignore/a.txt",
            "link_ignore/a.txt",
            "a/b/c/d/e/large.bin",
            // Intermediate segment is a file (plain or secret) or missing directory.
            "normal.txt/child",
            "key.txt/child",
            "missing/dir/file.txt",
            "missing/dir/.env",
            "missing/dir/id_rsa",
            "Sub/deep/ok.txt",
            // Malformed paths.
            "",
            "/normal.txt",
            "sub/",
            "sub//keep.log",
            "sub/./keep.log",
            "sub/../normal.txt",
        ];

        for seals in [false, true] {
            for path in paths {
                let actual = is_ignored(root_fd.as_fd(), path, &private, seals);
                let expected = ref_is_ignored(root_fd.as_fd(), path, &private, seals);
                assert_eq!(actual, expected, "mismatch for path={path:?} seals={seals}");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_private_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();

        // 1. 8 MiB regular non-key file.
        let non_key_8mb = b"0123456789abcdef".repeat(512 * 1024);
        fs::write(r.join("payload_8mb.bin"), &non_key_8mb).unwrap();

        // 2. 1 MiB `.pem` files: one without key, one with key at end.
        let pem_body = b"-----BEGIN CERTIFICATE-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA0123456789abcdef\n-----END CERTIFICATE-----\n";
        let mut pem_no_key = Vec::with_capacity(1024 * 1024 + 256);
        while pem_no_key.len() < 1024 * 1024 {
            pem_no_key.extend_from_slice(pem_body);
        }
        pem_no_key.truncate(1024 * 1024);
        fs::write(r.join("bundle_1mb_no_key.pem"), &pem_no_key).unwrap();
        let mut pem_with_key = pem_no_key.clone();
        pem_with_key.truncate(1024 * 1024 - 64);
        pem_with_key.extend_from_slice(b"\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END---\n");
        fs::write(r.join("bundle_1mb_end_key.pem"), &pem_with_key).unwrap();

        // 3 & 4. 500 subdirs, 5,000 files tree for `private::uncovered`.
        let tree_root = r.join("tree");
        let tree_new_single = r.join("new_single");
        let tree_new_same = r.join("new_same");
        let tree_new_root_diff = r.join("new_root_diff");
        fs::create_dir_all(&tree_root).unwrap();
        fs::write(tree_root.join(".gitignore"), "*.tmp\nbuild/\n").unwrap();
        for d in 0..499usize {
            let sub = tree_root.join(format!("packages/pkg_{d:03}"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..10usize {
                fs::write(sub.join(format!("file_{f:02}.rs")), "fn main() {}\n").unwrap();
            }
        }
        let web = tree_root.join("packages/web");
        fs::create_dir_all(&web).unwrap();
        fs::write(web.join(".gitignore"), "*.log\ndist/\n").unwrap();
        for f in 0..8usize {
            fs::write(web.join(format!("mod_{f:02}.ts")), "export const x = 1;\n").unwrap();
        }
        fs::write(web.join("debug.log"), "secret log\n").unwrap();
        fs::write(web.join(".env"), "KEY=val\n").unwrap();

        fs::create_dir_all(tree_new_single.join("packages/web")).unwrap();
        fs::write(tree_new_single.join("packages/web/.gitignore"), "dist/\n").unwrap();

        fs::create_dir_all(&tree_new_same).unwrap();
        fs::write(tree_new_same.join(".gitignore"), "*.tmp\nbuild/\n").unwrap();

        fs::create_dir_all(&tree_new_root_diff).unwrap();
        fs::write(tree_new_root_diff.join(".gitignore"), "build/\n").unwrap();

        // 5. 6-level deep 4 MiB file for `scan::is_ignored`.
        let deep_root = r.join("deep");
        fs::create_dir_all(deep_root.join("a/b/c/d/e")).unwrap();
        fs::write(deep_root.join(".gitignore"), "*.log\nbuild/\n").unwrap();
        fs::write(deep_root.join("a/b/c/d/e/blob_4mb.bin"), &non_key_8mb[..4 * 1024 * 1024]).unwrap();

        let root_fd = disk::open_root(r).unwrap();
        let tree_fd = disk::open_root(&tree_root).unwrap();
        let new_single_fd = disk::open_root(&tree_new_single).unwrap();
        let new_same_fd = disk::open_root(&tree_new_same).unwrap();
        let new_root_diff_fd = disk::open_root(&tree_new_root_diff).unwrap();
        let deep_fd = disk::open_root(&deep_root).unwrap();

        fn run_bench(name: &str, mut f: impl FnMut()) {
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                f();
                times.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            let med = median_ms(&mut times);
            eprintln!("BENCH {name}: median={med:.3} ms (runs={times:.3?})");
        }

        run_bench("is_secret_large_non_key_8mb (x100)", || {
            for _ in 0..100 {
                assert!(!black_box(private::is_secret(root_fd.as_fd(), "payload_8mb.bin")));
            }
        });

        run_bench("is_secret_pem_1mb_no_key (x100)", || {
            for _ in 0..100 {
                assert!(!black_box(private::is_secret(root_fd.as_fd(), "bundle_1mb_no_key.pem")));
            }
        });

        run_bench("is_secret_pem_1mb_key_at_end (x100)", || {
            for _ in 0..100 {
                assert!(black_box(private::is_secret(root_fd.as_fd(), "bundle_1mb_end_key.pem")));
            }
        });

        let coming_single = HashMap::from([("packages/web/", true)]);
        run_bench("uncovered_500_dirs_1_gitignore_change", || {
            let out = black_box(private::uncovered(tree_fd.as_fd(), new_single_fd.as_fd(), &coming_single).unwrap());
            assert_eq!(out, vec!["packages/web/debug.log"]);
        });

        let coming_root = HashMap::from([("", true)]);
        run_bench("uncovered_500_dirs_identical_gitignore", || {
            let out = black_box(private::uncovered(tree_fd.as_fd(), new_same_fd.as_fd(), &coming_root).unwrap());
            assert!(out.is_empty());
        });

        run_bench("uncovered_500_dirs_root_gitignore_changed", || {
            let out = black_box(private::uncovered(tree_fd.as_fd(), new_root_diff_fd.as_fd(), &coming_root).unwrap());
            assert!(out.is_empty());
        });

        let empty_private = HashMap::new();
        run_bench("is_ignored_deep_path_large_file (x200)", || {
            for _ in 0..200 {
                assert!(!black_box(is_ignored(deep_fd.as_fd(), "a/b/c/d/e/blob_4mb.bin", &empty_private, false)));
            }
        });
    }
}
