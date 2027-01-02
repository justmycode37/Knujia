//! A page that somebody looks at gets its news over one long answer. Through what stands in front of a hub for others
//! that would cost for as long as they look. So their browser is sent straight to the hub for it, with a ticket.

use super::Server;
use super::access::text;
use crate::people::random;
use axum::body::Body;
use axum::response::Response;
use hyper::header::{ACCEPT, ACCESS_CONTROL_ALLOW_ORIGIN, AUTHORIZATION, COOKIE, HeaderValue, LOCATION};
use hyper::{Method, Request, Uri};
use std::time::{Duration, Instant};

/// Where the hub can be reached directly. Only what stands in front of it says this, and only about somebody it knows.
const AT: &str = "knujia-at";
/// A browser follows at once.
const GOOD: Duration = Duration::from_secs(30);
/// More than this at a time are no browsers.
const MOST: usize = 1000;

/// It opens one page's news, once, as the cookie does that it stands for.
pub struct Ticket {
    number: String,
    uri: Uri,
    cookie: HeaderValue,
    since: Instant,
}

impl Server {
    /// Sends a browser that wants to hear news straight here.
    pub(super) fn sends_on(&self, request: &Request<Body>) -> Option<Response> {
        let at = text(request.headers(), AT);
        // A ticket is in an address, where others may read it, so it opens nothing but news.
        let is_news = request.uri().path().ends_with("/live") && text(request.headers(), ACCEPT) == "text/event-stream";
        if at.is_empty() || !is_news {
            return None;
        }
        self.visitor(request)?;
        let (number, uri) = (random().ok()?, request.uri().clone());
        let to = format!("{at}{uri}{}ticket={number}", if uri.query().is_some() { '&' } else { '?' });
        let mut tickets = self.tickets.lock();
        tickets.retain(|ticket| ticket.since.elapsed() < GOOD);
        if tickets.len() >= MOST {
            return None;
        }
        tickets.push(Ticket { number, uri, cookie: request.headers().get(COOKIE)?.clone(), since: Instant::now() });
        Response::builder().status(307).header(LOCATION, to).header("cache-control", "no-store").body(Body::empty()).ok()
    }

    /// Whether this one has a ticket. Then it is the request that the ticket was given for.
    pub(super) fn takes_ticket<B>(&self, request: &mut Request<B>) -> bool {
        let Some((_, number)) = request.uri().query().and_then(|query| query.rsplit_once("ticket=")).filter(|_| request.method() == Method::GET) else { return false };
        let mut tickets = self.tickets.lock();
        let Some(i) = tickets.iter().position(|ticket| ticket.number == number && ticket.since.elapsed() < GOOD) else { return false };
        let Ticket { uri, cookie, .. } = tickets.swap_remove(i);
        *request.uri_mut() = uri;
        let headers = request.headers_mut();
        headers.remove(AUTHORIZATION);
        headers.remove(AT);
        headers.insert(COOKIE, cookie);
        true
    }

    /// The browser comes from the page at our own address, and only that may hear the answer.
    pub(super) fn lets_hear(&self, answer: &mut Response) {
        if let Some(origin) = self.hub.origin().and_then(|origin| origin.parse().ok()) {
            answer.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        }
    }
}
