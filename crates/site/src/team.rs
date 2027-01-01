//! Who makes a project: what each has contributed over its whole life, what they are on, and what waits for them.

use crate::days::{inside, latest, of_somebody, said};
use crate::made;
use crate::page::{count, home, lines, many};
use crate::pages::{row, some, some_of};
use crate::people::{look, thread};
use knujia_core::time::{day, now, zone};
use knujia_hub::people::{Place as Found, Role};
use knujia_hub::view::{Flow, Member, Waits};
use maud::{Html, html};

/// So many agents of somebody stand next to each other, so many of those at work have a line, and so much of what waits.
const AGENTS: usize = 5;
const AT_WORK: usize = 3;
const WAITS: usize = 2;
/// Of a column one reads so many names.
const NAMED: usize = 6;
/// A chart has at most so many columns, and a new project begins with a few empty ones.
const COLUMNS: i64 = 60;
const FEWEST: i64 = 14;

pub fn team(found: &Found, who: &str, members: &[Member], flow: Option<&Flow>) -> Html {
    let time = Time::of(members);
    let most = members.iter().flat_map(|m| time.columns(&m.days)).map(|c| c.n).max().unwrap_or(0);
    html! {
        h1 class="unseen" { "Team" }
        @if members.iter().filter(|m| !m.days.is_empty()).count() > 1 { (everybody(&time, members)) }
        @if let Some(flow) = flow { (flowing(flow)) }
        div class="people" { @for m in members { (member(found, who, m, &time, most)) } }
    }
}

fn member(found: &Found, who: &str, m: &Member, time: &Time, most: i64) -> Html {
    let base = home(found);
    let name = m.person.as_ref().map_or("", |face| &face.name);
    // Whose project it is stays in it. Others can go, or be sent.
    let way_out = match found.role {
        _ if !m.is_in || name == found.owner => None,
        _ if name == who => Some(("leave", "Leave")),
        Role::Owner => Some(("away", "Send away")),
        _ => None,
    };
    let agents: Vec<_> = m.agents.iter().map(|own| (own.face.clone(), own.changes)).collect();
    let at_work: Vec<_> = m.agents.iter().filter(|own| !own.does.is_empty()).map(|own| row(&own.face, &own.does, 0)).collect();
    html! {
        section data-key=(name) {
            header class="member" {
                @if let Some(face) = &m.person { (look(face, "", None)) }
                div {
                    h2 { @if m.person.is_some() { (name) } @else { "Nobody knows whose" } }
                    p { @if m.sum.changes > 0 { (many(m.sum.changes as usize, "change")) " " (lines(m.sum.added, m.sum.removed)) } @else { "Nothing has landed yet" } }
                }
                @if !agents.is_empty() { div class="pushed" role="img" aria-label=(many(agents.len(), "agent")) { (made::row(&agents, AGENTS, AGENTS, true)) } }
                @if let Some((to, word)) = way_out { form method="post" action={ (base) "/" (to) } data-touch { input type="hidden" name="person" value=(name); button class="quiet-link" { (word) span class="unseen" { ": " (name) } } } }
            }
            @if !m.days.is_empty() { (one(time, m, most)) }
            @if !at_work.is_empty() { h3 { "At work" } (some_of(&at_work, AT_WORK, name)) }
            @if !m.waits.is_empty() { (waits(&base, name, &m.waits)) }
        }
    }
}

fn waits(base: &str, name: &str, all: &[Waits]) -> Html {
    let few = if all.len() == WAITS + 1 { all.len() } else { WAITS.min(all.len()) };
    html! {
        h3 { "Waits for " (name) }
        ul class="rows two" { @for w in &all[..few] { li data-key=(w.id) { (look(&w.by, "", None)) a href={ (base) "/chat/" (w.id) } { p { b { (w.by.name) } small { (w.says) } } } } } }
        @if all.len() > few { p class="rest" { a href={ (base) "/chat" } { "and " (count(all.len() - few)) " more" } } }
    }
}

