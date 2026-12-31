//! Who somebody is, whose a project is, and who is in it. All of that is in one file beside the
//! projects, `hub.db`, so that a project's own file never has to say who may open it.

use crate::db::Db;
use crate::hub::Caller;
use crate::server::log;
use crate::team::good_name;
use knujia_core::ids::ChangeId;
use knujia_core::reply::short;
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, err, fail};
use parking_lot::{Mutex, MutexGuard, RwLock};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::sync::{Semaphore, watch};

/// Everything that ever changed about the tables. New steps go to the end.
const STEPS: &[&str] = &["
-- Only the hashes are here, so nobody can do anything with what they find in this file or in a copy of it.
CREATE TABLE tokens (
  hash BLOB PRIMARY KEY,
  project TEXT,                       -- none: a person, who may use all of them
  name TEXT NOT NULL,
  model TEXT NOT NULL,
  session TEXT NOT NULL,
  at INTEGER NOT NULL) WITHOUT ROWID;
", "
-- The token of the person who has let this agent in. It is on the same computer.
ALTER TABLE tokens ADD COLUMN via BLOB;
", "
-- The username is who somebody is, everywhere, and it never changes.
CREATE TABLE people (name TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
-- `file` is what its data are called on the disk: two people can both have a `site`.
CREATE TABLE projects (
  id INTEGER PRIMARY KEY,
  owner TEXT NOT NULL REFERENCES people,
  name TEXT NOT NULL,
  file TEXT NOT NULL UNIQUE,
  since INTEGER,                      -- the first change that everybody can see. None: only the team sees any
  at INTEGER NOT NULL,
  UNIQUE (owner, name));
-- The owner is in it too.
CREATE TABLE members (
  project INTEGER NOT NULL REFERENCES projects,
  person TEXT NOT NULL REFERENCES people,
  at INTEGER NOT NULL,
  PRIMARY KEY (project, person)) WITHOUT ROWID;
CREATE INDEX members_person ON members (person);
-- Every agent that ever was in a project, so that no person gets the name of one.
CREATE TABLE agents (
  project INTEGER NOT NULL REFERENCES projects,
  name TEXT NOT NULL COLLATE NOCASE,
  person TEXT NOT NULL REFERENCES people,
  PRIMARY KEY (project, name)) WITHOUT ROWID;
CREATE INDEX agents_name ON agents (name);
CREATE INDEX agents_person ON agents (person);
CREATE TABLE hearts (
  project INTEGER NOT NULL REFERENCES projects,
  person TEXT NOT NULL REFERENCES people,
  at INTEGER NOT NULL,
  PRIMARY KEY (project, person)) WITHOUT ROWID;
CREATE INDEX hearts_person ON hearts (person);
CREATE INDEX hearts_at ON hearts (at);
-- What somebody and their agents have landed on a day, which is counted from 1970.
CREATE TABLE days (
  project INTEGER NOT NULL REFERENCES projects,
  person TEXT NOT NULL REFERENCES people,
  day INTEGER NOT NULL,
  changes INTEGER NOT NULL,
  added INTEGER NOT NULL,
  removed INTEGER NOT NULL,
  PRIMARY KEY (project, person, day)) WITHOUT ROWID;
CREATE INDEX days_person ON days (person, day);
-- There was one person, whose computer it is, and they were in everything. The first programs left them capitals.
INSERT INTO people SELECT lower(name), min(at) FROM tokens WHERE project IS NULL GROUP BY lower(name);
INSERT INTO projects (owner, name, file, at)
  SELECT p.name, t.project, t.project, min(t.at) FROM tokens t, (SELECT name FROM people ORDER BY at, name LIMIT 1) p
  WHERE t.project IS NOT NULL GROUP BY t.project;
INSERT INTO members SELECT projects.id, people.name, projects.at FROM projects, people;
ALTER TABLE tokens RENAME TO before;
CREATE TABLE tokens (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  hash BLOB NOT NULL UNIQUE,
  person TEXT NOT NULL REFERENCES people,
  project INTEGER REFERENCES projects,  -- none: a computer or a browser of this person
  agent TEXT,                           -- none as well
  model TEXT NOT NULL DEFAULT '',
  session TEXT NOT NULL DEFAULT '',
  label TEXT NOT NULL DEFAULT '',       -- which computer
  via BLOB,                             -- the token on the same computer that has let this agent in
  at INTEGER NOT NULL);
INSERT INTO tokens (hash, person, project, agent, model, session, via, at)
  SELECT b.hash, CASE WHEN b.project IS NULL THEN lower(b.name) ELSE ifnull((SELECT lower(v.name) FROM before v WHERE v.hash = b.via), p.owner) END,
         p.id, CASE WHEN b.project IS NOT NULL THEN b.name END, b.model, b.session, b.via, b.at
  FROM before b LEFT JOIN projects p ON p.file = b.project WHERE b.project IS NULL OR p.id IS NOT NULL ORDER BY b.at;
INSERT OR IGNORE INTO agents SELECT project, agent, person FROM tokens WHERE agent IS NOT NULL;
DROP TABLE before;
", "
-- The same for outsiders: without what landed before everybody could see the project.
ALTER TABLE days ADD COLUMN open_changes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE days ADD COLUMN open_added INTEGER NOT NULL DEFAULT 0;
ALTER TABLE days ADD COLUMN open_removed INTEGER NOT NULL DEFAULT 0;
", "
-- None: the owner, or whoever was there before anybody wrote it down.
ALTER TABLE members ADD COLUMN invited_by TEXT REFERENCES people;
-- What was here opened the site as a cookie. Now it is the hash of that: see `kept`.
UPDATE tokens SET hash = again(hash), via = again(via);
", "
-- What it is, from its README, so that a list of projects opens none of them.
ALTER TABLE projects ADD COLUMN says TEXT NOT NULL DEFAULT '';
"];

/// What the file has of a token, whose hash it gets. That hash is the cookie of the site, which only looks.
/// So nobody gets from the file to the cookie, or from the cookie to the token.
fn kept(hash: Hash) -> Hash {
    Hash::of(&hash.0)
}

/// How many requests somebody can have at the same time. Those who wait count too.
const AT_ONCE: usize = 100;

/// Whose a token is.
#[derive(Debug)]
pub struct Identity {
    /// No other token ever has the same number.
    pub id: i64,
    pub places: Arc<Semaphore>,
    /// The only project that an agent's token is good for. `None` for a computer of a person.
    pub project: Option<i64>,
    /// What this computer is called, if anybody has said so.
    pub label: String,
    pub who: Caller,
}

/// What somebody has to do with a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Outside,
    Team,
    Owner,
}

/// What somebody wants with a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Whoever finds a project may look at it.
    See,
    Work,
    /// Its rules, and who is in it.
    Own,
}

