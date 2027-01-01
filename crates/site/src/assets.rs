//! Everything that isn't written for a single request: styles, scripts, icons. It is in the binary,
//! and its address has its version in it, so a browser asks for each only once.

use crate::marks::favicon;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use knujia_core::Hash;
use std::sync::LazyLock;

macro_rules! files {
    ($($name:literal),*) => { &[$(($name, include_str!(concat!("../assets/", $name)))),*] };
}

const FILES: &[(&str, &str)] =
    files!["style.css", "marks.css", "today.css", "overview.css", "first.css", "change.css", "code.css", "document.css", "made.css", "days.css", "numbers.css", "chat.css", "team.css", "heart.css", "person.css", "public.css", "door.css", "front.css", "mode.js", "marks.js", "site.js", "change.js", "days.js", "overview.js", "kiwi.css", "kiwi.js", "chat.js", "heart.js", "door.js", "front.js"];

pub const SCENE_CSS: &str = include_str!("../assets/scene.css");
pub const SCENE_JS: &str = include_str!("../assets/scene.js");

static VERSION: LazyLock<String> = LazyLock::new(|| Hash::of(FILES.iter().map(|(_, text)| *text).collect::<String>().as_bytes()).to_string()[..12].into());

/// The address of a file, if there is one with this name.
pub fn asset(name: &str) -> Option<String> {
    FILES.iter().any(|(known, _)| *known == name).then(|| format!("/assets/{}/{name}", *VERSION))
}

/// What stands in front of a hub keeps these for everybody, also while it sleeps (`s-maxage`). Nothing else may ever say
/// so: a copy is found by its address alone, and somebody who is signed in would get the page of a stranger.
pub fn serve(version: &str, name: &str) -> Response {
    let Some((_, text)) = FILES.iter().find(|(known, _)| *known == name) else { return StatusCode::NOT_FOUND.into_response() };
    let kind = if name.ends_with(".css") { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" };
    // Somebody still has a page of another version open, whose files we don't have.
    let keeps = if version == *VERSION { "public, max-age=31536000, s-maxage=31536000, immutable" } else { "no-store" };
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, keeps)], *text).into_response()
}

/// Where the icon of a tab is. Browsers keep one for longer than they are told, so another one has another address.
pub static ICON: LazyLock<String> = LazyLock::new(|| format!("/favicon.svg?{}", &Hash::of(favicon().as_bytes()).to_string()[..8]));

pub async fn icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "public, max-age=86400")], favicon())
}

/// What other programs show of a link to this site.
pub async fn preview() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=86400")], include_bytes!("../assets/knujia.png"))
}

pub async fn touch_icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=86400")], include_bytes!("../assets/icon.png"))
}

#[cfg(test)]
mod tests {
    /// Whoever is at work hops while somebody points at a card. If that moved the card's edge, it would go on and off.
    #[test]
    fn no_character_takes_the_edge_of_its_card_along() {
        let css = include_str!("../assets/first.css");
        let mark = css.split(".cast .mark {").nth(1).and_then(|rest| rest.split('}').next()).unwrap();
        assert!(mark.contains("pointer-events: none"), "{mark}");
    }
}
