//! What a project says about itself: its README, whatever that leads to, and the pictures in them.

use crate::project::{Project, View};
use crate::reviews;
use knujia_core::objects::{Source, find};
use knujia_core::reply::short;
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
            let path = if path.is_empty() { first(view)? } else if is_document(path) { Some(whole(view, path)?) } else { None };
            let Some(path) = path else { return Ok(None) };
            let text = reviews::read(view, view.head()?.tree, &path)?;
            Ok(text.map(|text| Document { path, text: String::from_utf8_lossy(&text).into_owned() }))
        })
    }

    /// Whether there is a file at exactly this path.
    pub fn has(&self, path: &str) -> Result<bool> {
        self.read(|view| Ok(find(view, view.head()?.tree, path)?.is_some()))
    }

    /// A picture that a document shows, and nothing else of what is in the project.
    pub fn picture(&self, path: &str) -> Result<(&'static str, Arc<[u8]>)> {
        let missing = || err!("not_found", "There is no such picture.").status(404);
        let kind = picture(path).ok_or_else(missing)?;
        self.read(|view| {
            let file = find(view, view.head()?.tree, &whole(view, path)?)?.ok_or_else(missing)?;
            if view.size(file.hash)? > LARGEST {
                return Err(missing());
            }
            Ok((kind, view.blob(file.hash)?))
        })
    }
}

/// What is meant by `about/<path>`. A project can have a folder of that name, so where we lead to something
/// ourselves the path begins with a slash: it is from the top.
fn whole(view: &View, path: &str) -> Result<String> {
    if let Some(path) = path.strip_prefix('/') {
        return Ok(path.into());
    }
    let whole = format!("about/{path}");
    Ok(if find(view, view.head()?.tree, &whole)?.is_some() { whole } else { path.into() })
}

/// What a project says it is: nothing, if it doesn't say so.
pub(crate) fn says(view: &View) -> Result<String> {
    let Some(path) = first(view)? else { return Ok(String::new()) };
    // Damage in it is no reason not to list a project.
    let text = reviews::read(view, view.head()?.tree, &path).ok().flatten();
    Ok(text.map(|text| first_words(&String::from_utf8_lossy(&text))).unwrap_or_default())
}

pub(crate) fn first(view: &View) -> Result<Option<String>> {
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

/// The first sentence below the headline of a README.
pub fn first_words(readme: &str) -> String {
    let is_text = |line: &&str| line.starts_with(|c: char| c.is_alphanumeric() || "*_[\"“'".contains(c)) && !line.starts_with("[!");
    // A headline can also be a line with a line of its own below it.
    let is_line = |line: &str| !line.is_empty() && (line.chars().all(|c| c == '=') || line.chars().all(|c| c == '-'));
    let lines: Vec<&str> = readme.lines().take(200).map(str::trim).collect();
    let begins = (0..lines.len()).find(|at| is_text(&lines[*at]) && !lines.get(at + 1).is_some_and(|next| is_line(next))).unwrap_or(lines.len());
    let words: Vec<&str> = lines[begins..].iter().copied().take_while(|line| !line.is_empty()).collect();
    let words: String = words.join(" ").chars().take(2_000).collect();
    let (mut plain, mut rest) = (String::new(), &words[..]);
    // Of a link only its words.
    while let Some((before, after)) = rest.split_once('[') {
        plain += before;
        rest = after;
        if let Some((link, (address, after))) = after.split_once("](").and_then(|(link, after)| Some((link, after.split_once(')')?)))
            && !link.contains('[') && !address.contains(' ')
        {
            plain += link;
            rest = after;
        }
    }
    plain += rest;
    let (mut words, mut rest) = (String::new(), &plain[..]);
    // A tag has a name and an end. Everything else that begins like one is only smaller than something.
    while let Some((before, after)) = rest.split_once('<') {
        words += before;
        rest = after;
        match after.split_once('>') {
            Some((tag, after)) if tag.starts_with(|c: char| c.is_ascii_alphabetic() || "/!".contains(c)) => rest = after,
            _ => words.push('<'),
        }
    }
    words += rest;
    let plain: String = words.chars().filter(|c| !"*`".contains(*c) && !c.is_control()).collect();
    let end = plain.match_indices(['.', '!', '?']).map(|(at, _)| at).find(|at| plain[at + 1..].starts_with(' ') || at + 1 == plain.len());
    short(end.map_or(&plain, |at| plain[..at].trim_end_matches('.')), 140)
}
