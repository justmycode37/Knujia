//! Who may do what. A person's token opens every project of the hub, and lets agents in. An agent's
//! token is that agent, in that project, and nobody else.

use super::{Server, log};
use crate::db::Db;
use crate::hub::Caller;
use axum::body::Body;
use axum::response::Response;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST, HeaderMap, LOCATION, SET_COOKIE};
use hyper::http::request::Parts;
use hyper::{Method, Request};
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, err};
use parking_lot::{Mutex, RwLock};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, watch};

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
"];

/// How long a link to the site is good for, or a code.
const LINK: Duration = Duration::from_secs(120);

/// How long everybody waits after six wrong digits. So nobody gets far by guessing, and nobody can
/// use up the right ones either. A hundred guesses while they are good, of a million.
const WRONG: Duration = Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 1000 });
/// How many requests somebody can have at the same time. Those who wait count too.
const AT_ONCE: usize = 100;

/// Whose a token is.
#[derive(Debug)]
pub struct Identity {
    pub places: Arc<Semaphore>,
    /// `None` for a person.
    pub project: Option<String>,
    pub who: Caller,
}

/// Who may come in, and by whose token: if that one is signed out meanwhile, they may not.
pub struct Invited {
    person: String,
    by: Hash,
    at: Instant,
}

pub struct Access {
    db: Db,
    /// Where the copy of it is. Whoever has the lock is alone with it.
    copy: Mutex<PathBuf>,
    /// All of them, because every request asks. They change when that is committed, before anybody
    /// else can write.
    tokens: RwLock<HashMap<Hash, Arc<Identity>>>,
    /// Who is let in by the code in a link, once.
    links: Mutex<HashMap<String, Invited>>,
    /// Six digits that let another computer of a person in.
    code: Mutex<Option<(String, Invited)>>,
    /// When somebody may try digits again.
    next_try: Mutex<Instant>,
    /// The token of the person whose computer this is.
    own: OnceLock<Hash>,
    /// Rings when somebody is signed out.
    pub(super) out: watch::Sender<()>,
}

