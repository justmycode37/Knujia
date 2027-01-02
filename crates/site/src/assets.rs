//! Everything that isn't written for a single request: styles, scripts, icons. It is in the binary,
//! and its address has its version in it, so a browser asks for each only once.

use crate::marks::favicon;
use crate::pack;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use knujia_core::Hash;
use std::sync::LazyLock;

/// Static assets are compressed once and served many times, so a higher zstd level pays for itself.
const ASSET_LEVEL: i32 = 11;

macro_rules! files {
    ($($name:literal),*) => { &[$(($name, include_str!(concat!("../assets/", $name)))),*] };
}

const FILES: &[(&str, &str)] =
    files!["style.css", "marks.css", "today.css", "overview.css", "first.css", "change.css", "code.css", "document.css", "made.css", "days.css", "numbers.css", "chat.css", "team.css", "heart.css", "person.css", "public.css", "door.css", "front.css", "mode.js", "marks.js", "site.js", "change.js", "days.js", "overview.js", "kiwi.css", "kiwi.js", "chat.js", "heart.js", "door.js", "front.js"];

pub const SCENE_CSS: &str = include_str!("../assets/scene.css");
pub const SCENE_JS: &str = include_str!("../assets/scene.js");

static VERSION: LazyLock<String> = LazyLock::new(|| Hash::of(FILES.iter().map(|(_, text)| *text).collect::<String>().as_bytes()).to_string()[..12].into());

static PATHS: LazyLock<Box<[(&'static str, String)]>> = LazyLock::new(|| FILES.iter().map(|&(name, _)| (name, format!("/assets/{}/{name}", *VERSION))).collect());

struct Packed {
    name: &'static str,
    text: &'static str,
    kind: HeaderValue,
    zstd: Option<Vec<u8>>,
}

static PACKED: LazyLock<Box<[Packed]>> = LazyLock::new(|| {
    let mut compressor = zstd::bulk::Compressor::new(ASSET_LEVEL).ok();
    FILES
        .iter()
        .map(|&(name, text)| {
            let kind = HeaderValue::from_static(if name.ends_with(".css") { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" });
            let zstd = compressor.as_mut().and_then(|c| c.compress(text.as_bytes()).ok()).filter(|packed| packed.len() < text.len());
            Packed { name, text, kind, zstd }
        })
        .collect()
});

static FAVICON_ZSTD: LazyLock<Option<Vec<u8>>> = LazyLock::new(|| {
    let svg = favicon();
    zstd::bulk::compress(svg.as_bytes(), ASSET_LEVEL).ok().filter(|packed| packed.len() < svg.len())
});

/// The address of a file, if there is one with this name.
pub fn asset(name: &str) -> Option<&'static str> {
    PATHS.iter().find(|(known, _)| *known == name).map(|(_, path)| path.as_str())
}

fn respond(kind: HeaderValue, keeps: HeaderValue, text: &'static str, packed: Option<&'static [u8]>, method: &Method, headers: &HeaderMap) -> Response {
    if *method != Method::HEAD
        && pack::accepts_zstd(headers)
        && let Some(packed) = packed
    {
        return (
            [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, keeps),
                (header::VARY, HeaderValue::from_static("accept-encoding")),
                (header::CONTENT_ENCODING, HeaderValue::from_static("zstd")),
                (header::CONTENT_LENGTH, HeaderValue::from(packed.len())),
            ],
            packed,
        )
            .into_response();
    }
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, keeps), (header::VARY, HeaderValue::from_static("accept-encoding"))], text).into_response()
}

/// What stands in front of a hub keeps these for everybody, also while it sleeps (`s-maxage`). Nothing else may ever say
/// so: a copy is found by its address alone, and somebody who is signed in would get the page of a stranger.
pub fn serve(version: &str, name: &str, method: &Method, headers: &HeaderMap) -> Response {
    let Some(file) = PACKED.iter().find(|known| known.name == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Somebody still has a page of another version open, whose files we don't have.
    let keeps = HeaderValue::from_static(if version == *VERSION { "public, max-age=31536000, s-maxage=31536000, immutable" } else { "no-store" });
    respond(file.kind.clone(), keeps, file.text, file.zstd.as_deref(), method, headers)
}

/// Where the icon of a tab is. Browsers keep one for longer than they are told, so another one has another address.
pub static ICON: LazyLock<String> = LazyLock::new(|| format!("/favicon.svg?{}", &Hash::of(favicon().as_bytes()).to_string()[..8]));

pub async fn icon(method: Method, headers: HeaderMap) -> Response {
    respond(HeaderValue::from_static("image/svg+xml"), HeaderValue::from_static("public, max-age=86400"), favicon(), FAVICON_ZSTD.as_deref(), &method, &headers)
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
