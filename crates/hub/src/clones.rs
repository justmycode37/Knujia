//! What everybody may clone of a public project. It is a repository of its own: it begins with one commit that
//! has everything as it was at the moment the project became public, and goes on with whatever landed since.
//! So what was before, who has written it with which address, and what is sealed was never in it.

use crate::{db, forget};
use crate::outside::outside;
use crate::project::{Project, View};
use crate::rows::Change;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, Entry, FileRef, Kind, Node, Source, Tree};
use knujia_core::{Error, Hash, Result, err, sealed};
use knujia_git::{Ask, Mirror, Open, PART};
use parking_lot::Mutex;
use rustix::fs::{FlockOperation, flock};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// So many changes go into it at once.
const STEP: u32 = 200;
/// How long one answer may take.
const LIMIT: Duration = Duration::from_secs(300);
/// The answers of a project may always have this much room. With more, they may be three times as large as the project.
const ROOM: u64 = if cfg!(test) { 10 << 10 } else { 16 << 20 };
/// Where the names of sealed values are, for whoever has only the code.
const EXAMPLE: &str = ".env.example";

/// Where the repositories of a project for everybody are, and their answers.
pub fn place(dir: &Path, project: &str) -> PathBuf {
    dir.join("open").join(project)
}

pub(crate) struct Clones {
    /// Whoever has the only permit works at the files. Whoever only reads a known answer doesn't need it.
    pub turn: Arc<Semaphore>,
    /// The state that the last one was given.
    open: Mutex<Option<Arc<Open>>>,
    /// The hub ends.
    pub stop: AtomicBool,
}

impl Default for Clones {
    fn default() -> Clones {
        Clones { turn: Arc::new(Semaphore::new(1)), open: Mutex::default(), stop: AtomicBool::new(false) }
    }
}

impl Project {
    /// What somebody who clones gets, if it is known. `since` is the change with which the project became public.
    pub fn known_to_all(&self, since: ChangeId, ask: &Ask) -> Result<Option<File>> {
        let answers = self.read(|view| Ok(self.answers(&begins(view, since)?, view.head()?.hash)))?;
        let open = self.clones.open.lock().clone().filter(|open| open.answers == answers);
        open.map(|open| open.known(ask)).transpose()?.flatten().map(in_use).transpose()
    }

    /// The same if it isn't: brings the repository up to date and asks Git. That takes as long as the project is large.
    ///
    /// `still` fails once it isn't public any more, or since another change. What has been read before that, everybody
    /// may have.
    pub fn told_to_all(&self, since: ChangeId, ask: &Ask, still: &dyn Fn() -> Result<()>, _turn: OwnedSemaphorePermit) -> Result<File> {
        let all = place(&self.dir, &self.file);
        let begins = self.read(|view| begins(view, since))?;
        let repo = all.join(format!("{begins}.git"));
        std::fs::create_dir_all(&all)?;
        let mut mirror = Mirror::open(&repo, "main", None)?;
        let is_the_same = self.read(|view| {
            let Some(c) = view.first::<Change>("WHERE id = ?1", (mirror.last(),))? else { return Ok(mirror.last().0 == 0) };
            Ok(Seen::new(view).tree(c.tree)? == mirror.tree())
        })?;
        if !is_the_same {
            // Made by a hub that saw something else in it.
            std::fs::remove_dir_all(&all)?;
            mirror = Mirror::open(&repo, "main", None)?;
        }
        let owner = self.people()?.into_iter().next().unwrap_or_default();
        loop {
            let added = self.read(|view| {
                let changes: Vec<Change> = view.all("WHERE id >= ?1 AND id > ?2 ORDER BY id LIMIT ?3", (since, mirror.last(), STEP))?;
                still()?;
                let mut seen = Seen::new(view);
                // The next one is told as a difference to this.
                if let Some(last) = view.first::<Change>("WHERE id = ?1", (mirror.last(),))? {
                    seen.tree(last.tree)?;
                }
                let changes = changes.into_iter().map(|c| seen.change(view, c, since, &owner)).collect::<Result<Vec<_>>>()?;
                mirror.add(&changes, &seen.draft)?;
                Ok(changes.len())
            })?;
            if added < STEP as usize {
                break;
            }
        }
        // It has no remote, and only tidies up.
        mirror.exchange()?;
        let head = self.read(|view| view.get_change(mirror.last()))?.hash;
        let open = Arc::new(Open::new(&repo, self.answers(&begins, head))?);
        *self.clones.open.lock() = Some(open.clone());
        for old in std::fs::read_dir(&all)? {
            let old = old?.path();
            if old != repo && old != open.answers {
                std::fs::remove_dir_all(old)?;
            }
        }
        let answer = in_use(open.answer(ask, LIMIT, &self.clones.stop)?)?;
        // Every other question makes another file, so somebody could fill the disk with them.
        let most = 3 * size_of(&repo.join("objects/pack"))? + ROOM;
        let fits = || Ok::<_, Error>(make_room(std::slice::from_ref(&open.answers), most)? && make_room(&all_answers(&self.dir)?, db::size(&self.dir)? / 10)?);
        if fits()? {
            return Ok(answer);
        }
        drop(answer);
        fits()?;
        Err(busy())
    }

