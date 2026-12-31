//! The pages: what a person can look at, drawn from what `view.rs` found out.

use crate::marks::mark;
use crate::page::{Composer, Page, alone, ask, count, feed};
use crate::proof::{stage, text};
use crate::stairs::{flag, stairs, title, told};
use crate::team::team;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, TaskId};
use knujia_core::time::{Millis, now};
use knujia_hub::Project;
use knujia_hub::view::{self, Glance, Goal, Moment, Outcome, Proof, Question, Since, Step, Team, Today};
use maud::{Html, html};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Today,
    Goals,
    Goal(TaskId),
    Team,
    Outcome(ChangeId),
}

impl Place {
    /// Reads what follows the project in an address.
    pub fn read(path: &str) -> Option<Place> {
        let (place, id) = path.trim_matches('/').split_once('/').map_or((path.trim_matches('/'), None), |(place, id)| (place, id.parse::<i64>().ok()));
        match (place, id) {
            ("", None) => Some(Place::Today),
            ("goals", None) => Some(Place::Goals),
            ("goal", Some(id)) => Some(Place::Goal(TaskId(id))),
            ("team", None) => Some(Place::Team),
            ("outcome", Some(id)) => Some(Place::Outcome(ChangeId(id))),
            _ => None,
        }
    }

    /// Its word in the bar, which is also the way back.
    pub fn word(self) -> &'static str {
        match self {
            Place::Today | Place::Outcome(_) => "",
            Place::Goals | Place::Goal(_) => "goals",
            Place::Team => "team",
        }
    }
}

/// How many wishes that came true are more than anybody looks at.
const MANY: usize = 9;
/// As many things that got better are looked at one by one.
const SIX: usize = 6;

pub fn page(project: &Project, place: Place, since: Millis) -> Result<Page> {
    let base = format!("/p/{}", project.name);
    match place {
        Place::Today => today(project, &base, since),
        Place::Goals => {
            let mut all = project.goals(since)?;
            // With a single wish, Goals is that wish.
            match all.len() {
                0 => Ok(Page { class: "wide", ..begin(project, &base, &project.team()?) }),
                1 => goal(project, &base, &all.remove(0), NEXT, ""),
                _ => Ok(goals(project, &base, &all)),
            }
        }
        Place::Goal(id) => goal(project, &base, &project.goal(id, since)?, "What should they know?", &id.to_string()),
        Place::Team => {
            let found = project.team()?;
            Ok(Page {
                title: format!("Team · {}", project.name),
                class: "wide",
                own: &["team"],
                parts: vec![("team", team(&base, &found, &project.crew()?, &project.newcomers()?, &at_it(project, &found)?, hindrance(project, &found)?.as_deref()))],
                composer: Some(wish()),
            })
        }
        Place::Outcome(id) => outcome(project, &base, &project.outcome(id)?),
    }
}

const NEXT: &str = "What do you want next?";

/// A place to write for whoever is named in it, or else is free first.
fn wish() -> Composer {
    Composer { hint: NEXT, to: String::new(), about: String::new() }
}

/// Who is at it, in one sentence.
fn at_it(project: &Project, team: &Team) -> Result<String> {
    Ok(match &team.at_work[..] {
        // Somebody may have been started, and hasn't taken anything up yet.
        [] => project.crew()?.iter().find(|seat| seat.working).map_or_else(|| NOBODY.into(), |seat| format!("{} is at it.", seat.agent)),
        [one] => format!("{} is at it.", one.face.name),
        [one, _] => format!("{} and another are at it.", one.face.name),
        [one, others @ ..] => format!("{} and {} others are at it.", one.face.name, count(others.len()).to_lowercase()),
    })
}

