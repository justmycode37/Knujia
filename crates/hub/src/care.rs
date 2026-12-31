//! What nobody has to think about: a project stays small, and there is a good copy of it. All of it
//! happens beside the work of others, in small steps, once a day.

use crate::db::{damaged, is_damaged};
use crate::project::{Project, View, chain};
use crate::rows::Change;
use crate::server::log;
use knujia_core::objects::{EMPTY_TREE, Node};
use knujia_core::plug;
use knujia_core::reply::Reply;
use knujia_core::time::{Millis, ago, now, span};
use knujia_core::{Hash, Result, err, reply};
use parking_lot::Mutex;
use rusqlite::types::ValueRef;
use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HOUR: Millis = 3_600_000;
const DAY: Millis = 24 * HOUR;
/// How long a call may be made again and still get its first answer.
const CALLS: Millis = DAY;
/// How long every little state of some work is kept, and not only those that somebody wanted.
const CHECKPOINTS: Millis = 14 * DAY;
/// How long a directory may come back whose last answer got lost. The last one of an agent always may.
const DESKS: Millis = 7 * DAY;
/// What an agent or a check is just about to use isn't in the tables yet. So nothing is deleted that
/// came in during the last day, as far as this hub has been awake.
const FRESH: Duration = Duration::from_secs(24 * 3600);
/// How long something may fail before people hear of it. A computer in a train is nothing to talk about.
pub const LONG: Duration = Duration::from_secs(3600);
/// So many rows at a time: a few milliseconds in which nobody else can write.
const STEP: usize = 500;

/// Where the copy of a project is.
fn backup(dir: &Path, project: &str) -> PathBuf {
    dir.join("backups/projects").join(format!("{project}.db"))
}

/// When a copy was made.
fn made(copy: &Path) -> Option<Millis> {
    let at = std::fs::metadata(copy).and_then(|m| m.modified()).ok()?;
    Some(at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis))
}

/// Puts the last good copy of a project in its place, while no hub runs. What was there stays next
/// to it. The agents' directories have what they were doing, and bring it in again.
pub fn restore(dir: &Path, project: &str) -> Result<Reply> {
    let copy = backup(dir, project);
    let Some(made) = made(&copy) else {
        return Err(err!("no_copy", "There is no copy of {project}.").status(404).next("There is one a day after a project has begun."));
    };
    let file = dir.join("projects").join(format!("{project}.db"));
    let new = file.with_extension("new");
    std::fs::copy(&copy, &new)?;
    File::open(&new)?.sync_all()?;
    let aside = dir.join("damaged").join(format!("{project}-{}", now()));
    std::fs::create_dir_all(&aside)?;
    // The log goes first. The copy must never meet it.
    // The search knows what the copy doesn't, and is made again.
    for end in ["index-wal", "index-shm", "index", "db-wal", "db-shm", "db"] {
        let old = file.with_extension(end);
        if old.exists() {
            std::fs::rename(&old, aside.join(format!("{project}.{end}")))?;
        }
    }
    // Git may know more than the copy. It grows back out of it.
    _ = std::fs::rename(dir.join("git").join(format!("{project}.git")), aside.join("git"));
    plug::moment();
    std::fs::rename(new, &file)?;
    Ok(reply! { "restored": project, "as_it_was": format!("{} ago", ago(made)), "damaged": aside.display().to_string() })
}

/// Data that aren't what they were, as a person hears of it.
pub struct Damage {
    pub says: String,
    /// Whether there is anything to go back to.
    pub has_copy: bool,
}

pub fn damage(dir: &Path, project: &str) -> Damage {
    let copy = made(&backup(dir, project));
    let from = copy.map_or("There is no copy of it yet.".into(), |at| format!("The last good copy is from {} ago.", ago(at)));
    Damage { says: format!("The data of this project are damaged. {from}"), has_copy: copy.is_some() }
}

/// Where it is noted that a project goes back to its copy as soon as nobody has it open.
pub fn note(projects: &Path, project: &str) -> PathBuf {
    projects.join(format!("{project}.back"))
}

/// Before anybody opens a project: some go back to their copy, and with others the power went in the
/// middle of [`restore`]. Then what was there is aside, and the copy, which was whole before, isn't in
/// its place yet.
pub fn finish_restoring(dir: &Path) -> Result<()> {
    let files = || std::fs::read_dir(dir.join("projects"))?.map(|entry| Ok(entry?.path())).collect::<Result<Vec<_>>>();
    for note in files()?.iter().filter(|file| file.extension().is_some_and(|end| end == "back")) {
        // It goes first, so that nobody loses what they did after they went back.
        std::fs::remove_file(note)?;
        let project = note.file_stem().unwrap_or_default().to_string_lossy();
        // The others don't have to wait for this one. It is still damaged, and people see that.
        if let Err(e) = restore(dir, &project) {
            log(&format!("{project} can't go back to its copy: {}", e.message));
        }
    }
    for new in files()? {
        let file = new.with_extension("db");
        if new.extension().is_some_and(|end| end == "new") && !file.exists() {
            std::fs::rename(new, file)?;
        }
    }
    Ok(())
}