impl Access {
    fn open(path: &Path, copy: &Path) -> Result<Access> {
        let db = Db::open(path, STEPS)?;
        let tokens = db.read(|db| {
            let mut all = db.prepare("SELECT hash, project, name, model, session FROM tokens")?;
            let rows = all.query_map((), |row| {
                let project: Option<String> = row.get(1)?;
                let who = Caller { name: row.get(2)?, model: row.get(3)?, session: row.get(4)?, person: project.is_none() };
                Ok((row.get(0)?, Arc::new(Identity { places: Arc::new(Semaphore::new(AT_ONCE)), project, who })))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        Ok(Access { db, copy: Mutex::new(copy.into()), tokens: RwLock::new(tokens), links: Mutex::default(), code: Mutex::default(), next_try: Mutex::new(Instant::now()), own: OnceLock::new(), out: watch::Sender::new(()) })
    }

    /// Like [`Access::open`]. If the file is damaged, the last copy takes its place, and without one
    /// everybody has to come in again. That is better than no hub at all.
    pub fn open_or_mend(path: &Path, copy: &Path) -> Result<Access> {
        let first = Access::open(path, copy);
        if !first.as_ref().is_err_and(|e| e.is("damaged")) {
            return first;
        }
        log("hub.db is damaged, so the last copy takes its place");
        std::fs::rename(path, path.with_extension("damaged"))?;
        ["db-wal", "db-shm"].iter().for_each(|end| _ = std::fs::remove_file(path.with_extension(end)));
        if copy.exists() {
            std::fs::copy(copy, path)?;
        }
        Access::open(path, copy)
    }

    pub fn back_up(&self) -> Result<()> {
        self.db.copy_to(&self.copy.lock())
    }

    pub fn who(&self, token: &str) -> Option<Arc<Identity>> {
        self.tokens.read().get(&Hash::of(token.as_bytes())).cloned()
    }

    /// Whether a person of this hub has this name. No agent can have it then.
    pub fn is_person(&self, name: &str) -> bool {
        self.tokens.read().values().any(|id| id.who.person && id.who.name.eq_ignore_ascii_case(name))
    }

    /// A person's token that another one takes the place of.
    fn forget(&self, hash: Hash) -> Result<()> {
        self.db.write(|db| Ok(db.execute("DELETE FROM tokens WHERE hash = ?1 AND project IS NULL", (hash,))?))?;
        self.tokens.write().remove(&hash);
        Ok(())
    }

    /// A token for the person whose computer this is. The one they have stays if it is still good.
    pub fn own(&self, name: &str, known: Option<&str>) -> Result<String> {
        let token = match known {
            Some(token) if self.who(token).is_some_and(|id| id.who.person) => token.into(),
            _ => self.let_in_person(name, None)?,
        };
        _ = self.own.set(Hash::of(token.as_bytes()));
        Ok(token)
    }

    fn let_in_person(&self, name: &str, by: Option<Hash>) -> Result<String> {
        self.let_in(None, &Caller { name: name.into(), person: true, ..Caller::default() }, by)
    }

    pub fn let_in_invited(&self, invited: &Invited) -> Result<String> {
        self.let_in_person(&invited.person, Some(invited.by))
    }

    /// One of their computers is lost, and they can't say which token was on it. So all of them have
    /// to come in again, and the agents there too. Only the computer they are at stays, and this one:
    /// whoever has it has everything anyway.
    pub fn sign_out(&self, person: &str, at: Hash) -> Result<usize> {
        let own = self.own.get().copied().unwrap_or(at);
        // The copy would let them in again if it is needed. The next one comes within the hour.
        let copy = self.copy.lock();
        std::fs::remove_file(&*copy).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
        let work = |db: &Connection| {
            let mut gone = db.prepare(
                "WITH lost AS (SELECT hash FROM tokens WHERE project IS NULL AND name = ?1 AND hash NOT IN (?2, ?3))
                 SELECT hash FROM tokens WHERE hash IN lost OR via IN lost",
            )?;
            let gone = gone.query_map((person, at, own), |row| row.get(0))?.collect::<rusqlite::Result<HashSet<Hash>>>()?;
            for hash in &gone {
                db.execute("DELETE FROM tokens WHERE hash = ?1", (hash,))?;
            }
            Ok(gone)
        };
        let mut people = 0;
        self.db.write_then(work, |gone| {
            self.tokens.write().retain(|hash, id| {
                let stays = !gone.contains(hash);
                people += usize::from(!stays && id.who.person);
                stays
            });
        })?;
        // What they have asked for a moment ago may be in the wrong hands as well.
        self.links.lock().clear();
        *self.code.lock() = None;
        self.out.send_replace(());
        Ok(people)
    }

    /// Makes a token: for an agent in a project, or for a person. `by` is the person's token that lets
    /// them in, as long as it is good itself.
    pub fn let_in(&self, project: Option<&str>, who: &Caller, by: Option<Hash>) -> Result<String> {
        let token = format!("kn_{}", random()?);
        let hash = Hash::of(token.as_bytes());
        let work = |db: &Connection| {
            if by.is_some_and(|by| !self.tokens.read().contains_key(&by)) {
                return Err(stranger());
            }
            let via = by.filter(|_| project.is_some());
            db.execute("INSERT INTO tokens (hash, project, name, model, session, at, via) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", (hash, project, &who.name, &who.model, &who.session, now(), via))?;
            Ok(())
        };
        let identity = Identity { places: Arc::new(Semaphore::new(AT_ONCE)), project: project.map(String::from), who: who.clone() };
        self.db.write_then(work, |()| self.tokens.write().insert(hash, Arc::new(identity)))?;
        Ok(token)
    }

    /// The code for a link that signs a person in to the site.
    pub fn link(&self, person: &str, by: Hash) -> Result<String> {
        let code = random()?;
        let mut links = self.links.lock();
        links.retain(|_, invited| invited.at.elapsed() < LINK);
        links.insert(code.clone(), Invited { person: person.into(), by, at: Instant::now() });
        Ok(code)
    }

    /// Six digits for another computer, or for a phone. Only the newest ones count.
    pub fn code(&self, person: &str, by: Hash) -> Result<String> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
        let code = format!("{:06}", u64::from_le_bytes(bytes) % 1_000_000);
        *self.code.lock() = Some((code.clone(), Invited { person: person.into(), by, at: Instant::now() }));
        Ok(code)
    }

    /// Who is let in by six digits. If others try too, it takes a while.
    pub async fn digits(&self, typed: &str) -> Option<Invited> {
        let begun = Instant::now();
        while begun.elapsed() < LINK / 4 {
            let wait = {
                let mut next = self.next_try.lock();
                let wait = next.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    let mut open = self.code.lock();
                    let is_right = open.as_ref().is_some_and(|(right, invited)| right == typed && invited.at.elapsed() < LINK);
                    if !is_right {
                        *next = Instant::now() + WRONG;
                    }
                    return open.take_if(|_| is_right).map(|(_, invited)| invited);
                }
                wait
            };
            tokio::time::sleep(wait).await;
        }
        None
    }

    /// Who is let in by the code in a link.
    pub fn follow(&self, code: &str) -> Option<Invited> {
        self.links.lock().remove(code).filter(|invited| invited.at.elapsed() < LINK)
    }
}

fn random() -> Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn text(headers: &HeaderMap, name: impl hyper::header::AsHeaderName) -> &str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    text(headers, AUTHORIZATION).strip_prefix("Bearer ").map(str::trim)
}

/// Whoever hears this and has a person behind them gets a new token.
pub fn stranger() -> Error {
    err!("no_access", "This hub doesn't know you.").status(401)
}

/// The site's cookie. Cookies don't care about ports, so any program on this computer whose page is
/// opened gets to see it, also the products that agents build. So it is only the hash of the person's
/// token, and good for looking and nothing else. The token itself is in the storage of the site,
/// which no other port can read, and its script sends it along with whatever the person does.
const SIGNED_IN: &str = "knujia";

impl Server {
    /// Whose request this is, by its token.
    pub fn caller(&self, headers: &HeaderMap) -> Result<Arc<Identity>> {
        bearer(headers).and_then(|token| self.access.who(token)).ok_or_else(stranger)
    }

