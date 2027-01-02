//! One project: its database, and what is kept in memory about it.

use crate::bell::Topic;
use crate::care::Care;
use crate::clones::Clones;
use crate::db::Db;
use crate::open::Memory;
use crate::people::{self, People};
use crate::rows::*;
use crate::show::index::Index;
use crate::store::Cache;
use crate::versions::Versions;
use crate::{counts, mind, mirror};
use knujia_core::ids::*;
use knujia_core::objects::{Delta, EMPTY_TREE, diff_trees};
use knujia_core::policy::{Policy, Remote};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err};
use knujia_git::{Mirror, Past};
use parking_lot::{Mutex, RwLock};
use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, Params, ToSql};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt::Display;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, OnceLock};
use tokio::sync::watch;

/// Everything that ever changed about the tables. New steps go to the end.
const STEPS: &[&str] = &[
    include_str!("schema.sql"),
    "CREATE INDEX IF NOT EXISTS workspaces_review ON workspaces (review) WHERE review IS NOT NULL;
     CREATE INDEX IF NOT EXISTS workspaces_active ON workspaces (agent, id) WHERE state = 'active';
     CREATE INDEX IF NOT EXISTS submissions_task ON submissions (task) WHERE task IS NOT NULL;
     CREATE INDEX IF NOT EXISTS tasks_wish ON tasks (id) WHERE wish <> '' AND state IN ('open', 'taken');
     CREATE INDEX IF NOT EXISTS changes_agent ON changes (agent, id DESC);",
    // How many tests its runner said it ran.
    "ALTER TABLE check_runs ADD COLUMN ran INTEGER;",
    "CREATE INDEX IF NOT EXISTS submissions_undoes ON submissions (undoes) WHERE undoes IS NOT NULL;",
    // Whether it takes whatever is best, and not only what somebody told it to do.
    "ALTER TABLE agents ADD COLUMN goes_on INTEGER NOT NULL DEFAULT 0;",
    // The work that loose edits have become a part of.
    "ALTER TABLE workspaces ADD COLUMN went_to INTEGER;",
    // The work that its sender was on.
    "ALTER TABLE messages ADD COLUMN workspace INTEGER;",
    // When it was last heard from, on the hub's own clock, which stands still while the hub is gone.
    "ALTER TABLE agents ADD COLUMN heard INTEGER NOT NULL DEFAULT 0;
     UPDATE agents SET heard = seen;",
    // What a change touched, where a path went, and what came from a commit. The last two have no
    // rows for most changes.
    "CREATE INDEX IF NOT EXISTS change_paths_change ON change_paths (change);
     CREATE INDEX IF NOT EXISTS change_paths_moved ON change_paths (moved_from, change) WHERE moved_from IS NOT NULL;
     CREATE INDEX IF NOT EXISTS changes_commit ON changes (json_extract(detail, '$.origin.commit')) WHERE json_extract(detail, '$.origin.commit') IS NOT NULL;",
    // Of a review: what the reviewer has seen, as JSON, and whether what they have repaired is a part
    // of the submission. Until now, every approval of somebody with edits meant that.
    "ALTER TABLE workspaces ADD COLUMN seen TEXT;
     ALTER TABLE workspaces ADD COLUMN joined INTEGER NOT NULL DEFAULT 0;
     UPDATE workspaces SET joined = 1 WHERE review IS NOT NULL AND state = 'closed' AND tree <> base_tree
       AND EXISTS (SELECT 1 FROM reviews r WHERE r.submission = workspaces.review AND r.agent = workspaces.agent AND r.verdict = 'approve');",
    // What somebody is bringing to trunk of what a person has edited in their own folder. `file` is what
    // the person had then, as JSON. Whatever was handed in up to `handed` can't have it. With `both` it
    // didn't merge, so whoever has it decides.
    "CREATE TABLE IF NOT EXISTS taken (
       work INTEGER NOT NULL REFERENCES workspaces, path INTEGER NOT NULL REFERENCES paths,
       by INTEGER NOT NULL REFERENCES workspaces, file TEXT NOT NULL, handed INTEGER NOT NULL, both INTEGER NOT NULL,
       PRIMARY KEY (work, path)) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS taken_by ON taken (by);",
    // What each agent has run on, and from when: a row for every change. And the program it came with.
    "CREATE TABLE models (id INTEGER PRIMARY KEY, agent TEXT NOT NULL, model TEXT NOT NULL, at INTEGER NOT NULL);
     CREATE INDEX models_agent ON models (agent, id);
     INSERT INTO models (agent, model, at) SELECT name, model, at FROM agents WHERE model <> '';
     ALTER TABLE agents ADD COLUMN program TEXT NOT NULL DEFAULT '';
     UPDATE agents SET program = ifnull((SELECT program FROM crew WHERE agent = name), '');",
    // When it was done, whatever somebody changes about it later.
    "ALTER TABLE tasks ADD COLUMN done INTEGER;
     UPDATE tasks SET done = updated WHERE state = 'done';
     CREATE INDEX tasks_came_true ON tasks (done) WHERE wish <> '' AND state = 'done';",
    // The same, as facts: see taken.rs. Which of them some work has is a part of its state, as a list of
    // their ids. `stamp` says from which of a person's folders the edits of a checkpoint came.
    "DROP TABLE taken;
     CREATE TABLE taken (
       id INTEGER PRIMARY KEY, work INTEGER NOT NULL REFERENCES workspaces, base_tree BLOB NOT NULL, tree BLOB NOT NULL,
       landed INTEGER, part_of INTEGER REFERENCES taken, origin INTEGER);
     CREATE INDEX taken_work ON taken (work);
     CREATE INDEX taken_part ON taken (part_of) WHERE part_of IS NOT NULL;
     ALTER TABLE workspaces ADD COLUMN taken TEXT NOT NULL DEFAULT '[]';
     ALTER TABLE checkpoints ADD COLUMN taken TEXT NOT NULL DEFAULT '[]';
     ALTER TABLE submissions ADD COLUMN taken TEXT NOT NULL DEFAULT '[]';
     CREATE INDEX workspaces_taken ON workspaces (id) WHERE taken <> '[]';
     ALTER TABLE checkpoints ADD COLUMN stamp INTEGER;",
    "DELETE FROM settings WHERE key = 'door';",
    // How much changed, on which day where its author was, and for which person of the hub that counts.
    // Counted in the background for old ones.
    "ALTER TABLE changes ADD COLUMN person TEXT;
     ALTER TABLE changes ADD COLUMN day INTEGER;
     ALTER TABLE changes ADD COLUMN files INTEGER;
     ALTER TABLE changes ADD COLUMN added INTEGER;
     ALTER TABLE changes ADD COLUMN removed INTEGER;
     CREATE INDEX changes_days ON changes (day, person, agent, kind, files, added, removed);
     CREATE INDEX changes_uncounted ON changes (id) WHERE files IS NULL;",
    // The username of whoever an agent belongs to. The hub fills it in for those from before.
    "ALTER TABLE agents ADD COLUMN owner TEXT NOT NULL DEFAULT '';
     UPDATE agents SET owner = name WHERE person;",
    // Counted once more, because now it is known for whom.
    "UPDATE changes SET files = NULL;",
    // One chat. A message says in its text whom it is for, and `target` is only what it is about. Nobody
    // waits for a person any more, and no person for one agent.
    "UPDATE messages SET state = 'said' WHERE state = 'open' AND (due IS NOT NULL OR sender IN (SELECT name FROM agents WHERE person));
     UPDATE messages SET state = 'answered' WHERE state = 'decided';
     UPDATE messages SET text = '@' || target || ' ' || text, target = '' WHERE sender <> '' AND target IN (SELECT name FROM agents);
     UPDATE messages SET target = 'all' WHERE sender <> '' AND target IN ('team', 'person');
     UPDATE messages SET text = text || ' (about ' || about || ')' WHERE about <> '';
     UPDATE receipts SET rank = 2 WHERE rank = 0;
     DROP INDEX messages_due;
     ALTER TABLE messages DROP COLUMN options;
     ALTER TABLE messages DROP COLUMN about;
     ALTER TABLE messages DROP COLUMN agent;
     ALTER TABLE messages DROP COLUMN due;",
    // The hub starts no agents any more. Antigravity had another name for whoever it started.
    "DROP TABLE crew;
     UPDATE agents SET program = 'antigravity' WHERE program = 'agy';
     UPDATE settings SET value = json_remove(value, '$.agents') WHERE key = 'policy';",
    // A task is a task, whoever made it. What a person had wished for is in the title and the spec, and
    // the second looks at it that nobody has begun are over.
    "UPDATE tasks SET state = 'cancelled', result = 'Nobody looks at things twice any more.' WHERE fresh AND state = 'open';
     UPDATE tasks SET spec = trim(wish || char(10) || spec, char(10)) WHERE wish <> '' AND instr(title || char(10) || spec, wish) = 0;
     UPDATE settings SET value = json_set(value, '$.checks', json((SELECT json_group_array(json_remove(c.value, '$.measure.wish')) FROM json_each(settings.value, '$.checks') c))) WHERE key = 'policy' AND json_array_length(value, '$.checks') > 0;
     DROP INDEX tasks_wish; DROP INDEX tasks_came_true; DROP INDEX tasks_goal;
     ALTER TABLE tasks DROP COLUMN wish; ALTER TABLE tasks DROP COLUMN goal; ALTER TABLE tasks DROP COLUMN fresh; ALTER TABLE tasks DROP COLUMN people; ALTER TABLE tasks DROP COLUMN done;
     ALTER TABLE submissions DROP COLUMN people;",
    // Changes that the hub has forgotten and that couldn't come back in their old place: see back.rs.
    "CREATE TABLE lost (hash BLOB PRIMARY KEY, base INTEGER NOT NULL REFERENCES changes, taken TEXT NOT NULL) WITHOUT ROWID;",
    // Contents that were taken out for good, and the names of the files that had them: see forget.rs.
    "CREATE TABLE forgotten (hash BLOB NOT NULL, path TEXT NOT NULL, by TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (hash, path)) WITHOUT ROWID;",
    // What the keys of its sealed files are called, in the order in which they came. Whoever has the keys
    // writes it, and the hub only sees to it that nobody writes over somebody else.
    "CREATE TABLE keyring (n INTEGER PRIMARY KEY, line TEXT NOT NULL);",
    // The computers that run checks, by whose they are and a number of their own, and what people call them.
    "CREATE TABLE computers (id TEXT PRIMARY KEY, name TEXT NOT NULL);
     ALTER TABLE agents ADD COLUMN computer TEXT NOT NULL DEFAULT '';
     ALTER TABLE check_runs ADD COLUMN computer TEXT NOT NULL DEFAULT '';
     CREATE INDEX check_runs_computer ON check_runs (name, run, computer, passed);",
    // Where the last edits of a directory went.
    "ALTER TABLE desks ADD COLUMN work INTEGER;",
    // The newest change when an agent last called start: see whose.rs.
    "ALTER TABLE agents ADD COLUMN begun INTEGER NOT NULL DEFAULT 0;
     UPDATE agents SET begun = ifnull((SELECT max(id) FROM changes), 0);",
    // A computer says what came out until it hears that the hub knows it, so the same can come twice.
    "ALTER TABLE check_runs ADD COLUMN job INTEGER;
     CREATE UNIQUE INDEX check_runs_job ON check_runs (job, name, run) WHERE job IS NOT NULL;",
    // The work of somebody else whose edits this began with.
    "ALTER TABLE workspaces ADD COLUMN began_with INTEGER;",
    // What an agent runs on is what it says now.
    "DROP TABLE models;",
    // Whose work was in the snapshot, as a list of numbers of submissions. Those that have landed since are
    // out of question, so it says who is left to blame, also if it passed and something got worse with it.
    "ALTER TABLE check_runs ADD COLUMN work TEXT NOT NULL DEFAULT '[]';
     ALTER TABLE check_runs ADD COLUMN worse INTEGER NOT NULL DEFAULT 0;",
    // What messages point at: some words of the text, and the lines that they mean in a file, as the
    // writer had it (0: all of it), and files that they show.
    "CREATE TABLE points (
       message INTEGER NOT NULL REFERENCES messages, said TEXT NOT NULL, path TEXT NOT NULL, file BLOB NOT NULL,
       first INTEGER NOT NULL, last INTEGER NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL);
     CREATE INDEX points_message ON points (message);
     CREATE INDEX points_path ON points (path, message) WHERE kind = 'place' AND first > 0;",
    // Which of the same words in a message it is.
    "ALTER TABLE points ADD COLUMN which INTEGER NOT NULL DEFAULT 0;",
    // What trunk was when a check ran is asked for each run that failed.
    "CREATE INDEX changes_at ON changes (at, id);",
    // Who has heard, before they landed an edit of a file, that something was taken out of it for good, and when that was.
    "CREATE TABLE looked (agent TEXT NOT NULL, path INTEGER NOT NULL REFERENCES paths, at INTEGER NOT NULL, PRIMARY KEY (agent, path)) WITHOUT ROWID;",
    // Finding the newest trunk with a given snapshot, such as the last one that passed a check.
    "CREATE INDEX IF NOT EXISTS changes_tree ON changes (tree, id DESC);",
    // Who has read a message, in the order they did, and unread receipts of one message when it is closed or replaced.
    "CREATE INDEX IF NOT EXISTS receipts_message ON receipts (message, read, agent);",
    // Indexes for checkpoint fallback, unforgotten failed runs with work, closed workspaces per agent,
    // taken tasks, and chat sender / broadcast lookups. Recreate narrower workspace indexes afterward so
    // SQLite's unanalyzed tie-breaker keeps preferring them over `workspaces_all_agent`.
    "CREATE INDEX IF NOT EXISTS checkpoints_tree ON checkpoints (tree, id DESC);
     CREATE INDEX IF NOT EXISTS check_runs_failed_work ON check_runs (work, id) WHERE NOT forgotten AND (worse OR NOT passed) AND work <> '[]';
     CREATE INDEX IF NOT EXISTS workspaces_all_agent ON workspaces (agent, id DESC);
     DROP INDEX IF EXISTS workspaces_task;
     CREATE INDEX workspaces_task ON workspaces (task, id);
     DROP INDEX IF EXISTS workspaces_agent;
     CREATE INDEX workspaces_agent ON workspaces (agent, id) WHERE state IN ('active', 'lost');
     DROP INDEX IF EXISTS workspaces_active;
     CREATE INDEX workspaces_active ON workspaces (agent, id) WHERE state = 'active';
     CREATE INDEX IF NOT EXISTS tasks_taken ON tasks (id) WHERE state = 'taken';
     CREATE INDEX IF NOT EXISTS messages_sender ON messages (sender, id) WHERE sender <> '';
     CREATE INDEX IF NOT EXISTS messages_all ON messages (at, id) WHERE target = 'all' AND state <> 'replaced';
     CREATE INDEX IF NOT EXISTS messages_hub_all ON messages (id DESC) WHERE sender = '' AND target = 'all';",
];

