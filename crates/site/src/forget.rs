//! Something has to go, such as a password that has landed. Its owner reads first what that is, and what nobody can reach.

use crate::page::{Page, home};
use knujia_core::commands::Forget;
use knujia_core::reply::{Reply, written_out};
use knujia_core::{Hash, Result};
use knujia_hub::people::Place;
use maud::{Html, html};
use serde_json::Value;

/// `said` is the answer of `knujia forget` without `--for_good`, and the mark of it. What their touch signs has it in it.
pub fn ahead(place: &Place, a: &Forget, said: Result<(Reply, Hash)>) -> Page {
    let content = match said.map(|(said, seen)| (Value::from(said), seen)) {
        Err(e) => html! { header { h1 { "Nothing to take out." } p class="lead" { (written_out(&e.message)) } } },
        Ok((said, seen)) => html! {
            header { h1 { "Take this out of " (place.name) " for good?" } p class="lead" { b { (line(&said["would_be_gone"])) } } }
            section {
                p { "It leaves every version, and every computer of the team with the next contact. A word that something was here stays. Nothing brings it back." }
                @if let Some(files) = said["files"].as_array() {
                    h2 { "All of its files" }
                    // Whoever makes the link writes them, so nothing in a name may move or hide another.
                    ul class="seen" { @for path in files { li { (line(path)) } } }
                }
                @if let Some(who) = said["somebody_edits_it"].as_str() { h2 { "Who works on it" } p { (written_out(who)) } }
                (list("What stays", &said["stays"]))
                (list("What nobody here can reach", &said["out_of_reach"]))
                p class="lead" { (line(&said["first"])) }
            }
            form method="post" action={ (home(place)) "/forget" } data-touch {
                input type="hidden" name="path" value=(a.path);
                @for path in &a.also { input type="hidden" name="also" value=(path); }
                input type="hidden" name="seen" value=(seen);
                button class="primary" { "Take it out for good" }
            }
        },
    };
    Page { title: format!("Forget · {}", place.name), class: "wide", own: &["public", "door"], parts: vec![("forget", html! { article class="public" { (content) } })], foot: None }
}

/// Names of files are in it.
fn line(text: &Value) -> String {
    written_out(text.as_str().unwrap_or_default())
}

fn list(title: &str, all: &Value) -> Html {
    let all = all.as_array().map(Vec::as_slice).unwrap_or_default();
    html! { @if !all.is_empty() { h2 { (title) } ul class="seen" { @for one in all { li { (line(one)) } } } } }
}
