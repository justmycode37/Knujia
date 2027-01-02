//! Moving a directory to another snapshot.
//!
//! First all new contents are written next to the index, and only then the index says what is going
//! to happen. From there on every step can be repeated, so whoever comes after a crash finishes it.
//! Every file that has to go is first taken away and looked at, and comes back if somebody edited
//! it in the last moment.

use crate::disk::{self, Stat, Way, What};
use crate::index::{Dir, Entry, Index, Intent, Now, Place, Step};
use crate::watch::Dirty;
use crate::waits::Waits;
use crate::{Own, Put, bring, private, scan};
use knujia_core::objects::{FileRef, Kind, missing};
use knujia_core::paths::{MOST_DIRS, fold_name};
use knujia_core::wire::Blobs;
use knujia_core::{Hash, Result, err, fail};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// A move, while it happens.
pub struct Mover<'a> {
    pub index: &'a mut Index,
    pub root: BorrowedFd<'a>,
    /// Only for people to read: everything is opened through `own`.
    pub state: &'a Path,
    pub own: &'a Own,
    /// Another directory of the same project.
    pub other: Option<&'a Path>,
    pub is_persons: bool,
    /// What stays out until its person says yes.
    pub waits: &'a Waits,
    /// Whether secrets are sealed before they leave the directory.
    pub seals: bool,
    /// What was sealed. Only its owner gets to read it.
    pub shut: &'a BTreeSet<String>,
    /// Where things went that were in the way.
    pub kept: &'a mut Option<PathBuf>,
    /// New files wait in `new`, under their path. What was taken away lies next to it, under the
    /// number of its step.
    pub waiting: BorrowedFd<'a>,
    pub new: BorrowedFd<'a>,
    /// How the new files look.
    pub made: Vec<Option<Stat>>,
    /// The last step has left what was there, and it stays.
    pub hides: bool,
    /// A directory that wasn't there and went to its place with everything in it.
    pub whole: Option<String>,
}

/// The number of a step, and the new file that it brings.
type New<'s> = (usize, &'s str, FileRef);

/// What became of something that was in the way.
enum Cleared {
    Yes,
    Stays,
    /// It is an edit that the hub doesn't know.
    Edited,
}

const WAITING: &str = "moving";
const NEW: &str = "new";
/// Maximum unique hashes requested per content fetch, matching the write batch limit.
pub(crate) const FETCH_WINDOW: usize = 4096;

/// Opens `waiting` and `new`, and makes them if they aren't there.
pub fn open(own: &Own) -> Result<(OwnedFd, OwnedFd)> {
    let open = |at: BorrowedFd, name: &str| -> Result<OwnedFd> {
        disk::make_dir(at, name)?;
        disk::open_dir(at, name)?.ok_or_else(|| err!("damaged", "What Knujia keeps in \"{WAITING}\" is not a directory.").next("Delete it."))
    };
    let waiting = open(own.as_fd(), WAITING)?;
    let new = open(waiting.as_fd(), NEW)?;
    Ok((waiting, new))
}

