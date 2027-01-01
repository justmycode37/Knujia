//! The pages: what a person can look at, drawn from what `view.rs` found out.

use crate::about::about;
use crate::change::{change, handed};
use crate::chat;
use crate::code::code;
use crate::coming;
use crate::days;
use crate::made::for_the_team;
use crate::marks::mark;
use crate::page::{Page, alone, count, day, home, lines, many, time};
use crate::people::look;
use crate::proof::stage;
use crate::task::task;
use crate::team::team;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, MessageId, Ref, parse_ref};
use knujia_core::reply::written_out;
use knujia_core::time::{Millis, now, zone};
use knujia_hub::people::{Place as Found, Role};
use knujia_hub::show::Visit;
use knujia_hub::view::about::is_document;
use knujia_hub::view::task::Purpose;
use knujia_hub::view::{Done, Face, Glance, Landed, Since, Team, ToDo, Today};
use knujia_hub::{Caller, Project};
use maud::{Html, html};

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Today,
    /// The newest, or where one message is.
    Chat(Option<MessageId>),
    /// One of the things that a message points at.
    Pointed(MessageId, usize),
    /// Messages folded together, with an address of their own for whoever has no script.
    Fold(MessageId, MessageId),
    Team,
    /// One of its documents. Nothing is the README.
    About(String),
    /// A change, a task, or somebody's work, unless only the code has something of that name, such as `s3`.
    Thing(Ref, String),
    /// A place in the code, as `show` takes it.
    Code(String),
}

impl Place {
    /// Reads what follows the project in an address.
    pub fn read(path: &str) -> Place {
        // Whatever ends with a slash is a folder, and it can have the name of a page.
        if path.ends_with('/') && !path.trim_matches('/').is_empty() {
            return Place::Code(path.trim_matches('/').into());
        }
        match path.trim_matches('/') {
            "" => Place::Today,
            "chat" => Place::Chat(None),
            "team" => Place::Team,
            "about" => Place::About(String::new()),
            path if path.starts_with("about/") => Place::About(path["about/".len()..].into()),
            path if let Some((id, n)) = pointed(path) => Place::Pointed(id, n),
            path if let Some((from, to)) = path.strip_prefix("chat/").and_then(|both| both.split_once('-'))
                && let (Some(Ref::Message(from)), Some(Ref::Message(to))) = (parse_ref(from), parse_ref(to)) && from <= to => Place::Fold(from, to),
            // Agents are in the team, and a range ends with its last change.
            path if path.starts_with('@') && !path.contains('/') => Place::Team,
            path if let Some(last) = last(path) => last,
            path if let Some(at) = path.strip_prefix("chat:").and_then(|at| at.parse().ok()) => Place::Chat(Some(MessageId(at))),
            // What a change did to one file stands on its page.
            path if let Some((id, _)) = path.split_once('/') && let Some(change @ Ref::Change(_)) = parse_ref(id) => Place::Thing(change, path.into()),
            path => match parse_ref(path.strip_prefix("chat/").unwrap_or(path)) {
                Some(Ref::Message(id)) => Place::Chat(Some(id)),
                Some(thing) => Place::Thing(thing, path.into()),
                None => Place::Code(path.into()),
            },
        }
    }

    /// The page that it lies below. Those that the bar leads to lie below none.
    pub fn up(&self, base: &str) -> Option<(String, String)> {
        let today = (base.to_string(), "Today".to_string());
        match self {
            Place::Today | Place::Team | Place::Chat(_) => None,
            Place::About(path) => (!path.is_empty()).then(|| about_it(base)),
            Place::Fold(message, _) | Place::Pointed(message, _) => Some((format!("{base}/chat/{message}"), "Chat".into())),
            Place::Thing(..) => Some(today),
            Place::Code(path) => Some(path.rsplit_once('/').map_or(today, |(folder, _)| (Visit::address(base, &format!("{folder}/")), written_out(&format!("{folder}/"))))),
        }
    }

