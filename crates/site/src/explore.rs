//! What everybody on this hub can see: the projects that are liked the most lately come first.

use crate::heart::{give, hearts};
use crate::marks::mark;
use crate::page::{Page, alone, home};
use crate::people::me;
use knujia_hub::profile::Listed;
use maud::{Html, html};

/// Whoever isn't signed in sees how many like it.
pub fn explore(all: &[Listed], can_give: bool) -> Page {
    let list = html! {
        @if all.is_empty() { (alone(&mark(0, "reading", "huge", None), &html! { h1 { "Nothing here is public yet." } }, "Projects that their owners show to everybody will be here.")) }
        @else {
            h1 class="unseen" { "Explore" }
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