    /// The person at the site: by their token, or, if they only look, by its cookie.
    pub fn visitor(&self, head: &Request<Body>) -> Option<Caller> {
        let headers = head.headers();
        let id = match looking(headers) {
            _ if bearer(headers).is_some() => self.caller(headers).ok(),
            Some(hash) if head.method().is_safe() && is_our_name(text(headers, HOST)) => self.access.tokens.read().get(&hash).cloned(),
            _ => None,
        };
        id.filter(|id| id.who.person).map(|id| id.who.clone())
    }

    /// Answers a link that signs in: `GET /in/<code>`, or `GET /in?code=<six digits>` from a page
    /// that asks for them.
    pub async fn sign_in(&self, head: &Parts) -> Option<Response> {
        let (uri, headers) = (&head.uri, &head.headers);
        let typed = uri.query().filter(|_| uri.path() == "/in").and_then(|query| query.strip_prefix("code="));
        let code = uri.path().strip_prefix("/in/").or(typed).filter(|_| head.method == Method::GET)?;
        let invited = match typed {
            _ if !is_our_name(text(headers, HOST)) => None,
            None => self.access.follow(code),
            // Another website may not guess.
            Some(_) if ["cross-site", "same-site"].contains(&text(headers, "sec-fetch-site")) => None,
            Some(digits) => self.access.digits(digits).await,
        };
        let answer = Response::builder().header("cache-control", "no-store");
        let Some(token) = invited.and_then(|invited| self.access.let_in_invited(&invited).ok()) else {
            // An old link leads to the site all the same.
            return answer.status(303).header(LOCATION, "/").body(Body::empty()).ok();
        };
        if let Some(old) = looking(headers) {
            _ = self.access.forget(old);
        }
        // This page is the only one that ever has the token in it, and a code opens it once. The cookie
        // is good for a year. Links from elsewhere may open the site, but nothing else is sent it.
        answer
            .header(SET_COOKIE, format!("{SIGNED_IN}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000", Hash::of(token.as_bytes())))
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(format!("<!doctype html><title>Knujia</title><script>localStorage.knujia=\"{token}\";location.replace(\"/\")</script><noscript><a href=\"/\">Come in</a></noscript>")))
            .ok()
    }
}