    /// The repository that everybody gets, if somebody has asked for it.
    #[cfg(test)]
    pub fn open_to_all(&self) -> PathBuf {
        let all = place(&self.dir, &self.file);
        std::fs::read_dir(&all).unwrap().map(|entry| entry.unwrap().path()).find(|path| path.extension().is_some_and(|end| end == "git")).unwrap()
    }

    fn answers(&self, begins: &str, head: Hash) -> PathBuf {
        place(&self.dir, &self.file).join(format!("{begins}-{head}"))
    }

    /// They may have what was forgotten. `false` if somebody works at them right now.
    pub(crate) fn remove_clones(&self) -> Result<bool> {
        let Ok(_turn) = self.clones.turn.try_acquire() else { return Ok(false) };
        match std::fs::remove_dir_all(place(&self.dir, &self.file)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(true),
        }
    }

    /// Whoever is outside can't get at these files any more when a project is the team's alone again, so they go.
    pub(crate) fn forget_clones(&self) -> Result<()> {
        let all = place(&self.dir, &self.file);
        let Some((people, id)) = self.listed.get().filter(|_| all.exists()) else { return Ok(()) };
        if people.read(|db| Ok(db.query_row("SELECT since IS NOT NULL FROM projects WHERE id = ?1", (id,), |row| row.get(0))?))? {
            return Ok(());
        }
        // Otherwise the next time.
        self.remove_clones().map(drop)
    }
}

/// What the names of a repository and its answers begin with. Once something is forgotten nobody finds the old ones.
fn begins(view: &View, since: ChangeId) -> Result<String> {
    Ok(format!("{since}-{}", forget::last(view)?))
}

pub(crate) fn busy() -> Error {
    err!("busy", "Too many are cloning right now.").status(503).next("Try again in a moment.")
}

/// As long as somebody has this open, it stays. It is also the last one to go.
fn in_use(file: File) -> Result<File> {
    flock(&file, FlockOperation::LockShared)?;
    file.set_modified(SystemTime::now())?;
    Ok(file)
}

/// Where the answers of all projects are.
fn all_answers(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut all = vec![];
    for project in std::fs::read_dir(dir.join("open"))? {
        // Another one may be going away.
        let inside = std::fs::read_dir(project?.path()).into_iter().flatten().flatten().map(|entry| entry.path());
        all.extend(inside.filter(|path| path.extension().is_none()));
    }
    Ok(all)
}

/// Removes the answers that nobody has asked for the longest, until the others are no larger than this. `false`
/// if too many are in use.
fn make_room(dirs: &[PathBuf], most: u64) -> Result<bool> {
    let files = dirs.iter().flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten());
    let mut files: Vec<_> = files.filter_map(|file| file.metadata().ok().and_then(|about| Some((about.modified().ok()?, about.len(), file.path())))).collect();
    files.sort_unstable();
    let mut size: u64 = files.iter().map(|(_, size, _)| size).sum();
    for (_, of_this, path) in files {
        if size <= most {
            break;
        }
        // One that isn't whole yet belongs to whoever writes it.
        let is_free = !path.ends_with(PART) && File::open(&path).is_ok_and(|file| flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok());
        if is_free && std::fs::remove_file(&path).is_ok() {
            size -= of_this;
        }
    }
    Ok(size <= most)
}

