//! What nobody has to think about: a project stays small, and there is a good copy of it. All of it
//! happens beside the work of others, in small steps, once a day.

use crate::{clones, mirror};
use crate::open::Memory;
use crate::db::{Db, damaged, is_damaged};
use crate::project::{Project, View, chain, select};
use crate::rows::{Change, Row};
use knujia_core::objects::{EMPTY_TREE, Node};
use knujia_core::plug;
use knujia_core::time::{Millis, now, span};
use knujia_core::{Hash, Result, err};
use parking_lot::Mutex;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

const HOUR: Millis = 3_600_000;
const DAY: Millis = 24 * HOUR;
/// How long a call may be made again and still get its first answer. The last one of an agent always may: the hub
/// may have been away since.
const CALLS: Millis = DAY;
/// How long every little state of some work is kept, and not only those that somebody wanted.
pub const CHECKPOINTS: Millis = 14 * DAY;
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
pub(crate) fn backup(dir: &Path, project: &str) -> PathBuf {
    dir.join("backups/projects").join(format!("{project}.db"))
}

/// When the last good copy of a project was made.
pub fn copied(dir: &Path, project: &str) -> Option<Millis> {
    let at = std::fs::metadata(backup(dir, project)).and_then(|m| m.modified()).ok()?;
    Some(at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis))
}

/// Whether a project has no copy of today. A clock that was wrong for a while must not stop this for years.
pub fn is_due(dir: &Path, project: &str) -> bool {
    copied(dir, project).is_none_or(|at| !(0..DAY).contains(&(now() - at)))
}

/// How much room a project takes on the disk: its data, what makes them quick to search, its life in Git, and what
/// everybody may clone. The answers to those who do have a limit of their own, or strangers could fill somebody's room.
/// Its daily copy comes on top, and is only made while there is room for all.
pub fn weight(dir: &Path, project: &str) -> u64 {
    let of = |end| std::fs::metadata(dir.join("projects").join(format!("{project}.{end}"))).map_or(0, |file| file.len());
    let git = mirror::place(dir, project);
    // A history that is still coming in is there as well.
    let git = [&git, &git.with_extension("past"), &git.with_extension("sent")].map(|dir| knujia_git::size(dir));
    let open = std::fs::read_dir(clones::place(dir, project)).into_iter().flatten().flatten().map(|entry| entry.path());
    let open = open.filter(|path| path.extension().is_some_and(|end| end == "git")).map(|repo| knujia_git::size(&repo));
    ["db", "db-wal", "index", "index-wal"].map(of).into_iter().chain(git).chain(open).sum()
}

/// Puts the last good copy next to the project. They change places when the next hub begins, because
/// too many in this one have the project open.
pub fn go_back(dir: &Path, project: &str) -> Result<()> {
    if copied(dir, project).is_none() {
        return Err(err!("not_found", "There is no copy of {project}.").status(409).next("There is one a day after a project has begun."));
    }
    let part = dir.join("projects").join(format!("{project}.part"));
    std::fs::copy(backup(dir, project), &part)?;
    File::open(&part)?.sync_all()?;
    Ok(std::fs::rename(&part, part.with_extension("new"))?)
}

/// Lets every copy that [`go_back`] has put there take its place, before anybody opens a project. What
/// was there goes to `damaged`. The agents' directories have what they were doing, and bring it in
/// again. If the power goes meanwhile, the copy is still there for the next one.
pub fn change_places(dir: &Path) -> Result<()> {
    let files = std::fs::read_dir(dir.join("projects"))?.map(|entry| Ok(entry?.path())).collect::<Result<Vec<_>>>()?;
    for new in files.iter().filter(|file| file.extension().is_some_and(|end| end == "new")) {
        let project = new.file_stem().unwrap_or_default().to_string_lossy();
        let aside = dir.join("damaged").join(format!("{project}-{}", now()));
        std::fs::create_dir_all(&aside)?;
        // The log goes first. The copy must never meet it.
        // The search knows what the copy doesn't, and is made again.
        for end in ["index-wal", "index-shm", "index", "db-wal", "db-shm", "db"] {
            let old = new.with_extension(end);
            if old.exists() {
                std::fs::rename(&old, aside.join(format!("{project}.{end}")))?;
            }
        }
        // Git may know more than the copy. It grows back out of it, and what came before stays.
        _ = std::fs::rename(mirror::place(dir, &project), aside.join("git"));
        _ = std::fs::remove_dir_all(clones::place(dir, &project));
        plug::moment();
        std::fs::rename(new, new.with_extension("db"))?;
    }
    Ok(())
}

/// What [`change_places`] has put aside of a project, in `damaged`.
pub(crate) fn set_aside(dir: &Path, project: &str) -> Vec<String> {
    let names = std::fs::read_dir(dir.join("damaged")).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok());
    names.filter(|name| name.rsplit_once('-').is_some_and(|(of, at)| of == project && at.bytes().all(|c| c.is_ascii_digit()))).collect()
}

/// What the housekeeping of a project knows.
pub struct Care {
    memory: Arc<Memory>,
    /// While it is worked out what can go: objects that came into use meanwhile.
    used: Mutex<Option<Vec<Hash>>>,
}

impl Care {
    /// Whoever wanted to use an object that is there now is gone with the hub before this one, or
    /// sends it again.
    pub fn new(db: &Db, memory: Arc<Memory>) -> Result<Care> {
        let newest = db.read(newest_object)?;
        memory.old.lock().get_or_insert((newest, newest, Instant::now()));
        Ok(Care { memory, used: Mutex::default() })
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
        let mut failing = self.memory.failing.lock();
        match result {
            Ok(()) => _ = failing.remove(what),
            Err(e) => failing.entry(what).or_insert_with(|| (Instant::now(), e.clone())).1 = e.clone(),
        }
    }

