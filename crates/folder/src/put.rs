//! Moving a directory to another snapshot.
//!
//! First all new contents are written next to the index, and only then the index says what is going
//! to happen. From there on every step can be repeated, so whoever comes after a crash finishes it.
//! Every file that has to go is first taken away and looked at, and comes back if somebody edited
//! it in the last moment.

use crate::disk::{self, Stat, Way, What};
use crate::index::{Dir, Entry, Index, Intent, Now, Place, Step};
use crate::watch::EVERYTHING;
use crate::{Put, bring, open_real, scan};
use knujia_core::objects::{FileRef, Kind, missing};
use knujia_core::paths::fold_name;
use knujia_core::wire::Blobs;
use knujia_core::{Hash, Result, err, fail};
use rayon::prelude::*;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// What a step came to.
enum Done {
    Yes(Option<Now>),
    /// Somebody has edited this, or it isn't there any more.
    Edited,
}

/// A move, while it happens.
pub struct Mover<'a> {
    pub index: &'a mut Index,
    pub root: &'a OwnedFd,
    pub root_path: &'a Path,
    pub state: &'a Path,
    /// Another directory of the same project.
    other: Option<&'a Path>,
    /// New files wait in `new`, under their path. What was taken away lies next to it, under the
    /// number of its step.
    waiting: OwnedFd,
    new: OwnedFd,
    /// How the new files look.
    made: Vec<Option<Stat>>,
    /// A directory that wasn't there and went to its place with everything in it.
    whole: Option<String>,
    kept: Option<PathBuf>,
}

const WAITING: &str = "moving";
const NEW: &str = "new";