/// Why nobody can be at it, if that is so.
fn hindrance(project: &Project, team: &Team) -> Result<Option<String>> {
    let crew = project.crew()?;
    if !team.at_work.is_empty() || crew.iter().any(|seat| seat.working || seat.trouble.is_empty()) {
        return Ok(None);
    }
    // Whoever wakes up first goes on first.
    if let Some(seat) = crew.into_iter().min_by_key(|seat| seat.asleep_until.unwrap_or(Millis::MAX)) {
        return Ok(Some(seat.trouble));
    }
    let all = project.candidates();
    let nobody = !all.is_empty() && team.free.is_empty() && all.iter().all(|c| !c.ready);
    Ok(nobody.then(|| all.into_iter().map(|c| c.trouble).collect::<Vec<_>>().join(" ")))
}

const NOBODY: &str = "Nobody is at it right now.";

/// The product, as soon as there is anything of it that can be tried. It stands right below the headline, where one sees it without scrolling.
fn thing(base: &str, moment: Option<&Moment>) -> Html {
    html! {
        @if let Some(m) = moment { p class="thing" { a class="primary" href={ (base) "/try" @if let Some(at) = &m.at { "?at=" (at) } } { "Try it" } } }
    }
}

// --- Today ---

fn today(project: &Project, base: &str, since: Millis) -> Result<Page> {
    let t = project.today(since)?;
    let found = project.team()?;
    if t.untouched {
        return Ok(begin(project, base, &found));
    }
    let (open, answered): (Vec<_>, Vec<_>) = t.questions.iter().partition(|q| q.answer.is_none());
    let asks = |all: &[&Question]| html! { @for q in all { (ask(base, q)) } };
    let moments = project.moments()?;
    let thing = thing(base, moments.iter().find(|m| m.at.is_none()).or(moments.first()));
    let why = hindrance(project, &found)?;
    let (is_stopped, lead) = (why.is_some(), why.map_or_else(|| at_it(project, &found), Ok)?);
    Ok(Page {
        title: format!("Today · {}", project.name),
        class: "wide",
        own: &["today", "outcome"],
        parts: vec![
            ("asks", asks(&open)),
            ("news", html! {
                // What only the owner of this computer can do something about. It goes away by itself.
                @if project.is_damaged() { div class="notice" { p { "Something in " (project.name) " is damaged." } (go_back(&project.name, project.copied())) } }
                @else if let Some(trouble) = project.trouble() { p class="notice" role="status" { (trouble) } }
                @if t.all > 0 { (news(base, &t, &thing)) } @else if open.is_empty() { (quiet(&found, is_stopped, &lead, &thing)) } @else { (thing) }
            }),
            ("answered", asks(&answered)),
            ("said", feed(&project.said(view::Place::Today(since))?, false)),
        ],
        composer: Some(wish()),
    })
}

fn news(base: &str, t: &Today, thing: &Html) -> Html {
    // What can be seen comes first, and whatever has nothing to show is only a line.
    let (cards, lines): (Vec<&Outcome>, Vec<&Outcome>) = t.better.iter().partition(|o| o.proof.is_some());
    let cards = &cards[..cards.len().min(SIX)];
    let lines = &lines[..lines.len().min(SIX - cards.len())];
    let came_true = &t.came_true[..t.came_true.len().min(SIX - cards.len() - lines.len())];
    let when = match t.since {
        Since::Night => " while you slept",
        Since::Away => " while you were away",
        Since::Ever => "",
    };
    html! {
        header {
            h1 { (count(t.all)) @if t.all == 1 { " thing" } @else { " things" } " got better" (when) "." }
            (thing)
            @if !cards.is_empty() { ul class="better" { @for o in cards { (card(base, o)) } } }
            @if !lines.is_empty() || !came_true.is_empty() { ul class="lines" {
                @for g in came_true { (line(base, g)) }
                @for o in lines { li data-key={ "line" (o.id.0) } { a href={ (base) "/outcome/" (o.id.0) } { (mark(o.who.n, "landed", "", None)) b { (o.title) } } } }
            } }
        }
    }
}