impl Mover<'_> {
    /// Makes `steps` true. `content` gets a list of what new files will hold, in their order, and
    /// gives at least the first of it. The edits that the index knows of count as part of the new snapshot, except for
    /// those in `left_out`, which says what the snapshot has instead.
    pub fn go(&mut self, place: Place, mut steps: Vec<Step>, left_out: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        if cfg!(target_os = "macos") {
            self.respell(&mut steps);
        }
        steps.sort_by_key(|step| step.after.is_some());
        if self.is_edited(&steps)? {
            return Ok(Put::Changed);
        }
        // Something that was left behind must not go along with a new directory.
        self.clean_up()?;
        self.write(&steps, content).and_then(|()| self.keep_private(&steps)).inspect_err(|_| _ = self.clean_up())?;
        let intent = Intent { place, steps, left_out: left_out.to_vec() };
        if !intent.steps.is_empty() {
            self.index.commit(self.index.place, Some(intent.clone()), &Dir::default()).inspect_err(|_| _ = self.clean_up())?;
        }
        self.run(intent, false)
    }

    /// "ä" can be one character or two, and a Mac takes both for the same name. If the snapshots
    /// spell it differently, the file is already there under its new name, so it isn't removed.
    fn respell(&mut self, steps: &mut Vec<Step>) {
        let usual = |step: &Step| step.path.nfc().collect::<String>();
        let new: HashMap<String, String> = steps.iter().filter(|s| s.after.is_some() && !s.path.is_ascii()).map(|s| (usual(s), s.path.clone())).collect();
        let mut change = Dir::default();
        steps.retain(|step| {
            if step.after.is_some() || step.path.is_ascii() {
                return true;
            }
            let Some(path) = new.get(&usual(step)) else { return true };
            let known = self.index.files().get(&step.path);
            change.set(&step.path, Entry { now: None, ..known });
            change.set(path, Entry { now: known.now, ..self.index.files().get(path) });
            false
        });
        self.index.learn(&change);
    }

    /// Whether a file doesn't hold any more what the last scan saw.
    fn is_edited(&self, steps: &[Step]) -> Result<bool> {
        if self.index.files().is_empty() && disk::list(self.root)?.iter().all(|(name, ..)| name == b".knujia") {
            return Ok(false);
        }
        let (mut way, private) = (Way::new(self.root), private::listed(self.own)?);
        for Step { path, after } in steps {
            let now = self.index.files().get(path).now;
            let Some((dir, name)) = way.to(path)? else {
                if now.is_some() { return Ok(true) } else { continue }
            };
            let same = match (disk::stat(dir, name)?, now) {
                (Some((What::File(kind), stat)), Some(now)) => kind == now.file.kind && now.stat == Some(stat) || !disk::is_strange(dir, name, &[Some(now.file)])?,
                // What would never be sent anyway may go: it is ignored, or can't be stored.
                (Some((What::File(_), _)), None) => scan::is_ignored(self.root, path, &private, self.seals) || disk::read(dir, name).map_or(true, |found| found.map(|(file, _)| file) == *after),
                // A directory in the place of a file that doesn't exist yet: its files are looked
                // at when it has to go.
                (_, now) => now.is_none(),
            };
            if !same {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Before another `.gitignore` comes, or one goes.
    fn keep_private(&self, steps: &[Step]) -> Result<()> {
        let rules = steps.iter().filter_map(|step| {
            let (above, name) = step.path.split_at(step.path.rfind('/').map_or(0, |i| i + 1));
            (fold_name(name) == ".gitignore").then_some((above, step.after.is_some()))
        });
        Ok(private::add(self.own, &private::uncovered(self.root, self.new, &rules.collect())?)?)
    }

    /// Makes all new files, in the place where they wait.
    fn write(&mut self, steps: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<()> {
        let mut cloned = HashMap::new();
        if let Some(other) = self.other.filter(|_| cfg!(target_os = "macos") && self.index.files().is_empty()) {
            crate::step()?;
            let files = steps.iter().filter_map(|step| Some((step.path.as_str(), step.after?))).collect();
            match bring::files(other, self.new, &files) {
                Ok(there) => cloned = there,
                // Then all of them are written.
                Err(_) => self.clean_up()?,
            }
        }
        self.made = steps.iter().map(|step| cloned.get(&step.path).copied()).collect();
        let files: Vec<New> = steps.iter().enumerate().filter(|(i, _)| self.made[*i].is_none()).filter_map(|(i, step)| Some((i, step.path.as_str(), step.after?))).collect();
        let wanted: Vec<Hash> = files.iter().map(|(.., file)| file.hash).collect();
        let mut remaining: HashMap<Hash, usize> = HashMap::with_capacity(wanted.len().min(FETCH_WINDOW));
        for &hash in &wanted {
            *remaining.entry(hash).or_insert(0) += 1;
        }
        let (mut have, mut next) = (Blobs::new(), 0);
        // Bounded lookahead of unique uncached hashes in first-appearance order so misses never
        // re-scan the whole tail or re-request blobs already held in `have`.
        let mut missing_buf: Vec<Hash> = Vec::new();
        let mut in_missing: HashSet<Hash> = HashSet::new();
        let (mut missing_head, mut dead_in_buf, mut scan_pos) = (0usize, 0usize, 0usize);
        while next < files.len() {
            let (mut batch, mut size) = (vec![], 0);
            while next < files.len() && size < 32 << 20 && batch.len() < FETCH_WINDOW {
                let hash = wanted[next];
                if !have.contains_key(&hash) {
                    while missing_head < missing_buf.len() && !in_missing.contains(&missing_buf[missing_head]) {
                        missing_head += 1;
                        dead_in_buf -= 1;
                    }
                    if missing_head == missing_buf.len() {
                        missing_buf.clear();
                        missing_head = 0;
                    } else if dead_in_buf > 0 {
                        let mut write = 0;
                        for read in missing_head..missing_buf.len() {
                            let h = missing_buf[read];
                            if in_missing.contains(&h) {
                                missing_buf[write] = h;
                                write += 1;
                            }
                        }
                        missing_buf.truncate(write);
                        missing_head = 0;
                        dead_in_buf = 0;
                    } else if missing_head > 0 && missing_buf.len() - missing_head < FETCH_WINDOW / 2 && scan_pos < wanted.len() {
                        missing_buf.drain(..missing_head);
                        missing_head = 0;
                    }
                    scan_pos = scan_pos.max(next);
                    while missing_buf.len() - missing_head < FETCH_WINDOW && scan_pos < wanted.len() {
                        let h = wanted[scan_pos];
                        scan_pos += 1;
                        if !have.contains_key(&h) && in_missing.insert(h) {
                            missing_buf.push(h);
                        }
                    }
                    let fetched = content(&missing_buf[missing_head..])?;
                    if !fetched.contains_key(&hash) {
                        return Err(missing("File content", hash));
                    }
                    for (h, data) in fetched {
                        if remaining.contains_key(&h) {
                            have.entry(h).or_insert(data);
                            if in_missing.remove(&h) {
                                dead_in_buf += 1;
                            }
                        }
                    }
                }
                let data = match remaining.get_mut(&hash) {
                    Some(count) if *count > 1 => {
                        *count -= 1;
                        have.get(&hash).ok_or_else(|| missing("File content", hash))?.clone()
                    }
                    _ => {
                        remaining.remove(&hash);
                        have.remove(&hash).ok_or_else(|| missing("File content", hash))?
                    }
                };
                size += data.len();
                batch.push((files[next], data));
                next += 1;
            }
            crate::step()?;
            // Files of one directory get into each other's way, those of others don't.
            let above = |(_, path, _): &New| path.rfind('/').unwrap_or(0);
            let dirs: Vec<_> = batch.chunk_by(|(a, _), (b, _)| a.1[..above(a)] == b.1[..above(b)]).collect();
            let made: Vec<Vec<_>> = dirs.into_par_iter().map(|files| {
                let mut way = Way::new(self.new);
                way.make(files[0].0.1)?;
                files.iter().map(|((i, path, file), data)| match way.to(path)? {
                    Some((dir, name)) => Ok((*i, disk::create(dir, name, if self.shut.contains(*path) { Kind::Sealed } else { file.kind }, data)?)),
                    None => fail!("damaged", "{} was deleted.", self.state.join(WAITING).display()),
                }).collect::<Result<_>>()
            }).collect::<Result<_>>()?;
            made.into_iter().flatten().for_each(|(i, stat)| self.made[i] = stat);
        }
        let settled = disk::settled();
        self.made.iter_mut().for_each(|made| *made = made.filter(|stat| stat.ctime < settled));
        Ok(())
    }

    /// Does what an intent says, and after a crash what is left of it. It stops at a file that
    /// somebody has edited.
    fn run(&mut self, intent: Intent, crashed: bool) -> Result<Put> {
        let mut change = Dir::default();
        for path in self.index.edits().keys() {
            let now = self.index.files().get(path).now;
            change.set(path, Entry { base: now.map(|now| now.file), now });
        }
        for step in &intent.left_out {
            let known = self.index.files().get(&step.path);
            let waits = self.waits.get(&step.path).is_some_and(|wait| wait.file == step.after);
            change.set(&step.path, if known.is_hiding() || waits { Entry::hiding(step.after) } else { Entry { base: step.after, ..known } });
        }
        let mut emptied = BTreeSet::new();
        let (mut way, mut new) = (Way::new(self.root), Way::new(self.new));
        for (i, step) in intent.steps.iter().enumerate() {
            let is_done = if crashed { self.look(&mut way, &mut new, i, step) } else { Ok(Some(false)) };
            let now = is_done.and_then(|is_done| match is_done {
                Some(false) if !self.step(&mut way, &mut new, i, step)? => Ok(None),
                Some(_) => Ok(Some(self.placed(i, step))),
                None => Ok(None),
            });
            match now {
                Ok(Some(_)) if std::mem::take(&mut self.hides) => change.set(&step.path, Entry::hiding(step.after)),
                Ok(Some(now)) => change.set(&step.path, Entry { base: step.after, now }),
                stop => {
                    // The directory holds a bit of both then, and that is fine: compared with the old
                    // snapshot, all of it is an edit, and the hub merges it.
                    self.rescue(&intent)?;
                    self.index.commit(self.index.place, None, &Dir::default())?;
                    _ = self.clean_up();
                    return stop.map(|_| Put::Changed);
                }
            }
            if let (None, Some((above, _))) = (step.after, step.path.rsplit_once('/')) {
                emptied.insert(above.to_string());
            }
        }
        self.remove_empty(emptied);
        if crashed {
            self.rescue(&intent)?;
        }
        // If this can't be written, everything is in place and only the next one finds out.
        self.index.commit(intent.place, None, &change)?;
        _ = self.clean_up();
        Ok(Put::Done { kept: self.kept.take() })
    }

    /// Finishes a move that was cut off. If it can't, the move is forgotten, and any command may go
    /// on.
    pub fn repair(&mut self) -> Result<()> {
        let Some(intent) = self.index.intent.clone() else { return Ok(()) };
        self.run(intent, true).map(drop).or_else(|e| if self.index.intent.is_some() { Err(e) } else { Ok(()) })
    }

    /// Keeps whatever was taken away and couldn't go back, unless its content is known.
    fn rescue(&mut self, intent: &Intent) -> Result<()> {
        let mut new = Way::new(self.new);
        for (i, step) in intent.steps.iter().enumerate() {
            let (known, old) = (self.known(step), i.to_string());
            if disk::is_strange(self.waiting, &old, &known)? {
                self.keep(self.waiting, &old, &step.path)?;
            }
            // Without a new file, this is at most a directory of new files.
            if step.after.is_some()
                && let Some((dir, name)) = new.to(&step.path)?
                && disk::is_strange(dir, name, &known)?
            {
                self.keep(dir, name, &step.path)?;
            }
        }
        Ok(())
    }

    /// What a step replaces, and what it brings.
    fn known(&self, step: &Step) -> [Option<FileRef>; 2] {
        [self.index.files().get(&step.path).now.map(|now| now.file), step.after]
    }

    /// Whether a step was done before the crash. Brings back what was taken away and never looked
    /// at. `None` if somebody has edited the file.
    fn look(&self, way: &mut Way, new: &mut Way, i: usize, to: &Step) -> Result<Option<bool>> {
        let (path, old) = (&to.path, i.to_string());
        if disk::stat(self.waiting, &old)?.is_some()
            && let Some((dir, name)) = way.to(path)?
            && disk::stat(dir, name)?.is_none()
        {
            crate::step()?;
            disk::move_to(self.waiting, &old, dir, name)?;
        }
        let known = self.known(to);
        let there = read_at(way, path)?;
        if there != to.after {
            return Ok((there == known[0] && (to.after.is_none() || read_at(new, path)? == to.after)).then_some(false));
        }
        if to.after.is_some()
            && let (Some((dir, name)), Some((waiting, _))) = (way.to(path)?, new.to(path)?)
            && disk::is_strange(waiting, name, &known)?
        {
            // The swap took away an edit. It goes back to where it was.
            crate::step()?;
            disk::swap(waiting, name, dir, name)?;
            return Ok(None);
        }
        Ok(Some(true))
    }

    /// False if somebody has edited the file, or it isn't there any more.
    fn step(&mut self, way: &mut Way, new: &mut Way, i: usize, to: &Step) -> Result<bool> {
        let [before, _] = self.known(to);
        if to.after.is_some() && before.is_some() {
            let (Some((dir, name)), Some((waiting, _))) = (way.to(&to.path)?, new.to(&to.path)?) else { return Ok(false) };
            crate::step()?;
            let swapped = match disk::swap(waiting, name, dir, name) {
                Err(Errno::NOENT) => return Ok(false),
                swapped => swapped?,
            };
            if swapped {
                crate::step()?;
                let edited = disk::is_strange(waiting, name, &[before])?;
                if edited { _ = disk::swap(waiting, name, dir, name)? } else { disk::remove(waiting, name)? }
                return Ok(!edited);
            }
        }
        Ok((before.is_none() || self.take(way, i, &to.path, before)?) && (to.after.is_none() || self.place(way, new, to)?))
    }

    /// What the index says of a file whose step is done. Being moved changes how it looks, and so does
    /// an edit in the same moment. Then the next scan reads it.
    fn placed(&self, i: usize, to: &Step) -> Option<Now> {
        let stat = self.made.get(i).copied().flatten().filter(|_| self.is_whole(&to.path));
        to.after.map(|file| Now { file, stat })
    }

    fn is_whole(&self, path: &str) -> bool {
        self.whole.as_ref().is_some_and(|dir| path.strip_prefix(dir.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }

    /// Takes a file away. False if it is not what we knew to be there: then it stays.
    fn take(&self, way: &mut Way, i: usize, path: &str, before: Option<FileRef>) -> Result<bool> {
        let Some((dir, name)) = way.to(path)? else { return Ok(true) };
        // On a Mac this could be another file, whose name has other capitals.
        if disk::stat(dir, name)?.is_none() {
            return Ok(true);
        }
        let old = i.to_string();
        crate::step()?;
        match rustix::fs::renameat(dir, name, self.waiting, &*old) {
            Err(Errno::NOENT) => return Ok(true),
            taken => taken?,
        }
        crate::step()?;
        let edited = disk::is_strange(self.waiting, &old, &[before])?;
        if edited { disk::move_to(self.waiting, &old, dir, name)? } else { disk::remove(self.waiting, &old)? }
        Ok(!edited)
    }

    /// Puts a new file where none was, together with the directory it lies in if that isn't there
    /// either. False if somebody's edit is in the way.
    fn place(&mut self, way: &mut Way, new: &mut Way, to: &Step) -> Result<bool> {
        if self.is_whole(&to.path) {
            return Ok(true);
        }
        // Fast path: when every ancestor directory already exists, avoid walking prefixes from root
        // so `way` and `new` keep their cached directory descriptors open.
        if way.to(&to.path)?.is_some() {
            return Ok(self.place_at(way, new, &to.path, to)?.unwrap_or(true));
        }
        let ends = to.path.match_indices('/').map(|(end, _)| end).chain([to.path.len()]);
        for part in ends.map(|end| &to.path[..end]) {
            if let Some(done) = self.place_at(way, new, part, to)? {
                return Ok(done);
            }
        }
        Ok(true)
    }

    /// Places one component (`part == to.path` for the leaf, shorter for an ancestor directory).
    /// Returns `None` when `part` is already a directory and the caller should descend further.
    fn place_at(&mut self, way: &mut Way, new: &mut Way, part: &str, to: &Step) -> Result<Option<bool>> {
        let is_dir = part.len() < to.path.len();
        let mut attempt = 0;
        loop {
            let (Some((dir, name)), Some((waiting, _))) = (way.to(part)?, new.to(part)?) else { return Ok(Some(false)) };
            if is_dir && disk::stat(dir, name)?.is_some_and(|(what, _)| what == What::Dir) {
                return Ok(None);
            }
            crate::step()?;
            match disk::move_to(waiting, name, dir, name) {
                Err(Errno::NOENT) => return Ok(Some(false)),
                Err(Errno::EXIST | Errno::NOTEMPTY) if attempt < 3 => {}
                moved => {
                    moved?;
                    if is_dir {
                        self.whole = Some(part.into());
                    }
                    return Ok(Some(true));
                }
            }
            // Written by somebody in the same moment, but it is what we wanted to write.
            if !is_dir && disk::read(dir, name).is_ok_and(|found| found.map(|(file, _)| file) == to.after) {
                return Ok(Some(true));
            }
            match self.clear(way, part, &to.path)? {
                Cleared::Yes => {}
                Cleared::Stays => {
                    self.hides = true;
                    return Ok(Some(true));
                }
                Cleared::Edited => return Ok(Some(false)),
            }
            attempt += 1;
        }
    }

    /// Gets something out of the way of `new` that isn't in any snapshot. What is ignored is kept
    /// elsewhere, but in a person's folder it stays, and `new` is written down as private.
    fn clear(&mut self, way: &mut Way, path: &str, new: &str) -> Result<Cleared> {
        way.forget();
        let Some((dir, name)) = way.to(path)? else { return Ok(Cleared::Edited) };
        // On a Mac it may be there under a name with other capitals. Elsewhere that is another one.
        let there = disk::list(dir)?.into_iter().filter_map(|(there, what, _)| Some((String::from_utf8(there).ok()?, what)));
        let Some((real, what)) = there.filter(|(there, _)| fold_name(there) == fold_name(name)).max_by_key(|(there, _)| there == name) else { return Ok(Cleared::Yes) };
        if what == What::Dir {
            if real != name && path != new {
                // The same directory, renamed.
                crate::step()?;
                rustix::fs::renameat(dir, &*real, dir, name)?;
                return Ok(Cleared::Yes);
            }
            if remove_empty_below(dir, name, 0)? {
                return Ok(Cleared::Yes);
            }
        }
        let there = format!("{}{real}", path.strip_suffix(name).unwrap_or_default());
        let mut dirty = Dirty::default();
        dirty.add(&there, true);
        let unsent = scan::look(self.root, self.index.files(), &dirty, &private::listed(self.own)?, self.seals)?.change.edits();
        if unsent.iter().any(|(edit, now)| now.is_some() && edit.strip_prefix(&there).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))) {
            return Ok(Cleared::Edited);
        }
        crate::step()?;
        if self.is_persons {
            private::add(self.own, &[new.into()])?;
            return Ok(Cleared::Stays);
        }
        self.keep(dir, &real, &there)?;
        Ok(Cleared::Yes)
    }

    /// Removes directories in which nothing is left, but not before everything is in its place:
    /// somebody may be standing in one that is filled again.
    fn remove_empty(&self, mut dirs: BTreeSet<String>) {
        while let Some(path) = dirs.pop_last() {
            if let Ok(Some((dir, name))) = Way::new(self.root).to(&path)
                && disk::remove_dir(dir, name)
                && let Some((above, _)) = path.rsplit_once('/')
            {
                dirs.insert(above.into());
            }
        }
    }

    /// Whatever fails to go here only takes space until the next time.
    fn clean_up(&self) -> Result<()> {
        for (dir, keep) in [(self.waiting, NEW), (self.new, "")] {
            for (name, ..) in disk::list(dir)? {
                let name = String::from_utf8(name)?;
                if name != keep {
                    disk::remove_all(dir, &name)?;
                }
            }
        }
        Ok(())
    }

    /// Moves something that nobody else has out of the way, to a place outside of the directory.
    fn keep(&mut self, from: BorrowedFd, name: &str, path: &str) -> Result<()> {
        let at = self.kept.get_or_insert_with(|| self.state.join("kept").join(knujia_core::time::now().to_string()));
        let mut way = Way::new(self.own.as_fd());
        // Two things may have had the same place, one after the other.
        for again in 0..9 {
            let number = if again == 0 { String::new() } else { format!("{again}/") };
            let to = format!("kept/{}/{number}{path}", at.file_name().unwrap_or_default().display());
            way.make(&to)?;
            let Some((dir, new)) = way.to(&to)? else { continue };
            match disk::move_to(from, name, dir, new) {
                Err(Errno::EXIST | Errno::NOTEMPTY) => {}
                moved => return Ok(moved?),
            }
        }
        fail!("damaged", "{} has no room for {path}.", at.display())
    }
}

pub fn read_at(way: &mut Way, path: &str) -> Result<Option<FileRef>> {
    let Some((dir, name)) = way.to(path)? else { return Ok(None) };
    Ok(disk::read(dir, name)?.map(|(file, _)| file))
}

/// Removes a directory that holds nothing but empty directories. Says whether it is gone. With too many
/// in each other it stays, like one with files.
fn remove_empty_below(dir: BorrowedFd, name: &str, depth: usize) -> Result<bool> {
    let Some(inside) = disk::open_dir(dir, name)? else { return Ok(true) };
    for (below, what, _) in disk::list(inside.as_fd())? {
        let Ok(below) = String::from_utf8(below) else { return Ok(false) };
        if what != What::Dir || depth == MOST_DIRS || !remove_empty_below(inside.as_fd(), &below, depth + 1)? {
            return Ok(false);
        }
    }
    crate::step()?;
    Ok(disk::remove_dir(dir, name))
}
