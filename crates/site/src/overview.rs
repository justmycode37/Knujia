//! Home: what is new and important in all projects of a person, and nothing that can wait.

use crate::marks::mark;
use crate::page::{Page, alone, count, home, lines, many, time};
use crate::pages::cards;
use crate::people::look;
use knujia_hub::people::Place as Found;
use knujia_core::ids::Ref;
use knujia_hub::view::{Mine, Wanted, Word};
use maud::{Html, html};

/// So many of each stand there. The rest is a number that leads on.
const SIX: usize = 6;

pub fn overview(all: Vec<(Option<Mine>, Found)>, who: &str) -> Page {
    let mut waits: Vec<_> = all.iter().filter_map(|(mine, found)| Some((mine.as_ref()?, found))).flat_map(|(mine, found)| mine.waits.iter().map(move |wanted| (wanted, found))).collect();
    waits.sort_by_key(|(wanted, _)| std::cmp::Reverse(wanted.at));
    // Only its owner can say who may still be in one of these, and until then nobody else gets in.
    let shut: Vec<_> = all.iter().filter(|(mine, found)| mine.is_none() || found.unsure).map(|(_, found)| found).collect();
    let lively: Vec<_> = all.iter().filter_map(|(mine, found)| Some((mine.as_ref()?, found))).filter(|(mine, _)| mine.new.changes > 0 || !mine.glance.at_work.is_empty()).collect();
    let is_calm = waits.is_empty() && shut.is_empty() && lively.is_empty();
    let whole = html! {
        h1 class=[(!is_calm).then_some("unseen")] { (if is_calm { "Nothing is new, and nothing waits for you." } else { "Home" }) }
        @if !waits.is_empty() || !shut.is_empty() {
            section {
                h2 { "Waits for you" }
                ul class="rows" {
                    @for found in &shut { li { i {} a href=(home(found)) { b { (if found.unsure { "Say who may still be in" } else { "It can’t be opened" }) } small { (name(found, who)) } } } }
                    @for (wanted, found) in waits.iter().take(SIX) {
                        li { (row(wanted, "", found, who)) }
                    }
                }
                @if waits.len() > SIX { p class="rest" { "and " (count(waits.len() - SIX)) " more" } }
            }
        }
        @for (mine, found) in lively.iter().take(SIX) { (project(mine, found, who)) }
        @if lively.len() > SIX { p class="rest" { a href="/projects" { "and " (many(lively.len() - SIX, "more project")) } } }
    };
    let mut parts = vec![("home", whole)];
    if is_calm {
        parts.push(("projects", cards(&all.into_iter().map(|(mine, found)| (mine.map(|mine| mine.glance), found)).collect::<Vec<_>>(), who)));
    }
    Page { title: "Home · Knujia".into(), class: "wide", own: &["first", "overview"], parts, foot: None }
}

/// Of so many messages one sees who said them.
pub const MOST: usize = 50;

/// What was said to somebody in any project, and work that needs their yes.
pub fn notifications(all: &[(Option<(Vec<Word>, Vec<Wanted>)>, Found)], who: &str) -> Page {
    let mut rows: Vec<(&Wanted, &str, bool, &Found)> = vec![];
    for ((words, waits), found) in all.iter().filter_map(|(has, found)| Some((has.as_ref()?, found))) {
        rows.extend(words.iter().map(|word| (&word.said, if word.is_answer { " answered you" } else { "" }, word.is_new, found)));
        rows.extend(waits.iter().filter(|wanted| !matches!(wanted.thing, Ref::Message(_))).map(|wanted| (wanted, "", true, found)));
    }
    rows.sort_by_key(|(wanted, ..)| std::cmp::Reverse(wanted.at));
    rows.truncate(MOST);
    let whole = html! {
        @if rows.is_empty() { (alone(&mark(0, "waiting", "huge", None), &html! { h1 { "Nobody has said anything to you yet." } }, &format!("When somebody writes @{who} in a chat, or answers you, it will be here."))) }
        @else {
            section {
                h1 { "Notifications" }
                ul class="rows" { @for (wanted, does, is_new, found) in rows { li class=[is_new.then_some("new")] { (row(wanted, does, found, who)) } } }
            }
        }
    };
    Page { title: "Notifications · Knujia".into(), class: "wide", own: &["overview"], parts: vec![("notifications", whole)], foot: None }
}

/// Somebody, what they want, and where that is.
fn row(wanted: &Wanted, does: &str, found: &Found, who: &str) -> Html {
    html! {
        (look(&wanted.who, "", None))
        a href={ (home(found)) "/" @if matches!(wanted.thing, Ref::Message(_)) { "chat/" } (wanted.thing) } { b { (wanted.text) } small { (wanted.who.name) (does) " · " (name(found, who)) " · " (time(wanted.at)) } }
    }
}

fn name(found: &Found, who: &str) -> String {
    if found.owner == who { found.name.clone() } else { found.address() }
}

fn project(mine: &Mine, found: &Found, who: &str) -> Html {
    let (base, at_work) = (home(found), &mine.glance.at_work);
    html! {
        section class="news" {
            header {
                h2 { a href=(base) { (name(found, who)) } }
                @if !at_work.is_empty() { a class="busy" href=(base) { @for face in at_work.iter().take(SIX) { (look(face, "", None)) } small { (many(at_work.len(), "agent")) " at work" } } }
            }
            @if mine.new.changes > 0 {
                ul class="rows" { @for c in &mine.newest { li { (look(&c.who, "", None)) a href={ (base) "/" (c.id) } { b { (c.title) } small { (c.who.name) " · " (time(c.at)) } } } } }
                p class="sum" { a href=(base) { (many(mine.new.changes as usize, "new change")) } " " (lines(mine.new.added, mine.new.removed)) }
            }
        }
    }
}
