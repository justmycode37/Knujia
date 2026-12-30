//! The website: what people see of a project, without a single line of code in it.
//!
//! ```text
//! lib      addresses, and what is live
//! pages    today, goals, one goal, one outcome     team, stairs, proof    their pictures
//! page     the frame, and what pages share         marks                  the characters
//! ```

mod assets;
mod live;
mod marks;
mod page;
mod pages;
mod proof;
mod stairs;
mod team;

use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use knujia_core::commands::{Call, Say};
use knujia_core::ids::{ChangeId, MessageId};
use knujia_core::objects::Source;
use knujia_core::time::now;
use knujia_core::wire::Blobs;
use knujia_core::{Result, err};
use knujia_hub::server::Person;
use knujia_hub::view::{Proof, clock};
use knujia_hub::{Caller, Hub, Project};
use page::{At, Page, frame};
use pages::{Place, door, projects};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

/// Everything outside of /api. The server puts a `Person` into each request, and nobody if the
/// request comes from another website.
pub fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/p/{project}/say", post(say))
        .route("/p/{project}/wish", post(wish))
        .route("/p/{project}/live", get(live::live))
        .route("/p/{project}/proof/{change}/{which}", get(proof))
        .route("/p/{project}", get(show))
        .route("/p/{project}/{*place}", get(show))
        .fallback(async || missing())
        .route_layer(middleware::from_fn(only_people))
        // These are the same for everybody, and the door needs them too.
        .route("/assets/{version}/{name}", get(async |Path((_, name)): Path<(String, String)>| assets::serve(&name)))
        .route("/favicon.svg", get(assets::icon))
        .route("/icon.png", get(assets::touch_icon))
        .with_state(hub)
}

/// Nothing from elsewhere, and nobody else may put this site into theirs.
const RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self' http://localhost:*; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

fn answer(status: StatusCode, page: &Page, at: &At) -> Response {
    let own = [(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(RULES)), (header::CACHE_CONTROL, HeaderValue::from_static("no-store")), (header::REFERRER_POLICY, HeaderValue::from_static("same-origin"))];
    (status, own, frame(page, at)).into_response()
}

const OUTSIDE: At = At { project: "", place: None, live: None };

fn missing() -> Response {
    answer(StatusCode::NOT_FOUND, &door("reading", "There is nothing here.", "It may have been taken back."), &OUTSIDE)
}

async fn only_people(Extension(Person(who)): Extension<Person>, mut request: axum::extract::Request, next: middleware::Next) -> Response {
    let Some(who) = who.filter(|who| who.person) else {
        return answer(StatusCode::UNAUTHORIZED, &door("waiting", "Who is there?", "Ask any of your agents to open Knujia, and you are in."), &OUTSIDE);
    };
    request.extensions_mut().insert(who);
    next.run(request).await
}

/// The hub uses the disk, so it is asked from a thread that may wait.
async fn ask<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(err!("internal", "A page broke: {e}").status(500)))
}

fn or_missing(result: Result<Response>) -> Response {
    result.unwrap_or_else(|e| if e.status == 404 { missing() } else { answer(StatusCode::INTERNAL_SERVER_ERROR, &door("stuck", "That didn’t work.", "Try it again in a moment."), &OUTSIDE) })
}

async fn index(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>) -> Response {
    or_missing(
        ask(move || {
            let names = hub.projects()?;
            if let [only] = &names[..] {
                return Ok(Redirect::to(&format!("/p/{only}")).into_response());
            }
            // One that is damaged doesn't bother the others.
            let mut all: Vec<_> = names.into_iter().filter_map(|name| Some((name.clone(), hub.project(&name).ok()?.glance(&who.name).ok()?))).collect();
            all.sort_by_key(|(_, glance)| std::cmp::Reverse(glance.seen));
            let page = if all.is_empty() { door("waiting", "There is no project yet.", "Tell an agent what you want to have, and it begins one.") } else { projects(&all, clock(now()).0) };
            Ok(answer(StatusCode::OK, &page, &OUTSIDE))
        })
        .await,
    )
}

