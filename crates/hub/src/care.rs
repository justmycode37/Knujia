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
use rusqlite::{Connection, OptionalExtension};
use rusqlite::types::ValueRef;
use std::collections::{HashMap, HashSet};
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
        if stopped() {
            return Ok(());
        }
        if !self.forget_calls(now, stopped)? {
            return Ok(());
        }
        if !self.forget_desks(now, stopped)? {
            return Ok(());
        }
        self.forget_checkpoints(now, stopped)
    }

    /// Deletes expired calls in a single pass over the covering `calls_at` index, keeping the last
    /// call of every agent together with all of its steps (`"<id>, <which>"`). Returns `false` if stopped.
    fn forget_calls(&self, now: Millis, stopped: &dyn Fn() -> bool) -> Result<bool> {
        let cutoff = now - CALLS;
        let (agents, doomed) = self.db.read(|db| {
            let mut agents: Vec<String> = Vec::new();
            let mut by_agent: HashMap<String, usize> = HashMap::new();
            // Per agent: (newest `at`, base call ids present at that `at`, whether seen in `at >= cutoff`).
            let mut last: Vec<(Millis, HashSet<String>, bool)> = Vec::new();
            let mut old: Vec<(usize, String, Millis)> = Vec::new();

            {
                let mut stmt = db.prepare_cached(OLD_CALLS_SQL)?;
                let mut rows = stmt.query((cutoff,))?;
                while let Some(row) = rows.next()? {
                    let agent = row.get_ref(0)?.as_str()?;
                    let id: String = row.get(1)?;
                    let at: Millis = row.get(2)?;
                    let base = call_base(&id);
                    let idx = match by_agent.get(agent) {
                        Some(&idx) => {
                            let (max_at, bases, _) = &mut last[idx];
                            if at > *max_at {
                                *max_at = at;
                                bases.clear();
                                bases.insert(base.to_owned());
                            } else if at == *max_at && !bases.contains(base) {
                                bases.insert(base.to_owned());
                            }
                            idx
                        }
                        None => {
                            let idx = agents.len();
                            agents.push(agent.to_owned());
                            by_agent.insert(agent.to_owned(), idx);
                            let mut bases = HashSet::with_capacity(1);
                            bases.insert(base.to_owned());
                            last.push((at, bases, false));
                            idx
                        }
                    };
                    old.push((idx, id, at));
                }
            }
            if old.is_empty() {
                return Ok((agents, old));
            }

            // Scan fresh calls newest-first on the covering index; stop once every agent with old
            // calls has had its newest fresh timestamp (and all same-ms ties) resolved.
            let mut fresh_found = 0usize;
            let mut min_fresh_at = Millis::MAX;
            {
                let mut stmt = db.prepare_cached(FRESH_CALLS_DESC_SQL)?;
                let mut rows = stmt.query((cutoff,))?;
                while let Some(row) = rows.next()? {
                    let at: Millis = row.get(2)?;
                    if fresh_found == last.len() && at < min_fresh_at {
                        break;
                    }
                    let agent = row.get_ref(0)?.as_str()?;
                    let Some(&idx) = by_agent.get(agent) else { continue };
                    let id = row.get_ref(1)?.as_str()?;
                    let base = call_base(id);
                    let (max_at, bases, is_fresh) = &mut last[idx];
                    if !*is_fresh {
                        *is_fresh = true;
                        *max_at = at;
                        bases.clear();
                        bases.insert(base.to_owned());
                        fresh_found += 1;
                        min_fresh_at = at;
                    } else if at == *max_at && !bases.contains(base) {
                        bases.insert(base.to_owned());
                    }
                }
            }

            old.retain(|(idx, id, at)| {
                let (max_at, bases, _) = &last[*idx];
                *at < *max_at && !bases.contains(call_base(id))
            });
            // Deleting in PRIMARY KEY (agent, id) order keeps every 500-row chunk on contiguous leaf
            // pages of the WITHOUT ROWID `calls` table instead of dirtying the whole table per chunk.
            old.sort_unstable_by(|a, b| agents[a.0].cmp(&agents[b.0]).then_with(|| a.1.cmp(&b.1)));
            Ok((agents, old))
        })?;

        for some in doomed.chunks(STEP) {
            if stopped() {
                return Ok(false);
            }
            self.write_db(|db| {
                let mut del = db.prepare_cached(DELETE_CALL_SQL)?;
                for (agent, id, at) in some {
                    del.execute((&agents[*agent], id, at))?;
                }
                Ok(())
            })?;
        }
        Ok(true)
    }

    /// Deletes expired desks in O(D), keeping each agent's newest `rowid` and guarding against
    /// concurrent `INSERT OR REPLACE` via `AND rowid = ?3`. Returns `false` if stopped.
    fn forget_desks(&self, now: Millis, stopped: &dyn Fn() -> bool) -> Result<bool> {
        let cutoff = now - DESKS;
        let (agents, doomed) = self.db.read(|db| {
            let mut agents: Vec<String> = Vec::new();
            let mut by_agent: HashMap<String, usize> = HashMap::new();
            let mut old: Vec<(usize, i64, i64)> = Vec::new();

            {
                let mut stmt = db.prepare_cached(OLD_DESKS_SQL)?;
                let mut rows = stmt.query((cutoff,))?;
                while let Some(row) = rows.next()? {
                    let agent = row.get_ref(0)?.as_str()?;
                    let stamp: i64 = row.get(1)?;
                    let rowid: i64 = row.get(2)?;
                    let idx = match by_agent.get(agent) {
                        Some(&idx) => idx,
                        None => {
                            let idx = agents.len();
                            agents.push(agent.to_owned());
                            by_agent.insert(agent.to_owned(), idx);
                            idx
                        }
                    };
                    old.push((idx, stamp, rowid));
                }
            }
            if old.is_empty() {
                return Ok((agents, old));
            }

            let mut max_rowids = vec![i64::MIN; agents.len()];
            {
                let mut stmt = db.prepare_cached(MAX_DESK_ROWID_SQL)?;
                let mut rows = stmt.query(())?;
                while let Some(row) = rows.next()? {
                    let agent = row.get_ref(0)?.as_str()?;
                    if let Some(&idx) = by_agent.get(agent) {
                        max_rowids[idx] = row.get(1)?;
                    }
                }
            }

            old.retain(|&(idx, _, rowid)| rowid < max_rowids[idx]);
            old.sort_unstable_by_key(|&(_, _, rowid)| rowid);
            Ok((agents, old))
        })?;

        for some in doomed.chunks(STEP) {
            if stopped() {
                return Ok(false);
            }
            self.write_db(|db| {
                let mut del = db.prepare_cached(DELETE_DESK_SQL)?;
                for &(agent, stamp, rowid) in some {
                    del.execute((&agents[agent], stamp, rowid))?;
                }
                Ok(())
            })?;
        }
        Ok(true)
    }

    fn forget_checkpoints(&self, now: Millis, stopped: &dyn Fn() -> bool) -> Result<()> {
        let old: Vec<(i64, i64)> = self.read(|view| view.rows(OLD_CHECKPOINTS_SQL, (now - CHECKPOINTS,)))?;
        let mut by_workspace: Vec<(i64, Vec<i64>)> = vec![];
        for (workspace, id) in old {
            match by_workspace.last_mut() {
                Some((w, ids)) if *w == workspace => ids.push(id),
                _ => by_workspace.push((workspace, vec![id])),
            }
        }
        for (workspace, ids) in by_workspace {
            if !self.forget_workspace_checkpoints(workspace, ids, stopped)? {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Relinks surviving children past expired checkpoints of one workspace in O(M) using an
    /// in-memory parent/children map and chunked PK updates/deletes. Returns `false` if stopped.
    fn forget_workspace_checkpoints(&self, workspace: i64, mut ids: Vec<i64>, stopped: &dyn Fn() -> bool) -> Result<bool> {
        let Some((initial_checkpoint, initial_updated, mut parents, mut children, mut max_seen_id)) = self.db.read(|db| {
            let Some((checkpoint, state, updated)) = db
                .prepare_cached(WORKSPACE_STATE_SQL)?
                .query_row((workspace,), |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, String>(1)?, row.get::<_, Millis>(2)?)))
                .optional()?
            else {
                return Ok(None);
            };
            let protect_by_hand = matches!(state.as_str(), "active" | "lost");
            let mut parents: HashMap<i64, Option<i64>> = HashMap::with_capacity(ids.len());
            let mut children: HashMap<i64, Kids> = HashMap::with_capacity(ids.len());
            let mut kept_by_hand: HashSet<i64> = HashSet::new();
            let mut max_seen_id = 0i64;
            {
                let mut stmt = db.prepare_cached(WORKSPACE_CHECKPOINTS_SQL)?;
                let mut rows = stmt.query((workspace,))?;
                while let Some(row) = rows.next()? {
                    let id: i64 = row.get(0)?;
                    let parent: Option<i64> = row.get(1)?;
                    let by_hand: bool = row.get(2)?;
                    max_seen_id = id;
                    parents.insert(id, parent);
                    if let Some(p) = parent {
                        add_child(&mut children, p, id);
                    }
                    if protect_by_hand && by_hand {
                        kept_by_hand.insert(id);
                    }
                }
            }
            ids.retain(|id| Some(*id) != checkpoint && parents.contains_key(id) && !kept_by_hand.contains(id));
            Ok(Some((checkpoint, updated, parents, children, max_seen_id)))
        })?
        else {
            return Ok(true);
        };

        let mut workspace_mutated = false;
        let mut to_delete: Vec<i64> = Vec::with_capacity(STEP / 5);
        let mut deleting: HashSet<i64> = HashSet::with_capacity(STEP / 5);
        let mut resolved: HashMap<i64, Option<i64>> = HashMap::with_capacity(STEP / 5);
        let mut updates: Vec<(i64, Option<i64>)> = Vec::new();
        for some in ids.chunks(STEP / 5) {
            if stopped() {
                return Ok(false);
            }
            self.write_db(|db| {
                let Some((current_checkpoint, state, updated)) = db
                    .prepare_cached(WORKSPACE_STATE_SQL)?
                    .query_row((workspace,), |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, String>(1)?, row.get::<_, Millis>(2)?)))
                    .optional()?
                else {
                    return Ok(());
                };
                // Because `ids` are deleted in ascending `id` order, `max_seen_id` still exists before
                // each chunk runs, so any concurrent `INSERT INTO checkpoints` receives `id > max_seen_id`.
                let mut saw_new = false;
                {
                    let mut stmt = db.prepare_cached(NEW_CHECKPOINTS_SQL)?;
                    let mut rows = stmt.query((workspace, max_seen_id))?;
                    while let Some(row) = rows.next()? {
                        let id: i64 = row.get(0)?;
                        let parent: Option<i64> = row.get(1)?;
                        saw_new = true;
                        parents.insert(id, parent);
                        if let Some(p) = parent {
                            add_child(&mut children, p, id);
                        }
                        if id > max_seen_id {
                            max_seen_id = id;
                        }
                    }
                }
                if current_checkpoint != initial_checkpoint || updated != initial_updated || saw_new {
                    workspace_mutated = true;
                }
                let check_by_hand = workspace_mutated && matches!(state.as_str(), "active" | "lost");

                to_delete.clear();
                if check_by_hand {
                    let mut by_hand_stmt = db.prepare_cached(CHECKPOINT_BY_HAND_SQL)?;
                    for &id in some {
                        if Some(id) == current_checkpoint || !parents.contains_key(&id) {
                            continue;
                        }
                        if by_hand_stmt.query_row((id,), |row| row.get::<_, bool>(0)).optional()? == Some(true) {
                            continue;
                        }
                        to_delete.push(id);
                    }
                } else {
                    for &id in some {
                        if Some(id) != current_checkpoint && parents.contains_key(&id) {
                            to_delete.push(id);
                        }
                    }
                }
                if to_delete.is_empty() {
                    return Ok(());
                }

                deleting.clear();
                deleting.extend(to_delete.iter().copied());
                resolved.clear();
                updates.clear();
                for &k in &to_delete {
                    let Some(kids) = children.get(&k) else { continue };
                    let mut ancestor: Option<Option<i64>> = None;
                    for &child in kids.as_slice() {
                        if deleting.contains(&child) || !parents.contains_key(&child) {
                            continue;
                        }
                        let anc = *ancestor.get_or_insert_with(|| resolve_ancestor(k, &parents, &deleting, &mut resolved));
                        updates.push((child, anc.filter(|&p| p != child)));
                    }
                }

                if !updates.is_empty() {
                    let mut relink = db.prepare_cached(RELINK_CHECKPOINT_SQL)?;
                    for &(child, new_parent) in &updates {
                        relink.execute((new_parent, child))?;
                    }
                }
                {
                    let mut del = db.prepare_cached(DELETE_CHECKPOINT_SQL)?;
                    for &id in &to_delete {
                        del.execute((id,))?;
                    }
                }

                for &(child, new_parent) in &updates {
                    parents.insert(child, new_parent);
                    if let Some(p) = new_parent {
                        add_child(&mut children, p, child);
                    }
                }
                for &id in &to_delete {
                    parents.remove(&id);
                    children.remove(&id);
                }
                Ok(())
            })?;
        }
        Ok(true)
    }

    /// Runs a write transaction directly on the SQLite connection so tight chunk loops can prepare
    /// a statement once per transaction while preserving `is_ready()` and `bell` semantics.
    fn write_db<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut changed = false;
        let result = self.db.write_then(
            || self.memory.is_ready(),
            |db| {
                let before = db.total_changes();
                let out = f(db)?;
                changed = db.total_changes() != before;
                Ok(out)
            },
            |out| out,
        )?;
        if changed {
            self.memory.bell.ring(std::iter::empty());
        }
        Ok(result)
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

