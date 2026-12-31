//! What a project says about itself: its README, whatever that leads to, and the pictures in them.

use crate::project::{Project, View};
use crate::reviews;
use knujia_core::objects::{Source, find};
use knujia_core::{Result, err};
use std::sync::Arc;

/// A picture that is larger was not made for a page.
const LARGEST: u64 = 20 << 20;

/// A text that people read.
#[derive(Debug, PartialEq)]
pub struct Document {
    pub path: String,
    pub text: String,
}

impl Project {
    /// The document at a path. Without one it is what the project begins with, if there is that.
    pub fn document(&self, path: &str) -> Result<Option<Document>> {
        self.read(|view| {
            let path = if path.is_empty() { first(view)? } else { Some(path.to_string()).filter(|path| is_document(path)) };
            let Some(path) = path else { return Ok(None) };
            let text = reviews::read(view, view.head()?.tree, &path)?;
            Ok(text.map(|text| Document { path, text: String::from_utf8_lossy(&text).into_owned() }))
        })
    }

    /// A picture that a document shows, and nothing else of what is in the project.
    pub fn picture(&self, path: &str) -> Result<(&'static str, Arc<[u8]>)> {
        let missing = || err!("not_found", "There is no such picture.").status(404);
        let kind = picture(path).ok_or_else(missing)?;
        self.read(|view| {
            let file = find(view, view.head()?.tree, path)?.ok_or_else(missing)?;
            if view.size(file.hash)? > LARGEST {
                return Err(missing());
            }
            Ok((kind, view.blob(file.hash)?))
        })
    }
}

fn first(view: &View) -> Result<Option<String>> {
    let root = view.tree(view.head()?.tree)?;
    let names = ["readme.md", "readme.markdown", "readme", "readme.txt"];
    Ok(names.iter().find_map(|name| root.entries().iter().find(|e| e.name.eq_ignore_ascii_case(name))).map(|e| e.name.to_string()))
}

fn ending(path: &str) -> String {
    path.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default()
}

pub fn is_document(path: &str) -> bool {
    ["md", "markdown"].contains(&&*ending(path))
}

/// What kind of picture it is, if it is one that every browser shows.
pub fn picture(path: &str) -> Option<&'static str> {
    Some(match &*ending(path) {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}