pub struct Project {
    pub name: String,
    /// What its data are called on the disk.
    pub(crate) file: String,
    /// Which one it is in the hub, and where that is written. Nothing for one that is opened alone.
    pub(crate) listed: OnceLock<(Arc<People>, i64)>,
    /// Everything that is in none of its files and has to be there when it is opened again.
    pub memory: Arc<Memory>,
    /// How much has to be done at least before it is closed again.
    pub(crate) busy: AtomicUsize,
    /// Whoever only waits for it hears when it is closed.
    pub(crate) open: watch::Sender<()>,
    pub(crate) db: Db,
    pub(crate) cache: Cache,
    pub(crate) care: Care,
    /// Where the hub has the data of all projects.
    pub(crate) dir: PathBuf,
    /// Opened when it is needed first, with the rule that it follows.
    pub(crate) mirror: Mutex<Option<(Option<Remote>, Arc<Mirror>)>>,
    /// The contents of files that only its history has.
    pub(crate) past: Past,
    policy: RwLock<Arc<Policy>>,
    versions: RwLock<Arc<Versions>>,
    pub(crate) up_to_date: mind::UpToDate,
    pub(crate) index: Index,
    pub(crate) clones: Clones,
}

impl Project {
    pub fn open(name: &str, path: &Path) -> Result<Arc<Project>> {
        Project::open_with(Arc::default(), name, path)
    }

    /// Opens it for a hub that may know something about it.
    pub(crate) fn open_with(memory: Arc<Memory>, name: &str, path: &Path) -> Result<Arc<Project>> {
        let db = Db::open(path, STEPS)?;
        let care = Care::new(&db, memory.clone())?;
        let index = Index::open(path)?;
        let file = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let dir = path.ancestors().nth(2).unwrap_or(Path::new("")).to_path_buf();
        let project = Arc::new(Project {
            name: name.into(),
            listed: OnceLock::new(),
            memory,
            busy: AtomicUsize::new(0),
            open: watch::Sender::new(()),
            db,
            cache: Cache::default(),
            care,
            past: Past::of(&mirror::place(&dir, &file)),
            file,
            dir,
            mirror: Mutex::default(),
            policy: RwLock::default(),
            versions: RwLock::default(),
            up_to_date: mind::UpToDate::default(),
            index,
            clones: Clones::default(),
        });
        let policy = project.write(|tx| {
            if tx.value::<i64>("SELECT 1 FROM changes LIMIT 1", ())?.is_none() {
                tx.add_change(Change { summary: format!("The beginning of {name}"), ..Change::new(ChangeKind::Start, *EMPTY_TREE) })?;
            }
            tx.value::<Json<Policy>>("SELECT value FROM settings WHERE key = 'policy'", ())
        })?;
        project.memory.presence.goes_on(project.read(|view| view.all("", ()))?);
        *project.policy.write() = Arc::new(policy.unwrap_or_default().0);
        Ok(project)
    }