/// What got better, shown and not told: whoever made it stands on it.
fn card(base: &str, o: &Outcome) -> Html {
    html! {
        li class="card" data-key={ "card" (o.id.0) } {
            a href={ (base) "/outcome/" (o.id.0) } aria-label=(o.title) {
                div class="made" { (mark(o.who.n, "landed", "large stands", None)) (stage(base, o, true)) }
                h2 { (o.title) }
            }
        }
    }
}

fn quiet(team: &Team, is_stopped: bool, lead: &str, thing: &Html) -> Html {
    let who = team.at_work.first().map(|w| &w.face).or(team.free.first());
    let figure = mark(who.map_or(0, |f| f.n), who.map_or("gone", |f| if is_stopped { "asleep" } else { f.mood.word() }), "huge", None);
    alone(&figure, &html! { h1 { "Nothing new yet." } }, lead, thing)
}

/// The first minute: one field, and someone waiting for it.
fn begin(project: &Project, base: &str, team: &Team) -> Page {
    let n = team.free.first().or(team.at_work.first().map(|w| &w.face)).map_or(0, |f| f.n);
    let field = html! {
        form class="begin" method="post" action={ (base) "/wish" } data-then={ (base) "/goals" } {
            (mark(n, "waiting", "huge", None))
            h1 { label for="wish" { "What do you want to have?" } }
            div class="shell" {
                textarea id="wish" name="text" rows="1" required autofocus placeholder="A page that says when I can go swimming" {}
                (crate::page::send("Start"))
            }
        }
    };
    Page { title: project.name.clone(), class: "room", own: &["first"], parts: vec![("begin", field)], composer: None }
}

// --- Wishes ---

/// Whoever stands for a wish in one picture: who is on it or made it, or else the flag that is there, or not yet.
fn face(g: &Goal, size: &str) -> Html {
    match (g.shown.as_ref(), &g.who) {
        (Some(o), _) => mark(o.who.n, "landed", size, None),
        (_, Some(who)) if !g.reached => mark(who.n, "writing", size, None),
        _ => html! { span class=[(!g.reached).then_some("far")] { (flag()) } },
    }
}

/// A wish that there is nothing more to show of.
fn line(base: &str, g: &Goal) -> Html {
    html! { li data-key={ "goal" (g.id.0) } { a href={ (base) "/goal/" (g.id.0) } { (face(g, "")) b { "“" (title(&g.wish)) "”" } } } }
}

fn goals(project: &Project, base: &str, all: &[Goal]) -> Page {
    let listed: Vec<&Goal> = all.iter().filter(|g| !g.reached).chain(all.iter().filter(|g| g.reached).take(MANY)).collect();
    // What made several wishes come true is shown with the first of them. The others are only a line, and so is a wish that there is nothing to say about.
    let is_known = |i: usize, g: &Goal| g.shown.as_ref().is_some_and(|o| listed[..i].iter().any(|g| g.shown.as_ref().is_some_and(|before| before.id == o.id)));
    let (lines, large): (Vec<_>, Vec<_>) = listed.iter().copied().enumerate().partition(|(i, g)| !g.is_told() || is_known(*i, g));
    // What is still being made stands before what is there.
    let (made, open): (Vec<_>, Vec<_>) = lines.into_iter().map(|(_, g)| g).partition(|g| g.reached && !large.is_empty());
    let lines = |all: &[&Goal]| html! { @if !all.is_empty() { ul class="lines" { @for g in all { (line(base, g)) } } } };
    let list = html! {
        header class="unseen" { h1 { "Your wishes" } }
        (lines(&open))
        @if !large.is_empty() { ol class="goals" {
            @for (i, (_, g)) in large.iter().enumerate() {
                li class=[(i == 0 && g.shown.is_none()).then_some("lead-on")] data-key={ "goal" (g.id.0) } { a class="goal" href={ (base) "/goal/" (g.id.0) } {
                    h2 { "“" (title(&g.wish)) "”" }
                    @match &g.shown {
                        Some(o) => div class="card" { div class="made" { span class="on" { (mark(o.who.n, "landed", "stands", None)) (flag()) }
                            @if o.proof.is_none() { div class="stage" { (text(None, &o.title)) } } @else { (stage(base, o, true)) }
                        } },
                        None => (stairs(g, None)),
                    }
                } }
            }
        } }
        (lines(&made))
    };
    Page {
        title: format!("Goals · {}", project.name),
        class: "wide",
        own: &["goals", "outcome"],
        parts: vec![("goals", list)],
        composer: Some(wish()),
    }
}