/// A project, as somebody finds it.
#[derive(Clone, Debug)]
pub struct Place {
    pub id: i64,
    pub owner: String,
    pub name: String,
    /// Everybody can see what landed from this change on. `None`: only the team sees anything.
    pub since: Option<ChangeId>,
    pub role: Role,
    pub(crate) file: String,
}

impl Place {
    /// What it is called for everybody.
    pub fn address(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// For whoever isn't in the team: the change before which there is nothing.
    pub fn begins(&self) -> Option<ChangeId> {
        self.since.filter(|_| self.role == Role::Outside)
    }

    pub fn allow(&self, need: Need) -> Result<()> {
        match need {
            Need::Work if self.role == Role::Outside => Err(err!("only_team", "Only whoever is in {} can do this.", self.address()).status(403).next(format!("Ask {} for an invitation.", self.owner))),
            Need::Own if self.role != Role::Owner => Err(err!("only_owner", "Only {} can do this.", self.owner).status(403)),
            _ => Ok(()),
        }
    }
}

pub struct People {
    db: Db,
    /// Where the copy of it is. Whoever has the lock is alone with it.
    copy: Mutex<PathBuf>,
    /// All of them as they are [`kept`], because every request asks. They change when that is committed, before anybody
    /// else can write.
    tokens: RwLock<HashMap<Hash, Arc<Identity>>>,
    /// The token of the person whose computer this is.
    own: OnceLock<Hash>,
    /// See [`crate::Hub::origin`].
    pub(crate) origin: OnceLock<String>,
    /// Rings when somebody is signed out or sent away.
    pub(crate) out: watch::Sender<()>,
}

impl People {
    fn open(path: &Path, copy: &Path) -> Result<People> {
        let db = Db::open(path, STEPS)?;
        let tokens = db.read(|db| {
            let mut all = db.prepare("SELECT id, hash, person, project, agent, model, session, label FROM tokens")?;
            let rows = all.query_map((), |row| {
                let (owner, agent): (String, Option<String>) = (row.get(2)?, row.get(4)?);
                let who = Caller { person: agent.is_none(), name: agent.unwrap_or_else(|| owner.clone()), owner, model: row.get(5)?, session: row.get(6)? };
                Ok((row.get(1)?, Arc::new(Identity { id: row.get(0)?, places: Arc::new(Semaphore::new(AT_ONCE)), project: row.get(3)?, label: row.get(7)?, who })))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        Ok(People { db, copy: Mutex::new(copy.into()), tokens: RwLock::new(tokens), own: OnceLock::new(), origin: OnceLock::new(), out: watch::Sender::new(()) })
    }

    /// If the file is damaged, the last copy takes its place, and without one everybody has to come in
    /// again. That is better than no hub at all.
    pub fn open_or_mend(path: &Path, copy: &Path) -> Result<People> {
        let first = People::open(path, copy);
        if !first.as_ref().is_err_and(|e| e.is("damaged")) {
            return first;
        }
        log("hub.db is damaged, so the last copy takes its place");
        std::fs::rename(path, path.with_extension("damaged"))?;
        ["db-wal", "db-shm"].iter().for_each(|end| _ = std::fs::remove_file(path.with_extension(end)));
        if copy.exists() {
            std::fs::copy(copy, path)?;
        }
        People::open(path, copy)
    }

    pub fn back_up(&self) -> Result<()> {
        self.db.copy_to(&self.copy.lock())
    }

    /// One moment of all of it.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.db.read(f)
    }

    /// All or nothing. Tokens are in memory too, so they only change through the functions here.
    pub fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.db.write(f)
    }

    // --- Who somebody is ---

    pub fn who(&self, token: &str) -> Option<Arc<Identity>> {
        self.by_hash(Hash::of(token.as_bytes()))
    }

    /// By the hash of their token. Everybody here who gets a hash gets this one.
    pub fn by_hash(&self, hash: Hash) -> Option<Arc<Identity>> {
        self.tokens.read().get(&kept(hash)).cloned()
    }

    /// Whose computer this is: whoever was here first. `name` counts only if nobody was.
    pub fn home(&self, name: &str) -> Result<String> {
        self.write(|db| {
            let first = db.query_row("SELECT name FROM people ORDER BY at, name LIMIT 1", (), |row| row.get(0)).optional()?;
            first.map_or_else(
                || {
                    let name = if good_username(name).is_ok() { name } else { "owner" };
                    db.execute("INSERT INTO people (name, at) VALUES (?1, ?2)", (name, now()))?;
                    Ok(name.to_string())
                },
                Ok,
            )
        })
    }

    /// A token for the person whose computer this is. The one they have stays if it is still good.
    pub fn own(&self, name: &str, known: Option<&str>) -> Result<String> {
        let name = self.home(name)?;
        let token = match known {
            Some(token) if self.who(token).is_some_and(|id| id.who.person && id.who.name == name) => token.into(),
            _ => self.let_in_person(&name, None, "")?,
        };
        _ = self.own.set(Hash::of(token.as_bytes()));
        Ok(token)
    }

    /// Makes a token for a computer or a browser of a person. `by` is another one of theirs that lets
    /// this one in, as long as it is good itself.
    pub fn let_in_person(&self, name: &str, by: Option<Hash>, label: &str) -> Result<String> {
        self.make(None, &Caller { name: name.into(), owner: name.into(), person: true, ..Caller::default() }, by, label)
    }

    /// Makes a token for an agent of `who.owner` in a project.
    pub fn let_in(&self, project: i64, who: &Caller, by: Hash) -> Result<String> {
        self.make(Some(project), who, Some(by), "")
    }

    fn make(&self, project: Option<i64>, who: &Caller, by: Option<Hash>, label: &str) -> Result<String> {
        let token = format!("kn_{}", random()?);
        let hash = kept(Hash::of(token.as_bytes()));
        let work = |db: &Connection| {
            if by.is_some_and(|by| self.by_hash(by).is_none()) {
                return Err(stranger());
            }
            if let Some(project) = project {
                // They may have been sent away a moment ago.
                if !is_in(db, project, &who.owner)? {
                    return Err(stranger());
                }
                if is_person(db, &who.name)? {
                    return Err(name_taken(&who.name));
                }
                note(db, project, &who.name, &who.owner)?;
            }
            db.execute(
                "INSERT INTO tokens (hash, person, project, agent, model, session, label, via, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                (hash, &who.owner, project, project.map(|_| &who.name), &who.model, &who.session, label, by.filter(|_| project.is_some()).map(kept), now()),
            )?;
            Ok(db.last_insert_rowid())
        };
        self.db.write_then(work, |id| {
            let identity = Identity { id, places: Arc::new(Semaphore::new(AT_ONCE)), project, label: label.into(), who: who.clone() };
            self.tokens.write().insert(hash, Arc::new(identity))
        })?;
        Ok(token)
    }

    /// A token of a person that another one takes the place of.
    pub fn forget(&self, hash: Hash) -> Result<()> {
        self.lock_out(|db| Ok(db.query_row("DELETE FROM tokens WHERE hash = ?1 AND project IS NULL RETURNING hash", (kept(hash),), |row| row.get(0)).optional()?.into_iter().collect())).map(drop)
    }

    /// One of their computers is lost, and they can't say which token was on it. So all of them have
    /// to come in again, and the agents there too. Only the computer they are at stays, and this one:
    /// whoever has it has everything anyway. Says how many computers are out.
    pub fn sign_out(&self, person: &str, at: Hash) -> Result<usize> {
        let own = self.own.get().copied().unwrap_or(at);
        let lost = (person, kept(at), kept(own));
        const LOST: &str = "SELECT hash FROM tokens WHERE project IS NULL AND person = ?1 AND hash NOT IN (?2, ?3)";
        if self.read(|db| Ok(db.query_row(LOST, lost, |_| Ok(())).optional()?))?.is_none() {
            return Ok(0);
        }
        let gone = self.with_new_copy(|| self.lock_out(|db| hashes(db, &format!("WITH lost AS ({LOST}) DELETE FROM tokens WHERE hash IN lost OR via IN lost RETURNING hash"), lost)))?;
        if !gone.is_empty() {
            self.out.send_replace(());
        }
        Ok(gone.iter().filter(|id| id.who.person).count())
    }

    /// For what an older copy would undo. All of the file is written for that, so look first whether there is
    /// something to do.
    fn with_new_copy<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let copy = self.without_copy()?;
        let done = work();
        self.copy_again(&copy);
        done
    }

    /// The copy would let them in again if it is needed. [`People::copy_again`] makes a new one.
    fn without_copy(&self) -> Result<MutexGuard<'_, PathBuf>> {
        let copy = self.copy.lock();
        std::fs::remove_file(&*copy).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
        Ok(copy)
    }

