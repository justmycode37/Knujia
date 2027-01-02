//! How somebody comes in: whose request it is, a link to the site, and digits for another computer.

use super::Server;
use super::door::over;
use crate::hub::Caller;
use crate::people::{By, Fresh, IN_A_BROWSER, Identity, MANY, People, kept, random, stranger};
use axum::body::Body;
use axum::response::Response;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, LOCATION, ORIGIN, SET_COOKIE};
use hyper::http::request::Parts;
use hyper::{Method, Request};
use knujia_core::time::{Millis, now};
use knujia_core::wire::SignedOut;
use knujia_core::{Error, Hash, Result, err};
use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a link to the site is good for, or a code.
pub const LINK: Duration = Duration::from_secs(120);

/// How long everybody waits after six wrong digits. So nobody gets far by guessing, and nobody can
/// use up the right ones either. A hundred guesses while they are good, of a million.
const WRONG: Duration = Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 1000 });

/// Who may come in, and by whose token: if that one is signed out meanwhile, they may not. Without one they have
/// just shown who they are.
pub struct Invited {
    pub person: String,
    by: Option<Hash>,
    /// The address of the project that it is about.
    pub project: Option<String>,
}

pub struct Access {
    people: Arc<People>,
    /// Six digits that let another computer of a person in, and until when.
    code: Mutex<Option<(String, Invited, Instant)>>,
    /// When somebody may try digits again.
    next_try: Mutex<Instant>,
}

impl Access {
    pub fn new(people: Arc<People>) -> Access {
        Access { people, code: Mutex::default(), next_try: Mutex::new(Instant::now()) }
    }

    pub fn let_in(&self, invited: &Invited, label: &str) -> Result<String> {
        self.people.let_in_person(&invited.person, invited.by, label)
    }

    /// See [`People::sign_out`]. What they have asked for a moment ago may be in the wrong hands as well.
    pub fn sign_out(&self, person: &str, at: Hash) -> Result<SignedOut> {
        self.code.lock().take_if(|(_, invited, _)| invited.person == person);
        self.people.write(|db| Ok(db.execute("DELETE FROM once WHERE person = ?1", (person,))?))?;
        self.people.sign_out(person, at)
    }

    /// A code that lets a person in once, on the site or on a computer.
    pub fn link(&self, person: &str, by: Option<Hash>, project: Option<String>, lasts: Duration) -> Result<String> {
        // What stands in front of the hub sees that somebody has got it from us.
        let code = random()? + &self.people.ends(now() + lasts.as_millis() as Millis);
        let until = now() + lasts.as_millis() as Millis;
        self.people.write(|db| {
            db.execute("DELETE FROM once WHERE until < ?1", (now(),))?;
            // Whoever asks for more and more of them gets them, and their oldest ones are over.
            db.execute("DELETE FROM once WHERE hash IN (SELECT hash FROM once WHERE person = ?1 ORDER BY until DESC, rowid DESC LIMIT -1 OFFSET ?2)", (person, MANY as i64 - 1))?;
            Ok(db.execute("INSERT INTO once (hash, until, person, via, project) VALUES (?1, ?2, ?3, ?4, ?5)", (self.people.kept_code(&code), until, person, by.map(kept), &project))?)
        })?;
        Ok(code)
    }

