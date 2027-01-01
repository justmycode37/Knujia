//! Something has to go, such as a password that has landed. Its owner reads first what that is, and what nobody can reach.

use crate::page::{Page, home};
use knujia_core::commands::Forget;
use knujia_core::{Error, Result};
use knujia_hub::people::Place;
use maud::{Html, html};
use serde_json::Value;

/// `said` is the answer of `knujia forget` without `--for_good`.
pub fn ahead(place: &Place, a: &Forget, said: Result<Value, Error>) -> Page {
    let content = match &said {
        Err(e) => html! { header { h1 { "Nothing to take out." } p class="lead" { (e.message) } } },
        Ok(said) => html! {
            header { h1 { "Take this out of " (place.name) " for good?" } p class="lead" { b { (line(&said["would_be_gone"])) } } }
            section {
                p { "It leaves every version, and every computer of the team with the next contact. A word that something was here stays. Nothing brings it back." }
                @if let Some(who) = said["also_from_open_work_of"].as_str() { p { "It also leaves the work that is open: " (who) "." } }
                (list("What stays", &said["stays"]))
                (list("What nobody here can reach", &said["out_of_reach"]))
                p class="lead" { (line(&said["first"])) }
            }
            form method="post" action={ (home(place)) "/forget" } data-touch {
                input type="hidden" name="path" value=(a.path);
                @for path in &a.also { input type="hidden" name="also" value=(path); }
                button class="primary" { "Take it out for good" }
            }
        },
    };
    Page { title: format!("Forget · {}", place.name), class: "wide", own: &["public", "door"], parts: vec![("forget", html! { article class="public" { (content) } })], foot: None }
}

fn line(text: &Value) -> &str {
    text.as_str().unwrap_or_default()
}

fn list(title: &str, all: &Value) -> Html {
    let all = all.as_array().map(Vec::as_slice).unwrap_or_default();
    html! { @if !all.is_empty() { h2 { (title) } ul class="seen" { @for one in all { li { (line(one)) } } } } }
}
