//! Beside what a project says about itself: who made it, and its languages.

use crate::marks::COLOURS;
use crate::page::{count, home, many};
use crate::people::look;
use knujia_hub::people::{Place, Role};
use knujia_hub::view::Face;
use knujia_hub::view::made::{Language, Made, share_out};
use maud::{Html, html};

/// So many people are shown, and so many agents. The rest is a number.
const PEOPLE: usize = 3;
const AGENTS: usize = 5;

/// For whoever is in the team it leads there and says the names of the agents. Others see how many there are.
pub fn made(base: &str, made: &Made, is_in: bool, owners: Option<Html>) -> Option<Html> {
    (owners.is_some() || !made.people.is_empty() || !made.languages.is_empty()).then(|| html! {
        aside class="made" {
            @if !made.people.is_empty() { (makers(base, made, is_in)) }
            @if !made.languages.is_empty() { (languages(&made.languages)) }
            @if let Some(owners) = owners { (owners) }
        }
    })
}

/// What whoever is in a project does with it as a whole, each a quiet link: once in a while, and they read this page often.
/// Most of it only its owner can, and on one's own hub there is nobody to show it to.
pub fn for_the_team(place: &Place, for_others: bool) -> Html {
    html! {
        nav class="owners" aria-label="For whoever is in it" {
            a href={ (home(place)) "/rules" } { "Rules" }
            @if place.role == Role::Owner {
                @if place.since.is_some() { a href={ (home(place)) "/public" } { "Everybody can see it" } } @else if for_others { a href={ (home(place)) "/public" } { "Show it to everybody" } }
                a href={ (home(place)) "/off" } { "Take it off the hub" }
            }
        }
    }
}

fn makers(base: &str, made: &Made, is_in: bool) -> Html {
    let (people, agents) = (&made.people, made.agents.len());
    let more = people.len().saturating_sub(PEOPLE);
    let mut names: Vec<Html> = people.iter().take(PEOPLE).map(|(face, _)| html! { b { (face.name) } }).collect();
    let agents_too = (agents > 0).then(|| html! { b { (many(agents, "agent")) } });
    match more {
        0 => names.extend(agents_too.clone()),
        _ => names.push(html! { b { (count(more)) " more" } }),
    }
    let last = names.len() - 1;
    // So many em, see made.css: whoever stands there without what is behind the one before, and the number.
    let wide = |all: usize, most: usize, each: f64| all.min(most) as f64 * each + if all > most { 3.5 } else { 0.0 } + 0.75;
    let (above, below) = (wide(people.len(), PEOPLE, 3.75), wide(agents, AGENTS, 2.375));
    let line = |wide: f64, who: Html| html! { div class="pushed" aria-hidden="true" style=(format!("--wide:{wide:.1}")) { (who) } };
    let (people, all_agents) = (row(people, PEOPLE, PEOPLE + AGENTS, true), row(&made.agents, AGENTS, AGENTS, is_in));
    let all = html! {
        // One row, if that has room without anybody getting small.
        @if above + below < 21.0 { (line(above + below, html! { (people) (all_agents) })) } @else { (line(above, people)) (line(below, all_agents)) }
        p {
            "Made by "
            @for (n, name) in names.iter().enumerate() { @if n > 0 { (if n == last { " and " } else { ", " }) } (name) }
            br;
            @if let (true, Some(agents)) = (more > 0, &agents_too) { "with " (agents) " " }
            "in " (changed(made.changes))
        }
    };
    html! { @if is_in { a class="makers" href={ (base) "/team" } { (all) } } @else { div class="makers" { (all) } } }
}

/// Each stands in front of the next one, so that nobody's eyes are covered: they are on the right.
pub fn row(all: &[(Face, i64)], most: usize, front: usize, has_names: bool) -> Html {
    html! {
        @for (at, (face, n)) in all.iter().take(most).enumerate() { span title={ @if has_names { (face.name) ": " } (changed(*n)) } style={ "z-index:" (front - at) } { (look(face, "", None)) } }
        @if all.len() > most { small { "+" (count(all.len() - most)) } }
    }
}

fn changed(n: i64) -> String {
    many(usize::try_from(n).unwrap_or_default(), "change")
}

/// Every square is one per cent. What has less than half of one has only its name.
fn languages(all: &[Language]) -> Html {
    let is_shown = |l: &&Language| l.share >= 5;
    let shown: Vec<u64> = all.iter().filter(is_shown).map(|l| l.share).collect();
    let mut squares = share_out(100, &shown).into_iter();
    html! {
        ul class="languages" data-key="languages" aria-label="Languages" {
            @for (n, l) in all.iter().enumerate() {
                li style=(colour(all, n)) {
                    @for _ in 0..Some(l).filter(is_shown).and_then(|_| squares.next()).unwrap_or(0) { i {} }
                    p style={ "grid-row:" (6 + n) } { i {} (l.name) small { (l.share / 10) "." (l.share % 10) "%" } }
                }
            }
        }
    }
}

/// Of several with the same colour, each next one has a darker tone of it. So all of them differ.
fn colour(all: &[Language], n: usize) -> String {
    let Some(colour) = all[n].colour else { return "--agent:var(--muted)".into() };
    let before = all[..n].iter().filter(|l| l.colour == Some(colour)).count();
    let tone = COLOURS[colour % COLOURS.len()].0;
    if before == 0 { format!("--agent:{tone}") } else { format!("--agent:color-mix(in srgb,{tone} {}%,#17171a)", 100 - 28 * before.min(3)) }
}
