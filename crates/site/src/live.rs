//! What is live. A page that somebody looks at gets every part of it that changed, as HTML, over one
//! stream. The browser closes it when nobody looks.

use crate::page::{part, version};
use crate::pages::{Place, page};
use crate::{StatusCode, ask, header};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use knujia_core::Result;
use knujia_core::time::Millis;
use knujia_hub::people::Place as Found;
use knujia_hub::{Caller, Hub, Topic};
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
}

pub async fn live(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Query(asked): Query<Asked>) -> Response {
    let Some(place) = Place::read(&asked.place) else { return StatusCode::NOT_FOUND.into_response() };
    let this = found.clone();
    let Ok(project) = ask(move || hub.enter(&this)).await else { return StatusCode::NOT_FOUND.into_response() };
    let topics = [Topic::Events, Topic::Tasks, Topic::Landing, Topic::Chat];
    let (tx, rx) = channel(1);
    tokio::spawn(async move {
        let mut known: HashMap<&str, String> = HashMap::new();
        loop {
            let bell = project.bell.now();
            let (this, at, place, me) = (project.clone(), found.clone(), place.clone(), who.name.clone());
            let found = ask(move || page(&this, &at, &place, &me, asked.since).map(|page| page.parts)).await;
            // An event without news keeps the stream open.
            let news = found.and_then(|parts| {
                let is_new = |(name, html): &(&'static str, _)| {
                    let now = version(html);
                    known.insert(name, now.clone()) != Some(now)
                };
                event(&parts.into_iter().filter(is_new).map(|(name, html)| (name, part(name, &html).into_string())).collect())
            });
            let Ok(news) = news else { return };
            if tx.send(news).await.is_err() {
                return;
            }
            tokio::select! {
                () = tx.closed() => return,
                () = async {
                    sleep(CALM).await;
                    project.bell.wait(&topics, bell, Instant::now() + ANYWAY).await;
                } => {}
            }
        }
    });
    ([(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store")], Body::from_stream(News(rx))).into_response()
}

/// JSON has no line breaks in it, so every event is a single line.
fn event(parts: &HashMap<&str, String>) -> Result<Bytes> {
    Ok(if parts.is_empty() { ":\n\n".into() } else { format!("data: {}\n\n", serde_json::to_string(parts)?).into() })
}

struct News(Receiver<Bytes>);

impl Stream for News {
    type Item = std::result::Result<Bytes, Infallible>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|news| news.map(Ok))
    }
}
