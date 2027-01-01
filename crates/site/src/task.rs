//! One task: whether somebody is on it, and what has come of it.

use crate::change;
use crate::page::{Page, count, time};
use crate::people::look;
use knujia_core::Result;
use knujia_core::ids::{Ref, TaskId};
use knujia_hub::Project;
use knujia_hub::rows::TaskState;
use maud::html;

pub fn task(project: &Project, base: &str, who: &str, id: TaskId) -> Result<Page> {
    let t = project.one_task(id)?;
    let how = match t.state {
        TaskState::Open => "Nobody is on it.",
        // Who that is stands below.
        TaskState::Taken => "",
        TaskState::Done => "It is done.",
        TaskState::Cancelled => "Nobody needs it any more.",
    };
    change::page(project, base, who, &Ref::Task(id), &t.title, &html! {
        header { h1 { (t.title) } @if !how.is_empty() { p class="lead" { (how) } } }
        @if let Some((face, since)) = &t.on_it { div class="by" { (look(face, "", None)) p { b { (face.name) } small { "is on it, began " (time(*since)) } } } }
        @if !t.landed.is_empty() {
            ul class="rows" { @for c in &t.landed { li data-key=(c.id) {
                (look(&c.who, "", None))
                a href={ (base) "/" (c.id) } { b { (c.title) } small { (c.who.name) " · " (time(c.at)) } }
            } } }
            @if t.all > t.landed.len() { p class="rest" { "and " (count(t.all - t.landed.len())) " more" } }
        }
    })
}