/// What the site's cookie says.
fn looking(headers: &HeaderMap) -> Option<Hash> {
    let mut cookies = headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|all| all.split(';'));
    cookies.find_map(|cookie| cookie.trim().strip_prefix(SIGNED_IN)?.strip_prefix('=')?.parse().ok())
}

/// A website can give itself a name that leads to this computer, and then its pages count as ours
/// for a browser. Nobody can do that with a plain address, or a name that is only known around here.
fn is_our_name(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    name.parse::<IpAddr>().is_ok() || !name.is_empty() && !name.contains('.') || name.ends_with(".local")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_somebody_else_can_have_is_not_ours() {
        for host in ["127.0.0.1:7420", "localhost", "localhost:1", "[::1]:7420", "10.0.0.5:7420", "mac.local:7420", "mac"] {
            assert!(is_our_name(host), "{host}");
        }
        for host in ["", "evil.example:7420", "127.0.0.1.evil.example", "localhost.evil.example", "evil.example:x"] {
            assert!(!is_our_name(host), "{host}");
        }
    }

    #[test]
    fn who_is_in_is_the_same_in_memory_and_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let access = Access::open(&dir.path().join("hub.db"), &dir.path().join("copy.db")).unwrap();
        let ours = Hash::of(access.own("kim", None).unwrap().as_bytes());
        let agent = Caller { name: "ann".into(), ..Caller::default() };
        for round in 0..20 {
            let lost = Hash::of(access.let_in_person("kim", None).unwrap().as_bytes());
            std::thread::scope(|threads| {
                for _ in 0..3 {
                    threads.spawn(|| (0..5).for_each(|_| _ = access.let_in(Some("p"), &agent, Some(lost))));
                }
                threads.spawn(|| access.sign_out("kim", ours).unwrap());
            });
            let stored: HashSet<Hash> = access.db.read(|db| Ok(db.prepare("SELECT hash FROM tokens")?.query_map((), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)).unwrap();
            assert_eq!(stored, HashSet::from([ours]), "round {round}");
            assert_eq!(access.tokens.read().keys().copied().collect::<HashSet<_>>(), stored, "round {round}");
        }
    }

    #[test]
    fn who_could_not_be_written_down_is_not_in_and_not_out() {
        let dir = tempfile::tempdir().unwrap();
        let access = Access::open(&dir.path().join("hub.db"), &dir.path().join("copy.db")).unwrap();
        let ours = Hash::of(access.own("kim", None).unwrap().as_bytes());
        let other = access.let_in_person("kim", None).unwrap();
        // Refused only when all of it is written, as if the disk were full.
        access.db.write(|db| Ok(db.execute_batch(
            "CREATE TABLE room (id INTEGER PRIMARY KEY); CREATE TABLE late (id INTEGER REFERENCES room DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER out AFTER DELETE ON tokens BEGIN INSERT INTO late VALUES (1); END;
             CREATE TRIGGER in_ AFTER INSERT ON tokens BEGIN INSERT INTO late VALUES (1); END;",
        )?)).unwrap();
        access.sign_out("kim", ours).unwrap_err();
        access.let_in_person("kim", None).unwrap_err();
        assert!(access.who(&other).is_some());
        assert_eq!(access.tokens.read().len(), 2);
    }
}
