//! The product itself, to be used: as it is, as it was, and as somebody is making it. It runs under an
//! address of its own, so what agents make can't touch this site.

use crate::marks::mark;
use crate::page::{Page, icon, send};
use knujia_hub::view::{Moment, Mood};
use maud::{Html, html};

/// What a product may do in its frame: everything, except leading the site away.
pub const MAY: &str = "allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads";

/// `at` is the moment that runs at `address`. The script starts the others when somebody goes there.
pub fn trying(project: &str, moments: &[Moment], at: usize, address: Option<&str>) -> Page {
    let base = format!("/p/{project}");
    let now = moments.iter().position(|m| m.at.is_none()).unwrap_or(0);
    let last = moments.len().saturating_sub(1).max(1) as f64;
    // What came true has an id, and what is still being made has the name of its maker.
    let about = |m: &Moment| format!("{} “{}”", m.at.as_deref().unwrap_or_default(), m.name).trim().to_string();
    let query = |m: &Moment| m.at.as_ref().map(|at| format!("?at={at}")).unwrap_or_default();
    let html = html! {
        a class="out glass" href=(base) aria-label="Back" { (icon("x")) }
        h1 class="skip" { "Try it" }
        div class="room" data-now=(now) data-at=(at) data-may=(MAY) {
            @for (i, m) in moments.iter().enumerate() {
                article class={ "frame" @if i == at { " front shown" } } aria-label=(m.name) data-name=(m.name) data-about=(about(m)) data-who=(m.who.name) data-door={ (base) "/door" (query(m)) } {
                    (mark(m.who.n, "waiting", "huge", None))
                    @if i == at { @match address {
                        Some(address) => iframe src=(address) title=(m.name) sandbox=(MAY) {},
                        None => p class="told" { "This doesn’t start right now." }
                    } }
                }
            }
        }
        @if moments.len() > 1 {
            div class="time" style={ "--now:" (now as f64 / last) ";--p:" (at as f64 / last) } {
                i class="ground" {}
                @for (i, m) in moments.iter().enumerate() {
                    a class={ "who" @if i == at { " at" } } style={ "--x:" (i as f64 / last) } href={ (base) "/try" (query(m)) } aria-label=(m.name) {
                        (mark(m.who.n, if m.who.mood == Mood::Landed { "landed" } else { "writing" }, "stands", None))
                    }
                }
                i class="hand" {}
                p class="when" { (moments[at].name) }
            }
        }
        (tools(&base))
    };
    Page { title: format!("Try it · {project}"), class: "trying", own: &["try"], parts: vec![("try", html)], composer: None }
}

/// Everything here needs the script, so the script shows it.
fn tools(base: &str) -> Html {
    html! {
        div class="tools" hidden {
            button class="btn soft beside" type="button" aria-pressed="false" hidden { "Next to now" }
            button class="primary take" type="button" hidden { "Take this one" }
            button class="glass point" type="button" aria-label="Point at something" aria-pressed="false" { (icon("point")) }
        }
        form class="pin" method="post" action={ (base) "/say" } hidden {
            input type="hidden" name="to";
            input type="hidden" name="about";
            input type="hidden" name="spot";
            div class="shell" { textarea name="text" rows="1" required autocomplete="off" aria-label="What should be different here?" placeholder="What should be different here?" {} (send("Send")) }
        }
    }
}
