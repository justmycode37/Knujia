//! Home: what needs a person in any of their projects, what has landed there, and where most happens.

use crate::made::row as crowd;
use crate::marks::mark;
use crate::page::{Page, alone, count, home, lines, many, short, time};
use crate::people::look;
use knujia_core::ids::Ref;
use knujia_core::time::{Millis, now, zone};
use knujia_hub::people::Place as Found;
use knujia_hub::view::{Face, Landed, Lately, Mine, Wanted, Why, Word, clock};
use maud::{Html, html};
use std::cmp::Reverse;
use std::collections::HashMap;

/// So many of each fit on one screen. The rest is one press away.
const NEEDS: usize = 3;
const PROJECTS: usize = 5;
const AGENTS: usize = 3;
/// Whoever did it in the last hours: so many people, and so many agents.
const PEOPLE: usize = 3;
const DOERS: usize = 5;
/// So many squares stand on each other at most.
const HIGH: usize = 5;
const HOUR: Millis = 3_600_000;
pub const LANDED: usize = 8;
pub const MORE: usize = 10;
/// Of very many nobody reads more.
const MOST: usize = 50;
pub const MOST_SHOWN: usize = 200;

type Mines = [(Option<Mine>, Found)];

/// `shown` is how many of the changes. The greeting is no part that the hub sends again, because Kiwi talks there.
pub fn overview(all: &Mines, who: &str, kiwi: Option<Html>, is_asked: bool, shown: usize) -> Page {
    let mut parts = Vec::with_capacity(5);
    parts.push(("hello", hello(who, kiwi)));
    parts.extend(live_parts(all, who, is_asked, shown));
    Page { title: "Home · Knujia".into(), class: "wide", own: &["today", "numbers", "document", "kiwi", "overview"], parts, foot: None }
}

/// The live parts of Home (excluding the Kiwi greeting, which only renders on page load).
pub(crate) fn live_parts(all: &Mines, who: &str, is_asked: bool, shown: usize) -> Vec<(&'static str, Html)> {
    let needs = needs(all, who, is_asked);
    let is_calm = needs.is_none();
    vec![("needs", needs.unwrap_or_default()), ("since", since(all)), ("lively", projects(all, who)), ("activity", landed(all, who, is_calm, shown))]
}

/// The script says it by the clock of whoever looks.
fn hello(who: &str, kiwi: Option<Html>) -> Html {
    let word = match clock(now()).0 {
        5..12 => "morning",
        12..18 => "afternoon",
        _ => "evening",
    };
    html! { header { (mark(0, "", "huge", None)) h1 { "Good " span class="daytime" { (word) } ", " (who) } @if let Some(kiwi) = kiwi { (kiwi) } } }
}

/// Those that can be opened.
fn open(all: &Mines) -> impl Iterator<Item = (&Mine, &Found)> {
    all.iter().filter_map(|(mine, found)| Some((mine.as_ref()?, found)))
}

/// When the first of the last 24 hours began, on the clock of whoever looks. Today can't have begun before that.
pub fn a_day_ago() -> Millis {
    let zone = zone(now());
    ((now() + zone).div_euclid(HOUR) - 23) * HOUR - zone
}

fn midnight() -> Millis {
    let zone = zone(now());
    (now() + zone).div_euclid(24 * HOUR) * 24 * HOUR - zone
}

// --- What needs them ---

fn needs(all: &Mines, who: &str, is_asked: bool) -> Option<Html> {
    let plain = |to: &str, title: &str, small: &str| html! { li data-key=(to) { (mark(0, "stuck", "", None)) a href=(to) { b { (title) } small { (small) } } a class="does" href=(to) { "Look" } } };
    let mut rows = vec![];
    if is_asked {
        rows.push(plain("/account", "Your account has a new passkey. Was that you?", "If not, throw it out there"));
    }
    // Only its owner can say who may still be in one of these, and until then nobody else gets in.
    for (_, found) in all.iter().filter(|(mine, found)| mine.is_none() || found.unsure) {
        rows.push(plain(&home(found), if found.unsure { "Say who may still be in" } else { "It can’t be opened" }, &name(found, who)));
    }
    let mut waits: Vec<_> = open(all).flat_map(|(mine, found)| mine.waits.iter().map(move |wanted| (wanted, found))).collect();
    waits.sort_by_key(|(wanted, _)| wanted.at);
    rows.extend(waits.iter().map(|(wanted, found)| need(wanted, found, who)));
    let (shown, more) = rows.split_at(rows.len().min(NEEDS));
    (!rows.is_empty()).then(|| html! {
        section {
            header { h2 { "Needs you" } }
            ul class="needs" { @for row in shown { (row) } }
            @if !more.is_empty() { details class="rest" data-key="more needs" {
                summary { (count(more.len())) " more" }
                ul class="needs" { @for row in more.iter().take(MOST) { (row) } }
                @if more.len() > MOST { p class="rest" { "and " (count(more.len() - MOST)) " more" } }
            } }
        }
    })
}

