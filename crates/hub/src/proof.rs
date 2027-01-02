//! What shows that work does what it should: a picture, a clip, a number, or a small page to touch.

use crate::project::View;
use crate::view::KINDS;
use knujia_core::objects::{Source, find};
use knujia_core::reply::{Reply, short};
use knujia_core::{Hash, Result, err, reply};
use serde_json::Value;

/// Reads what an agent gave as proof: `old.png -> new.png`, or `1.4 s -> 2 ms`. The files are in
/// its snapshot, or the client has uploaded them: then their hash stands behind an @.
pub fn read(view: &View, tree: Hash, proof: &[String]) -> Result<Vec<Value>> {
    proof.iter().filter(|p| !p.trim().is_empty()).map(|p| one(view, tree, p.trim())).collect()
}

/// Whether it says something to a person: a picture does, and a number or a before and after that
/// tells what got better. Many give a sentence about a file, or how many tests pass, which goes
/// without saying. The page would put that above everything, and refusing it when it lands would only
/// make them write another one.
pub fn is_for_people(proof: &Value) -> bool {
    let is_test = |word: &str| ["test", "tests"].iter().any(|test| word.eq_ignore_ascii_case(test));
    let is_plain = |text: &Value| text.as_str().is_none_or(|text| !text.split(|c: char| !c.is_alphanumeric()).any(is_test));
    let shows = proof["text"].as_str().is_none_or(|text| proof.get("before").is_some() || text.contains(|c: char| c.is_ascii_digit()));
    shows && is_plain(&proof["text"]) && is_plain(&proof["before"]["text"])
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
    Ok(now.and(reply! { "before": before.map(|(_, before)| before) }).into())
}

fn side(view: &View, tree: Hash, text: &str) -> Result<(&'static str, Reply)> {
    let (path, sent) = sent(text);
    let mime = type_of(path);
    let kind = mime.split('/').next().unwrap_or_default();
    if !KINDS.contains(&mime) {
        // Agents take the pages of their product for proof, and the person would see a "/".
        if path.starts_with('/') {
            return Err(err!("bad_proof", "{} is no picture, clip, page or number.", short(path, 80)).next("If it is an address of the product, give a picture of what is there."));
        }
        // Words and numbers have dots too.
        if !["image", "video", "audio"].contains(&kind) {
            return Ok(("", reply! { "text": path.replace('`', "") }));
        }
        return Err(err!("bad_proof", "Not every browser shows {}.", short(path, 80)).next("Give a png, jpg, webp, gif, mp4, webm or html."));
    }
    let hash = contents(view, tree, path, sent)?;
    if mime == "text/html" {
        touchable(path, &view.blob(hash)?)?;
    }
    Ok((kind, reply! { "blob": hash, "type": mime }))
}

/// What a browser calls a file, if it could be proof. What it shows of these says [`KINDS`].
fn type_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        _ => "",
    }
}

/// `shot.png@<hash>` is a file that the client has uploaded, from wherever it was.
pub fn sent(text: &str) -> (&str, Option<Hash>) {
    let sent = text.rsplit_once('@').and_then(|(path, hash)| Some((path, Some(hash.parse().ok()?))));
    sent.unwrap_or((text, None))
}

/// Which contents a file has that somebody gives for others to see. One that wasn't sent is in their directory.
pub fn contents(view: &View, tree: Hash, path: &str, sent: Option<Hash>) -> Result<Hash> {
    let hash = match sent {
        Some(hash) => hash,
        None => match find(view, tree, path.trim_start_matches("./"))? {
            Some(file) => file.hash,
            None => return Err(err!("bad_proof", "There is no {} in your directory.", short(path, 80)).next("Give its path from the top of the project, or the whole path.")),
        },
    };
    if !view.has(hash, false)? {
        return Err(err!("missing_object", "The contents of {path} are missing.").status(409).with("missing", [hash]));
    }
    Ok(hash)
}

const LARGEST_SCENE: usize = 200 << 10;

/// A page is shown in a frame that reaches nothing. What needs more than itself would stay empty.
pub fn touchable(path: &str, page: &[u8]) -> Result<()> {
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