    /// When the last good copy was made.
    pub fn copied(&self) -> Option<Millis> {
        copied(&self.dir, &self.file)
    }

    /// Whether something has found the data damaged since the hub began.
    pub fn is_damaged(&self) -> bool {
        self.memory.failing.lock().values().any(|(_, why)| is_damaged(why))
    }

    /// What people should know, because it doesn't get well by itself. The reason is in the log.
    pub fn failing(&self, long: Duration) -> Option<String> {
        let failing = self.memory.failing.lock();
        let for_long = |what| Some(failing.get(what)?.0.elapsed()).filter(|time| *time >= long).map(|time| span(time.as_millis() as Millis));
        let no_copy = for_long("housekeeping").map(|time| format!("This project has had no safety copy for {time}. Ask one of your agents to look into it."));
        // Without another place, only our own repository is behind, and nobody misses anything.
        let elsewhere = || Some((for_long("Git")?, knujia_git::place(&self.policy().mirror.as_ref()?.remote)));
        no_copy.or_else(|| elsewhere().map(|(time, place)| format!("For {time}, nothing new has reached {place}. It keeps trying by itself.")))
    }

    /// Does what is due, once a day: as old as the copy is. `stopped` says that there is no more
    /// time. Everything is done in steps that can be interrupted anywhere, also by `kill -9`.
    pub fn care(&self, stopped: &dyn Fn() -> bool) -> Result<()> {
        self.mirror()?.forget_sent();
        self.forget_clones()?;
        self.clean_up()?;
        if !is_due(&self.dir, &self.file) {
            return Ok(());
        }
        self.forget(now(), stopped)?;
        self.sweep(FRESH, stopped)?;
        self.db.shrink(stopped)?;
        self.back_up(&backup(&self.dir, &self.file), stopped)
    }

    /// Deletes rows that have done what they were for.
    pub fn forget(&self, now: Millis, stopped: &dyn Fn() -> bool) -> Result<()> {
        // The steps of a call are called "<its id>, <which>", and the last one stays with all of them.
        let calls = format!(
            "DELETE FROM calls WHERE (agent, id) IN
             (SELECT agent, c.id FROM calls c JOIN (SELECT agent, id, max(at) AS at FROM calls GROUP BY agent) last USING (agent)
              WHERE c.at < ?1 AND c.at < last.at AND substr(c.id, 1, instr(c.id || ',', ',') - 1) <> substr(last.id, 1, instr(last.id || ',', ',') - 1) LIMIT {STEP})"
        );
        let desks = format!(
            "DELETE FROM desks WHERE (agent, stamp) IN
             (SELECT agent, stamp FROM desks d WHERE at < ?1 AND rowid < (SELECT max(rowid) FROM desks WHERE agent = d.agent) LIMIT {STEP})"
        );
        for (sql, age) in [(calls, CALLS), (desks, DESKS)] {
            // Until there are fewer than it takes at once: while agents work there is always one more.
            while !stopped() && self.write(|tx| tx.run(&sql, (now - age,)))? >= STEP {}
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
            let mut old = self.care.memory.old.lock();
            let old = old.as_mut().expect("it is there since the project was opened");
            if old.2.elapsed() >= fresh {
                *old = (old.1, self.db.read(newest_object)?, Instant::now());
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
            gone => Err(damaged(&[format!("{gone} files or directories are gone")])),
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
                    gone += tx.run("DELETE FROM objects WHERE id = ?1 AND hash NOT IN (SELECT hash FROM forgotten)", (marks.objects[*i].id,))?;
                }
                tx.swept()?;
                Ok(gone)
            })?;
        }
        Ok(swept)
    }

    /// Everything that is wrong with what is there: the file itself, the chain of changes, and every
    /// single object. What isn't there is found by [`Project::sweep`].
    pub fn problems(&self, stopped: &dyn Fn() -> bool) -> Result<Vec<String>> {
        let mut problems = self.read(|view| {
            let mut found: Vec<String> = view.column("PRAGMA quick_check(5)", ())?;
            found.retain(|line| line != "ok");
            let mut before = None;
            view.each(&select::<Change>("ORDER BY id"), |row| {
                let change = Change::read(row)?;
                if change.hash != chain(before, &change)? {
                    found.push(format!("{} is not what it was", change.id));
                }
                before = Some(change.hash);
                Ok(())
            })?;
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
        let problems = self.problems(stopped)?;
        if !problems.is_empty() {
            return Err(damaged(&problems));
        }
        if !stopped() {
            let before = self.read(crate::forget::last)?;
            self.db.copy_to(to)?;
            if self.read(crate::forget::last)? != before {
                crate::forget::remove(to)?;
                return Err(err!("busy", "Something was taken out of the project for good while it was copied.").status(503));
            }
        }
        Ok(())
    }
}

fn newest_object(db: &Connection) -> Result<i64> {
    Ok(db.query_one("SELECT coalesce(max(id), 0) FROM objects", (), |row| row.get(0))?)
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

/// The snapshots that something stands on, as far as they aren't there. Every other table only
/// remembers hashes.
const NAMED_AND_GONE: &str = "SELECT count(*) FROM (
    SELECT tree FROM changes
    UNION SELECT tree FROM workspaces UNION SELECT base_tree FROM workspaces
    UNION SELECT tree FROM checkpoints UNION SELECT base_tree FROM checkpoints
    UNION SELECT tree FROM submissions UNION SELECT base_tree FROM submissions UNION SELECT handed FROM submissions
  ) AS named WHERE tree <> ?1 AND NOT EXISTS (SELECT 1 FROM objects WHERE hash = named.tree AND is_tree)";
