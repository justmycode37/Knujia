//! The team: every character lets its thread down, and all threads flow into one line, the product.
//! This writes everybody with their words, team.js draws the threads.

use crate::marks::{colour, mark};
use crate::page::{count, send, time};
use knujia_hub::crew::{Candidate, Seat};
use knujia_hub::view::{Face, Side, Team, Worker, short};
use maud::{Html, html};

/// Up to here everyone has a place and a sentence of its own.
const ROOM: usize = 6;
/// So many groups fit next to each other; whoever is left stands together in one more.
const GROUPS: usize = 5;
/// Of a crowd one sees so many, first whoever needs an answer. The rest is a number.
const SEEN: usize = 12;

/// A number in the place of a single row would save nothing.
fn seen(all: usize) -> usize {
    if all <= SEEN + 4 { all } else { SEEN }
}

/// The team, and which of them the hub itself has started: only those can be sent home.
pub fn team(base: &str, team: &Team, crew: &[Seat], newcomers: &[(Candidate, Face)], headline: &str, why: Option<&str>) -> Html {
    let all = &team.at_work;
    let alone = all.len() <= ROOM;
    // It grows with everything that got better.
    let thick = (4 + 2 * team.better.len()).min(16);
    let better = team.better.iter().map(|face| colour(face.n)).collect::<Vec<_>>().join(" ");
    html! {
        header class=[(!all.is_empty()).then_some("unseen")] { h1 { (headline) } @if let Some(why) = why { p class="lead" { (why) } } }
        section class="weave" aria-label="The team" {
            div class="words" {
                @if alone && !all.is_empty() {
                    ol class="team" { @for w in all { (worker(base, w, true, crew)) } }
                } @else if !all.is_empty() {
                    ol class="team many" {
                        @for (title, them) in groups(team) { li class="group" { h2 { (title) } @if seen(them.len()) < them.len() { p class="others" { (them.len()) " are at it" } } ol { @for w in them.iter().take(seen(them.len())) { (worker(base, w, false, crew)) } } } }
                    }
                }
                div class={ "shore" @if all.is_empty() { " all" } } style={ "--thick:" (thick) "px" } data-better=(better) {
                    ul aria-label="Free" { @for face in team.free.iter().take(seen(team.free.len())) { (free(base, face, crew)) } }
                    @if let more @ 1.. = team.free.len() - seen(team.free.len()) { p class="others" { "and " (more) " more" } }
                    ul class="newcomers" aria-label="Who could come" { @for (c, face) in newcomers { (newcomer(base, c, face)) } }
                }
            }
        }
    }
}

/// Many stand together by what they work for.
fn groups(team: &Team) -> Vec<(String, Vec<&Worker>)> {
    let mut groups: Vec<(String, Vec<&Worker>)> = team
        .wishes
        .iter()
        .map(|(id, wish)| (format!("“{}”", short(wish, 60)), team.at_work.iter().filter(|w| w.goal == Some(*id)).collect()))
        .collect();
    groups.push(("Behind the scenes".into(), team.at_work.iter().filter(|w| w.goal.is_none()).collect()));
    groups.retain(|(_, them)| !them.is_empty());
    if groups.len() > GROUPS + 1 {
        groups.sort_by_key(|(_, them)| std::cmp::Reverse(them.len()));
        let rest = groups.split_off(GROUPS);
        groups.push((format!("{} other wishes", count(rest.len())), rest.into_iter().flat_map(|(_, them)| them).collect()));
    }
    for (_, them) in &mut groups {
        them.sort_by_key(|w| w.asks.is_none());
    }
    groups
}