/// What the housekeeping of a project knows.
pub struct Care {
    /// Objects up to this one may go, and up to which one tomorrow.
    old: Mutex<(i64, i64, Instant)>,
    /// How much had been written when it was copied last. A hub that has just begun doesn't know.
    copied: Mutex<Option<u64>>,
    /// While it is worked out what can go: objects that came into use meanwhile.
    used: Mutex<Option<Vec<Hash>>>,
}

impl Care {
    /// `newest` is the newest object. Whoever wanted to use it is gone with the hub before this one,
    /// or sends it again.
    pub fn new(newest: i64) -> Care {
        Care { old: Mutex::new((newest, newest, Instant::now())), copied: Mutex::default(), used: Mutex::default() }
    }

    /// Somebody relies on these from now on.
    pub fn uses(&self, hashes: impl Iterator<Item = Hash>) {
        if let Some(used) = &mut *self.used.lock() {
            used.extend(hashes);
        }
    }
}

impl Project {
    /// How something went that goes on by itself.
    pub fn went(&self, what: &'static str, result: &Result<()>) {
        let mut failing = self.failing.lock();
        match result {
            Ok(()) => _ = failing.remove(what),
            Err(e) => failing.entry(what).or_insert_with(|| (Instant::now(), e.clone())).1 = e.clone(),
        }
    }

    /// Whether something has found the data damaged since the hub began.
    pub fn damage(&self) -> Option<Damage> {
        let is_damaged = self.failing.lock().values().any(|(_, why)| is_damaged(why));
        is_damaged.then(|| damage(&self.dir, &self.name))
    }

    /// What people should know, because it doesn't get well by itself. The reason is in the log.
    pub fn failing(&self, long: Duration) -> Option<String> {
        let failing = self.failing.lock();
        let for_long = |what| Some(failing.get(what)?.0.elapsed()).filter(|time| *time >= long).map(|time| span(time.as_millis() as Millis));
        let no_copy = for_long("housekeeping").map(|time| format!("For {time} no copy of this project could be made, in case something happens to it."));
        no_copy.or_else(|| for_long("Git").map(|time| format!("For {time} the copy in Git has got nothing new. Everything here goes on.")))
    }

    /// Does what is due, once a day: as old as the copy is. `stopped` says that there is no more
    /// time. Everything is done in steps that can be interrupted anywhere, also by `kill -9`.
    pub fn care(&self, stopped: &dyn Fn() -> bool) -> Result<()> {
        let copy = backup(&self.dir, &self.name);
        // A clock that was wrong for a while must not stop this for years.
        if made(&copy).is_some_and(|at| (0..DAY).contains(&(now() - at))) {
            return Ok(());
        }
        self.forget(now(), stopped)?;
        self.sweep(FRESH, stopped)?;
        self.back_up(&copy, stopped)?;
        if !stopped() {
            // Also if nothing has happened, and so it is the one from before.
            File::open(&copy)?.set_modified(SystemTime::now())?;
        }
        Ok(())
    }

