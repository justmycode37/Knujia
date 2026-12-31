//! How somebody comes in: whose request it is, a link to the site, and digits for another computer.

use super::Server;
use crate::hub::Caller;
use crate::people::{Identity, People, random, stranger};
use axum::body::Body;
use axum::response::Response;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, LOCATION, SET_COOKIE};
use hyper::http::request::Parts;
use hyper::{Method, Request};
use knujia_core::{Hash, Result, err};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a link to the site is good for, or a code.
const LINK: Duration = Duration::from_secs(120);

/// How long everybody waits after six wrong digits. So nobody gets far by guessing, and nobody can
/// use up the right ones either. A hundred guesses while they are good, of a million.
const WRONG: Duration = Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 1000 });

/// Who may come in, and by whose token: if that one is signed out meanwhile, they may not.
pub struct Invited {
    person: String,
    by: Hash,
    at: Instant,
}

pub struct Access {
    people: Arc<People>,
    /// Who is let in by the code in a link, once.
    links: Mutex<HashMap<String, Invited>>,
    /// Six digits that let another computer of a person in.
    code: Mutex<Option<(String, Invited)>>,
    /// When somebody may try digits again.
    next_try: Mutex<Instant>,
}

impl Access {
    pub fn new(people: Arc<People>) -> Access {
        Access { people, links: Mutex::default(), code: Mutex::default(), next_try: Mutex::new(Instant::now()) }
    }

    pub fn let_in(&self, invited: &Invited) -> Result<String> {
        self.people.let_in_person(&invited.person, Some(invited.by), "")
    }

    /// See [`People::sign_out`]. What they have asked for a moment ago may be in the wrong hands as well.
    pub fn sign_out(&self, person: &str, at: Hash) -> Result<usize> {
        let out = self.people.sign_out(person, at)?;
        self.links.lock().retain(|_, invited| invited.person != person);
        self.code.lock().take_if(|(_, invited)| invited.person == person);
        Ok(out)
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

pub fn text(headers: &HeaderMap, name: impl hyper::header::AsHeaderName) -> &str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    text(headers, AUTHORIZATION).strip_prefix("Bearer ").map(str::trim)
}

/// The site's cookie. Cookies don't care about ports, so any program on this computer whose page is
/// opened gets to see it. So it is only the hash of the person's token, and good for looking and
/// nothing else, and `hub.db` has only a hash of it in turn. The token itself is in the storage of the site,
/// which no other port can read, and its script sends it along with whatever the person does.
const SIGNED_IN: &str = "knujia";
/// The same for a hub behind HTTPS. Browsers make sure that nobody else has set a cookie with such a name.
const SIGNED_IN_SAFELY: &str = "__Host-knujia";

impl Server {
    fn signed_in(&self) -> &'static str {
        if self.is_https() { SIGNED_IN_SAFELY } else { SIGNED_IN }
    }

    /// What the site's cookie says.
    fn looking(&self, headers: &HeaderMap) -> Option<Hash> {
        let mut cookies = headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|all| all.split(';'));
        cookies.find_map(|cookie| cookie.trim().strip_prefix(self.signed_in())?.strip_prefix('=')?.parse().ok())
    }

    /// Whose request this is, by its token.
    pub fn caller(&self, headers: &HeaderMap) -> Result<Arc<Identity>> {
        bearer(headers).and_then(|token| self.hub.people.who(token)).ok_or_else(stranger)
    }

    /// The person at the site: by their token, or, if they only look, by its cookie.
    pub fn visitor(&self, head: &Request<Body>) -> Option<Caller> {
        let headers = head.headers();
        let id = match self.looking(headers) {
            _ if bearer(headers).is_some() => self.caller(headers).ok(),
            Some(hash) if head.method().is_safe() => self.hub.people.by_hash(hash),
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
            None => self.access.follow(code),
            // Another website may not guess.
            Some(_) if ["cross-site", "same-site"].contains(&text(headers, "sec-fetch-site")) => None,
            Some(digits) => self.access.digits(digits).await,
        };
        let answer = Response::builder().header("cache-control", "no-store");
        let Some(token) = invited.and_then(|invited| self.access.let_in(&invited).ok()) else {
            // An old link leads to the site all the same.
            return answer.status(303).header(LOCATION, "/").body(Body::empty()).ok();
        };
        if let Some(old) = self.looking(headers) {
            _ = self.hub.people.forget(old);
        }
        // This page is the only one that ever has the token in it, and a code opens it once. The cookie
        // is good for a year. Links from elsewhere may open the site, but nothing else is sent it.
        answer
            .header(SET_COOKIE, format!("{}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000{}", self.signed_in(), Hash::of(token.as_bytes()), if self.is_https() { "; Secure" } else { "" }))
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