    /// From now on it knows which one it is. Agents from before they had owners belong to whoever has the
    /// project, and so do those whose person the hub doesn't know any more: `hub.db` was lost.
    pub(crate) fn list(&self, people: &Arc<People>, id: i64, owner: &str) -> Result<()> {
        if self.listed.set((people.clone(), id)).is_err() {
            return Ok(());
        }
        let agents = |view: &View| view.all::<Agent>("WHERE NOT person", ());
        let mut all = self.read(agents)?;
        let lost = people.unknown(all.iter().map(|agent| &*agent.owner).collect())?;
        if !lost.is_empty() {
            self.write(|tx| lost.iter().try_for_each(|lost| tx.run("UPDATE agents SET owner = ?1 WHERE owner = ?2 AND NOT person", (owner, lost)).map(drop)))?;
            all = self.read(agents)?;
        }
        self.memory.presence.goes_on(self.read(|view| view.all("", ()))?);
        people.note_agents(id, &all.into_iter().map(|agent| (agent.name, agent.owner)).collect::<Vec<_>>())
    }

    /// The people who are in it, whoever made it first.
    pub fn people(&self) -> Result<Vec<String>> {
        self.listed.get().map_or(Ok(vec![]), |(people, id)| people.team(*id))
    }

    /// Where people from elsewhere find it, if they do: see [`crate::Hub::origin`].
    pub(crate) fn origin(&self) -> Option<&str> {
        self.listed.get().and_then(|(people, _)| people.origin.get()).map(String::as_str)
    }

    pub(crate) fn is_for_others(&self) -> bool {
        self.origin().is_some()
    }

    /// Whether somebody with an account has this name.
    /// What belongs to nobody is the hub's own, or from before that was written down.
    pub(crate) fn has_in_it(&self, person: &str) -> Result<bool> {
        self.listed.get().filter(|_| !person.is_empty()).map_or(Ok(true), |(people, id)| people.has_in(*id, person))
    }

    pub(crate) fn is_person(&self, name: &str) -> Result<bool> {
        self.listed.get().map_or(Ok(false), |(people, _)| people.read(|db| people::is_person(db, name)))
    }

    /// One moment of the project: whatever is read inside fits together.
    pub fn read<T>(&self, f: impl FnOnce(&View) -> Result<T>) -> Result<T> {
        // Taken first, so that it is never newer than what there is to read.
        let versions = self.versions.read().clone();
        self.db.read(|db| f(&View { project: self, db, versions, people: OnceCell::new() }))
    }

    /// Something is gone for good, and nothing that was worked out from it may stay.
    pub(crate) fn forget_versions(&self) {
        let old = std::mem::take(&mut *self.versions.write());
        drop(old);
    }

    /// Changes something, all or nothing. Keep it short: only one can write at a time.
    pub fn write<T>(&self, f: impl FnOnce(&Tx) -> Result<T>) -> Result<T> {
        self.write_then(f, |result| result)
    }

    /// The same for what is in memory, too: see [`Db::write_then`].
    pub fn write_then<T, U>(&self, f: impl FnOnce(&Tx) -> Result<T>, then: impl FnOnce(T) -> U) -> Result<U> {
        let (mut rings, mut is_new) = (vec![], false);
        let work = |db: &Connection| {
            let tx = Tx { view: View { project: self, db, versions: self.versions.read().clone(), people: OnceCell::new() }, rings: RefCell::default() };
            let before = db.total_changes();
            let result = f(&tx)?;
            rings = tx.rings.into_inner();
            is_new = !rings.is_empty() || db.total_changes() != before;
            Ok(result)
        };
        let result = self.db.write_then(|| self.memory.is_ready(), work, then)?;
        // Only now can others see what happened. Where nothing did, every answer from before is as good as a new one.
        if is_new {
            self.memory.bell.ring(rings);
        }
        Ok(result)
    }

    /// Works something out without holding up others, then writes it. `write` first makes sure that
    /// what was worked out still holds. If not it says `None`, and everything starts over.
    pub fn change<P, T>(&self, work_out: impl Fn(&View) -> Result<P>, write: impl Fn(&Tx, P) -> Result<Option<T>>) -> Result<T> {
        for _ in 0..3 {
            let plan = self.read(&work_out)?;
            if let Some(done) = self.write(|tx| write(tx, plan))? {
                return Ok(done);
            }
        }
        // Nobody can come between now.
        self.write(|tx| write(tx, work_out(tx)?))?.ok_or_else(|| err!("busy", "Others kept changing the same thing.").status(503).next("Try again."))
    }

    pub fn policy(&self) -> Arc<Policy> {
        self.policy.read().clone()
    }

    pub fn set_policy(&self, policy: Policy) -> Result<()> {
        self.change_policy("", |_| Ok(policy))
    }

    /// Makes new rules out of those that hold when nobody else can write, so none that somebody has
    /// just set gets lost. `person` is who has said so, if that matters.
    pub fn change_policy(&self, person: &str, change: impl FnOnce(&Policy) -> Result<Policy>) -> Result<()> {
        let work = |tx: &Tx| {
            let policy = change(&self.policy())?;
            crate::mirror::go_out_as(tx, policy.mirror.as_ref().and_then(|mirror| mirror.person.as_deref()), person)?;
            tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('policy', ?1)", (Json(&policy),))?;
            tx.ring(Topic::Landing);
            Ok(policy)
        };
        self.write_then(work, |policy| *self.policy.write() = Arc::new(policy))
    }
}

/// One moment of a project.
pub struct View<'a> {
    pub project: &'a Project,
    db: &'a Connection,
    pub(crate) versions: Arc<Versions>,
    /// Whose project it is and whose agents are here, once somebody has asked, see [`crate::talk::has_strangers`].
    pub(crate) people: OnceCell<Vec<String>>,
}

impl View<'_> {
    /// Rows of a table: `view.all::<Task>("WHERE state = 'open' ORDER BY id", ())`.
    pub fn all<T: Row>(&self, rest: &str, params: impl Params) -> Result<Vec<T>> {
        let mut statement = self.db.prepare_cached(&select::<T>(rest))?;
        let rows = statement.query_map(params, T::read)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn first<T: Row>(&self, rest: &str, params: impl Params) -> Result<Option<T>> {
        Ok(self.db.prepare_cached(&select::<T>(rest))?.query_row(params, T::read).optional()?)
    }

    /// The first column of every row.
    pub fn column<T: FromSql>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        let mut statement = self.db.prepare_cached(sql)?;
        let rows = statement.query_map(params, |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Every row, one after the other, for tables that are too large to have in memory.
    pub fn each(&self, sql: &str, mut each: impl FnMut(&rusqlite::Row) -> Result<()>) -> Result<()> {
        let mut statement = self.db.prepare(sql)?;
        let mut rows = statement.query(())?;
        while let Some(row) = rows.next()? {
            each(row)?;
        }
        Ok(())
    }

    /// The first column of the first row.
    pub fn value<T: FromSql>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        Ok(self.db.prepare_cached(sql)?.query_row(params, |row| row.get(0)).optional()?)
    }

    /// The first row, as a tuple of its columns.
    pub fn row<T: for<'r> TryFrom<&'r rusqlite::Row<'r>, Error = rusqlite::Error>>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        Ok(self.db.prepare_cached(sql)?.query_row(params, |row| T::try_from(row)).optional()?)
    }

    /// All rows, each as a tuple of its columns.
    pub fn rows<T: for<'r> TryFrom<&'r rusqlite::Row<'r>, Error = rusqlite::Error>>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        let mut statement = self.db.prepare_cached(sql)?;
        let rows = statement.query_map(params, |row| T::try_from(row))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    fn by_id<T: Row>(&self, id: impl ToSql + Display) -> Result<T> {
        let found = self.first("WHERE id = ?1", (&id,))?;
        found.ok_or_else(|| err!("not_found", "There is no {id} in this project.").status(404))
    }

    pub fn task(&self, id: TaskId) -> Result<Task> {
        self.by_id(id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Result<Workspace> {
        self.by_id(id)
    }

    pub fn submission(&self, id: SubmissionId) -> Result<Submission> {
        self.by_id(id)
    }

    pub fn get_change(&self, id: ChangeId) -> Result<Change> {
        self.by_id(id)
    }

    pub fn message(&self, id: MessageId) -> Result<Message> {
        self.by_id(id)
    }

    pub fn checkpoint(&self, id: CheckpointId) -> Result<Checkpoint> {
        self.by_id(id)
    }

    pub fn agent(&self, name: &str) -> Result<Option<Agent>> {
        self.first("WHERE name = ?1", (name,))
    }

    pub fn is_person(&self, name: &str) -> Result<bool> {
        Ok(self.agent(name)?.is_some_and(|agent| agent.person))
    }

    /// The newest change on trunk.
    pub fn head(&self) -> Result<Change> {
        self.first("ORDER BY id DESC LIMIT 1", ())?.ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
    }

    /// Whether a snapshot is trunk, or was.
    pub fn was_trunk(&self, tree: Hash) -> bool {
        self.value::<i64>("SELECT 1 FROM changes WHERE tree = ?1 ORDER BY id DESC LIMIT 1", (tree,)).is_ok_and(|found| found.is_some())
    }

    /// The newest changes that touched a path, after a certain one.
    pub fn changes_of(&self, path: &str, after: ChangeId, limit: u32) -> Result<Vec<Change>> {
        self.all(
            "JOIN change_paths ON change_paths.change = changes.id JOIN paths ON paths.id = change_paths.path
             WHERE paths.path = ?1 AND changes.id > ?2 ORDER BY changes.id DESC LIMIT ?3",
            (path, after, limit),
        )
    }
}

pub(crate) fn select<T: Row>(rest: &str) -> String {
    format!("SELECT {} FROM {} {rest}", T::COLUMNS, T::TABLE)
}

/// A moment in which things change.
pub struct Tx<'a> {
    view: View<'a>,
    rings: RefCell<Vec<Topic>>,
}

