//! The pages: what a person can look at, drawn from what `view.rs` found out.

use crate::about::about;
use crate::change::{change, handed};
use crate::chat;
use crate::days;
use crate::marks::mark;
use crate::page::{Page, alone, count, day, many, time};
use crate::people::look;
use crate::proof::stage;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, MessageId, Ref, SubmissionId, parse_ref};
use knujia_core::time::{Millis, now, zone};
use knujia_hub::Project;
use knujia_hub::view::{Done, Face, Glance, Landed, Since, Team, Today};
use maud::{Html, html};

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Today,
    /// The newest, or where one message is.
    Chat(Option<MessageId>),
    Team,
    /// One of its documents. Nothing is the README.
    About(String),
    Change(ChangeId),
    /// What waits in line.
    Handed(SubmissionId),
}

impl Place {
    /// Reads what follows the project in an address.
    pub fn read(path: &str) -> Option<Place> {
        match path.trim_matches('/') {
            "" => Some(Place::Today),
            "chat" => Some(Place::Chat(None)),
            "team" => Some(Place::Team),
            "about" => Some(Place::About(String::new())),
            path if path.starts_with("about/") => Some(Place::About(path["about/".len()..].into())),
            path => match parse_ref(path.strip_prefix("change/").or(path.strip_prefix("chat/")).unwrap_or(path))? {
                Ref::Change(id) => Some(Place::Change(id)),
                Ref::Submission(id) => Some(Place::Handed(id)),
                Ref::Message(id) => Some(Place::Chat(Some(id))),
                _ => None,
            },
        }
    }

    /// Its word in the bar, which is also the way back.
    pub fn word(&self) -> &'static str {
        match self {
            Place::Today | Place::Change(_) | Place::Handed(_) => "",
            Place::Chat(_) => "chat",
            Place::Team => "team",
            Place::About(_) => "about",
        }
    }
}

/// So many stand next to each other.
const SIX: usize = 6;
/// Of a crowd one sees so many. The rest is a number, unless it is a single one.
fn seen(all: usize) -> usize {
    if all == 41 { 41 } else { 40 }
}

pub fn page(project: &Project, place: &Place, who: &str, since: Millis) -> Result<Page> {
    let base = format!("/p/{}", project.name);
    match place {
        Place::Today => today(project, &base, since),
        Place::Chat(at) => chat::page(project, &base, who, *at),
        Place::Team => Ok(Page { title: format!("Team · {}", project.name), class: "wide", own: &[], parts: vec![("team", team(&project.team()?))], foot: None }),
        Place::About(path) => about(project, &base, path),
        Place::Change(id) => change(project, &base, *id),
        Place::Handed(id) => handed(project, &base, *id),
    }
}

/// Somebody, and what there is to say about them.
fn row(face: &Face, does: &str) -> Html {
    html! { li data-key=(face.name) { (look(face, "", None)) p { b { (face.name) } @if !does.is_empty() { small { (does) } } } } }
}

// --- Today ---

fn today(project: &Project, base: &str, since: Millis) -> Result<Page> {
    let (t, team) = (project.today(since)?, project.team()?);
    Ok(Page {
        title: format!("Today · {}", project.name),
        class: "wide",
        own: &["today", "change", "days", "numbers"],
        parts: vec![
            ("trouble", html! {
                // What only the owner of this computer can do something about. It goes away by itself.
                @if project.is_damaged() { div class="notice" { p { "Something in " (project.name) " is damaged." } (go_back(&project.name, project.copied())) } }
                @else if let Some(trouble) = project.trouble() { p class="notice" role="status" { (trouble) } }
            }),
            ("pace", days::pace(base, &project.pace(now(), zone(now()))?)),
            ("work", at_work(&team)),
            ("news", if t.done.is_empty() { quiet(&team) } else { news(base, &t) }),
        ],
        foot: None,
    })
}

/// However many there are, what has landed stays on the first screen.
fn at_work(team: &Team) -> Html {
    let newest: Vec<_> = team.at_work.iter().rev().collect();
    let few = if newest.len() == SIX + 1 { SIX + 1 } else { SIX };
    html! {
        @if !team.at_work.is_empty() {
            section {
                h2 { "At work" }
                ul class="rows two" { @for w in newest.iter().take(few) { (row(&w.face, &w.does)) } }
                @if newest.len() > few { details class="rest" data-key="rest" {
                    summary { (count(newest.len() - few)) " more" }
                    ul class="rows two" { @for w in newest.iter().skip(few).take(seen(newest.len())) { (row(&w.face, &w.does)) } }
                } }
            }
        }
    }
}

/// What there is no room for.
fn rest(all: usize) -> Html {
    html! { @if all > seen(all) { p class="rest" { "and " (count(all - seen(all))) " more" } } }
}

fn news(base: &str, t: &Today) -> Html {
    let when = match t.since {
        Since::Night => "while you slept",
        Since::Away => "since you were here",
        Since::Ever => "",
    };
    // What can be seen is shown, but not all of it: what plays needs a computer.
    let shown: Vec<_> = t.done.iter().flat_map(|d| d.changes.iter().find(|c| c.proof.is_some())).take(SIX).map(|c| c.id).collect();
    html! {
        section {
            header { h2 { "Landed" } @if t.new > 0 && !when.is_empty() { small { (count(t.new)) " " (when) } } }
            ul class="rows" { @for d in &t.done { (done(base, d, &shown)) } }
        }
    }
}

