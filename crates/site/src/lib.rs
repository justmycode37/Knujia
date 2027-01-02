//! The website: what people see of their projects.
//!
//! ```text
//! lib      addresses, and what is live
//! pages    projects, today, team, one change      proof    what shows that it is better
//! about    a project in its own words              document   Markdown, safely
//! days     a year, a row of days, what landed     page       the frame, and what pages share
//! marks    the characters of agents               people     those of people
//! reader   whether a person or an agent asks      code       a file, and why it is that way
//! task     who is on it, and what came of it      coming     how somebody comes in from the internet
//! kiwi     who answers on Home
//! front    what they see before that           overview   what is new and important in all projects
//! ```

mod about;
mod change;
mod bring;
mod coming;
mod explore;
mod forget;
mod front;
mod heart;
mod kiwi;
mod overview;
mod person;
pub mod assets;
mod chat;
pub mod code;
pub mod days;
pub mod document;
mod live;
mod made;
mod marks;
pub mod pack;
mod off;
pub mod page;
mod pages;
pub mod people;
pub mod proof;
pub mod public;
pub mod rules;
mod settings;
mod steps;
mod reader;
mod task;
mod team;

use axum::body::Bytes;
use axum::extract::{Form, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Router, middleware};
use knujia_core::commands::{Call, Forget};
use knujia_core::ids::{ChangeId, MessageId};
use knujia_core::objects::Source;
use knujia_core::policy::Policy;
use knujia_core::reply::prose;
use knujia_core::time::{day, now, zone};
use knujia_core::{Hash, Result, err};
use knujia_hub::people::{BROWSER, Need, Place as Found, Role, project_name};
use knujia_hub::profile::Listed;
use knujia_hub::public::Licence;
use knujia_hub::server::{Entry, Person, aside, log};
use knujia_hub::show::Visit;
use knujia_hub::view::{self, Proof};
use knujia_hub::{Caller, Hub, doors};
use bring::Moves;
use page::{At, Page, Says, frame, home};
use pages::{Place, about_it, door, no_projects, projects};
use maud::html;
use reader::{Reader, reader};
use serde::Deserialize;
use std::collections::HashMap;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Everything outside of /api. The server puts a `Person` into each request, and nobody if the
/// request comes from another website. Who gets how far is for `doors.rs` in the hub: an address needs a
/// line there too.
pub fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/live", get(live::overview))
        .route("/projects", get(all_projects))
        .route("/notifications", get(notifications).post(all_read))
        .route("/new", get(new_project).post(begin))
        .route("/kiwi", post(kiwi::ask))
        .route("/kiwi/key", post(kiwi::key))
        .route("/new/github", get(from_github).post(look_there))
        .route("/new/github/yes", post(bring_it))
        .route("/new/github/no", post(leave_it))
        .route("/in", get(way_in))
        .route("/in/{code}", get(come_in))
        .route("/join/{code}", get(invitation))
        .route("/account", get(account))
        .route("/explore", get(explored))
        .route("/{owner}", get(profile))
        .route("/{owner}/{project}/heart", post(heart))
        .route("/{owner}/{project}/public", get(ahead).post(make_public))
        .route("/{owner}/{project}/private", post(make_private))
        .route("/{owner}/{project}/off", get(ask_off).post(take_off))
        .route("/{owner}/{project}/on", post(bring_back))
        .route("/{owner}/{project}/delete", post(delete))
        .route("/{owner}/{project}/rule", post(own_rule))
        .route("/{owner}/{project}/rules", get(rules_now).post(change_rules))
        .route("/{owner}/{project}/rules/ahead", post(rules_ahead))
        .route("/{owner}/{project}/back", post(back))
        .route("/{owner}/{project}/leave", post(leave))
        .route("/{owner}/{project}/looked", post(looked))
        .route("/{owner}/{project}/forget", get(may_forget).post(forget_it))
        .route("/{owner}/{project}/away", post(away))
        .route("/{owner}/{project}/say", post(say))
        .route("/{owner}/{project}/undo", post(undo))
        .route("/{owner}/{project}/live", get(live::live))
        .route("/{owner}/{project}/proof", get(proof))
        .route("/{owner}/{project}/shown", get(shown))
        .route("/{owner}/{project}/about/{*path}", get(picture))
        .route("/{owner}/{project}", get(show))
        .route("/{owner}/{project}/{*place}", get(show))
        .route("/assets/{version}/{name}", get(async |method: Method, headers: HeaderMap, Path((version, name)): Path<(String, String)>| assets::serve(&version, &name, &method, &headers)))
        .route("/favicon.svg", get(assets::icon))
        .route("/icon.png", get(assets::touch_icon))
        .route("/knujia.png", get(assets::preview))
        .fallback(async |headers: HeaderMap| match reader(&headers) {
            Reader::Person => missing(),
            Reader::Agent(kind) => reader::nothing(kind),
        })
        .layer(Extension(Arc::new(Moves::default())))
        .layer(middleware::from_fn_with_state(hub.clone(), enter))
        .layer(middleware::from_fn(pack::compress))
        .with_state(hub)
}