impl<'a> Deref for Tx<'a> {
    type Target = View<'a>;
    fn deref(&self) -> &View<'a> {
        &self.view
    }
}

impl Tx<'_> {
    /// Returns how many rows it changed.
    pub fn run(&self, sql: &str, params: impl Params) -> Result<usize> {
        Ok(self.db.prepare_cached(sql)?.execute(params)?)
    }

    /// Returns the id of the new row.
    pub fn insert(&self, sql: &str, params: impl Params) -> Result<i64> {
        Ok(self.db.prepare_cached(sql)?.insert(params)?)
    }

    /// Wakes those who wait for this, as soon as everything is written.
    pub fn ring(&self, topic: Topic) {
        let mut rings = self.rings.borrow_mut();
        if !rings.contains(&topic) {
            rings.push(topic);
        }
    }

    /// Remembers that something happened.
    pub fn event(&self, kind: &str, agent: &str, about: impl Display, text: &str) -> Result<()> {
        self.run("INSERT INTO events (kind, agent, about, text, at) VALUES (?1, ?2, ?3, ?4, ?5)", (kind, agent, about.to_string(), text, now()))?;
        self.ring(Topic::Events);
        Ok(())
    }

    pub fn path_id(&self, path: &str) -> Result<i64> {
        match self.value("SELECT id FROM paths WHERE path = ?1", (path,))? {
            Some(id) => Ok(id),
            None => self.insert("INSERT INTO paths (path) VALUES (?1)", (path,)),
        }
    }

    /// Adds a change to the end of trunk.
    pub fn add_change(&self, mut change: Change) -> Result<Change> {
        let before: Option<Change> = self.first("ORDER BY id DESC LIMIT 1", ())?;
        let (parent, old_tree) = before.as_ref().map_or((ChangeId(0), *EMPTY_TREE), |c| (c.id, c.tree));
        change.id = ChangeId(parent.0 + 1);
        change.hash = chain(before.as_ref().map(|c| c.hash), &change)?;
        let view: &View = self;
        let deltas = diff_trees(view, old_tree, change.tree)?;
        let moved: HashMap<&str, &str> =
            knujia_core::merge::renames(view, &deltas)?.into_iter().map(|(gone, new)| (&*new.path, &*gone.path)).collect();
        counts::at_once(view, &mut change, &deltas, moved.len())?;
        let c = &change;
        self.run(
            "INSERT INTO changes (id, hash, tree, kind, agent, model, task, submission, summary, why, ruled_out, people, detail, at, person, day, files, added, removed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            rusqlite::params![c.id, c.hash, c.tree, c.kind, c.agent, c.model, c.task, c.submission, c.summary, c.why, c.ruled_out, c.people, c.detail, c.at, c.person, c.day, c.files, c.added, c.removed],
        )?;
        self.touches(change.id, &deltas, &moved)?;
        Ok(change)
    }

    /// Remembers which files a change touched.
    pub fn touches(&self, change: ChangeId, deltas: &[Delta], moved: &HashMap<&str, &str>) -> Result<()> {
        for delta in deltas {
            let from = moved.get(&*delta.path).map(|from| self.path_id(from)).transpose()?;
            self.run("INSERT INTO change_paths (path, change, moved_from) VALUES (?1, ?2, ?3)", (self.path_id(&delta.path)?, change, from))?;
        }
        Ok(())
    }
}

