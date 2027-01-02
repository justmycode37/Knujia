//! One change: what, why, what was decided against, who looked at it, and how much it is. Work that is
//! in line has the same page, and goes on at the change that it becomes.

use crate::chat;
use crate::page::{Page, count, lines, time};
use crate::people::look;
use crate::proof::stage;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, Ref, SubmissionId};
use knujia_core::reply::written_out;
use knujia_core::time::Millis;
use knujia_hub::Project;
use knujia_hub::rows::Landing;
use knujia_hub::show::Visit;
use knujia_hub::view::change::{How, Size, Touched};
use knujia_hub::view::{Face, Proof, Still, Whole};
use maud::{Html, html};

/// So many files stand there by themselves.
const FEW: usize = 8;

pub fn change(project: &Project, base: &str, who: &str, id: ChangeId) -> Result<Page> {
    let whole = project.whole(id)?;
    let size = project.size(id)?;
    page(project, base, who, &Ref::Change(id), &whole.change.title, &body(base, &whole, &size))
}

/// The `"change"` part HTML for a landed change, separated so `/live` can reuse the immutable `Size`.
pub(crate) fn article(base: &str, whole: &Whole, size: &Size) -> Html {
    html! { article class="proof" { (body(base, whole, size)) } }
}

fn body(base: &str, whole: &Whole, size: &Size) -> Html {
    let c = &whole.change;
    let id = c.id;
    // If a scene breaks, whoever made it stands here instead.
    let is_alone = matches!(c.proof, None | Some(Proof::Scene(_)));
    html! {
        (head(&c.title, match &whole.still {
            Still::Here => &c.say,
            Still::Going => "Somebody is taking it back. It goes as soon as everything is checked.",
            Still::Stuck(why) => why,
            Still::Gone => "This was taken back.",
        }, &c.who, is_alone, c.at))
        (stage(base, c, false))
        @if matches!(c.proof, Some(Proof::Pair(..))) {
            fieldset class="which" data-key="which" {
                legend class="skip" { "Which one you see" }
                label { input type="radio" name="which" value="was"; "Before" }
                label { input type="radio" name="which" value="now" checked; "Now" }
            }
        }
        (rest(base, size, &whole.why, &whole.ruled_out, &whole.checked_on))
        // The first one is the project itself.
        @if id.0 > 1 && matches!(whole.still, Still::Here | Still::Stuck(_)) { (take_back(base, id)) }
    }
}

/// It opens first, so that nobody does it by touching a word.
fn take_back(base: &str, id: ChangeId) -> Html {
    html! {
        details class="undo" data-key="undo" {
            summary { "Take it back" }
            form method="post" action={ (base) "/undo" } {
                input type="hidden" name="change" value=(id);
                input name="why" maxlength="2000" autocomplete="off" placeholder="What is wrong with it?" aria-label="What is wrong with it?";
                button class="primary" { "Take it back" }
            }
        }
    }
}

pub fn handed(project: &Project, base: &str, who: &str, id: SubmissionId) -> Result<Page> {
    let h = project.handed(id)?;
    if let Some(id) = h.change {
        return change(project, base, who, id);
    }
    let how = match h.state {
        Landing::Open => "It is in line, and lands when everything is checked.",
        Landing::Changes => "It isn’t ready yet. Whoever made it goes on with it.",
        _ => "It hasn’t landed.",
    };
    page(project, base, who, &Ref::Submission(id), &h.title, &html! { (head(&h.title, how, &h.who, true, h.at)) (rest(base, &h.size, &h.why, &h.ruled_out, "")) })
}

pub fn page(project: &Project, base: &str, who: &str, thing: &Ref, title: &str, inside: &Html) -> Result<Page> {
    let mut parts = vec![("change", html! { article class="proof" { (inside) } })];
    let (said, field) = chat::about(project, base, who, thing)?;
    parts.extend(said);
    Ok(Page { title: format!("{title} · {}", project.name), class: "wide", own: &["document", "code", "change", "numbers", "chat"], parts, foot: Some(field) })
}

fn head(title: &str, say: &str, who: &Face, is_alone: bool, at: Millis) -> Html {
    html! {
        header { h1 { (title) } @if !say.is_empty() { p class="lead" { (say) } } }
        div class="by" { @if is_alone { (look(who, "", None)) } p { b { (who.name) } small { (time(at)) } } }
    }
}

fn rest(base: &str, size: &Size, why: &str, ruled_out: &str, checked_on: &str) -> Html {
    let (first, others) = size.touched.split_at(size.touched.len().min(FEW));
    html! {
        dl class="numbers" {
            @if let Some((added, removed)) = size.lines.filter(|lines| *lines != (0, 0)) { div { dt { "Lines" } dd { (lines(added, removed)) } } }
            @if size.files > 0 { div { dt { "Files" } dd { (count(size.files)) } } }
        }
        dl class="facts" {
            @if !why.is_empty() { dt { "Why" } dd { (why) } }
            @if !ruled_out.is_empty() { dt { "Decided against" } dd { (ruled_out) } }
            @if !checked_on.is_empty() { dt { "Checked on" } dd { (checked_on) } }
            @if !size.seen_by.is_empty() { dt { "Looked at by" } dd class="seen" { @for face in &size.seen_by { span { (look(face, "", None)) (face.name) } } } }
            @if !first.is_empty() {
                dt { "What it touches" }
                dd {
                    (files(base, first))
                    @if !others.is_empty() { details data-key="files" { summary { "and " (count(size.files - first.len())) " more" } (files(base, others)) @if size.files > size.touched.len() { p class="rest" { "and " (count(size.files - size.touched.len())) " more" } } } }
                }
            }
        }
    }
}

/// Whoever wants to see the code presses a name.
fn files(base: &str, all: &[Touched]) -> Html {
    html! {
        ul class="files" { @for file in all {
            @let (above, name) = file.path.rsplit_once('/').map_or(("", &*file.path), |_| file.path.split_at(file.path.rfind('/').map_or(0, |at| at + 1)));
            @let (above, name) = (written_out(above), written_out(name));
            li {
                @if file.how == How::Gone { span { (above) b { (name) } } } @else { a href=(Visit::address(base, &file.path)) { (above) b { (name) } } }
                @match &file.how { How::Changed => {}, How::New => small { "new" }, How::Gone => small { "deleted" }, How::Moved(from) => small { "was " (written_out(from)) } }
            }
        } }
    }
}
