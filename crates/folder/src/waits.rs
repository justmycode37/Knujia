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
use rustix::fd::AsFd;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

const LIST: &str = "waits";
/// How many names nobody else knows of are looked at in one go.
const MOST_HIDDEN: usize = 2000;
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
    let path = fold_name(path);
    let above = path.match_indices('/').map(|(end, _)| &path[..end]).chain(cfg!(target_os = "macos").then_some(&*path)).find_map(|above| stays.get(above));
    let below = format!("{path}/");
    above.or_else(|| stays.range(below.clone()..).next().filter(|(stays, _)| stays.starts_with(&below)).map(|(_, stays)| stays))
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
        let (mut links, mut left, mut todo) = (vec![], MOST_HIDDEN, VecDeque::from([(dir.to_string(), self.index.files().dir(dir), 1)]));
        while let Some((dir, known, depth)) = todo.pop_front() {
            let mut way = Way::new(self.root.as_fd());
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

    /// What this path would push away that nobody hears of: something that runs, and is ignored. Or so much that nobody
    /// can tell.
    pub fn pushes_away(&self, path: &str) -> Option<String> {
        // In a person's folder it stays.
        if self.folder.is_persons {
            return None;
        }
        let is_hidden = |path: &str| self.index.files().get(path) == Entry::default() && !self.waits.contains_key(path);
        let mut way = Way::new(self.root.as_fd());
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
        let stays = waits.values().filter(|wait| wait.file.is_none() && !to.files.contains_key(&wait.path)).map(|wait| (fold_name(&wait.path).into(), wait.path.clone())).collect();
        let in_its_place: Vec<(String, String)> = to.files.iter().filter(|(_, file)| file.is_some()).filter_map(|(path, _)| Some((path.clone(), in_the_way(&stays, path)?.clone()))).collect();
        for (path, stays) in in_its_place {
            let (file, had) = (to.files.remove(&path).flatten(), had(&path));
            to.left_out.insert(path.clone(), file);
            waits.insert(path.clone(), Wait { path, file, had, by: format!("it would take the place of {}", shown(&leading(&stays))), to: None });
        }
        self.write_waits(waits)?;
        self.index.learn(&change);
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
        }
        Ok(())
    }
}