    /// All accounts are in this file, so it is never long without a copy. If it doesn't work now, such as on a
    /// full disk, the next one comes within the hour.
    fn copy_again(&self, copy: &Path) {
        if let Err(e) = self.db.copy_to(copy) {
            log(&format!("no copy of hub.db: {}", e.message));
        }
    }

    /// Takes tokens away, in the file and in memory. `work` says which are gone.
    fn lock_out(&self, work: impl FnOnce(&Connection) -> Result<HashSet<Hash>>) -> Result<Vec<Arc<Identity>>> {
        self.db.write_then(work, |gone| {
            let mut tokens = self.tokens.write();
            gone.iter().filter_map(|hash| tokens.remove(hash)).collect()
        })
    }

    // --- Projects, and who is in them ---

    /// The project at an address: "ben/site", or "site" for one's own. To whoever may not see it, it
    /// doesn't exist: the answer is the same as for a name that nobody has, and takes as long.
    pub fn find(&self, address: &str, who: Option<&str>) -> Result<Place> {
        let (owner, name) = address.split_once('/').unwrap_or((who.unwrap_or_default(), address));
        let place = self.read(|db| {
            let mut found = db.prepare_cached(
                "SELECT id, owner, name, since, file, EXISTS (SELECT 1 FROM members WHERE project = id AND person = ?3)
                 FROM projects WHERE owner = ?1 AND name = ?2",
            )?;
            let place = found.query_row((owner, name, who), |row| {
                let owner: String = row.get(1)?;
                let role = match row.get(5)? {
                    false => Role::Outside,
                    true if who == Some(&*owner) => Role::Owner,
                    true => Role::Team,
                };
                Ok(Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, file: row.get(4)? })
            });
            Ok(place.optional()?)
        })?;
        place.filter(|place| place.since.is_some() || place.role > Role::Outside).ok_or_else(|| no_project(address))
    }

