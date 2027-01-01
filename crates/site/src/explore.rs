//! What everybody on this hub can see: the projects that are liked the most lately come first.

use crate::heart::{give, hearts};
use crate::marks::mark;
use crate::page::{Page, alone, home};
use crate::people::me;
use knujia_hub::profile::Listed;
use maud::{Html, html};

/// Whoever isn't signed in sees how many like it.
pub fn explore(all: &[Listed], search: &str, can_give: bool) -> Page {
    let list = html! {
        @if all.is_empty() && search.trim().is_empty() { (alone(&mark(0, "reading", "huge", None), &html! { h1 { "Nothing here is public yet." } }, "Projects that their owners show to everybody will be here.")) }
        @else {
            h1 class="unseen" { "Explore" }
            form class="search" action="/explore" role="search" {
                svg viewBox="0 0 24 24" aria-hidden="true" { path d=(crate::page::LENS) {} }
                input type="search" name="q" value=(search) placeholder="Search" aria-label="Search by name, words or person" maxlength="100" autocapitalize="none" spellcheck="false" enterkeyhint="search" autofocus[search.is_empty()];
            }
            @if all.is_empty() { p class="lead none" role="status" { "Nothing public has that in its name or in what it says about itself." } }
            (list(all, can_give))
        }
    };
    Page { title: "Explore".into(), class: "wide", own: &["heart"], parts: vec![("explore", list)], foot: None }
}

pub fn list(all: &[Listed], can_give: bool) -> Html {
    html! {
        ul class="rows explore" { @for p in all { li data-key=(p.place.address()) {
            (me(&p.place.owner, "", None))
            a href=(home(&p.place)) { b { (p.place.address()) } @if !p.says.is_empty() { small { (p.says) } } }
            @if can_give { (give(&home(&p.place), p.hearts, p.is_liked)) } @else { (hearts(p.hearts)) }
        } } }
    }
}