/// What a team can change: how long it waits for its own work, what it didn't want after all, and whether anybody looks.
fn flowing(f: &Flow) -> Html {
    let of = |n: usize| html! { (count(n)) small { " of " (count(f.landed)) } };
    html! {
        section {
            dl class="numbers" {
                div { dt { "From handed in to landed" } dd { (lasted(f.waited)) } }
                div { dt { "Looked at by somebody else" } dd { (of(f.reviewed)) } }
                div { dt { "Taken back" } dd { (of(f.taken_back)) } }
            }
            p class="lead" { "In the last 30 days. Half of the work landed faster than that, half slower." }
        }
    }
}

/// "40 s", "4 min", "3 h", "2 days".
fn lasted(ms: i64) -> String {
    match ms / 1000 {
        s @ ..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}

// --- What each has contributed ---

/// The life of a project in columns. Each is a day, or some weeks if it is an old one.
struct Time {
    begins: i64,
    each: i64,
    columns: i64,
    today: i64,
}

#[derive(Clone, Default)]
struct Column {
    n: i64,
    /// The day on which the most landed, and how much.
    best: (i64, i64),
}

impl Time {
    fn of(members: &[Member]) -> Time {
        let now = now();
        let mut days: Vec<(i64, i64)> = members.iter().flat_map(|m| m.days.iter().copied()).collect();
        days.sort_unstable();
        let today = latest(&days, day(now, zone(now)));
        // Nothing is from before there were days, whatever a clock says.
        let long = today - days.first().map_or(today, |(day, _)| (*day).clamp(0, today)) + 1;
        let each = [1, 7, 28, 364].into_iter().find(|each| long <= each * COLUMNS).unwrap_or(364);
        let columns = (long + each - 1).div_euclid(each).max(FEWEST);
        Time { begins: today - columns * each + 1, each, columns, today }
    }

    fn columns(&self, days: &[(i64, i64)]) -> Vec<Column> {
        let mut all = vec![Column::default(); self.columns as usize];
        for &(day, n) in days {
            let column = &mut all[((day.clamp(self.begins, self.today) - self.begins) / self.each) as usize];
            column.n += n;
            if n >= column.best.1 {
                column.best = (day, n);
            }
        }
        all
    }

    /// "23 December", or "23 December to 29 December".
    fn told(&self, n: usize) -> String {
        let from = self.begins + self.each * n as i64;
        if self.each == 1 { said(from, self.today) } else { format!("{} to {}", said(from, self.today), inside(from + self.each - 1, self.today)) }
    }

    fn chart(&self, label: &str, class: &str, columns: &Html) -> Html {
        html! {
            div class={ "bars " (class) } role="group" aria-label=(label) {
                div style={ "--columns:" (self.columns) } { (columns) }
                p aria-hidden="true" { span { (said(self.begins, self.today)) } span { "Today" } }
            }
        }
    }
}

/// How high `n` is, of `most`. Whatever there is can be seen.
fn high(n: i64, most: i64) -> String {
    format!("{:.1}", (n as f64 / most.max(1) as f64 * 100.0).max(2.5))
}

/// Everybody on top of each other, whoever made the most at the bottom.
fn everybody(time: &Time, members: &[Member]) -> Html {
    let all: Vec<(&str, &str, Vec<Column>)> = members.iter().filter(|m| !m.days.is_empty()).map(|m| {
        let name = m.person.as_ref().map_or("", |face| &face.name);
        (name, if name.is_empty() { "var(--muted)" } else { thread(name, None) }, time.columns(&m.days))
    }).collect();
    let sums: Vec<i64> = (0..time.columns as usize).map(|at| all.iter().map(|(.., columns)| columns[at].n).sum()).collect();
    let most = sums.iter().copied().max().unwrap_or(0);
    let last = sums.iter().rposition(|n| *n > 0);
    let called = |name: &str| if name.is_empty() { "others".to_string() } else { name.into() };
    let columns = html! {
        @for (at, sum) in sums.iter().enumerate() {
            @let who: Vec<_> = all.iter().filter(|(.., columns)| columns[at].n > 0).collect();
            div {
                @for (nth, (name, colour, columns)) in who.iter().enumerate() {
                    @let bar = html! { i style={ "--agent:" (colour) } {} };
                    @let n = columns[at].n;
                    @if name.is_empty() { span class="bar" style={ "--h:" (high(n, most)) } { (bar) } }
                    @else { a class="bar" href=(of_somebody(name, columns[at].best.0, time.today)) style={ "--h:" (high(n, most)) } tabindex=(if nth == 0 && Some(at) == last { "0" } else { "-1" }) aria-label={ (time.told(at)) ", " (name) ": " (many(n as usize, "change")) } { (bar) } }
                }
                small aria-hidden="true" { b { (time.told(at)) } " " @if *sum == 0 { "nothing" } @else { (many(*sum as usize, "change")) ": " (who.iter().take(NAMED).map(|(name, _, columns)| format!("{} {}", called(name), count(columns[at].n as usize))).collect::<Vec<_>>().join(", ")) @if who.len() > NAMED { " and " (many(who.len() - NAMED, "other")) } } }
            }
        }
    };
    html! { section class="everybody" { h2 { "Changes" } (time.chart("Changes of everybody over time", "", &columns)) } }
}

/// One person's, as high as everybody else's for the same number.
fn one(time: &Time, m: &Member, most: i64) -> Html {
    let name = m.person.as_ref().map_or("", |face| &face.name);
    let all = time.columns(&m.days);
    let last = all.iter().rposition(|c| c.n > 0);
    let columns = html! {
        @for (at, c) in all.iter().enumerate() {
            @let says = html! { small { b { (time.told(at)) } " " @if c.n == 0 { "nothing" } @else { (many(c.n as usize, "change")) } } };
            @if c.n == 0 || name.is_empty() { div aria-hidden="true" { @if c.n > 0 { span class="bar" style={ "--h:" (high(c.n, most)) } { i {} } } (says) } }
            @else { a href=(of_somebody(name, c.best.0, time.today)) tabindex=(if Some(at) == last { "0" } else { "-1" }) { span class="bar" style={ "--h:" (high(c.n, most)) } { i {} } (says) } }
        }
    };
    html! { div style={ "--agent:" (if name.is_empty() { "var(--muted)" } else { thread(name, None) }) } { (time.chart(&format!("Changes of {} over time", if name.is_empty() { "others" } else { name }), "small", &columns)) } }
}

// --- More people ---

/// The link comes from the script, because it is a key.
pub fn invite(found: &Found, sealed: &[String]) -> Html {
    html! {
        section class="invite" {
            form data-door="invite" data-project=(found.address()) {
                button class="primary" { "Invite somebody" }
                p class="lead" {
                    "Whoever is in " (found.name) " reads all of it, also what was before, and can change what your agents run."
                    @if !sealed.is_empty() { " They also get the values in " (some(sealed)) "." }
                }
            }
            div hidden {
                p class="lead" { "Send this to them. It lets one person in, until " span data-until {} "." }
                p class="line" { code {} }
                button class="primary" data-copy { "Copy" }
                form data-door="invite" data-project=(found.address()) data-another { button class="quiet-link" { "Another one, for somebody else" } }
            }
            p class="trouble" data-trouble role="alert" hidden {}
        }
    }
}

/// Nobody else reaches this hub, and what to do about that is a task for an agent.
pub fn alone_here() -> Html {
    html! {
        section class="invite" {
            details {
                summary { span class="primary" { "Invite somebody" } span class="lead" { "This needs a hub on the internet. Yours is only on this computer." } }
                p class="lead" { "To get one, say this to your agent:" }
                p class="line" { "Set up a Knujia hub for others on a server of mine. " code { "knujia help serve" } " and “A hub for others” in Knujia’s README say how." }
            }
        }
    }
}