/// One change, or a task that took several and opens to them.
fn done(base: &str, d: &Done, shown: &[ChangeId]) -> Html {
    let newest = &d.changes[0];
    let mut names: Vec<&str> = vec![];
    d.changes.iter().for_each(|c| if !names.contains(&&*c.who.name) { names.push(&c.who.name) });
    let link = |c: &Landed| format!("{base}/change/{}", c.id);
    let card = d.changes.iter().find(|c| shown.contains(&c.id));
    html! {
        li data-key=(newest.id) {
            (look(&newest.who, "", None))
            div {
                @if d.all == 1 { a href=(link(newest)) { b { (d.title) } small { (newest.who.name) " · " (time(newest.at)) } } }
                @else { details {
                    summary { b { (d.title) } small { (some(&names)) " · " (many(d.all, "change")) " · " (time(newest.at)) } }
                    ol { @for c in &d.changes { li { a href=(link(c)) { (c.title) } } } @if d.all > d.changes.len() { li class="rest" { "and " (count(d.all - d.changes.len())) " more" } } }
                } }
                @if let Some(c) = card { a class="card" href=(link(c)) aria-label=(c.title) { (stage(base, c, true)) } }
            }
        }
    }
}

/// "ann", "ann and bob", "ann, bob and 3 others".
pub fn some(names: &[impl AsRef<str>]) -> String {
    match names {
        [a, b, _, others @ ..] => format!("{}, {} and {}", a.as_ref(), b.as_ref(), many(others.len() + 1, "other")),
        names => names.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(" and "),
    }
}

/// The first day of a project.
fn quiet(team: &Team) -> Html {
    let who = team.at_work.first().map(|w| &w.face).or(team.free.first());
    let figure = mark(who.and_then(|f| f.n).unwrap_or(0), who.map_or("waiting", |f| f.mood.word()), "huge", None);
    let lead = if !team.at_work.is_empty() { "What your agents finish will be here." } else { "Open its folder in Claude Code, Codex or Antigravity and say what you want. Your agent finds its way in by itself." };
    alone(&figure, &html! { h1 { "Nothing has landed yet." } }, lead)
}

// --- Team ---

fn team(team: &Team) -> Html {
    let at_work = team.at_work.iter().map(|w| (&w.face, &*w.does));
    let free = team.free.iter().map(|face| (face, ""));
    let all = team.at_work.len() + team.free.len();
    html! {
        h1 class="unseen" { "Team" }
        ul class="rows two" { @for (face, does) in at_work.chain(free).take(seen(all)) { (row(face, does)) } }
        (rest(all))
    }
}

// --- Outside of a project ---

/// Whoever is at work in a project stands on it.
pub fn projects(all: &[(Option<Glance>, String)]) -> Page {
    let list = html! {
        h1 class="unseen" { "Your projects" }
        ul class="projects" { @for (glance, name) in all { li { (project(glance.as_ref(), name)) } } }
    };
    Page { title: "Knujia".into(), class: "wide", own: &["first"], parts: vec![("projects", list)], foot: None }
}

fn project(glance: Option<&Glance>, name: &str) -> Html {
    let at_work = glance.map_or(&[][..], |g| &g.at_work);
    html! {
        a class="project" href={ "/p/" (name) } {
            @if !at_work.is_empty() { span class="cast" { @for face in at_work.iter().take(SIX) { (look(face, "stands", None)) } } }
            h2 { (name) }
            footer {
                span {
                    @if !at_work.is_empty() { b { (many(at_work.len(), "agent")) " at work" } }
                    @else if let Some(at) = glance.and_then(|g| g.last) { "Last change " (day(at)) }
                    @else { (if glance.is_some() { "Nothing has landed yet" } else { "It can’t be opened" }) }
                }
                @if let Some(g) = glance.filter(|g| g.changes > 0) { span { (many(g.changes, "change")) } }
            }
        }
    }
}

/// For whoever isn't signed in, on a phone for example. The server reads the number.
pub fn sign_in() -> Page {
    let form = html! {
        form class="begin" action="/in" {
            (mark(0, "waiting", "huge", None))
            h1 { label for="code" { "Which number does your computer show?" } }
            p class="lead" { "Type knujia there, in the folder of your project." }
            input class="digits" id="code" name="code" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required autofocus;
        }
    };
    Page { title: "Knujia".into(), class: "room", own: &["first"], parts: vec![("door", form)], foot: None }
}

/// The hub begins again for it. The script waits for that, and then loads the page.
fn go_back(name: &str, copied: Option<Millis>) -> Html {
    let Some(at) = copied else { return html! { p { "It is too new to go back to anything. But your agents still have what they made: ask one of them to begin it again." } } };
    let ago = match (now() - at) / 3_600_000 {
        ..1 => "less than an hour ago".to_string(),
        1 => "an hour ago".into(),
        hours @ 2..48 => format!("{hours} hours ago"),
        hours => format!("{} days ago", hours / 24),
    };
    html! {
        p { "It can go back to how it was " (ago) ". What was done since then may have to be done again." }
        form class="plain" method="post" action={ "/p/" (name) "/back" } { button class="primary" { "Bring it back" } }
    }
}

/// For a project that can't be opened any more.
pub fn damaged(name: &str, copied: Option<Millis>) -> Page {
    let door = html! { section class="quiet" { (mark(0, "stuck", "huge", None)) h1 { (name) " can’t be opened." } div class="lead" { (go_back(name, copied)) } } };
    Page { title: "Knujia".into(), class: "room", own: &["today"], parts: vec![("door", door)], foot: None }
}

/// For what isn't there.
pub fn door(state: &str, title: &str, lead: &str) -> Page {
    Page { title: "Knujia".into(), class: "room", own: &["today"], parts: vec![("door", alone(&mark(0, state, "huge", None), &html! { h1 { (title) } }, lead))], foot: None }
}