    /// Its word in the bar.
    pub fn word(&self) -> &'static str {
        match self {
            Place::Today | Place::Thing(..) => "",
            // It belongs to none of them.
            Place::Code(_) => "code",
            Place::Chat(_) | Place::Fold(..) | Place::Pointed(..) => "chat",
            Place::Team => "team",
            Place::About(_) => "about",
        }
    }
}

/// What its owner does with a project as a whole begins there, and so do its documents.
pub fn about_it(base: &str) -> (String, String) {
    (format!("{base}/about"), "About".into())
}

/// "chat/M7/2" is the third of the things that M7 points at.
fn pointed(path: &str) -> Option<(MessageId, usize)> {
    let (message, n) = path.strip_prefix("chat/")?.split_once('/')?;
    Some((message.parse().ok()?, n.parse().ok()?))
}

/// The newest of `C1..C7`. Without an end that is whatever has landed last.
fn last(path: &str) -> Option<Place> {
    let (from, to) = path.split_once("..")?;
    let Some(Ref::Change(from)) = parse_ref(from) else { return None };
    match parse_ref(to) {
        Some(Ref::Change(to)) => Some(Place::Thing(Ref::Change(from.max(to)), path.into())),
        None if to.is_empty() => Some(Place::Today),
        _ => None,
    }
}

/// So many stand next to each other.
const SIX: usize = 6;
/// Of a crowd one sees so many. The rest is a number, unless it is a single one.
fn seen(all: usize) -> usize {
    if all == 41 { 41 } else { 40 }
}

pub fn page(project: &Project, found: &Found, who: &Caller, place: &Place, since: Millis, for_others: bool) -> Result<Page> {
    let base = home(found);
    let visit = Visit { who, base: &base, since: found.begins() };
    match place {
        Place::Today => today(project, found, &base, since, for_others),
        Place::Chat(at) => chat::page(project, &base, &who.name, *at),
        Place::Pointed(id, n) => chat::pointed(project, &base, *id, *n),
        Place::Fold(from, to) => chat::fold_page(project, &base, &who.name, *from, *to),
        Place::Team => Ok(Page { title: format!("Team · {}", project.name), class: "wide", own: &["numbers", "days", "today", "made", "team", "door"], parts: vec![("team", team(found, &who.name, &project.members()?, project.flow()?.as_ref()))], foot: None }),
        Place::About(path) => {
            let whole = format!("about/{path}");
            // A document is drawn. Anything else is there only if a folder has that name.
            if !is_document(path) && project.has(&whole)? { code(project, &visit, &whole) } else { about(project, &base, path, found.begins(), (found.role != Role::Outside).then(|| for_the_team(found, for_others))) }
        }
        Place::Thing(id, what) => thing(project, &base, &who.name, id).or_else(|e| if e.status == 404 { code(project, &visit, what) } else { Err(e) }),
        Place::Code(what) => code(project, &visit, what),
    }
}

fn thing(project: &Project, base: &str, who: &str, id: &Ref) -> Result<Page> {
    match project.is_for(id)? {
        Purpose::Change(id) => change(project, base, who, id),
        Purpose::Handed(id) => handed(project, base, who, id),
        Purpose::Task(id) => task(project, base, who, id),
    }
}

/// Somebody, and what there is to say about them.
pub fn row(face: &Face, does: &str, changes: usize) -> Html {
    html! { li data-key=(face.name) { (look(face, "", None)) p { b { (face.name) } @if !does.is_empty() { small { (does) } } } @if changes > 0 { small { (count(changes)) span class="unseen" { (if changes == 1 { " change" } else { " changes" }) } } } } }
}

// --- Today ---