/// The hash of a change covers the one before it, so nobody can alter the past unnoticed.
pub fn chain(before: Option<Hash>, c: &Change) -> Result<Hash> {
    let fields = (before, c.id, c.tree, c.kind, &c.agent, &c.model, c.task, c.submission, &c.summary, &c.why, &c.ruled_out, &c.people, &c.detail.0, c.at);
    Ok(Hash::of(&serde_json::to_vec(&fields)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_said_before_there_was_one_chat_is_in_it() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("p.db");
        let before = STEPS.iter().position(|step| step.contains("messages DROP COLUMN options")).unwrap();
        Db::open(&path, &STEPS[..before])
            .unwrap()
            .write(|db| {
                db.execute_batch(
                    "INSERT INTO agents (name, person, model, session, at, seen) VALUES ('ann', 0, '', 's', 1, 2), ('pat', 1, '', 't', 3, 4);
                     INSERT INTO messages (sender, target, text, options, about, state, agent, due, at) VALUES
                       ('pat', 'team', 'Search is slow.', '[]', 'the search field', 'open', 'ann', 5, 1), ('ann', 'person', 'Red or blue?', '[\"Red\"]', '', 'decided', NULL, NULL, 2),
                       ('pat', 'ann', 'Red.', '[]', '', 'said', NULL, NULL, 3), ('ann', 'src/a.rs, T1', 'It is generated.', '[]', '', 'said', NULL, NULL, 4), ('', '', 'C1 is there.', '[]', '', 'said', NULL, NULL, 5);
                     INSERT INTO receipts (agent, message, rank) VALUES ('ann', 1, 0);",
                )?;
                Ok(())
            })
            .unwrap();
        let project = Project::open("p", &path).unwrap();
        let all: Vec<(String, String, String)> = project.read(|view| view.rows("SELECT target, text, state FROM messages ORDER BY id", ())).unwrap();
        let all: Vec<_> = all.iter().map(|(target, text, state)| (target.as_str(), text.as_str(), state.as_str())).collect();
        assert_eq!(all, [
            ("all", "Search is slow. (about the search field)", "said"), ("all", "Red or blue?", "answered"), ("", "@ann Red.", "said"),
            ("src/a.rs, T1", "It is generated.", "said"), ("", "C1 is there.", "said"),
        ]);
        assert_eq!(project.read(|view| view.value::<i64>("SELECT rank FROM receipts", ())).unwrap(), Some(2));
    }

    /// Its agents keep their programs, and a rule that is gone doesn't lose the others.
    #[test]
    fn an_old_project_goes_on_with_what_was_known() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("p.db");
        let old = Db::open(&path, &STEPS[..11]).unwrap();
        old.write(|db| {
            db.execute_batch(
                "INSERT INTO agents (name, person, model, session, at, seen) VALUES ('ann', 0, 'claude-opus-5-6', 's', 1, 2), ('ben', 0, '', 't', 3, 4), ('cid', 0, '', 'u', 5, 6);
                 INSERT INTO crew (agent, program, model, dir, session, until, strikes, trouble) VALUES ('ben', 'codex', '', '', '', 0, 0, ''), ('cid', 'agy', '', '', '', 0, 0, '');
                 INSERT INTO settings (key, value) VALUES ('policy', '{\"checks\":[],\"approvals\":2,\"agents\":3}');",
            )?;
            Ok(())
        })
        .unwrap();
        drop(old);
        let project = Project::open("p", &path).unwrap();
        assert_eq!(*project.policy(), Policy { approvals: 2, ..Policy::default() });
        project
            .read(|view| {
                assert_eq!(view.value::<i64>("PRAGMA user_version", ())?, Some(STEPS.len() as i64));
                assert_eq!(view.column::<String>("SELECT program FROM agents ORDER BY id", ())?, ["", "codex", "antigravity"]);
                assert!(view.value::<i64>("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'changes_tree'", ())?.is_some());
                assert_eq!(
                    view.value::<String>("SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'receipts_message'", ())?,
                    Some("receipts_message".into())
                );
                Ok(())
            })
            .unwrap();
    }

    /// What people had wished for goes on as plain tasks, in their words. What they would notice of a task
    /// is only kept with what has landed.
    #[test]
    fn data_from_before_a_task_was_a_task_go_on_with_all_words() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("p.db");
        let old = Db::open(&path, &STEPS[..17]).unwrap();
        old.write(|db| {
            db.execute_batch(
                r#"INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, fresh, people, result, at, updated) VALUES
                     ('A shop', '', 1, 'open', 'pat', 'A shop for hats, open at night', NULL, 0, '', '', 1, 1),
                     ('Shelves', 'Of wood.', 1, 'taken', 'ann', '', 1, 0, 'Hats have a place', '', 1, 1),
                     ('Faster', 'In src/a.rs.', 1, 'done', 'pat', 'Faster', NULL, 0, '', 'C1', 1, 1),
                     ('Try it', '', 1, 'open', 'hub', '', 3, 1, '', '', 1, 1);
                   INSERT INTO task_needs (task, needs) VALUES (1, 2);
                   INSERT INTO settings VALUES ('policy', '{"checks":[{"name":"test","run":"true"},{"name":"fast","run":"time","measure":{"unit":"ms","goal":5.0,"wish":3}}],"approvals":1}');"#,
            )?;
            Ok(())
        })
        .unwrap();
        drop(old);
        let project = Project::open("p", &path).unwrap();
        assert_eq!(project.policy().approvals, 1);
        assert_eq!(project.policy().checks.iter().map(|check| check.measure.as_ref().map(|m| m.goal)).collect::<Vec<_>>(), [None, Some(5.0)]);
        project
            .read(|view| {
                let all: Vec<Task> = view.all("ORDER BY id", ())?;
                let all: Vec<_> = all.iter().map(|t| (t.title.as_str(), t.spec.as_str(), t.state)).collect();
                assert_eq!(all[0], ("A shop", "A shop for hats, open at night", TaskState::Open));
                assert_eq!(all[1], ("Shelves", "Of wood.", TaskState::Taken));
                assert_eq!(all[2], ("Faster", "In src/a.rs.", TaskState::Done));
                assert_eq!(all[3].2, TaskState::Cancelled);
                assert_eq!(crate::tasks::unmet(view, TaskId(1))?.len(), 1);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn an_older_project_upgrades_cleanly_with_all_bundled_indexes() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("upgrade.db");
        let prev_len = STEPS.len() - 1;
        let old = Db::open(&path, &STEPS[..prev_len]).unwrap();
        let t = now();
        let ckpt_tree = Hash::of(b"old-checkpoint-tree");
        old.write(|db| {
            db.execute(
                "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at)
                 VALUES (1, ?1, ?2, 'start', '', '', 'begin', '', '', '', '{}', ?3)",
                (*EMPTY_TREE, *EMPTY_TREE, t),
            )?;
            db.execute(
                "INSERT INTO agents (name, person, model, session, at, seen, heard, owner)
                 VALUES ('pat', 1, '', 'sp', ?1, ?1, ?1, 'pat'), ('ann', 0, '', 'sa', ?1, ?1, ?1, 'pat'), ('bob', 0, '', 'sb', ?1, ?1, ?1, 'pat')",
                (t,),
            )?;
            db.execute(
                "INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated)
                 VALUES ('Done', '', 1, 'done', 'bob', 'pat', 'ok', ?1, ?1), ('Active', 'src/a.rs', 1, 'taken', 'bob', 'pat', '', ?1, ?1)",
                (t,),
            )?;
            db.execute(
                "INSERT INTO workspaces (agent, task, state, base, base_tree, tree, note, conflicts, at, updated)
                 VALUES ('pat', 1, 'closed', 1, ?1, ?2, '', '[]', ?3, ?3)",
                (*EMPTY_TREE, ckpt_tree, t),
            )?;
            db.execute(
                "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at)
                 VALUES (1, 1, ?1, ?2, '[]', '', 0, ?3)",
                (*EMPTY_TREE, ckpt_tree, t),
            )?;
            db.execute(
                "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work, worse)
                 VALUES (?1, 'test', 'cargo test', 0, 'fail', 10, 0, ?2, '[1]', 0)",
                (*EMPTY_TREE, t),
            )?;
            db.execute(
                "INSERT INTO messages (sender, target, text, state, at)
                 VALUES ('', 'all', 'Hub notice', 'said', ?1), ('pat', 'all', 'Team note', 'said', ?1), ('bob', '', '@ann Ready?', 'open', ?1)",
                (t,),
            )?;
            db.execute("INSERT INTO receipts (agent, message, rank, at, read) VALUES ('ann', 3, 1, ?1, ?1)", (t,))?;
            Ok(())
        })
        .unwrap();
        drop(old);

        let project = Project::open("upgrade", &path).unwrap();
        project
            .read(|view| {
                assert_eq!(view.value::<i64>("PRAGMA user_version", ())?, Some(STEPS.len() as i64));
                for idx in [
                    "checkpoints_tree",
                    "check_runs_failed_work",
                    "workspaces_all_agent",
                    "tasks_taken",
                    "messages_sender",
                    "messages_all",
                    "messages_hub_all",
                ] {
                    assert!(
                        view.value::<i64>("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1", (idx,))?.is_some(),
                        "missing upgraded index {idx}"
                    );
                }
                assert_eq!(crate::talk::told_all(view)?.as_deref(), Some("Hub notice"));
                assert_eq!(crate::talk::workers_for_test(view, "src/a.rs")?, vec!["bob".to_string()]);
                assert_eq!(
                    view.value::<ChangeId>(
                        "SELECT base FROM checkpoints WHERE tree = ?1 AND workspace IN (SELECT id FROM workspaces WHERE agent = 'pat') ORDER BY id DESC LIMIT 1",
                        (ckpt_tree,),
                    )?,
                    Some(ChangeId(1))
                );
                assert_eq!(view.value::<i64>("SELECT count(*) FROM check_runs WHERE NOT forgotten AND (worse OR NOT passed) AND work <> '[]'", ())?, Some(1));
                // Verify narrower workspace indexes still beat `workspaces_all_agent` on unanalyzed tie-breaks.
                let plan = |sql: &str| -> Result<String> {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), ())?;
                    Ok(rows.into_iter().map(|(_, _, _, d)| d).collect::<Vec<_>>().join(" | "))
                };
                assert!(plan("SELECT id FROM workspaces WHERE agent = 'ann' AND state = 'active' ORDER BY id DESC")?.contains("workspaces_active"));
                assert!(plan("SELECT id FROM workspaces WHERE agent = 'ann' AND state IN ('active', 'lost')")?.contains("workspaces_agent"));
                assert!(plan("SELECT id FROM workspaces WHERE task = 1 AND agent = 'ann' AND state = 'closed'")?.contains("workspaces_task"));
                assert!(plan("SELECT id FROM workspaces WHERE agent = 'ann' AND review IS NOT NULL ORDER BY id DESC LIMIT 1")?.contains("workspaces_all_agent"));
                let on_top = plan("SELECT base FROM checkpoints WHERE tree = X'00' AND workspace IN (SELECT id FROM workspaces WHERE agent = 'pat') ORDER BY id DESC LIMIT 1")?;
                assert!(on_top.contains("SEARCH checkpoints USING INDEX checkpoints_tree (tree=?)"), "{on_top}");
                assert!(!on_top.contains("USE TEMP B-TREE FOR ORDER BY"), "{on_top}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    #[ignore]
    fn bench_hub_sql_indexes_talk_reviews() {
        use crate::hub::{Caller, Ctx};
        use knujia_core::objects::{Draft, Edits, FileRef, Kind};
        use knujia_core::policy::Policy;
        use knujia_core::time::Millis;
        use serde_json::json;
        use std::collections::BTreeMap;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench50a", &dir.path().join("bench50a.db")).unwrap();
        project.set_policy(Policy { approvals: 0, ..Policy::default() }).unwrap();

        let pat = project.meet(&Caller::person("pat"), true).unwrap();
        let ann = project.meet(&Caller { name: "ann".into(), owner: "pat".into(), session: "s_ann".into(), ..Caller::default() }, true).unwrap();
        let bob = project.meet(&Caller { name: "bob".into(), owner: "pat".into(), session: "s_bob".into(), ..Caller::default() }, true).unwrap();
        let cid = project.meet(&Caller { name: "cid".into(), owner: "pat".into(), session: "s_cid".into(), ..Caller::default() }, true).unwrap();
        let away = project.meet(&Caller { name: "away".into(), owner: "pat".into(), session: "s_away".into(), ..Caller::default() }, true).unwrap();
        let joiner = project.meet(&Caller { name: "joiner".into(), owner: "pat".into(), session: "s_joiner".into(), ..Caller::default() }, true).unwrap();
        let mut workers_pool = vec![ann.clone(), bob.clone(), cid.clone()];
        for i in 0..7 {
            workers_pool.push(
                project
                    .meet(&Caller { name: format!("bot{i}"), owner: "pat".into(), session: format!("s_bot{i}"), ..Caller::default() }, true)
                    .unwrap(),
            );
        }
        // Put `away` offline and keep active agents online.
        project.let_pass(crate::team::PATIENCE + Duration::from_secs(5));
        for c in workers_pool.iter().chain([&joiner]) {
            project.meet(c, true).unwrap();
        }
        assert!(!project.is_here(&away.name));
        let _ = &pat;

        let t_now = now();
        let (
            unread_direct_ids,
            unread_all_ids,
            hub_all_ids,
            sub_join,
            ws_join,
            failed_run_ids,
            target_ckpt_tree,
            target_edit_file,
            base_max_msg,
            base_max_event,
        ) = project
            .write(|tx| {
                // Create blobs/trees for checkpoints and edits.
                let mut draft = Draft::new(&**tx);
                let ckpt_blob = b"checkpoint snapshot content\n";
                let ckpt_file = FileRef { kind: Kind::File, hash: Hash::of(ckpt_blob) };
                draft.new.blobs.insert(ckpt_file.hash, ckpt_blob.as_slice().into());
                let mut edits = Edits::new();
                edits.insert("src/ckpt.rs".into(), Some(ckpt_file));
                let target_ckpt_tree = draft.apply(*EMPTY_TREE, &edits)?.tree;

                let edit_blob = b"active unlanded edit\n";
                let target_edit_file = FileRef { kind: Kind::File, hash: Hash::of(edit_blob) };
                draft.new.blobs.insert(target_edit_file.hash, edit_blob.as_slice().into());
                let mut edits2 = Edits::new();
                edits2.insert("src/unlanded.rs".into(), Some(target_edit_file));
                let edit_tree = draft.apply(*EMPTY_TREE, &edits2)?.tree;
                tx.put(&tx.pack(draft.new)?)?;

                // 1. 10,000 done/cancelled tasks + 5 taken tasks.
                {
                    let mut st_task = tx.db.prepare(
                        "INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated)
                         VALUES (?1, ?2, 1, ?3, ?4, 'pat', ?5, ?6, ?6)",
                    )?;
                    for i in 0..10_000usize {
                        let state = if i % 5 == 0 { "cancelled" } else { "done" };
                        let agent = if state == "done" { Some("bob") } else { None };
                        st_task.execute((format!("Done task {i}"), format!("Edit src/mod_{}/f.rs", i % 50), state, agent, "ok", t_now - 100_000 + i as Millis))?;
                    }
                    for i in 0..5usize {
                        st_task.execute((format!("Taken task {i}"), format!("Edit src/hot_{i}.rs"), "taken", Some("bob"), "", t_now - 100 + i as Millis))?;
                    }
                }
                let taken_task_id = TaskId(10_005);

                // 2. 10,000 closed workspaces (spread across agents, plus a closed review workspace for `ann` and closed workspaces for `away`).
                let ws_sub = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', 'closed', 1, ?1, ?1, '', '[]', 1, 1)",
                    (*EMPTY_TREE,),
                )?);
                let sub_decided = SubmissionId(tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                     VALUES (?1, 'bob', '', ?2, 1, ?2, ?2, 'landed', 'w', '', '[]', '[]', 0, 'landed', '{}', 1, 1)",
                    (ws_sub, *EMPTY_TREE),
                )?);
                let added_detail = json!({ "changed_in_review": [{ "by": "bob", "edits": ["a.rs"] }] }).to_string();
                let sub_asked = SubmissionId(tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                     VALUES (?1, 'ann', '', ?2, 1, ?2, ?2, 'repaired', 'w', '', '[]', '[]', 0, 'open', ?3, 1, 1)",
                    (ws_sub, *EMPTY_TREE, added_detail),
                )?);
                let sub_join = SubmissionId(tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                     VALUES (?1, 'bob', '', ?2, 1, ?2, ?2, 'for join', 'w', '', '[]', '[]', 0, 'open', '{}', 1, 1)",
                    (ws_sub, *EMPTY_TREE),
                )?);
                tx.run(
                    "INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'bob', '', 'approve', 'ok', '[]', 1)",
                    (sub_asked,),
                )?;
                let ws_join_id = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('cid', ?1, 'active', 1, ?2, ?2, '', '[]', 1, 1)",
                    (sub_join, *EMPTY_TREE),
                )?);

                let mut pat_ws_ids = Vec::new();
                {
                    let mut st_ws = tx.db.prepare(
                        "INSERT INTO workspaces (agent, task, review, state, base, base_tree, tree, note, conflicts, at, updated)
                         VALUES (?1, ?2, ?3, 'closed', 1, ?4, ?4, '', '[]', ?5, ?5)",
                    )?;
                    let other_bots = ["bob", "bot0", "bot1", "bot2", "bot3", "bot4", "bot5", "bot6"];
                    for i in 0..10_000usize {
                        let agent = if i < 500 && i % 5 == 0 {
                            "ann"
                        } else if i % 10 == 1 {
                            "away"
                        } else if i % 10 == 2 {
                            "pat"
                        } else {
                            other_bots[i % other_bots.len()]
                        };
                        let task = if agent == "away" {
                            Some(if i == 101 { taken_task_id.0 } else { ((i % 9_999) + 1) as i64 })
                        } else {
                            Some(((i % 9_999) + 1) as i64)
                        };
                        let review = (agent == "ann" && i == 475).then_some(sub_decided.0);
                        let id = st_ws.insert((agent, task, review, *EMPTY_TREE, i as Millis))?;
                        if agent == "pat" {
                            pat_ws_ids.push(id);
                        }
                    }
                }
                // One active workspace of `ann` editing `src/unlanded.rs` for `whose::landed`.
                let ws_edit = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', 'active', 1, ?1, ?2, '', '[]', 20000, 20000)",
                    (*EMPTY_TREE, edit_tree),
                )?);
                let unlanded_pid = tx.path_id("src/unlanded.rs")?;
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (unlanded_pid, ws_edit))?;

                // 3. 20,000 checkpoints across workspaces, with the target checkpoint near the middle.
                {
                    let mut st_ck = tx.db.prepare(
                        "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at)
                         VALUES (?1, 1, ?2, ?3, '[]', '', 0, ?4)",
                    )?;
                    for i in 0..20_000usize {
                        let ws_id = pat_ws_ids[i % pat_ws_ids.len()];
                        let tree = if i == 10_000 {
                            target_ckpt_tree
                        } else {
                            Hash::of(&i.to_le_bytes())
                        };
                        st_ck.execute((ws_id, *EMPTY_TREE, tree, i as Millis))?;
                    }
                }

                // 4. 20,000 check_runs with only 10 unforgotten failed runs with non-empty work.
                let mut failed_run_ids = Vec::new();
                {
                    let mut st_cr = tx.db.prepare(
                        "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work, worse)
                         VALUES (?1, 'test', 'cargo test', ?2, '', 10, ?3, ?4, ?5, ?6)",
                    )?;
                    let join_work = format!("[{}]", sub_join.0);
                    for i in 0..20_000usize {
                        let (passed, forgotten, worse, work_json) = if i < 10 {
                            (false, false, false, join_work.as_str())
                        } else if i % 5 == 0 {
                            (false, true, false, join_work.as_str())
                        } else if i % 7 == 0 {
                            (false, false, false, "[]")
                        } else {
                            (true, false, false, "[]")
                        };
                        let id = st_cr.insert((*EMPTY_TREE, passed, forgotten, i as Millis, work_json, worse))?;
                        if i < 10 {
                            failed_run_ids.push(id);
                        }
                    }
                }

                // 5. 50,000 messages + 50,000 receipts for `ann` (almost all read).
                let mut hub_all_ids = Vec::new();
                let mut unread_direct_ids = Vec::new();
                let mut unread_all_ids = Vec::new();
                {
                    let mut st_msg = tx.db.prepare(
                        "INSERT INTO messages (sender, target, text, reply_to, state, at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )?;
                    let mut st_rcpt = tx.db.prepare(
                        "INSERT INTO receipts (agent, message, rank, given, at, read)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )?;
                    let senders = ["bob", "cid", "pat", "bot0", "bot1", "bot2"];
                    let mut open_q_ids = Vec::new();
                    for i in 0..50_000usize {
                        let at = if i >= 49_950 { t_now - (50_000 - i) as Millis * 100 } else { t_now - 2 * 24 * 3_600_000 + i as Millis };
                        let (sender, target, text, reply_to, state): (&str, String, String, Option<i64>, &str) = if i == 100 {
                            ("", "all".into(), "Old hub rule".into(), None, "replaced")
                        } else if i == 200 {
                            ("", "all".into(), "Current hub rule".into(), None, "said")
                        } else if (40_000..40_005).contains(&i) {
                            // 5 open questions from 3 senders (bob, cid, pat) earlier in history
                            let q_sender = ["bob", "cid", "pat", "bob", "cid"][i - 40_000];
                            (q_sender, "".into(), format!("@ann Question {i}?"), None, "open")
                        } else if i == 40_010 {
                            // Reply from ann asking back on first open question
                            ("ann", "".into(), "@bob Clarify?".into(), open_q_ids.first().copied(), "open")
                        } else if i > 40_010 && i % 400 == 0 {
                            // Occasional message from ann after open questions (replying to old msg or asking)
                            ("ann", "".into(), format!("@bob Still checking {i}?"), None, "open")
                        } else if (49_961..49_981).contains(&i) {
                            let s = if i % 2 == 0 { "pat" } else { "bob" };
                            (s, "all".into(), format!("Broadcast {i}."), None, "said")
                        } else if i == 49_990 {
                            // Hub notification for `reviews::asked`
                            ("", sub_asked.to_string(), "Reviewer repaired your submission.".into(), None, "said")
                        } else {
                            let s = senders[i % senders.len()];
                            (s, "".into(), format!("History message {i}."), None, "said")
                        };
                        let msg_id = st_msg.insert((sender, target.as_str(), text.as_str(), reply_to, state, at))?;
                        if i == 100 || i == 200 {
                            hub_all_ids.push(msg_id);
                        }
                        if (40_000..40_005).contains(&i) {
                            open_q_ids.push(msg_id);
                        }
                        let rank = if (40_000..40_005).contains(&i) {
                            1
                        } else if i == 49_990 {
                            3
                        } else if target == "all" {
                            5
                        } else {
                            2
                        };
                        st_rcpt.execute(("ann", msg_id, rank, Some("old"), Some(at), Some(at)))?;
                        // Give bob/cid/pat realistic receipt history after the open questions too.
                        if i >= 40_005 {
                            let recip = ["bob", "cid", "pat"][i % 3];
                            st_rcpt.execute((recip, msg_id, 2i64, Some("old"), Some(at), Some(at)))?;
                        }
                        if i == 40_010 {
                            st_rcpt.execute(("bob", msg_id, 1, Some("old"), Some(at), Some(at)))?;
                        }
                        if i == 49_992 || i == 49_993 {
                            unread_direct_ids.push(msg_id);
                        }
                        if (49_970..49_978).contains(&i) {
                            unread_all_ids.push(msg_id);
                        }
                    }
                }

                let ws_join = tx.workspace(ws_join_id)?;
                let sub_join = tx.submission(sub_join)?;
                let base_max_msg: i64 = tx.value("SELECT coalesce(max(id), 0) FROM messages", ())?.unwrap_or(0);
                let base_max_event: i64 = tx.value("SELECT coalesce(max(id), 0) FROM events", ())?.unwrap_or(0);
                Ok((unread_direct_ids, unread_all_ids, hub_all_ids, sub_join, ws_join, failed_run_ids, target_ckpt_tree, target_edit_file, base_max_msg, base_max_event))
            })
            .unwrap();

        // Print EXPLAIN QUERY PLAN for every target query.
        let print_eqp = |label: &str, sql: &str| {
            let lines: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), ())?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            eprintln!("EQP [{label}]: {}", lines.join(" | "));
        };

        eprintln!("=== EXPLAIN QUERY PLAN (populated, no ANALYZE) ===");
        print_eqp(
            "desk::on_top_of",
            "SELECT base FROM checkpoints WHERE tree = X'00' AND workspace IN (SELECT id FROM workspaces WHERE agent = 'pat') ORDER BY id DESC LIMIT 1",
        );
        print_eqp(
            "reviews::asked",
            "SELECT ifnull(r.read, r.given) IS NOT NULL FROM receipts r CROSS JOIN messages m ON m.id = r.message WHERE r.agent = 'ann' AND m.sender = '' AND m.target = 'S2' ORDER BY r.message DESC LIMIT 1",
        );
        print_eqp(
            "reviews::decided_without",
            "SELECT id FROM workspaces INDEXED BY workspaces_all_agent WHERE agent = 'ann' AND review IS NOT NULL ORDER BY id DESC LIMIT 1",
        );
        print_eqp(
            "reviews::join",
            "UPDATE check_runs INDEXED BY check_runs_failed_work SET forgotten = 1 WHERE NOT forgotten AND (worse OR NOT passed) AND work <> '[]' AND EXISTS (SELECT 1 FROM json_each(work) WHERE value = 3)",
        );
        print_eqp(
            "talk::news first rank",
            "SELECT r.rank FROM receipts r INDEXED BY receipts_unread WHERE r.agent = 'ann' AND r.read IS NULL AND (r.given IS NULL OR r.at < 1) ORDER BY r.rank, r.message LIMIT 1",
        );
        print_eqp(
            "talk::news mine",
            "SELECT 1 FROM receipts INDEXED BY receipts_unread WHERE agent = '@pat' AND read IS NULL LIMIT 1",
        );
        print_eqp(
            "talk::news ready (one)",
            "SELECT messages.id FROM messages JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = 'ann' AND r.read IS NULL AND r.rank <= 2 ORDER BY r.rank, r.message LIMIT 8",
        );
        print_eqp(
            "talk::news next<5",
            "SELECT messages.id FROM messages JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = 'ann' AND r.read IS NULL AND (r.given IS NULL OR r.at < 1) AND r.rank < 5 ORDER BY r.rank, r.message LIMIT 9",
        );
        print_eqp(
            "talk::news newest=5",
            "SELECT messages.id FROM messages JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = 'ann' AND r.read IS NULL AND (r.given IS NULL OR r.at < 1) AND r.rank = 5 ORDER BY sender = 'pat' DESC, sender IN (SELECT name FROM agents WHERE person) DESC, r.message DESC LIMIT 3",
        );
        print_eqp(
            "talk::news delete=5",
            "DELETE FROM receipts AS r INDEXED BY receipts_unread WHERE r.agent = 'ann' AND r.read IS NULL AND (r.given IS NULL OR r.at < 1) AND r.rank = 5",
        );
        print_eqp(
            "talk::cut",
            "SELECT m.id, CASE WHEN a.person THEN a.name ELSE a.owner END AS whose FROM receipts r INDEXED BY receipts_unread CROSS JOIN messages m ON m.id = r.message JOIN agents a ON a.name = m.sender WHERE r.agent = 'ann' AND r.read IS NULL AND (r.given IS NULL OR r.at < 1) AND r.rank < 5 AND (whose = '' OR whose <> 'pat') ORDER BY m.id DESC",
        );
        print_eqp(
            "talk::waiting replies",
            "SELECT a.id, a.text, a.reply_to FROM messages a INDEXED BY messages_sender CROSS JOIN receipts r ON r.agent = 'bob' AND r.message = a.id WHERE a.sender = 'ann' AND a.sender <> '' AND a.id > 40000 AND r.rank <= 2 ORDER BY a.id",
        );
        print_eqp(
            "talk::catch_up",
            "SELECT id FROM messages INDEXED BY messages_all WHERE at > 1 AND target = 'all' AND (sender = '' OR sender IN (SELECT name FROM agents WHERE person)) AND state <> 'replaced'",
        );
        print_eqp(
            "talk::told_all",
            "SELECT text FROM messages INDEXED BY messages_hub_all WHERE sender = '' AND target = 'all' AND state <> 'replaced' ORDER BY id DESC LIMIT 1",
        );
        print_eqp(
            "talk::tell_all drop",
            "DELETE FROM receipts INDEXED BY receipts_message WHERE read IS NULL AND message IN (SELECT id FROM messages INDEXED BY messages_hub_all WHERE sender = '' AND target = 'all')",
        );
        print_eqp(
            "talk::workers",
            "SELECT id FROM tasks INDEXED BY tasks_taken WHERE state = 'taken'",
        );
        print_eqp(
            "talk::tell_sender",
            "SELECT t.id, t.agent FROM tasks t INDEXED BY tasks_taken CROSS JOIN workspaces w INDEXED BY workspaces_task ON w.task = t.id WHERE t.state = 'taken' AND t.agent <> 'away' AND w.agent = 'away' ORDER BY w.id DESC LIMIT 1",
        );
        print_eqp(
            "tasks::more_may_come busy",
            "SELECT agent FROM tasks INDEXED BY tasks_taken WHERE state = 'taken' AND agent IS NOT NULL",
        );
        print_eqp(
            "whose::landed edited",
            "SELECT id FROM workspaces WHERE agent IN (SELECT name FROM agents WHERE owner = 'pat') AND id IN (SELECT e.workspace FROM edits e JOIN paths p ON p.id = e.path WHERE p.path = 'src/unlanded.rs') ORDER BY id DESC LIMIT 50",
        );
        print_eqp(
            "whose::whose saved",
            "SELECT k.tree, k.base_tree, w.agent, a.owner FROM agents a CROSS JOIN workspaces w INDEXED BY workspaces_all_agent ON w.agent = a.name CROSS JOIN checkpoints k INDEXED BY checkpoints_workspace ON k.workspace = w.id WHERE a.owner <> 'pat' ORDER BY k.id DESC LIMIT 20001",
        );

        fn measure_fn(label: &str, mut setup: impl FnMut(), mut f: impl FnMut()) {
            setup();
            f(); // warm up prepared statement cache
            setup();
            let probe_start = Instant::now();
            f();
            let probe = probe_start.elapsed();
            let iters: usize = if probe > Duration::from_millis(20) {
                3
            } else if probe > Duration::from_millis(2) {
                10
            } else if probe > Duration::from_micros(200) {
                50
            } else {
                200
            };
            const RUNS: usize = 5;
            let mut runs_us = Vec::with_capacity(RUNS);
            for _ in 0..RUNS {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    setup();
                    let start = Instant::now();
                    f();
                    total += start.elapsed();
                }
                runs_us.push(total.as_secs_f64() * 1e6 / iters as f64);
            }
            let mut sorted = runs_us.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let median = sorted[sorted.len() / 2];
            eprintln!("BENCH {label:<34} iters={iters:<3} median_us={median:>9.1}  runs_us={runs_us:.1?}");
        }

        let ctx_ann = Ctx { project: &project, who: &ann, id: "bench-call", late: false };

        // 1. talk::news idle no-unread fast path
        measure_fn(
            "talk_news_idle",
            || {},
            || {
                let out = crate::talk::news(&ctx_ann, None).unwrap();
                assert!(out.is_empty());
                std::hint::black_box(out);
            },
        );

        // 2. talk::news unread delivery + rank-5 trim path
        measure_fn(
            "talk_news_unread_and_trim",
            || {
                project.memory.told_all.lock().remove("ann");
                project
                    .write(|tx| {
                        for &id in &unread_direct_ids {
                            tx.run("UPDATE receipts SET given = NULL, at = NULL, read = NULL, rank = 2 WHERE agent = 'ann' AND message = ?1", (id,))?;
                        }
                        for &id in &unread_all_ids {
                            tx.run("INSERT OR REPLACE INTO receipts (agent, message, rank, given, at, read) VALUES ('ann', ?1, 5, NULL, NULL, NULL)", (id,))?;
                        }
                        Ok(())
                    })
                    .unwrap();
            },
            || {
                let out = crate::talk::news(&ctx_ann, None).unwrap();
                assert!(out.iter().any(|l| l.contains("more in the chat")), "{out:?}");
                std::hint::black_box(out);
            },
        );
        // Restore ann receipts to all read so subsequent benches see clean state.
        project
            .write(|tx| {
                for &id in unread_direct_ids.iter().chain(&unread_all_ids) {
                    tx.run("INSERT OR REPLACE INTO receipts (agent, message, rank, given, at, read) VALUES ('ann', ?1, 2, 'old', 1, 1)", (id,))?;
                }
                Ok(())
            })
            .unwrap();

        // 3. talk::waiting
        measure_fn(
            "talk_waiting",
            || {},
            || {
                let out = project.read(|view| crate::talk::waiting(view, "ann")).unwrap();
                assert_eq!(out.len(), 5);
                std::hint::black_box(out);
            },
        );

        // 4. talk::forgotten
        measure_fn(
            "talk_forgotten",
            || {},
            || {
                let out = project.read(|view| crate::talk::forgotten(view, "ann")).unwrap();
                assert_eq!(out.len(), 3);
                std::hint::black_box(out);
            },
        );

        // 5. talk::catch_up
        measure_fn(
            "talk_catch_up",
            || {
                project.write(|tx| tx.run("DELETE FROM receipts WHERE agent = ?1", (&joiner.name,))).unwrap();
            },
            || {
                project.write(|tx| crate::talk::catch_up(tx, &joiner.name)).unwrap();
            },
        );

        // 6. talk::told_all
        measure_fn(
            "talk_told_all",
            || {},
            || {
                let out = project.read(crate::talk::told_all).unwrap();
                assert_eq!(out.as_deref(), Some("Current hub rule"));
                std::hint::black_box(out);
            },
        );

        // 7. talk::tell_all
        let mut tell_all_seq = 0u64;
        measure_fn(
            "talk_tell_all",
            || {
                project
                    .write(|tx| {
                        tx.run("DELETE FROM receipts WHERE message > ?1", (base_max_msg,))?;
                        tx.run("DELETE FROM messages WHERE id > ?1", (base_max_msg,))?;
                        tx.run("DELETE FROM events WHERE id > ?1", (base_max_event,))?;
                        tx.run("UPDATE messages SET state = 'said' WHERE id = ?1", (hub_all_ids[1],))?;
                        Ok(())
                    })
                    .unwrap();
            },
            || {
                tell_all_seq += 1;
                let msg = format!("New hub rule {tell_all_seq}");
                project.write(|tx| crate::talk::tell_all(tx, &msg)).unwrap();
            },
        );
        // Restore hub_all state after tell_all bench.
        project
            .write(|tx| {
                tx.run("DELETE FROM receipts WHERE message > ?1", (base_max_msg,))?;
                tx.run("DELETE FROM messages WHERE id > ?1", (base_max_msg,))?;
                tx.run("DELETE FROM events WHERE id > ?1", (base_max_event,))?;
                tx.run("UPDATE messages SET state = 'said' WHERE id = ?1", (hub_all_ids[1],))?;
                Ok(())
            })
            .unwrap();

        // 8. talk::workers
        measure_fn(
            "talk_workers",
            || {},
            || {
                let out = project.read(|view| crate::talk::workers_for_test(view, "src/hot_2.rs")).unwrap();
                assert_eq!(out, vec!["bob".to_string()]);
                std::hint::black_box(out);
            },
        );

        // 9. talk::tell_sender
        measure_fn(
            "talk_tell_sender",
            || {},
            || {
                let out = project.write(|tx| crate::talk::tell_sender_for_test(tx, &[&away.name])).unwrap();
                std::hint::black_box(out);
            },
        );

        // 10. reviews::asked
        measure_fn(
            "reviews_asked",
            || {},
            || {
                let out = project.read(|view| crate::reviews::asked_for_test(view, "ann")).unwrap();
                assert!(out.is_some());
                std::hint::black_box(out);
            },
        );

        // 11. reviews::decided_without
        measure_fn(
            "reviews_decided_without",
            || {},
            || {
                let out = project.read(|view| crate::reviews::decided_without_for_test(view, "ann")).unwrap();
                assert!(out.is_some());
                std::hint::black_box(out);
            },
        );

        // 12. reviews::join (with 20k check_runs)
        measure_fn(
            "reviews_join",
            || {
                project
                    .write(|tx| {
                        for &id in &failed_run_ids {
                            tx.run("UPDATE check_runs SET forgotten = 0 WHERE id = ?1", (id,))?;
                        }
                        tx.run("UPDATE submissions SET detail = '{}' WHERE id = ?1", (sub_join.id,))?;
                        Ok(())
                    })
                    .unwrap();
            },
            || {
                project.write(|tx| crate::reviews::join_for_test(tx, &sub_join, &ws_join, *EMPTY_TREE)).unwrap();
            },
        );

        // 13. tasks::more_may_come (approvals = 0, cid has no open submissions, bob online -> checks all branches and busy taken tasks)
        measure_fn(
            "tasks_more_may_come",
            || {},
            || {
                let out = project.read(|view| crate::tasks::more_may_come(view, &cid)).unwrap();
                assert!(!out);
                std::hint::black_box(out);
            },
        );

        // 14. desk::on_top_of checkpoint fallback query (exact SQL from desk.rs)
        measure_fn(
            "desk_on_top_of_fallback",
            || {},
            || {
                let out: Option<ChangeId> = project
                    .read(|view| {
                        view.value(
                            "SELECT base FROM checkpoints WHERE tree = ?1 AND workspace IN (SELECT id FROM workspaces WHERE agent = ?2) ORDER BY id DESC LIMIT 1",
                            (target_ckpt_tree, "pat"),
                        )
                    })
                    .unwrap();
                assert_eq!(out, Some(ChangeId(1)));
                std::hint::black_box(out);
            },
        );

        // 15. whose::whose edited-workspace fallback (single-owner: 0 stranger agents, 20k checkpoints, 10k closed workspaces)
        let files = BTreeMap::from([("src/unlanded.rs".to_string(), Some(target_edit_file))]);
        measure_fn(
            "whose_landed_single_owner",
            || {},
            || {
                let out = project.read(|view| crate::whose::whose(view, &ann, &files, crate::whose::MOST)).unwrap();
                assert_eq!(out["src/unlanded.rs"].len(), 1);
                std::hint::black_box(out);
            },
        );

        // 16. whose::whose edited-workspace fallback (multi-owner: 1 stranger with 1 checkpoint + 20k owner checkpoints)
        project.meet(&Caller { name: "stranger".into(), owner: "eve".into(), session: "s_str".into(), ..Caller::default() }, true).unwrap();
        project
            .write(|tx| {
                let ws_s = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('stranger', 'closed', 1, ?1, ?1, '', '[]', 1, 1)",
                    (*EMPTY_TREE,),
                )?);
                tx.insert(
                    "INSERT INTO checkpoints (workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, 1, ?2, ?2, '[]', '', 0, 1)",
                    (ws_s, *EMPTY_TREE),
                )?;
                Ok(())
            })
            .unwrap();
        measure_fn(
            "whose_landed_multi_owner",
            || {},
            || {
                let out = project.read(|view| crate::whose::whose(view, &ann, &files, crate::whose::MOST)).unwrap();
                assert_eq!(out["src/unlanded.rs"].len(), 1);
                std::hint::black_box(out);
            },
        );
    }
}
