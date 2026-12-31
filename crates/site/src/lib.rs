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
mod explore;
mod heart;
mod person;
mod assets;
mod chat;
pub mod days;
pub mod document;
mod live;
mod made;
mod marks;
mod page;
mod pages;
pub mod people;
pub mod proof;

use axum::body::Bytes;
use axum::extract::{Form, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use knujia_core::commands::Call;
use knujia_core::ids::ChangeId;
use knujia_core::objects::Source;
use knujia_core::time::{day, now, zone};
use knujia_core::{Result, err};
use knujia_hub::people::Place as Found;
use knujia_hub::server::{Person, log};
use knujia_hub::view::{self, Proof};
use knujia_hub::{Caller, Hub, doors};
use page::{At, Page, frame, home};
use pages::{Place, door, projects};
use serde::Deserialize;
use std::collections::HashMap;
use serde_json::json;
use std::sync::Arc;

/// Everything outside of /api. The server puts a `Person` into each request, and nobody if the
/// request comes from another website. Who gets how far is for `doors.rs` in the hub: an address needs a
/// line there too.
pub fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/in", get(async || answer(StatusCode::OK, &pages::sign_in(), &OUTSIDE)))
        .route("/explore", get(explored))
        .route("/{owner}", get(profile))
        .route("/{owner}/{project}/heart", post(heart))
        // The server has answered these already, but for a HEAD.
        .route("/in/{code}", get(async || missing()))
        .route("/{owner}/{project}/back", post(back))
        .route("/{owner}/{project}/away", post(away))
        .route("/{owner}/{project}/say", post(say))
        .route("/{owner}/{project}/undo", post(undo))
        .route("/{owner}/{project}/live", get(live::live))
        .route("/{owner}/{project}/proof/{change}/{which}", get(proof))
        .route("/{owner}/{project}/about/{*path}", get(picture))
        .route("/{owner}/{project}", get(show))
        .route("/{owner}/{project}/{*place}", get(show))
        .route("/assets/{version}/{name}", get(async |Path((_, name)): Path<(String, String)>| assets::serve(&name)))
        .route("/favicon.svg", get(assets::icon))
        .route("/icon.png", get(assets::touch_icon))
        .fallback(async || missing())
        .layer(middleware::from_fn_with_state(hub.clone(), enter))
        .with_state(hub)
}

/// Nothing from elsewhere, and nobody else may put this site into theirs.
const RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

fn answer(status: StatusCode, page: &Page, at: &At) -> Response {
    let own = [(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(RULES)), (header::CACHE_CONTROL, HeaderValue::from_static("no-store")), (header::REFERRER_POLICY, HeaderValue::from_static("same-origin"))];
    (status, own, frame(page, at)).into_response()
}

const OUTSIDE: At = At { who: None, project: None, place: None, live: None };

fn missing() -> Response {
    answer(StatusCode::NOT_FOUND, &door("reading", "There is nothing here.", "It may have been taken back."), &OUTSIDE)
}