async fn show(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(path): Path<Vec<(String, String)>>) -> Response {
    let mut path = path.into_iter().map(|(_, value)| value);
    let (name, rest) = (path.next().unwrap_or_default(), path.next().unwrap_or_default());
    let Some(place) = Place::read(&rest) else { return missing() };
    or_missing(
        ask(move || {
            let project = hub.project(&name)?;
            let since = project.look(&who.name)?;
            let page = pages::page(&project, place, since)?;
            let at = At { project: &name, place: (page.class != "room").then_some(place.word()), live: Some(format!("/p/{name}/live?place={rest}&since={since}")) };
            Ok(answer(StatusCode::OK, &page, &at))
        })
        .await,
    )
}

/// What agents made to show it.
async fn proof(State(hub): State<Arc<Hub>>, Path((name, change, which)): Path<(String, i64, String)>) -> Response {
    let found = ask(move || {
        let project = hub.project(&name)?;
        let media = match (project.outcome(ChangeId(change))?.proof, which.as_str()) {
            (Some(Proof::Scene(hash)), "now") => Some((hash, "text/html")),
            (Some(Proof::Picture(m) | Proof::Clip(m) | Proof::Pair(_, m)), "now") | (Some(Proof::Pair(m, _)), "before") => Some((m.hash, m.kind)),
            _ => None,
        };
        let (hash, kind) = media.ok_or_else(|| err!("not_found", "There is no such proof.").status(404))?;
        Ok((kind, project.read(|view| view.blob(hash))?))
    });
    match found.await {
        Ok((kind, data)) => proof::serve(kind, &data),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What the person writes, wherever they are.
#[derive(Deserialize)]
struct Words {
    text: String,
    #[serde(default)]
    to: String,
    /// The question that this answers.
    reply: Option<i64>,
    /// The title of the outcome that it is about.
    #[serde(default)]
    about: String,
}

async fn say(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, headers: HeaderMap, Form(words): Form<Words>) -> Response {
    let text = if words.about.is_empty() { words.text.trim().into() } else { knujia_hub::view::about(&words.about, words.text.trim()) };
    let call = Call::Say(Say { to: Some(words.to).filter(|to| !to.is_empty()), text, reply_to: words.reply.map(MessageId), options: vec![], wait_s: None });
    done(ask(move || command(&*hub.project(&name)?, &who, &call)).await, &headers)
}

/// The first wish. It is a goal at once, in their words.
async fn wish(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(words): Form<Words>) -> Response {
    let (text, to) = (words.text.trim(), name.clone());
    let (title, spec) = text.split_once('\n').unwrap_or((text, ""));
    let task = json!({ "title": title, "spec": spec.trim() });
    let went = ask(move || command(&*hub.project(&name)?, &who, &Call::read("task", task)?)).await;
    or_missing(went.map(|()| Redirect::to(&format!("/p/{to}/goals")).into_response()))
}

fn command(project: &Project, who: &Caller, call: &Call) -> Result<()> {
    project.call(who, "", call, None, &Blobs::default()).map(drop)
}

/// Back to where they were. A script gets a status instead, and what changed comes over the stream.
fn done(result: Result<()>, headers: &HeaderMap) -> Response {
    let text = |name| headers.get(name).and_then(|value: &HeaderValue| value.to_str().ok()).unwrap_or_default();
    if headers.contains_key("x-quick") {
        return result.map_or_else(|e| StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), |()| StatusCode::NO_CONTENT).into_response();
    }
    let from = text(header::REFERER).parse::<Uri>().ok().map_or_else(|| "/".into(), |uri| uri.path().to_string());
    or_missing(result.map(|()| Redirect::to(if from.starts_with("//") { "/" } else { &from }).into_response()))
}