    /// Deletes rows that have done what they were for.
    pub fn forget(&self, now: Millis, stopped: &dyn Fn() -> bool) -> Result<()> {
        let calls = format!("DELETE FROM calls WHERE (agent, id) IN (SELECT agent, id FROM calls WHERE at < ?1 LIMIT {STEP})");
        let desks = format!(
            "DELETE FROM desks WHERE (agent, stamp) IN
             (SELECT agent, stamp FROM desks d WHERE at < ?1 AND rowid < (SELECT max(rowid) FROM desks WHERE agent = d.agent) LIMIT {STEP})"
        );
        for (sql, age) in [(calls, CALLS), (desks, DESKS)] {
            while !stopped() && self.write(|tx| tx.run(&sql, (now - age,)))? > 0 {}
        }
        let old: Vec<i64> = self.read(|view| {
            view.column(
                "SELECT k.id FROM checkpoints k JOIN workspaces w ON w.id = k.workspace
                 WHERE k.at < ?1 AND k.id IS NOT w.checkpoint AND NOT (k.by_hand AND w.state IN ('active', 'lost'))",
                (now - CHECKPOINTS,),
            )
        })?;
        for some in old.chunks(STEP / 5).take_while(|_| !stopped()) {
            self.write(|tx| {
                for id in some {
                    // Somebody may have gone back to it meanwhile.
                    if tx.value::<i64>("SELECT 1 FROM workspaces WHERE checkpoint = ?1 AND id = (SELECT workspace FROM checkpoints WHERE id = ?1)", (id,))?.is_none() {
                        // The way back leads past it.
                        tx.run(
                            "UPDATE checkpoints SET parent = (SELECT parent FROM checkpoints WHERE id = ?1)
                             WHERE workspace = (SELECT workspace FROM checkpoints WHERE id = ?1) AND parent = ?1",
                            (id,),
                        )?;
                        tx.run("DELETE FROM checkpoints WHERE id = ?1", (id,))?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Deletes objects that nothing refers to, unless they came in while this hub was awake for less
    /// than `fresh`. Says how many.
    pub fn sweep(&self, fresh: Duration, stopped: &dyn Fn() -> bool) -> Result<usize> {
        let up_to = {
            let mut old = self.care.old.lock();
            if old.2.elapsed() >= fresh {
                *old = (old.1, self.read(newest_object)?, Instant::now());
            }
            old.0
        };
        // Under the lock for writing: whatever is written before is there when it is looked at what
        // is needed, and whatever is written after tells what it uses. Nobody is in between.
        self.write(|_| {
            *self.care.used.lock() = Some(vec![]);
            Ok(())
        })?;
        let swept = self.read(Marks::new).and_then(|marks| match marks.gone {
            0 => self.sweep_unmarked(marks, up_to, stopped),
            // What is below a directory that is gone looks as if nobody needed it.
            gone => Err(damaged(&[are_gone(gone)])),
        });
        *self.care.used.lock() = None;
        self.cache.clear();
        swept
    }

    fn sweep_unmarked(&self, mut marks: Marks, up_to: i64, stopped: &dyn Fn() -> bool) -> Result<usize> {
        let doomed: Vec<usize> = (0..marks.objects.len()).filter(|i| !marks.kept[*i] && marks.objects[*i].id <= up_to).collect();
        let mut swept = 0;
        for some in doomed.chunks(STEP).take_while(|_| !stopped()) {
            swept += self.write(|tx| {
                let used = self.care.used.lock().replace(vec![]).unwrap_or_default();
                // What wasn't there before may be there now.
                marks.others.clear();
                marks.keep(tx, used)?;
                let mut gone = 0;
                for i in some.iter().filter(|i| !marks.kept[**i]) {
                    gone += tx.run("DELETE FROM objects WHERE id = ?1", (marks.objects[*i].id,))?;
                }
                tx.swept()?;
                Ok(gone)
            })?;
        }
        Ok(swept)
    }

    /// Everything that is wrong with what is stored: the file itself, the chain of changes, and
    /// every single object.
    pub fn problems(&self, stopped: &dyn Fn() -> bool) -> Result<Vec<String>> {
        let mut problems = self.read(|view| {
            let mut found: Vec<String> = view.column("PRAGMA quick_check(5)", ())?;
            found.retain(|line| line != "ok");
            let mut before: Option<Change> = None;
            // One after the other, because there may be many.
            while let Some(change) = view.first::<Change>("WHERE id > ?1 ORDER BY id LIMIT 1", (before.as_ref().map_or(0, |c| c.id.0),))? {
                if change.id.0 != before.as_ref().map_or(1, |c| c.id.0 + 1) || change.hash != chain(before.as_ref().map(|c| c.hash), &change)? {
                    found.push(format!("{} is not what it was", change.id));
                }
                before = Some(change);
            }
            let gone = Marks::new(view)?.gone;
            if gone > 0 {
                found.push(are_gone(gone));
            }
            Ok(found)
        })?;
        let mut last = 0;
        while !stopped() {
            // In steps, because what is being read can't be cleaned up.
            let next = self.read(|view| {
                let ids: Vec<i64> = view.column("SELECT id FROM objects WHERE id > ?1 ORDER BY id LIMIT ?2", (last, STEP as i64))?;
                problems.extend(ids.iter().filter(|id| view.check(**id).is_err()).map(|id| format!("object {id} is broken")));
                Ok(ids.last().copied())
            })?;
            match next {
                Some(id) => last = id,
                None => break,
            }
        }
        Ok(problems)
    }

    /// Makes sure that everything is fine, and copies it. The copy before stays if it isn't.
    pub fn back_up(&self, to: &Path, stopped: &dyn Fn() -> bool) -> Result<()> {
        let written = self.db.written();
        if *self.care.copied.lock() == Some(written) && to.exists() {
            return Ok(());
        }
        let problems = self.problems(stopped)?;
        if !problems.is_empty() {
            return Err(damaged(&problems));
        }
        if !stopped() {
            self.db.copy_to(to)?;
            *self.care.copied.lock() = Some(written);
        }
        Ok(())
    }
}

fn newest_object(view: &View) -> Result<i64> {
    Ok(view.value::<Option<i64>>("SELECT max(id) FROM objects", ())?.flatten().unwrap_or(0))
}

#[derive(Clone, Copy)]
struct Object {
    /// The beginning of its hash. If two have the same one, both stay.
    key: u64,
    id: i64,
    is_tree: bool,
}

/// Which objects are still needed. It keeps a few bytes for each, because there may be millions.
struct Marks {
    /// All there were at the beginning, by their keys.
    objects: Vec<Object>,
    kept: Vec<bool>,
    /// Hashes of nothing, and of what has come in since.
    others: HashSet<Hash>,
    /// How many are missing: of those that work and trunk stand on, and below any directory.
    gone: usize,
}

fn key(hash: Hash) -> u64 {
    u64::from_be_bytes(hash.0[..8].try_into().expect("a hash is longer than that"))
}

impl Marks {
    fn new(view: &View) -> Result<Marks> {
        let mut objects = vec![];
        view.each("SELECT hash, id, is_tree FROM objects", |row| {
            objects.push(Object { key: key(row.get(0)?), id: row.get(1)?, is_tree: row.get(2)? });
            Ok(())
        })?;
        objects.sort_unstable_by_key(|o| o.key);
        let gone = view.value::<i64>(NAMED_AND_GONE, (*EMPTY_TREE,))?.unwrap_or(0) as usize;
        let mut marks = Marks { kept: vec![false; objects.len()], objects, others: HashSet::new(), gone };
        // Every hash that stands anywhere counts, whatever it is there for. So nobody who adds a
        // table can forget to say so here.
        let tables: Vec<String> = view.column("SELECT name FROM sqlite_schema WHERE type = 'table' AND name <> 'objects' AND sql NOT LIKE 'CREATE VIRTUAL%'", ())?;
        for table in tables {
            let mut found = vec![];
            view.each(&format!("SELECT * FROM \"{table}\""), |row| {
                for i in 0.. {
                    match row.get_ref(i) {
                        Ok(ValueRef::Blob(data)) => found.extend(<[u8; 32]>::try_from(data).map(Hash)),
                        Ok(ValueRef::Text(text)) => hashes_in(text, &mut found),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                if found.len() > 10_000 {
                    marks.keep(view, std::mem::take(&mut found))?;
                }
                Ok(())
            })?;
            marks.keep(view, found)?;
        }
        Ok(marks)
    }

    /// Keeps these and everything below them.
    fn keep(&mut self, view: &View, mut todo: Vec<Hash>) -> Result<()> {
        while let Some(hash) = todo.pop() {
            let at = self.objects.partition_point(|o| o.key < key(hash));
            let same = self.objects[at..].iter().take_while(|o| o.key == key(hash)).count();
            let is_new = if same == 0 { self.others.insert(hash) } else { !self.kept[at] };
            self.kept[at..at + same].fill(true);
            if !is_new || same > 0 && !self.objects[at..at + same].iter().any(|o| o.is_tree) {
                continue;
            }
            for entry in view.stored_tree(hash)?.iter().flat_map(|tree| tree.entries()) {
                let (Node::Dir(below) | Node::File(knujia_core::objects::FileRef { hash: below, .. })) = entry.node;
                if self.others.contains(&below) {
                    continue;
                }
                let at = self.objects.partition_point(|o| o.key < key(below));
                if self.objects.get(at).is_none_or(|o| o.key != key(below)) && !view.has(below, matches!(entry.node, Node::Dir(_)))? {
                    self.gone += 1;
                }
                todo.push(below);
            }
        }
        Ok(())
    }
}

/// Hashes in a text, such as JSON.
fn hashes_in(text: &[u8], found: &mut Vec<Hash>) {
    for word in text.split(|c| !c.is_ascii_hexdigit()).filter(|word| word.len() == 64) {
        found.extend(std::str::from_utf8(word).ok().and_then(|word| word.parse::<Hash>().ok()));
    }
}

fn are_gone(count: usize) -> String {
    format!("{count} files or directories are gone")
}

/// The snapshots that something stands on, as far as they aren't there. Every other table only
/// remembers hashes.
const NAMED_AND_GONE: &str = "SELECT count(*) FROM (
    SELECT tree FROM changes
    UNION SELECT tree FROM workspaces UNION SELECT base_tree FROM workspaces
    UNION SELECT tree FROM checkpoints UNION SELECT base_tree FROM checkpoints
    UNION SELECT tree FROM submissions UNION SELECT base_tree FROM submissions UNION SELECT handed FROM submissions
  ) AS named WHERE tree <> ?1 AND NOT EXISTS (SELECT 1 FROM objects WHERE hash = named.tree AND is_tree)";
