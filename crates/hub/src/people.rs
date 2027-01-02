//! Who somebody is, whose a project is, and who is in it. All of that is in one file beside the
//! projects, `hub.db`, so that a project's own file never has to say who may open it.

use crate::db::Db;
use crate::gone::{is_over, taken_off};
use crate::hub::{Caller, MOST_PROJECTS};
use crate::server::log;
use crate::team::good_name;
use knujia_core::ids::ChangeId;
use knujia_core::reply::short;
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Hash, Result, err, fail};
use parking_lot::{Mutex, RwLock};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
  since INTEGER,                      -- the change as which it became public. None: only the team sees any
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
", "
-- Only the hashes of their codes. One that was used stays, to say who has brought whom.
CREATE TABLE invitations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  hash BLOB NOT NULL UNIQUE,
  via BLOB,                             -- the token of whoever has made it
  project INTEGER REFERENCES projects,
  inviter TEXT REFERENCES people,       -- neither: for the first person of a hub
  guest TEXT REFERENCES people,         -- who has used it
  at INTEGER NOT NULL,
  until INTEGER NOT NULL);
CREATE INDEX invitations_inviter ON invitations (inviter);
CREATE TABLE passkeys (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name BLOB NOT NULL UNIQUE,            -- what its device calls it
  person TEXT NOT NULL REFERENCES people,
  key BLOB NOT NULL,
  via BLOB,                             -- the token that has added it. None: it came with the account
  label TEXT NOT NULL,                  -- which device has made it
  at INTEGER NOT NULL,
  since INTEGER NOT NULL);              -- when it begins to count. At once if a passkey that did so has agreed
CREATE INDEX passkeys_person ON passkeys (person);
-- `via` is also there for computers and browsers now, if another one has let them in.
CREATE INDEX tokens_via ON tokens (via);
", "
-- The hub has gone back in time, and its owner has not said yet who may still be in: since when. It is shut for all
-- others so long, and `since` waits in `was_open`. `looked` is when they last said so.
ALTER TABLE projects ADD COLUMN unsure INTEGER;
ALTER TABLE projects ADD COLUMN was_open INTEGER;
ALTER TABLE projects ADD COLUMN looked INTEGER NOT NULL DEFAULT 0;
", "
-- What is good once and for some minutes, by its hash. The hub may sleep in between.
CREATE TABLE once (
  hash BLOB PRIMARY KEY,
  until INTEGER NOT NULL,
  person TEXT REFERENCES people,        -- whom it lets in. None: a challenge that is used up
  via BLOB,                             -- the token that has asked for it
  project TEXT);                        -- the address of the one it is about
", "
-- The passkey that something came in with, if no token let it in. It goes with that.
ALTER TABLE tokens ADD COLUMN passkey INTEGER;
ALTER TABLE passkeys ADD COLUMN passkey INTEGER;
", "
-- The token that somebody has got for it. Until its time is over they get the same one again.
ALTER TABLE once ADD COLUMN used BLOB;
", "
-- The passkey that an invitation was made with, if no token is left that has made it. Both stay when it is used, to say
-- who has come in through something that is thrown out.
ALTER TABLE invitations ADD COLUMN passkey INTEGER;
", "
-- When its owner has taken it off the hub. 0: they want it deleted now.
ALTER TABLE projects ADD COLUMN gone INTEGER;
-- The address of each one that was deleted, by its hash. Folders of it may still be somewhere.
CREATE TABLE deleted (address BLOB PRIMARY KEY);
", "
-- Finding somebody's tokens, their newest agents, and what a token has let in.
CREATE INDEX IF NOT EXISTS tokens_person_project ON tokens (person, project);
CREATE INDEX IF NOT EXISTS tokens_person_agents ON tokens (person, id DESC) WHERE project IS NOT NULL;
CREATE INDEX IF NOT EXISTS passkeys_via ON passkeys (via) WHERE via IS NOT NULL;
CREATE INDEX IF NOT EXISTS invitations_via ON invitations (via) WHERE via IS NOT NULL;
", "
-- Keep each project's heart count on its row and index public ranking and deleted projects.
ALTER TABLE projects ADD COLUMN hearts INTEGER NOT NULL DEFAULT 0;
UPDATE projects SET hearts = (SELECT count(*) FROM hearts WHERE project = projects.id);
CREATE TRIGGER hearts_add AFTER INSERT ON hearts BEGIN
  UPDATE projects SET hearts = hearts + 1 WHERE id = NEW.project;
END;
CREATE TRIGGER hearts_del AFTER DELETE ON hearts BEGIN
  UPDATE projects SET hearts = hearts - 1 WHERE id = OLD.project;
END;
CREATE INDEX IF NOT EXISTS projects_public_rank ON projects (hearts DESC, id DESC) WHERE since IS NOT NULL AND gone IS NULL;
CREATE INDEX IF NOT EXISTS projects_gone ON projects (gone) WHERE gone IS NOT NULL;
"];

tokio::task_local! {
    /// The token that the request came with which is answered here, as it is [`kept`]. See [`People::step`].
    static ASKED_BY: Option<Hash>;
}

/// Answers a request that came with this token.
pub async fn asked_by<F: Future>(token: Option<Hash>, answer: F) -> F::Output {
    ASKED_BY.scope(token.map(kept), answer).await
}

/// Takes along to another thread in whose name something is done. All that answers a request on a thread of its own
/// goes through here.
pub fn as_asked<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let by = ASKED_BY.try_get().ok().flatten();
    move || ASKED_BY.sync_scope(by, work)
}

/// What the file has of a token, whose hash it gets. That hash is the cookie of the site, which only looks.
/// So nobody gets from the file to the cookie, or from the cookie to the token.
pub(crate) fn kept(hash: Hash) -> Hash {
    Hash::of(&hash.0)
}

/// How the name begins that we give to a browser. No computer can call itself that: see `labelled`.
pub const BROWSER: &str = "browser: ";
/// How the token of a browser begins.
pub(crate) const IN_A_BROWSER: &str = "kb_";

/// How many computers and browsers an account has at most, how many passkeys, and how many codes for the next one.
pub(crate) const MANY: usize = 20;

/// How many agents of somebody a hub for others knows at once. All of them are in memory. The one who came first is
/// forgotten first, and comes in again if it is still there.
pub const MOST_AGENTS: i64 = if cfg!(test) { 10 } else { 1000 };

/// How many requests somebody can have at the same time. Those who wait count too.
const AT_ONCE: usize = 100;

/// What lets something in, and can take it along when it goes.
#[derive(Clone, Copy)]
pub(crate) enum By {
    Nobody,
    /// As it is [`kept`].
    Token(Hash),
    Passkey(i64),
}

/// A token that isn't written down yet.
pub(crate) struct Fresh<'a> {
    pub project: Option<i64>,
    pub who: Caller,
    pub by: By,
    pub label: &'a str,
    pub random: String,
}

pub(crate) type Made = (Hash, Identity, HashSet<Hash>);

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
    /// The change with which it became public. `None`: only the team sees anything.
    pub since: Option<ChangeId>,
    pub role: Role,
    /// Its owner has to say first who may still be in: see [`People::went_back`].
    pub unsure: bool,
    /// Since when it is off the hub. Only its owner finds it then: see `gone.rs`.
    pub gone: Option<Millis>,
    pub(crate) file: String,
}

impl Place {
    /// What it is called for everybody.
    pub fn address(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// For whoever isn't in the team: the change with which it became public. Of that one they see the files, and not
    /// who made it, when and why. Before it there is nothing.
    pub fn begins(&self) -> Option<ChangeId> {
        self.since.filter(|_| self.role == Role::Outside)
    }

    pub fn allow(&self, need: Need) -> Result<()> {
        match need {
            Need::Work if self.gone.is_some() => Err(taken_off(&self.owner, &self.name)),
            Need::Work if self.role == Role::Outside => Err(err!("only_team", "Only whoever is in {} can do this.", self.address()).status(403).next(format!("Ask {} for an invitation.", self.owner))),
            Need::Own if self.role != Role::Owner => Err(err!("only_owner", "Only {} can do this.", self.owner).status(403)),
            _ => Ok(()),
        }
    }
}

/// All live tokens in memory, plus per-owner counts and a lazy pass-to-owner index for [`People::knows`].
struct Tokens {
    by_hash: HashMap<Hash, Arc<Identity>>,
    owners: HashMap<String, usize>,
    passes: Option<(String, HashMap<String, String>)>,
}

impl Tokens {
    fn new(by_hash: HashMap<Hash, Arc<Identity>>) -> Self {
        let mut owners = HashMap::new();
        for identity in by_hash.values() {
            *owners.entry(identity.who.owner.clone()).or_insert(0) += 1;
        }
        Self { by_hash, owners, passes: None }
    }

