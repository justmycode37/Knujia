//! The frame around every page, and what several of them have in common.

use crate::assets::{LOGO, asset};
use crate::marks::favicon;
use knujia_core::Hash;
use knujia_core::time::{Millis, now};
use knujia_hub::view::clock;
use maud::{DOCTYPE, Html, html};

/// A page, before it is put into its frame.
pub struct Page {
    pub title: String,
    /// The layout: wide or room.
    pub class: &'static str,
    /// The names of its own CSS and scripts.
    pub own: &'static [&'static str],
    /// What can change while somebody looks at it, by name. Each is replaced on its own.
    pub parts: Vec<(&'static str, Html)>,
    /// What stays below them.
    pub foot: Option<Html>,
}

/// Where in a project a page is.
pub struct At<'a> {
    pub project: &'a str,
    /// "", "team", or nothing for a page that has no bar.
    pub place: Option<&'a str>,
    /// Where changes come from.
    pub live: Option<String>,
}

pub fn frame(page: &Page, at: &At) -> Html {
    let own = |kind: &str| page.own.iter().filter_map(|name| asset(&format!("{name}.{kind}"))).collect::<Vec<_>>();
    let base = format!("/p/{}", at.project);
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
                title { (page.title) }
                link rel="icon" href="/favicon.svg";
                link rel="apple-touch-icon" href="/icon.png";
                @for file in ["style.css", "marks.css"].iter().filter_map(|name| asset(name)).chain(own("css")) { link rel="stylesheet" href=(file); }
                @for file in ["marks.js", "site.js"].iter().filter_map(|name| asset(name)).chain(own("js")) { script src=(file) defer {} }
            }
            body data-live=[&at.live] {
                a class="skip" href="#main" { "Skip to the page" }
                div class="home" {
                    // Where a project's name stands beside it, the icon is enough.
                    a href="/" aria-label="Your projects" { (Html::from_already_escaped(if at.project.is_empty() { LOGO } else { favicon() }.into())) }
                    @if !at.project.is_empty() { a class="name" href=(base) { (at.project) } }
                }
                @if let Some(place) = at.place {
                    header class="top" {
                        nav class="glass places" aria-label="Places" {
                            @for (to, word) in [("", "Today"), ("chat", "Chat"), ("team", "Team"), ("about", "About")] {
                                a href={ (base) @if !to.is_empty() { "/" (to) } } aria-current=[(place == to).then_some("page")] { (word) }
                            }
                        }
                    }
                }
                main id="main" class=(page.class) {
                    @for (name, html) in &page.parts { (part(name, html)) }
                }
                @if let Some(foot) = &page.foot { (foot) }
            }
        }
    }
}

/// A part of a page that can be replaced. Its version tells whether it has to be.
pub fn part(name: &str, html: &Html) -> Html {
    html! { div class="part" id=(name) data-v=(&version(html)) { (html) } }
}

pub fn version(html: &Html) -> String {
    Hash::of(html.clone().into_string().as_bytes()).to_string()[..12].into()
}

/// Something by itself, a character for example: large, and what there is to say about it.
pub fn alone(figure: &Html, title: &Html, lead: &str) -> Html {
    html! { section class="quiet" { (figure) (title) @if !lead.is_empty() { p class="lead" { (lead) } } } }
}

/// "1,234".
pub fn count(n: usize) -> String {
    let digits = n.to_string();
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|group| std::str::from_utf8(group).unwrap_or_default()).collect();
    groups.join(",")
}

/// "+1,234 −56", in their colours. A sign says it too.
pub fn lines(added: i64, removed: i64) -> Html {
    let count = |n: i64| count(usize::try_from(n).unwrap_or_default());
    html! {
        span class="lines" {
            @if added > 0 { span class="added" { "+" (count(added)) } }
            @if added > 0 && removed > 0 { " " }
            @if removed > 0 { span class="removed" { "−" (count(removed)) } }
        }
    }
}

/// "1 change", "1,234 changes".
pub fn many(n: usize, thing: &str) -> String {
    format!("{} {thing}{}", count(n), if n == 1 { "" } else { "s" })
}

/// "today", "yesterday", "3 days ago".
pub fn day(at: Millis) -> String {
    let (hours, minutes) = clock(now());
    let midnight = now() - (hours as Millis * 60 + minutes as Millis) * 60_000;
    match (midnight - at).div_euclid(86_400_000) + 1 {
        ..1 => "today".into(),
        1 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

/// When something was. The script says how long ago that is, wherever on earth it is read.
pub fn time(at: Millis) -> Html {
    let (hours, minutes) = clock(at);
    let day = day(at);
    html! { time data-at=(at) { @if day == "today" { (format!("{hours}:{minutes:02}")) } @else { (day) } } }
}