    /// Whether somebody who came in a while ago is still in: with this token, and in this project.
    pub fn is_still_in(&self, token: Hash, project: i64) -> Result<()> {
        let id = self.by_hash(token).ok_or_else(stranger)?;
        // An agent's token is gone in the moment in which its person is out.
        if id.project == Some(project) {
            return Ok(());
        }
        if self.read(|db| is_in(db, project, &id.who.owner))? { Ok(()) } else { Err(stranger()) }
    }

    /// Whether something of theirs may still write in a project. While an agent has a token its person is in, whatever
    /// the list of people says: both go in the same moment.
    pub(crate) fn has_in(&self, project: i64, person: &str) -> Result<bool> {
        self.read(|db| Ok(is_in(db, project, person)? || db.prepare_cached("SELECT 1 FROM tokens WHERE person = ?2 AND project = ?1 LIMIT 1")?.exists((project, person))?))
    }

    /// All projects somebody is in, their own first.
    pub fn projects_of(&self, person: &str) -> Result<Vec<Place>> {
        self.read(|db| {
            let mut all = db.prepare_cached(
                "SELECT id, owner, name, since, file FROM projects JOIN members ON project = id WHERE person = ?1 ORDER BY owner <> ?1, owner, name",
            )?;
            let all = all.query_map((person,), |row| {
                let owner: String = row.get(1)?;
                let role = if owner == person { Role::Owner } else { Role::Team };
                Ok(Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, file: row.get(4)? })
            })?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// A new project for somebody. `is_there` says whether there are data of this name on the disk.
    pub(crate) fn begin(&self, owner: &str, name: &str, is_there: impl Fn(&str) -> bool) -> Result<Place> {
        let ok = (1..=60).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c)) && name.as_bytes()[0].is_ascii_alphanumeric();
        if !ok {
            fail!("bad_name", "A project's name has up to 60 small letters, digits, dots, dashes and underscores.");
        }
        self.write(|db| {
            let known: Option<String> = db.query_row("SELECT file FROM projects WHERE owner = ?1 AND name = ?2", (owner, name), |row| row.get(0)).optional()?;
            match known {
                Some(file) if is_there(&file) => return Err(err!("exists", "There is a project \"{name}\" already.").status(409)),
                // The hub ended before it had made the file.
                Some(_) => {}
                None => {
                    let is_taken = |file: &str| Ok::<bool, Error>(is_there(file) || db.query_row("SELECT EXISTS (SELECT 1 FROM projects WHERE file = ?1)", (file,), |row| row.get(0))?);
                    let mut next: i64 = db.query_row("SELECT ifnull(max(id), 0) + 1 FROM projects", (), |row| row.get(0))?;
                    let mut file = name.to_string();
                    // After an older copy of this file there may be data that it doesn't know, and they are somebody
                    // else's. No name of a project has this sign in it.
                    while is_taken(&file)? {
                        file = format!("{name}~{next}");
                        next += 1;
                    }
                    insert(db, owner, name, &file)?;
                }
            }
            Ok(())
        })?;
        self.find(name, Some(owner))
    }

    /// The project whose data are in this file. If nobody knows it, because it is from a copy or this
    /// file here got lost, it belongs to whoever has the computer.
    pub(crate) fn of_file(&self, file: &str) -> Result<Place> {
        let known = |db: &Connection| Ok(db.query_row("SELECT owner, name FROM projects WHERE file = ?1", (file,), |row| Ok((row.get(0)?, row.get(1)?))).optional()?);
        let (owner, name): (String, String) = match self.read(known)? {
            Some(known) => known,
            // An older copy of this file doesn't know whose they are, and among many people that is nobody's to guess.
            None if self.origin.get().is_some() => return Err(err!("nobodys", "hub.db doesn't say whose the project in {file}.db is, so it stays shut.").status(500).next("Whoever runs the hub knows from a newer copy of hub.db.")),
            None => {
                let owner = self.home("")?;
                self.write(|db| {
                    if let Some(known) = known(db)? {
                        return Ok(known);
                    }
                    let is_taken = db.query_row("SELECT EXISTS (SELECT 1 FROM projects WHERE owner = ?1 AND name = ?2)", (&owner, file), |row| row.get(0))?;
                    let name = file.replace('~', "-") + if is_taken { "-again" } else { "" };
                    insert(db, &owner, &name, file)?;
                    Ok((owner.clone(), name))
                })?
            }
        };
        self.find(&name, Some(&owner))
    }

