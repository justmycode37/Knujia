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
    files!["style.css", "marks.css", "today.css", "first.css", "change.css", "document.css", "days.css", "numbers.css", "chat.css", "marks.js", "site.js", "change.js", "chat.js"];

/// Its letters take the colour of the text.
pub const LOGO: &str = include_str!("../assets/logo.svg");
pub const SCENE_CSS: &str = include_str!("../assets/scene.css");
pub const SCENE_JS: &str = include_str!("../assets/scene.js");

static VERSION: LazyLock<String> = LazyLock::new(|| Hash::of(FILES.iter().map(|(_, text)| *text).collect::<String>().as_bytes()).to_string()[..12].into());

/// The address of a file, if there is one with this name.
pub fn asset(name: &str) -> Option<String> {
    FILES.iter().any(|(known, _)| *known == name).then(|| format!("/assets/{}/{name}", *VERSION))
}

pub fn serve(name: &str) -> Response {
    let Some((_, text)) = FILES.iter().find(|(known, _)| *known == name) else { return StatusCode::NOT_FOUND.into_response() };
    let kind = if name.ends_with(".css") { "text/css; charset=utf-8" } else { "text/javascript; charset=utf-8" };
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")], *text).into_response()
}

/// Without the air around it: a tab is so small that the K needs every pixel.
pub async fn icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "public, max-age=86400")], favicon().replace("0 0 24 24", "2.18 2.18 19.64 19.64"))
}

pub async fn touch_icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "public, max-age=86400")], include_bytes!("../assets/icon.png"))
}
