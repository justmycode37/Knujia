//! Kiwi answers on Home: the field, the talk, and the key that it takes. See `hub/kiwi.rs`.

use crate::live::News;
use crate::marks::mark;
use crate::page::harmless;
use crate::people::me;
use crate::{StatusCode, document, done, header, steps};
use axum::Extension;
use axum::body::{Body, Bytes};
use axum::extract::{Form, State};
use axum::response::{IntoResponse, Response};
use knujia_core::{Error, err};
use knujia_hub::kiwi::{KEYS, Talk};
use knujia_hub::{Caller, Hub};
use maud::{Html, html};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::channel;
use tokio::time::sleep;

/// Words come faster than somebody reads, and each time the whole answer is drawn again.
const CALM: Duration = Duration::from_millis(80);

/// Where one asks. Whoever has no key gives one first, and hears what Google does with it.
pub fn field(hub: &Hub, who: &str) -> Option<Html> {
    let arrow = html! { svg viewBox="0 0 24 24" aria-hidden="true" { path d="M12 19V5M6 11l6-6 6 6" {} } };
    // What is said there looks as it does in a chat (see chat.rs).
    let says = |name: &str, face: Html, class: &str, words: Html| html! {
        template { li class="say fresh" { (face) div { p class="who" { b { (name) } } div class="line" { div class={ "words " (class) } { (words) } } } } }
    };
    // The same key for a part of the page: the greeting can change, and the talk stays.
    hub.kiwi.can_answer().then(|| html! { div class="kiwi-talk" data-key="kiwi" {
        @if hub.kiwi.has_key(who) {
            div class="answers" { ol class="talk" aria-live="polite" {} }
            (says(who, me(who, "", None), "written", html! {}))
            (says("Kiwi", mark(0, "", "", None), "document", html! { p class="lead" { "…" } }))
            form class="ask" method="post" action="/kiwi" {
                textarea name="text" rows="1" maxlength="4000" aria-label="Ask Kiwi anything" placeholder="Ask Kiwi anything" required {}
                button aria-label="Ask" { (arrow) }
            }
            form class="forget-key" method="post" action="/kiwi/key" hidden { input type="hidden" name="key" value=""; button { "Take my Google key away" } }
        } @else {
            form class="ask" method="post" action="/kiwi/key" {
                input type="password" name="key" maxlength="300" aria-label="A key for Gemini" placeholder="Paste a Gemini key, and Kiwi answers" autocomplete="off" required;
                button aria-label="Keep the key" { (arrow) }
            }
            p class="about-key" { a href=(KEYS) target="_blank" rel="noopener" { "Get a free key" } ". With a free one, Google may use what you type here to improve its products." }
        }
    } })
}

#[derive(Deserialize)]
pub struct Key {
    key: String,
}

pub async fn key(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Form(Key { key }): Form<Key>) -> Response {
    done(crate::ask(move || hub.kiwi.set_key(&who.name, &key)).await)
}

#[derive(Deserialize)]
pub struct Asked {
    /// `[["user", "…"], ["model", "…"], …]`
    talk: String,
}

/// Each line of the answer is JSON: `html` is all of it so far. The last one also has the `text`, as it goes back with the
/// next question, and if there should be more, the `trouble`.
pub async fn ask(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Form(Asked { talk }): Form<Asked>) -> Response {
    let Ok(talk) = serde_json::from_str::<Talk>(&talk) else { return done(Err(err!("bad_input", "That is no talk."))) };
    let is_far = hub.origin().is_some();
    let (say, mut heard) = channel::<Result<String, Error>>(64);
    tokio::task::spawn_blocking(move || {
        if let Err(e) = hub.kiwi.ask(&who.name, &talk, &mut |words| say.blocking_send(Ok(words)).is_ok()) {
            _ = say.blocking_send(Err(e));
        }
    });
    let mut text = match heard.recv().await {
        Some(Ok(words)) => words,
        Some(Err(e)) => return done(Err(e)),
        None => return done(Err(err!("internal", "Kiwi fell over.").status(500))),
    };
    let (draw, drawn) = channel(1);
    tokio::spawn(async move {
        let html = |text: &str| harmless(document::words("", steps::apart(text).0, &[])).into_string();
        let mut trouble = None;
        while draw.send(line(&json!({ "html": html(&text) }))).await.is_ok() {
            sleep(CALM).await;
            let mut next = heard.recv().await;
            if next.is_none() {
                let card = steps::apart(&text).1.and_then(|step| steps::card(step, is_far)).map(Html::into_string);
                let end = json!({ "html": html(&text), "card": card, "text": text, "trouble": trouble });
                _ = draw.send(line(&end)).await;
                return;
            }
            // And whatever else has come meanwhile.
            while let Some(more) = next {
                match more {
                    Ok(words) => text += &words,
                    Err(e) => trouble = Some(e.to_json()),
                }
                next = heard.try_recv().ok();
            }
        }
    });
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/x-ndjson"), (header::CACHE_CONTROL, "no-store")], Body::from_stream(News(drawn))).into_response()
}

fn line(what: &Value) -> Bytes {
    format!("{what}\n").into()
}