fn goal(project: &Project, base: &str, g: &Goal, hint: &'static str, to: &str) -> Result<Page> {
    let way = |step: &Step| step.change.map(|id| format!("{base}/outcome/{}", id.0));
    // What is new plays once: the browser remembers what it has shown.
    let new = g.steps.iter().rev().find(|s| s.is_new).and_then(|s| s.change);
    let seen = g.shown.as_ref().filter(|o| o.proof.is_some());
    let found = project.team()?;
    // Whoever is at work now is on something else.
    let rest = if found.at_work.is_empty() { hindrance(project, &found)?.map_or_else(|| at_it(project, &found), Ok)? } else { NOBODY.into() };
    let hint = if g.reached { NEXT } else { hint };
    let moments = project.moments()?;
    // What somebody is making, and then the thing itself, if nothing else shows it.
    let who = if g.reached { None } else { g.who.as_ref().map(|who| &who.name) };
    let moment = moments.iter().find(|m| m.at.as_ref() == who).filter(|_| who.is_some() || g.reached && seen.is_none());
    let wish = html! { h1 class=[(g.wish.chars().count() > 80).then_some("long")] { "“" (g.wish) "”" } };
    Ok(Page {
        title: format!("{} · {}", title(&g.wish), project.name),
        class: "wide",
        own: if seen.is_some() { &["goals", "outcome"] } else { &["goals"] },
        parts: vec![
            ("goal", html! {
                @if !g.is_told() { (alone(&face(g, "huge"), &wish, if g.reached { "It came true." } else { told(g, &rest) }, &thing(base, moment))) }
                @else { header { (wish) (thing(base, moment)) } }
                @if let Some(o) = seen {
                    div class="proof wished" { (flag()) (stage(base, o, false)) p class="told" { b { a href={ (base) "/outcome/" (o.id.0) } { (o.title) } } span { (o.say) } } }
                } @else if g.is_told() { section class="one" data-play=[new.map(|_| if g.reached { "reached" } else { "step" })] data-new=[new.map(|id| id.0)] {
                    (stairs(g, Some(&way)))
                    p class="told" aria-live="polite" { b {} span { (told(g, &rest)) } }
                } }
            }),
            ("said", feed(&project.said(view::Place::Goal(g.id))?, true)),
        ],
        composer: Some(Composer { hint, to: if g.reached { String::new() } else { to.into() }, about: String::new() }),
    })
}

// --- One outcome ---

fn outcome(project: &Project, base: &str, o: &Outcome) -> Result<Page> {
    let is_alone = matches!(o.proof, None | Some(Proof::Scene(_)));
    let article = html! {
        article class="proof" {
            @if is_alone { (mark(o.who.n, "landed", "huge", Some(&format!("{} made this", o.who.name)))) }
            header { h1 { (o.title) } @if !o.say.is_empty() { p class="lead" { (o.say) } } }
            @match &o.proof {
                Some(Proof::Scene(_)) => (scene(base, o)),
                _ => (stage(base, o, false)),
            }
            @if matches!(o.proof, Some(Proof::Pair(..))) {
                fieldset class="which" {
                    legend class="skip" { "Which one you see" }
                    label { input type="radio" name="which" value="was"; "Before" }
                    label { input type="radio" name="which" value="now" checked; "Now" }
                }
            }
            // Whoever would rather have it only has to press on it and send the sentence.
            @if let Some(way) = &o.instead { label class="instead" for="say" data-write={ "I’d rather have it like this: " (way.split(" because").next().unwrap_or(way).trim_end_matches(',')) } { "Decided against: " (way.trim_end_matches('.')) "." } }
        }
    };
    Ok(Page {
        title: format!("{} · {}", o.title, project.name),
        class: "wide",
        own: &["outcome"],
        parts: vec![("outcome", article), ("said", feed(&project.said(view::Place::Outcome(o.id))?, true))],
        composer: Some(Composer { hint: "What should be different?", to: String::new(), about: format!("{} “{}”", o.id, o.title) }),
    })
}