impl<'a> Mover<'a> {
    pub fn new(index: &'a mut Index, root: &'a OwnedFd, root_path: &'a Path, state: &'a Path, other: Option<&'a Path>) -> Result<Mover<'a>> {
        let dir = disk::open_root(state)?;
        disk::make_dir(dir.as_fd(), WAITING)?;
        let damaged = || err!("damaged", "{} is not a directory.", state.join(WAITING).display()).next("Delete it.");
        let waiting = disk::open_dir(dir.as_fd(), WAITING)?.ok_or_else(damaged)?;
        disk::make_dir(waiting.as_fd(), NEW)?;
        let new = disk::open_dir(waiting.as_fd(), NEW)?.ok_or_else(damaged)?;
        Ok(Mover { index, root, root_path, state, other, waiting, new, made: vec![], whole: None, kept: None })
    }

    /// Makes `steps` true. `content` gets a list of what new files will hold, in their order, and
    /// gives at least the first of it. The edits that the index knows of count as part of the new snapshot, except for
    /// those in `left_out`, which says what the snapshot has instead.
    pub fn go(&mut self, place: Place, mut steps: Vec<Step>, left_out: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<Put> {
        if cfg!(target_os = "macos") {
            self.respell(&mut steps);
        }
        steps.sort_by_key(|step| step.after.is_some());
        let edited = self.edited(&steps)?;
        if !edited.is_empty() {
            return Ok(Put::Changed(edited));
        }
        // Something that was left behind must not go along with a new directory.
        self.clean_up()?;
        self.write(&steps, content).inspect_err(|_| _ = self.clean_up())?;
        let intent = Intent { place, steps, left_out: left_out.to_vec() };
        if !intent.steps.is_empty() {
            self.index.commit(self.index.place, Some(intent.clone()), &Dir::default()).inspect_err(|_| _ = self.clean_up())?;
        }
        let todo = vec![true; intent.steps.len()];
        self.run(intent, &todo)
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

    /// The files that don't hold any more what the last scan saw.
    fn edited(&self, steps: &[Step]) -> Result<Vec<String>> {
        let mut way = Way::new(self.root.as_fd());
        let mut out = vec![];
        for step in steps {
            let now = self.index.files().get(&step.path).now;
            let same = match way.to(&step.path)? {
                None => now.is_none(),
                Some((dir, name)) => match (disk::stat(dir, name)?, now) {
                    (Some((What::File(kind), stat)), Some(now)) => {
                        kind == now.file.kind && now.stat == Some(stat) || disk::read(dir, name)?.is_some_and(|(file, _)| file == now.file)
                    }
                    (Some((What::File(_), _)), None) => self.may_go(&step.path) || disk::read(dir, name)?.map(|(file, _)| file) == step.after,
                    // A directory in the place of a file that doesn't exist yet: its files are looked
                    // at when it has to go.
                    (_, now) => now.is_none(),
                },
            };
            if !same {
                out.push(step.path.clone());
            }
        }
        Ok(out)
    }

    /// Whether what is there would never be sent anyway: it is ignored, or can't be stored.
    fn may_go(&self, path: &str) -> bool {
        if scan::is_ignored(self.root.as_fd(), path) {
            return true;
        }
        let mut way = Way::new(self.root.as_fd());
        matches!(way.to(path).map(|to| to.map(|(dir, name)| disk::read(dir, name).is_err())), Ok(Some(true)))
    }

    fn write(&mut self, steps: &[Step], content: &mut dyn FnMut(&[Hash]) -> Result<Blobs>) -> Result<()> {
        let mut cloned = HashMap::new();
        if cfg!(target_os = "macos") && self.index.files().is_empty()
            && let Some(other) = self.other
        {
            crate::step()?;
            let files = steps.iter().filter_map(|step| Some((step.path.as_str(), step.after?))).collect();
            match bring::files(other, &self.state.join(WAITING).join(NEW), &files) {
                Ok(there) => cloned = there,
                // Then all of them are written.
                Err(_) => self.clean_up()?,
            }
        }
        let wanted: Vec<Hash> = steps.iter().filter(|step| !cloned.contains_key(&step.path)).filter_map(|step| Some(step.after?.hash)).collect();
        let (mut have, mut next) = (Blobs::new(), 0);
        let mut batch: Vec<(usize, &str, Kind, Arc<[u8]>)> = vec![];
        self.made = vec![None; steps.len()];
        let mut size = 0;
        let above = |path: &str| path.rfind('/').unwrap_or(0);
        for (i, step) in steps.iter().enumerate() {
            match step.after {
                Some(file) if !cloned.contains_key(&step.path) => {
                    if !have.contains_key(&file.hash) {
                        have = content(&wanted[next..])?;
                    }
                    next += 1;
                    let data = have.get(&file.hash).ok_or_else(|| missing("File content", file.hash))?.clone();
                    size += data.len();
                    batch.push((i, &step.path, file.kind, data));
                }
                _ => self.made[i] = cloned.get(&step.path).copied(),
            }
            if size > 32 << 20 || batch.len() == 4096 || i + 1 == steps.len() {
                crate::step()?;
                // Files of one directory get into each other's way, those of others don't.
                let dirs: Vec<_> = batch.chunk_by(|(_, a, ..), (_, b, ..)| a[..above(a)] == b[..above(b)]).collect();
                let made: Vec<Vec<_>> = dirs.into_par_iter().map(|files| {
                    let mut way = Way::new(self.new.as_fd());
                    way.make(files[0].1)?;
                    files.iter().map(|(i, path, kind, data)| match way.to(path)? {
                        Some((dir, name)) => Ok((*i, disk::create(dir, name, *kind, data)?)),
                        None => fail!("damaged", "{} was deleted.", self.state.join(WAITING).display()),
                    }).collect::<Result<_>>()
                }).collect::<Result<_>>()?;
                made.into_iter().flatten().for_each(|(i, stat)| self.made[i] = stat);
                batch.clear();
                size = 0;
            }
        }
        Ok(())
    }

    /// Does what an intent says, from wherever it was cut off.
    fn run(&mut self, intent: Intent, todo: &[bool]) -> Result<Put> {
        let mut change = Dir::default();
        for path in self.index.edits().keys() {
            let now = self.index.files().get(path).now;
            change.set(path, Entry { base: now.map(|now| now.file), now });
        }
        for step in &intent.left_out {
            change.set(&step.path, Entry { base: step.after, now: self.index.files().get(&step.path).now });
        }
        let mut emptied = BTreeSet::new();
        let mut result: Result<Option<String>> = Ok(None);
        let root = self.root;
        let mut way = Way::new(root.as_fd());
        for (i, step) in intent.steps.iter().enumerate() {
            let done = if todo[i] { self.step(&mut way, i, step) } else { Ok(Done::Yes(step.after.map(|file| Now { file, stat: None }))) };
            match done {
                Ok(Done::Yes(now)) => change.set(&step.path, Entry { base: step.after, now }),
                Ok(Done::Edited) => {
                    result = Ok(Some(step.path.clone()));
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            if let (None, Some((above, _))) = (step.after, step.path.rsplit_once('/')) {
                emptied.insert(above.to_string());
            }
        }
        if let Ok(None) = result {
            self.remove_empty(emptied);
            // If this can't be written, everything is in place and only the next one finds out.
            self.index.commit(intent.place, None, &change)?;
            _ = self.clean_up();
            return Ok(Put::Done { kept: self.kept.take() });
        }
        self.forget(&intent)?;
        Ok(Put::Changed(result?.into_iter().collect()))
    }

    /// Stops in the middle. The directory holds a bit of both then, and that is fine: compared with
    /// the old snapshot, all of it is an edit, and the hub merges it.
    fn forget(&mut self, intent: &Intent) -> Result<()> {
        for (i, step) in intent.steps.iter().enumerate() {
            let known = [self.index.files().get(&step.path).now.map(|now| now.file), step.after];
            let (old, new) = (self.waiting.try_clone()?, self.new.try_clone()?);
            self.rescue(old.as_fd(), &i.to_string(), &step.path, known)?;
            if let Some((dir, name)) = Way::new(new.as_fd()).to(&step.path)? {
                self.rescue(dir, name, &step.path, known)?;
            }
        }
        self.index.commit(self.index.place, None, &Dir::default())?;
        _ = self.clean_up();
        Ok(())
    }

    fn step(&mut self, way: &mut Way, i: usize, to: &Step) -> Result<Done> {
        let before = self.index.files().get(&to.path).now;
        let new = self.new.try_clone()?;
        let mut new = Way::new(new.as_fd());
        if to.after.is_some() && before.is_some() {
            let Some((dir, name)) = way.to(&to.path)? else { return Ok(Done::Edited) };
            let Some((waiting, _)) = new.to(&to.path)? else { return Ok(Done::Edited) };
            crate::step()?;
            let swapped = match disk::swap(waiting, name, dir, name) {
                Err(Errno::NOENT) => return Ok(Done::Edited),
                swapped => swapped?,
            };
            if swapped {
                crate::step()?;
                if !is(waiting, name, before)? {
                    disk::swap(waiting, name, dir, name)?;
                    return Ok(Done::Edited);
                }
                disk::remove(waiting, name)?;
                return Ok(Done::Yes(self.placed(way, i, to)?));
            }
        }
        if before.is_some() && !self.take(way, i, &to.path, before)? {
            return Ok(Done::Edited);
        }
        if to.after.is_some() && !self.place(way, &mut new, to)? {
            return Ok(Done::Edited);
        }
        Ok(Done::Yes(self.placed(way, i, to)?))
    }

    /// How a step looks now that it is done.
    fn placed(&self, way: &mut Way, i: usize, to: &Step) -> Result<Option<Now>> {
        let Some(file) = to.after else { return Ok(None) };
        let Some(made) = self.made.get(i).copied().flatten() else { return Ok(Some(Now { file, stat: None })) };
        if self.is_whole(&to.path) {
            return Ok(Some(Now { file, stat: Some(made) }));
        }
        let there = match way.to(&to.path)? {
            Some((dir, name)) => disk::stat(dir, name)?,
            None => None,
        };
        // Being moved is a change too, for the file system.
        let stat = there.filter(|(what, stat)| *what == What::File(file.kind) && stat.moved(&made)).map(|(_, stat)| stat);
        Ok(Some(Now { file, stat }))
    }

    fn is_whole(&self, path: &str) -> bool {
        self.whole.as_ref().is_some_and(|dir| path.strip_prefix(dir.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }

    /// Takes a file away. False if it is not what we knew to be there: then it stays.
    fn take(&mut self, way: &mut Way, i: usize, path: &str, before: Option<Now>) -> Result<bool> {
        let Some((dir, name)) = way.to(path)? else { return Ok(true) };
        // On a Mac this could be another file, whose name has other capitals.
        if disk::stat(dir, name)?.is_none() {
            return Ok(true);
        }
        let (waiting, old) = (self.waiting.as_fd(), i.to_string());
        crate::step()?;
        match rustix::fs::renameat(dir, name, waiting, &*old) {
            Err(Errno::NOENT) => return Ok(true),
            taken => taken?,
        }
        crate::step()?;
        if !is(waiting, &old, before)? {
            disk::move_to(waiting, &old, dir, name)?;
            return Ok(false);
        }
        disk::remove(waiting, &old)?;
        Ok(true)
    }

    /// Puts a new file where none was. False if somebody's edit is in the way.
    fn place(&mut self, way: &mut Way, new: &mut Way, to: &Step) -> Result<bool> {
        if self.is_whole(&to.path) {
            return Ok(true);
        }
        for (end, _) in to.path.match_indices('/') {
            let above = &to.path[..end];
            let Some((dir, name)) = way.to(above)? else { return Ok(false) };
            if disk::stat(dir, name)?.is_some_and(|(what, _)| what == What::Dir) {
                continue;
            }
            let Some((waiting, _)) = new.to(above)? else { return Ok(false) };
            crate::step()?;
            match disk::move_to(waiting, name, dir, name) {
                Err(Errno::EXIST | Errno::NOTEMPTY) => {}
                moved => {
                    moved?;
                    self.whole = Some(above.into());
                    return Ok(true);
                }
            }
            if !self.clear(way, above)? {
                return Ok(false);
            }
            let Some((dir, name)) = way.to(above)? else { return Ok(false) };
            disk::make_dir(dir, name)?;
        }
        for attempt in 0.. {
            let Some((dir, name)) = way.to(&to.path)? else { return Ok(false) };
            let Some((waiting, _)) = new.to(&to.path)? else { return Ok(false) };
            crate::step()?;
            match disk::move_to(waiting, name, dir, name) {
                Err(Errno::NOENT) => return Ok(false),
                Err(Errno::EXIST) if attempt < 3 => {
                    // Written by somebody in the same moment, but it is what we wanted to write.
                    if disk::read(dir, name).is_ok_and(|found| found.map(|(file, _)| file) == to.after) {
                        return Ok(true);
                    }
                    if !self.clear(way, &to.path)? {
                        return Ok(false);
                    }
                }
                moved => {
                    moved?;
                    break;
                }
            }
        }
        Ok(true)
    }

    /// Gets something out of the way that isn't in any snapshot. What is ignored is kept elsewhere.
    /// False if it is an edit that the hub doesn't know.
    fn clear(&mut self, way: &mut Way, path: &str) -> Result<bool> {
        way.forget();
        let Some((dir, name)) = way.to(path)? else { return Ok(false) };
        // On a Mac it may be there under a name with other capitals.
        let there = disk::list(dir)?.into_iter().filter_map(|(there, what, _)| Some((String::from_utf8(there).ok()?, what)));
        let mut there = there.filter(|(there, _)| fold_name(there) == fold_name(name));
        let Some((real, what)) = there.next() else { return Ok(true) };
        if what == What::Dir {
            if real != name {
                // The same directory, renamed.
                crate::step()?;
                rustix::fs::renameat(dir, &*real, dir, name)?;
                return Ok(true);
            }
            if remove_empty_below(dir, name)? {
                return Ok(true);
            }
        }
        let above = path.strip_suffix(name).unwrap_or_default();
        let real = format!("{above}{real}");
        let unsent = scan::look(self.root, self.index.files(), &EVERYTHING)?.change;
        let is_edit = unsent.edits().iter().any(|(edit, now)| now.is_some() && edit.strip_prefix(&real).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
        if is_edit {
            return Ok(false);
        }
        let to = self.keep(&real)?;
        crate::step()?;
        std::fs::rename(self.root_path.join(&real), &to)?;
        Ok(true)
    }

    /// Removes directories in which nothing is left, but not before everything is in its place:
    /// somebody may be standing in one that is filled again.
    fn remove_empty(&self, mut dirs: BTreeSet<String>) {
        while let Some(path) = dirs.pop_last() {
            let mut way = Way::new(self.root.as_fd());
            if let Ok(Some((dir, name))) = way.to(&path)
                && disk::remove_dir(dir, name)
                && let Some((above, _)) = path.rsplit_once('/')
            {
                dirs.insert(above.into());
            }
        }
    }

    /// Whatever fails to go here only takes space until the next time.
    fn clean_up(&self) -> Result<()> {
        for (dir, keep) in [(&self.waiting, NEW), (&self.new, "")] {
            for (name, ..) in disk::list(dir.as_fd())? {
                let name = String::from_utf8(name)?;
                if name != keep {
                    disk::remove_all(dir.as_fd(), &name)?;
                }
            }
        }
        Ok(())
    }

    // --- After a crash ---

    /// Finishes a move that was cut off. If somebody has edited its files since then, it is
    /// forgotten instead.
    pub fn repair(&mut self) -> Result<Option<PathBuf>> {
        let Some(intent) = self.index.intent.clone() else { return Ok(None) };
        match self.look(&intent) {
            Ok(Some(todo)) => {
                // If it fails again, it has forgotten the intent, and any command may go on.
                if let Ok(Put::Done { kept }) = self.run(intent, &todo) {
                    return Ok(kept);
                }
            }
            _ => self.forget(&intent)?,
        }
        Ok(self.kept.take())
    }

    /// Finds out which steps are still to be done, and brings back what was taken away and never
    /// looked at. `None` if there are edits.
    fn look(&mut self, intent: &Intent) -> Result<Option<Vec<bool>>> {
        let (root, new, old) = (self.root, self.new.try_clone()?, self.waiting.try_clone()?);
        let (mut way, mut new, old) = (Way::new(root.as_fd()), Way::new(new.as_fd()), old.as_fd());
        let mut todo = vec![];
        let mut edited = false;
        for (i, to) in intent.steps.iter().enumerate() {
            let number = i.to_string();
            let before = self.index.files().get(&to.path).now.map(|now| now.file);
            if disk::stat(old, &number)?.is_some()
                && let Some((dir, name)) = way.to(&to.path)?
                && disk::stat(dir, name)?.is_none()
            {
                crate::step()?;
                disk::move_to(old, &number, dir, name)?;
            }
            let there = read_at(&mut way, &to.path)?;
            let ready = read_at(&mut new, &to.path)?;
            if there == to.after {
                if ready.is_some() && ready != before && ready != to.after
                    && let (Some((dir, name)), Some((waiting, _))) = (way.to(&to.path)?, new.to(&to.path)?)
                {
                    // The swap took away an edit. It goes back to where it was.
                    crate::step()?;
                    disk::swap(waiting, name, dir, name)?;
                    edited = true;
                }
            } else {
                edited |= there != before || to.after.is_some() && ready != to.after;
            }
            todo.push(there != to.after);
        }
        Ok((!edited).then_some(todo))
    }

    /// Keeps an edit whose place was taken by a newer one, unless its content is known.
    fn rescue(&mut self, from: BorrowedFd, name: &str, path: &str, known: [Option<FileRef>; 2]) -> Result<()> {
        let file = disk::read(from, name)?.map(|(file, _)| file);
        if file.is_none() || known.contains(&file) {
            return Ok(());
        }
        let to = self.keep(path)?;
        Ok(rustix::fs::renameat(from, name, rustix::fs::CWD, &to)?)
    }

    /// A place for something that nobody else has, outside of the directory.
    fn keep(&mut self, path: &str) -> Result<PathBuf> {
        let all = self.state.join("kept");
        std::fs::create_dir_all(&all)?;
        open_real(&all)?;
        let kept = self.kept.get_or_insert_with(|| all.join(knujia_core::time::now().to_string()));
        let to = kept.join(path);
        std::fs::create_dir_all(to.parent().unwrap_or(kept))?;
        Ok(to)
    }
}

/// Whether what was taken away is what we knew to be there.
fn is(at: BorrowedFd, name: &str, known: Option<Now>) -> Result<bool> {
    let Some(known) = known else { return Ok(false) };
    if let (Some((What::File(kind), stat)), Some(seen)) = (disk::stat(at, name)?, known.stat)
        && kind == known.file.kind
        && seen.moved(&stat)
    {
        return Ok(true);
    }
    Ok(disk::read(at, name)?.is_some_and(|(file, _)| file == known.file))
}

fn read_at(way: &mut Way, path: &str) -> Result<Option<FileRef>> {
    let Some((dir, name)) = way.to(path)? else { return Ok(None) };
    Ok(disk::read(dir, name)?.map(|(file, _)| file))
}

/// Removes a directory that holds nothing but empty directories. Says whether it is gone.
fn remove_empty_below(dir: BorrowedFd, name: &str) -> Result<bool> {
    let Some(inside) = disk::open_dir(dir, name)? else { return Ok(true) };
    for (below, what, _) in disk::list(inside.as_fd())? {
        let Ok(below) = String::from_utf8(below) else { return Ok(false) };
        if what != What::Dir || !remove_empty_below(inside.as_fd(), &below)? {
            return Ok(false);
        }
    }
    crate::step()?;
    Ok(disk::remove_dir(dir, name))
}