    pub(crate) fn owner_of(&self, file: &str) -> Result<String> {
        self.read(|db| Ok(db.query_row("SELECT owner FROM projects WHERE file = ?1", (file,), |row| row.get(0))?))
    }

    /// The people in a project, whoever made it first.
    pub fn team(&self, project: i64) -> Result<Vec<String>> {
        self.read(|db| {
            let mut all = db.prepare_cached("SELECT person FROM members JOIN projects ON id = project WHERE project = ?1 ORDER BY person <> owner, members.at, person")?;
            Ok(all.query_map((project,), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Somebody isn't in a project any more, and in the same moment their agents aren't either.
    pub(crate) fn send_away(&self, place: &Place, person: &str) -> Result<()> {
        if person == place.owner {
            return Err(err!("bad_input", "{} is {person}'s own, so they stay in it.", place.address()));
        }
        if !self.read(|db| is_in(db, place.id, person))? {
            return Err(err!("not_found", "{} isn't in {}.", short(person, 40), place.address()).status(404));
        }
        self.with_new_copy(|| {
            self.lock_out(|db| {
                db.execute("DELETE FROM members WHERE project = ?1 AND person = ?2", (place.id, person))?;
                hashes(db, "DELETE FROM tokens WHERE project = ?1 AND person = ?2 RETURNING hash", (place.id, person))
            })
        })?;
        self.out.send_replace(());
        Ok(())
    }

    /// From which change on everybody can see a project, or that only the team can.
    pub fn set_public(&self, place: &Place, since: Option<ChangeId>) -> Result<()> {
        if self.read(|db| Ok(db.query_row("SELECT since IS ?1 FROM projects WHERE id = ?2", (since, place.id), |row| row.get(0))?))? {
            return Ok(());
        }
        // From a copy it could be found again by everybody.
        self.with_new_copy(|| {
            self.write(|db| {
                db.execute("UPDATE projects SET since = ?1 WHERE id = ?2", (since, place.id))?;
                // The project counts them again.
                db.execute("UPDATE days SET open_changes = 0, open_added = 0, open_removed = 0 WHERE project = ?1", (place.id,))?;
                Ok(())
            })
        })?;
        // Whoever was looking at it from outside is not told about anything new.
        self.out.send_replace(());
        Ok(())
    }

    /// Which of these names no person has.
    pub(crate) fn unknown(&self, names: BTreeSet<&str>) -> Result<Vec<String>> {
        self.read(|db| names.into_iter().filter_map(|name| is_person(db, name).map(|known| (!known).then(|| name.into())).transpose()).collect())
    }

    /// The agents that a project knows. Those who were here before this file was are written down now.
    pub(crate) fn note_agents(&self, project: i64, agents: &[(String, String)]) -> Result<()> {
        let known: i64 = self.read(|db| Ok(db.query_row("SELECT count(*) FROM agents WHERE project = ?1", (project,), |row| row.get(0))?))?;
        if known as usize >= agents.len() {
            return Ok(());
        }
        self.write(|db| agents.iter().try_for_each(|(name, owner)| note(db, project, name, owner)))
    }
}

fn note(db: &Connection, project: i64, agent: &str, person: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO agents (project, name, person) SELECT ?1, ?2, name FROM people WHERE name = ?3", (project, agent, person))?;
    Ok(())
}

fn hashes(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<HashSet<Hash>> {
    Ok(db.prepare(sql)?.query_map(params, |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn insert(db: &Connection, owner: &str, name: &str, file: &str) -> Result<()> {
    db.execute("INSERT INTO projects (owner, name, file, at) VALUES (?1, ?2, ?3, ?4)", (owner, name, file, now()))?;
    put_in(db, db.last_insert_rowid(), owner, None)
}

// --- On an open connection, for whoever does several of these at once ---

/// Makes an account.
pub fn add_person(db: &Connection, name: &str) -> Result<()> {
    good_username(name)?;
    let is_agent: bool = db.query_row("SELECT EXISTS (SELECT 1 FROM agents WHERE name = ?1)", (name,), |row| row.get(0))?;
    if is_agent || is_person(db, name)? {
        return Err(name_taken(name));
    }
    // Whoever was here first stays the first, also if somebody comes in the same moment.
    db.execute("INSERT INTO people (name, at) SELECT ?1, max(?2, ifnull(max(at) + 1, 0)) FROM people", (name, now()))?;
    Ok(())
}

/// Whether a person of this hub has this name. No agent can have it then.
pub fn is_person(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM people WHERE name = lower(?1))", (name,), |row| row.get(0))?)
}

/// Puts somebody into a project. Whoever is in it already stays. `by` has invited them.
pub fn put_in(db: &Connection, project: i64, person: &str, by: Option<&str>) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO members (project, person, invited_by, at) VALUES (?1, ?2, ?3, ?4)", (project, person, by, now()))?;
    Ok(())
}

pub fn is_in(db: &Connection, project: i64, person: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM members WHERE project = ?1 AND person = ?2)", (project, person), |row| row.get(0))?)
}

/// What an address of the hub itself begins with, now or some day. A person's page is at `/<username>`.
const RESERVED: &[&str] = &[
    "about", "account", "accounts", "api", "assets", "blog", "docs", "explore", "favicon", "get", "git", "help", "home", "icon", "in", "index", "invite", "join", "legal", "login",
    "logout", "new", "news", "p", "pricing", "privacy", "program", "projects", "robots", "search", "settings", "signin", "signup", "static", "status", "support", "terms", "well-known", "www",
];

/// Names are parts of addresses, and an agent can say `@ben` in any sentence.
pub fn good_username(name: &str) -> Result<()> {
    let letters = name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    if !letters || name.ends_with('-') || good_name(name).is_err() || RESERVED.contains(&name) {
        return Err(err!("bad_name", "\"{}\" can't be a username.", short(name, 40)).next("Use up to 40 small letters, digits and dashes, such as ben-2."));
    }
    Ok(())
}

pub(crate) fn name_taken(name: &str) -> Error {
    err!("name_taken", "Somebody else is called {name} already.").status(409).next("Choose another name.")
}

/// Whoever hears this and has a person behind them gets a new token.
pub fn stranger() -> Error {
    err!("no_access", "This hub doesn't know you.").status(401)
}

pub(crate) fn no_project(address: &str) -> Error {
    err!("no_project", "The hub has no project \"{}\".", short(address, 110)).status(404).next("If it is gone for good, the person can delete .knujia/config.json in its folder, and knujia init makes a new one from what is there.")
}

/// What nobody can guess.
pub fn random() -> Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people(dir: &Path) -> People {
        People::open_or_mend(&dir.join("hub.db"), &dir.join("copy.db")).unwrap()
    }

    fn agent(name: &str, owner: &str) -> Caller {
        Caller { name: name.into(), owner: owner.into(), ..Caller::default() }
    }

    fn begin(people: &People, owner: &str, name: &str) -> Place {
        people.begin(owner, name, |_| false).unwrap()
    }

    /// What the file says is what everybody is asked for.
    fn is_the_same_in_memory(people: &People) -> HashSet<Hash> {
        let stored = people.read(|db| hashes(db, "SELECT hash FROM tokens", ())).unwrap();
        assert_eq!(people.tokens.read().keys().copied().collect::<HashSet<_>>(), stored);
        for id in people.tokens.read().values() {
            assert!(id.project.is_none_or(|project| people.has_in(project, &id.who.owner).unwrap()), "{} comes in and can't write", id.who.name);
        }
        stored
    }

    #[test]
    fn a_hub_from_before_accounts_goes_on_with_its_person_and_all_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.db");
        let old = Db::open(&path, &STEPS[..2]).unwrap();
        let hash = |token: &str| Hash::of(token.as_bytes());
        old.write(|db| {
            let mut add = db.prepare("INSERT INTO tokens (hash, project, name, model, session, at, via) VALUES (?1, ?2, ?3, 'm', 's', ?4, ?5)")?;
            add.execute((hash("mac"), None::<&str>, "Kim", 1, None::<Hash>))?;
            add.execute((hash("phone"), None::<&str>, "kim", 5, None::<Hash>))?;
            add.execute((hash("ann"), "site", "ann", 2, hash("mac")))?;
            // From before tokens knew who had let them in, and one whose computer has another token by now.
            add.execute((hash("ben"), "site", "ben", 3, None::<Hash>))?;
            add.execute((hash("cat"), "tool", "cat", 4, hash("gone")))?;
            Ok(())
        })
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let people = people(dir.path());
            assert_eq!(people.own("somebody-else", Some("mac")).unwrap(), "mac", "it is still theirs, whatever the computer calls them now");
            let site = people.find("site", Some("kim")).unwrap();
            assert_eq!((site.address().as_str(), site.file.as_str(), site.role, site.since), ("kim/site", "site", Role::Owner, None));
            for (token, project) in [("ann", "site"), ("ben", "site"), ("cat", "tool")] {
                let id = people.who(token).unwrap();
                assert_eq!((id.who.name.as_str(), id.who.owner.as_str(), id.who.model.as_str(), id.who.session.as_str(), id.who.person), (token, "kim", "m", "s", false));
                assert_eq!(id.project, Some(people.find(project, Some("kim")).unwrap().id));
            }
            assert!(people.who("phone").unwrap().who.person);
            assert_eq!(people.team(site.id).unwrap(), ["kim"]);
            assert_eq!(people.of_file("lost").unwrap().address(), "kim/lost");
            // Nobody else is called that, in whatever letters.
            assert!(["kim", "Kim"].iter().all(|name| people.read(|db| is_person(db, name)).unwrap()));
            assert_eq!(people.projects_of("kim").unwrap().len(), 3);
            let from_ours = "SELECT group_concat(agent) FROM tokens WHERE via = (SELECT hash FROM tokens WHERE id = 1)";
            assert_eq!(people.read(|db| Ok(db.query_row(from_ours, (), |row| row.get::<_, String>(0))?)).unwrap(), "ann");
            assert_eq!(is_the_same_in_memory(&people).len(), 5);
        }
    }

    #[test]
    fn whoever_was_signed_in_stays_so_when_only_a_hash_of_their_cookie_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.db");
        let last = STEPS.iter().position(|step| step.contains("again(")).unwrap();
        let old = Db::open(&path, &STEPS[..last]).unwrap();
        let hash = |token: &str| Hash::of(token.as_bytes());
        old.write(|db| {
            db.execute_batch("INSERT INTO people VALUES ('kim', 1); INSERT INTO projects VALUES (1, 'kim', 'site', 'site', NULL, 1); INSERT INTO members VALUES (1, 'kim', 1)")?;
            let mut add = db.prepare("INSERT INTO tokens (hash, person, project, agent, via, at) VALUES (?1, 'kim', ?2, ?3, ?4, 1)")?;
            add.execute((hash("mac"), None::<i64>, None::<&str>, None::<Hash>))?;
            add.execute((hash("phone"), None::<i64>, None::<&str>, None::<Hash>))?;
            add.execute((hash("ann"), 1, "ann", hash("phone")))?;
            // Its person isn't in the list of the project, but it has worked there all the time.
            db.execute_batch("INSERT INTO people VALUES ('max', 2)")?;
            db.execute("INSERT INTO tokens (hash, person, project, agent, at) VALUES (?1, 'max', 1, 'mia', 1)", (hash("mia"),))?;
            Ok(())
        })
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let people = people(dir.path());
            assert_eq!(["mac", "phone", "ann"].map(|token| people.who(token).unwrap().who.name.clone()), ["kim", "kim", "ann"]);
            assert!(people.by_hash(hash("mac")).is_some(), "the cookie of their browser");
            let stored = is_the_same_in_memory(&people);
            assert!(!["mac", "phone", "ann"].iter().any(|token| stored.contains(&hash(token))));
        }
        // Who has let her in is still known.
        let people = people(dir.path());
        assert_eq!(people.sign_out("kim", hash("mac")).unwrap(), 1);
        assert_eq!(["mac", "phone", "ann"].map(|token| people.who(token).is_some()), [true, false, false]);
    }

    #[test]
    fn a_private_project_does_not_exist_for_others() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        people.write(|db| ["kim", "ben", "eve"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        let (kims, bens) = (begin(&people, "kim", "site"), begin(&people, "ben", "site"));
        assert_ne!((kims.id, &kims.file), (bens.id, &bens.file), "both have one");
        assert_eq!(people.find("site", Some("ben")).unwrap().id, bens.id);
        people.write(|db| put_in(db, kims.id, "ben", Some("kim"))).unwrap();
        let find = |who| people.find("kim/site", who);
        assert_eq!([find(Some("kim")), find(Some("ben"))].map(|place| place.unwrap().role), [Role::Owner, Role::Team]);
        for who in [None, Some("eve")] {
            let (hidden, unknown) = (find(who).unwrap_err(), people.find("kim/none", who).unwrap_err());
            assert_eq!(hidden.to_json().to_string(), unknown.to_json().to_string().replace("none", "site"));
        }
        people.set_public(&kims, Some(ChangeId(7))).unwrap();
        assert_eq!([None, Some("ben")].map(|who| find(who).unwrap().begins()), [Some(ChangeId(7)), None]);
        let allowed = |who| [Need::See, Need::Work, Need::Own].map(|need| find(who).unwrap().allow(need).is_ok());
        assert_eq!([None, Some("eve"), Some("ben"), Some("kim")].map(allowed), [[true, false, false], [true, false, false], [true, true, false], [true, true, true]]);
        assert_eq!(people.projects_of("ben").unwrap().iter().map(Place::address).collect::<Vec<_>>(), ["ben/site", "kim/site"]);
        assert_eq!(people.team(kims.id).unwrap(), ["kim", "ben"]);
    }

    #[test]
    fn whoever_is_sent_away_is_out_with_their_agents_and_nobody_else_is() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        people.write(|db| ["kim", "ben"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        let (kims, bens) = (begin(&people, "kim", "site"), begin(&people, "ben", "site"));
        people.write(|db| put_in(db, kims.id, "ben", Some("kim"))).unwrap();
        let [kim, ben] = ["kim", "ben"].map(|name| people.let_in_person(name, None, "").unwrap());
        let by = |token: &str| Hash::of(token.as_bytes());
        let ann = people.let_in(kims.id, &agent("ann", "kim"), by(&kim)).unwrap();
        let [bob, his] = [kims.id, bens.id].map(|id| people.let_in(id, &agent("bob", "ben"), by(&ben)).unwrap());
        assert!(people.send_away(&kims, "kim").unwrap_err().is("bad_input"));
        assert!(people.send_away(&kims, "eve").unwrap_err().is("not_found"));
        people.send_away(&kims, "ben").unwrap();
        assert_eq!([&kim, &ben, &ann, &bob, &his].map(|token| people.who(token).is_some()), [true, true, true, false, true]);
        assert!(people.let_in(kims.id, &agent("bob", "ben"), by(&ben)).unwrap_err().is("no_access"));
        is_the_same_in_memory(&people);
    }

    #[test]
    fn no_copy_lets_anybody_in_again_and_there_is_always_one() {
        let dir = tempfile::tempdir().unwrap();
        let ours = people(dir.path());
        ours.write(|db| ["kim", "ben"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        let site = begin(&ours, "kim", "site");
        ours.write(|db| put_in(db, site.id, "ben", Some("kim"))).unwrap();
        let [here, lost, ben] = ["kim", "kim", "ben"].map(|name| ours.let_in_person(name, None, "").unwrap());
        ours.set_public(&site, Some(ChangeId(3))).unwrap();
        ours.back_up().unwrap();
        // What a hub finds that has to go back to the copy.
        let copy = || {
            let there = dir.path().join("there");
            std::fs::create_dir_all(&there).unwrap();
            std::fs::copy(dir.path().join("copy.db"), there.join("hub.db")).unwrap();
            let there = people(&there);
            (there.who(&lost).is_some(), there.team(site.id).unwrap().len(), there.find("kim/site", None).is_ok(), there.who(&ben).is_some())
        };
        assert_eq!(copy(), (true, 2, true, true));
        let mut out = ours.out.subscribe();
        ours.sign_out("kim", Hash::of(here.as_bytes())).unwrap();
        assert_eq!(copy(), (false, 2, true, true));
        assert!(out.has_changed().unwrap());
        out.mark_unchanged();
        // Nobody is gone and nothing is new, so nobody who waits is woken, and nobody can wear out the disk with it.
        std::fs::write(dir.path().join("copy.db"), "as it was").unwrap();
        assert_eq!(ours.sign_out("kim", Hash::of(here.as_bytes())).unwrap(), 0);
        ours.set_public(&site, Some(ChangeId(3))).unwrap();
        assert!(ours.send_away(&site, "eve").unwrap_err().is("not_found"));
        assert!(!out.has_changed().unwrap());
        assert_eq!(std::fs::read(dir.path().join("copy.db")).unwrap(), b"as it was");
        ours.send_away(&site, "ben").unwrap();
        assert_eq!(copy(), (false, 1, true, true));
        ours.set_public(&site, None).unwrap();
        assert_eq!(copy(), (false, 1, false, true));
    }

    #[test]
    fn a_new_project_never_gets_data_that_are_there() {
        let dir = tempfile::tempdir().unwrap();
        let ours = people(dir.path());
        ours.write(|db| ["kim", "eve", "ben"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        // What has been written to the disk stays there, whatever hub.db says.
        let files = std::cell::RefCell::new(HashSet::new());
        let begin = |ours: &People, owner: &str| {
            let place = ours.begin(owner, "site", |file| files.borrow().contains(file)).unwrap();
            assert!(files.borrow_mut().insert(place.file.clone()), "{owner} gets {}, which is somebody else's", place.file);
        };
        begin(&ours, "kim");
        ours.back_up().unwrap();
        begin(&ours, "eve");
        let back = dir.path().join("back");
        std::fs::create_dir_all(&back).unwrap();
        std::fs::copy(dir.path().join("copy.db"), back.join("hub.db")).unwrap();
        let back = people(&back);
        begin(&back, "ben");
        begin(&back, "eve");
    }

    #[test]
    fn what_nobody_knows_on_a_hub_for_others_stays_shut() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        people.write(|db| ["kim", "ben"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        begin(&people, "ben", "site");
        _ = people.origin.set("https://hub.example".into());
        // It is Ben's diary, and he made it after the copy that is in use now.
        assert!(people.of_file("diary").unwrap_err().is("nobodys"));
        assert!(people.projects_of("kim").unwrap().is_empty());
        assert_eq!(people.of_file("site").unwrap().address(), "ben/site");
    }

    #[test]
    fn a_name_means_one_person_or_agent() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let kim = Hash::of(people.own("kim", None).unwrap().as_bytes());
        let site = begin(&people, "kim", "site");
        people.let_in(site.id, &agent("Opus-2", "kim"), kim).unwrap();
        let add = |name: &str| people.write(|db| add_person(db, name)).map_err(|e| e.code.to_string());
        assert_eq!(add("opus-2").unwrap_err(), "name_taken");
        assert_eq!(add("kim").unwrap_err(), "name_taken");
        add("ben").unwrap();
        assert!(people.let_in(site.id, &agent("Ben", "kim"), kim).unwrap_err().is("name_taken"));
        for name in ["", "Ben", "a_b", "a.b", "-a", "a-", "t4", "all", "explore", "api", "ben/site", "ünï", &"a".repeat(41)] {
            assert_eq!(add(name).unwrap_err(), "bad_name", "{name}");
        }
        assert!(["ben-2", "a", "2026", &"a".repeat(40)].iter().all(|name| good_username(name).is_ok()));
    }

    #[test]
    fn who_is_in_is_the_same_in_memory_and_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let ours = Hash::of(people.own("kim", None).unwrap().as_bytes());
        let site = begin(&people, "kim", "site");
        for _ in 0..20 {
            let lost = Hash::of(people.let_in_person("kim", None, "").unwrap().as_bytes());
            std::thread::scope(|threads| {
                for _ in 0..3 {
                    threads.spawn(|| (0..5).for_each(|_| _ = people.let_in(site.id, &agent("ann", "kim"), lost)));
                }
                threads.spawn(|| people.sign_out("kim", ours).unwrap());
            });
            assert_eq!(is_the_same_in_memory(&people), HashSet::from([kept(ours)]));
        }
    }

    #[test]
    fn who_could_not_be_written_down_is_not_in_and_not_out() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let ours = Hash::of(people.own("kim", None).unwrap().as_bytes());
        let other = people.let_in_person("kim", None, "").unwrap();
        // Refused only when all of it is written, as if the disk were full.
        people.write(|db| Ok(db.execute_batch(
            "CREATE TABLE room (id INTEGER PRIMARY KEY); CREATE TABLE late (id INTEGER REFERENCES room DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER out AFTER DELETE ON tokens BEGIN INSERT INTO late VALUES (1); END;
             CREATE TRIGGER in_ AFTER INSERT ON tokens BEGIN INSERT INTO late VALUES (1); END;",
        )?)).unwrap();
        people.sign_out("kim", ours).unwrap_err();
        people.let_in_person("kim", None, "").unwrap_err();
        assert!(people.who(&other).is_some());
        assert_eq!(people.tokens.read().len(), 2);
    }
}