/// Inline single-child storage avoids allocating a heap `Vec` for nearly every linear checkpoint.
enum Kids {
    One(i64),
    Many(Vec<i64>),
}

impl Kids {
    fn as_slice(&self) -> &[i64] {
        match self {
            Kids::One(id) => std::slice::from_ref(id),
            Kids::Many(ids) => ids,
        }
    }
}

fn add_child(children: &mut HashMap<i64, Kids>, parent: i64, child: i64) {
    match children.get_mut(&parent) {
        None => {
            children.insert(parent, Kids::One(child));
        }
        Some(slot) => match slot {
            Kids::One(first) => *slot = Kids::Many(vec![*first, child]),
            Kids::Many(list) => list.push(child),
        },
    }
}

/// Walks `parent` upward from `start` to the nearest ancestor outside `deleting`, caching every
/// visited node and breaking cycles cleanly to `None`.
fn resolve_ancestor(start: i64, parents: &HashMap<i64, Option<i64>>, deleting: &HashSet<i64>, resolved: &mut HashMap<i64, Option<i64>>) -> Option<i64> {
    let mut cur = Some(start);
    let mut path = Vec::new();
    let ancestor = loop {
        match cur {
            None => break None,
            Some(id) if !deleting.contains(&id) => break Some(id),
            Some(id) => {
                if let Some(&cached) = resolved.get(&id) {
                    break cached;
                }
                // Sentinel marks `id` as currently on the path so any cycle inside `deleting` ends at `None`.
                resolved.insert(id, None);
                path.push(id);
                cur = parents.get(&id).copied().flatten();
            }
        }
    };
    for id in path {
        resolved.insert(id, ancestor);
    }
    ancestor
}

