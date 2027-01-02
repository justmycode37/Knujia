//! Coming in to a hub on the internet: an invitation, a passkey, and the line for a computer.

use crate::marks::mark;
use crate::page::{Page, home, many, time};
use crate::people::me;
use knujia_hub::guests::{Invitation, Way};
use knujia_hub::people::{BROWSER, Place as Found};
use maud::{Html, html};

pub fn waiting() -> Html {
    mark(0, "waiting", "huge", None)
}

pub fn page(title: &str, figure: &Html, content: &Html) -> Page {
    let whole = html! { section class="begin" { (figure) (content) p class="trouble" data-trouble role="alert" hidden {} } };
    Page { title: title.into(), class: "room", own: &["first", "door"], parts: vec![("door", whole)], foot: None }
}

/// What somebody sees who opens the link of an invitation. `who` is their username, if they are signed in.
pub fn invitation(code: &str, invitation: &Invitation, who: Option<&str>) -> Page {
    let project = invitation.project.as_ref().map(|(address, _)| address);
    let figure = invitation.by.as_ref().map_or_else(waiting, |by| me(by, "huge", None));
    page("Knujia", &figure, &html! {
        @match (&invitation.by, project) {
            (Some(by), Some(project)) => { h1 { (by) " invites you to " (project) "." } }
            _ => { h1 { "You are the first one here." } }
        }
        @if let Some(who) = who {
            form data-door="join" data-invitation=(code) { button class="primary" { "Join as " (who) } }
        } @else {
            form data-door="join" data-invitation=(code) {
                label class="lead" for="name" { "What do you want to be called?" }
                input id="name" name="name" autocomplete="username" autocapitalize="none" spellcheck="false" maxlength="40" pattern="[a-z0-9][a-z0-9\\-]*" title="Small letters, digits and dashes" required autofocus;
                button class="primary" { "Come in" }
            }
            form data-door="use" data-invitation=(code) { button class="quiet-link" { "I have been here before" } }
        }
    })
}

/// Whoever has used it themselves may not have heard that it worked.
pub fn used_up() -> Page {
    page("Knujia", &mark(0, "reading", "huge", None), &html! {
        h1 { "This invitation isn’t good any more." }
        p class="lead" { "Each is for one person and seven days. Ask for a new one." }
        p { a href="/in" { "I have used it myself" } }
    })
}

/// `line` is for whoever has no passkey here.
pub fn sign_in(line: &str) -> Page {
    page("Knujia", &waiting(), &html! {
        h1 { "Welcome back." }
        form data-door="use" { button class="primary" { "Sign in" } }
        p class="lead" { "No passkey on this device? Type this on a computer that is connected already:" }
        p class="line" { code { (line) } }
    })
}

/// Somebody has opened a link that a computer of `whose` has made.
pub fn enter(code: &str, whose: &str, who: Option<&str>) -> Page {
    page("Knujia", &waiting(), &html! {
        h1 { "Come in as " (whose) "?" }
        @if let Some(who) = who { p class="lead" { "This browser is " (who) "’s so far." } }
        form data-door="enter" data-code=(code) { button class="primary" { "Come in" } }
    })
}

/// A new project begins with its name. Its page then says how agents come in.
pub fn new_project(is_far: bool) -> Page {
    page("New project", &waiting(), &html! {
        h1 { label for="name" { "What is your new project called?" } }
        form method="post" action="/new" {
            input id="name" name="name" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="50" required autofocus;
            button class="primary" { "Begin" }
        }
        p class="lead" { a href="/new/github" { "Bring one from GitHub" } }
        p class="lead" {
            "Are its files there already? "
            @if is_far { a href="/in" { "Connect the computer that has them." } } @else { "Type " code { "~/.knujia/bin/knujia init" } " in their folder, and they are a project, with all that Git knows of them." }
        }
    })
}

/// A project in which nobody has worked yet. It is live, so it goes on by itself.
pub fn agents(found: &Found, is_far: bool) -> Html {
    html! {
        section class="begin" {
            (waiting())
            h1 { "Now connect your agents to " (found.name) "." }
            p class="lead" { "Give this to one of them, or type it in a terminal, in the folder where your projects are." }
            @if is_far { p class="line" data-line data-project=(found.address()) { code { "…" } } }
            @else { p class="line" { code { "mkdir " (found.name) " && cd " (found.name) " && ~/.knujia/bin/knujia init " (found.name) } } }
            button class="primary" data-copy { "Copy" }
            p class="lead" { @if is_far { "It works once, within ten minutes. " } "This page goes on by itself as soon as one of them works here." }
            p class="trouble" data-trouble role="alert" hidden {}
        }
    }
}

/// The line for a computer. The script puts it there, because it has a code in it that is only for this moment.
pub fn computer(project: Option<&str>) -> Page {
    page("Your computer", &waiting(), &html! {
        h1 { @if let Some(project) = project { "Bring " (project) " to your computer." } @else { "Connect a computer." } }
        p class="lead" { "Type this in a terminal, in the folder where your projects are, or give it to your agent." }
        p class="line" data-line data-project=[project] { code { "…" } }
        button class="primary" data-copy { "Copy" }
        p class="lead" { "It works once, within ten minutes." }
        p { a href="/projects" { "Go to your projects" } }
        p { a href="/account" { "What opens your account" } }
    })
}

