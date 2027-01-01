//! The first page of a hub on the internet, for whoever isn't signed in.

use crate::explore::list;
use crate::page::Page;
use knujia_hub::profile::Listed;
use maud::{Html, html};

/// Five agents and two people in a row.
const THEM: &str = include_str!("../assets/front.html");
pub const SENTENCE: &str = "Where people and their agents build together.";
/// So many of the public projects stand below.
const FEW: usize = 6;

pub fn front(mut liked: Vec<Listed>) -> Page {
    let all = liked.len();
    liked.retain(|p| p.hearts > 0);
    liked.truncate(FEW);
    let whole = html! {
        section class="first" {
            (Html::from_already_escaped(THEM.into()))
            div { h1 { (SENTENCE) } a class="primary" href="/in" { "Sign in" } }
        }
        @if !liked.is_empty() {
            section class="liked" {
                h2 { "What people like" }
                (list(&liked, false))
                @if all > liked.len() { p class="rest" { a href="/explore" { "More" } } }
            }
        }
    };
    Page { title: "Knujia".into(), class: "front", own: &["heart", "front"], parts: vec![("front", whole)], foot: None }
}