fn today(project: &Project, found: &Found, base: &str, since: Millis, for_others: bool) -> Result<Page> {
    let (t, team) = (project.today(since)?, project.team()?);
    let is_empty = t.done.is_empty() && team.at_work.is_empty() && team.free.is_empty();
    Ok(Page {
        title: format!("Today · {}", project.name),
        class: "wide",
        own: if is_empty { &["first", "today", "door"] } else { &["today", "change", "days", "numbers", "door"] },
        parts: vec![
            ("trouble", html! {
                // What only the owner of this computer can do something about. It goes away by itself.
                @if project.is_damaged() { div class="notice" { p { "Something in " (project.name) " is damaged." } (go_back(base, project.copied())) } }
                @else if let Some(trouble) = project.trouble() { p class="notice" role="status" { (trouble) } }
            }),
            ("pace", html! { @if !t.done.is_empty() { h1 class="unseen" { "Today" } } (days::pace(base, &project.pace(now(), zone(now()))?)) }),
            ("work", at_work(&team, &t.waiting)),
            ("news", if is_empty { coming::agents(found, for_others) } else if t.done.is_empty() { quiet(&team) } else { news(base, &t) }),
        ],
        foot: None,
    })
}

/// However many there are, what has landed stays on the first screen.
fn at_work(team: &Team, waiting: &[ToDo]) -> Html {
    let shown = seen(waiting.len()).min(waiting.len());
    html! {
        @if !team.at_work.is_empty() || !waiting.is_empty() {
            section {
                @if !team.at_work.is_empty() {
                    h2 { "At work" }
                    (some_of(&team.at_work.iter().rev().map(|w| row(&w.face, &w.does, 0)).collect::<Vec<_>>(), SIX, ""))
                }
                @if !waiting.is_empty() { details class="rest" data-key="waiting" {
                    summary { (many(waiting.len(), "thing")) (if waiting.len() == 1 { " waits" } else { " wait" }) " for somebody" }
                    ul class="rows" { @for t in &waiting[..shown] { li { (look(&t.who, "", None)) p { b { (t.title) } small { (t.who.name) " · " (time(t.at)) } } } } }
                    (rest(waiting.len()))
                } }
            }
        }
    }
}