/// The hub has gone back in time, so whoever was sent away just before is back. Only the owner knows.
pub fn who_may_be_in(found: &Found, team: &[String], was_open: bool) -> Page {
    let row = |name: &str, value: &str, text: &str| html! { li { label { b { (text) } input type="checkbox" name=(name) value=(value) checked; } } };
    page("Who may still be in?", &waiting(), &html! {
        h1 { "Who may still be in " (found.name) "?" }
        p class="lead" { "The hub has lost its last minutes. Whoever you sent away in them is back, so nobody else gets in until you have looked." }
        form method="post" action={ (home(found)) "/looked" } data-touch {
            ul class="ways" {
                @for person in team.iter().filter(|person| **person != found.owner) { (row("stay", person, person)) }
                @if was_open { (row("open", "yes", "Everybody may look at it")) }
            }
            button class="primary" { "That’s right" }
        }
        p { a href="/account" { "Did you sign out a computer? Look at what opens your account" } }
    })
}

/// What a computer says itself stands in quotes, so that none can pass as a browser.
fn name(label: &str) -> String {
    match label.strip_prefix(BROWSER) {
        Some(kind) => format!("a browser on {kind}"),
        None if label.is_empty() => "a computer".into(),
        None => format!("“{label}”"),
    }
}

/// The same at the beginning of a line.
fn row(way: &Way) -> String {
    let name = name(&way.label);
    name.strip_prefix("a ").map(str::to_string).unwrap_or(name)
}

/// `here` is the browser that shows it. `came` are the numbers of invitations from what was just thrown out.
pub fn account(who: &str, ways: &[Way], here: Option<i64>, came: &str, more: &Html) -> Page {
    let came: Vec<_> = came.split(',').filter_map(|id| id.parse().ok()).collect();
    let came: Vec<_> = ways.iter().filter(|way| way.is_in && came.contains(&way.id)).filter_map(|way| Some((way, way.guest.as_ref()?))).collect();
    let of = |kind| ways.iter().filter(move |way| way.kind == kind);
    let has_sure = ways.iter().any(Way::is_sure);
    // Without one, whoever came in first can do it without a touch: see `People::first` in the hub.
    let needs_touch = |way: &Way| way.kind == "passkey" && !way.waits() && has_sure;
    let shut = |way: &Way, word: &str| html! { form data-door="shut" data-kind=(way.kind) data-id=(way.id) data-agrees=[needs_touch(way).then_some("")] { button class="quiet-link" { (word) } } };
    let hours = |way: &Way| many(way.hours() as usize, "hour");
    let new: Vec<_> = of("passkey").filter(|way| !way.is_sure()).collect();
    page("Settings", &waiting(), &html! {
        @if !came.is_empty() {
            h1 { "Did you invite them?" }
            p class="lead" { "They came in by an invitation from what you have just thrown out." }
            ul class="ways" {
                @for (way, guest) in &came {
                    li { span { b class="named" { (guest) } small { "In " (way.label) ", " (time(way.at)) } } form method="post" action={ "/" (way.label) "/away" } data-touch { input type="hidden" name="person" value=(guest); button class="quiet-link" { "Send away" span class="unseen" { ": " (guest) } } } }
                }
            }
        }
        @for (i, way) in new.iter().enumerate() {
            @if i == 0 && came.is_empty() { h1 { "Was that you?" } } @else { h2 class="asks" { "Was that you?" } }
            p class="lead" { "A passkey was made with " (name(way.by.as_ref().map_or(&way.label, |(_, label)| label))) ", " (time(way.at)) ". It opens your account" @if way.waits() { " in " (hours(way)) } "." }
            @if has_sure { form data-door="agree" data-id=(way.id) { button class="primary" { "Yes, that was me" } } }
            // Whoever has made it there makes the next one as well, and what waits goes with the computer it is from.
            @match &way.by {
                Some((id, label)) if here != Some(*id) && has_sure => { form data-door="shut" data-kind="computer" data-id=(id) { button class="quiet-link" { "No, throw out " (name(label)) } } }
                _ => { (shut(way, "No, remove it")) }
            }
        }
        @if came.is_empty() && new.is_empty() { h1 { "What opens your account" } }
        h2 { "Computers and browsers" }
        ul class="ways" {
            @for way in of("computer") {
                li { span { b class="named" { (row(way)) } small { @if here == Some(way.id) { "This one" } @else { (time(way.at)) } } } @if here == Some(way.id) { form data-door="out" { button class="quiet-link" { "Sign out" } } } @else { (shut(way, "Throw out")) } }
            }
        }
        p { a href="/in" { "Connect a computer" } }
        h2 { "Passkeys" }
        @if of("passkey").next().is_some() { p { "Whatever has come in with one goes with it." } }
        ul class="ways" {
            @for way in of("passkey") {
                li { span { b class="named" { (row(way)) } small { @if way.waits() { "Counts in " (hours(way)) } @else { (time(way.at)) } } } (shut(way, "Remove")) }
            }
        }
        form data-door="add" data-name=(who) { button class="quiet-link" { "Add a passkey on this device" } }
        @if of("invitation").next().is_some() {
            h2 { "Invitations" }
            ul class="ways" {
                @for way in of("invitation") {
                    li { span { b { (way.label) } small { @if let Some(guest) = &way.guest { a href={ "/" (way.label) "/team" } { (guest) " came by it" } ", " (time(way.at)) } @else { "Open, from " (time(way.at)) } } } @if way.guest.is_none() { (shut(way, "Take back")) } }
                }
            }
        }
        (more)
    })
}
