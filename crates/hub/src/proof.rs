//! What shows that work does what it should: a picture, a clip, a number, or a small page to touch.

use crate::project::View;
use knujia_core::objects::{Source, find};
use knujia_core::reply::{Reply, short};
use knujia_core::{Hash, Result, err, reply};
use serde_json::Value;

/// Reads what an agent gave as proof: `old.png -> new.png`, or `1.4 s -> 2 ms`. The files are in
/// its snapshot, or the client has uploaded them: then their hash stands behind an @.
pub fn read(view: &View, tree: Hash, proof: &[String]) -> Result<Vec<Value>> {
    proof.iter().filter(|p| !p.trim().is_empty()).map(|p| one(view, tree, p.trim())).collect()
}

fn one(view: &View, tree: Hash, proof: &str) -> Result<Value> {
    let (before, now) = match proof.split_once("->") {
        Some((before, now)) => (Some(before.trim()), now.trim()),
        None => (None, proof),
    };
    let (kind, now) = side(view, tree, now)?;
    let before = before.map(|before| side(view, tree, before)).transpose()?;
    if before.as_ref().is_some_and(|(before, _)| *before != kind) {
        return Err(err!("bad_proof", "Before and after have to be the same kind of thing: \"{}\".", short(proof, 80)));
    }
    Ok(reply! { "kind": kind }.and(now).and(reply! { "before": before.map(|(_, before)| before) }).into())
}

fn side(view: &View, tree: Hash, text: &str) -> Result<(&'static str, Reply)> {
    let (path, sent) = match text.rsplit_once('@') {
        Some((path, hash)) if hash.parse::<Hash>().is_ok() => (path, hash.parse().ok()),
        _ => (text, None),
    };
    let Some((kind, mime)) = kind(path) else { return Ok(("number", reply! { "text": path })) };
    let hash = match sent {
        Some(hash) => hash,
        None => match find(view, tree, path.trim_start_matches("./"))? {
            Some(file) => file.hash,
            None => return Err(err!("no_proof", "There is no {} in your directory.", short(path, 80)).next("Give its path from the top of the project, or the whole path.")),
        },
    };
    if !view.has(hash, false)? {
        return Err(err!("missing_object", "The contents of {path} are missing.").status(409).with("missing", [hash]));
    }
    if kind == "scene" {
        touchable(path, &view.blob(hash)?)?;
    }
    Ok((kind, reply! { "blob": hash, "type": mime }))
}

fn kind(path: &str) -> Option<(&'static str, &'static str)> {
    let (_, ending) = path.rsplit_once('.')?;
    Some(match ending.to_lowercase().as_str() {
        "png" => ("picture", "image/png"),
        "jpg" | "jpeg" => ("picture", "image/jpeg"),
        "webp" => ("picture", "image/webp"),
        "avif" => ("picture", "image/avif"),
        "svg" => ("picture", "image/svg+xml"),
        "gif" => ("clip", "image/gif"),
        "mp4" | "m4v" => ("clip", "video/mp4"),
        "mov" => ("clip", "video/quicktime"),
        "webm" => ("clip", "video/webm"),
        "html" | "htm" => ("scene", "text/html"),
        _ => return None,
    })
}

const LARGEST_SCENE: usize = 200 << 10;

/// A page is shown in a frame that reaches nothing. What needs more than itself would stay empty.
fn touchable(path: &str, page: &[u8]) -> Result<()> {
    let bad = |what: &str, next: &str| Err(err!("bad_proof", "{path} {what}.").next(next));
    if page.len() > LARGEST_SCENE {
        return bad("is larger than 200 KB", "Show one thing, with small pictures inside the page, or give a picture instead.");
    }
    let text = String::from_utf8_lossy(page).to_lowercase();
    if !text.contains("<main") {
        return bad("has no <main>", "Put what can be seen and touched into <main>. \"knujia guide proof\" shows how.");
    }
    let net = ["src=", "href=", "url(", "@import"].iter().any(|word| {
        text.match_indices(word).any(|(at, _)| {
            let address = text[at + word.len()..].trim_start_matches([' ', '"', '\'']);
            ["http:", "https:", "ws:", "wss:", "//"].iter().any(|net| address.starts_with(net))
        })
    });
    if net {
        return bad("loads something from the net, and it is shown without one", "Put everything into the page itself: styles, scripts, and pictures as data: addresses.");
    }
    Ok(())
}
