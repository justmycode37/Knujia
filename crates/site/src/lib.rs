//! The website: what people see of their projects.
//!
//! ```text
//! lib      addresses, and what is live
//! pages    projects, today, team, one change      proof    what shows that it is better
//! about    a project in its own words              document   Markdown, safely
//! days     a year, a row of days, what landed     page       the frame, and what pages share
//! marks    the characters of agents               people     those of people
//! ```

mod about;
mod change;
mod assets;
mod chat;
pub mod days;
pub mod document;
mod live;
mod marks;
mod page;
mod pages;
pub mod people;
pub mod proof;

use axum::body::Bytes;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use knujia_core::commands::Call;
use knujia_core::ids::ChangeId;
use knujia_core::objects::Source;
use knujia_core::{Result, err};
use knujia_hub::server::{Person, log};
use knujia_hub::view::{self, Proof};
use knujia_hub::{Caller, Hub};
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
        .route("/in", get(async || answer(StatusCode::OK, &pages::sign_in(), &OUTSIDE)))
        .route("/p/{project}/back", post(back))
        .route("/p/{project}/say", post(say))
        .route("/p/{project}/live", get(live::live))
        .route("/p/{project}/proof/{change}/{which}", get(proof))
        .route("/p/{project}/about/{*path}", get(picture))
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
const RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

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
        return answer(StatusCode::UNAUTHORIZED, &pages::sign_in(), &OUTSIDE);
    };
    request.extensions_mut().insert(who);
    next.run(request).await
}

/// The hub uses the disk, so it is asked from a thread that may wait.
async fn ask<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(err!("internal", "A page broke: {e}").status(500)))
}

fn or_missing(result: Result<Response>) -> Response {
    result.unwrap_or_else(|e| {
        if e.status == 404 {
            return missing();
        }
        // The person can't do anything with the reason, but whoever repairs it can.
        log(&format!("a page didn't work: {}", e.message));
        answer(StatusCode::INTERNAL_SERVER_ERROR, &door("stuck", "That didn’t work.", "Try it again in a moment."), &OUTSIDE)
    })
}

async fn index(State(hub): State<Arc<Hub>>) -> Response {
    or_missing(
        ask(move || {
            let names = hub.projects()?;
            // One that is damaged doesn't bother the others, but it needs somebody.
            let glance = |name: &str| hub.project(name)?.glance();
            let mut all: Vec<_> = names.into_iter().map(|name| (glance(&name).ok(), name)).collect();
            all.sort_by_key(|(glance, _)| glance.as_ref().map(|g| std::cmp::Reverse(g.seen)));
            let page = if all.is_empty() { door("waiting", "There is no project yet.", "Type knujia init in a folder, and it is one.") } else { projects(&all) };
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
            let page = || {
                let project = hub.project(&name)?;
                let since = project.look(&who.name)?;
                Ok((pages::page(&project, &place, &who.name, since)?, since))
            };
            let (page, since) = match page() {
                Ok(page) => page,
                Err(e) if hub.is_damage(&name, &e) => return Ok(answer(StatusCode::INTERNAL_SERVER_ERROR, &pages::damaged(&name, hub.copied(&name)), &OUTSIDE)),
                Err(e) => return Err(e),
            };
            let at = At { project: &name, place: (page.class != "room").then_some(place.word()), live: Some(format!("/p/{name}/live?place={rest}&since={since}")) };
            Ok(answer(StatusCode::OK, &page, &at))
        })
        .await,
    )
}

/// A picture in a document, or a document that another one leads to.
async fn picture(hub: State<Arc<Hub>>, who: Extension<Caller>, Path((name, path)): Path<(String, String)>) -> Response {
    if view::about::picture(&path).is_none() {
        return show(hub, who, Path(vec![(String::new(), name), (String::new(), format!("about/{path}"))])).await;
    }
    ask(move || hub.project(&name)?.picture(&path)).await.map_or_else(|_| StatusCode::NOT_FOUND.into_response(), |(kind, data)| about::serve(kind, &data))
}

/// What agents made to show it.
async fn proof(State(hub): State<Arc<Hub>>, Path((name, change, which)): Path<(String, i64, String)>) -> Response {
    let found = ask(move || {
        let project = hub.project(&name)?;
        let media = match (project.whole(ChangeId(change))?.change.proof, which.as_str()) {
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

/// The last good copy, in place of data that are damaged. Whoever sends something that nobody reads would see a
/// broken connection.
async fn back(State(hub): State<Arc<Hub>>, Path(name): Path<String>, _: Bytes) -> Response {
    done(ask(move || hub.go_back(&name)).await)
}

#[derive(Deserialize)]
struct Words {
    text: String,
    /// A message that this answers, or nothing.
    #[serde(default)]
    to: String,
}

async fn say(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(words): Form<Words>) -> Response {
    done(ask(move || hub.project(&name)?.on_the_site(&who, &Call::read("say", json!({ "text": words.text, "to": words.to }))?).map(drop)).await)
}

/// Only the script does something, because only it can say who the person is. What changed comes over
/// the stream.
fn done(result: Result<()>) -> Response {
    result.map_or_else(|e| (StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), e.message.clone()).into_response(), |()| StatusCode::NO_CONTENT.into_response())
}
