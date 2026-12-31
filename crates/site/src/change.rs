//! One change: what, why, what was decided against, who looked at it, and how much it is. Work that is
//! in line has the same page, and goes on at the change that it becomes.

use crate::page::{Page, count, lines, time};
use crate::people::look;
use crate::proof::stage;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::time::Millis;
use knujia_hub::Project;
use knujia_hub::rows::Landing;
use knujia_hub::view::change::{How, Size, Touched};
use knujia_hub::view::{Face, Proof};
use maud::{Html, html};

/// So many files stand there by themselves.
const FEW: usize = 8;

pub fn change(project: &Project, base: &str, id: ChangeId) -> Result<Page> {
    let whole = project.whole(id)?;
    let c = &whole.change;
    // If a scene breaks, whoever made it stands here instead.
    let is_alone = matches!(c.proof, None | Some(Proof::Scene(_)));
    Ok(page(project, &c.title, &html! {
        (head(&c.title, if whole.is_gone { "This was taken back." } else { &c.say }, &c.who, is_alone, c.at))
        (stage(base, c, false))
        @if matches!(c.proof, Some(Proof::Pair(..))) {
            fieldset class="which" {
                legend class="skip" { "Which one you see" }
                label { input type="radio" name="which" value="was"; "Before" }
                label { input type="radio" name="which" value="now" checked; "Now" }
            }
        }
        (rest(&project.size(id)?, &whole.why, &whole.ruled_out))
    }))
}

pub fn handed(project: &Project, base: &str, id: SubmissionId) -> Result<Page> {
    let h = project.handed(id)?;
    if let Some(id) = h.change {
        return change(project, base, id);
    }
    let how = match h.state {
        Landing::Open => "It is in line, and lands when everything is checked.",
        Landing::Changes => "It isn’t ready yet. Whoever made it goes on with it.",
        _ => "It hasn’t landed.",
    };
    Ok(page(project, &h.title, &html! { (head(&h.title, how, &h.who, true, h.at)) (rest(&h.size, &h.why, &h.ruled_out)) }))
}

fn page(project: &Project, title: &str, inside: &Html) -> Page {
    let article = html! { article class="proof" { (inside) } };
    Page { title: format!("{title} · {}", project.name), class: "wide", own: &["change", "numbers"], parts: vec![("change", article)], foot: None }
}

fn head(title: &str, say: &str, who: &Face, is_alone: bool, at: Millis) -> Html {
    html! {
        header { h1 { (title) } @if !say.is_empty() { p class="lead" { (say) } } }
        div class="by" { @if is_alone { (look(who, "", None)) } p { b { (who.name) } small { (time(at)) } } }
    }
}

fn rest(size: &Size, why: &str, ruled_out: &str) -> Html {
    let (first, others) = size.touched.split_at(size.touched.len().min(FEW));
    html! {
        dl class="numbers" {
            @if let Some((added, removed)) = size.lines.filter(|lines| *lines != (0, 0)) { div { dt { "Lines" } dd { (lines(added, removed)) } } }
            @if size.files > 0 { div { dt { "Files" } dd { (count(size.files)) } } }
        }
        dl class="facts" {
            @if !why.is_empty() { dt { "Why" } dd { (why) } }
            @if !ruled_out.is_empty() { dt { "Decided against" } dd { (ruled_out) } }
            @if !size.seen_by.is_empty() { dt { "Looked at by" } dd class="cast" { @for face in &size.seen_by { span { (look(face, "", None)) (face.name) } } } }
            @if !first.is_empty() {
                dt { "What it touches" }
                dd {
                    (files(first))
                    @if !others.is_empty() { details { summary { "and " (count(size.files - first.len())) " more" } (files(others)) @if size.files > size.touched.len() { p class="rest" { "and " (count(size.files - size.touched.len())) " more" } } } }
                }
            }
        }
    }
}

fn files(all: &[Touched]) -> Html {
    html! {
        ul class="files" { @for file in all {
            @let (above, name) = file.path.rsplit_once('/').map_or(("", &*file.path), |_| file.path.split_at(file.path.rfind('/').map_or(0, |at| at + 1)));
            li {
                span { (above) b { (name) } }
                @match &file.how { How::Changed => {}, How::New => small { "new" }, How::Gone => small { "deleted" }, How::Moved(from) => small { "was " (from) } }
            }
        } }
    }
}