    fn insert(&mut self, hash: Hash, identity: Arc<Identity>, front: Option<&str>) {
        let owner = identity.who.owner.clone();
        if let Some(prev) = self.by_hash.insert(hash, identity) {
            self.dec_owner(&prev.who.owner, front);
        }
        let count = self.owners.entry(owner.clone()).or_insert(0);
        *count += 1;
        if *count == 1
            && let Some((cached, map)) = &mut self.passes
        {
            if front == Some(cached.as_str()) {
                map.insert(pass_for(cached, &owner), owner);
            } else {
                self.passes = None;
            }
        }
    }

    fn remove(&mut self, hash: &Hash, front: Option<&str>) -> Option<Arc<Identity>> {
        let removed = self.by_hash.remove(hash)?;
        self.dec_owner(&removed.who.owner, front);
        Some(removed)
    }

    fn dec_owner(&mut self, owner: &str, front: Option<&str>) {
        let Some(count) = self.owners.get_mut(owner) else { return };
        *count -= 1;
        if *count > 0 {
            return;
        }
        self.owners.remove(owner);
        if let Some((cached, map)) = &mut self.passes {
            if front == Some(cached.as_str()) {
                map.remove(&pass_for(cached, owner));
            } else {
                self.passes = None;
            }
        }
    }

    fn lookup_pass(&self, front: &str, pass: &str) -> Option<(Option<String>, bool)> {
        let (cached, map) = self.passes.as_ref()?;
        (cached == front).then(|| (map.get(pass).cloned(), self.by_hash.is_empty()))
    }

    fn ensure_passes(&mut self, front: &str) {
        if self.passes.as_ref().is_some_and(|(cached, _)| cached == front) {
            return;
        }
        let map = self.owners.keys().map(|owner| (pass_for(front, owner), owner.clone())).collect();
        self.passes = Some((front.into(), map));
    }
}

pub struct People {
    db: Db,
    /// Where the copy of it is. Whoever has the lock is alone with it.
    copy: Mutex<PathBuf>,
    /// All of them as they are [`kept`], because every request asks. They change when that is committed, before anybody
    /// else can write.
    tokens: RwLock<Tokens>,
    /// The token of the person whose computer this is.
    pub(crate) own: OnceLock<Hash>,
    /// See [`crate::Hub::origin`].
    pub(crate) origin: OnceLock<String>,
    /// The secret of what stands in front of a hub for others.
    pub(crate) front: OnceLock<String>,
    /// Goes up whenever somebody makes a project public or takes that back.
    pub(crate) turns: AtomicU64,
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
                let who = Caller { person: agent.is_none(), name: agent.unwrap_or_else(|| owner.clone()), owner, model: row.get(5)?, session: row.get(6)?, ..Caller::default() };
                Ok((row.get(1)?, Arc::new(Identity { id: row.get(0)?, places: Arc::new(Semaphore::new(AT_ONCE)), project: row.get(3)?, label: row.get(7)?, who })))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        Ok(People { db, copy: Mutex::new(copy.into()), tokens: RwLock::new(Tokens::new(tokens)), own: OnceLock::new(), origin: OnceLock::new(), front: OnceLock::new(), turns: AtomicU64::new(0), out: watch::Sender::new(()) })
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
        let people = People::open(path, copy)?;
        people.went_back(None, now())?;
        Ok(people)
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
        self.step(f, |done| done)
    }

    /// The only way to write here. Whoever asks for it may have been thrown out since they came in, while they waited
    /// for somebody else to be done. So their token is looked up again in the step that does it, whatever it is.
    fn step<T, U>(&self, work: impl FnOnce(&Connection) -> Result<T>, then: impl FnOnce(T) -> U) -> Result<U> {
        let by = ASKED_BY.try_get().ok().flatten();
        self.db.write_then(|| Ok(()), |db| by.map_or(Ok(()), |by| still_in(db, by)).and_then(|()| work(db)), then)
    }

    // --- Who somebody is ---

    pub fn who(&self, token: &str) -> Option<Arc<Identity>> {
        self.by_hash(Hash::of(token.as_bytes()))
    }