fn worker(base: &str, w: &Worker, alone: bool, crew: &[Seat]) -> Html {
    let side = w.side.filter(|_| alone);
    let look = side.map(|side| if side == Side::Right { "right" } else { "left" });
    // Whoever only tries to break what another made has nothing of its own that flows down.
    let strand = w.face.mood != knujia_hub::view::Mood::Reading;
    let id = format!("with-{}", w.face.name);
    html! {
        li class=[look.map(|look| format!("beside {look}"))] data-who=(w.face.name) data-look=[look] data-strand[strand] data-tries=[(w.tries > 0).then_some(w.tries)] data-tested[w.tested]
            style={ "--agent:" (colour(w.face.n)) } {
            button type="button" popovertarget=(id) aria-label=[(!alone).then(|| format!("{} {}", w.face.name, w.does))] {
                @if alone { span class="does" { b { (w.face.name) } " " (w.does) } }
                (mark(w.face.n, w.face.mood.word(), "stands", None))
            }
            div class="with" id=(id) popover aria-label=(w.face.name) {
                @if !alone { p { b { (w.face.name) } " " (w.does) } }
                @if !w.says.is_empty() { p { (w.says) } }
                @if let Some(why) = trouble(&w.face, crew) { p { (why) } }
                (tell(base, &w.face, w.asks.map(|id| id.0), if w.asks.is_some() { "Your answer" } else { "Say something" }))
                (home(base, &w.face, crew))
            }
        }
    }
}

/// What keeps somebody from working, or from working as the person has chosen.
fn trouble<'a>(face: &Face, crew: &'a [Seat]) -> Option<&'a str> {
    crew.iter().find(|seat| seat.agent == face.name).map(|seat| &*seat.trouble).filter(|why| !why.is_empty())
}

fn free(base: &str, face: &Face, crew: &[Seat]) -> Html {
    let id = format!("with-{}", face.name);
    let seat = crew.iter().find(|seat| seat.agent == face.name);
    let rests = seat.and_then(|seat| seat.asleep_until).map_or_else(|| "has nothing to do".into(), |until| format!("sleeps until {}", time(until)));
    html! {
        li data-who=(face.name) {
            button type="button" popovertarget=(id) aria-label={ (face.name) " " (rests) } { (mark(face.n, if seat.is_some_and(|seat| seat.asleep_until.is_some()) { "asleep" } else { face.mood.word() }, "stands", None)) }
            div class="with" id=(id) popover aria-label=(face.name) {
                @match trouble(face, crew) { Some(why) => { p { b { (face.name) } } p { (why) } }, None => p { b { (face.name) } " " (rests) "." } }
                (home(base, face, crew))
            }
        }
    }
}

/// Its work is saved, and somebody else goes on with it. So nobody has to ask twice.
fn home(base: &str, face: &Face, crew: &[Seat]) -> Html {
    html! {
        @if crew.iter().any(|seat| seat.agent == face.name) {
            form class="plain" method="post" action={ (base) "/home" } { button class="quiet" name="agent" value=(face.name) { "Send it home" } }
        }
    }
}

/// Whoever could come stands there pale. Pressing them brings them in, or says why they can't.
fn newcomer(base: &str, c: &Candidate, face: &Face) -> Html {
    let id = format!("could-{}", c.agent);
    let look = html! { span { (c.title) } (mark(face.n, face.mood.word(), "stands", None)) };
    html! {
        li data-who=(id) {
            @if c.ready {
                form class="plain" method="post" action={ (base) "/bring" } { button name="agent" value=(c.agent) aria-label={ "Bring in " (c.title) } { (look) } }
            } @else {
                button type="button" popovertarget=(id) aria-label={ (c.title) " can’t come" } { (look) }
                div class="with" id=(id) popover aria-label=(c.title) { p { (c.trouble) } }
            }
        }
    }
}

fn tell(base: &str, face: &Face, reply: Option<i64>, hint: &str) -> Html {
    html! {
        form method="post" action={ (base) "/say" } {
            input type="hidden" name="to" value=(face.name);
            @if let Some(id) = reply { input type="hidden" name="reply" value=(id); }
            input name="text" required autocomplete="off" aria-label={ (hint) ", " (face.name) } placeholder=(hint);
            (send("Send"))
        }
    }
}
