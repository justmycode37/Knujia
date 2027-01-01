//! What is live. A page that somebody looks at gets every part of it that changed, as HTML, over one
//! stream (zstd-compressed with flush per event when accepted). The browser closes it when nobody looks.

use crate::pack;
use crate::page::{bell, part, version};
use crate::pages::{Place, page};
use crate::{StatusCode, ask, header};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use knujia_core::Result;
use knujia_core::time::Millis;
use knujia_hub::people::Place as Found;
use knujia_hub::{Caller, Hub, Memory, QUIET, Topic};
use maud::Html;
use serde::Deserialize;
use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, channel};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};

/// However much happens, a page changes at most this often.
const CALM: Duration = Duration::from_millis(1000);
/// Some things change only because time goes by: somebody falls asleep.
const ANYWAY: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
pub struct Asked {
    #[serde(default)]
    place: String,
    since: Millis,
    /// Part versions the browser already has ("talk:abc123,names:def456"), so unchanged parts aren't re-sent on connect.
    #[serde(default)]
    v: String,
}

fn topics_for(place: &Place) -> &'static [Topic] {
    match place {
        Place::Today | Place::Team => &[Topic::Events, Topic::Tasks, Topic::Landing],
        Place::Chat(_) | Place::Fold(..) => &[Topic::Chat, Topic::Landing],
        Place::About(_) | Place::Code(_) | Place::Pointed(..) => &[Topic::Landing],
        Place::Thing(..) => &[Topic::Landing, Topic::Tasks, Topic::Chat],
    }
}

pub async fn live(
    State(hub): State<Arc<Hub>>,
    Extension(who): Extension<Caller>,
    Extension(found): Extension<Found>,
    headers: HeaderMap,
    Query(asked): Query<Asked>,
) -> Response {
    let place = Place::read(&asked.place);
    let (this, at) = (hub.clone(), found.clone());
    // Nobody has the project in their hands while they only look, so it can be closed.
    let Ok(memory) = ask(move || Ok(this.reach(&at)?.memory.clone())).await else { return StatusCode::NOT_FOUND.into_response() };
    let topics = topics_for(&place);
    let (all, name) = (hub.clone(), who.name.clone());
    let draw = move || {
        let (this, at, who, place) = (hub.clone(), found.clone(), who.clone(), place.clone());
        move || page(&*this.reach(&at)?, &at, &who, &place, asked.since, this.origin().is_some()).map(|page| page.parts)
    };
    stream(&headers, &asked.v, topics, vec![memory], all, name, draw)
}

#[derive(Deserialize)]
pub struct Known {
    shown: Option<usize>,
    #[serde(default)]
    v: String,
}

/// Home, over all projects of somebody. One that begins meanwhile is there with the next page.
pub async fn overview(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, headers: HeaderMap, Query(Known { shown, v }): Query<Known>) -> Response {
    let (this, all, name) = (hub.clone(), hub.clone(), who.name.clone());
    let me = name.clone();
    let Ok(memories) = ask(move || Ok(this.people.projects_of(&name)?.iter().map(|found| this.memory(found)).collect::<Vec<_>>())).await else { return StatusCode::NOT_FOUND.into_response() };
    let draw = move || {
        let (this, who) = (hub.clone(), who.clone());
        move || {
            let mut page = crate::at_home(&this, &who, shown)?;
            // What somebody and Kiwi say to each other stands there, and only there.
            page.parts.retain(|(name, _)| *name != "hello");
            Ok(page.parts)
        }
    };
    stream(&headers, &v, &[Topic::Chat, Topic::Events, Topic::Tasks, Topic::Landing], memories, all, me, draw)
}

/// Draws the parts again whenever something has happened in one of these projects, and sends what is another one then.
fn stream<D>(headers: &HeaderMap, known: &str, topics: &'static [Topic], memories: Vec<Arc<Memory>>, hub: Arc<Hub>, who: String, draw: impl Fn() -> D + Send + 'static) -> Response
where
    D: FnOnce() -> Result<Vec<(&'static str, Html)>> + Send + 'static,
{
    let mut zstd = if pack::accepts_zstd(headers) { pack::ZstdStream::new().ok() } else { None };
    let use_zstd = zstd.is_some();
    // Cap parsed initial versions so a hostile query string can't bloat memory.
    let mut known: HashMap<String, String> = known
        .split(',')
        .take(16)
        .filter_map(|p| p.split_once(':'))
        .filter(|(k, v)| k.len() <= 32 && v.len() <= 32)
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    // The bell is on every page of whoever is signed in, and nobody else has one.
    let has_bell = known.contains_key("bell");
    let (tx, rx) = channel(1);
    tokio::spawn(async move {
        loop {
            let bells: Vec<u64> = memories.iter().map(|memory| memory.bell.now()).collect();
            let (draw, hub, who) = (draw(), hub.clone(), who.clone());
            let news = ask(move || {
                let mut parts = draw()?;
                if has_bell {
                    parts.push(("bell", bell(hub.has_words(&who)?)));
                }
                Ok(parts)
            })
            .await;
            // An event without news keeps the stream open.
            let news = news.and_then(|parts| {
                let is_new = |(name, html): &(&'static str, _)| {
                    let now = version(html);
                    known.insert((*name).into(), now.clone()).as_deref() != Some(now.as_str())
                };
                event(&parts.into_iter().filter(is_new).map(|(name, html)| (name, part(name, &html).into_string())).collect())
            });
            let Ok(news) = news else { return };
            let frame = match &mut zstd {
                Some(encoder) => match encoder.push(&news) {
                    Ok(bytes) => bytes,
                    Err(_) => return,
                },
                None => news,
            };
            if tx.send(frame).await.is_err() {
                return;
            }
            tokio::select! {
                () = tx.closed() => return,
                () = async {
                    sleep(CALM).await;
                    let anyway = if memories.iter().all(|memory| memory.is_quiet(QUIET)) { QUIET } else { ANYWAY };
                    first(&memories, topics, &bells, Instant::now() + anyway).await;
                } => {}
            }
        }
    });
    let mut response = ([(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store")], Body::from_stream(News(rx))).into_response();
    pack::add_vary(response.headers_mut());
    if use_zstd {
        response.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
    }
    response
}

/// Waits until something happens in any of them.
async fn first(memories: &[Arc<Memory>], topics: &'static [Topic], bells: &[u64], until: Instant) {
    let mut waiting = JoinSet::new();
    for (memory, bell) in memories.iter().cloned().zip(bells.iter().copied()) {
        waiting.spawn(async move { memory.bell.wait(topics, bell, until).await });
    }
    waiting.join_next().await;
}

/// JSON has no line breaks in it, so every event is a single line.
fn event(parts: &HashMap<&str, String>) -> Result<Bytes> {
    Ok(if parts.is_empty() { ":\n\n".into() } else { format!("data: {}\n\n", serde_json::to_string(parts)?).into() })
}

pub struct News(pub Receiver<Bytes>);

impl Stream for News {
    type Item = std::result::Result<Bytes, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|news| news.map(Ok))
    }
}
