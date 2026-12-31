//! What a project is, in its own words.

use crate::document::draw;
use crate::marks::mark;
use crate::page::{Page, alone};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::response::{IntoResponse, Response};
use knujia_core::{Result, err};
use knujia_hub::Project;
use maud::html;
use std::sync::Arc;

pub fn about(project: &Project, base: &str, path: &str) -> Result<Page> {
    let text = match project.document(path)? {
        Some(document) => html! { article class="document" { (draw(base, &project.name, &document)) } },
        None if path.is_empty() => alone(&mark(0, "reading", "huge", None), &html! { h1 { "Nobody has written about it yet." } }, "What stands in its README can be read here."),
        None => return Err(err!("not_found", "There is no such document.").status(404)),
    };
    Ok(Page { title: format!("About · {}", project.name), class: "wide", own: &["document"], parts: vec![("about", text)], foot: None })
}

/// An SVG can have a script in it. Nothing in a picture does anything, also if somebody opens it alone.
pub fn serve(kind: &'static str, data: &Arc<[u8]>) -> Response {
    let own = [(CONTENT_TYPE, kind), (CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; style-src 'unsafe-inline'"), (X_CONTENT_TYPE_OPTIONS, "nosniff"), (CACHE_CONTROL, "private, max-age=300")];
    (own, data.to_vec()).into_response()
}
