//! The chat: everybody in the project, and the only field on the whole site.

use crate::code::pieces;
use crate::document;
use crate::marks::mark;
use crate::page::{Page, alone, count, many, time};
use crate::pages::some;
use crate::people;
use knujia_core::ids::{MessageId, Ref};
use knujia_core::reply::written_out;
use knujia_core::{Hash, Result, err};
use knujia_hub::rows::{Meant, Point};
use knujia_hub::Project;
use knujia_hub::view::about::{Document, is_document};
use knujia_hub::view::{Line, Part, Somebody, Talk};
use maud::{Html, html};
use std::fmt::Write;

/// So many of those who talk stand on a fold.
const CAST: usize = 4;
/// Of what agents said to each other last, one sees so many messages.
const LATELY: usize = 12;

/// The newest messages, or those around one that somebody was sent to.
pub fn page(project: &Project, base: &str, who: &str, at: Option<MessageId>) -> Result<Page> {
    let before = at.map(|id| MessageId(id.0.saturating_add(20)));
    let talk = project.talk(who, before)?;
    Ok(Page {
        title: format!("Chat · {}", project.name),
        class: "wide",
        own: &["document", "code", "chat"],
        parts: vec![("talk", draw(base, who, &talk, at)), ("names", names(&project.names()?))],
        foot: Some(field(base, None)),
    })
}

/// One closed fold on its own page: whoever has no script opens it here, and the script fetches it when opened.
pub fn fold_page(project: &Project, base: &str, who: &str, from: MessageId, to: MessageId) -> Result<Page> {
    let lines = project.fold(who, from, to)?;
    if lines.is_empty() {
        return Err(err!("not_found", "There are no such messages.").status(404));
    }
    let body = html! {
        h1 class="unseen" { "Chat" }
        a class="older" href={ (base) "/chat" } { "Back to chat" }
        (all(base, who, &lines))
    };
    Ok(Page { title: format!("Chat · {}", project.name), class: "wide", own: &["document", "code", "chat"], parts: vec![("talk", body)], foot: None })
}

fn draw(base: &str, who: &str, talk: &Talk, at: Option<MessageId>) -> Html {
    html! {
        h1 class="unseen" { "Chat" }
        @if let Some(id) = talk.older { a class="older" href={ (base) "/chat/" (id) } { "Earlier" } }
        @if talk.parts.is_empty() { (alone(&mark(0, "waiting", "huge", None), &html! { h2 { "Nobody has said anything yet." } }, "Everybody in this project reads what you write here, and so do their agents.")) }
        (list(base, who, &talk.parts, at, true))
    }
}