    /// By the hash of their token. Everybody here who gets a hash gets this one.
    pub fn by_hash(&self, hash: Hash) -> Option<Arc<Identity>> {
        self.tokens.read().by_hash.get(&kept(hash)).cloned()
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

    /// Makes a token for a computer or a browser of a person. `by` is another one of theirs, as it is [`kept`], that
    /// lets this one in, as long as it is good itself.
    pub fn let_in_person(&self, name: &str, by: Option<Hash>, label: &str) -> Result<String> {
        let new = Fresh { project: None, who: Caller::person(name), by: by.map_or(By::Nobody, By::Token), label, random: random()? };
        self.with_token(|db| self.make(db, &new))
    }

    /// What a browser has is good as its cookie and nowhere else, and what a program has is no cookie. So nobody makes
    /// one out of the other.
    fn token(&self, person: &str, label: &str, random: &str) -> String {
        let kind = if label.starts_with(BROWSER) { IN_A_BROWSER } else { "kn_" };
        format!("{kind}{random}{}", self.pass(person))
    }

    /// The random part for a browser that has made `mine` itself, so that it gets the same one if it asks again. No
    /// script there can work it out, because it doesn't know our secret.
    pub(crate) fn random_for(&self, mine: &str) -> String {
        Hash::of_parts(&[b"browser ", self.front.get().map_or("", |front| front).as_bytes(), b" ", mine.as_bytes()]).to_string()[..48].into()
    }

    /// The token that a program of this person has got for its random part.
    pub(crate) fn known(&self, name: &str, random: &str) -> Option<String> {
        let token = self.token(name, "", random);
        self.who(&token).filter(|id| id.who.person && id.who.name == name).map(|_| token)
    }

    /// Makes a token for an agent of `who.owner` in a project.
    pub fn let_in(&self, project: i64, who: &Caller, by: Hash) -> Result<String> {
        let new = Fresh { project: Some(project), who: who.clone(), by: By::Token(kept(by)), label: "", random: random()? };
        self.with_token(|db| self.make(db, &new))
    }

    /// Everybody who is in has to know a new token as soon as it is written down, and not before.
    pub(crate) fn with_token<T>(&self, work: impl FnOnce(&Connection) -> Result<(T, Option<Made>)>) -> Result<T> {
        self.step(work, |(done, made)| {
            if let Some((hash, identity, old)) = made {
                let mut tokens = self.tokens.write();
                let front = self.front.get().map(String::as_str);
                old.iter().for_each(|hash| _ = tokens.remove(hash, front));
                tokens.insert(hash, Arc::new(identity), front);
            }
            done
        })
    }

    /// Writes a token down, as a part of what somebody comes in with. Nothing is new if they have it: the answer may
    /// have got lost, and so a program asks once more with the same random part.
    pub(crate) fn make(&self, db: &Connection, new: &Fresh) -> Result<(String, Option<Made>)> {
        let Fresh { project, who, by, label, random } = new;
        let token = self.token(&who.owner, label, random);
        let hash = kept(Hash::of(token.as_bytes()));
        if self.tokens.read().by_hash.get(&hash).is_some_and(|id| id.who.person && id.who.name == who.name) {
            return Ok((token, None));
        }
        let (via, passkey) = match *by {
            By::Nobody => (None, None),
            By::Token(by) => {
                still_in(db, by)?;
                (Some(by), None)
            }
            By::Passkey(id) if db.query_row("SELECT EXISTS (SELECT 1 FROM passkeys WHERE id = ?1)", (id,), |row| row.get(0))? => (None, Some(id)),
            _ => return Err(stranger()),
        };
        if project.is_none() && via.is_some() && let Some(origin) = self.origin.get() {
            // Whoever shows who they are comes in all the same.
            let has: i64 = db.query_row("SELECT count(*) FROM tokens WHERE person = ?1 AND project IS NULL", (&who.name,), |row| row.get(0))?;
            if has >= MANY as i64 {
                return Err(err!("too_many", "{has} computers and browsers are connected to this account.").status(429).next(format!("The person throws out what they don't use any more, at {origin}/account.")));
            }
        }
        if let Some(project) = *project {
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
            "INSERT INTO tokens (hash, person, project, agent, model, session, label, via, passkey, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            (hash, &who.owner, project, project.map(|_| &who.name), &who.model, &who.session, label, via, passkey, now()),
        )?;
        let identity = Identity { id: db.last_insert_rowid(), places: Arc::new(Semaphore::new(AT_ONCE)), project: *project, label: (*label).into(), who: who.clone() };
        let old = if project.is_some() && self.origin.get().is_some() {
            hashes(db, "DELETE FROM tokens WHERE id IN (SELECT id FROM tokens WHERE person = ?1 AND project IS NOT NULL ORDER BY id DESC LIMIT -1 OFFSET ?2) RETURNING hash", (&who.owner, MOST_AGENTS))?
        } else {
            HashSet::new()
        };
        Ok((token, Some((hash, identity, old))))
    }

    /// The end of every token that a hub for others gives out. What stands in front of it has the same secret, and sees without asking
    /// us that somebody may wake us up. It opens nothing. A person has one, however many tokens they get, or keep when they are out.
    pub fn pass(&self, person: &str) -> String {
        self.front.get().map_or_else(String::new, |front| format!("_{}", pass_for(front, person)))
    }

    /// The same for a code, which stands in an address, and with that in chats and in the memory of browsers: it ends by itself.
    pub fn ends(&self, until: Millis) -> String {
        self.sealed("code", |_| format!("{:08x}", until / 1000))
    }

    /// Whether a token is from the time of the secret that the front has now, or from before there was one. So a new secret
    /// puts everybody out at once, also at our own address, where nothing stands in front of us.
    pub fn is_of_now(&self, token: &str) -> bool {
        token.splitn(3, '_').nth(2).is_none_or(|pass| {
            let ours = self.sealed("wakes", |_| pass.chars().take(8).collect());
            ours.is_empty() || ours[1..] == *pass
        })
    }

    /// What we keep of a code. The secret is in it too, so with a new one nobody comes in with an old link or invitation.
    pub(crate) fn kept_code(&self, code: &str) -> Hash {
        Hash::of_parts(&[b"code ", self.front.get().map_or("", |front| front).as_bytes(), b" ", code.as_bytes()])
    }

    fn sealed(&self, kind: &str, begin: impl Fn(&[u8]) -> String) -> String {
        let Some(front) = self.front.get() else { return String::new() };
        format!("_{}", seal_for(front, kind, &begin(front.as_bytes())))
    }

    /// What somebody types on a computer that is connected already to see this hub's site as themselves, wherever they
    /// are there and whether their shell knows the program or not.
    pub fn to_open(&self) -> String {
        format!("~/.knujia/bin/knujia open {}", self.origin.get().map_or("", |origin| origin))
    }

    /// Whether whoever has this pass still has a token.
    pub fn knows(&self, pass: &str) -> bool {
        let Some(front) = self.front.get() else { return false };
        if pass.len() != 32 {
            return false;
        }
        let found = self.tokens.read().lookup_pass(front, pass);
        let (person, is_empty) = match found {
            Some(found) => found,
            None => {
                let mut tokens = self.tokens.write();
                tokens.ensure_passes(front);
                tokens.lookup_pass(front, pass).unwrap_or((None, tokens.by_hash.is_empty()))
            }
        };
        // The link of the first person is nobody's.
        if is_empty {
            pass_for(front, "") == pass
        } else {
            person.is_some_and(|person| self.belongs(&person))
        }
    }

    /// Whether somebody is here for anything. An account stays when its person is sent away from the last project, but what
    /// the hub costs isn't for them any more. Whoever came first may have no project yet.
    pub fn belongs(&self, person: &str) -> bool {
        const IS: &str = "SELECT EXISTS (SELECT 1 FROM members WHERE person = ?1) OR ?1 = (SELECT name FROM people ORDER BY at, name LIMIT 1)";
        // If that can't be read, it isn't their fault.
        self.read(|db| Ok(db.query_row(IS, (person,), |row| row.get(0))?)).unwrap_or(true)
    }

    /// A token of a person that another one takes the place of. Its agents go with it, because no page lists them. The
    /// computers it has let in stay, and count as let in by whoever has let this one in.
    pub fn forget(&self, hash: Hash) -> Result<()> {
        self.lock_out(|db| Ok((forget(db, kept(hash))?, ()))).map(drop)
    }

    /// For what an older copy would undo: there is none until the new one is made. All of the file is written for
    /// that, so look first whether there is something to do.
    pub(crate) fn with_new_copy<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let copy = self.copy.lock();
        std::fs::remove_file(&*copy).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
        let done = work();
        // Also when that went wrong: all accounts are in this file, so it is never long without a copy. If it
        // doesn't work now, such as on a full disk, the next one comes within the hour.
        if let Err(e) = self.db.copy_to(&copy) {
            log(&format!("no copy of hub.db: {}", e.message));
        }
        done
    }

    /// Takes tokens away, in the file and in memory. `work` says which are gone, and what else there is to say.
    pub(crate) fn lock_out<T>(&self, work: impl FnOnce(&Connection) -> Result<(HashSet<Hash>, T)>) -> Result<(Vec<Arc<Identity>>, T)> {
        self.step(work, |(gone, said)| {
            let mut tokens = self.tokens.write();
            let front = self.front.get().map(String::as_str);
            (gone.iter().filter_map(|hash| tokens.remove(hash, front)).collect(), said)
        })
    }

    // --- Projects, and who is in them ---