/// The first of them, and the others when somebody wants to see them. `whose` tells one such list of a
/// page from another.
pub fn some_of(rows: &[Html], few: usize, whose: &str) -> Html {
    let few = if rows.len() == few + 1 { few + 1 } else { few.min(rows.len()) };
    let shown = &rows[..rows.len().min(seen(rows.len()))];
    html! {
        ul class="rows two" { @for row in &rows[..few] { (row) } }
        @if rows.len() > few { details class="rest" data-key={ "rest " (whose) } {
            summary { (count(rows.len() - few)) " more" }
            ul class="rows two" { @for row in &shown[few..] { (row) } }
            (rest(rows.len()))
        } }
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
    let (newest, all) = (&d.changes[0], d.sum.changes as usize);
    let mut names: Vec<&str> = vec![];
    d.changes.iter().for_each(|c| if !names.contains(&&*c.who.name) { names.push(&c.who.name) });
    let link = |c: &Landed| format!("{base}/{}", c.id);
    let card = d.changes.iter().find(|c| shown.contains(&c.id));
    html! {
        li data-key=(newest.id) {
            (look(&newest.who, "", None))
            div {
                @if all == 1 { a href=(link(newest)) { b { (d.title) } small { (newest.who.name) " · " (time(newest.at)) } } }
                @else { details {
                    summary { b { (d.title) } small { (some(&names)) " · " (many(all, "change")) " · " (time(newest.at)) } }
                    ol { @for c in &d.changes { li { a href=(link(c)) { (c.title) } } } @if all > d.changes.len() { li class="rest" { "and " (count(all - d.changes.len())) " more" } } }
                } }
                @if let Some(c) = card { a class="card" href=(link(c)) aria-label=(c.title) { (stage(base, c, true)) } }
            }
            (lines(d.sum.added, d.sum.removed))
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

// --- Outside of a project ---

/// Whoever is at work in a project stands on it.
pub fn projects(all: &[(Option<Glance>, Found)], who: &str) -> Page {
    Page { title: "Projects · Knujia".into(), class: "wide", own: &["first"], parts: vec![("projects", html! { p class="add" { a class="rest" href="/new/github" { "Bring one from GitHub" } " " a class="primary" href="/new" { "New project" } } (cards(all, who)) })], foot: None }
}

pub fn cards(all: &[(Option<Glance>, Found)], who: &str) -> Html {
    html! {
        h1 class="unseen" { "Your projects" }
        ul class="projects" { @for (glance, found) in all { li { (project(glance.as_ref(), found, who)) } } }
    }
}

fn project(glance: Option<&Glance>, found: &Found, who: &str) -> Html {
    let at_work = glance.map_or(&[][..], |g| &g.at_work);
    html! {
        a class="project" href=(home(found)) {
            @if !at_work.is_empty() { span class="cast" { @for face in at_work.iter().take(SIX) { (look(face, "stands", None)) } } }
            h2 { @if found.owner != who { (found.owner) "/" } (found.name) }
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

/// For whoever isn't signed in. Another computer and a phone have a number instead, and the server reads it.
pub fn sign_in(program: &str) -> Page {
    let whole = html! {
        section class="begin" {
            (mark(0, "waiting", "huge", None))
            h1 { "Sign in to Knujia" }
            p class="lead" { "Paste this into a terminal, and your projects open here." }
            p class="line" { code { (program) " open" } }
            button class="primary" data-copy { "Copy" }
            details {
                summary { "I have a number" }
                form action="/in" {
                    input class="digits" name="code" aria-label="The number" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required;
                }
            }
        }
    };
    Page { title: "Knujia".into(), class: "room", own: &["first", "door"], parts: vec![("door", whole)], foot: None }
}

/// The hub begins again for it. The script waits for that, and then loads the page.
fn go_back(base: &str, copied: Option<Millis>) -> Html {
    let Some(at) = copied else { return html! { p { "It is too new to go back to anything. But your agents still have what they made: ask one of them to begin it again." } } };
    let ago = match (now() - at) / 3_600_000 {
        ..1 => "less than an hour ago".to_string(),
        1 => "an hour ago".into(),
        hours @ 2..48 => format!("{hours} hours ago"),
        hours => format!("{} days ago", hours / 24),
    };
    html! {
        p { "It can go back to how it was " (ago) ". What was done since then may have to be done again." }
        form class="plain" method="post" action={ (base) "/back" } data-touch { button class="primary" { "Bring it back" } }
    }
}

/// For a project that can't be opened any more.
pub fn damaged(found: &Found, copied: Option<Millis>) -> Page {
    let door = html! { section class="quiet" { (mark(0, "stuck", "huge", None)) h1 { (found.name) " can’t be opened." } div class="lead" { (go_back(&home(found), copied)) } } };
    Page { title: "Knujia".into(), class: "room", own: &["today", "door"], parts: vec![("door", door)], foot: None }
}

/// Whoever is new. A hub on the internet has an address, and their computer doesn't know it before it is connected.
pub fn no_projects(address: Option<&str>, has_computer: bool) -> Page {
    let whole = html! {
        section class=(if address.is_some() && has_computer { "begin" } else { "quiet" }) data-waits[address.is_some()] {
            (mark(0, "waiting", "huge", None))
            h1 { "There is no project yet." }
            @match address {
                Some(address) if has_computer => {
                    p class="lead" { "Your computer is connected. Type this there, in the folder of your project, or give it to your agent." }
                    p class="line" { code { "~/.knujia/bin/knujia init " span { "--hub" } " " (address) } }
                    button class="primary" data-copy { "Copy" }
                    p { a href="/in" { "Connect another computer" } }
                }
                Some(_) => { p class="lead" { "Connect the computer with your files." } a class="primary" href="/in" { "Connect a computer" } }
                None => p class="lead" { "Type " code { "~/.knujia/bin/knujia init" } " in a folder, and it is one." },
            }
            a class=(if address.is_some() { "rest" } else { "primary" }) href="/new" { "New project" }
            p { a href="/new/github" { "Bring one from GitHub" } }
        }
    };
    Page { title: "Knujia".into(), class: "room", own: &["today", "first", "door"], parts: vec![("door", whole)], foot: None }
}

/// For what isn't there.
pub fn door(state: &str, title: &str, lead: &str) -> Page {
    Page { title: "Knujia".into(), class: "room", own: &["today"], parts: vec![("door", alone(&mark(0, state, "huge", None), &html! { h1 { (title) } }, lead))], foot: None }
}