/// What was said about a change or about work in line, and the field for more of it. That is in the chat too.
pub fn about(project: &Project, base: &str, who: &str, thing: &Ref) -> Result<(Vec<(&'static str, Html)>, Html)> {
    let all = project.said_about(who, thing)?;
    // Below a change or task there are few messages, and their IDs aren't contiguous in the chat, so draw folds inline.
    let said = html! { @if !all.is_empty() { section class="said" { h2 { "Said about it" } (list(base, who, &all, None, false)) } } };
    Ok((vec![("said", said), ("names", names(&project.names()?))], field(base, Some(thing))))
}

fn list(base: &str, who: &str, parts: &[Part], at: Option<MessageId>, lazy: bool) -> Html {
    let last = parts.iter().rposition(|part| matches!(part, Part::Between(_)));
    // An exchange is known by how it begins: that stays while it grows, and when another one begins. Only the first on the page loses its beginning.
    let begin = |i: usize, lines: &[Line]| if i == 0 { "f-".into() } else { format!("f-{}", lines[0].id) };
    html! {
        ol class="talk" { @for (i, part) in parts.iter().enumerate() { @match part {
            Part::Open(lines) => (said(base, who, lines)),
            Part::Between(lines) => {
                @let is_last = Some(i) == last;
                li data-key=(begin(i, lines)) { @if is_last { (lately(base, who, lines, at, lazy)) } @else { (fold(base, who, lines, at.is_some_and(|id| lines.iter().any(|l| l.id == id)), lazy)) } }
            }
        } } }
    }
}

fn face(who: &Somebody, class: &str) -> Html {
    people::face(&who.name, who.n, "", class, None)
}

/// What somebody says, one after the other.
fn said(base: &str, viewer: &str, lines: &[Line]) -> Html {
    let (first, who) = (&lines[0], &lines[0].by);
    if who.name.is_empty() {
        // The hub itself, and nobody can answer it.
        return html! { @for l in lines { li class="told" id=(l.id) data-key=(l.id) { div class="words document" { (words(base, l)) } small { (time(l.at)) } } } };
    }
    html! {
        li class="say" data-key=(first.id) style=[first.below.as_ref().map(|(deep, _)| format!("--deep:{deep}"))] {
            (face(who, ""))
            div {
                p class="who" { b { (who.name) } @if let Some((_, whom)) = &first.below { span class="unseen" { " answers " (whom) } } @if let Some(owner) = &who.owner { small { (owner) "’s" } } small { (time(first.at)) } }
                @for l in lines { (line(base, viewer, l)) }
            }
        }
    }
}

fn line(base: &str, viewer: &str, l: &Line) -> Html {
    // Whoever opens the page has read it (`saw` runs in `talk`), so never show the viewer themselves as unread.
    let waits: Vec<&str> = l.waits_for.iter().map(String::as_str).filter(|name| *name != viewer).collect();
    html! {
        div id=(l.id) tabindex="-1" class={ "line" @if l.is_for_me { " mine" } } {
            @if let Some((id, who, text)) = &l.answers { a class="re" href={ (base) "/chat/" (id) } { (who) ": " (text) } }
            div class="words document" { (words(base, l)) }
            @for (n, p) in files(l).filter(|(_, p)| is_picture(p)) { a class="place shown" href=(address(base, l.id, n)) { img src=(source(base, l.id, n)) alt=(p.said) loading="lazy"; } }
            @if files(l).any(|(_, p)| !is_picture(p)) { div class="others" {
                @for (n, p) in files(l).filter(|(_, p)| !is_picture(p)) { a class="place about" href=(address(base, l.id, n)) { b { (written_out(&p.said)) } } }
            } }
            @for about in &l.about { @match about.change {
                Some(id) => a class="about" href={ (base) "/" (id) } { b { (about.word) } span { (about.title) } },
                None => p class="about" { b { (about.word) } span { (about.title) } },
            } }
            @if !waits.is_empty() { small { (some(&waits)) (if waits.len() == 1 { " hasn’t" } else { " haven’t" }) " read it yet" } }
            button type="button" class="reply" data-to=(l.id) data-who=(l.by.name) { "Reply" span class="unseen" { " to " (l.by.name) } }
        }
    }
}

/// Cheap fingerprint of what can change inside a closed fold (messages, unread receipts, landed refs),
/// so an open fold re-fetches when someone reads a message in it.
fn fold_version(viewer: &str, lines: &[Line]) -> String {
    let mut key = String::new();
    for l in lines {
        _ = write!(key, "{}:", l.id);
        for who in &l.waits_for {
            if who != viewer {
                key.push_str(who);
                key.push(',');
            }
        }
        for about in &l.about {
            if let Some(id) = about.change {
                _ = write!(key, "{id},");
            }
        }
        key.push(';');
    }
    Hash::of(key.as_bytes()).to_string()[..8].into()
}

/// What agents say to each other is one line until somebody wants to read it.
fn fold(base: &str, viewer: &str, lines: &[Line], open: bool, lazy: bool) -> Html {
    let mut cast: Vec<&Somebody> = vec![];
    lines.iter().flat_map(|l| std::iter::once(&l.by).chain(l.names.iter().map(|(_, who)| who))).for_each(|who| if !cast.contains(&who) { cast.push(who) });
    let last = &lines[lines.len() - 1];
    let defer = lazy && !open;
    let url = defer.then(|| format!("{base}/chat/{}-{}", lines[0].id, last.id));
    let fv = defer.then(|| fold_version(viewer, lines));
    html! {
        details class="between" open[open] data-fold=[url.as_deref()] data-fv=[fv.as_deref()] {
            summary {
                span class="cast" { @for who in cast.iter().take(CAST) { (face(who, "")) } }
                (begins(last))
                @if lines.len() > 1 { small { (count(lines.len() - 1)) " more" } }
            }
            @if let Some(url) = &url { p class="older-fold" { a href=(url) { "Read " (many(lines.len(), "message")) } } } @else { (all(base, viewer, lines)) }
        }
    }
}

/// The last time they did, one sees them talk: a line for each of the newest messages, which opens to all of it.
fn lately(base: &str, viewer: &str, lines: &[Line], at: Option<MessageId>, lazy: bool) -> Html {
    let few = if lines.len() == LATELY + 1 { lines.len() } else { LATELY.min(lines.len()) };
    let (before, newest) = lines.split_at(lines.len() - few);
    let open_before = at.is_some_and(|id| before.iter().any(|l| l.id == id));
    html! {
        @if !before.is_empty() {
            @let defer = lazy && !open_before;
            @let url = defer.then(|| format!("{base}/chat/{}-{}", before[0].id, before[before.len() - 1].id));
            @let fv = defer.then(|| fold_version(viewer, before));
            details class="between" open[open_before] data-fold=[url.as_deref()] data-fv=[fv.as_deref()] {
                summary { (count(before.len())) " more" }
                @if let Some(url) = &url { p class="older-fold" { a href=(url) { "Read " (many(before.len(), "message")) } } } @else { (all(base, viewer, before)) }
            }
        }
        ol class="lately" { @for l in newest { li data-key=(l.id) {
            details class="between" open[at == Some(l.id)] { summary { span class="cast" { (face(&l.by, "")) } (begins(l)) small { (time(l.at)) } } (line(base, viewer, l)) }
        } } }
    }
}

fn all(base: &str, viewer: &str, lines: &[Line]) -> Html {
    html! { ol class="talk" { @for some in lines.chunk_by(|a, b| a.by == b.by) { (said(base, viewer, some)) } } }
}

fn begins(l: &Line) -> Html {
    html! { span class="begins" { b { (l.by.name) } " " span { (l.text.trim_start().lines().next().unwrap_or_default().replace(['`', '*'], "")) } } }
}

/// The text, with a face for whoever is addressed in it, and a link for every place that it means.
fn words(base: &str, l: &Line) -> Html {
    let mut said: Vec<_> = l.names.iter().map(|(written, who)| (format!("@{written}"), 0, html! { span class="at" { (face(who, "")) (who.name) } })).collect();
    let places = l.points.iter().enumerate().filter(|(_, p)| p.kind != Meant::File && !p.said.is_empty());
    said.extend(places.map(|(n, p)| {
        let (above, name) = p.said.split_at(p.said.rfind('/').map_or(0, |at| at + 1));
        (p.said.clone(), p.which as usize, html! { a class="place" href=(address(base, l.id, n)) { @if !above.is_empty() { small { (written_out(above)) } } (written_out(name)) } })
    }));
    document::words(base, &l.text, &said)
}

fn address(base: &str, message: MessageId, n: usize) -> String {
    format!("{base}/chat/{message}/{n}")
}

fn source(base: &str, message: MessageId, n: usize) -> String {
    format!("{base}/shown?of={}&n={n}", message.0)
}

/// The files that came with a message: a picture is there at once, and of anything else its name.
fn files(l: &Line) -> impl Iterator<Item = (usize, &Point)> {
    l.points.iter().enumerate().filter(|(_, p)| p.kind == Meant::File)
}

fn is_picture(p: &Point) -> bool {
    p.name.starts_with("image/")
}

/// What a message points at, as whoever wrote it saw it. The script shows it on top of the chat.
pub fn pointed(project: &Project, base: &str, message: MessageId, n: usize) -> Result<Page> {
    let it = project.pointed(message, n)?;
    let (p, src) = (&it.point, source(base, message, n));
    let (above, name) = if p.kind == Meant::File { ("", &*p.said) } else { p.path.split_at(p.path.rfind('/').map_or(0, |at| at + 1)) };
    let lines = match (p.first, p.last) {
        (0, _) => String::new(),
        (first, last) if first == last => format!(" line {first}"),
        (first, last) => format!(" lines {first} to {last}"),
    };
    let code = html! { div class="code" { pre tabindex="0" { code { @for (n, line) in it.lines.iter().enumerate() { span data-n=(n + usize::try_from(p.first).unwrap_or(0).max(1)) { (pieces(line)) "\n" } } } } } };
    let shown = html! {
        header class="path" { h1 { (written_out(above)) b { (written_out(name)) } (lines) } @if !it.now.is_empty() { p { (it.now) } } }
        @match it.kind.split('/').next() {
            Some("image") => img src=(src) alt=(name);,
            Some("video") => video src=(src) controls playsinline aria-label=(name) {},
            _ if it.kind == "text/html" => iframe src=(src) sandbox="allow-scripts" title=(name) {},
            // Agents read all that is in it, and a document has places that one doesn't see. So some lines of one stand there
            // as they are, and so does one with a comment; of any other the source is there too.
            _ if is_document(&p.path) && p.first == 0 && !it.data.windows(4).any(|part| part == b"<!--") => {
                details class="source" { summary { "Source" } (code) }
                div class="document" { (document::draw(base, "", &Document { path: p.path.clone(), text: String::from_utf8_lossy(&it.data).into_owned() })) }
            },
            _ => (code),
        }
    };
    Ok(Page { title: format!("{name} · {}", project.name), class: "wide", own: &["document", "code", "chat"], parts: vec![("place", shown)], foot: None })
}

/// Whom one can address. The script offers them as soon as somebody writes an "@".
fn names(all: &[Somebody]) -> Html {
    html! { ul id="everybody" hidden { @for who in all { li role="option" data-key=(who.name) data-name=(who.name) { (face(who, "")) b { (who.name) } small { (who.owner.as_ref().map_or_else(|| if who.n.is_some() { String::new() } else { "a person".into() }, |owner| format!("{owner}’s"))) } } } } }
}

fn field(base: &str, about: Option<&Ref>) -> Html {
    let hint = if about.is_some() { "Say something, or @ somebody" } else { "Write to everybody, or @ somebody" };
    html! {
        // Below a change it is the end of the page. Only the chat is there for writing, so only there it floats.
        form class={ "shell " (if about.is_some() { "still" } else { "glass" }) } method="post" action={ (base) "/say" } {
            ul class="pick" id="pick" role="listbox" aria-label="Whom you mean" hidden {}
            p class="to" hidden { span { "Reply to " b {} } button type="button" { "Don’t reply" } }
            input type="hidden" name="to" value=[about];
            div class="write" {
                textarea name="text" rows="1" maxlength="20000" required placeholder=(hint) aria-label=(hint) role="combobox" aria-autocomplete="list" aria-expanded="false" aria-controls="pick" {}
                div class="tags" aria-hidden="true" {}
            }
            button class="primary" aria-label="Send" { svg viewBox="0 0 24 24" { path d="M12 19V5M6 11l6-6 6 6" {} } }
        }
    }
}