    /// Six digits for another computer, or for a phone. Only the newest ones count.
    pub fn code(&self, person: &str, by: Hash) -> Result<String> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|e| err!("internal", "no random numbers: {e}").status(500))?;
        let code = format!("{:06}", u64::from_le_bytes(bytes) % 1_000_000);
        *self.code.lock() = Some((code.clone(), Invited { person: person.into(), by: Some(kept(by)), project: None }, Instant::now() + LINK));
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
                    let is_right = open.as_ref().is_some_and(|(right, _, until)| right == typed && *until > Instant::now());
                    if !is_right {
                        *next = Instant::now() + WRONG;
                    }
                    return open.take_if(|_| is_right).map(|(_, invited, _)| invited);
                }
                wait
            };
            tokio::time::sleep(wait).await;
        }
        None
    }

    /// Who would be let in by such a code.
    pub fn whose(&self, code: &str) -> Option<String> {
        self.people.read(|db| Ok(db.query_row("SELECT person FROM once WHERE hash = ?1 AND until > ?2 AND person IS NOT NULL AND used IS NULL", (self.people.kept_code(code), now()), |row| row.get(0)).optional()?)).ok()?
    }

    /// Whether a code of theirs was used, and which project it was for.
    pub fn is_used(&self, person: &str, code: &str) -> Result<Option<Option<String>>> {
        self.people.read(|db| Ok(db.query_row("SELECT project FROM once WHERE hash = ?1 AND person = ?2 AND used IS NOT NULL", (self.people.kept_code(code), person), |row| row.get(0)).optional()?))
    }

    /// Lets somebody in with such a code: it is used up and they have their token, or nothing of it. `here` says who is
    /// signed in there already, and with what: that person needs no other one. If our answer gets lost, whoever asks again
    /// with the same random part gets the same again, as long as the code would have been good.
    pub fn enter(&self, code: &str, here: Option<&(Hash, String)>, label: &str, random: String) -> Result<(Invited, Option<String>)> {
        let wrong = || wrong_code(self.people.origin.get().map(|origin| &**origin));
        self.people.with_token(|db| {
            let hash = self.people.kept_code(code);
            let found = db.query_row("SELECT person, via, project, used FROM once WHERE hash = ?1 AND until > ?2 AND person IS NOT NULL", (hash, now()), |row| {
                Ok((Invited { person: row.get(0)?, by: row.get(1)?, project: row.get(2)? }, row.get::<_, Option<Hash>>(3)?))
            });
            let (invited, used) = found.optional()?.ok_or_else(wrong)?;
            let (at, token, made) = if let Some((at, _)) = here.filter(|(_, name)| *name == invited.person) {
                (*at, None, None)
            } else {
                let new = Fresh { project: None, who: Caller::person(&invited.person), by: invited.by.map_or(By::Nobody, By::Token), label, random };
                let (token, made) = self.people.make(db, &new)?;
                (Hash::of(token.as_bytes()), Some(token), made)
            };
            // Somebody else who has the code, or one who was thrown out again meanwhile.
            if used.is_some_and(|used| used != kept(at) || made.is_some()) {
                return Err(wrong());
            }
            db.execute("UPDATE once SET used = ?2 WHERE hash = ?1", (hash, kept(at)))?;
            Ok(((invited, token), made))
        })
    }
}

/// On a hub for others it may be somebody else who has used it.
fn wrong_code(origin: Option<&str>) -> Error {
    origin.map_or_else(|| err!("wrong_code", "This code is wrong, or it is too old.").status(403).next("Get a new one where the person has access: from the hub's site, or with knujia login on a computer. Each is good once, for some minutes."), over)
}

pub fn text(headers: &HeaderMap, name: impl hyper::header::AsHeaderName) -> &str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    text(headers, AUTHORIZATION).strip_prefix("Bearer ").map(str::trim)
}

/// The site's cookie. Cookies don't care about ports, so on one's own computer any program whose page is
/// opened gets to see it. There it is only the hash of the person's token, good for looking and nothing else, and
/// `hub.db` has only a hash of it in turn. The token itself is in the storage of the site, which no other port can
/// read, and its script sends it along with whatever the person does.
const SIGNED_IN: &str = "knujia";
/// The same for a hub behind HTTPS. Browsers make sure that nobody else has set or sees a cookie with such a name,
/// so it is the token itself, and no script ever has that.
const SIGNED_IN_SAFELY: &str = "__Host-knujia";

