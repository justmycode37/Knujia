//! A project becomes public. Its owner reads first what everybody will see.

use crate::days::inside;
use crate::page::{Page, count, home, many};
use crate::pages::some;
use knujia_core::Hash;
use knujia_core::reply::written_out;
use knujia_core::time::{day, now};
use knujia_hub::people::Place;
use knujia_hub::public::{Ahead, Odd, What};
use maud::{Html, html};

/// So much of what is odd stands there. Whoever has more has another question first.
const SHOWN: usize = 30;

/// `seen` is where the project was when they read this before.
pub fn ahead(place: &Place, team: &[String], a: &Ahead, with_past: bool, seen: Option<Hash>, zone: i64) -> Page {
    let base = home(place);
    let (changes, since) = (a.past.0, inside(day(a.past.1, zone), day(now(), zone)));
    let content = if let Some(begin) = place.since {
        html! {
            header { h1 { "Everybody can see " (place.name) "." } p class="lead" { @if begin.0 > 0 { "They see it as it was at " a href={ (base) "/" (begin) } { (begin) } ", and what has landed since." } @else { "They see all of it, from its first change on." } } }
            form method="post" action={ (base) "/private" } {
                button class="primary" { "Only for the team again" }
                p class="lead" { "Whoever has a copy keeps it." }
            }
        }
    } else {
        html! {
            header { h1 { "Show " (place.name) " to everybody?" } p class="lead" { "Then everybody can open " b { (place.address()) } ", also without an account, and take a copy." } }
            @if seen.is_some_and(|seen| seen != a.at) { p class="trouble" role="alert" { "Something has landed since you have read this, so nobody else sees it yet. This is how it is now." } }
            section {
                h2 { "What they will see" }
                ul class="seen" {
                    li { "All it has now: " (many(a.files, "file")) }
                    @if with_past { li { "All that landed before: " (many(changes, "change")) " since " (since) ", each with its why and with what was in the files then" } }
                    li { "Everything that lands from now on, with its why, its lines and who made it" }
                    li { "Who is in it: " (some(team)) }
                }
                p class="lead" { "The chat, the tasks and what is still in line stay with the team." }
                @if changes > 1 { p {
                    @if with_past { a href="?" { "Leave out what was before" } } @else { a href="?past=true" { "Show also what was before: " (many(changes, "change")) " since " (since) } }
                } }
            }
            section {
                @if !a.odd.is_empty() { h2 { "Is this meant for everybody?" } ul class="odd" { @for odd in a.odd.iter().take(SHOWN) { (row(&base, odd)) } } }
                @if a.odd.len() > SHOWN { p class="rest" { "and " (count(a.odd.len() - SHOWN)) " more" } }
                @if a.is_too_much { h2 { "Not all of it was looked through" } p class="lead" { "It is too large for that. There can be keys and addresses in it that nobody has noticed." } }
                @else if a.odd.is_empty() { p { "Nothing in its texts looks like a key or somebody’s address." } }
            }
            form method="post" action={ (base) "/public" } data-touch {
                input type="hidden" name="past" value=(with_past);
                input type="hidden" name="seen" value=(a.at);
                @if let Some(licence) = &a.licence {
                    p { "What others may do with it stands in " b { (licence) } "." }
                } @else {
                    fieldset class="choice" {
                        legend { "What may others do with it?" }
                        (choice("mit", "Use it as they like", "They only have to say whose it was. (MIT)"))
                        (choice("agpl", "Use it, and show what they change", "What somebody makes of it stays open for everybody too. (AGPL)"))
                        (choice("nothing", "Only look", "Everybody can read it and learn from it, and all of it stays yours. If you aren’t sure, take this one: you can allow more later, but never less."))
                    }
                }
                button class="primary" { "Show it to everybody" }
            }
        }
    };
    Page { title: format!("Public · {}", place.name), class: "wide", own: &["public", "door"], parts: vec![("public", html! { article class="public" { (content) } })], foot: None }
}

fn choice(value: &str, title: &str, says: &str) -> Html {
    html! { label { input type="radio" name="licence" value=(value) required; span { b { (title) } small { (says) } } } }
}

fn row(base: &str, odd: &Odd) -> Html {
    html! {
        li {
            b { @match &odd.what {
                What::Key(whose) => { "A key of " (whose) },
                What::Secret => "A file with secrets",
                What::Address(address) => (address),
            } }
            small {
                @if odd.path.is_empty() { "In the words" } @else { (written_out(&odd.path)) @if odd.line > 0 { ", line " (odd.line) } }
                @if let Some(id) = odd.change { " of " a href={ (base) "/" (id) } { (id) } }
                @if odd.others > 0 { ", and in " (many(odd.others, "other place")) }
            }
        }
    }
}