/// The base id of a call whose steps are named `"<id>, <which>"`.
fn call_base(id: &str) -> &str {
    id.split(',').next().unwrap_or(id)
}

const OLD_CALLS_SQL: &str = "SELECT agent, id, at FROM calls INDEXED BY calls_at WHERE at < ?1";
const FRESH_CALLS_DESC_SQL: &str = "SELECT agent, id, at FROM calls INDEXED BY calls_at WHERE at >= ?1 ORDER BY at DESC";
const DELETE_CALL_SQL: &str = "DELETE FROM calls WHERE agent = ?1 AND id = ?2 AND at = ?3";

const OLD_DESKS_SQL: &str = "SELECT agent, stamp, rowid FROM desks INDEXED BY desks_at WHERE at < ?1";
const MAX_DESK_ROWID_SQL: &str = "SELECT agent, max(rowid) FROM desks GROUP BY agent";
const DELETE_DESK_SQL: &str = "DELETE FROM desks WHERE agent = ?1 AND stamp = ?2 AND rowid = ?3";

const OLD_CHECKPOINTS_SQL: &str = "SELECT k.workspace, k.id FROM checkpoints k JOIN workspaces w ON w.id = k.workspace
    WHERE k.at < ?1 AND k.id IS NOT w.checkpoint AND NOT (k.by_hand AND w.state IN ('active', 'lost'))
    ORDER BY k.workspace, k.id";