/// Whatever is behind it gets the person and the project from here, and no other way.
async fn enter(State(hub): State<Arc<Hub>>, Extension(Person(who)): Extension<Person>, mut request: Request, next: middleware::Next) -> Response {
    let who = who.filter(|who| who.person);
    let found = match doors::enter(&hub.people, request.method().as_str(), request.uri().path(), who.as_ref(), None) {
        Ok(found) => found,
        Err(e) if e.status == 401 => return answer(StatusCode::UNAUTHORIZED, &pages::sign_in(), &OUTSIDE),
        Err(_) => return missing(),
    };
    found.map(|found| request.extensions_mut().insert(found));
    who.map(|who| request.extensions_mut().insert(who));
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

async fn index(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>) -> Response {
    or_missing(
        ask(move || {
            // One that is damaged doesn't bother the others, but it needs somebody.
            let glance = |found: &Found| hub.enter(found)?.glance();
            let mut all: Vec<_> = hub.people.projects_of(&who.name)?.into_iter().map(|found| (glance(&found).ok(), found)).collect();
            all.sort_by_key(|(glance, _)| glance.as_ref().map(|g| std::cmp::Reverse(g.seen)));
            let page = if all.is_empty() { door("waiting", "There is no project yet.", "Type knujia init in a folder, and it is one.") } else { projects(&all, &who.name) };
            Ok(answer(StatusCode::OK, &page, &At { who: Some(&who.name), place: Some(""), ..OUTSIDE }))
        })
        .await,
    )
}

async fn explored(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>) -> Response {
    or_missing(
        ask(move || {
            let who = who.as_ref().map(|who| &*who.name);
            Ok(answer(StatusCode::OK, &explore::explore(&hub.people.explore(who)?, who.is_some()), &At { who, place: Some("explore"), ..OUTSIDE }))
        })
        .await,
    )
}

/// `day` and `year` can be whatever somebody writes there. What is no day or year is as if it wasn't there.
async fn profile(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>, Path(name): Path<String>, Query(chosen): Query<HashMap<String, String>>) -> Response {
    or_missing(
        ask(move || {
            let who = who.as_ref().map(|who| &*who.name);
            let (now, zone) = (now(), zone(now()));
            let profile = match hub.profile(&name, who) {
                Err(e) if e.status == 404 && who.is_none() => return Ok(answer(StatusCode::UNAUTHORIZED, &pages::sign_in(), &OUTSIDE)),
                profile => profile?,
            };
            let had: Vec<_> = profile.days.iter().map(|(day, sum)| (*day, sum.changes)).collect();
            let today = days::latest(&had, day(now, zone));
            let number = |what: &str| chosen.get(what).and_then(|said| said.parse::<i64>().ok());
            let shown = days::shown(&had, number("year"), today);
            let chosen = number("day").filter(|day| *day <= today && shown.days.contains(day)).map(|day| hub.day(&name, day, who).map(|all| (day, all))).transpose()?;
            let page = person::person(&profile, &shown, chosen.as_ref().map(|(day, all)| (*day, all)), who == Some(&*name), today, zone);
            Ok(answer(StatusCode::OK, &page, &At { who, place: Some("profile"), ..OUTSIDE }))
        })
        .await,
    )
}

#[derive(Deserialize)]
struct Heart {
    likes: bool,
}

async fn heart(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>, Extension(found): Extension<Found>, Form(heart): Form<Heart>) -> Response {
    let Some(Extension(who)) = who else { return StatusCode::UNAUTHORIZED.into_response() };
    done(ask(move || hub.people.like(&found, &who.name, heart.likes)).await)
}

async fn show(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Path(path): Path<HashMap<String, String>>) -> Response {
    let rest = path.get("place").cloned().unwrap_or_default();
    let Some(place) = Place::read(&rest) else { return missing() };
    or_missing(
        ask(move || {
            let page = || {
                let project = hub.enter(&found)?;
                let since = project.look(&who.name)?;
                Ok((pages::page(&project, &found, &place, &who.name, since)?, since))
            };
            let (page, since) = match page() {
                Ok(page) => page,
                Err(e) if hub.is_damage(&found, &e) => return Ok(answer(StatusCode::INTERNAL_SERVER_ERROR, &pages::damaged(&found, hub.copied(&found)), &OUTSIDE)),
                Err(e) => return Err(e),
            };
            let at = At { who: Some(&who.name), project: Some(&found), place: (page.class != "room").then_some(place.word()), live: Some(format!("{}/live?place={rest}&since={since}", home(&found))) };
            Ok(answer(StatusCode::OK, &page, &at))
        })
        .await,
    )
}

/// A picture in a document, or a document that another one leads to.
async fn picture(hub: State<Arc<Hub>>, who: Extension<Caller>, found: Extension<Found>, Path((_, _, path)): Path<(String, String, String)>) -> Response {
    if view::about::picture(&path).is_none() {
        return show(hub, who, found, Path([("place".to_string(), format!("about/{path}"))].into())).await;
    }
    ask(move || hub.enter(&found)?.picture(&path)).await.map_or_else(|_| StatusCode::NOT_FOUND.into_response(), |(kind, data)| about::serve(kind, &data))
}

/// What agents made to show it.
async fn proof(State(hub): State<Arc<Hub>>, Extension(found): Extension<Found>, Path((_, _, change, which)): Path<(String, String, i64, String)>) -> Response {
    let made = ask(move || {
        let project = hub.enter(&found)?;
        let media = match (project.whole(ChangeId(change))?.change.proof, which.as_str()) {
            (Some(Proof::Scene(hash)), "now") => Some((hash, "text/html")),
            (Some(Proof::Picture(m) | Proof::Clip(m) | Proof::Pair(_, m)), "now") | (Some(Proof::Pair(m, _)), "before") => Some((m.hash, m.kind)),
            _ => None,
        };
        let (hash, kind) = media.ok_or_else(|| err!("not_found", "There is no such proof.").status(404))?;
        Ok((kind, project.read(|view| view.blob(hash))?))
    });
    match made.await {
        Ok((kind, data)) => proof::serve(kind, &data),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The last good copy, in place of data that are damaged. Whoever sends something that nobody reads would see a
/// broken connection.
async fn back(State(hub): State<Arc<Hub>>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.go_back(&found)).await)
}

#[derive(Deserialize)]
struct Away {
    person: String,
}

/// Somebody leaves, or the owner sends them away.
async fn away(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(away): Form<Away>) -> Response {
    done(ask(move || hub.send_away(&found, &who, &away.person)).await)
}

#[derive(Deserialize)]
struct Words {
    text: String,
    /// A message that this answers, or nothing.
    #[serde(default)]
    to: String,
}

async fn say(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(words): Form<Words>) -> Response {
    done(ask(move || hub.enter(&found)?.on_the_site(&who, &Call::read("say", json!({ "text": words.text, "to": words.to }))?).map(drop)).await)
}

#[derive(Deserialize)]
struct TakeBack {
    change: ChangeId,
    #[serde(default)]
    why: String,
}

async fn undo(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(a): Form<TakeBack>) -> Response {
    done(ask(move || hub.enter(&found)?.take_back(&who, a.change, &a.why)).await)
}

/// Only the script does something, because only it can say who the person is. What changed comes over
/// the stream.
fn done(result: Result<()>) -> Response {
    result.map_or_else(|e| (StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), e.message.clone()).into_response(), |()| StatusCode::NO_CONTENT.into_response())
}