/// A question is answered where it stands. Everything else is looked at first.
fn need(wanted: &Wanted, found: &Found, who: &str) -> Html {
    let to = address(wanted, found);
    let what = match wanted.why {
        Why::Asks => " asks",
        Why::Yes => " needs your yes",
        Why::Stuck => " didn’t get it onto trunk",
    };
    html! {
        li data-key=(to) {
            (look(&wanted.who, "", None))
            a href=(to) { b { (wanted.text) } small { (wanted.who.name) (what) " · " (name(found, who)) " · " (short(wanted.at)) } }
            @if wanted.why == Why::Asks {
                form class="reply" method="post" action={ (home(found)) "/say" } {
                    input type="hidden" name="to" value=(wanted.thing);
                    input name="text" aria-label={ "Your answer to " (wanted.who.name) } placeholder="Your answer" autocomplete="off" maxlength="4000" required;
                    button class="does" { "Answer" }
                }
            } @else { a class="does" href=(to) { "Look" } }
        }
    }
}

// --- What has landed, and where ---

/// The last 24 hours, one pile for each, and who it was. The script says of a pile what it is.
fn since(all: &Mines) -> Html {
    let begins = a_day_ago();
    let mut hours = [0_usize; 24];
    let (mut people, mut agents): (HashMap<&str, (Face, i64)>, HashMap<(i64, &str), (Face, i64)>) = (HashMap::new(), HashMap::new());
    let (mut added, mut removed) = (0, 0);
    for (c, found) in open(all).flat_map(|(mine, found)| mine.lately.iter().map(move |c| (c, found))) {
        // One that is ahead of our clock belongs to this hour.
        hours[((c.at - begins) / HOUR).clamp(0, 23) as usize] += 1;
        (added, removed) = (added + c.lines.0, removed + c.lines.1);
        if let Some(person) = &c.person {
            if let Some(entry) = people.get_mut(person.as_str()) {
                entry.1 += 1;
            } else {
                people.insert(person.as_str(), (Face { name: person.clone(), n: None, mood: c.who.mood }, 1));
            }
        }
        // In another project somebody else has the same name.
        if c.who.n.is_some() {
            if let Some(entry) = agents.get_mut(&(found.id, c.who.name.as_str())) {
                entry.1 += 1;
            } else {
                agents.insert((found.id, c.who.name.as_str()), (c.who.clone(), 1));
            }
        }
    }
    let changes = hours.iter().sum();
    let each = hours.iter().max().map_or(1, |most| most.div_ceil(HIGH).max(1));
    html! { @if changes > 0 { section {
        header { h2 { "Last 24 hours" } }
        div class="hours" aria-hidden="true" { @for (at, n) in (begins..).step_by(HOUR as usize).zip(hours) { span data-at=(at) data-says=(many(n, "change")) { @for _ in 0..n.div_ceil(each) { i {} } } } }
        div class="by" aria-hidden="true" { span class="pile" { (crowd(&most_first(people), PEOPLE, PEOPLE, true)) } span class="pile" { (crowd(&most_first(agents), DOERS, DOERS, true)) } }
        small class="sum" { span { (many(changes, "change")) } " " (lines(added, removed)) }
    } } }
}

fn most_first<K>(all: HashMap<K, (Face, i64)>) -> Vec<(Face, i64)> {
    let mut all: Vec<_> = all.into_values().collect();
    all.sort_by(|(a, n), (b, m)| m.cmp(n).then_with(|| (&a.name, a.n).cmp(&(&b.name, b.n))));
    all
}

fn landed(all: &Mines, who: &str, is_calm: bool, shown: usize) -> Html {
    let mut newest: Vec<_> = open(all).flat_map(|(mine, found)| mine.newest.iter().map(move |c| (c, found))).collect();
    newest.sort_by_key(|(c, _)| Reverse(c.at));
    let to = |c: &Landed, found: &Found| format!("{}/{}", home(found), c.id);
    let next = newest.get(shown).filter(|_| shown < MOST_SHOWN);
    html! {
        section {
            header { h2 { "Activity" } @if is_calm { small { "Nothing needs you" } } }
            @if newest.is_empty() { p class="lead" { "What your agents finish will be here." } }
            ul class={ "landed" @if next.is_some() { " fades" } } { @for (c, found) in newest.iter().take(shown) {
                @let to = to(c, found);
                li id=(to) data-key=(to) { a href=(to) { (look(&c.who, "", None)) b { (c.title) } small { (name(found, who)) } small { (short(c.at)) } } }
            } }
            @if let Some((c, found)) = next { a class="more" href={ "/?shown=" ((shown + MORE).min(MOST_SHOWN)) "#" (to(c, found)) } { "More" } }
        }
    }
}