fn scene(base: &str, o: &Outcome) -> Html {
    html! {
        div class="stage" style={ "--agent:" (crate::marks::colour(o.who.n)) } data-scene={ (base) "/proof/" (o.id.0) "/now" } data-title=(o.title) {
            span class="maker" { (mark(o.who.n, "landed", "large stands", Some(&format!("{} made this", o.who.name)))) }
        }
    }
}

// --- Outside of a project ---

/// Every project is a stage, and whoever works there stands on it.
pub fn projects(all: &[(Option<Glance>, String)]) -> Page {
    let news = |g: &Option<Glance>| match g {
        None => "It can’t be opened".to_string(),
        Some(g) if g.asks => "There is a question for you".into(),
        Some(g) => match g.better {
            0 => String::new(),
            1 => "One thing got better".into(),
            n => format!("{} things got better", count(n)),
        },
    };
    let list = html! {
        header class="unseen" { h1 { "Your projects" } }
        ul class="projects" {
            @for (g, name) in all {
                li { a href={ "/p/" (name) } {
                    @if let Some(g) = g.as_ref().filter(|g| !g.team.is_empty()) { span class="cast" { @for face in g.team.iter().take(SIX) { (mark(face.n, face.mood.word(), "stands", None)) } } }
                    span class="stage" { b { (name) } @if !news(g).is_empty() { span { (news(g)) } } }
                } }
            }
        }
    };
    Page { title: "Knujia".into(), class: "room", own: &["first"], parts: vec![("projects", list)], composer: None }
}

/// For whoever isn't signed in, on a phone for example. The server reads the number.
pub fn sign_in() -> Page {
    let form = html! {
        form class="begin" action="/in" {
            (mark(0, "waiting", "huge", None))
            h1 { label for="code" { "Which number does your computer show?" } }
            p class="lead" { "Type knujia there, in the folder of your project." }
            input class="digits" id="code" name="code" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required autofocus;
        }
    };
    Page { title: "Knujia".into(), class: "room", own: &["first"], parts: vec![("door", form)], composer: None }
}

/// The hub begins again for it. The script waits for that, and then loads the page.
fn go_back(name: &str, copied: Option<Millis>) -> Html {
    let Some(at) = copied else { return html! { p { "It is too new to go back to anything. But your agents still have what they made: ask one of them to begin it again." } } };
    let ago = match (now() - at) / 3_600_000 {
        ..1 => "less than an hour ago".to_string(),
        1 => "an hour ago".into(),
        hours @ 2..48 => format!("{hours} hours ago"),
        hours => format!("{} days ago", hours / 24),
    };
    html! {
        p { "It can go back to how it was " (ago) ". What was done since then may have to be done again." }
        form class="plain" method="post" action={ "/p/" (name) "/back" } data-again="" { button class="primary" { "Bring it back" } }
    }
}

/// For a project that can't be opened any more.
pub fn damaged(name: &str, copied: Option<Millis>) -> Page {
    let door = html! { section class="quiet" { (mark(0, "stuck", "huge", None)) h1 { (name) " can’t be opened." } div class="lead" { (go_back(name, copied)) } } };
    Page { title: "Knujia".into(), class: "room", own: &["today"], parts: vec![("door", door)], composer: None }
}

/// For what isn't there.
pub fn door(state: &str, title: &str, lead: &str) -> Page {
    Page { title: "Knujia".into(), class: "room", own: &["today"], parts: vec![("door", alone(&mark(0, state, "huge", None), &html! { h1 { (title) } }, lead, &html! {}))], composer: None }
}
