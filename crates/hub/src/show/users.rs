//! Who uses something. Only a compiler knows that for sure, but a name, what stands before it and
//! what else a file mentions tell nearly as much, in every language.

use super::code::is_test;
use super::edits::call;
use super::index::Kind as Rows;
use super::{File, Look, outline, readable, words};
use crate::near::refers;
use knujia_code::{Kind, Symbol};
use knujia_core::Result;
use knujia_core::diff::is_text;
use knujia_core::reply::{Reply, some};
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The most files that are searched for a name, and the most of them that are then read closely.
/// That takes a hundred times longer.
const MOST_SEARCHED: usize = 120;
const MOST_READ: usize = 25;

/// What somebody uses.
struct Used<'a> {
    f: &'a File,
    s: &'a Symbol,
    name: &'a str,
    /// Nothing else is called like that.
    is_only: bool,
}

/// Says who calls or names it, by the names of the functions they do it in. Tests apart.
pub fn users(look: &Look, f: &File, s: &Symbol, reply: &mut Reply) -> Result<()> {
    let Some(name) = words::last_name(&s.name) else { return Ok(()) };
    let is_only = look.index.find(Rows::File, &[words::defines(name)], 2)?.len() < 2 && look.outline(f).iter().filter(|o| words::last_name(&o.name) == Some(name)).count() < 2;
    let used = Used { f, s, name, is_only };
    let (files, left_out) = look.files(look.files_with(&[words::wanted(name)], MOST_SEARCHED)?)?;
    let is_cut = left_out > 0 || files.len() >= MOST_SEARCHED;
    let mut files: Vec<File> = files.into_par_iter().filter(|other| used.may_be_in(other)).collect();
    // Most users of something are not far from it.
    files.sort_by_cached_key(|other| Reverse(other.path.bytes().zip(f.path.bytes()).take_while(|(a, b)| a == b).count()));
    let unread = files.len().saturating_sub(MOST_READ);
    files.truncate(MOST_READ);
    let versions = look.versions;
    let places: Vec<(File, Vec<(String, usize)>)> = files.into_par_iter().map(|other| { let places = used.places(&other, &outline(versions, &other)); (other, places) }).collect();
    let (mut code, mut tests) = (vec![], vec![]);
    for (other, places) in places {
        let (in_tests, in_code): (Vec<_>, Vec<_>) = places.into_iter().partition(|(place, _)| is_test(&other.path, place));
        for (list, to, most) in [(in_code, &mut code, 8), (in_tests, &mut tests, 3)] {
            if !list.is_empty() {
                to.push((Reverse(list.len()), format!("{}: {}", other.path, some(list.iter().map(|(place, line)| format!("{place} {line}")), most))));
            }
        }
    }
    code.sort();
    tests.sort();
    let how = format!("show \"{name}\"");
    let lines = |list: Vec<(Reverse<usize>, String)>| list.into_iter().map(|(_, line)| line).collect::<Vec<_>>();
    if !code.is_empty() {
        reply.put("used_by", look.fit(lines(code), 8, &how));
    } else if s.kind == Kind::Function && unread == 0 && !is_cut && !is_test(&f.path, &s.name) {
        reply.put("used_by", if tests.is_empty() { "nobody, as far as names tell" } else { "only tests" });
    }
    if is_cut || unread > 0 {
        reply.put("and", format!("{} more files have this word: {how}", if is_cut { "many".into() } else { unread.to_string() }));
    }
    reply.put("tests", look.fit(lines(tests), 3, &how));
    Ok(())
}

impl Used<'_> {
    /// Many things are called "new". Those who mean this one say the name of its type or of its
    /// file, too.
    fn may_be_in(&self, other: &File) -> bool {
        is_text(&other.text)
            && family(&other.path) == family(&self.f.path)
            && whole(&readable(&other.text), self.name).next().is_some()
            && (self.is_only || other.path == self.f.path || refers(&other.text, &self.f.path, &self.s.name))
    }

    /// The functions of a file that use it, each with the first line where it does.
    fn places(&self, other: &File, symbols: &[Symbol]) -> Vec<(String, usize)> {
        let text = readable(&other.text);
        let all: Vec<&str> = text.lines().collect();
        let is_variable = ["let ", "let mut ", "const ", "var "].iter().any(|new| text.contains(&format!("{new}{}", self.name)));
        let mut places = BTreeMap::new();
        for u in knujia_code::uses(&other.path, &other.text).iter().filter(|u| u.name == self.name) {
            let line = all.get(u.line - 1).copied().unwrap_or_default();
            let is_itself = other.path == self.f.path && self.s.lines.contains(&u.line);
            if is_itself || is_import(line) || self.is_another(line) || !self.is_called(line, family(&other.path), is_variable) {
                continue;
            }
            match knujia_code::at(symbols, u.line) {
                Some(s) => _ = places.entry(call(s)).or_insert(u.line),
                // `impl Queue {` belongs to it.
                None if line.starts_with("impl") => {}
                None => _ = places.entry("line".into()).or_insert(u.line),
            }
        }
        places.into_iter().collect()
    }

    /// Whether a line means something else with this name, such as `Other::new()`.
    fn is_another(&self, line: &str) -> bool {
        let stem = self.f.path.rsplit('/').next().and_then(|n| n.split('.').next()).unwrap_or_default();
        let owner = self.s.name.rsplit("::").nth(1).unwrap_or(stem);
        let Some(at) = whole(line, self.name).next().filter(|_| !self.is_only) else { return false };
        let is_path = line[..at].ends_with("::");
        let before = line[..at].trim_end_matches("::").trim_end_matches('.');
        let start = before.char_indices().rev().take_while(|(_, c)| words::is_letter(*c)).last().map_or(before.len(), |(at, _)| at);
        let of = &before[start..];
        // Of `queue.next()` nobody knows what the queue is, unless it is a type.
        before.len() < at && of != owner && !matches!(of, "" | "Self" | "self" | "crate" | "super") && (is_path || of.starts_with(char::is_uppercase))
    }

    /// A variable can have the name of a function.
    fn is_called(&self, line: &str, family: &str, is_variable: bool) -> bool {
        self.s.kind != Kind::Function
            || matches!(family, "rb" | "sh" | "bash" | "css")
            || whole(line, self.name).any(|at| {
                let (before, after) = (&line[..at], &line[at + self.name.len()..]);
                after.starts_with(['(', '!', '<', '`']) || after.starts_with("::") || before.ends_with("::") || !is_variable && after.starts_with([')', ','])
            })
    }
}

pub fn is_import(line: &str) -> bool {
    ["use ", "pub use ", "import ", "from ", "#include"].iter().any(|start| line.trim_start().starts_with(start))
}

/// The languages that can call each other.
fn family(path: &str) -> &str {
    match path.rsplit(['.', '/']).next().unwrap_or_default() {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => "js",
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" => "c",
        "java" | "kt" | "kts" | "scala" => "java",
        other => other,
    }
}

/// Where a name stands as a whole word.
fn whole<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    memchr::memmem::find_iter(text.as_bytes(), name).filter(move |at| !text[..*at].ends_with(words::is_letter) && !text[at + name.len()..].starts_with(words::is_letter))
}
