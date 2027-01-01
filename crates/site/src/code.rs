//! The only page with code on it: a file, and beside each part the change that made it and why.
//! Nobody gets here without pressing the name of a file.

use crate::page::{Page, count, many, time};
use knujia_code::Colour;
use knujia_core::Result;
use knujia_core::reply::written_out;
use knujia_hub::show::Visit;
use knujia_hub::show::sheet::{Line, Origin, Place, Sheet};
use knujia_hub::view::{about::picture, short};
use knujia_hub::Project;
use maud::{Html, html};

/// More of a reason than this is on the page of the change.
const REASON: usize = 220;
/// What is written in sentences, without an end to its lines.
const PROSE: [&str; 3] = [".md", ".markdown", ".txt"];
/// So many letters of them fit beside a reason.
const WIDE: usize = 110;

pub fn code(project: &Project, visit: &Visit, what: &str) -> Result<Page> {
    let (path, html) = match project.place(visit, what)? {
        Place::File(sheet) => (sheet.path.clone(), file(visit.base, &sheet)),
        Place::Folder { path, entries, more } => {
            let list = html! {
                (title(visit.base, &path))
                ul class="files" {
                    // Folders first, as everybody knows it.
                    @for e in entries.iter().filter(|e| e.is_dir).chain(entries.iter().filter(|e| !e.is_dir)) {
                        li { a href=(visit.to(&format!("{path}/{}{}", e.name, if e.is_dir { "/" } else { "" }))) { b { (written_out(&e.name)) @if e.is_dir { "/" } } @if !e.about.is_empty() { small { (e.about) } } } }
                    }
                }
                @if more > 0 { p class="rest" { "and " (count(more)) " more" } }
            };
            (path, list)
        }
    };
    let name = path.rsplit('/').next().unwrap_or_default();
    Ok(Page { title: format!("{} · {}", written_out(name), project.name), class: "wide", own: &["code"], parts: vec![("code", html)], foot: None })
}

/// The path, where every folder leads to what is in it.
fn title(base: &str, path: &str) -> Html {
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folders = above.match_indices('/').map(|(at, _)| &above[..at]).chain([above]).filter(|folder| !folder.is_empty());
    let visit = |to: &str| Visit::address(base, &format!("{to}/"));
    html! { header class="path" { h1 { @for folder in folders { a href=(visit(folder)) { (written_out(folder.rsplit('/').next().unwrap_or_default())) } "/" wbr; } b { (written_out(name)) } } } }
}

fn file(base: &str, sheet: &Sheet) -> Html {
    let last = sheet.first + sheet.lines.len() - 1;
    let is_prose = PROSE.iter().any(|end| sheet.path.ends_with(end));
    let is_empty = |line: &&Line| line.iter().all(|(_, text)| text.trim().is_empty());
    let tall = |line: &Line| if is_prose { 1 + line.iter().map(|(_, text)| text.chars().count()).sum::<usize>() / WIDE } else { 1 };
    // The empty lines at the end of a part keep its reason apart from the next one.
    let room = |part: &[Line]| part.iter().rev().skip_while(is_empty).map(tall).sum::<usize>().max(1);
    html! {
        (title(base, &sheet.path))
        @if let Some(bytes) = sheet.is_data {
            @if picture(&sheet.path).is_some() { img class="picture" src={ (Visit::address(base, &format!("about/{}", sheet.path))) "?top" } alt=(sheet.path); }
            @else { p class="lead" { "This is no text. It has " (many(bytes, "byte")) "." } }
        } @else {
            div class={ "code" @if is_prose { " prose" } } {
                @if sheet.first > 1 { (rest(base, sheet, 1, sheet.first - 1)) }
                @for part in &sheet.parts {
                    section {
                        @if let Some(by) = &part.by { (beside(base, by, room(&sheet.lines[part.lines.clone()]))) }
                        pre { code { @for at in part.lines.clone() { (line(sheet, sheet.first + at, &sheet.lines[at])) } } }
                    }
                }
                @if last < sheet.count { (rest(base, sheet, last + 1, sheet.count)) }
            }
        }
    }
}

fn rest(base: &str, sheet: &Sheet, from: usize, to: usize) -> Html {
    html! { a class="rest" href=(Visit::address(base, &format!("{}:{from}-{to}", sheet.path))) { (many(to + 1 - from, "more line")) } }
}

/// It takes no more room than its part has, so that the code never has gaps.
fn beside(base: &str, Origin { change, why }: &Origin, room: usize) -> Html {
    html! {
        aside style={ "--room:" (room) } { a href={ (base) "/" (change.id) } {
            b { (change.title) }
            @if !why.is_empty() { p { (short(why, REASON)) } }
            small { @if !change.who.name.is_empty() { (change.who.name) " · " } @if change.at > 0 { (time(change.at)) } }
        } }
    }
}

/// Its number is there, but only seen by whoever points at the line.
fn line(sheet: &Sheet, n: usize, line: &Line) -> Html {
    let is_chosen = sheet.chosen.as_ref().is_some_and(|chosen| chosen.contains(&n));
    // The browser goes to where the focus is, so this needs no script.
    let is_first = sheet.chosen.as_ref().is_some_and(|chosen| *chosen.start() == n);
    html! {
        span id={ "L" (n) } data-n=(n) class=[is_chosen.then_some("chosen")] tabindex=[is_first.then_some("-1")] autofocus[is_first] {
            (pieces(line)) "\n"
        }
    }
}

/// A line with its colours.
pub(crate) fn pieces(line: &Line) -> Html {
    html! {
        @for (colour, text) in line { @match colour {
            None => (text),
            Some(Colour::Comment) => i class="c" { (text) },
            Some(Colour::Value) => i class="v" { (text) },
            Some(Colour::Word) => i class="w" { (text) },
            Some(Colour::Name) => i class="n" { (text) },
        } }
    }
}
