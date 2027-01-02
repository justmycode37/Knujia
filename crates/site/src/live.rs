//! What is live. A page that somebody looks at gets every part of it that changed, as HTML, over one
//! stream (zstd-compressed with flush per event when accepted). The browser closes it when nobody looks.

use crate::chat;
use crate::pack;
use crate::page::{bell, home, part, version};
use crate::pages::{Place, RecentDetail, local_day, page_live, recent_render, team_signature, today_empty_news, today_time_key, today_trouble, today_work};
use crate::{StatusCode, ask, header};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use knujia_core::Result;
use knujia_core::ids::Ref;
use knujia_core::time::Millis;
use knujia_hub::bell::Bell;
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

/// Result of drawing one tick of a live stream.
struct Drawn {
    parts: Vec<(&'static str, Html)>,
    /// Bell counts captured before reading each project, paired 1:1 with `memories`.
    bells: Vec<u64>,
    /// Updated memories if the watched project list changed.
    memories: Option<Vec<Arc<Memory>>>,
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
    let watched = memory.clone();
    let since = asked.since;
    let draw = move |hub: &Hub, (): &mut (), first_tick: bool, _rang: bool, known: &HashMap<String, String>| {
        let bell_now = watched.bell.now();
        let for_others = hub.origin().is_some();
        if first_tick && let Some(parts) = connect_fast_path(hub, &watched, &found, &who, &place, since, for_others, bell_now, known)? {
            return Ok(Drawn { parts, bells: vec![bell_now], memories: None });
        }
        let project = hub.reach(&found)?;
        let parts = page_live(&project, &found, &who, &place, since, for_others)?.parts;
        Ok(Drawn { parts, bells: vec![bell_now], memories: None })
    };
    stream(&headers, &asked.v, topics, vec![memory], all, name, (), draw)
}

/// If the browser just loaded this page and sent matching `v=` hashes at the exact same bell,
/// skip re-running expensive queries on initial SSE connect while still checking live presence/trouble.
fn connect_fast_path(
    hub: &Hub,
    memory: &Arc<Memory>,
    found: &Found,
    who: &Caller,
    place: &Place,
    since: Millis,
    for_others: bool,
    bell_now: u64,
    known: &HashMap<String, String>,
) -> Result<Option<Vec<(&'static str, Html)>>> {
    let Some(snap) = recent_render(memory, &who.name, found, place, since, for_others) else { return Ok(None) };
    if snap.bell != bell_now || !snap.versions.iter().all(|(name, v)| known.get(*name) == Some(v)) {
        return Ok(None);
    }
    match snap.detail {
        RecentDetail::Plain if snap.day == local_day() => Ok(Some(vec![])),
        RecentDetail::Change { id, .. } if snap.day == local_day() => {
            let project = hub.reach(found)?;
            let (said, _) = chat::about(&project, &home(found), &who.name, &Ref::Change(id))?;
            Ok(Some(said))
        }
        RecentDetail::Today { done_empty, waiting_empty, team_sig } if snap.today_time == today_time_key(since) => {
            let project = hub.reach(found)?;
            let base = home(found);
            let team = project.team()?;
            let trouble = today_trouble(&project, &base);
            if team_signature(&team) == team_sig {
                return Ok(Some(vec![("trouble", trouble)]));
            }
            if waiting_empty {
                let mut parts = vec![("trouble", trouble), ("work", today_work(&team, &[]))];
                if done_empty {
                    parts.push(("news", today_empty_news(found, for_others, &team)));
                }
                return Ok(Some(parts));
            }
            Ok(None)
        }
        _ => Ok(None),
    }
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
    let watched = memories.clone();
    let draw = move |hub: &Hub, (): &mut (), _first_tick: bool, _rang: bool, _known: &HashMap<String, String>| {
        let bells: Vec<u64> = watched.iter().map(|m| m.bell.now()).collect();
        let mut page = crate::at_home(hub, &who, shown)?;
        // What somebody and Kiwi say to each other stands there, and only there.
        page.parts.retain(|(name, _)| *name != "hello");
        Ok(Drawn { parts: page.parts, bells, memories: None })
    };
    stream(&headers, &v, &[Topic::Chat, Topic::Events, Topic::Tasks, Topic::Landing], memories, all, me, (), draw)
}

/// Draws the parts again whenever something has happened in one of these projects, and sends what is another one then.
fn stream<S>(
    headers: &HeaderMap,
    known: &str,
    topics: &'static [Topic],
    mut memories: Vec<Arc<Memory>>,
    hub: Arc<Hub>,
    who: String,
    mut state: S,
    draw: impl Fn(&Hub, &mut S, bool, bool, &HashMap<String, String>) -> Result<Drawn> + Send + Sync + 'static,
) -> Response
where
    S: Send + 'static,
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
    let draw = Arc::new(draw);
    let (tx, rx) = channel(1);
    tokio::spawn(async move {
        let mut first_tick = true;
        let mut rang = true;
        loop {
            let (draw_fn, hub_c, who_c) = (draw.clone(), hub.clone(), who.clone());
            let news = ask(move || {
                let mut drawn = draw_fn(&hub_c, &mut state, first_tick, rang, &known)?;
                if has_bell {
                    drawn.parts.push(("bell", bell(hub_c.has_words(&who_c)?)));
                }
                let is_new = |(name, html): &(&'static str, Html)| {
                    let now = version(html);
                    known.insert((*name).into(), now.clone()).as_deref() != Some(now.as_str())
                };
                let changed: HashMap<&str, String> = drawn.parts.into_iter().filter(is_new).map(|(name, html)| (name, part(name, &html).into_string())).collect();
                Ok((state, known, drawn.bells, drawn.memories, event(&changed)?))
            })
            .await;
            let Ok((next_state, next_known, bells, next_memories, news)) = news else { return };
            state = next_state;
            known = next_known;
            if let Some(next_memories) = next_memories {
                memories = next_memories;
            }
            first_tick = false;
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
            let woken = tokio::select! {
                () = tx.closed() => return,
                woken = async {
                    sleep(CALM).await;
                    let anyway = if memories.iter().all(|memory| memory.is_quiet(QUIET)) { QUIET } else { ANYWAY };
                    first(&memories, topics, &bells, Instant::now() + anyway).await
                } => woken,
            };
            rang = woken;
        }
    });
    let mut response = ([(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store")], Body::from_stream(News(rx))).into_response();
    pack::add_vary(response.headers_mut());
    if use_zstd {
        response.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
    }
    response
}

/// Waits until something happens in any of them, with zero spawned tasks.
async fn first(memories: &[Arc<Memory>], topics: &'static [Topic], bells: &[u64], until: Instant) -> bool {
    match (memories, bells) {
        ([memory], [bell]) => Bell::wait_any(&[(&memory.bell, *bell)], topics, until).await,
        _ => {
            let wait: Vec<(&Bell, u64)> = memories.iter().map(|memory| &memory.bell).zip(bells.iter().copied()).collect();
            Bell::wait_any(&wait, topics, until).await
        }
    }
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