    /// The project at an address: "ben/site", or "site" for one's own. To whoever may not see it, it
    /// doesn't exist: the answer is the same as for a name that nobody has, and takes as long.
    pub fn find(&self, address: &str, who: Option<&str>) -> Result<Place> {
        let (owner, name) = address.split_once('/').unwrap_or((who.unwrap_or_default(), address));
        let place = self.read(|db| {
            let mut found = db.prepare_cached(
                "SELECT id, owner, name, since, file, EXISTS (SELECT 1 FROM members WHERE project = id AND person = ?3), unsure IS NOT NULL, gone
                 FROM projects WHERE owner = ?1 AND name = ?2",
            )?;
            let place = found.query_row((owner, name, who), |row| {
                let owner: String = row.get(1)?;
                let role = match row.get(5)? {
                    false => Role::Outside,
                    true if who == Some(&*owner) => Role::Owner,
                    true => Role::Team,
                };
                Ok(Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, unsure: row.get(6)?, gone: row.get(7)?, file: row.get(4)? })
            });
            Ok(place.optional()?)
        })?;
        let is_seen = |place: &Place| match place.gone {
            Some(gone) => place.role > Role::Outside && !is_over(gone),
            None => place.since.is_some() || place.role > Role::Outside,
        };
        let place = place.filter(is_seen).ok_or_else(|| no_project(address))?;
        if place.gone.is_some() && place.role < Role::Owner { Err(taken_off(&place.owner, &place.name)) } else { Ok(place) }
    }

    /// Whether somebody who came in a while ago is still in: with this token, and in this project.
    pub fn is_still_in(&self, token: Hash, project: i64) -> Result<()> {
        let id = self.by_hash(token).ok_or_else(stranger)?;
        self.is_there(project)?;
        // An agent's token is gone in the moment in which its person is out.
        if id.project == Some(project) {
            return Ok(());
        }
        if self.read(|db| is_in(db, project, &id.who.owner))? { Ok(()) } else { Err(stranger()) }
    }

    /// Whether something of theirs may still write in a project. While an agent has a token its person is in, whatever
    /// the list of people says: both go in the same moment.
    pub(crate) fn has_in(&self, project: i64, person: &str) -> Result<bool> {
        self.is_there(project)?;
        self.read(|db| Ok(is_in(db, project, person)? || db.prepare_cached("SELECT 1 FROM tokens WHERE person = ?2 AND project = ?1 LIMIT 1")?.exists((project, person))?))
    }

    /// All projects somebody is in, their own first.
    pub fn projects_of(&self, person: &str) -> Result<Vec<Place>> {
        self.read(|db| {
            let mut all = db.prepare_cached(
                "SELECT id, owner, name, since, file, unsure IS NOT NULL FROM projects JOIN members ON project = id WHERE person = ?1 AND gone IS NULL AND (unsure IS NULL OR owner = ?1) ORDER BY owner <> ?1, owner, name",
            )?;
            let all = all.query_map((person,), |row| {
                let owner: String = row.get(1)?;
                let role = if owner == person { Role::Owner } else { Role::Team };
                Ok(Place { id: row.get(0)?, owner, name: row.get(2)?, since: row.get(3)?, role, unsure: row.get(5)?, gone: None, file: row.get(4)? })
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
            let known: Option<(String, Option<Millis>)> = db.query_row("SELECT file, gone FROM projects WHERE owner = ?1 AND name = ?2", (owner, name), |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
            match known {
                // Somebody had it in their hands until now.
                Some((_, Some(at))) if is_over(at) => return Err(err!("busy", "The last project \"{name}\" of {owner} is just being deleted.").status(503).next("Try again in a moment.")),
                Some((_, Some(_))) => return Err(err!("exists", "{owner} has taken a project \"{name}\" off this hub, and it isn't deleted yet.").status(409).next(format!("Its page, /{owner}/{name}, can bring it back or delete it now. Or give this one another name."))),
                Some((file, _)) if is_there(&file) => return Err(err!("exists", "There is a project \"{name}\" already.").status(409)),
                // The hub ended before it had made the file.
                Some(_) => {}
                None => {
                    let has: i64 = db.query_row("SELECT count(*) FROM projects WHERE owner = ?1", (owner,), |row| row.get(0))?;
                    // Whoever has a computer for themselves may fill it.
                    if self.origin.get().is_some() && has >= MOST_PROJECTS as i64 {
                        return Err(err!("too_many", "{owner} has {has} projects here, and there is no room for more.").status(403).next("Go on in one of them: a project can have several folders with programs."));
                    }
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
                Ok((hashes(db, "DELETE FROM tokens WHERE project = ?1 AND person = ?2 RETURNING hash", (place.id, person))?, ()))
            })
        })?;
        self.out.send_replace(());
        Ok(())
    }

    /// From which change on everybody can see a project, or that only the team can.
    /// Says whether it wasn't so before.
    pub fn set_public(&self, place: &Place, since: Option<ChangeId>) -> Result<bool> {
        if self.read(|db| Ok(db.query_row("SELECT since IS ?1 FROM projects WHERE id = ?2", (since, place.id), |row| row.get(0))?))? {
            return Ok(false);
        }
        // From a copy it could be found again by everybody.
        self.with_new_copy(|| {
            self.write(|db| {
                db.execute("UPDATE projects SET since = ?1 WHERE id = ?2", (since, place.id))?;
                // Every project counts them again.
                self.turns.fetch_add(1, Ordering::Relaxed);
                db.execute("UPDATE days SET open_changes = 0, open_added = 0, open_removed = 0 WHERE project = ?1", (place.id,))?;
                Ok(())
            })
        })?;
        // Whoever was looking at it from outside is not told about anything new.
        self.out.send_replace(());
        Ok(true)
    }

    /// This file has gone back in time too, by what is said in it: whoever was sent away or shut out in the last minutes
    /// may be back. So a project with others in it, or that everybody could see, is shut for all but its owner until
    /// they have looked. `at` is when something was lost, and `file` which project it is about, or all. Says whether
    /// there is something to look at now.
    pub fn went_back(&self, file: Option<&str>, at: i64) -> Result<bool> {
        let shut = self.write(|db| {
            const OTHERS: &str = "since IS NOT NULL OR EXISTS (SELECT 1 FROM members WHERE project = id AND person <> owner)";
            let shut = db.execute(&format!("UPDATE projects SET unsure = ?1, was_open = since, since = NULL WHERE unsure IS NULL AND looked < ?2 AND file = ifnull(?3, file) AND ({OTHERS})"), (now(), at, file))?;
            db.execute("UPDATE days SET open_changes = 0, open_added = 0, open_removed = 0 WHERE project IN (SELECT id FROM projects WHERE unsure IS NOT NULL)", ())?;
            Ok(shut > 0)
        })?;
        if shut {
            self.out.send_replace(());
        }
        Ok(shut)
    }

    /// From which change on everybody could see it before it went back.
    pub fn was_open(&self, place: &Place) -> Result<Option<ChangeId>> {
        self.read(|db| Ok(db.query_row("SELECT was_open FROM projects WHERE id = ?1", (place.id,), |row| row.get(0))?))
    }

    /// The owner has looked. Says no if there is anybody in it but them and these people. Invitations that nobody has used
    /// are over, because one of them may have been taken back.
    pub(crate) fn looked(&self, place: &Place, stay: &BTreeSet<String>, is_open: bool) -> Result<bool> {
        let done = self.with_new_copy(|| {
            self.write(|db| {
                let others = "SELECT EXISTS (SELECT 1 FROM members WHERE project = ?1 AND person <> ?2 AND person NOT IN (SELECT value FROM json_each(?3)))";
                if db.query_row(others, (place.id, &place.owner, serde_json::to_string(stay)?), |row| row.get(0))? {
                    return Ok(false);
                }
                db.execute("DELETE FROM invitations WHERE project = ?1 AND guest IS NULL AND (SELECT unsure FROM projects WHERE id = ?1) IS NOT NULL", (place.id,))?;
                db.execute("UPDATE projects SET since = iif(?2, was_open, NULL), unsure = NULL, was_open = NULL, looked = ?3 WHERE id = ?1 AND unsure IS NOT NULL", (place.id, is_open, now()))?;
                Ok(true)
            })
        })?;
        self.out.send_replace(());
        Ok(done)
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

fn seal_for(front: &str, kind: &str, begin: &str) -> String {
    let seal = Hash::of_parts(&[kind.as_bytes(), b" ", front.as_bytes(), b" ", begin.as_bytes()]).to_string();
    format!("{begin}{}", &seal[..24])
}

fn pass_for(front: &str, person: &str) -> String {
    let begin = Hash::of_parts(&[b"whose ", front.as_bytes(), b" ", person.as_bytes()]).to_string();
    seal_for(front, "wakes", &begin[..8])
}

fn note(db: &Connection, project: i64, agent: &str, person: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO agents (project, name, person) SELECT ?1, ?2, name FROM people WHERE name = ?3", (project, agent, person))?;
    Ok(())
}

/// See [`People::forget`].
pub(crate) fn forget(db: &Connection, hash: Hash) -> Result<HashSet<Hash>> {
    for (table, which) in [("tokens", "AND project IS NULL"), ("passkeys", ""), ("invitations", "")] {
        db.execute(&format!("UPDATE {table} SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1 {which}"), (hash,))?;
    }
    hashes(db, "DELETE FROM tokens WHERE hash = ?1 AND project IS NULL OR via = ?1 AND project IS NOT NULL RETURNING hash", (hash,))
}

/// Whatever a token leaves behind goes with it when it is thrown out. So this is asked in the same step that writes
/// something down for it, or that could come after it.
fn still_in(db: &Connection, via: Hash) -> Result<()> {
    if db.query_row("SELECT EXISTS (SELECT 1 FROM tokens WHERE hash = ?1)", (via,), |row| row.get(0))? { Ok(()) } else { Err(stranger()) }
}

pub(crate) fn hashes(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<HashSet<Hash>> {
    Ok(db.prepare(sql)?.query_map(params, |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn insert(db: &Connection, owner: &str, name: &str, file: &str) -> Result<()> {
    // The time, so that none has the number of one that was deleted, also after an older copy of this file.
    db.execute("INSERT INTO projects (id, owner, name, file, at) SELECT max(?4, ifnull(max(id) + 1, 0)), ?1, ?2, ?3, ?4 FROM projects", (owner, name, file, now()))?;
    put_in(db, db.last_insert_rowid(), owner, None)
}

// --- On an open connection, for whoever does several of these at once ---

/// Whether somebody new can have this username.
pub fn is_free(db: &Connection, name: &str) -> Result<()> {
    good_username(name)?;
    let is_agent: bool = db.query_row("SELECT EXISTS (SELECT 1 FROM agents WHERE name = ?1)", (name,), |row| row.get(0))?;
    if is_agent || is_person(db, name)? { Err(name_taken(name)) } else { Ok(()) }
}

/// Makes an account.
pub fn add_person(db: &Connection, name: &str) -> Result<()> {
    is_free(db, name)?;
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
    "about", "account", "accounts", "api", "assets", "blog", "docs", "explore", "favicon", "get", "git", "help", "home", "icon", "in", "index", "invite", "join", "kiwi", "legal", "live", "login",
    "logout", "new", "news", "notifications", "p", "pricing", "privacy", "program", "projects", "robots", "search", "settings", "signin", "signup", "static", "status", "support", "terms", "well-known", "www",
];

/// What a project can be called, as near as possible to what somebody calls it. Empty if nothing of that can stay.
pub fn project_name(said: &str) -> String {
    let name: String = said.trim().chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c.to_ascii_lowercase() } else { '-' }).take(50).collect();
    name.trim_matches(['-', '.', '_']).into()
}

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
    err!("no_project", "The hub has no project \"{}\" that you are in.", short(address, 110)).status(404).next("If its owner has taken you out, a new invitation brings you back. What is in this folder stays yours.").next("If it is gone for good, the person can delete .knujia/config.json in its folder, and knujia init makes a new one from what is there.")
}

/// What nobody can guess.
pub fn random() -> Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
pub(crate) fn explain_plan(db: &Connection, sql: &str, params: impl rusqlite::Params) -> String {
    let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    stmt.query_map(params, |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::wire::SignedOut;
    use std::hint::black_box;
    use std::time::{Duration, Instant};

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
        let tokens = people.tokens.read();
        assert_eq!(tokens.by_hash.keys().copied().collect::<HashSet<_>>(), stored);
        let mut expected_owners = HashMap::new();
        for id in tokens.by_hash.values() {
            *expected_owners.entry(id.who.owner.clone()).or_insert(0usize) += 1;
        }
        assert_eq!(tokens.owners, expected_owners);
        if let Some((cached_front, map)) = &tokens.passes {
            assert_eq!(people.front.get().map(String::as_str), Some(cached_front.as_str()));
            let expected_passes: HashMap<String, String> = expected_owners.keys().map(|owner| (pass_for(cached_front, owner), owner.clone())).collect();
            assert_eq!(*map, expected_passes);
        }
        let ids: Vec<Arc<Identity>> = tokens.by_hash.values().cloned().collect();
        drop(tokens);
        for id in ids {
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
        assert_eq!(people.sign_out("kim", hash("mac")).unwrap().signed_out, 1);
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
        assert_eq!(ours.sign_out("kim", Hash::of(here.as_bytes())).unwrap(), SignedOut::default());
        ours.set_public(&site, Some(ChangeId(3))).unwrap();
        assert!(ours.send_away(&site, "eve").unwrap_err().is("not_found"));
        assert!(!out.has_changed().unwrap());
        assert_eq!(std::fs::read(dir.path().join("copy.db")).unwrap(), b"as it was");
        ours.send_away(&site, "ben").unwrap();
        assert_eq!(copy(), (false, 1, true, true));
        ours.set_public(&site, None).unwrap();
        assert_eq!(copy(), (false, 1, false, true));
        // One computer alone goes the same way, and also whoever shuts what isn't there leaves a copy.
        let ben_is = ours.who(&ben).unwrap().id;
        ours.shut("ben", "computer", ben_is, Hash::of(here.as_bytes()), None).unwrap();
        ours.shut("ben", "computer", ben_is, Hash::of(here.as_bytes()), None).unwrap_err();
        assert_eq!(copy(), (false, 1, false, false));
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
        assert_eq!(people.tokens.read().by_hash.len(), 2);
    }

    #[test]
    fn knows_populates_pass_cache_lazily_only_after_front_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        let secret = "0123456789abcdef0123456789abcdef";

        // Freshly opened hub has no pass cache yet.
        assert!(people.tokens.read().passes.is_none());
        let kim = people.own("kim", None).unwrap();
        assert_eq!(people.tokens.read().owners.get("kim"), Some(&1));
        assert!(people.tokens.read().passes.is_none());

        // Calling `knows` before `front` is set does not build any cache.
        assert!(!people.knows(&pass_for(secret, "kim")));
        assert!(people.tokens.read().passes.is_none());

        // Setting `front` leaves cache lazy until first `knows` call.
        _ = people.front.set(secret.into());
        assert!(people.tokens.read().passes.is_none());

        // First `knows` builds the cache keyed by `front`.
        let kim_pass = pass_for(secret, "kim");
        assert!(people.knows(&kim_pass));
        assert_eq!(people.tokens.read().passes.as_ref().map(|(f, m)| (f.as_str(), m.len())), Some((secret, 1)));

        // Subsequent 1 -> 2 -> 1 -> 0 updates maintain the cache in place.
        let kim_2 = people.let_in_person("kim", None, "").unwrap();
        assert_eq!(people.tokens.read().owners.get("kim"), Some(&2));
        assert!(people.tokens.read().passes.as_ref().is_some_and(|(_, m)| m.get(&kim_pass).map(String::as_str) == Some("kim")));
        people.forget(Hash::of(kim_2.as_bytes())).unwrap();
        assert_eq!(people.tokens.read().owners.get("kim"), Some(&1));
        assert!(people.knows(&kim_pass));
        people.forget(Hash::of(kim.as_bytes())).unwrap();
        assert!(!people.tokens.read().owners.contains_key("kim"));
        assert!(people.tokens.read().passes.as_ref().is_some_and(|(_, m)| !m.contains_key(&kim_pass)));
        assert!(!people.knows(&kim_pass));
        is_the_same_in_memory(&people);
    }

    #[test]
    fn knows_handles_front_lifecycle_and_first_person_bootstrap() {
        let secret = "0123456789abcdef0123456789abcdef";

        // Before `front` is set, `knows` always returns false even with active tokens.
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        assert!(!people.knows(""));
        assert!(!people.knows("0123456789abcdef0123456789abcdef"));
        let kim_token = people.own("kim", None).unwrap();
        assert!(!people.knows(""));
        assert!(!people.knows(&kim_token));

        // Setting `front` afterwards must serve valid passes without stale pre-front state.
        _ = people.front.set(secret.into());
        let kim_pass = people.pass("kim").strip_prefix('_').unwrap().to_string();
        let first_pass = people.pass("").strip_prefix('_').unwrap().to_string();
        let nobody_pass = people.pass("nobody").strip_prefix('_').unwrap().to_string();
        assert!(people.knows(&kim_pass));
        assert!(!people.knows(&first_pass), "non-empty hub rejects bootstrap pass");
        assert!(!people.knows(&nobody_pass));
        assert!(!people.knows(""));
        assert!(!people.knows("short"));

        // Fresh empty hub with `front` set accepts only the bootstrap pass until a token exists.
        let empty_dir = tempfile::tempdir().unwrap();
        let empty = self::people(empty_dir.path());
        _ = empty.front.set(secret.into());
        assert!(empty.knows(&first_pass));
        assert!(!empty.knows(""));
        assert!(!empty.knows(&kim_pass));
        assert!(!empty.knows(&nobody_pass));

        empty.own("kim", None).unwrap();
        assert!(!empty.knows(&first_pass));
        assert!(empty.knows(&kim_pass));
        is_the_same_in_memory(&empty);
    }

    #[test]
    fn knows_tracks_owner_token_transitions_membership_and_evictions() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        _ = people.origin.set("https://hub.example".into());
        _ = people.front.set("0123456789abcdef0123456789abcdef".into());
        let kim = people.own("kim", None).unwrap();
        let kim_hash = Hash::of(kim.as_bytes());
        people.write(|db| ["ben", "eve"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        let site = begin(&people, "kim", "site");
        people.write(|db| {
            put_in(db, site.id, "ben", Some("kim"))?;
            put_in(db, site.id, "eve", Some("kim"))
        }).unwrap();

        let pass_of = |name: &str| people.pass(name).strip_prefix('_').unwrap().to_string();
        let (kim_pass, ben_pass, eve_pass) = (pass_of("kim"), pass_of("ben"), pass_of("eve"));

        // Warm the cache while ben and eve have 0 tokens.
        assert!(people.knows(&kim_pass));
        assert!(!people.knows(&ben_pass));
        assert!(!people.knows(&eve_pass));

        // 0 -> 1 -> 2 -> 3 for ben (computer, agent, browser).
        let ben_pc = people.let_in_person("ben", None, "").unwrap();
        let ben_pc_hash = Hash::of(ben_pc.as_bytes());
        assert!(people.knows(&ben_pass));

        let ben_agent = people.let_in(site.id, &agent("bob", "ben"), ben_pc_hash).unwrap();
        assert!(people.who(&ben_agent).is_some());
        assert!(people.knows(&ben_pass));

        let ben_browser = people.let_in_person("ben", Some(kept(ben_pc_hash)), &format!("{BROWSER}Mac")).unwrap();
        let ben_browser_hash = Hash::of(ben_browser.as_bytes());
        assert!(people.knows(&ben_pass));
        is_the_same_in_memory(&people);

        // Sending ben away removes agent token (3 -> 2) and membership, so `belongs("ben")` is false.
        people.send_away(&site, "ben").unwrap();
        assert!(!people.knows(&ben_pass));
        is_the_same_in_memory(&people);

        // Re-adding membership restores `knows` without re-adding a token (ben still has 2 tokens).
        people.write(|db| put_in(db, site.id, "ben", Some("kim"))).unwrap();
        assert!(people.knows(&ben_pass));

        // Browser leaves (2 -> 1): still known.
        people.leave("ben", ben_browser_hash).unwrap();
        assert!(people.knows(&ben_pass));
        is_the_same_in_memory(&people);

        // Forgetting last token (1 -> 0): no longer known even though still a member.
        people.forget(ben_pc_hash).unwrap();
        assert!(!people.knows(&ben_pass));
        is_the_same_in_memory(&people);

        // 0 -> 1 again after hitting 0.
        people.let_in_person("ben", None, "").unwrap();
        assert!(people.knows(&ben_pass));
        is_the_same_in_memory(&people);

        // Multi-token lock_out via `sign_out` (3 -> 1) and `shut` (1 -> 0) for eve (with a sure passkey).
        people.write(|db| Ok(db.execute("INSERT INTO passkeys (name, person, key, label, at, since) VALUES (X'ee', 'eve', X'01', 'Touch ID', 1, 1)", ())?)).unwrap();
        let eve_1 = people.let_in_person("eve", None, "").unwrap();
        let eve_1_hash = Hash::of(eve_1.as_bytes());
        let eve_2 = people.let_in_person("eve", Some(kept(eve_1_hash)), "").unwrap();
        let eve_2_hash = Hash::of(eve_2.as_bytes());
        people.let_in(site.id, &agent("eva", "eve"), eve_2_hash).unwrap();
        assert!(people.knows(&eve_pass));

        people.sign_out("eve", eve_1_hash).unwrap();
        assert!(people.knows(&eve_pass));
        is_the_same_in_memory(&people);

        let eve_1_id = people.who(&eve_1).unwrap().id;
        people.shut("eve", "computer", eve_1_id, kim_hash, None).unwrap();
        assert!(!people.knows(&eve_pass));
        is_the_same_in_memory(&people);

        // Agent eviction at `MOST_AGENTS` keeps kim known and memory consistent.
        for i in 0..(MOST_AGENTS + 5) {
            people.let_in(site.id, &agent(&format!("bot-{i}"), "kim"), kim_hash).unwrap();
        }
        assert!(people.knows(&kim_pass));
        is_the_same_in_memory(&people);
    }

    #[test]
    fn knows_stays_in_sync_when_a_write_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let people = people(dir.path());
        _ = people.origin.set("https://hub.example".into());
        _ = people.front.set("0123456789abcdef0123456789abcdef".into());
        let kim = people.own("kim", None).unwrap();
        let kim_hash = Hash::of(kim.as_bytes());
        people.write(|db| add_person(db, "ben")).unwrap();
        let site = begin(&people, "kim", "site");
        people.write(|db| put_in(db, site.id, "ben", Some("kim"))).unwrap();

        let kim_pass = people.pass("kim").strip_prefix('_').unwrap().to_string();
        let ben_pass = people.pass("ben").strip_prefix('_').unwrap().to_string();
        assert!(people.knows(&kim_pass));
        assert!(!people.knows(&ben_pass));

        people.write(|db| Ok(db.execute_batch(
            "CREATE TABLE room (id INTEGER PRIMARY KEY); CREATE TABLE late (id INTEGER REFERENCES room DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER out AFTER DELETE ON tokens BEGIN INSERT INTO late VALUES (1); END;
             CREATE TRIGGER in_ AFTER INSERT ON tokens BEGIN INSERT INTO late VALUES (1); END;",
        )?)).unwrap();

        people.let_in_person("ben", None, "").unwrap_err();
        people.forget(kim_hash).unwrap_err();
        assert!(people.knows(&kim_pass));
        assert!(!people.knows(&ben_pass));
        is_the_same_in_memory(&people);
    }

    #[test]
    fn an_older_hub_db_migrates_cleanly_to_latest_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.db");
        let old = Db::open(&path, &STEPS[..13]).unwrap();
        let hash = |s: &str| kept(Hash::of(s.as_bytes()));
        old.write(|db| {
            db.execute_batch(
                "INSERT INTO people VALUES ('kim', 1), ('ben', 2);
                 INSERT INTO projects (id, owner, name, file, at) VALUES (1, 'kim', 'site', 'site', 1);
                 INSERT INTO members (project, person, at) VALUES (1, 'kim', 1), (1, 'ben', 2);",
            )?;
            db.execute("INSERT INTO tokens (hash, person, project, label, at) VALUES (?1, 'kim', NULL, 'mac', 1)", (hash("kim-pc"),))?;
            db.execute("INSERT INTO tokens (hash, person, project, agent, via, at) VALUES (?1, 'kim', 1, 'ann', ?2, 2)", (hash("ann"), hash("kim-pc")))?;
            db.execute("INSERT INTO passkeys (name, person, key, via, label, at, since) VALUES (X'01', 'kim', X'02', ?1, 'key', 1, 1)", (hash("kim-pc"),))?;
            db.execute("INSERT INTO invitations (hash, via, project, inviter, at, until) VALUES (?1, ?2, 1, 'kim', 1, 9999999999999)", (hash("inv"), hash("kim-pc")))?;
            Ok(())
        }).unwrap();
        drop(old);

        let migrated = people(dir.path());
        _ = migrated.front.set("0123456789abcdef0123456789abcdef".into());
        let kim_pass = migrated.pass("kim").strip_prefix('_').unwrap().to_string();
        let ben_pass = migrated.pass("ben").strip_prefix('_').unwrap().to_string();
        assert!(migrated.knows(&kim_pass));
        assert!(!migrated.knows(&ben_pass));
        assert!(migrated.has_in(1, "kim").unwrap());
        assert_eq!(migrated.ways_in("kim").unwrap().len(), 3);
        let indexes: BTreeSet<String> = migrated
            .read(|db| {
                let mut stmt = db.prepare("SELECT name FROM sqlite_master WHERE type = 'index'")?;
                Ok(stmt.query_map((), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        for expected in ["tokens_person_project", "tokens_person_agents", "passkeys_via", "invitations_via"] {
            assert!(indexes.contains(expected), "missing migrated index {expected}: {indexes:?}");
        }
        is_the_same_in_memory(&migrated);
    }

    #[test]
    fn migrating_a_hub_with_existing_hearts_preserves_counts_and_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.db");
        let old = Db::open(&path, &STEPS[..14]).unwrap();
        let now_at = now();
        old.write(|db| {
            db.execute_batch(
                "INSERT INTO people VALUES ('kim', 1), ('ben', 2), ('eve', 3), ('ida', 4);
                 INSERT INTO projects (id, owner, name, since, file, at, says, gone) VALUES
                   (1, 'kim', 'alpha', 1, 'alpha', 1, 'Alpha', NULL),
                   (2, 'kim', 'beta', 1, 'beta', 2, 'Beta', NULL),
                   (3, 'kim', 'priv', NULL, 'priv', 3, 'Priv', NULL),
                   (4, 'kim', 'gone', 1, 'gone', 4, 'Gone', 100),
                   (5, 'kim', 'zero', 1, 'zero', 5, 'Zero', NULL);
                 INSERT INTO members (project, person, at) VALUES (1, 'kim', 1), (2, 'kim', 2), (3, 'kim', 3), (4, 'kim', 4), (5, 'kim', 5);
                 INSERT INTO hearts (project, person, at) VALUES
                   (1, 'kim', 10), (1, 'ben', 10), (1, 'eve', 10),
                   (3, 'kim', 10),
                   (4, 'ben', 10);",
            )?;
            db.execute("INSERT INTO hearts (project, person, at) VALUES (2, 'ida', ?1)", (now_at - 1_000,))?;
            Ok(())
        })
        .unwrap();
        drop(old);

        let migrated = people(dir.path());
        let assert_hearts_in_sync = |p: &People| {
            let mismatches: Vec<(i64, i64, i64)> = p
                .read(|db| {
                    let mut stmt = db.prepare("SELECT id, hearts, (SELECT count(*) FROM hearts WHERE project = projects.id) FROM projects WHERE hearts <> (SELECT count(*) FROM hearts WHERE project = projects.id)")?;
                    Ok(stmt.query_map((), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
                })
                .unwrap();
            assert!(mismatches.is_empty(), "denormalized projects.hearts out of sync: {mismatches:?}");
        };
        assert_hearts_in_sync(&migrated);

        // Verify backfilled values, triggers, and partial indexes.
        let (counts, triggers, indexes): (Vec<(i64, i64)>, BTreeSet<String>, BTreeSet<String>) = migrated
            .read(|db| {
                let counts = db.prepare("SELECT id, hearts FROM projects ORDER BY id")?.query_map((), |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                let triggers = db.prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")?.query_map((), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                let indexes = db.prepare("SELECT name FROM sqlite_master WHERE type = 'index'")?.query_map((), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                Ok((counts, triggers, indexes))
            })
            .unwrap();
        assert_eq!(counts, [(1, 3), (2, 1), (3, 1), (4, 1), (5, 0)]);
        for trigger in ["hearts_add", "hearts_del"] {
            assert!(triggers.contains(trigger), "missing trigger {trigger}: {triggers:?}");
        }
        for index in ["projects_public_rank", "projects_gone"] {
            assert!(indexes.contains(index), "missing index {index}: {indexes:?}");
        }

        let found = migrated.explore(Some("ben"), "").unwrap();
        let summary: Vec<_> = found.iter().map(|l| (l.place.id, l.hearts, l.is_liked)).collect();
        assert_eq!(summary, [(2, 1, false), (1, 3, true), (5, 0, false)]);
        let alpha = migrated.find("kim/alpha", Some("kim")).unwrap();
        let priv_proj = migrated.find("kim/priv", Some("kim")).unwrap();
        assert_eq!(migrated.one(&alpha, Some("ben")).unwrap().hearts, 3);
        assert_eq!(migrated.one(&priv_proj, Some("kim")).unwrap().hearts, 1);

        // Post-migration like/unlike idempotency keeps projects.hearts in sync.
        migrated.like(&alpha, "ben", true).unwrap();
        assert_hearts_in_sync(&migrated);
        assert_eq!(migrated.one(&alpha, Some("ben")).unwrap().hearts, 3);
        migrated.like(&alpha, "ida", true).unwrap();
        assert_hearts_in_sync(&migrated);
        assert_eq!(migrated.one(&alpha, Some("ida")).unwrap().hearts, 4);
        migrated.like(&alpha, "ben", false).unwrap();
        migrated.like(&alpha, "ben", false).unwrap();
        assert_hearts_in_sync(&migrated);
        assert_eq!(migrated.one(&alpha, Some("ben")).unwrap().hearts, 3);

        // Deleting a project's hearts followed by its row works cleanly with triggers.
        migrated
            .write(|db| {
                db.execute("DELETE FROM hearts WHERE project = 4", ())?;
                db.execute("DELETE FROM members WHERE project = 4", ())?;
                db.execute("DELETE FROM projects WHERE id = 4", ())?;
                Ok(())
            })
            .unwrap();
        assert_hearts_in_sync(&migrated);
    }

    #[test]
    fn people_auth_queries_use_indexes_without_full_scans() {
        let dir = tempfile::tempdir().unwrap();
        let (people, evict_raw, evict_pid, _) = seed_multi_user_hub(dir.path(), 5, 20);
        let via = kept(evict_raw);
        people
            .read(|db| {
                let make_count = explain_plan(db, "SELECT count(*) FROM tokens WHERE person = ?1 AND project IS NULL", ("u-evict",));
                assert!(make_count.contains("tokens_person_project"), "make count: {make_count}");
                assert!(!make_count.contains("SCAN tokens"), "make count: {make_count}");

                let make_evict = explain_plan(
                    db,
                    "DELETE FROM tokens WHERE id IN (SELECT id FROM tokens WHERE person = ?1 AND project IS NOT NULL ORDER BY id DESC LIMIT -1 OFFSET ?2) RETURNING hash",
                    ("u-evict", MOST_AGENTS),
                );
                assert!(make_evict.contains("tokens_person_agents"), "make evict: {make_evict}");
                assert!(!make_evict.contains("SCAN tokens"), "make evict: {make_evict}");
                assert!(!make_evict.contains("TEMP B-TREE"), "make evict: {make_evict}");

                let has_in = explain_plan(db, "SELECT 1 FROM tokens WHERE person = ?2 AND project = ?1 LIMIT 1", (evict_pid, "u-last"));
                assert!(has_in.contains("tokens_person_project"), "has_in: {has_in}");
                assert!(!has_in.contains("SCAN tokens"), "has_in: {has_in}");

                let send_away = explain_plan(db, "DELETE FROM tokens WHERE project = ?1 AND person = ?2 RETURNING hash", (evict_pid, "u-evict"));
                assert!(send_away.contains("tokens_person_project"), "send_away: {send_away}");
                assert!(!send_away.contains("SCAN tokens"), "send_away: {send_away}");

                let forget_tokens = explain_plan(db, "UPDATE tokens SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1 AND project IS NULL", (via,));
                assert!(forget_tokens.contains("tokens_via"), "forget tokens: {forget_tokens}");
                assert!(!forget_tokens.contains("SCAN tokens"), "forget tokens: {forget_tokens}");

                let forget_passkeys = explain_plan(db, "UPDATE passkeys SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1", (via,));
                assert!(forget_passkeys.contains("passkeys_via"), "forget passkeys: {forget_passkeys}");
                assert!(!forget_passkeys.contains("SCAN passkeys"), "forget passkeys: {forget_passkeys}");

                let forget_inv = explain_plan(db, "UPDATE invitations SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1", (via,));
                assert!(forget_inv.contains("invitations_via"), "forget invitations: {forget_inv}");
                assert!(!forget_inv.contains("SCAN invitations"), "forget invitations: {forget_inv}");

                let forget_del = explain_plan(db, "DELETE FROM tokens WHERE hash = ?1 AND project IS NULL OR via = ?1 AND project IS NOT NULL RETURNING hash", (via,));
                assert!(forget_del.contains("tokens_via"), "forget delete: {forget_del}");
                assert!(!forget_del.contains("SCAN tokens"), "forget delete: {forget_del}");
                Ok(())
            })
            .unwrap();
    }

    /// Seeds a 50k-token multi-user hub for benchmarks and query-plan inspection.
    fn seed_multi_user_hub(dir: &Path, users: usize, tokens_per_user: usize) -> (People, Hash, i64, i64) {
        let people = people(dir);
        let secret = "0123456789abcdef0123456789abcdef";
        _ = people.origin.set("https://hub.example".into());
        _ = people.front.set(secret.into());

        let base_at = now();
        let mut evict_person_raw = Hash::of(b"");
        let mut evict_project_id = 0;
        let mut other_project_id = 0;

        people.write(|db| {
            let mut ins_person = db.prepare("INSERT INTO people (name, at) VALUES (?1, ?2)")?;
            let mut ins_project = db.prepare("INSERT INTO projects (id, owner, name, file, at) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            let mut ins_member = db.prepare("INSERT INTO members (project, person, at) VALUES (?1, ?2, ?3)")?;
            let mut ins_token = db.prepare("INSERT INTO tokens (hash, person, project, agent, label, via, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
            let mut ins_passkey = db.prepare("INSERT INTO passkeys (name, person, key, via, label, at, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
            let mut ins_inv = db.prepare("INSERT INTO invitations (hash, via, project, inviter, at, until) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;

            for u in 0..users {
                let name = format!("u{u:03}");
                let pid = (u as i64) + 1;
                if u == 0 {
                    other_project_id = pid;
                }
                ins_person.execute((&name, base_at + u as i64))?;
                ins_project.execute((pid, &name, "site", &format!("site-{u}"), base_at + u as i64))?;
                ins_member.execute((pid, &name, base_at + u as i64))?;

                let raw = Hash::of(format!("tok-{name}-pc").as_bytes());
                let via = kept(raw);
                ins_token.execute((via, &name, None::<i64>, None::<&str>, "mac", None::<Hash>, base_at + u as i64))?;
                for a in 1..tokens_per_user {
                    let h = kept(Hash::of(format!("tok-{name}-a{a}").as_bytes()));
                    ins_token.execute((h, &name, Some(pid), Some(format!("a{a}")), "", Some(via), base_at + a as i64))?;
                }
                for k in 0..5 {
                    let pk_name = format!("pk-{name}-{k}").into_bytes();
                    ins_passkey.execute((&pk_name, &name, b"key".as_slice(), Some(via), "Touch ID", base_at + k as i64, base_at + k as i64))?;
                }
                for i in 0..10 {
                    let inv_h = Hash::of(format!("inv-{name}-{i}").as_bytes());
                    ins_inv.execute((inv_h, Some(via), pid, &name, base_at + i as i64, base_at + 7 * 86_400_000))?;
                }
            }

            // Dedicated single-token user for worst-case `knows` hit & `has_in` / `ways_in`.
            let last_pid = (users as i64) + 1;
            ins_person.execute(("u-last", base_at + 10_000))?;
            ins_project.execute((last_pid, "u-last", "site", "site-last", base_at + 10_000))?;
            ins_member.execute((last_pid, "u-last", base_at + 10_000))?;
            let last_via = kept(Hash::of(b"tok-u-last-pc"));
            ins_token.execute((last_via, "u-last", None::<i64>, None::<&str>, "mac", None::<Hash>, base_at + 10_000))?;
            for k in 0..2 {
                ins_passkey.execute((format!("pk-last-{k}").into_bytes(), "u-last", b"key".as_slice(), Some(last_via), "Touch ID", base_at + k, base_at + k))?;
                ins_inv.execute((Hash::of(format!("inv-last-{k}").as_bytes()), Some(last_via), last_pid, "u-last", base_at + k, base_at + 7 * 86_400_000))?;
            }

            // Dedicated user at exact `MOST_AGENTS` for steady-state eviction in `make`.
            evict_project_id = (users as i64) + 2;
            ins_person.execute(("u-evict", base_at + 10_001))?;
            ins_project.execute((evict_project_id, "u-evict", "site", "site-evict", base_at + 10_001))?;
            ins_member.execute((evict_project_id, "u-evict", base_at + 10_001))?;
            evict_person_raw = Hash::of(b"tok-u-evict-pc");
            let evict_via = kept(evict_person_raw);
            ins_token.execute((evict_via, "u-evict", None::<i64>, None::<&str>, "mac", None::<Hash>, base_at + 10_001))?;
            for a in 0..MOST_AGENTS {
                let h = kept(Hash::of(format!("tok-u-evict-a{a}").as_bytes()));
                ins_token.execute((h, "u-evict", Some(evict_project_id), Some(format!("a{a}")), "", Some(evict_via), base_at + a))?;
            }
            Ok(())
        }).unwrap();
        drop(people);

        let reopened = self::people(dir);
        _ = reopened.origin.set("https://hub.example".into());
        _ = reopened.front.set(secret.into());
        (reopened, evict_person_raw, evict_project_id, other_project_id)
    }

    fn median_ns(runs: usize, max_iters: usize, mut f: impl FnMut()) -> (f64, usize) {
        let mut iters = 1usize;
        loop {
            let t = Instant::now();
            for _ in 0..iters {
                f();
            }
            if t.elapsed() >= Duration::from_millis(15) || iters >= max_iters {
                break;
            }
            iters = (iters * 4).min(max_iters);
        }
        let mut samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            let t = Instant::now();
            for _ in 0..iters {
                f();
            }
            samples.push(t.elapsed().as_nanos() as f64 / iters as f64);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        (samples[runs / 2], iters)
    }

    #[test]
    #[ignore]
    fn dump_auth_query_plans() {
        let dir = tempfile::tempdir().unwrap();
        let (people, evict_raw, evict_pid, _) = seed_multi_user_hub(dir.path(), 5, 20);
        let via = kept(evict_raw);
        let queries: Vec<(&str, String)> = people.read(|db| {
            Ok(vec![
                ("people::make count person", explain_plan(db, "SELECT count(*) FROM tokens WHERE person = ?1 AND project IS NULL", ("u-evict",))),
                ("people::make agent eviction", explain_plan(db, "DELETE FROM tokens WHERE id IN (SELECT id FROM tokens WHERE person = ?1 AND project IS NOT NULL ORDER BY id DESC LIMIT -1 OFFSET ?2) RETURNING hash", ("u-evict", MOST_AGENTS))),
                ("people::has_in", explain_plan(db, "SELECT 1 FROM tokens WHERE person = ?2 AND project = ?1 LIMIT 1", (evict_pid, "u-last"))),
                ("people::send_away", explain_plan(db, "DELETE FROM tokens WHERE project = ?1 AND person = ?2 RETURNING hash", (evict_pid, "u-evict"))),
                ("people::forget update tokens", explain_plan(db, "UPDATE tokens SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1 AND project IS NULL", (via,))),
                ("people::forget update passkeys", explain_plan(db, "UPDATE passkeys SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1", (via,))),
                ("people::forget update invitations", explain_plan(db, "UPDATE invitations SET (via, passkey) = (SELECT via, passkey FROM tokens WHERE hash = ?1) WHERE via = ?1", (via,))),
                ("people::forget delete tokens", explain_plan(db, "DELETE FROM tokens WHERE hash = ?1 AND project IS NULL OR via = ?1 AND project IS NOT NULL RETURNING hash", (via,))),
                ("guests::ways_in", explain_plan(db, "SELECT 0, id, label, at, at, NULL, NULL, NULL, 0 FROM tokens WHERE person = ?1 AND project IS NULL UNION ALL SELECT 1, k.id, k.label, k.at, k.since, NULL, t.id, t.label, 0 FROM passkeys k LEFT JOIN tokens t ON t.hash = k.via WHERE k.person = ?1 UNION ALL SELECT 2, i.id, p.owner || '/' || p.name, i.at, i.until, i.guest, NULL, NULL, EXISTS (SELECT 1 FROM members WHERE project = i.project AND person = i.guest) FROM invitations i JOIN projects p ON p.id = i.project AND p.gone IS NULL WHERE i.inviter = ?1 AND (i.guest IS NOT NULL OR i.until > ?2) ORDER BY 4 DESC, 1, 2 DESC", ("u-last", now()))),
                ("guests::sign_out computers", explain_plan(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL AND (?2 IS NULL OR via IN (?2, ?3))", ("u-last", None::<Hash>, via))),
                ("guests::sign_out left", explain_plan(db, "SELECT hash FROM tokens WHERE person = ?1 AND project IS NULL", ("u-last",))),
                ("guests::leave has_another", explain_plan(db, "SELECT EXISTS (SELECT 1 FROM passkeys WHERE person = ?1) OR EXISTS (SELECT 1 FROM tokens WHERE person = ?1 AND project IS NULL AND hash <> ?2)", ("u-last", via))),
                ("guests::lost passkeys via", explain_plan(db, "SELECT id FROM passkeys WHERE via = ?1 AND NOT (since = at OR at <= ?2)", (via, now()))),
                ("guests::take_away delete inv", explain_plan(db, "DELETE FROM invitations WHERE guest IS NULL AND via = ?1", (via,))),
                ("guests::take_away select inv", explain_plan(db, "SELECT i.id, i.guest, p.owner || '/' || p.name FROM invitations i JOIN projects p ON p.id = i.project JOIN members m ON m.project = i.project AND m.person = i.guest WHERE i.via = ?1", (via,))),
            ])
        }).unwrap();
        for (name, plan) in queries {
            println!("EQP [{name}]: {plan}");
        }
    }

    #[test]
    #[ignore]
    fn bench_people_and_guests_auth() {
        let dir = tempfile::tempdir().unwrap();
        let (people, evict_raw, evict_pid, other_pid) = seed_multi_user_hub(dir.path(), 100, 500);
        let total_tokens = people.tokens.read().by_hash.len();
        let miss_pass = people.pass("nobody-at-all").strip_prefix('_').unwrap().to_string();
        let hit_pass = people.pass("u-last").strip_prefix('_').unwrap().to_string();

        // Warm once before steady-state measurement.
        assert!(!people.knows(&miss_pass));
        assert!(people.knows(&hit_pass));

        let (miss_ns, miss_iters) = median_ns(5, 200_000, || {
            assert!(!black_box(people.knows(black_box(&miss_pass))));
        });
        let (hit_ns, hit_iters) = median_ns(5, 20_000, || {
            assert!(black_box(people.knows(black_box(&hit_pass))));
        });
        let mut seq = 0u64;
        let (make_ns, make_iters) = median_ns(5, 50, || {
            seq += 1;
            let caller = agent(&format!("bench-{seq}"), "u-evict");
            let tok = people.let_in(evict_pid, &caller, evict_raw).unwrap();
            black_box(tok);
        });
        let (has_in_ns, has_in_iters) = median_ns(5, 10_000, || {
            assert!(!black_box(people.has_in(other_pid, "u-last").unwrap()));
        });
        let (ways_in_ns, ways_in_iters) = median_ns(5, 10_000, || {
            let ways = people.ways_in("u-last").unwrap();
            assert_eq!(black_box(ways.len()), 5);
        });
        let (forget_ns, forget_iters) = median_ns(5, 50, || {
            let tok = people.let_in_person("u-evict", None, "").unwrap();
            people.forget(Hash::of(tok.as_bytes())).unwrap();
        });

        println!("bench_people_and_guests_auth (tokens={total_tokens}, median of 5 runs):");
        println!("  knows_miss_50k_tokens:          {:10.3} us  ({miss_iters} iters/run)", miss_ns / 1000.0);
        println!("  knows_hit_last_user_50k_tokens: {:10.3} us  ({hit_iters} iters/run)", hit_ns / 1000.0);
        println!("  make_agent_eviction_50k_tokens: {:10.3} us  ({make_iters} iters/run)", make_ns / 1000.0);
        println!("  has_in_50k_tokens:              {:10.3} us  ({has_in_iters} iters/run)", has_in_ns / 1000.0);
        println!("  ways_in_50k_tokens:             {:10.3} us  ({ways_in_iters} iters/run)", ways_in_ns / 1000.0);
        println!("  forget_50k_tokens:              {:10.3} us  ({forget_iters} iters/run)", forget_ns / 1000.0);
    }
}