const WORKSPACE_STATE_SQL: &str = "SELECT checkpoint, state, updated FROM workspaces WHERE id = ?1";
const WORKSPACE_CHECKPOINTS_SQL: &str = "SELECT id, parent, by_hand FROM checkpoints WHERE workspace = ?1 ORDER BY id";
const NEW_CHECKPOINTS_SQL: &str = "SELECT id, parent FROM checkpoints WHERE workspace = ?1 AND id > ?2 ORDER BY id";
const CHECKPOINT_BY_HAND_SQL: &str = "SELECT by_hand FROM checkpoints WHERE id = ?1";
const RELINK_CHECKPOINT_SQL: &str = "UPDATE checkpoints SET parent = ?1 WHERE id = ?2";
const DELETE_CHECKPOINT_SQL: &str = "DELETE FROM checkpoints WHERE id = ?1";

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, HashMap};

    const NOW: Millis = 1_000_000_000_000;

    fn temp_project() -> (tempfile::TempDir, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        (dir, project)
    }

    fn add_workspace(tx: &crate::project::Tx, id: i64, agent: &str, state: &str, checkpoint: Option<i64>) {
        tx.run(
            "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, checkpoint, note, conflicts, at, updated)
             VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5, '', '[]', 1, 1)",
            (id, agent, state, *EMPTY_TREE, checkpoint),
        )
        .unwrap();
    }

    fn add_checkpoint(tx: &crate::project::Tx, id: i64, workspace: i64, parent: Option<i64>, by_hand: bool, at: Millis) {
        tx.run(
            "INSERT INTO checkpoints (id, workspace, parent, base, base_tree, tree, conflicts, note, by_hand, at)
             VALUES (?1, ?2, ?3, 1, ?4, ?4, '[]', '', ?5, ?6)",
            (id, workspace, parent, *EMPTY_TREE, by_hand, at),
        )
        .unwrap();
    }

    fn checkpoint_parents(project: &Project, workspace: i64) -> BTreeMap<i64, Option<i64>> {
        project
            .read(|view| view.rows::<(i64, Option<i64>)>("SELECT id, parent FROM checkpoints WHERE workspace = ?1 ORDER BY id", (workspace,)))
            .unwrap()
            .into_iter()
            .collect()
    }

    /// Reference oracle simulating single-row deletion and relinking of expired checkpoints.
    fn reference_relink(rows: &[(i64, Option<i64>, bool, Millis)], state: &str, active: Option<i64>, cutoff: Millis) -> BTreeMap<i64, Option<i64>> {
        let mut parents: BTreeMap<i64, Option<i64>> = rows.iter().map(|&(id, parent, _, _)| (id, parent)).collect();
        let protected = matches!(state, "active" | "lost");
        let expired: Vec<i64> = rows
            .iter()
            .filter(|&&(id, _, by_hand, at)| at < cutoff && Some(id) != active && !(by_hand && protected))
            .map(|&(id, ..)| id)
            .collect();
        for id in expired {
            let parent = parents.remove(&id).flatten();
            for p in parents.values_mut() {
                if *p == Some(id) {
                    *p = parent;
                }
            }
        }
        parents
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() as usize) % bound
        }
    }

    #[test]
    fn forget_relinks_linear_branching_and_multi_workspace_checkpoints() {
        let (_dir, project) = temp_project();
        let old = NOW - CHECKPOINTS - 10_000;
        let fresh = NOW - 1_000;

        project
            .write(|tx| {
                // W1 (active): linear chain + undo branches + root auto-checkpoint + by_hand + fresh + w.checkpoint.
                //   1 (auto, old, root)
                //     <- 2 (auto, old)
                //       <- 3 (by_hand, old)
                //         <- 4 (auto, old)
                //           <- 5 (auto, old) <- 6 (auto, fresh)          [branch A]
                //           <- 7 (auto, old) <- 8 (by_hand, old)         [branch B]
                //       <- 9 (auto, old) <- 10 (auto, old, w.checkpoint) [branch C off expired 2]
                add_workspace(tx, 1, "ann", "active", Some(10));
                add_checkpoint(tx, 1, 1, None, false, old);
                add_checkpoint(tx, 2, 1, Some(1), false, old);
                add_checkpoint(tx, 3, 1, Some(2), true, old);
                add_checkpoint(tx, 4, 1, Some(3), false, old);
                add_checkpoint(tx, 5, 1, Some(4), false, old);
                add_checkpoint(tx, 6, 1, Some(5), false, fresh);
                add_checkpoint(tx, 7, 1, Some(4), false, old);
                add_checkpoint(tx, 8, 1, Some(7), true, old);
                add_checkpoint(tx, 9, 1, Some(2), false, old);
                add_checkpoint(tx, 10, 1, Some(9), false, old);

                // W2 (lost): by_hand checkpoints stay just like active.
                add_workspace(tx, 2, "ben", "lost", Some(13));
                add_checkpoint(tx, 11, 2, None, true, old);
                add_checkpoint(tx, 12, 2, Some(11), false, old);
                add_checkpoint(tx, 13, 2, Some(12), false, old);

                // W3 (closed): even by_hand old checkpoints go, except w.checkpoint.
                add_workspace(tx, 3, "cid", "closed", Some(16));
                add_checkpoint(tx, 14, 3, None, true, old);
                add_checkpoint(tx, 15, 3, Some(14), true, old);
                add_checkpoint(tx, 16, 3, Some(15), false, old);

                // W4 (landed): even by_hand old checkpoints go; fresh ones stay and relink past deleted.
                add_workspace(tx, 4, "dan", "landed", Some(19));
                add_checkpoint(tx, 17, 4, None, true, old);
                add_checkpoint(tx, 18, 4, Some(17), false, fresh);
                add_checkpoint(tx, 19, 4, Some(18), true, old);
                Ok(())
            })
            .unwrap();

        project.forget(NOW, &|| false).unwrap();

        assert_eq!(
            checkpoint_parents(&project, 1),
            BTreeMap::from([(3, None), (6, Some(3)), (8, Some(3)), (10, None)])
        );
        assert_eq!(checkpoint_parents(&project, 2), BTreeMap::from([(11, None), (13, Some(11))]));
        assert_eq!(checkpoint_parents(&project, 3), BTreeMap::from([(16, None)]));
        assert_eq!(checkpoint_parents(&project, 4), BTreeMap::from([(18, None), (19, Some(18))]));
    }

    #[test]
    fn forget_matches_reference_model_on_random_checkpoint_graphs() {
        let seed = 0x5EED_CAFE_1234_ABCDu64;
        let mut rng = Rng(seed);
        let states = ["active", "lost", "closed", "landed"];
        let cutoff = NOW - CHECKPOINTS;

        for trial in 0..20 {
            let (_dir, project) = temp_project();
            let mut next_id = 1i64;
            let mut expected: Vec<(i64, BTreeMap<i64, Option<i64>>)> = vec![];

            project
                .write(|tx| {
                    let workspaces = 1 + rng.below(4);
                    for w in 1..=(workspaces as i64) {
                        let state = states[rng.below(states.len())];
                        // First workspace in some trials crosses STEP / 5 = 100 chunk boundary.
                        let count = if w == 1 && trial % 3 == 0 { 220 + rng.below(40) } else { 15 + rng.below(45) };
                        let mut rows: Vec<(i64, Option<i64>, bool, Millis)> = Vec::with_capacity(count);
                        for i in 0..count {
                            let id = next_id;
                            next_id += 1;
                            let parent = if i == 0 || rng.below(20) == 0 {
                                None
                            } else if rng.below(4) == 0 {
                                Some(rows[rng.below(i)].0)
                            } else {
                                Some(rows[i - 1].0)
                            };
                            let by_hand = rng.below(6) == 0;
                            let at = if rng.below(5) == 0 { cutoff + (rng.below(10_000) as i64) } else { cutoff - 1 - (rng.below(10_000) as i64) };
                            rows.push((id, parent, by_hand, at));
                        }
                        let active = if rng.below(10) == 0 { None } else { Some(rows[rng.below(rows.len())].0) };
                        add_workspace(tx, w, &format!("a{w}"), state, active);
                        for &(id, parent, by_hand, at) in &rows {
                            add_checkpoint(tx, id, w, parent, by_hand, at);
                        }
                        expected.push((w, reference_relink(&rows, state, active, cutoff)));
                    }
                    Ok(())
                })
                .unwrap();

            project.forget(NOW, &|| false).unwrap();

            for (w, want) in expected {
                let got = checkpoint_parents(&project, w);
                assert_eq!(got, want, "seed={seed:#x} trial={trial} workspace={w}");
            }
        }
    }

    #[test]
    fn forget_handles_concurrent_undo_and_new_checkpoint_on_deleted_parent() {
        let (_dir, project) = temp_project();
        let old = NOW - CHECKPOINTS - 10_000;
        let fresh = NOW - 1_000;

        project
            .write(|tx| {
                // W1: 1 (by_hand), 2..=160 (auto, old), 161 (w.checkpoint).
                // Chunk 0 deletes 2..=101 (100 rows); Chunk 1 deletes 102..=160.
                add_workspace(tx, 1, "ann", "active", Some(161));
                add_checkpoint(tx, 1, 1, None, true, old);
                for id in 2..=161 {
                    add_checkpoint(tx, id, 1, Some(id - 1), false, old);
                }

                // W2: 201 (by_hand), 202..=360 (auto, old), 361 (w.checkpoint).
                add_workspace(tx, 2, "ben", "active", Some(361));
                add_checkpoint(tx, 201, 2, None, true, old);
                for id in 202..=361 {
                    add_checkpoint(tx, id, 2, Some(id - 1), false, old);
                }

                // W3: 401 (by_hand), 402..=560 (auto, old), 561 (w.checkpoint) for undo + save + edit.
                add_workspace(tx, 3, "cid", "active", Some(561));
                add_checkpoint(tx, 401, 3, None, true, old);
                for id in 402..=561 {
                    add_checkpoint(tx, id, 3, Some(id - 1), false, old);
                }
                Ok(())
            })
            .unwrap();

        let injected = Cell::new(false);
        let new_id = Cell::new(0i64);
        let new_id_w3 = Cell::new(0i64);
        let hook = || {
            if !injected.get() {
                // Wait until W1 chunk 0 has deleted checkpoint 2, while 120 (in chunk 1) still exists.
                let chunk0_done = project
                    .read(|view| view.value::<i64>("SELECT 1 FROM checkpoints WHERE id = 2", ()))
                    .unwrap()
                    .is_none();
                if chunk0_done {
                    injected.set(true);
                    let (id1, id3) = project
                        .write(|tx| {
                            // Agent 1 undid to 120 and made a new edit (checkpoint whose parent is in chunk 1!).
                            let inserted = tx.insert(
                                "INSERT INTO checkpoints (workspace, parent, base, base_tree, tree, conflicts, note, by_hand, at)
                                 VALUES (1, 120, 1, ?1, ?1, '[]', '', 0, ?2)",
                                (*EMPTY_TREE, fresh),
                            )?;
                            tx.run("UPDATE workspaces SET checkpoint = ?1 WHERE id = 1", (inserted,))?;
                            // Agent 2 undid to 320 (which is in W2's chunk 1) without making a new edit.
                            tx.run("UPDATE workspaces SET checkpoint = 320 WHERE id = 2", ())?;
                            // Agent 3 undid to 520, marked it by_hand (`save`), and moved on to a new checkpoint.
                            tx.run("UPDATE checkpoints SET by_hand = 1 WHERE id = 520", ())?;
                            let inserted3 = tx.insert(
                                "INSERT INTO checkpoints (workspace, parent, base, base_tree, tree, conflicts, note, by_hand, at)
                                 VALUES (3, 520, 1, ?1, ?1, '[]', '', 0, ?2)",
                                (*EMPTY_TREE, fresh),
                            )?;
                            tx.run("UPDATE workspaces SET checkpoint = ?1, updated = 2 WHERE id = 3", (inserted3,))?;
                            Ok((inserted, inserted3))
                        })
                        .unwrap();
                    new_id.set(id1);
                    new_id_w3.set(id3);
                }
            }
            false
        };

        project.forget(NOW, &hook).unwrap();
        assert!(injected.get(), "hook should have fired between checkpoint chunks");

        // W1: 1 (by_hand), 161 (was w.checkpoint at initial read, so not in `old`), and new_id (fresh, relinked to 1).
        let w1 = checkpoint_parents(&project, 1);
        assert_eq!(w1.get(&1), Some(&None));
        assert_eq!(w1.get(&new_id.get()), Some(&Some(1)), "new checkpoint must relink past deleted 120 to 1: {w1:?}");
        assert_eq!(w1.get(&161), Some(&Some(1)));
        assert!(!w1.contains_key(&120));

        // W2: 201 (by_hand), 320 (concurrently made w.checkpoint, MUST stay!), 361 (original w.checkpoint).
        let w2 = checkpoint_parents(&project, 2);
        assert_eq!(w2, BTreeMap::from([(201, None), (320, Some(201)), (361, Some(320))]));

        // W3: 401 (by_hand), 520 (concurrently saved by_hand, MUST stay!), 561 (relinked to 520), and new_id_w3 (parent 520).
        let w3 = checkpoint_parents(&project, 3);
        assert_eq!(w3, BTreeMap::from([(401, None), (520, Some(401)), (561, Some(520)), (new_id_w3.get(), Some(520))]));
    }

    #[test]
    fn forget_does_not_loop_on_cyclic_checkpoint_parents() {
        let (_dir, project) = temp_project();
        let old = NOW - CHECKPOINTS - 10_000;
        let fresh = NOW - 1_000;

        project
            .write(|tx| {
                add_workspace(tx, 1, "ann", "active", Some(99));
                // 2-cycle of expired nodes (1 <-> 2) with surviving child 3 -> 2.
                add_checkpoint(tx, 1, 1, Some(2), false, old);
                add_checkpoint(tx, 2, 1, Some(1), false, old);
                add_checkpoint(tx, 3, 1, Some(2), false, fresh);
                // Self-loop on expired node 4 -> 4 with surviving child 5 -> 4.
                add_checkpoint(tx, 4, 1, Some(4), false, old);
                add_checkpoint(tx, 5, 1, Some(4), true, old);
                // Isolated 3-cycle of expired nodes 6 -> 7 -> 8 -> 6.
                add_checkpoint(tx, 6, 1, Some(7), false, old);
                add_checkpoint(tx, 7, 1, Some(8), false, old);
                add_checkpoint(tx, 8, 1, Some(6), false, old);
                // 2-cycle crossing surviving/expired boundary: 9 (by_hand) -> 10 (expired) -> 9.
                add_checkpoint(tx, 9, 1, Some(10), true, old);
                add_checkpoint(tx, 10, 1, Some(9), false, old);
                // Active checkpoint.
                add_checkpoint(tx, 99, 1, Some(5), false, fresh);
                Ok(())
            })
            .unwrap();

        project.forget(NOW, &|| false).unwrap();

        let remaining = checkpoint_parents(&project, 1);
        assert_eq!(remaining, BTreeMap::from([(3, None), (5, None), (9, None), (99, Some(5))]));
    }

    #[test]
    fn forget_queries_use_indexed_seeks_and_pk_writes() {
        let (_dir, project) = temp_project();
        let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
            project
                .db
                .read(|db| {
                    let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                    let lines = stmt
                        .query_map(params, |row| row.get::<_, String>(3))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(lines.join("\n"))
                })
                .unwrap()
        };

        let check = || {
            let ws_state = eqp(WORKSPACE_STATE_SQL, &[&1i64]);
            assert!(ws_state.contains("SEARCH workspaces USING INTEGER PRIMARY KEY"), "{ws_state}");

            let ws_ckpts = eqp(WORKSPACE_CHECKPOINTS_SQL, &[&1i64]);
            assert!(ws_ckpts.contains("SEARCH checkpoints USING INDEX checkpoints_workspace (workspace=?)"), "{ws_ckpts}");
            assert!(!ws_ckpts.contains("TEMP B-TREE"), "{ws_ckpts}");

            let new_ckpts = eqp(NEW_CHECKPOINTS_SQL, &[&1i64, &10i64]);
            assert!(new_ckpts.contains("SEARCH checkpoints USING INDEX checkpoints_workspace (workspace=? AND id>?)"), "{new_ckpts}");
            assert!(!new_ckpts.contains("TEMP B-TREE"), "{new_ckpts}");

            let by_hand = eqp(CHECKPOINT_BY_HAND_SQL, &[&1i64]);
            assert!(by_hand.contains("SEARCH checkpoints USING INTEGER PRIMARY KEY"), "{by_hand}");

            let relink = eqp(RELINK_CHECKPOINT_SQL, &[&Option::<i64>::Some(1), &2i64]);
            assert!(relink.contains("SEARCH checkpoints USING INTEGER PRIMARY KEY"), "{relink}");
            assert!(!relink.contains("SCAN "), "{relink}");

            let delete = eqp(DELETE_CHECKPOINT_SQL, &[&2i64]);
            assert!(delete.contains("SEARCH checkpoints USING INTEGER PRIMARY KEY"), "{delete}");
            assert!(!delete.contains("SCAN "), "{delete}");

            let old_calls = eqp(OLD_CALLS_SQL, &[&100i64]);
            assert!(old_calls.contains("SEARCH calls USING COVERING INDEX calls_at (at<?)"), "{old_calls}");
            assert!(!old_calls.contains("TEMP B-TREE"), "{old_calls}");

            let fresh_calls = eqp(FRESH_CALLS_DESC_SQL, &[&100i64]);
            assert!(fresh_calls.contains("SEARCH calls USING COVERING INDEX calls_at (at>?)"), "{fresh_calls}");
            assert!(!fresh_calls.contains("TEMP B-TREE"), "{fresh_calls}");

            let del_call = eqp(DELETE_CALL_SQL, &[&"ann", &"c1", &100i64]);
            assert!(del_call.contains("SEARCH calls USING PRIMARY KEY (agent=? AND id=?)"), "{del_call}");
            assert!(!del_call.contains("SCAN "), "{del_call}");

            let old_desks = eqp(OLD_DESKS_SQL, &[&100i64]);
            assert!(old_desks.contains("SEARCH desks USING INDEX desks_at (at<?)"), "{old_desks}");
            assert!(!old_desks.contains("TEMP B-TREE"), "{old_desks}");

            let max_desk = eqp(MAX_DESK_ROWID_SQL, &[]);
            assert!(max_desk.contains("USING COVERING INDEX sqlite_autoindex_desks_1"), "{max_desk}");
            assert!(!max_desk.contains("TEMP B-TREE"), "{max_desk}");

            let del_desk = eqp(DELETE_DESK_SQL, &[&"ann", &1i64, &1i64]);
            assert!(del_desk.contains("SEARCH desks USING INTEGER PRIMARY KEY"), "{del_desk}");
            assert!(!del_desk.contains("SCAN "), "{del_desk}");
        };

        check();
        project
            .write(|tx| {
                add_workspace(tx, 1, "ann", "active", Some(500));
                for id in 1..=500i64 {
                    add_checkpoint(tx, id, 1, (id > 1).then_some(id - 1), id % 10 == 0, id);
                    tx.run("INSERT INTO calls (agent, id, reply, at) VALUES (?1, ?2, '{}', ?3)", (format!("a{}", id % 5), format!("c{id}"), id))?;
                    tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES (?1, ?2, 1, ?3, ?4)", (format!("a{}", id % 5), id, *EMPTY_TREE, id))?;
                }
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check();
    }

    #[test]
    fn forget_desks_rowid_guard_protects_replaced_desk_even_with_old_timestamp() {
        let (_dir, project) = temp_project();
        let old = NOW - DESKS - 10_000;

        project
            .write(|tx| {
                for stamp in 1..=600i64 {
                    tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', ?1, 1, ?2, ?3)", (stamp, *EMPTY_TREE, old + stamp))?;
                }
                Ok(())
            })
            .unwrap();

        let replaced_stamp = Cell::new(0i64);
        let hook = || {
            if replaced_stamp.get() == 0 {
                let left: i64 = project.read(|view| view.value("SELECT count(*) FROM desks WHERE agent = 'ann'", ())).unwrap().unwrap();
                if left < 600 && left > 1 {
                    let stamp: i64 = project
                        .read(|view| view.value("SELECT stamp FROM desks WHERE agent = 'ann' AND stamp < 600 ORDER BY rowid ASC LIMIT 1", ()))
                        .unwrap()
                        .unwrap();
                    // Replace with an STILL-OLD timestamp (`old`), only changing `rowid` and `turn`.
                    project
                        .write(|tx| tx.run("INSERT OR REPLACE INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', ?1, 77, ?2, ?3)", (stamp, *EMPTY_TREE, old)))
                        .unwrap();
                    replaced_stamp.set(stamp);
                }
            }
            false
        };

        project.forget(NOW, &hook).unwrap();
        assert_ne!(replaced_stamp.get(), 0);
        let turn: Option<i64> = project
            .read(|view| view.value("SELECT turn FROM desks WHERE agent = 'ann' AND stamp = ?1", (replaced_stamp.get(),)))
            .unwrap();
        assert_eq!(turn, Some(77));
    }

    #[test]
    fn forget_calls_and_desks_match_reference_on_random_inputs() {
        let seed = 0xC0DE_BEEF_9876_5432u64;
        let mut rng = Rng(seed);
        let call_cutoff = NOW - CALLS;
        let desk_cutoff = NOW - DESKS;

        for trial in 0..15 {
            let (_dir, project) = temp_project();
            let mut call_rows: Vec<(String, String, Millis)> = vec![];
            let mut desk_rows: Vec<(String, i64, Millis, i64)> = vec![];
            let mut seen_calls = HashSet::new();
            let mut seen_desks = HashSet::new();

            project
                .write(|tx| {
                    let n_agents = 1 + rng.below(6);
                    let n_calls = 30 + rng.below(80);
                    for i in 0..n_calls {
                        let agent = format!("a{}", rng.below(n_agents));
                        let base = format!("k{}", rng.below(20));
                        let id = if rng.below(3) == 0 { format!("{base}, s{}", i % 4) } else { base };
                        if !seen_calls.insert((agent.clone(), id.clone())) {
                            continue;
                        }
                        // Include exact ties and values straddling cutoff.
                        let at = if rng.below(3) == 0 {
                            call_cutoff + (rng.below(5) as i64)
                        } else {
                            call_cutoff - 1 - (rng.below(8) as i64)
                        };
                        tx.run("INSERT INTO calls (agent, id, reply, at) VALUES (?1, ?2, '{}', ?3)", (&agent, &id, at))?;
                        call_rows.push((agent, id, at));
                    }

                    let n_desks = 30 + rng.below(80);
                    for _ in 0..n_desks {
                        let agent = format!("a{}", rng.below(n_agents));
                        let stamp = 1 + rng.below(500) as i64;
                        if !seen_desks.insert((agent.clone(), stamp)) {
                            continue;
                        }
                        let at = if rng.below(3) == 0 {
                            desk_cutoff + (rng.below(5) as i64)
                        } else {
                            desk_cutoff - 1 - (rng.below(8) as i64)
                        };
                        let rowid = tx.insert("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES (?1, ?2, 1, ?3, ?4)", (&agent, stamp, *EMPTY_TREE, at))?;
                        desk_rows.push((agent, stamp, at, rowid));
                    }
                    Ok(())
                })
                .unwrap();

            project.forget(NOW, &|| false).unwrap();

            // Reference for calls: keep row unless at < call_cutoff AND at < max_at(agent) AND base not in bases_at_max(agent).
            let mut max_call: HashMap<&str, Millis> = HashMap::new();
            for (agent, _, at) in &call_rows {
                max_call.entry(agent).and_modify(|m| *m = (*m).max(*at)).or_insert(*at);
            }
            let mut bases_at_max: HashMap<&str, HashSet<&str>> = HashMap::new();
            for (agent, id, at) in &call_rows {
                if *at == max_call[agent.as_str()] {
                    bases_at_max.entry(agent).or_default().insert(call_base(id));
                }
            }
            let mut want_calls: Vec<(String, String)> = call_rows
                .iter()
                .filter(|(agent, id, at)| {
                    !(*at < call_cutoff && *at < max_call[agent.as_str()] && !bases_at_max[agent.as_str()].contains(call_base(id)))
                })
                .map(|(agent, id, _)| (agent.clone(), id.clone()))
                .collect();
            want_calls.sort();
            let got_calls: Vec<(String, String)> = project.read(|view| view.rows("SELECT agent, id FROM calls ORDER BY agent, id", ())).unwrap();
            assert_eq!(got_calls, want_calls, "calls mismatch seed={seed:#x} trial={trial}");

            // Reference for desks: keep row unless at < desk_cutoff AND rowid < max_rowid(agent).
            let mut max_desk: HashMap<&str, i64> = HashMap::new();
            for (agent, _, _, rowid) in &desk_rows {
                max_desk.entry(agent).and_modify(|m| *m = (*m).max(*rowid)).or_insert(*rowid);
            }
            let mut want_desks: Vec<(String, i64)> = desk_rows
                .iter()
                .filter(|(agent, _, at, rowid)| !(*at < desk_cutoff && *rowid < max_desk[agent.as_str()]))
                .map(|(agent, stamp, _, _)| (agent.clone(), *stamp))
                .collect();
            want_desks.sort();
            let got_desks: Vec<(String, i64)> = project.read(|view| view.rows("SELECT agent, stamp FROM desks ORDER BY agent, stamp", ())).unwrap();
            assert_eq!(got_desks, want_desks, "desks mismatch seed={seed:#x} trial={trial}");
        }
    }

    #[test]
    fn forget_leaves_a_valid_parent_chain_when_stopped_midway() {
        let (_dir, project) = temp_project();
        let old = NOW - CHECKPOINTS - 10_000;

        project
            .write(|tx| {
                add_workspace(tx, 1, "ann", "active", Some(260));
                for id in 1..=260 {
                    let parent = (id > 1).then_some(id - 1);
                    let by_hand = id == 1 || id % 30 == 0;
                    add_checkpoint(tx, id, 1, parent, by_hand, old);
                }
                Ok(())
            })
            .unwrap();

        // Stop immediately after the first checkpoint chunk commits.
        let stop = || {
            let left: i64 = project
                .read(|view| view.value("SELECT count(*) FROM checkpoints WHERE workspace = 1", ()))
                .unwrap()
                .unwrap();
            left < 260
        };

        project.forget(NOW, &stop).unwrap();

        let mid = checkpoint_parents(&project, 1);
        assert!(mid.len() < 260 && mid.len() > 20, "expected partial cleanup, got {} rows left", mid.len());
        // Zero dangling parents!
        for (&id, &parent) in &mid {
            if let Some(p) = parent {
                assert!(mid.contains_key(&p), "dangling parent {p} from checkpoint {id}");
            }
        }
        // Walking parent from w.checkpoint (260) reaches every by_hand checkpoint in reverse order.
        let mut chain = vec![];
        let mut cur = Some(260);
        while let Some(id) = cur {
            chain.push(id);
            cur = *mid.get(&id).expect("chain node must exist");
        }
        let expected_by_hand = [240, 210, 180, 150, 120, 90, 60, 30, 1];
        let seen_by_hand: Vec<i64> = chain.iter().copied().filter(|id| expected_by_hand.contains(id)).collect();
        assert_eq!(seen_by_hand, expected_by_hand);

        // Finishing the cleanup yields the exact final chain.
        project.forget(NOW, &|| false).unwrap();
        let done = checkpoint_parents(&project, 1);
        assert_eq!(
            done,
            BTreeMap::from([
                (1, None),
                (30, Some(1)),
                (60, Some(30)),
                (90, Some(60)),
                (120, Some(90)),
                (150, Some(120)),
                (180, Some(150)),
                (210, Some(180)),
                (240, Some(210)),
                (260, Some(240)),
            ])
        );
    }

    #[test]
    fn forget_desks_keeps_newest_rowid_and_protects_concurrently_replaced_desk() {
        let (_dir, project) = temp_project();
        let old = NOW - DESKS - 10_000;
        let fresh = NOW - 1_000;

        project
            .write(|tx| {
                // ann: only old desks, stamps out of order; max rowid (stamp=5) must survive even though stamp=99 has higher stamp & at.
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', 99, 1, ?1, ?2)", (*EMPTY_TREE, old + 500))?;
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', 5, 2, ?1, ?2)", (*EMPTY_TREE, old))?;

                // ben: old + fresh; old row with rowid < max_rowid goes, fresh stays.
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ben', 1, 1, ?1, ?2)", (*EMPTY_TREE, old))?;
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ben', 2, 1, ?1, ?2)", (*EMPTY_TREE, fresh))?;

                // cid: fresh row inserted first, then old row (clock skew): neither should be deleted!
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('cid', 1, 1, ?1, ?2)", (*EMPTY_TREE, fresh))?;
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('cid', 2, 1, ?1, ?2)", (*EMPTY_TREE, old))?;

                // dan: single old desk must stay.
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('dan', 7, 1, ?1, ?2)", (*EMPTY_TREE, old))?;

                // eve: 650 old desks (> STEP = 500) to test chunking + concurrent INSERT OR REPLACE.
                for stamp in 1..=650i64 {
                    tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('eve', ?1, 1, ?2, ?3)", (stamp, *EMPTY_TREE, old + stamp))?;
                }
                Ok(())
            })
            .unwrap();

        let replaced_stamp = Cell::new(0i64);
        let hook = || {
            if replaced_stamp.get() == 0 {
                let left: i64 = project.read(|view| view.value("SELECT count(*) FROM desks WHERE agent = 'eve'", ())).unwrap().unwrap();
                if left < 650 && left > 1 {
                    // Pick an existing non-latest desk of eve that is still queued for deletion and replace it.
                    let stamp: i64 = project
                        .read(|view| view.value("SELECT stamp FROM desks WHERE agent = 'eve' AND stamp < 650 ORDER BY rowid ASC LIMIT 1", ()))
                        .unwrap()
                        .unwrap();
                    project
                        .write(|tx| {
                            tx.run(
                                "INSERT OR REPLACE INTO desks (agent, stamp, turn, tree, at) VALUES ('eve', ?1, 99, ?2, ?3)",
                                (stamp, *EMPTY_TREE, fresh),
                            )
                        })
                        .unwrap();
                    replaced_stamp.set(stamp);
                }
            }
            false
        };

        project.forget(NOW, &hook).unwrap();
        assert_ne!(replaced_stamp.get(), 0, "hook should have fired between desk chunks");

        let rows: Vec<(String, i64, i64)> = project.read(|view| view.rows("SELECT agent, stamp, turn FROM desks ORDER BY agent, stamp", ())).unwrap();
        let mut by_agent: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        for (agent, stamp, turn) in rows {
            by_agent.entry(agent).or_default().push((stamp, turn));
        }
        assert_eq!(by_agent["ann"], vec![(5, 2)]);
        assert_eq!(by_agent["ben"], vec![(2, 1)]);
        assert_eq!(by_agent["cid"], vec![(1, 1), (2, 1)]);
        assert_eq!(by_agent["dan"], vec![(7, 1)]);
        // eve keeps its concurrently replaced desk (turn=99) AND stamp 650 (which was the previous max rowid,
        // wait: once replaced_stamp gets a newer rowid, 650 might or might not be deleted depending on when max(rowid) was computed;
        // either way replaced_stamp with turn=99 MUST survive!).
        assert!(
            by_agent["eve"].contains(&(replaced_stamp.get(), 99)),
            "concurrently replaced desk {} must survive: {:?}",
            replaced_stamp.get(),
            by_agent["eve"]
        );
    }

    #[test]
    fn forget_calls_keeps_newest_call_all_its_steps_and_protects_concurrent_reinsert() {
        let (_dir, project) = temp_project();
        let old = NOW - CALLS - 10_000;
        let fresh = NOW - 1_000;

        project
            .write(|tx| {
                // ann: single old call stays.
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ann', 'only', '{}', ?1)", (old,))?;

                // ben: multi-step newest call ('42', '42, next', '42, told') must ALL stay; older '41' and '41, next' go.
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', '41', '{}', ?1)", (old,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', '41, next', '{}', ?1)", (old + 1,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', '42', '{}', ?1)", (old + 10,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', '42, told', '{}', ?1)", (old + 12,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('ben', '42, next', '{}', ?1)", (old + 15,))?;

                // cid: tie at max(at) keeps both tied calls, deletes older call.
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('cid', 'old', '{}', ?1)", (old,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('cid', 'tie1', '{}', ?1)", (old + 50,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('cid', 'tie2', '{}', ?1)", (old + 50,))?;

                // dan: old first step of a fresh call stays; unrelated old call goes.
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('dan', 'old', '{}', ?1)", (old,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('dan', '99', '{}', ?1)", (old + 5,))?;
                tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('dan', '99, next', '{}', ?1)", (fresh,))?;

                // eve: 650 old calls (> STEP = 500) to test chunking + concurrent re-insert with newer `at`.
                for i in 0..650i64 {
                    tx.run("INSERT INTO calls (agent, id, reply, at) VALUES ('eve', ?1, '{}', ?2)", (format!("c{i:04}"), old + i))?;
                }
                Ok(())
            })
            .unwrap();

        let reinserted = RefCell::new(String::new());
        let hook = || {
            if reinserted.borrow().is_empty() {
                let left: i64 = project.read(|view| view.value("SELECT count(*) FROM calls WHERE agent = 'eve'", ())).unwrap().unwrap();
                if left < 650 && left > 1 {
                    let id: String = project
                        .read(|view| view.value("SELECT id FROM calls WHERE agent = 'eve' AND id <> 'c0649' ORDER BY at ASC LIMIT 1", ()))
                        .unwrap()
                        .unwrap();
                    project.write(|tx| tx.run("UPDATE calls SET at = ?1 WHERE agent = 'eve' AND id = ?2", (fresh, &id))).unwrap();
                    *reinserted.borrow_mut() = id;
                }
            }
            false
        };

        project.forget(NOW, &hook).unwrap();
        let saved_id = reinserted.into_inner();
        assert!(!saved_id.is_empty(), "hook should have fired between call chunks");

        let of = |agent: &str| -> Vec<String> {
            project.read(|view| view.column("SELECT id FROM calls WHERE agent = ?1 ORDER BY id", (agent,))).unwrap()
        };
        assert_eq!(of("ann"), vec!["only"]);
        assert_eq!(of("ben"), vec!["42", "42, next", "42, told"]);
        assert_eq!(of("cid"), vec!["tie1", "tie2"]);
        assert_eq!(of("dan"), vec!["99", "99, next"]);
        let eve = of("eve");
        assert!(eve.contains(&saved_id), "concurrently refreshed call {saved_id} must survive: {eve:?}");
    }

    #[test]
    #[ignore]
    fn bench_care_forget() {
        const RUNS: usize = 5;

        fn median_ms(samples: &mut [f64]) -> f64 {
            samples.sort_by(|a, b| a.total_cmp(b));
            samples[samples.len() / 2]
        }

        // 1. forget_checkpoints_3000: 4,000 checkpoints in 1 workspace (3,000 expired auto + 200 by_hand + 800 fresh, branching undo trees).
        let mut ckpt_ms = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let (_dir, project) = temp_project();
            let old = NOW - CHECKPOINTS - 10_000;
            let fresh = NOW - 1_000;
            project
                .write(|tx| {
                    add_workspace(tx, 1, "ann", "active", Some(4_000));
                    for id in 1..=4_000i64 {
                        let parent = if id == 1 {
                            None
                        } else if id > 25 && id % 40 == 0 {
                            Some(id - 25)
                        } else {
                            Some(id - 1)
                        };
                        let (by_hand, at) = if id <= 3_200 {
                            (id % 16 == 1, old + id)
                        } else {
                            (id % 20 == 0, fresh + (id - 3_200))
                        };
                        add_checkpoint(tx, id, 1, parent, by_hand, at);
                    }
                    Ok(())
                })
                .unwrap();

            let start = Instant::now();
            project.forget(NOW, &|| false).unwrap();
            ckpt_ms.push(start.elapsed().as_secs_f64() * 1_000.0);

            let left: i64 = project.read(|view| view.value("SELECT count(*) FROM checkpoints", ())).unwrap().unwrap();
            let dangling: i64 = project
                .read(|view| view.value("SELECT count(*) FROM checkpoints WHERE parent IS NOT NULL AND parent NOT IN (SELECT id FROM checkpoints)", ()))
                .unwrap()
                .unwrap();
            assert_eq!(left, 1_000);
            assert_eq!(dangling, 0);
        }

        // 2. forget_desks_10000: 10,000 expired desks across 5 agents.
        let mut desk_ms = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let (_dir, project) = temp_project();
            let old = NOW - DESKS - 100_000;
            project
                .write(|tx| {
                    for i in 0..10_000i64 {
                        let agent = format!("agent{}", i % 5);
                        let stamp = i / 5 + 1;
                        tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES (?1, ?2, 1, ?3, ?4)", (&agent, stamp, *EMPTY_TREE, old + i))?;
                    }
                    Ok(())
                })
                .unwrap();

            let start = Instant::now();
            project.forget(NOW, &|| false).unwrap();
            desk_ms.push(start.elapsed().as_secs_f64() * 1_000.0);

            let left: i64 = project.read(|view| view.value("SELECT count(*) FROM desks", ())).unwrap().unwrap();
            assert_eq!(left, 5);
        }

        // 3. forget_calls_10000: 10,000 expired calls across 10 agents with 2 KB JSON reply payloads.
        let payload = format!(r#"{{"ok":true,"data":"{}"}}"#, "x".repeat(2027));
        assert_eq!(payload.len(), 2048);
        let mut call_ms = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let (_dir, project) = temp_project();
            let old = NOW - CALLS - 100_000;
            project
                .write(|tx| {
                    for i in 0..10_000i64 {
                        let agent = format!("agent{}", i % 10);
                        let seq = i / 10;
                        let id = if seq % 5 == 4 { format!("c{}, next", seq - 1) } else { format!("c{seq}") };
                        tx.run("INSERT INTO calls (agent, id, reply, at) VALUES (?1, ?2, ?3, ?4)", (&agent, &id, &payload, old + i))?;
                    }
                    Ok(())
                })
                .unwrap();

            let start = Instant::now();
            project.forget(NOW, &|| false).unwrap();
            call_ms.push(start.elapsed().as_secs_f64() * 1_000.0);

            let left: i64 = project.read(|view| view.value("SELECT count(*) FROM calls", ())).unwrap().unwrap();
            assert_eq!(left, 20);
        }

        eprintln!("BENCH forget_checkpoints_3000 runs_ms={ckpt_ms:?} median_ms={:.2}", median_ms(&mut ckpt_ms));
        eprintln!("BENCH forget_desks_10000      runs_ms={desk_ms:?} median_ms={:.2}", median_ms(&mut desk_ms));
        eprintln!("BENCH forget_calls_10000      runs_ms={call_ms:?} median_ms={:.2}", median_ms(&mut call_ms));
    }
}
