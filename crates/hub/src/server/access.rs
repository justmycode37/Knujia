//! Who may do what. A person's token opens every project of the hub, and lets agents in. An agent's
//! token is that agent, in that project, and nobody else.

use super::{Person, Server};
use crate::db::Db;
use crate::hub::Caller;
use axum::body::Body;
use axum::response::Response;
use hyper::header::{AUTHORIZATION, COOKIE, HOST, HeaderMap, LOCATION, ORIGIN, SET_COOKIE};
use hyper::http::request::Parts;
use hyper::{Method, Request};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const STEPS: &[&str] = &["
-- Only the hashes are here, so nobody can use what they find in this file or in a copy of it.
CREATE TABLE tokens (
  hash BLOB PRIMARY KEY,
  project TEXT,                       -- none: a person, who may use all of them
  name TEXT NOT NULL,
  model TEXT NOT NULL,
  session TEXT NOT NULL,
  at INTEGER NOT NULL) WITHOUT ROWID;
"];

/// How long a link to the site is good for.
const LINK: Duration = Duration::from_secs(120);

/// Whose a token is.
#[derive(Debug)]
pub struct Identity {
    /// `None` for a person.
    pub project: Option<String>,
    pub who: Caller,
}

pub struct Access {
    db: Db,
    /// All of them, because every request asks.
    tokens: RwLock<HashMap<Hash, Arc<Identity>>>,
    /// Who is let in by the code in a link, once.
    links: Mutex<HashMap<String, (String, Instant)>>,
}

impl Access {
    pub fn open(path: &Path) -> Result<Access> {
        let db = Db::open(path, STEPS)?;
        let tokens = db.read(|db| {
            let mut all = db.prepare("SELECT hash, project, name, model, session FROM tokens")?;
            let rows = all.query_map((), |row| {
                let project: Option<String> = row.get(1)?;
                let who = Caller { name: row.get(2)?, model: row.get(3)?, session: row.get(4)?, person: project.is_none() };
                Ok((row.get(0)?, Arc::new(Identity { project, who })))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        Ok(Access { db, tokens: RwLock::new(tokens), links: Mutex::default() })
    }

    pub fn who(&self, token: &str) -> Option<Arc<Identity>> {
        self.tokens.read().get(&Hash::of(token.as_bytes())).cloned()
    }

    /// Whether a person of this hub has this name. No agent can have it then.
    pub fn is_person(&self, name: &str) -> bool {
        self.tokens.read().values().any(|id| id.who.person && id.who.name.eq_ignore_ascii_case(name))
    }

    /// Makes a token: for an agent in a project, or for a person.
    pub fn let_in(&self, project: Option<&str>, who: &Caller) -> Result<String> {
        let token = format!("kn_{}", random()?);
        let hash = Hash::of(token.as_bytes());
        self.db.write(|db| {
            db.execute("INSERT INTO tokens (hash, project, name, model, session, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", (hash, project, &who.name, &who.model, &who.session, now()))?;
            Ok(())
        })?;
        self.tokens.write().insert(hash, Arc::new(Identity { project: project.map(String::from), who: who.clone() }));
        Ok(token)
    }

    /// The code for a link that signs a person in to the site.
    pub fn link(&self, person: &str) -> Result<String> {
        let code = random()?;
        let mut links = self.links.lock();
        links.retain(|_, (_, at)| at.elapsed() < LINK);
        links.insert(code.clone(), (person.into(), Instant::now()));
        Ok(code)
    }

    fn follow(&self, code: &str) -> Option<String> {
        self.links.lock().remove(code).filter(|(_, at)| at.elapsed() < LINK).map(|(person, _)| person)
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

/// The site's cookie. Other sites on this computer, on other ports, get to see it as well: the
/// products that agents build run under another name (localhost) for that reason.
const SIGNED_IN: &str = "knujia";

impl Server {
    /// Whose request this is: by its token, or by the cookie of the site.
    pub fn caller(&self, head: &Parts) -> Result<Arc<Identity>> {
        let headers = &head.headers;
        if let Some(token) = bearer(headers) {
            return self.access.who(token).ok_or_else(|| err!("no_access", "This hub doesn't know you.").status(401).next("Ask the person to run knujia login <hub> <token>. knujia token prints theirs, where they have access."));
        }
        let id = self.signed_in(headers).ok_or_else(|| err!("no_access", "This needs a token.").status(401))?;
        if !is_from_us(&head.method, headers) {
            return Err(err!("no_access", "Another website can't use this hub.").status(403));
        }
        Ok(id)
    }

    pub fn signed_in(&self, headers: &HeaderMap) -> Option<Arc<Identity>> {
        if !is_our_name(text(headers, HOST)) {
            return None;
        }
        let mut cookies = headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|all| all.split(';'));
        let token = cookies.find_map(|cookie| cookie.trim().strip_prefix(SIGNED_IN)?.strip_prefix('='))?;
        self.access.who(token).filter(|id| id.who.person)
    }

    /// Answers a link that signs in: `GET /in/<code>`.
    pub fn sign_in(&self, request: &Request<Body>) -> Option<Response> {
        let code = request.uri().path().strip_prefix("/in/").filter(|_| request.method() == Method::GET)?;
        let answer = Response::builder().status(303).header(LOCATION, "/").header("cache-control", "no-store");
        // Whoever is in already stays who they are, and an old link leads to the site all the same.
        let person = self.access.follow(code).filter(|_| self.signed_in(request.headers()).is_none() && is_our_name(text(request.headers(), HOST)));
        let token = person.and_then(|name| self.person(&name, None).ok());
        let answer = match token {
            // Good for a year. Links from elsewhere may open the site, but nothing else is sent the cookie.
            Some(token) => answer.header(SET_COOKIE, format!("{SIGNED_IN}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000")),
            None => answer,
        };
        answer.body(Body::empty()).ok()
    }
}

/// A browser sends the cookie along with whatever a page does, and only our pages may do something.
pub fn is_from_us(method: &Method, headers: &HeaderMap) -> bool {
    match text(headers, ORIGIN).split_once("://") {
        Some((_, host)) => host == text(headers, HOST),
        None => method == Method::GET && !headers.contains_key(ORIGIN),
    }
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

impl Person {
    /// The name of whoever is signed in.
    pub fn name(&self) -> Option<&str> {
        self.0.as_ref().map(|who| who.name.as_str())
    }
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
}