/// Nothing from elsewhere, and nobody else may put this site into theirs.
const RULES: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'; media-src 'self'; connect-src 'self'; frame-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

fn answer(status: StatusCode, page: &Page, at: &At) -> Response {
    let own = [(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(RULES)), (header::CACHE_CONTROL, HeaderValue::from_static("no-store")), (header::REFERRER_POLICY, HeaderValue::from_static("same-origin")), (header::VARY, HeaderValue::from_static("accept"))];
    (status, own, frame(page, at)).into_response()
}

/// A page that belongs to no place. `enter` knows who looks, and puts it into their frame.
#[derive(Clone)]
struct Alone(Page);

fn alone(status: StatusCode, page: Page) -> Response {
    (status, Extension(Alone(page))).into_response()
}

async fn framed(hub: Arc<Hub>, who: Option<String>, mut response: Response) -> Response {
    let Some(Alone(page)) = response.extensions_mut().remove() else { return response };
    let status = response.status();
    let drawn = ask(move || Ok(answer(status, &page, &seen_by(&hub, who.as_deref())?))).await;
    drawn.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

const OUTSIDE: At = At { who: None, is_asked: false, has_words: false, project: None, place: None, up: None, live: None, says: None };

/// Every page that says who looks at it begins with this.
fn seen_by<'a>(hub: &Hub, who: Option<&'a str>) -> Result<At<'a>> {
    Ok(At { who, is_asked: who.map_or(Ok(false), |who| hub.people.is_asked(who))?, has_words: who.map_or(Ok(false), |who| hub.has_words(who))?, ..OUTSIDE })
}

/// Other programs need the whole address of a picture, and nobody sends links to a hub on one's own computer.
fn says(hub: &Hub, title: String, text: &str) -> Option<Says> {
    hub.origin().map(|origin| Says { title, text: text.into(), picture: format!("{origin}/knujia.png") })
}

fn stranger(hub: &Hub) -> Response {
    alone(StatusCode::UNAUTHORIZED, sign_in(hub))
}

fn missing() -> Response {
    alone(StatusCode::NOT_FOUND, door("reading", "There is nothing here.", "It may have been taken back."))
}

/// What somebody sees who isn't signed in. On a hub that everybody reaches they have a passkey.
fn sign_in(hub: &Hub) -> Page {
    if hub.origin().is_some() { coming::sign_in(&hub.people.to_open()) } else { pages::sign_in(hub.program()) }
}

#[derive(Deserialize)]
struct For {
    project: Option<String>,
}

