//! What shows that something is better: a small page to touch, a picture, a clip, a number.

use crate::assets::{SCENE_CSS, SCENE_JS};
use crate::marks::{colour, mark};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::HeaderName;
use axum::response::{IntoResponse, Response};
use knujia_hub::view::{Media, Outcome, Proof};
use maud::{Html, html};
use std::sync::Arc;

/// What a scene may do: run, and nothing else. No network, no storage, no way out of its frame.
/// `sandbox` holds as well if somebody opens it alone.
const RULES: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; media-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";

/// Sends what an agent made. Only a scene is a page. A picture or a clip stays one, whatever is in it.
pub fn serve(kind: &'static str, data: &Arc<[u8]>) -> Response {
    let own = [(CONTENT_SECURITY_POLICY, RULES), (HeaderName::from_static("x-content-type-options"), "nosniff"), (CACHE_CONTROL, "private, max-age=31536000, immutable")];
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

fn src(base: &str, o: &Outcome, media: &Media) -> String {
    let which = if matches!(&o.proof, Some(Proof::Pair(before, _)) if before == media) { "before" } else { "now" };
    format!("{base}/proof/{}/{which}", o.id.0)
}

/// The proof with its maker on it. `small` is how it stands on Today: only the thing itself.
pub fn stage(base: &str, o: &Outcome, small: bool) -> Html {
    let inside = o.proof.as_ref().map(|proof| match proof {
        Proof::Scene(_) => html! {},
        Proof::Picture(m) => html! { img src=(src(base, o, m)) alt=(o.title); },
        Proof::Pair(a, b) => html! { img class="was" src=(src(base, o, a)) alt={ "Before: " (o.title) }; img class="now" src=(src(base, o, b)) alt=(o.title); },
        Proof::Clip(m) => html! { video src=(src(base, o, m)) muted playsinline preload="auto" aria-label=(o.title) {} },
        Proof::Number(text) => {
            let (n, rest) = split(text);
            html! { div class="number" { b { (n) } @if !rest.is_empty() { p { (rest) } } } }
        }
        Proof::Race(a, b) => race(a, b),
    });
    let class = match o.proof {
        Some(Proof::Picture(_) | Proof::Clip(_)) => "stage shown",
        Some(Proof::Pair(..)) => "stage shown pair",
        _ => "stage",
    };
    let scene = matches!(o.proof, Some(Proof::Scene(_))).then(|| format!("{base}/proof/{}/now", o.id.0));
    html! {
        @if small || inside.is_some() {
            div class=(class) style={ "--agent:" (colour(o.who.n)) } data-scene=[&scene] data-title=[scene.as_ref().map(|_| &o.title)] {
                // Until a scene says that it works, and if there is nothing to show, its maker stands there.
                @if small && (scene.is_some() || inside.is_none()) { (mark(o.who.n, "landed", "large", None)) }
                @if !small { span class="maker" { (mark(o.who.n, "landed", "large stands", Some(&format!("{} made this", o.who.name)))) } }
                @if let Some(inside) = inside { (inside) }
            }
        }
    }
}

/// Two values, one beside the other. Times that one can wait for take as long as they really take.
fn race(a: &str, b: &str) -> Html {
    let both = worth(a).zip(worth(b)).filter(|(a, b)| a.unit == b.unit && a.n.max(b.n) > 0.0);
    let row = |text: &str, n: Option<f64>| {
        let bar = both.as_ref().zip(n).map(|((x, y), n)| {
            let most = x.n.max(y.n);
            let takes = if x.unit == "s" && most <= 5.0 { n } else { 1.5 * n / most };
            format!("--part:{:.4};--for:{takes:.3}s", n / most)
        });
        html! { p { b { (text) } @if let Some(bar) = bar { i style=(bar) {} } } }
    };
    html! { div class="race" { (row(a, both.as_ref().map(|(x, _)| x.n))) (row(b, both.as_ref().map(|(_, y)| y.n))) } }
}

struct Worth<'a> {
    n: f64,
    unit: &'a str,
}

fn worth(text: &str) -> Option<Worth<'_>> {
    let text = &text[text.find(|c: char| c.is_ascii_digit())?..];
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(text.len());
    let n: f64 = text[..end].replace(',', "").parse().ok()?;
    let unit = text[end..].split_whitespace().next().unwrap_or("");
    let seconds = [("ms", 0.001), ("s", 1.0), ("sec", 1.0), ("min", 60.0), ("h", 3600.0)].into_iter().find(|(name, _)| *name == unit);
    Some(seconds.map_or(Worth { n, unit }, |(_, each)| Worth { n: n * each, unit: "s" }))
}

/// "4,000" and "crashes, nothing lost". A unit stays with its number.
fn split(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(text.len());
    if end == 0 {
        return (text, "");
    }
    let rest = text[end..].trim_start();
    let word = rest.split_whitespace().next().unwrap_or("");
    let is_unit = ["%", "ms", "s", "min", "h", "KB", "MB", "GB", "TB"].contains(&word);
    let end = if is_unit { text.len() - rest.len() + word.len() } else { end };
    (&text[..end], text[end..].trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_stays_with_its_number() {
        for (text, n, rest) in [("4,000 crashes, nothing lost", "4,000", "crashes, nothing lost"), ("12 ms to open", "12 ms", "to open"), ("80% less", "80%", "less"), ("nothing", "nothing", ""), ("", "", ""), ("7", "7", "")] {
            assert_eq!(split(text), (n, rest), "{text}");
        }
    }

    #[test]
    fn times_are_compared_whatever_their_unit() {
        assert!(race("1.4 s", "2 ms").into_string().contains("--part:0.0014"));
        assert!(!race("1.4 s", "2 MB").into_string().contains("--part"));
        assert!(!race("0", "0").into_string().contains("NaN"));
    }
}