fn size_of(dir: &Path) -> Result<u64> {
    std::fs::read_dir(dir)?.map(|file| Ok(file?.metadata()?.len())).sum()
}

/// Trunk as everybody may see it.
struct Seen<'a> {
    draft: Draft<'a>,
    /// What directories become. Most stay the same from one change to the next.
    known: HashMap<Hash, Hash>,
}

impl<'a> Seen<'a> {
    fn new(view: &'a View) -> Seen<'a> {
        Seen { draft: Draft::new(view), known: HashMap::new() }
    }

    fn change(&mut self, view: &View, c: Change, since: ChangeId, owner: &str) -> Result<knujia_git::Change> {
        let c = outside(view, c, since)?;
        Ok(knujia_git::Change {
            id: c.id,
            tree: self.tree(c.tree)?,
            person: view.agent(&c.agent)?.is_none_or(|agent| agent.person),
            // Nobody hears who has made what was there by then.
            author: if c.agent.is_empty() { owner.into() } else { c.agent },
            // It would be a mail address.
            on_behalf_of: None,
            model: c.model,
            at: c.at,
            summary: c.summary,
            why: c.why,
            ruled_out: c.ruled_out,
            // Tasks and reviews are the team's.
            task: None,
            reviewers: vec![],
            origin: None,
        })
    }

    /// A directory without what is sealed, and with the names of what it needs.
    fn tree(&mut self, hash: Hash) -> Result<Hash> {
        if let Some(known) = self.known.get(&hash) {
            return Ok(*known);
        }
        let tree = self.draft.tree(hash)?;
        let (mut entries, mut example) = (vec![], None);
        for entry in tree.entries() {
            let node = match entry.node {
                Node::File(file) if file.kind == Kind::Sealed => {
                    if example.is_none() {
                        example = sealed::example(&self.draft.blob(file.hash)?);
                    }
                    continue;
                }
                Node::Dir(below) => match self.tree(below)? {
                    empty if empty == *EMPTY_TREE => continue,
                    below => Node::Dir(below),
                },
                file => file,
            };
            entries.push(Entry { name: entry.name.clone(), node });
        }
        if let Some(text) = example.filter(|_| !entries.iter().any(|entry| &*entry.name == EXAMPLE)) {
            let hash = self.draft.put_blob(text);
            entries.push(Entry { name: EXAMPLE.into(), node: Node::File(FileRef { kind: Kind::File, hash }) });
        }
        // Most are as they were, and needn't be held in memory.
        let seen = if entries == tree.entries() { hash } else { self.draft.put_tree(Tree::new(entries)) };
        self.known.insert(hash, seen);
        Ok(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_stays_as_long_as_somebody_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_path_buf()];
        let file = |name: &str| dir.path().join(name);
        for (age, name) in ["read", "old", "asked", PART].into_iter().enumerate() {
            std::fs::write(file(name), [0; 100]).unwrap();
            File::options().write(true).open(file(name)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(100 - age as u64)).unwrap();
        }
        let there = || ["read", "old", "asked", PART].map(|name| file(name).exists());
        let read = File::open(file("read")).unwrap();
        flock(&read, FlockOperation::LockShared).unwrap();
        assert!(make_room(&dirs, 400).unwrap());
        assert_eq!(there(), [true; 4]);
        assert!(make_room(&dirs, 300).unwrap());
        assert_eq!(there(), [true, false, true, true]);
        assert!(!make_room(&dirs, 100).unwrap(), "what is left is in use");
        assert_eq!(there(), [true, false, false, true]);
        drop(read);
        assert!(make_room(&dirs, 100).unwrap());
        assert_eq!(there(), [false, false, false, true]);
    }
}