/// How the next computer comes in, or the person themselves.
async fn way_in(State(hub): State<Arc<Hub>>, Extension(Person(who)): Extension<Person>, Query(For { project }): Query<For>) -> Response {
    let Some(who) = who.filter(|_| hub.origin().is_some()) else { return alone(StatusCode::OK, sign_in(&hub)) };
    // Anybody can make a link with any words in it.
    or_missing(
        ask(move || {
            let found = project.and_then(|project| hub.people.find(&project, Some(&who.name)).ok());
            let page = coming::computer(found.map(|found| found.address()).as_deref());
            Ok(answer(StatusCode::OK, &page, &At { up: Some(("/account".into(), "Your account".into())), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

/// A link that signs somebody in. It asks first: anybody could have sent it, and it may be another person's.
async fn come_in(State(hub): State<Arc<Hub>>, Extension(Person(who)): Extension<Person>, Extension(entry): Extension<Entry>, Path(code): Path<String>) -> Response {
    let who = who.map(|who| who.name);
    match entry.whose.filter(|whose| hub.origin().is_some() && who.as_ref() != Some(whose)) {
        Some(whose) => alone(StatusCode::OK, coming::enter(&code, &whose, who.as_deref())),
        // An old link leads to the site all the same.
        None => Redirect::to("/").into_response(),
    }
}

#[derive(Deserialize)]
struct Through {
    /// The numbers of used invitations, with commas in between: see `shut` in door.js.
    #[serde(default)]
    came: String,
}

/// Everything that opens this person's account.
async fn account(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(entry): Extension<Entry>, Query(Through { came }): Query<Through>) -> Response {
    or_missing(
        ask(move || {
            let more = settings::settings(&hub, &who.name);
            // At home nobody else gets in, so nothing opens it.
            let page = if hub.origin().is_some() { coming::account(&who.name, &hub.people.ways_in(&who.name)?, entry.id, &came, &more) } else { coming::page("Settings", &coming::waiting(), &html! { h1 { "Settings" } (more) }) };
            Ok(answer(StatusCode::OK, &page, &At { place: Some("account"), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

async fn invitation(State(hub): State<Arc<Hub>>, Extension(Person(who)): Extension<Person>, Path(code): Path<String>) -> Response {
    if hub.origin().is_none() {
        return missing();
    }
    let found = ask(move || Ok(hub.people.invitation(&code).map(|invitation| coming::invitation(&code, &invitation, who.as_ref().map(|who| &who.name[..]))))).await;
    or_missing(found.map(|page| match page {
        Ok(page) => alone(StatusCode::OK, page),
        Err(_) => alone(StatusCode::GONE, coming::used_up()),
    }))
}

/// Whatever is behind it gets the person and the project from here, and no other way.
async fn enter(State(hub): State<Arc<Hub>>, Extension(Person(who)): Extension<Person>, mut request: Request, next: middleware::Next) -> Response {
    let who = who.filter(|who| who.person);
    let name = who.as_ref().map(|who| who.name.clone());
    let found = match doors::enter(&hub.people, request.method().as_str(), request.uri().path(), who.as_ref(), None) {
        Ok(found) => found,
        Err(e) => {
            let this = hub.clone();
            let refused = match (reader(request.headers()), e.status) {
            // Whoever comes to a hub on the internet for the first time sees what it is.
            (Reader::Person, 401) if request.uri().path() == "/" && hub.origin().is_some() => or_missing(ask(move || Ok(answer(StatusCode::OK, &front::front(hub.people.explore(None, "")?), &At { says: says(&hub, "Knujia".into(), front::SENTENCE), ..OUTSIDE }))).await),
            (Reader::Person, 401) => stranger(&hub),
            (Reader::Person, _) if e.is("unsure") => alone(StatusCode::CONFLICT, door("waiting", "Not yet.", &e.message)),
            (Reader::Person, _) if e.is("taken_off") => alone(StatusCode::LOCKED, door("waiting", "It is off the hub.", &e.message)),
            (Reader::Person, _) => missing(),
            (Reader::Agent(kind), 401) => reader::stranger(kind),
            (Reader::Agent(kind), _) if e.is("unsure") || e.is("taken_off") => reader::failed(kind, &e),
            (Reader::Agent(kind), _) => reader::nothing(kind),
            };
            return framed(this, name, refused).await;
        }
    };
    found.map(|found| request.extensions_mut().insert(found));
    who.map(|who| request.extensions_mut().insert(who));
    framed(hub, name, next.run(request).await).await
}

/// The hub uses the disk, so it is asked from a thread that may wait.
async fn ask<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    aside(f).await.unwrap_or_else(|e| Err(err!("internal", "A page broke: {e}").status(500)))
}

fn or_missing(result: Result<Response>) -> Response {
    result.unwrap_or_else(|e| {
        if e.status == 404 {
            return missing();
        }
        // The person can't do anything with the reason, but whoever repairs it can.
        log(&format!("a page didn't work: {}", e.message));
        alone(StatusCode::INTERNAL_SERVER_ERROR, door("stuck", "That didn’t work.", "Try it again in a moment."))
    })
}

/// Something of each project of theirs, or why there is none. One that is damaged doesn't bother the others.
fn of_each<T>(hub: &Hub, who: &str, f: impl Fn(&knujia_hub::Project) -> Result<T>) -> Result<Vec<(Option<T>, Found)>> {
    Ok(hub.people.projects_of(who)?.into_iter().map(|found| (hub.reach(&found).and_then(|project| f(&project)).ok(), found)).collect())
}

/// Home and Projects of whoever has no project: what comes next depends on whether a computer of theirs is connected.
fn nothing_yet(hub: &Hub, who: &str) -> Result<Page> {
    let has_computer = hub.people.ways_in(who)?.iter().any(|way| way.kind == "computer" && !way.label.starts_with(BROWSER));
    Ok(no_projects(hub.origin(), has_computer))
}

#[derive(Deserialize)]
struct Shown {
    shown: Option<usize>,
}

async fn index(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, headers: HeaderMap, Query(Shown { shown }): Query<Shown>) -> Response {
    if let Reader::Agent(kind) = reader(&headers) {
        return project_lines(hub, who, kind).await;
    }
    or_missing(
        ask(move || {
            let seen = At { place: Some(""), ..seen_by(&hub, Some(&who.name))? };
            // The first project comes from a terminal, and its page goes on by itself.
            let page = at_home(&hub, &who, shown)?;
            let live: Option<String> = page.own.contains(&"overview").then(|| shown.map_or("/live".into(), |shown| format!("/live?shown={shown}")));
            // There it stands among what needs them.
            let is_asked = seen.is_asked && live.is_none();
            Ok(answer(StatusCode::OK, &page, &At { live, is_asked, ..seen }))
        })
        .await,
    )
}

/// Over all projects of somebody, where most has happened today first.
fn at_home(hub: &Hub, who: &Caller, shown: Option<usize>) -> Result<Page> {
    let (since, shown) = (overview::a_day_ago(), shown.unwrap_or(overview::LANDED).clamp(overview::LANDED, overview::MOST_SHOWN));
    let mut all = of_each(hub, &who.name, |project| project.mine(&who.name, since, shown + 1))?;
    all.sort_by_key(|(mine, _)| mine.as_ref().map(|m| std::cmp::Reverse((overview::today(m).count(), m.newest.first().map(|c| c.at), m.seen))));
    if all.is_empty() { nothing_yet(hub, &who.name) } else { Ok(overview::overview(&all, &who.name, kiwi::field(hub, &who.name), hub.people.is_asked(&who.name)?, shown)) }
}

async fn all_projects(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, headers: HeaderMap) -> Response {
    if let Reader::Agent(kind) = reader(&headers) {
        return project_lines(hub, who, kind).await;
    }
    or_missing(
        ask(move || {
            let mut all = of_each(&hub, &who.name, |project| project.glance())?;
            all.sort_by_key(|(glance, _)| glance.as_ref().map(|g| std::cmp::Reverse(g.seen)));
            let page = if all.is_empty() { nothing_yet(&hub, &who.name)? } else { projects(&all, &who.name) };
            Ok(answer(StatusCode::OK, &page, &At { place: Some("projects"), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

async fn notifications(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Query(Shown { shown }): Query<Shown>) -> Response {
    or_missing(
        ask(move || {
            let shown = shown.unwrap_or(overview::MORE).clamp(overview::MORE, overview::MOST_SHOWN);
            let all = of_each(&hub, &who.name, |project| Ok((project.words_for(&who.name, shown + 1)?, project.needs_yes(&who.name)?)))?;
            Ok(answer(StatusCode::OK, &overview::notifications(&all, &who.name, shown), &At { place: Some("notifications"), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

/// A project that can't be opened has nothing that anybody could have read.
async fn all_read(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>) -> Response {
    done(ask(move || of_each(&hub, &who.name, |project| project.saw_words(&who.name)).map(drop)).await)
}

async fn new_project(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>) -> Response {
    or_missing(
        ask(move || {
            let up = Some(("/projects".into(), "Projects".into()));
            Ok(answer(StatusCode::OK, &coming::new_project(hub.origin().is_some()), &At { place: Some("projects"), up, ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

async fn from_github(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(moves): Extension<Arc<Moves>>, Query(asked): Query<Link>) -> Response {
    or_missing(
        ask(move || {
            let up = Some(("/projects".into(), "Projects".into()));
            let page = match hub.origin() {
                Some(origin) => bring::line(origin, &asked.link),
                None => bring::page(&moves, &who.name, &asked.link),
            };
            Ok(answer(StatusCode::OK, &page, &At { place: Some("projects"), up, ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

#[derive(Deserialize)]
struct Link {
    #[serde(default)]
    link: String,
}

async fn look_there(State(hub): State<Arc<Hub>>, Extension(moves): Extension<Arc<Moves>>, Form(Link { link }): Form<Link>) -> Response {
    done(ones_own(&hub).and_then(|()| moves.look(&link)))
}

async fn bring_it(State(hub): State<Arc<Hub>>, Extension(moves): Extension<Arc<Moves>>) -> Response {
    done(ones_own(&hub).and_then(|()| moves.bring()))
}

/// Else anybody with an account could make the hub's computer do this.
fn ones_own(hub: &Hub) -> Result<()> {
    match hub.origin() {
        Some(_) => Err(err!("not_here", "This hub talks to nobody, so your own computer brings it over.").status(409)),
        None => Ok(()),
    }
}

async fn leave_it(Extension(moves): Extension<Arc<Moves>>) -> Response {
    moves.leave();
    done(Ok(()))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

/// Says where its page is.
async fn begin(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Form(Name { name }): Form<Name>) -> Response {
    let begun = ask(move || {
        let name = project_name(&name);
        hub.begin(&who.name, &name)?;
        Ok(format!("/{}/{name}", who.name))
    });
    begun.await.map_or_else(|e| done(Err(e)), IntoResponse::into_response)
}

async fn project_lines(hub: Arc<Hub>, who: Caller, kind: &'static str) -> Response {
    let all = ask(move || hub.people.projects_of(&who.name)).await;
    all.map_or_else(|e| reader::failed(kind, &e), |all| reader::text(StatusCode::OK, kind, all.iter().map(home).collect::<Vec<_>>().join("\n")))
}

/// A line for each project, for whoever reads no pages.
fn listed<'a>(all: impl Iterator<Item = &'a Listed>) -> String {
    all.map(|p| format!("{}{}{}", home(&p.place), if p.says.is_empty() { "" } else { ": " }, prose(&p.says))).collect::<Vec<_>>().join("\n")
}

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
}

async fn explored(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>, headers: HeaderMap, Query(Search { q }): Query<Search>) -> Response {
    if let Reader::Agent(kind) = reader(&headers) {
        let all = ask(move || hub.people.explore(who.as_ref().map(|who| &*who.name), &q)).await;
        return all.map_or_else(|e| reader::failed(kind, &e), |all| reader::text(StatusCode::OK, kind, listed(all.iter())));
    }
    or_missing(
        ask(move || {
            let who = who.as_ref().map(|who| &*who.name);
            Ok(answer(StatusCode::OK, &explore::explore(&hub.people.explore(who, &q)?, &q, who.is_some()), &At { place: Some("explore"), ..seen_by(&hub, who)? }))
        })
        .await,
    )
}

/// `day` and `year` can be whatever somebody writes there. What is no day or year is as if it wasn't there.
async fn profile(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>, headers: HeaderMap, Path(name): Path<String>, Query(chosen): Query<HashMap<String, String>>) -> Response {
    if let Reader::Agent(kind) = reader(&headers) {
        // Somebody who shows nothing is the same as nobody.
        let found = ask(move || hub.profile(&name, who.as_ref().map(|who| &*who.name))).await;
        return found.ok().filter(|p| !p.projects.is_empty()).map_or_else(|| reader::nothing(kind), |p| reader::text(StatusCode::OK, kind, listed(p.projects.iter().map(|(p, _)| p))));
    }
    or_missing(
        ask(move || {
            let who = who.as_ref().map(|who| &*who.name);
            let (now, zone) = (now(), zone(now()));
            let profile = match hub.profile(&name, who) {
                Err(e) if e.status == 404 && who.is_none() => return Ok(stranger(&hub)),
                profile => profile?,
            };
            let had: Vec<_> = profile.days.iter().map(|(day, sum)| (*day, sum.changes)).collect();
            let today = days::latest(&had, day(now, zone));
            let number = |what: &str| chosen.get(what).and_then(|said| said.parse::<i64>().ok());
            let shown = days::shown(&had, number("year"), today);
            let chosen = number("day").filter(|day| *day <= today && shown.days.contains(day)).map(|day| hub.day(&name, day, who).map(|all| (day, all))).transpose()?;
            let page = person::person(&profile, &shown, chosen.as_ref().map(|(day, all)| (*day, all)), who == Some(&*name), today, zone);
            Ok(answer(StatusCode::OK, &page, &At { place: Some(if who == Some(&*name) { "you" } else { "profile" }), ..seen_by(&hub, who)? }))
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

async fn show(State(hub): State<Arc<Hub>>, who: Option<Extension<Caller>>, Extension(found): Extension<Found>, headers: HeaderMap, Path(path): Path<HashMap<String, String>>) -> Response {
    let rest = path.get("place").cloned().unwrap_or_default();
    if let Reader::Agent(kind) = reader(&headers) {
        return read(hub, who.map(|who| who.0).unwrap_or_default(), kind, found, rest).await;
    }
    if let Some(since) = found.gone {
        return alone(StatusCode::OK, off::gone(&found, since));
    }
    let place = Place::read(&rest);
    let Some(Extension(who)) = who.clone().filter(|_| found.allow(Need::Work).is_ok()) else { return outside(hub, who, found, place).await };
    or_missing(
        ask(move || {
            if found.unsure {
                return Ok(alone(StatusCode::OK, coming::who_may_be_in(&found, &hub.people.team(found.id)?, hub.people.was_open(&found)?.is_some())));
            }
            let page = || {
                let project = hub.enter(&found)?;
                let since = project.look(&who.name)?;
                let mut page = pages::page(&project, &found, &who, &place, since, hub.origin().is_some())?;
                // Not live: a link that somebody is about to copy stays there.
                if matches!(place, Place::Team) && found.role == Role::Owner {
                    page.parts.push(("invite", if hub.origin().is_some() { team::invite(&found, &project.sealed()?) } else { team::alone_here() }));
                }
                Ok((page, since))
            };
            let (page, since) = match page() {
                Ok(page) => page,
                Err(e) if hub.is_damage(&found, &e) => return Ok(damaged(&hub, &found)),
                Err(e) => return Err(e),
            };
            let live = (!matches!(place, Place::Code(_) | Place::Fold(..) | Place::Pointed(..))).then(|| format!("{}/live?place={rest}&since={since}", home(&found)));
            let at = At { project: Some(&found), place: (page.class != "room").then_some(place.word()), up: place.up(&home(&found)), live, ..seen_by(&hub, Some(&who.name))? };
            Ok(answer(StatusCode::OK, &page, &at))
        })
        .await,
    )
}

fn damaged(hub: &Hub, found: &Found) -> Response {
    alone(StatusCode::INTERNAL_SERVER_ERROR, pages::damaged(found, hub.copied(found)))
}

/// What an agent gets: the short text that `show` gives for the same thing.
async fn read(hub: Arc<Hub>, who: Caller, kind: &'static str, found: Found, what: String) -> Response {
    let text = ask(move || {
        let text = hub.enter(&found).and_then(|project| project.text(&Visit { who: &who, base: &home(&found), since: found.begins() }, &what));
        match text {
            // Whoever is signed in is a person, and only the page has the way back, however odd their browser asks.
            Err(e) if who.person && hub.is_damage(&found, &e) => Ok(damaged(&hub, &found)),
            text => text.map(|text| reader::text(StatusCode::OK, kind, text)),
        }
    });
    match text.await {
        Ok(answer) => answer,
        Err(e) if e.status == 404 => reader::nothing(kind),
        Err(e) => reader::failed(kind, &e),
    }
}

/// What a public project says about itself, for everybody who isn't in its team.
async fn outside(hub: Arc<Hub>, who: Option<Extension<Caller>>, found: Found, place: Place) -> Response {
    let path = match place {
        Place::Today => String::new(),
        Place::About(path) => path,
        // They may be somebody who can see it.
        _ if who.is_none() => return stranger(&hub),
        _ => return missing(),
    };
    or_missing(
        ask(move || {
            let who = who.as_ref().map(|who| &*who.name);
            let mut page = about::about(&*hub.enter(&found)?, &home(&found), &path, found.begins(), None)?;
            page.title = format!("{} · {}", found.name, found.owner);
            let one = hub.people.one(&found, who)?;
            page.parts.insert(0, ("front", about::front(&one, who.is_some())));
            Ok(answer(StatusCode::OK, &page, &At { place: Some("front"), up: (!path.is_empty()).then(|| (home(&found), found.name.clone())), says: says(&hub, found.address(), &one.says), ..seen_by(&hub, who)? }))
        })
        .await,
    )
}

/// A picture in a document, or a document that another one leads to. Those links end with `?top`: the path is from
/// the top of the project, whatever is in a folder called `about`.
async fn picture(hub: State<Arc<Hub>>, who: Option<Extension<Caller>>, found: Extension<Found>, headers: HeaderMap, uri: Uri, Path((_, _, path)): Path<(String, String, String)>) -> Response {
    let path = if uri.query() == Some("top") { format!("/{path}") } else { path };
    if view::about::picture(&path).is_none() {
        return show(hub, who, found, headers, Path([("place".to_string(), format!("about/{path}"))].into())).await;
    }
    let page = format!("{}/about", home(&found));
    match ask(move || hub.enter(&found)?.picture(&path)).await {
        Ok((kind, _)) if is_alone(kind, &headers) => Redirect::to(&page).into_response(),
        Ok((kind, data)) => about::serve(kind, &data),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What somebody else has made is no page of its own here: it could look like the one where people sign in. So
/// whoever opens it alone gets the page that it belongs to. Browsers say so by themselves.
fn is_alone(kind: &str, headers: &HeaderMap) -> bool {
    ["text/html", "image/svg+xml"].contains(&kind) && headers.get("sec-fetch-dest").is_some_and(|to| to == "document")
}

#[derive(Deserialize)]
struct Made {
    of: i64,
    which: String,
}

/// What agents made to show it.
async fn proof(State(hub): State<Arc<Hub>>, Extension(found): Extension<Found>, headers: HeaderMap, Query(Made { of: change, which }): Query<Made>) -> Response {
    let page = format!("{}/{}", home(&found), ChangeId(change));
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
        Ok((kind, _)) if is_alone(kind, &headers) => Redirect::to(&page).into_response(),
        Ok((kind, data)) => proof::serve(kind, &data),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct Came {
    of: i64,
    n: usize,
}

/// A file that came with a message.
async fn shown(State(hub): State<Arc<Hub>>, Extension(found): Extension<Found>, headers: HeaderMap, Query(Came { of: message, n }): Query<Came>) -> Response {
    let page = format!("{}/chat/{}/{n}", home(&found), MessageId(message));
    match ask(move || hub.enter(&found)?.pointed(MessageId(message), n)).await {
        Ok(p) if is_alone(p.kind, &headers) => Redirect::to(&page).into_response(),
        Ok(p) => proof::serve(p.kind, &p.data),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The last good copy, in place of data that are damaged. Whoever sends something that nobody reads would see a
/// broken connection.
async fn back(State(hub): State<Arc<Hub>>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.go_back(&found)).await)
}

/// The owner says who may still be in, after the hub has gone back in time.
async fn looked(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(said): Form<Vec<(String, String)>>) -> Response {
    let is_open = said.iter().any(|(name, _)| name == "open");
    let stay = said.into_iter().filter(|(name, _)| name == "stay").map(|(_, person)| person).collect();
    done(ask(move || hub.looked(&found, &who, &stay, is_open)).await)
}

#[derive(Deserialize)]
struct Away {
    person: String,
}

fn what_goes(said: Vec<(String, String)>, for_good: bool) -> Forget {
    let (path, also): (Vec<_>, Vec<_>) = said.into_iter().filter(|(name, _)| name == "path" || name == "also").partition(|(name, _)| name == "path");
    Forget { path: path.into_iter().next().unwrap_or_default().1, also: also.into_iter().map(|(_, path)| path).collect(), for_good }
}

async fn may_forget(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Query(said): Query<Vec<(String, String)>>) -> Response {
    or_missing(
        ask(move || {
            let a = what_goes(said, false);
            let page = forget::ahead(&found, &a, hub.enter(&found).and_then(|project| knujia_hub::forget::ahead(&project, &a)));
            Ok(answer(StatusCode::OK, &page, &At { project: Some(&found), place: Some("forget"), up: Some(about_it(&home(&found))), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

async fn forget_it(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(said): Form<Vec<(String, String)>>) -> Response {
    let seen = said.iter().find(|(name, _)| name == "seen").and_then(|(_, seen)| seen.parse().ok());
    done(ask(move || hub.enter(&found)?.forget_for_good(&who, &what_goes(said, true), seen)).await)
}

/// Says where they go then: what everybody may see, they can still look at.
async fn leave(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    let to = ask(move || {
        hub.send_away(&found, &who, &who.name)?;
        Ok(hub.people.find(&found.address(), Some(&who.name)).map_or_else(|_| format!("/{}", who.name), |found| home(&found)))
    });
    to.await.map_or_else(|e| done(Err(e)), IntoResponse::into_response)
}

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
    let say = move || {
        hub.has_room(&found, words.text.len())?;
        hub.enter(&found)?.on_the_site(&who, &Call::read("say", json!({ "text": words.text, "to": words.to }))?).map(drop)
    };
    done(ask(say).await)
}

#[derive(Deserialize)]
struct TakeBack {
    change: ChangeId,
    #[serde(default)]
    why: String,
}

async fn undo(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(a): Form<TakeBack>) -> Response {
    let undo = move || {
        hub.has_room(&found, a.why.len())?;
        hub.enter(&found)?.take_back(&who, a.change, &a.why)
    };
    done(ask(undo).await)
}

#[derive(Deserialize)]
struct Past {
    #[serde(default)]
    past: bool,
    seen: Option<Hash>,
}

/// What everybody will see, for its owner to read before they decide.
async fn ahead(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Query(Past { past, seen }): Query<Past>) -> Response {
    or_missing(
        ask(move || {
            if found.since.is_none() {
                hub.has_others(&found)?;
            }
            let team = hub.people.team(found.id)?;
            let ahead = hub.enter(&found)?.ahead(past)?;
            let page = public::ahead(&found, &team, &ahead, past, seen, zone(now()));
            Ok(answer(StatusCode::OK, &page, &At { project: Some(&found), place: Some("public"), up: Some(about_it(&home(&found))), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

#[derive(Deserialize)]
struct Public {
    #[serde(default)]
    past: bool,
    seen: Hash,
    licence: Option<Licence>,
}

async fn make_public(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(a): Form<Public>) -> Response {
    done(ask(move || hub.make_public(&found, &who, a.seen, a.past, a.licence)).await)
}

async fn make_private(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.make_private(&found, &who)).await)
}

async fn rules_now(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>) -> Response {
    or_missing(
        ask(move || {
            let project = hub.enter(&found)?;
            let page = rules::now(&found, &who.name, &project.read(knujia_hub::rules::all)?, &*project.rules()?);
            Ok(answer(StatusCode::OK, &page, &At { project: Some(&found), place: Some("rules"), up: Some(about_it(&home(&found))), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

/// One in somebody's own words, or one of those that is to go.
#[derive(Deserialize)]
struct OwnRule {
    text: String,
    #[serde(default)]
    gone: bool,
}

async fn own_rule(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(a): Form<OwnRule>) -> Response {
    let change = move || {
        hub.has_room(&found, a.text.len())?;
        let project = hub.enter(&found)?;
        if a.gone { project.drop_rule(&who, &a.text, found.role == Role::Owner) } else { project.add_rule(&who, &a.text) }
    };
    done(ask(change).await)
}

/// What the hub sees to: one of these, and the mark of what the page has shown. Their touch signs both.
#[derive(Deserialize)]
struct NewRules {
    /// As `knujia policy --set` takes them.
    set: Option<String>,
    /// A command that has to succeed too.
    run: Option<String>,
    /// The name of a check that nothing has to pass any more.
    without: Option<String>,
    seen: Option<Hash>,
}

impl NewRules {
    fn read(&self, now: &Policy) -> Result<Map<String, Value>> {
        let checks = match (&self.run, &self.without) {
            (Some(run), _) => rules::with(&now.checks, run.trim()),
            (_, Some(name)) => now.checks.iter().filter(|check| check.name != *name).cloned().collect(),
            _ => return serde_json::from_str(self.set.as_deref().unwrap_or_default()).map_err(|_| err!("bad_input", "This link isn’t whole. Ask for it again.")),
        };
        Ok(Map::from_iter([("checks".into(), serde_json::to_value(checks)?)]))
    }
}

/// What would change, for the page that somebody has opened with a link.
async fn rules_ahead(Extension(found): Extension<Found>, State(hub): State<Arc<Hub>>, Form(a): Form<NewRules>) -> Response {
    let found = ask(move || {
        let project = hub.enter(&found)?;
        let now = project.rules()?;
        Ok(rules::ahead(&found, &now, &project.rules_with(&now, &a.read(&now)?)?, a.set.as_deref().unwrap_or_default()))
    });
    found.await.map_or_else(|e| done(Err(e)), IntoResponse::into_response)
}

async fn change_rules(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, Form(a): Form<NewRules>) -> Response {
    let change = move || {
        let project = hub.enter(&found)?;
        project.change_rules(&who, &a.read(&*project.rules()?)?, a.seen)
    };
    done(ask(change).await)
}

async fn ask_off(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>) -> Response {
    or_missing(
        ask(move || {
            let changes = hub.enter(&found)?.read(|view| view.head())?.id.0 as usize;
            Ok(answer(StatusCode::OK, &off::ask(&found, changes), &At { project: Some(&found), up: Some(about_it(&home(&found))), ..seen_by(&hub, Some(&who.name))? }))
        })
        .await,
    )
}

async fn take_off(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.take_off(&found, &who)).await)
}

async fn bring_back(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.bring_back(&found, &who)).await)
}

async fn delete(State(hub): State<Arc<Hub>>, Extension(who): Extension<Caller>, Extension(found): Extension<Found>, _: Bytes) -> Response {
    done(ask(move || hub.delete_now(&found, &who)).await)
}

/// Only the script does something, because only it can say who the person is. What changed comes over
/// the stream.
fn done(result: Result<()>) -> Response {
    result.map_or_else(|e| (StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), [(header::CONTENT_TYPE, "application/json")], e.to_json().to_string()).into_response(), |()| StatusCode::NO_CONTENT.into_response())
}