impl Server {
    fn signed_in(&self) -> &'static str {
        if self.is_https() { SIGNED_IN_SAFELY } else { SIGNED_IN }
    }

    /// Whose token the site's cookie is about.
    pub(super) fn looking(&self, headers: &HeaderMap) -> Option<Hash> {
        let mut cookies = headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|all| all.split(';'));
        let cookie = cookies.find_map(|cookie| cookie.trim().strip_prefix(self.signed_in())?.strip_prefix('='))?;
        if self.hub.origin().is_some() { (cookie.starts_with(IN_A_BROWSER) && self.hub.people.is_of_now(cookie)).then(|| Hash::of(cookie.as_bytes())) } else { cookie.parse().ok() }
    }

    /// What a browser gets to keep for a token.
    pub(super) fn cookies(&self, token: &str) -> Vec<String> {
        let keeps = |name: &str, value: &str| format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000{}", if self.is_https() { "; Secure" } else { "" });
        let hash = Hash::of(token.as_bytes()).to_string();
        let whose = keeps(self.signed_in(), if self.hub.origin().is_some() { token } else { &hash });
        // For what stands in front of us, see `People::pass`.
        let wakes = token.splitn(3, '_').nth(2).map(|pass| keeps("__Host-knujia-wakes", pass));
        [Some(whose), wakes].into_iter().flatten().collect()
    }

    /// The token of whoever wants to do something. The site of a hub for others has it in its cookie, and there a
    /// browser says which website is asking.
    pub fn token(&self, headers: &HeaderMap) -> Option<Hash> {
        match bearer(headers) {
            Some(token) => (!token.starts_with(IN_A_BROWSER) && self.hub.people.is_of_now(token)).then(|| Hash::of(token.as_bytes())),
            None => self.looking(headers).filter(|_| self.hub.origin().is_some_and(|origin| text(headers, ORIGIN) == origin)),
        }
    }

    /// Whose request this is.
    pub fn caller(&self, headers: &HeaderMap) -> Result<Arc<Identity>> {
        self.token(headers).and_then(|token| self.hub.people.by_hash(token)).ok_or_else(stranger)
    }

    /// The person at the site: by their token, or, if they only look, by its cookie.
    pub fn visitor<B>(&self, head: &Request<B>) -> Option<Caller> {
        let headers = head.headers();
        let id = match head.method().is_safe() && bearer(headers).is_none() {
            true => self.looking(headers).and_then(|hash| self.hub.people.by_hash(hash)),
            false => self.caller(headers).ok(),
        };
        id.filter(|id| id.who.person).map(|id| id.who.clone())
    }

    /// Answers a link that signs in: `GET /in/<code>`, or `GET /in?code=<six digits>` from a page
    /// that asks for them. On a hub for others a page asks first, see `door`.
    pub async fn sign_in(&self, head: &Parts) -> Option<Response> {
        if self.hub.origin().is_some() {
            return None;
        }
        let (uri, headers) = (&head.uri, &head.headers);
        let typed = uri.query().filter(|_| uri.path() == "/in").and_then(|query| query.strip_prefix("code="));
        let code = uri.path().strip_prefix("/in/").or(typed).filter(|_| head.method == Method::GET)?;
        // Another website may neither guess, nor make this somebody else's browser with a link of theirs. What knujia
        // opens itself comes from no website.
        let entered = match typed {
            _ if ["cross-site", "same-site"].contains(&text(headers, "sec-fetch-site")) => None,
            None => self.access.enter(code, None, "", random().ok()?).ok().and_then(|(invited, token)| Some((invited.person, token?))),
            Some(digits) => self.access.digits(digits).await.and_then(|invited| Some((self.access.let_in(&invited, "").ok()?, invited.person))).map(|(token, person)| (person, token)),
        };
        let answer = Response::builder().header("cache-control", "no-store");
        let Some((person, token)) = entered else {
            // An old link leads to the site all the same.
            return answer.status(303).header(LOCATION, "/").body(Body::empty()).ok();
        };
        // Somebody else's stays good: whoever comes in here has no say over it.
        if let Some(old) = self.looking(headers)
            && self.hub.people.by_hash(old).is_some_and(|id| person == id.who.name)
        {
            _ = self.hub.people.forget(old);
        }
        // This page is the only one that ever has the token in it, and a code opens it once. The cookie
        // is good for a year. Links from elsewhere may open the site, but nothing else is sent it.
        self.cookies(&token)
            .into_iter()
            .fold(answer, |answer, cookie| answer.header(SET_COOKIE, cookie))
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Body::from(format!("<!doctype html><title>Knujia</title><script>localStorage.knujia=\"{token}\";location.replace(\"/\")</script><noscript><a href=\"/\">Come in</a></noscript>")))
            .ok()
    }
}

/// Whether somebody asked for this computer itself, and not for a name that only leads to it now.
pub fn is_here(host: &str) -> bool {
    let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|c| c.is_ascii_digit())).map_or(host, |(name, _)| name);
    name == "localhost" || name.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_somebody_else_can_have_is_not_this_computer() {
        for host in ["127.0.0.1:7420", "localhost", "localhost:1", "[::1]:7420", "[::1]"] {
            assert!(is_here(host), "{host}");
        }
        for host in ["", "evil.example:7420", "127.0.0.1.evil.example", "localhost.evil.example", "evil.example:x", "10.0.0.5:7420", "0.0.0.0", "mac"] {
            assert!(!is_here(host), "{host}");
        }
    }
}
