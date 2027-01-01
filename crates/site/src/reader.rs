//! Every address has two readers. A browser asks for HTML first and gets a page. Whoever doesn't,
//! curl or the web tool of an agent, gets the same thing as a short text.

use axum::http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, USER_AGENT, VARY, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use knujia_core::Error;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reader {
    Person,
    /// With the kind of text it asks for.
    Agent(&'static str),
}

const KINDS: [(&str, Reader); 4] = [
    ("text/html", Reader::Person),
    ("application/xhtml+xml", Reader::Person),
    ("text/markdown", Reader::Agent("text/markdown; charset=utf-8")),
    ("text/plain", Reader::Agent("text/plain; charset=utf-8")),
];

/// They draw a link that somebody sends, for people. They look for that in a page, and most of them don't ask for one.
const PREVIEWS: [&str; 7] = ["Slackbot", "Twitterbot", "facebookexternalhit", "Discordbot", "LinkedInBot", "TelegramBot", "WhatsApp"];

/// Of those they like best, the one that they name first.
pub fn reader(headers: &HeaderMap) -> Reader {
    if headers.get(USER_AGENT).and_then(|value| value.to_str().ok()).is_some_and(|name| PREVIEWS.iter().any(|known| name.contains(known))) {
        return Reader::Person;
    }
    let mut best = (0.0, Reader::Agent("text/plain; charset=utf-8"));
    for wish in headers.get_all(ACCEPT).iter().filter_map(|value| value.to_str().ok()).flat_map(|all| all.split(',')) {
        let mut parts = wish.split(';').map(str::trim);
        let kind = parts.next().unwrap_or_default();
        let much = parts.find_map(|part| part.strip_prefix("q=")?.parse::<f32>().ok()).unwrap_or(1.0);
        if let Some((_, reader)) = KINDS.iter().find(|(known, _)| kind.eq_ignore_ascii_case(known)).filter(|_| much > best.0) {
            best = (much, *reader);
        }
    }
    best.1
}

pub fn text(status: StatusCode, kind: &'static str, text: String) -> Response {
    let own = [(CONTENT_TYPE, kind), (CACHE_CONTROL, "no-store"), (VARY, "accept"), (X_CONTENT_TYPE_OPTIONS, "nosniff")];
    (status, own, text + "\n").into_response()
}

/// Whether something isn't there or only not for them is the same answer.
pub fn nothing(kind: &'static str) -> Response {
    text(StatusCode::NOT_FOUND, kind, "There is nothing at this address, or it isn't for you.".into())
}

pub fn stranger(kind: &'static str) -> Response {
    text(StatusCode::UNAUTHORIZED, kind, "Nobody is signed in here, and nothing at this address is for everybody. If you have a folder of this project: knujia show, with what stands behind the project's name in the address.".into())
}

pub fn failed(kind: &'static str, e: &Error) -> Response {
    text(StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), kind, e.message.clone())
}
