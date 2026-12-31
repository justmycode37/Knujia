//! The website: what people see of a project, without a single line of code in it.
//!
//! ```text
//! lib      addresses, and what is live
//! pages    today, goals, one goal, one outcome     team, stairs, proof    their pictures
//!                                              trying                 the product itself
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
mod trying;

use axum::body::to_bytes;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use knujia_core::commands::{BringIn, Call, Say, SendHome};
use knujia_core::ids::{ChangeId, MessageId};
use knujia_core::objects::Source;
use knujia_core::time::now;
use knujia_core::{Result, err};
use knujia_hub::server::{Person, log};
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
        .route("/in", get(async || answer(StatusCode::OK, &pages::sign_in(), &OUTSIDE)))
        .route("/p/{project}/say", post(say))
        .route("/p/{project}/wish", post(wish))
        .route("/p/{project}/bring", post(bring))
        .route("/p/{project}/home", post(home))
        .route("/p/{project}/back", post(back))
        .route("/p/{project}/live", get(live::live))
        .route("/p/{project}/try", get(trying))
        .route("/p/{project}/door", get(open_door))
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
const RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self' http://localhost:* http://*.localhost:*; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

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
        // Whoever is refused in the middle of a sentence would see a broken connection, and not why.
        _ = to_bytes(request.into_body(), 64 << 10).await;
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

async fn index(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>) -> Response {
    or_missing(
        ask(move || {
            let names = hub.projects()?;
            if let [only] = &names[..] {
                return Ok(Redirect::to(&format!("/p/{only}")).into_response());
            }
            // One that is damaged doesn't bother the others, but it needs somebody.
            let glance = |name: &str| hub.project(name)?.glance(&who.name);
            let mut all: Vec<_> = names.into_iter().map(|name| (glance(&name).ok(), name)).collect();
            all.sort_by_key(|(glance, _)| glance.as_ref().map(|g| std::cmp::Reverse(g.seen)));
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
            let page = || {
                let project = hub.project(&name)?;
                let since = project.look(&who.name)?;
                Ok((pages::page(&project, place, since)?, since))
            };
            let (page, since) = match page() {
                Ok(page) => page,
                Err(e) => {
                    let damage = hub.damage(&name, &e).ok_or(e)?;
                    return Ok(answer(StatusCode::INTERNAL_SERVER_ERROR, &pages::damaged(&name, &damage), &OUTSIDE));
                }
            };
            let at = At { project: &name, place: (page.class != "room").then_some(place.word()), live: Some(format!("/p/{name}/live?place={rest}&since={since}")) };
            Ok(answer(StatusCode::OK, &page, &at))
        })
        .await,
    )
}

#[derive(Deserialize)]
struct Moment {
    /// A change, or an agent. Without it, it is now.
    at: Option<String>,
}

async fn trying(State(hub): State<Arc<Hub>>, Path(name): Path<String>, Query(asked): Query<Moment>) -> Response {
    or_missing(
        ask(move || {
            let project = hub.project(&name)?;
            let moments = project.moments()?;
            // Before anything is finished, there is only what somebody is making.
            let first = (asked.at.is_none() && !moments.is_empty()).then_some(0);
            let at = moments.iter().position(|m| m.at == asked.at).or(first).ok_or_else(|| err!("not_found", "There is no such moment.").status(404))?;
            let page = trying::trying(&name, &moments, at, project.preview(moments[at].at.as_deref()).ok().as_deref());
            Ok(answer(StatusCode::OK, &page, &At { project: &name, place: None, live: None }))
        })
        .await,
    )
}

/// Where the product runs, for the script that goes through time.
async fn open_door(State(hub): State<Arc<Hub>>, Path(name): Path<String>, Query(asked): Query<Moment>) -> Response {
    ask(move || hub.project(&name)?.preview(asked.at.as_deref())).await.map_or_else(|e| StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR).into_response(), IntoResponse::into_response)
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
    /// What it is about: the outcome's id, which decides who hears it, and its title.
    #[serde(default)]
    about: String,
    /// Where they pointed.
    #[serde(default)]
    spot: String,
}

async fn say(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(words): Form<Words>) -> Response {
    let about = [words.about, words.spot].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ");
    let say = Call::Say(Say { to: Some(words.to).filter(|to| !to.is_empty()), text: words.text, reply_to: words.reply.map(MessageId), options: vec![], wait_s: None });
    done(ask(move || command(&*hub.project(&name)?, &who, &say, &about)).await)
}

#[derive(Deserialize)]
struct Who {
    agent: String,
}

async fn bring(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(Who { agent }): Form<Who>) -> Response {
    done(ask(move || command(&*hub.project(&name)?, &who, &Call::BringIn(BringIn { agent, task: None }), "")).await)
}

async fn home(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(Who { agent }): Form<Who>) -> Response {
    done(ask(move || command(&*hub.project(&name)?, &who, &Call::SendHome(SendHome { agent }), "")).await)
}

/// The last good copy, in place of data that are damaged.
async fn back(State(hub): State<Arc<Hub>>, Path(name): Path<String>) -> Response {
    done(ask(move || hub.go_back(&name)).await)
}

/// The first wish. It is a goal at once, in their words.
async fn wish(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Path(name): Path<String>, Form(words): Form<Words>) -> Response {
    let (title, spec) = words.text.trim().split_once('\n').unwrap_or((words.text.trim(), ""));
    let task = json!({ "title": title, "spec": spec.trim() });
    done(ask(move || command(&*hub.project(&name)?, &who, &Call::read("task", task)?, "")).await)
}

fn command(project: &Project, who: &Caller, call: &Call, about: &str) -> Result<()> {
    project.on_the_site(who, call, about).map(drop)
}

/// Only the script does something, because only it can say who the person is. What changed comes over
/// the stream.
fn done(result: Result<()>) -> Response {
    result.map_or_else(|e| (StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), e.message.clone()).into_response(), |()| StatusCode::NO_CONTENT.into_response())
}