pub fn today(mine: &Mine) -> impl Iterator<Item = &Lately> {
    let midnight = midnight();
    mine.lately.iter().filter(move |c| c.at >= midnight)
}

fn projects(all: &Mines, who: &str) -> Html {
    html! {
        section {
            header { h2 { a href="/projects" { "Projects" } } a class="plus" href="/new" aria-label="A new project" { svg viewBox="0 0 24 24" aria-hidden="true" { path d="M12 5v14M5 12h14" {} } } }
            ul { @for (mine, found) in open(all).take(PROJECTS) { (project(mine, found, who)) } }
        }
    }
}

fn project(mine: &Mine, found: &Found, who: &str) -> Html {
    let (changes, added, removed) = today(mine).fold((0, 0, 0), |sum, c| (sum.0 + 1, sum.1 + c.lines.0, sum.2 + c.lines.1));
    html! {
        li data-key=(home(found)) { a href=(home(found)) {
            span { b { (name(found, who)) } small {
                @if changes == 0 { "Nothing today" } @else { (count(changes)) " today " (lines(added, removed)) }
                @if mine.fails { " · " span class="removed" { "Tests fail" } }
            } }
            span class="pile" {
                @for worker in mine.at_work.iter().take(AGENTS) { (look(&worker.face, "", None)) }
                @if mine.at_work.len() > AGENTS { small { "+" (count(mine.at_work.len() - AGENTS)) } }
                @if !mine.at_work.is_empty() { span class="unseen" { (many(mine.at_work.len(), "agent")) " at work" } }
            }
        } }
    }
}

// --- Notifications ---

/// What was said to somebody in any project, and work that needs their yes.
pub fn notifications(all: &[(Option<(Vec<Word>, Vec<Wanted>)>, Found)], who: &str, shown: usize) -> Page {
    let mut rows: Vec<(&Wanted, &str, bool, &Found)> = vec![];
    for ((words, waits), found) in all.iter().filter_map(|(has, found)| Some((has.as_ref()?, found))) {
        rows.extend(words.iter().map(|word| (&word.said, if word.is_answer { " answered you" } else { "" }, word.is_new, found)));
        // That waits for a yes, and reading it is none.
        rows.extend(waits.iter().map(|wanted| (wanted, " needs your yes", false, found)));
    }
    rows.sort_by_key(|(wanted, ..)| Reverse(wanted.at));
    let next = rows.get(shown).filter(|_| shown < MOST_SHOWN);
    let whole = html! {
        @if rows.is_empty() { (alone(&mark(0, "waiting", "huge", None), &html! { h1 { "Nobody has said anything to you yet." } }, &format!("When somebody writes @{who} in a chat, or answers you, it will be here."))) }
        @else {
            section {
                header {
                    h1 { "Notifications" }
                    @if rows.iter().any(|(_, _, is_new, _)| *is_new) { form method="post" action="/notifications" { button class="quiet-link" { "Mark all as read" } } }
                }
                ul class={ "rows" @if next.is_some() { " fades" } } { @for (wanted, does, is_new, found) in rows.iter().take(shown) {
                    @let to = address(wanted, found);
                    li id=(to) data-key=(to) class=[is_new.then_some("new")] { (row(wanted, does, found, who)) }
                } }
                @if let Some((wanted, .., found)) = next { a class="more" href={ "/notifications?shown=" ((shown + MORE).min(MOST_SHOWN)) "#" (address(wanted, found)) } { "More" } }
            }
        }
    };
    Page { title: "Notifications · Knujia".into(), class: "wide", own: &["overview"], parts: vec![("notifications", whole)], foot: None }
}

/// Somebody, what they want, and where that is.
fn row(wanted: &Wanted, does: &str, found: &Found, who: &str) -> Html {
    html! {
        (look(&wanted.who, "", None))
        a href=(address(wanted, found)) { b { (wanted.text) } small { (wanted.who.name) (does) " · " (name(found, who)) " · " (time(wanted.at)) } }
    }
}

fn address(wanted: &Wanted, found: &Found) -> String {
    format!("{}/{}{}", home(found), if matches!(wanted.thing, Ref::Message(_)) { "chat/" } else { "" }, wanted.thing)
}

fn name(found: &Found, who: &str) -> String {
    if found.owner == who { found.name.clone() } else { found.address() }
}
