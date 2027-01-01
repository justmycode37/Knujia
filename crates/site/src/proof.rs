//! What shows that something is better: a small page to touch, a picture, a clip, a number, a sentence.

use crate::assets::{SCENE_CSS, SCENE_JS};
use crate::people::{look, thread};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, VARY};
use axum::response::{IntoResponse, Response};
use knujia_hub::view::{Landed, Media, Proof, short};
use maud::{Html, html};
use std::sync::Arc;

/// What a scene may do: run, and nothing else. No network, no storage, no way out of its frame.
/// `sandbox` holds as well if somebody opens it alone.
const RULES: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; media-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";

/// Sends what an agent made. Only a scene is a page. A picture or a clip stays one, whatever is in it.
pub fn serve(kind: &'static str, data: &Arc<[u8]>) -> Response {
    let own = [(CONTENT_SECURITY_POLICY, RULES), (HeaderName::from_static("x-content-type-options"), "nosniff"), (CACHE_CONTROL, "private, max-age=31536000, immutable"), (VARY, "sec-fetch-dest")];
    if kind != "text/html" {
        return ([(CONTENT_TYPE, kind)], own, data.to_vec()).into_response();
    }
    let page = html! {
        (maud::DOCTYPE)
        html lang="en" {
            meta charset="utf-8";
            meta name="viewport" content="width=device-width, initial-scale=1";
            style { (raw(SCENE_CSS)) }
            script { (raw(SCENE_JS)) }
            (raw(&String::from_utf8_lossy(data)))
        }
    };
    ([(CONTENT_TYPE, "text/html; charset=utf-8")], own, page.into_string()).into_response()
}

/// What is HTML already.
fn raw(html: &str) -> Html {
    Html::from_already_escaped(html.into())
}

fn src(base: &str, c: &Landed, media: &Media) -> String {
    let which = if matches!(&c.proof, Some(Proof::Pair(before, _)) if before == media) { "before" } else { "now" };
    format!("{base}/proof?of={}&which={which}", c.id.0)
}

/// So many letters of a sentence can be read on a small picture. All of it stands on its page.
const FEW: usize = 80;

/// The proof with its maker on it. `small` is how it stands on Today: only the thing itself.
pub fn stage(base: &str, c: &Landed, small: bool) -> Html {
    let inside = c.proof.as_ref().map(|proof| match proof {
        Proof::Scene(_) => html! {},
        Proof::Picture(m) => html! { img src=(src(base, c, m)) alt=(c.title); },
        Proof::Pair(a, b) => html! { img class="was" src=(src(base, c, a)) alt={ "Before: " (c.title) }; img class="now" src=(src(base, c, b)) alt=(c.title); },
        Proof::Clip(m) => html! { video src=(src(base, c, m)) muted playsinline preload="auto" aria-label=(c.title) {} },
        Proof::Text { before, now } if small => text(before.as_ref().map(|before| short(before, FEW)).as_deref(), &short(now, FEW)),
        Proof::Text { before, now } => text(before.as_deref(), now),
    });
    let class = match c.proof {
        Some(Proof::Picture(_) | Proof::Clip(_)) => "stage shown",
        Some(Proof::Pair(..)) => "stage shown pair",
        _ => "stage",
    };
    let scene = matches!(c.proof, Some(Proof::Scene(_))).then(|| format!("{base}/proof?of={}&which=now", c.id.0));
    html! {
        @if small || inside.is_some() {
            div class=(class) data-key=[(!small).then_some("stage")] style={ "--agent:" (thread(&c.who.name, c.who.n)) } data-scene=[&scene] data-title=[scene.as_ref().map(|_| &c.title)] {
                // Until a scene says that it works, and if there is nothing to show, its maker stands there.
                @if small && (scene.is_some() || inside.is_none()) { (look(&c.who, "large", None)) }
                @if !small { span class="maker" { (look(&c.who, "large stands", Some(&format!("{} made this", c.who.name)))) } }
                @if let Some(inside) = inside { (inside) }
            }
        }
    }
}

/// A number is large, with what it counts below. Of two one sees how far they are apart, and what
/// they count is said once. Whatever isn't a number is a sentence.
pub fn text(before: Option<&str>, now: &str) -> Html {
    let numbers = (before.map(number), number(now));
    let words = |words: &str| html! { @if !words.is_empty() { p class="counts" { (words) } } };
    match numbers {
        (None, Some(n)) => html! { div class="number" { b { (n.shown) } (words(n.counts)) } },
        (Some(Some(was)), Some(n)) if was.unit == n.unit && was.worth.max(n.worth) > 0.0 && (was.counts == n.counts || was.counts.is_empty() || n.counts.is_empty()) => {
            let most = was.worth.max(n.worth);
            let row = |n: &Number| {
                // Times that one can wait for take as long as they really take.
                let takes = if n.unit == "s" && most <= 5.0 { n.worth } else { 1.5 * n.worth / most };
                html! { b { (n.shown) } i style={ (format!("--part:{:.4};--for:{takes:.3}s", n.worth / most)) } {} }
            };
            html! { div class="race" { p class="was" { (row(&was)) } p { (row(&n)) } (words(if n.counts.is_empty() { was.counts } else { n.counts })) } }
        }
        _ => html! { div class="text" { @if let Some(before) = before { p { (before) } } p { (now) } } },
    }
}

/// "52 ms to open it": what is large, how much that is, and what it counts.
#[derive(Debug, PartialEq)]
pub struct Number<'a> {
    pub shown: &'a str,
    pub counts: &'a str,
    pub worth: f64,
    pub unit: &'a str,
}

/// So much stands next to each other in large on a phone.
const LARGE: usize = 9;

/// What begins with a number, if that is short enough to be large.
pub fn number(text: &str) -> Option<Number<'_>> {
    const SECONDS: [(&str, f64); 5] = [("ms", 0.001), ("s", 1.0), ("sec", 1.0), ("min", 60.0), ("h", 3600.0)];
    let text = text.trim();
    let start = text.find(|c: char| c.is_ascii_digit()).filter(|at| text[..*at].chars().all(|c| !c.is_alphanumeric() && !c.is_whitespace()))?;
    let digits = text[start..].find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(text.len() - start);
    let digits = start + text[start..start + digits].trim_end_matches(['.', ',']).len();
    let word = |from: usize| text[from..].split_whitespace().next().unwrap_or("").trim_end_matches(['.', ',', ':', ';']);
    // A unit stays with its number, with a space between them or without.
    let mut end = digits + if text[digits..].starts_with(char::is_whitespace) { 0 } else { word(digits).len() };
    let mut unit = &text[digits..end];
    if unit.is_empty() {
        let next = text.len() - text[digits..].trim_start().len();
        unit = word(next);
        if ["%", "KB", "MB", "GB", "TB"].contains(&unit) || SECONDS.iter().any(|(name, _)| *name == unit) {
            end = next + unit.len();
        }
    }
    let worth: f64 = text[start..digits].replace(',', "").parse().ok()?;
    let (unit, each) = SECONDS.iter().find(|(name, _)| *name == unit).map_or((unit, 1.0), |(_, each)| ("s", *each));
    let counts = text[end..].trim_start_matches(|c: char| c.is_whitespace() || ",.:;".contains(c));
    (text[..end].chars().count() <= LARGE).then_some(Number { shown: &text[..end], counts, worth: worth * each, unit })
}
