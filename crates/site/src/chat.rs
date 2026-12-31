//! The chat: everybody in the project, and the only field on the whole site.

use crate::document;
use crate::marks::mark;
use crate::page::{Page, alone, count, time};
use crate::pages::some;
use crate::people;
use knujia_core::Result;
use knujia_core::ids::{MessageId, Ref};
use knujia_hub::Project;
use knujia_hub::view::{Line, Part, Somebody, Talk};
use maud::{Html, html};

/// So many of those who talk stand on a fold.
const CAST: usize = 4;

/// The newest messages, or those around one that somebody was sent to.
pub fn page(project: &Project, base: &str, who: &str, at: Option<MessageId>) -> Result<Page> {
    let before = at.map(|id| MessageId(id.0.saturating_add(20)));
    let talk = project.talk(who, before)?;
    Ok(Page {
        title: format!("Chat · {}", project.name),
        class: "wide",
        own: &["document", "chat"],
        parts: vec![("talk", draw(base, &talk)), ("names", names(&project.names()?))],
        foot: Some(field(base, None)),
    })
}

fn draw(base: &str, talk: &Talk) -> Html {
    html! {
        h1 class="unseen" { "Chat" }
        @if let Some(id) = talk.older { a class="older" href={ (base) "/chat/" (id) } { "Earlier" } }
        @if talk.parts.is_empty() { (alone(&mark(0, "waiting", "huge", None), &html! { h2 { "Nobody has said anything yet." } }, "Everybody in this project reads what you write here, and so do their agents.")) }
        (list(base, &talk.parts))
    }
}

/// What was said about a change or about work in line, and the field for more of it. That is in the chat too.
pub fn about(project: &Project, base: &str, who: &str, thing: &Ref) -> Result<(Vec<(&'static str, Html)>, Html)> {
    let all = project.said_about(who, thing)?;
    let said = html! { @if !all.is_empty() { section class="said" { h2 { "Said about it" } (list(base, &all)) } } };
    Ok((vec![("said", said), ("names", names(&project.names()?))], field(base, Some(thing))))
}

fn list(base: &str, parts: &[Part]) -> Html {
    html! {
        ol class="talk" { @for part in parts { @match part {
            Part::Open(lines) => (said(base, lines)),
            Part::Between(lines) => (fold(base, lines)),
        } } }
    }
}

fn face(who: &Somebody, class: &str) -> Html {
    people::face(&who.name, who.n, "", class, None)
}

/// What somebody says, one after the other.
fn said(base: &str, lines: &[Line]) -> Html {
    let (first, who) = (&lines[0], &lines[0].by);
    html! {
        li class="say" data-key=(first.id) {
            (face(who, ""))
            div {
                p class="who" { b { (who.name) } @if let Some(owner) = &who.owner { small { (owner) "’s" } } small { (time(first.at)) } }
                @for l in lines { (line(base, l)) }
            }
        }
    }
}

fn line(base: &str, l: &Line) -> Html {
    html! {
        div id=(l.id) tabindex="-1" class={ "line" @if l.is_for_me { " mine" } } {
            @if let Some((id, who, text)) = &l.answers { a class="re" href={ (base) "/chat/" (id) } { (who) ": " (text) } }
            div class="words document" { (words(base, l)) }
            @for about in &l.about { @match about.change {
                Some(id) => a class="about" href={ (base) "/change/" (id) } { b { (about.word) } span { (about.title) } },
                None => p class="about" { b { (about.word) } span { (about.title) } },
            } }
            @if !l.waits_for.is_empty() { small { (some(&l.waits_for)) (if l.waits_for.len() == 1 { " hasn’t" } else { " haven’t" }) " read it yet" } }
            button type="button" class="reply" data-to=(l.id) data-who=(l.by.name) { "Reply" span class="unseen" { " to " (l.by.name) } }
        }
    }
}

/// What agents say to each other is one line until somebody wants to read it.
fn fold(base: &str, lines: &[Line]) -> Html {
    let mut cast: Vec<&Somebody> = vec![];
    lines.iter().flat_map(|l| std::iter::once(&l.by).chain(l.names.iter().map(|(_, who)| who))).for_each(|who| if !cast.contains(&who) { cast.push(who) });
    let last = &lines[lines.len() - 1];
    html! {
        li data-key=(lines[0].id) {
            details class="between" {
                summary {
                    span class="cast" { @for who in cast.iter().take(CAST) { (face(who, "")) } }
                    span class="begins" { b { (last.by.name) } " " (last.text.lines().next().unwrap_or_default()) }
                    @if lines.len() > 1 { small { (count(lines.len() - 1)) " more" } }
                }
                ol class="talk" { @for some in lines.chunk_by(|a, b| a.by == b.by) { (said(base, some)) } }
            }
        }
    }
}

/// The text, and whoever is addressed in it with their face.
fn words(base: &str, l: &Line) -> Html {
    let said: Vec<_> = l.names.iter().map(|(written, who)| (format!("@{written}"), html! { span class="at" { (face(who, "")) (who.name) } })).collect();
    document::words(base, &l.text, &said)
}

/// Whom one can address. The script offers them as soon as somebody writes an "@".
fn names(all: &[Somebody]) -> Html {
    html! { ul id="everybody" hidden { @for who in all { li role="option" data-name=(who.name) { (face(who, "")) b { (who.name) } small { (who.owner.as_ref().map_or_else(|| if who.n.is_some() { String::new() } else { "a person".into() }, |owner| format!("{owner}’s"))) } } } } }
}

fn field(base: &str, about: Option<&Ref>) -> Html {
    let hint = if about.is_some() { "Say something, or @ somebody" } else { "Write to everybody, or @ somebody" };
    html! {
        // Below a change it is the end of the page. Only the chat is there for writing, so only there it floats.
        form class={ "shell " (if about.is_some() { "still" } else { "glass" }) } method="post" action={ (base) "/say" } {
            ul class="pick" id="pick" role="listbox" aria-label="Whom you mean" hidden {}
            p class="to" hidden { span { "Reply to " b {} } button type="button" { "Don’t reply" } }
            input type="hidden" name="to" value=[about];
            textarea name="text" rows="1" maxlength="20000" required placeholder=(hint) aria-label=(hint) role="combobox" aria-autocomplete="list" aria-expanded="false" aria-controls="pick" {}
            button class="primary" aria-label="Send" { svg viewBox="0 0 24 24" { path d="M12 19V5M6 11l6-6 6 6" {} } }
        }
    }
}
