//! Who somebody is: since when, every day of a year, what they are working on, and what they like.

use crate::days::{Shown, inside, said, year};
use crate::heart::hearts;
use crate::page::{Page, count, home, lines, many, time};
use crate::people::{face, me};
use knujia_core::time::day;
use knujia_hub::counts::Sum;
use knujia_hub::people::Role;
use knujia_hub::profile::{Day, Listed, Profile};
use maud::{Html, html};

/// So many of somebody's agents stand next to each other.
const CAST: usize = 24;

/// `mine` for whoever looks at their own, and whether their account has a page: on a hub on the internet. `zone` is where they are, `chosen` a day with what happened on it.
pub fn person(p: &Profile, shown: &Shown, chosen: Option<(i64, &Day)>, mine: Option<bool>, today: i64, zone: i64) -> Page {
    let is_mine = mine.is_some();
    let since = day(p.since, zone);
    // The numbers are about what the squares show.
    let had: Vec<_> = p.days.iter().filter(|(day, _)| shown.days.contains(day)).collect();
    let sum = |what: fn(&Sum) -> i64| had.iter().map(|(_, sum)| what(sum)).sum::<i64>();
    let (added, removed) = (sum(|s| s.added), sum(|s| s.removed));
    let when = shown.year.map_or("the last year".into(), |year| year.to_string());
    let all = sum(|s| s.changes) as usize;
    let had: Vec<(i64, i64)> = had.iter().map(|(day, sum)| (*day, sum.changes)).collect();
    let home = format!("/{}", p.name);
    let address = |year: Option<i64>| year.map_or(home.clone(), |year| format!("{home}?year={year}"));
    let best = had.iter().copied().rev().max_by_key(|(_, n)| *n);
    let head = html! {
        header class="person" {
            a href=(home) aria-label={ (p.name) ", the last twelve months" } { (me(&p.name, "huge", None)) }
            div { h1 { (p.name) } p class="lead" { "Here since " (inside(since, today)) } @if mine == Some(true) { p class="lead" { a href="/account" { "Your account" } } } }
            @if !p.days.is_empty() { dl class="numbers" {
                div { dt { "Contributions in " (when) } dd { (count(all)) } }
                @if added + removed > 0 { div { dt { "Lines" } dd { (lines(added, removed)) } } }
            } }
        }
    };
    let days = html! {
        section {
            (year(&had, &shown.days, today, chosen.map(|(day, _)| day), &|day| format!("{}{}day={day}#day", address(shown.year), if shown.year.is_some() { "&" } else { "?" })))
            div class="below" {
                p class="lead" { @match best {
                    Some((day, n)) if had.len() > 1 => { "The best day was " (inside(day, today)) ", with " (many(n as usize, "contribution")) "." },
                    Some(_) => {},
                    None if p.days.is_empty() => { "Every day on which something lands gets a square." },
                    None => { "Nothing landed in " (when) "." },
                } }
                @if !shown.years.is_empty() { nav class="years" aria-label="Years" {
                    // The chosen one leads back to the last twelve months.
                    @for one in &shown.years { a href=(address(Some(*one).filter(|one| shown.year != Some(*one)))) aria-current=[(shown.year == Some(*one)).then_some("true")] { (one) } }
                } }
            }
            @if let Some((day, all)) = chosen { (one_day(day, p.days.iter().find(|(had, _)| *had == day).map_or(0, |(_, sum)| sum.changes as usize), all, is_mine, today)) }
        }
    };
    let projects = html! { @if !p.projects.is_empty() { section { h2 { "Projects" } ul class="rows two" {
        @for (listed, sum) in &p.projects { (project(listed, &p.name, &if sum.changes > 0 { many(sum.changes as usize, "change") } else { String::new() })) }
    } } } };
    let agents = html! { @if !p.agents.is_empty() { section { h2 { "Agents" } ul class="agents" {
        // Their names are for whoever works with them.
        @for (agent, n) in p.agents.iter().take(CAST) { li { (face(&agent.name, agent.n, "waiting", "large", None)) @if is_mine { b { (agent.name) } small { (count(*n as usize)) } } } }
        @if p.agents.len() > CAST { li class="rest" { "and " (count(p.agents.len() - CAST)) " more" } }
    } } } };
    let likes = html! { @if !p.likes.is_empty() { section { h2 { "Likes" } ul class="rows two" { @for listed in &p.likes { (project(listed, &p.name, "")) } } } } };
    Page { title: p.name.clone(), class: "wide", own: &["days", "numbers", "heart", "person"], parts: vec![("person", head), ("days", days), ("projects", projects), ("agents", agents), ("likes", likes)], foot: None }
}

fn project(p: &Listed, on: &str, more: &str) -> Html {
    let says = if p.says.is_empty() { more } else { &p.says };
    html! {
        li class="plain" {
            a href=(home(&p.place)) {
                b { @if p.place.owner != on { (p.place.owner) "/" } (p.place.name) @if p.place.since.is_none() { " " small { "Private" } } @else if p.hearts > 0 { " " (hearts(p.hearts)) } }
                @if !says.is_empty() { small { (says) } }
            }
        }
    }
}

/// Who did what on it. `n` is how much that was, of which `all` is only the beginning if it was very much.
fn one_day(day: i64, n: usize, all: &Day, is_mine: bool, today: i64) -> Html {
    let shown: usize = all.iter().map(|(_, made)| made.len()).sum();
    html! {
        div class="day" id="day" {
            header { h2 { (said(day, today)) } small { @if n == 0 { "Nothing landed" } @else { (many(n, "contribution")) } } }
            @for (place, made) in all {
                h3 { a href=(home(place)) { (place.owner) "/" (place.name) } }
                ul class="rows" {
                    @for (c, size) in made { li {
                        (face(&c.who.name, c.who.n, "landed", "", None))
                        @let what = html! { b { (c.title) } small { @if is_mine { (c.who.name) " · " } (time(c.at)) } };
                        // Only the team has a page for it, and its number says how many there were before.
                        @if place.role == Role::Outside { div { (what) } } @else { a href={ (home(place)) "/" (c.id) } { (what) } }
                        @if let Some((added, removed)) = size { (lines(*added, *removed)) }
                    } }
                }
            }
            @if n > shown { p class="lead" { "and " (count(n - shown)) " more" } }
        }
    }
}
