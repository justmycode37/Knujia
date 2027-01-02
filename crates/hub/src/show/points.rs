//! What a message points at. There is no syntax to learn: agents write `landing.rs:120-140` and
//! "land() in landing.rs" anyway, and the hub looks it up in what the writer has in front of it. These lines
//! are kept with the message, so everybody sees what the writer saw, landed or not. What looks like a
//! place and is none stays text. A message can bring files, too.

use super::code::{defined, fits, named, range};
use super::sheet::{Line, pieces};
use super::*;
use crate::forget::is_gone;
use crate::project::{Project, Tx};
use crate::proof;
use knujia_core::diff::{Hunk, lines, media};
use knujia_core::keys;
use knujia_core::paths::is_secret;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;
use std::sync::Arc;

// --- What a text says ---

/// Something that may be a place, in the words of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hint {
    /// Where these words begin in the text.
    at: usize,
    said: String,
    /// Empty if only a name was said.
    path: String,
    lines: Option<Lines>,
    name: String,
}

struct Word<'t> {
    text: &'t str,
    /// Between backticks, so it is code, whatever it looks like.
    ticked: bool,
    /// A sentence ends here.
    ends: bool,
    /// A comma comes next, so what follows it is something else.
    pauses: bool,
    /// Where it begins in the text.
    at: usize,
}

/// Nobody points at more with one message, and each has to be looked up.
const MOST: usize = 40;
/// How many names can stand together before or after the file that they are in.
const TOGETHER: usize = 6;

/// Where a part of a text begins in it.
fn place(text: &str, part: &str) -> usize {
    part.as_ptr() as usize - text.as_ptr() as usize
}

fn words(text: &str) -> Vec<Word<'_>> {
    let mut words = vec![];
    for raw in text.split(|c: char| c.is_whitespace() || "[]{}<>\"'“”„«»,;".contains(c)) {
        let ticked = raw.contains('`');
        let pauses = text[place(text, raw) + raw.len()..].starts_with([',', ';']);
        for part in raw.split('`') {
            let word = part.trim_start_matches(['(', '*']);
            let mut clean = word.trim_end_matches(['.', ':', '!', '?', '*']);
            // The bracket that closes "(see land())" belongs to the sentence.
            let mut open = clean.matches(')').count().saturating_sub(clean.matches('(').count());
            while open > 0 && let Some(inner) = clean.strip_suffix(')') {
                (clean, open) = (inner.trim_end_matches(['.', ':', '!', '?', '*']), open - 1);
            }
            if !clean.is_empty() {
                words.push(Word { text: clean, ticked, ends: word.ends_with(['.', '!', '?']), pauses, at: place(text, clean) });
            }
        }
    }
    words
}

fn is_word(part: &str) -> bool {
    !part.starts_with(|c: char| c.is_ascii_digit()) && words::last_name(part).is_some()
}

/// The name that a word is, if it can only be one from code: `land()`, `Queue::next`, `wait_s`, `HubError`.
fn name(word: &Word) -> Option<String> {
    let bare = word.text.split('(').next().unwrap_or_default().trim_start_matches('.');
    let is_code = word.ticked
        || word.text.contains("()")
        || bare.contains("::")
        || bare.trim_matches('_').contains('_')
        || bare.chars().zip(bare.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    (is_code && bare.split("::").flat_map(|part| part.split('.')).all(is_word)).then(|| bare.replace('.', "::"))
}

/// A path, and what is said about a place in it.
fn path(word: &str) -> Option<(&str, &str)> {
    let (path, rest) = word.split_once([':', '#']).unwrap_or((word, ""));
    let is_path = names::is_file(path) && !path.contains(['(', ')', '=', '@']) && !word.contains("://");
    is_path.then_some((path, rest))
}

fn numbers(word: &str) -> Option<Lines> {
    range(&word.replace('–', "-"))
}

/// "lines 10 to 20" and "lines 10, 14 and 20", from the first word on: where it ends, and what it says. Only the first
/// of several is a word to press, as the others are bare numbers.
fn listed(words: &[Word], first: usize) -> (usize, Vec<(String, Lines)>) {
    let word = |i: usize| words.get(i).map_or("", |w| w.text);
    let goes_on = |i: usize| words.get(i - 1).is_some_and(|w| !w.ends);
    let (mut at, mut all) = (first + 1, vec![]);
    while let Some(mut lines) = numbers(word(at)) {
        let mut said = format!("{} {}", word(first), word(at));
        at += 1;
        if goes_on(at) && matches!(word(at), "to" | "through" | "until" | "-" | "–") && let Some(end) = numbers(word(at + 1)).filter(|end| end.start() > lines.end()) {
            (said, lines) = (format!("{said} {} {}", word(at), word(at + 1)), *lines.start()..=*end.end());
            at += 2;
        }
        all.push((if all.is_empty() { said } else { String::new() }, lines));
        let next = at + usize::from(matches!(word(at), "and" | "or"));
        // "And 3 more" is no line.
        let last = all.last().map_or(0, |(_, lines)| *lines.end());
        if !goes_on(at) || !word(first).eq_ignore_ascii_case("lines") || numbers(word(next)).is_none_or(|next| *next.start() <= last) {
            break;
        }
        at = next;
    }
    (at, all)
}

fn hints(text: &str) -> Vec<Hint> {
    let words = words(text);
    let word = |i: usize| words.get(i).map_or("", |w| w.text);
    let is_line = |i: usize| matches!(word(i).to_lowercase().as_str(), "line" | "lines");
    let mut found: Vec<Hint> = vec![];
    let mut add = |at: usize, said: &str, path: &str, lines: Option<Lines>, name: String| {
        if found.len() < 4 * MOST {
            found.push(Hint { at: words[at].at, said: said.into(), path: path.into(), lines, name });
        }
    };
    // Names that were said to be in a file. If they aren't there, nobody knows which one is meant.
    let mut placed = HashSet::new();
    // What stands in front of "in landing.rs" is in there, whatever comes before it.
    for (i, w) in words.iter().enumerate() {
        let Some((path, _)) = path(w.text) else { continue };
        if i < 2 || !matches!(word(i - 1), "in" | "of") {
            continue;
        }
        let first = (i - 1).saturating_sub(2 * TOGETHER);
        if let Some(at) = (first..i - 1).rev().find(|at| is_line(*at)) {
            let (end, all) = listed(&words, at);
            if end == i - 1 {
                all.into_iter().for_each(|(said, lines)| add(at, &said, path, Some(lines), String::new()));
            }
        }
        for (at, before) in words[..i - 1].iter().enumerate().rev().take(TOGETHER).take_while(|(_, w)| !w.ends) {
            match name(before) {
                Some(name) => {
                    placed.insert(at);
                    add(at, before.text, path, None, name);
                }
                None if matches!(before.text, "and" | "or" | "both") => {}
                None => break,
            }
        }
    }
    for (i, w) in words.iter().enumerate() {
        let Some((path, rest)) = path(w.text) else {
            if let Some(name) = name(w).filter(|_| !placed.contains(&i) && (w.text.contains("()") || w.text.contains("::"))) {
                add(i, w.text, "", None, name);
            }
            continue;
        };
        match numbers(rest) {
            Some(lines) => add(i, w.text, path, Some(lines), String::new()),
            None if rest.is_empty() => add(i, w.text, path, None, String::new()),
            None => add(i, w.text, path, None, rest.split('(').next().unwrap_or_default().trim_matches(':').replace('.', "::")),
        }
        if w.ends {
            continue;
        }
        if is_line(i + 1) {
            listed(&words, i + 1).1.into_iter().for_each(|(said, lines)| add(i + 1, &said, path, Some(lines), String::new()));
        }
        if w.pauses {
            continue;
        }
        // "work.rs and stop()" may be two things.
        let mut is_there = true;
        for (at, after) in words.iter().enumerate().skip(i + 1).take(TOGETHER) {
            match name(after) {
                Some(name) if self::path(after.text).is_none() => {
                    if is_there {
                        placed.insert(at);
                    }
                    add(at, after.text, path, None, name);
                }
                None if matches!(after.text, "and" | "or") => is_there = false,
                _ => break,
            }
            if after.ends {
                break;
            }
        }
    }
    found
}

// --- What it is ---

impl Point {
    fn lines(&self) -> Option<Lines> {
        (self.first > 0).then_some(self.first as usize..=self.last as usize)
    }
}

/// Everything that a text points at, each once, as `who` has it.
pub fn found(view: &View, who: &Caller, text: &str) -> Result<Vec<Point>> {
    let hints = hints(text);
    if hints.is_empty() {
        return Ok(vec![]);
    }
    let look = Look::new(view, who, &Show { what: None, at: None, path: None })?;
    let own: HashSet<String> = match work::current(view, &who.name)? {
        Some(w) => diff_trees(view, w.base_tree, w.tree)?.into_iter().map(|d| d.path).collect(),
        None => HashSet::new(),
    };
    let (mut files, mut points, mut lone) = (HashMap::new(), Vec::<(usize, Point)>::new(), 0);
    for hint in hints {
        if points.len() == MOST {
            break;
        }
        if hint.path.is_empty() {
            lone += 1;
            if lone <= MOST / 2 && let Some((f, s)) = only(defined(&look, &hint.name)?, |(f, _)| own.contains(&f.path), |(f, s)| !is_test(&f.path, &s.name)) {
                add(&mut points, hint.at, point(hint.said, &f, Some(s.lines), s.name, Meant::Name));
            }
            continue;
        }
        if !files.contains_key(&hint.path) {
            if files.len() == MOST {
                continue;
            }
            files.insert(hint.path.clone(), called(&look, &hint.path)?);
        }
        let fitting = files[&hint.path].iter().filter_map(|f| in_file(&look, f, &hint)).collect();
        // `work.rs` is the one that the writer edits, or else the one that isn't a test.
        if let Some(p) = only(fitting, |p| own.contains(&p.path), |p| !is_test(&p.path, "")) {
            add(&mut points, hint.at, p);
        }
    }
    hold_no_key(view, &points)?;
    Ok(counted(text, points))
}

/// The same word can mean a place in each of two files, but the same place counts once, and where a name was found
/// alone, the word means nothing new.
fn add(points: &mut Vec<(usize, Point)>, at: usize, p: Point) {
    let is_known = |(_, known): &(usize, Point)| known.said == p.said && (p.kind == Meant::Name || (&known.path, known.first, known.last) == (&p.path, p.first, p.last));
    if !points.iter().any(is_known) {
        points.push((at, p));
    }
}

/// ASCII lookup for characters that prevent a code reference from starting immediately after them:
/// alphanumeric, `-`, `_`, `@`, `/`, `.`.
const ASCII_BLOCKS: [bool; 128] = {
    let mut table = [false; 128];
    let mut i = 0usize;
    while i < 128 {
        let b = i as u8;
        table[i] = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'@' | b'/' | b'.');
        i += 1;
    }
    table
};

/// Says of each which one of the same words it is, as somebody counts who goes through the text and takes the longest
/// that begins at a place. The page does just that.
fn counted(text: &str, mut points: Vec<(usize, Point)>) -> Vec<Point> {
    if points.is_empty() || text.is_empty() {
        return points.into_iter().map(|(_, p)| p).collect();
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let blocks_start = |c: char| if c.is_ascii() { ASCII_BLOCKS[c as usize] } else { c.is_alphanumeric() };

    struct Pattern {
        said: String,
        first_byte: u8,
        ends_blocking: bool,
        times: u32,
        /// `(point_at, point_index)` sorted ascending by `point_at`.
        targets: Vec<(usize, usize)>,
        next_target: usize,
    }

    let mut by_said: HashMap<&str, usize> = HashMap::new();
    let mut patterns: Vec<Pattern> = Vec::new();
    for (idx, (there, p)) in points.iter().enumerate() {
        if p.said.is_empty() {
            continue;
        }
        if let Some(&pat_idx) = by_said.get(p.said.as_str()) {
            patterns[pat_idx].targets.push((*there, idx));
        } else {
            let pat_idx = patterns.len();
            by_said.insert(p.said.as_str(), pat_idx);
            let first_byte = p.said.as_bytes()[0];
            let ends_blocking = p.said.chars().next_back().is_some_and(blocks_start);
            patterns.push(Pattern { said: p.said.clone(), first_byte, ends_blocking, times: 0, targets: vec![(*there, idx)], next_target: 0 });
        }
    }
    drop(by_said);
    if patterns.is_empty() {
        return points.into_iter().map(|(_, p)| p).collect();
    }
    // Sort by `(first_byte, descending byte length)` so the first matching pattern in a bucket is the longest.
    patterns.sort_unstable_by(|a, b| a.first_byte.cmp(&b.first_byte).then_with(|| b.said.len().cmp(&a.said.len())));
    for pat in &mut patterns {
        pat.targets.sort_unstable_by_key(|&(there, _)| there);
    }
    let mut buckets = [(0usize, 0usize); 256];
    let mut i = 0;
    while i < patterns.len() {
        let b = patterns[i].first_byte as usize;
        let start = i;
        while i < patterns.len() && patterns[i].first_byte as usize == b {
            i += 1;
        }
        buckets[b] = (start, i);
    }

    let bytes = text.as_bytes();
    let mut at = 0usize;
    let mut before_blocks = false;
    while at < bytes.len() {
        let b = bytes[at];
        if !before_blocks {
            let (start, end) = buckets[b as usize];
            if start < end {
                let tail = &text[at..];
                if let Some(pat_idx) = (start..end).find(|&idx| tail.strip_prefix(patterns[idx].said.as_str()).is_some_and(|rest| !rest.starts_with(is_word))) {
                    let pat = &mut patterns[pat_idx];
                    let count = pat.times;
                    pat.times += 1;
                    while pat.next_target < pat.targets.len() && pat.targets[pat.next_target].0 < at {
                        pat.next_target += 1;
                    }
                    while pat.next_target < pat.targets.len() && pat.targets[pat.next_target].0 == at {
                        points[pat.targets[pat.next_target].1].1.which = count;
                        pat.next_target += 1;
                    }
                    before_blocks = pat.ends_blocking;
                    at += pat.said.len();
                    continue;
                }
            }
        }
        if b < 0x80 {
            before_blocks = ASCII_BLOCKS[b as usize];
            at += 1;
        } else {
            let Some(c) = text[at..].chars().next() else { break };
            before_blocks = c.is_alphanumeric();
            at += c.len_utf8();
        }
    }
    points.into_iter().map(|(_, p)| p).collect()
}

/// What nobody may say, nobody may point at either, unless everybody has it on trunk already.
fn hold_no_key(view: &View, points: &[(usize, Point)]) -> Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    let trunk = view.head()?.tree;
    let mut seen: HashMap<Hash, Vec<usize>> = HashMap::new();
    for (_, p) in points {
        let new = match seen.entry(p.file) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let there = find(view, trunk, &p.path)?;
                let found = if there.is_some_and(|f| f.hash == p.file) {
                    vec![]
                } else {
                    let before = there.map(|f| view.blob(f.hash)).transpose()?.unwrap_or_default();
                    keys::new(&p.path, &before, &view.blob(p.file)?).into_iter().map(|key| key.line).collect()
                };
                new.insert(found)
            }
        };
        if let Some(line) = new.iter().find(|line| p.lines().is_none_or(|lines| lines.contains(line))) {
            return Err(holds_a_key(&p.path, *line));
        }
    }
    Ok(())
}

fn holds_a_key(path: &str, line: usize) -> Error {
    err!("holds_a_key", "{}:{line} holds a key, and everybody in the project could read it.", short(path, 200)).next("Show or point at something without it, or say it in words.").next("If it opens nothing, write \"fake\" next to it.")
}

/// The one that is meant. If it could be several, it is the only likely one. If there is none, nobody knows.
fn only<T>(mut all: Vec<T>, is_likely: impl Fn(&T) -> bool, is_next: impl Fn(&T) -> bool) -> Option<T> {
    let place = |is: &dyn Fn(&T) -> bool| {
        let mut fitting = all.iter().enumerate().filter(|(_, one)| is(one));
        fitting.next().filter(|_| fitting.next().is_none()).map(|(i, _)| i)
    };
    let i = place(&|_| true).or_else(|| place(&is_likely)).or_else(|| place(&is_next))?;
    Some(all.swap_remove(i))
}

/// The files that a path can mean. Private ones are none, and neither is what somebody else has in its
/// directory: the writer has seen that there, and not in its own.
fn called(look: &Look, path: &str) -> Result<Vec<File>> {
    let path = names::in_project(&look.who.name, path);
    if path.contains(".knujia/") || path.split('/').any(|part| part == "..") {
        return Ok(vec![]);
    }
    let paths = if find(look.view, look.tree, path)?.is_some() { vec![path.into()] } else { named(look, path)? };
    // Whoever asks for a file gets the nearest one. But `node_modules/foo/README.md` doesn't say that it is ours.
    let end = format!("/{}", path.trim_matches('/').to_lowercase());
    let is_said = |path: &&String| {
        let path = format!("/{}", path.to_lowercase());
        path.ends_with(&end) || path.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with(&end))
    };
    let files = paths.iter().filter(is_said).filter(|path| !is_secret(path)).take(20).map(|path| look.file(path));
    files.filter_map(Result::transpose).collect()
}

fn point(said: String, f: &File, lines: Option<Lines>, name: String, kind: Meant) -> Point {
    let (first, last) = lines.map_or((0, 0), |lines| (*lines.start() as u32, *lines.end() as u32));
    Point { message: MessageId(0), said, which: u32::MAX, path: f.path.clone(), file: f.hash, first, last, name, kind }
}

fn in_file(look: &Look, f: &File, hint: &Hint) -> Option<Point> {
    let point = |lines, name| Some(point(hint.said.clone(), f, lines, name, Meant::Place));
    if let Some(wanted) = &hint.lines {
        let count = if is_text(&f.text) { count_lines(&f.text) } else { 0 };
        return if *wanted.start() <= count { point(Some(*wanted.start()..=count.min(*wanted.end())), String::new()) } else { None };
    }
    if hint.name.is_empty() {
        return point(None, String::new());
    }
    let small: Vec<String> = hint.name.split("::").filter(|part| !matches!(*part, "" | "self" | "crate")).map(str::to_lowercase).collect();
    let file = f.read(look.versions);
    let last = words::last_name(&hint.name);
    // `Tree` is not `tree()`, unless there is nothing else.
    let s = file.outline.iter().filter(|s| fits(&f.path, &s.name, &small)).min_by_key(|s| (words::last_name(&s.name) != last, s.name.matches("::").count()))?;
    point(Some(s.lines.clone()), s.name.clone())
}

// --- Files that a message shows ---

const MOST_SHOWN: usize = 10;

/// Files that somebody shows with a message. Their hashes stand behind an @, or they are in the
/// writer's directory.
pub fn shown(view: &View, who: &Caller, files: &[String]) -> Result<Vec<Point>> {
    if files.len() > MOST_SHOWN {
        return Err(err!("too_many", "At most {MOST_SHOWN} files with one message.").next("Show those that say it best."));
    }
    let tree = work::current(view, &who.name)?.map_or(view.head()?.tree, |w| w.tree);
    files.iter().map(|file| one_shown(view, tree, file.trim())).collect()
}

fn one_shown(view: &View, tree: Hash, file: &str) -> Result<Point> {
    let (path, sent) = proof::sent(file);
    if is_secret(path) {
        return Err(err!("private", "{} holds what nobody else may see.", short(path, 80)).next("Say in words what matters about it."));
    }
    let hash = proof::contents(view, tree, path, sent)?;
    let data = view.blob(hash)?;
    let name = one_line(path.rsplit('/').next().unwrap_or(path), 100);
    let Some(kind) = kind_of(&name, &data) else {
        return Err(err!("bad_file", "Nobody could look at {}: it is no picture, clip, page or text.", short(path, 80)).next("Show a png, jpg, webp, gif, mp4, webm, html or any text, or a picture of it."));
    };
    if kind == "text/html" {
        proof::touchable(&name, &data)?;
    }
    if let Some(key) = keys::find(&name, &data).first() {
        return Err(holds_a_key(&name, key.line));
    }
    Ok(Point { message: MessageId(0), said: name.clone(), which: 0, path: name, file: hash, first: 0, last: 0, name: kind.into(), kind: Meant::File })
}

/// What a file is, by what is in it. A name says nothing about that, except that a text wants to be a page.
fn kind_of(name: &str, data: &[u8]) -> Option<&'static str> {
    media(data).or(match data {
        _ if data.is_empty() || !is_text(data) || std::str::from_utf8(data).is_err() => None,
        _ if name.to_lowercase().ends_with(".html") => Some("text/html"),
        _ => Some("text/plain"),
    })
}

// --- Kept with the message ---

pub fn keep(tx: &Tx, message: MessageId, points: &[Point]) -> Result<()> {
    for p in points {
        tx.run(
            "INSERT INTO points (message, said, path, file, first, last, name, kind, which) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            (message, &p.said, &p.path, p.file, p.first, p.last, &p.name, p.kind, p.which),
        )?;
    }
    Ok(())
}

pub fn of(view: &View, message: MessageId) -> Result<Vec<Point>> {
    let mut all: Vec<Point> = view.all("WHERE message = ?1 ORDER BY rowid", (message,))?;
    if all.is_empty() {
        return Ok(all);
    }
    if all.len() == 1 {
        if is_gone(view, all[0].file)? {
            (all[0].first, all[0].last, all[0].name) = (0, 0, if all[0].kind == Meant::File { "text/plain".into() } else { String::new() });
        }
        return Ok(all);
    }
    let mut gone: HashMap<Hash, bool> = HashMap::new();
    for p in &mut all {
        let is = match gone.entry(p.file) {
            Entry::Occupied(known) => *known.get(),
            Entry::Vacant(slot) => *slot.insert(is_gone(view, p.file)?),
        };
        // The word that stands in its place has none of these lines, and is no picture.
        if is {
            (p.first, p.last, p.name) = (0, 0, if p.kind == Meant::File { "text/plain".into() } else { String::new() });
        }
    }
    Ok(all)
}

// --- Fast line-boundary helpers ---

#[inline(always)]
fn newline_mask(word: u64) -> u64 {
    const NL: u64 = 0x0a0a_0a0a_0a0a_0a0a;
    const MASK7F: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    const HI: u64 = 0x8080_8080_8080_8080;
    let x = word ^ NL;
    !((x & MASK7F).wrapping_add(MASK7F) | x) & HI
}

/// Exact line count matching `knujia_core::diff::lines(text).len()`, without allocating.
fn count_lines(text: &[u8]) -> usize {
    if text.is_empty() {
        return 0;
    }
    let (chunks, rem) = text.as_chunks::<8>();
    let mut nl = 0usize;
    for chunk in chunks {
        nl += newline_mask(u64::from_le_bytes(*chunk)).count_ones() as usize;
    }
    for &b in rem {
        nl += usize::from(b == b'\n');
    }
    nl + usize::from(text[text.len() - 1] != b'\n')
}

/// Byte offsets partitioning `text` into the exact slices of `knujia_core::diff::lines(text)`.
/// Empty if `text` is empty; otherwise `offsets.len() == line_count + 1` and line `i` is
/// `&text[offsets[i]..offsets[i + 1]]`.
fn line_offsets(text: &[u8]) -> Vec<usize> {
    if text.is_empty() {
        return vec![];
    }
    let sample_len = text.len().min(4096);
    let (sample_chunks, sample_rem) = text[..sample_len].as_chunks::<8>();
    let mut sample_nl = 0usize;
    for chunk in sample_chunks {
        sample_nl += newline_mask(u64::from_le_bytes(*chunk)).count_ones() as usize;
    }
    for &b in sample_rem {
        sample_nl += usize::from(b == b'\n');
    }
    let cap = if sample_len == text.len() {
        sample_nl + usize::from(text[text.len() - 1] != b'\n') + 1
    } else {
        let est = ((sample_nl + 1) as u64).saturating_mul(text.len() as u64) / (sample_len as u64);
        let est = est as usize;
        est.saturating_add(est >> 3).saturating_add(17).min(text.len() + 1)
    };
    let mut out = Vec::with_capacity(cap);
    out.push(0);
    let (chunks, rem) = text.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let mut mask = newline_mask(u64::from_le_bytes(*chunk));
        while mask != 0 {
            let nl = offset + (mask.trailing_zeros() >> 3) as usize;
            out.push(nl + 1);
            mask &= mask.wrapping_sub(1);
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            out.push(offset + i + 1);
        }
    }
    if out.last().copied().unwrap_or(0) < text.len() {
        out.push(text.len());
    }
    out
}

/// Byte slice covering 1-based line range `at` in `text`, matching `story::lines_of` without copying.
fn nth_line_bytes<'a>(text: &'a [u8], at: &Lines) -> &'a [u8] {
    let start_idx = at.start().saturating_sub(1);
    let end_idx = *at.end();
    if text.is_empty() || end_idx <= start_idx {
        return &[];
    }
    let mut start_byte = if start_idx == 0 { Some(0) } else { None };
    let mut end_byte = text.len();
    let mut nl_count = 0usize;
    let (chunks, rem) = text.as_chunks::<8>();
    let mut offset = 0usize;
    for chunk in chunks {
        let mut mask = newline_mask(u64::from_le_bytes(*chunk));
        let bits = mask.count_ones() as usize;
        if bits > 0 {
            let next_count = nl_count + bits;
            if start_byte.is_none() && next_count >= start_idx {
                let mut m = mask;
                let mut c = nl_count;
                while m != 0 {
                    c += 1;
                    let nl = offset + (m.trailing_zeros() >> 3) as usize;
                    if c == start_idx {
                        start_byte = Some(nl + 1);
                        break;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            if next_count >= end_idx {
                let mut c = nl_count;
                while mask != 0 {
                    c += 1;
                    let nl = offset + (mask.trailing_zeros() >> 3) as usize;
                    if c == end_idx {
                        end_byte = nl + 1;
                        let start = start_byte.unwrap_or(text.len());
                        return &text[start..end_byte.max(start)];
                    }
                    mask &= mask.wrapping_sub(1);
                }
            }
            nl_count = next_count;
        }
        offset += 8;
    }
    for (i, &b) in rem.iter().enumerate() {
        if b == b'\n' {
            nl_count += 1;
            let next = offset + i + 1;
            if start_byte.is_none() && nl_count == start_idx {
                start_byte = Some(next);
            }
            if nl_count == end_idx {
                end_byte = next;
                break;
            }
        }
    }
    let start = start_byte.unwrap_or(text.len());
    &text[start..end_byte.max(start)]
}

/// Byte buffer with precomputed line offsets (`0`, followed by the end of each line) so places in the
/// same file index lines in O(1) without rescanning.
struct SplitText {
    bytes: Arc<[u8]>,
    offsets: Vec<usize>,
}

impl SplitText {
    fn new(bytes: Arc<[u8]>) -> SplitText {
        let offsets = line_offsets(&bytes);
        SplitText { bytes, offsets }
    }

    fn len(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    fn line(&self, i: usize) -> &[u8] {
        &self.bytes[self.offsets[i]..self.offsets[i + 1]]
    }

    fn as_slices(&self) -> Vec<&[u8]> {
        self.offsets.windows(2).map(|w| &self.bytes[w[0]..w[1]]).collect()
    }
}

// --- What a reader gets ---

/// Whoever names more functions than this tells what it did, and doesn't point at them.
const MOST_NAMES: usize = 3;

/// How much of it comes with the news, in characters. The rest is one call away.
const MOST_AT_ONCE: usize = 2_000;

/// More places than this bring no lines: nobody reads them all, and each is compared with what the reader has.
const MOST_PLACES: usize = 10;

/// Shared per-reader lookup state across places and messages in `with()` / `ready()`.
struct ReaderCtx<'a> {
    view: &'a View<'a>,
    reader: &'a str,
    trunk: OnceCell<Hash>,
    mine: OnceCell<Option<Workspace>>,
    senders: HashMap<String, Option<Workspace>>,
    sender_edited: HashMap<(String, String), bool>,
}

impl<'a> ReaderCtx<'a> {
    fn new(view: &'a View<'a>, reader: &'a str) -> Self {
        ReaderCtx { view, reader, trunk: OnceCell::new(), mine: OnceCell::new(), senders: HashMap::new(), sender_edited: HashMap::new() }
    }

    fn trunk(&self) -> Result<Hash> {
        if let Some(&tree) = self.trunk.get() {
            return Ok(tree);
        }
        let tree = self.view.head()?.tree;
        Ok(*self.trunk.get_or_init(|| tree))
    }

    fn mine(&self) -> Result<Option<&Workspace>> {
        if let Some(work) = self.mine.get() {
            return Ok(work.as_ref());
        }
        let work = work::current(self.view, self.reader)?;
        Ok(self.mine.get_or_init(|| work).as_ref())
    }

    fn is_edited(&mut self, sender: &str, path: &str) -> Result<bool> {
        let key = (sender.to_string(), path.to_string());
        if let Some(&edited) = self.sender_edited.get(&key) {
            return Ok(edited);
        }
        let work = match self.senders.get(sender) {
            Some(w) => w.clone(),
            None => {
                let w = work::current(self.view, sender)?;
                self.senders.insert(sender.to_string(), w.clone());
                w
            }
        };
        let edited = match work {
            Some(w) if w.tree == w.base_tree => false,
            Some(w) => find(self.view, w.tree, path)? != find(self.view, w.base_tree, path)?,
            None => false,
        };
        self.sender_edited.insert(key, edited);
        Ok(edited)
    }
}

/// The lines that come with these messages, in at most so many characters for all of them. To work that out takes as
/// long as the files are, so nobody may do it while everybody waits who wants to write.
pub fn ready(view: &View, messages: &[Message], reader: &str, most: usize) -> Result<HashMap<MessageId, String>> {
    let mut ctx = ReaderCtx::new(view, reader);
    let mut files = HashMap::new();
    let (mut ready, mut size) = (HashMap::new(), 0);
    for m in messages {
        if size > most {
            break;
        }
        let text = with_ctx(&mut ctx, &mut files, m, MOST_AT_ONCE)?;
        size += text.len();
        ready.insert(m.id, text);
    }
    Ok(ready)
}

/// What comes with a message by itself: only whoever is addressed gets it, as everybody pays for what
/// they read.
pub fn told(view: &View, m: &Message, reader: &str, ready: &HashMap<MessageId, String>) -> Result<String> {
    let rank: Option<i64> = view.value("SELECT rank FROM receipts WHERE agent = ?1 AND message = ?2", (reader, m.id))?;
    let all = of(view, m.id)?;
    let mut out = match ready.get(&m.id) {
        _ if rank.is_none_or(|rank| rank > talk::rank::DIRECT) => String::new(),
        Some(text) => text.clone(),
        // It came just now, or there is no room for more.
        None if all.iter().any(|p| p.kind == Meant::Place && p.first > 0) => format!("\nIt points at code: show {}", m.id),
        None => String::new(),
    };
    let files: Vec<&str> = all.iter().filter(|p| p.kind == Meant::File).map(|p| &*p.said).collect();
    if !files.is_empty() {
        out += &format!("\nIt shows {}: show {}", files.join(", "), m.id);
    }
    Ok(out)
}

/// The lines that a message points at, for one reader, in at most so many characters.
pub fn with(view: &View, m: &Message, reader: &str, most: usize) -> Result<String> {
    let mut ctx = ReaderCtx::new(view, reader);
    let mut files = HashMap::new();
    with_ctx(&mut ctx, &mut files, m, most)
}

fn with_ctx(ctx: &mut ReaderCtx, files: &mut HashMap<(String, Hash), Beside>, m: &Message, most: usize) -> Result<String> {
    let all = of(ctx.view, m.id)?;
    let names = all.iter().filter(|p| p.kind == Meant::Place && !p.name.is_empty()).count();
    let mut wanted: Vec<(Point, Lines)> = vec![];
    for p in all.into_iter().filter(|p| p.kind == Meant::Place && (p.name.is_empty() || names <= MOST_NAMES)) {
        if let Some(at) = p.lines()
            && !wanted.iter().any(|(w, there)| (&w.path, there) == (&p.path, &at))
        {
            wanted.push((p, at));
        }
    }
    let more = wanted.len().saturating_sub(MOST_PLACES);
    wanted.truncate(MOST_PLACES);
    let (mut out, mut left) = (String::new(), most);
    for (i, (p, at)) in wanted.iter().enumerate() {
        let key = (p.path.clone(), p.file);
        let file = match files.entry(key) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(Beside::read(ctx, &p.path, p.file)?),
        };
        let text = file.told(ctx, m, p, at, left / (wanted.len() - i), most == MOST_AT_ONCE)?;
        left = left.saturating_sub(text.len());
        out += &text;
    }
    if more > 0 {
        out += &format!("\n{more} more places");
    }
    Ok(out)
}

/// The files of a message, for the program of whoever wants to see them: it puts them where they can be
/// looked at, and a picture into the answer.
pub fn files(view: &View, message: MessageId) -> Result<Vec<Value>> {
    let files = of(view, message)?.into_iter().filter(|p| p.kind == Meant::File);
    Ok(files.map(|p| json!({ "name": p.said, "type": p.name, "blob": p.file })).collect())
}

/// How the lines of one version stand in another.
enum Now {
    At(Lines),
    Differs(Difference),
}

/// Line by line: ' ' in both, '-' only there, '+' only here. Of a long one the text ends somewhere behind `most`.
struct Difference {
    text: String,
    count: usize,
    /// How many of them are only there.
    there: usize,
}

impl Difference {
    fn push_range<'a>(&mut self, mark: char, range: std::ops::Range<usize>, line_at: impl Fn(usize) -> &'a [u8], most: usize) {
        let len = range.len();
        let is_minus = mark == '-';
        for (offset, idx) in range.enumerate() {
            if self.text.len() > most {
                let rem = len - offset;
                self.count += rem;
                if is_minus {
                    self.there += rem;
                }
                return;
            }
            self.count += 1;
            self.there += usize::from(is_minus);
            self.text.push(mark);
            self.text.push_str(readable(line_at(idx)).trim_end());
            self.text.push('\n');
        }
    }
}

/// Where `at` in `theirs` stands unchanged in `yours`, if no hunk touches it.
/// Returns `Ok(lines)` when unchanged, or `Err(k)` with the first hunk index `k` whose `a.end > wanted.start`.
fn locate_hunk(all: &[Hunk], theirs_len: usize, at: &Lines) -> std::result::Result<Lines, usize> {
    let wanted = *at.start() - 1..(*at.end()).min(theirs_len);
    if wanted.is_empty() {
        return Err(all.len());
    }
    let k = all.partition_point(|h| h.a.end <= wanted.start);
    if all.get(k).is_some_and(|h| h.a.start < wanted.end) {
        return Err(k);
    }
    let (next, there) = if k > 0 { (all[k - 1].a.end, all[k - 1].b.end) } else { (0, 0) };
    let start = there + (wanted.start - next) + 1;
    Ok(start..=start + wanted.len() - 1)
}

/// `all` is what differs between the two. To find that takes long, so it is done once for a file.
fn compare_by<'a>(all: &[Hunk], theirs_len: usize, theirs_at: impl Fn(usize) -> &'a [u8], yours_at: impl Fn(usize) -> &'a [u8], at: &Lines, most: usize) -> Now {
    let k = match locate_hunk(all, theirs_len, at) {
        Ok(now) => return Now::At(now),
        Err(k) => k,
    };
    let wanted = *at.start() - 1..(*at.end()).min(theirs_len);
    if wanted.is_empty() {
        return Now::Differs(Difference { text: String::new(), count: 0, there: 0 });
    }
    let mut next = if k > 0 { all[k - 1].a.end } else { 0 };
    let mut found = Difference { text: String::new(), count: 0, there: 0 };
    for h in &all[k..] {
        let from = next.max(wanted.start);
        let to = h.a.start.min(wanted.end);
        if from < to {
            found.push_range(' ', from..to, &theirs_at, most);
        }
        if h.a.start >= wanted.end {
            return Now::Differs(found);
        }
        let touches = if h.a.is_empty() { wanted.start < h.a.start && h.a.start < wanted.end } else { h.a.start < wanted.end && wanted.start < h.a.end };
        if touches {
            found.push_range('-', h.b.clone(), &yours_at, most);
            let a_start = h.a.start.max(wanted.start);
            let a_end = h.a.end.min(wanted.end);
            if a_start < a_end {
                found.push_range('+', a_start..a_end, &theirs_at, most);
            }
        }
        next = h.a.end;
    }
    let from = next.max(wanted.start);
    if from < wanted.end {
        found.push_range(' ', from..wanted.end, &theirs_at, most);
    }
    Now::Differs(found)
}

#[cfg(test)]
fn compare(all: &[Hunk], theirs: &[&[u8]], yours: &[&[u8]], at: &Lines, most: usize) -> Now {
    compare_by(all, theirs.len(), |i| theirs[i], |i| yours[i], at, most)
}

/// Another version of a file that a message points at.
struct Other {
    hash: Hash,
    hunks: Arc<Vec<Hunk>>,
    /// Loaded and split lazily only when `now()` actually needs differing lines.
    lines: OnceCell<SplitText>,
}

impl Other {
    fn has(&self, theirs_len: usize, at: &Lines) -> bool {
        locate_hunk(&self.hunks, theirs_len, at).is_ok()
    }

    fn now(&self, view: &View, theirs: &SplitText, at: &Lines, most: usize) -> Result<Now> {
        if let Ok(now) = locate_hunk(&self.hunks, theirs.len(), at) {
            return Ok(Now::At(now));
        }
        let wanted = *at.start() - 1..(*at.end()).min(theirs.len());
        if wanted.is_empty() {
            return Ok(Now::Differs(Difference { text: String::new(), count: 0, there: 0 }));
        }
        let yours = match self.lines.get() {
            Some(lines) => lines,
            None => {
                let split = SplitText::new(view.blob(self.hash)?);
                self.lines.get_or_init(|| split)
            }
        };
        Ok(compare_by(&self.hunks, theirs.len(), |i| theirs.line(i), |i| yours.line(i), at, most))
    }
}

/// A file that a message points at, beside what its reader has. All of it is compared once, however many places in it
/// are meant, and fallback versions (`base`, `trunk`) are resolved lazily only when `yours` doesn't match.
struct Beside {
    path: String,
    file: Hash,
    text: SplitText,
    known: HashMap<Hash, Rc<Other>>,
    yours: Option<Rc<Other>>,
    /// What the reader's work began with (`None` = not yet resolved).
    base: Option<Option<Rc<Other>>>,
    trunk: Option<Option<Rc<Other>>>,
}

impl Beside {
    fn read(ctx: &ReaderCtx, path: &str, file: Hash) -> Result<Beside> {
        let text = SplitText::new(ctx.view.blob(file)?);
        let yours_tree = match ctx.mine()? {
            Some(w) => w.tree,
            None => ctx.trunk()?,
        };
        let mut beside = Beside { path: path.into(), file, text, known: HashMap::new(), yours: None, base: None, trunk: None };
        beside.yours = beside.resolve(ctx.view, yours_tree)?;
        Ok(beside)
    }

    fn resolve(&mut self, view: &View, tree: Hash) -> Result<Option<Rc<Other>>> {
        let Some(f) = find(view, tree, &self.path)? else { return Ok(None) };
        if let Some(other) = self.known.get(&f.hash) {
            return Ok(Some(other.clone()));
        }
        let other = if f.hash == self.file {
            Rc::new(Other { hash: f.hash, hunks: Arc::default(), lines: OnceCell::new() })
        } else if let Some(hunks) = view.versions.hunks.get(self.file, f.hash) {
            Rc::new(Other { hash: f.hash, hunks, lines: OnceCell::new() })
        } else {
            let split = SplitText::new(view.blob(f.hash)?);
            let a_lines = self.text.as_slices();
            let b_lines = split.as_slices();
            let hunks = view.diff_hunks_lines(self.file, f.hash, &a_lines, &b_lines);
            let lines = OnceCell::new();
            let _ = lines.set(split);
            Rc::new(Other { hash: f.hash, hunks, lines })
        };
        Ok(Some(self.known.entry(f.hash).or_insert(other).clone()))
    }

    fn base(&mut self, ctx: &ReaderCtx) -> Result<Option<Rc<Other>>> {
        if let Some(cached) = &self.base {
            return Ok(cached.clone());
        }
        let mine_trees = ctx.mine()?.map(|w| (w.tree, w.base_tree));
        let resolved = match mine_trees {
            Some((tree, base_tree)) if base_tree == tree => self.yours.clone(),
            Some((_, base_tree)) => self.resolve(ctx.view, base_tree)?,
            None => None,
        };
        self.base = Some(resolved.clone());
        Ok(resolved)
    }

    fn trunk(&mut self, ctx: &ReaderCtx) -> Result<Option<Rc<Other>>> {
        if let Some(cached) = &self.trunk {
            return Ok(cached.clone());
        }
        let trunk_tree = ctx.trunk()?;
        let mine_trees = ctx.mine()?.map(|w| (w.tree, w.base_tree));
        let resolved = match mine_trees {
            None => self.yours.clone(),
            Some((tree, _)) if trunk_tree == tree => self.yours.clone(),
            Some((_, base_tree)) if trunk_tree == base_tree => self.base(ctx)?,
            Some(_) => self.resolve(ctx.view, trunk_tree)?,
        };
        self.trunk = Some(resolved.clone());
        Ok(resolved)
    }

    fn told(&mut self, ctx: &mut ReaderCtx, m: &Message, p: &Point, at: &Lines, most: usize, is_news: bool) -> Result<String> {
        let theirs_len = self.text.len();
        let mut head = format!("\n{}:{}-{}", one_line(&p.path, 200), at.start(), at.end());
        if !p.name.is_empty() {
            head += &format!(" {}", one_line(&p.name, 80));
        }
        let start = (*at.start() - 1).min(theirs_len);
        let end = (*at.end()).min(theirs_len).max(start);
        let wanted = start..end;
        let mut difference = None;
        let mut has_base_cached = None;
        let yours_now = self.yours.as_ref().map(|yours| yours.now(ctx.view, &self.text, at, most)).transpose()?;
        let is_mine = match yours_now {
            Some(Now::At(now)) => {
                if now != *at {
                    head += &format!(", in yours {}-{}", now.start(), now.end());
                }
                true
            }
            None => {
                let has_base = self.base(ctx)?.is_some_and(|b| b.has(theirs_len, at));
                has_base_cached = Some(has_base);
                head += if has_base { ", which you have deleted" } else { ", which you don't have" };
                false
            }
            // So much else stands there that it says nothing about these lines.
            Some(Now::Differs(found)) if found.there > 3 * wanted.len() + 20 => {
                head += ", and yours has something else there";
                false
            }
            Some(Now::Differs(found)) => {
                head += ", - yours, + theirs";
                difference = Some(found);
                false
            }
        };
        if !is_mine {
            let has_base = match has_base_cached {
                Some(b) => b,
                None => self.base(ctx)?.is_some_and(|b| b.has(theirs_len, at)),
            };
            if has_base {
                // Nothing brings it back but they themselves.
                head += if self.yours.is_some() { ". You have changed this yourself" } else { "" };
            } else if self.trunk(ctx)?.is_some_and(|t| t.has(theirs_len, at)) {
                head += ". It is on trunk: save brings it";
            } else if ctx.is_edited(&m.sender, &p.path)? {
                head += &format!(". To take it over: undo {} --at {}", p.path, m.sender);
            }
        }
        let mut out = head + ":\n";
        let (code, count): (Vec<Cow<str>>, usize) = match &difference {
            Some(found) => (found.text.lines().map(Cow::from).collect(), found.count),
            None => (
                wanted
                    .clone()
                    .scan(0, |size, idx| {
                        let line = self.text.line(idx);
                        (*size <= most).then(|| {
                            *size += line.len();
                            String::from_utf8_lossy(line)
                        })
                    })
                    .collect(),
                wanted.len(),
            ),
        };
        for (i, line) in code.iter().enumerate() {
            if i > 0 && out.len() + line.len() > most {
                // The message itself has more of it, and whoever has read that needs the file. A difference has no lines of its own.
                let from = if difference.is_some() { *at.start() } else { at.start() + i };
                let rest = if is_news { m.id.to_string() } else { format!("{}:{from}-{} --at {}", p.path, at.end(), m.sender) };
                return Ok(format!("{out}… {} more lines: show {rest}", count - i));
            }
            out += line[..line.floor_char_boundary(most.max(200))].trim_end();
            out.push('\n');
        }
        out.truncate(out.trim_end().len());
        Ok(out)
    }
}

// --- For a page ---

/// What somebody sees who presses a place or a file in a message.
pub struct Pointed {
    pub point: Point,
    /// What a browser calls it. Nothing else than the kinds of [`kind_of`], and lines are a text.
    pub kind: &'static str,
    /// The lines, or all of the file.
    pub data: Arc<[u8]>,
    /// The same with its colours, if it is a text.
    pub lines: Vec<Line>,
    /// Whether trunk has the same by now, for people.
    pub now: &'static str,
}

/// Of a longer text nobody reads the end on a page.
const MOST_ON_A_PAGE: usize = 200 << 10;

impl Project {
    /// The `n`th of what a message points at.
    pub fn pointed(&self, message: MessageId, n: usize) -> Result<Pointed> {
        self.read(|view| {
            let mut point = i64::try_from(n)
                .ok()
                .map(|off| view.first::<Point>("WHERE message = ?1 ORDER BY rowid LIMIT 1 OFFSET ?2", (message, off)))
                .transpose()?
                .flatten()
                .ok_or_else(|| err!("not_found", "{message} doesn't point at that.").status(404))?;
            if is_gone(view, point.file)? {
                (point.first, point.last, point.name) = (0, 0, if point.kind == Meant::File { "text/plain".into() } else { String::new() });
            }
            let data = view.blob(point.file)?;
            if point.kind == Meant::File {
                let kind = kind_of(&point.said, &data).unwrap_or("text/plain");
                let lines = if kind == "text/plain" { pieces(&point.said, &String::from_utf8_lossy(&data[..data.len().min(MOST_ON_A_PAGE)]), 0) } else { vec![] };
                return Ok(Pointed { point, kind, data, lines, now: "" });
            }
            let mut there_len: Option<usize> = None;
            let at = match point.lines() {
                Some(at) => at,
                None => {
                    let len = count_lines(&data);
                    there_len = Some(len);
                    1..=len
                }
            };
            let now = match find(view, view.head()?.tree, &point.path)? {
                Some(f) if f.hash == point.file => "",
                None => "This file is not in the project now.",
                Some(f) => {
                    let (len, h) = match view.versions.hunks.get(point.file, f.hash) {
                        Some(h) => (*there_len.get_or_insert_with(|| count_lines(&data)), h),
                        None => {
                            let theirs = view.blob(f.hash)?;
                            let there = lines(&data);
                            let len = there.len();
                            let theirs_lines = lines(&theirs);
                            let h = view.diff_hunks_lines(point.file, f.hash, &there, &theirs_lines);
                            (len, h)
                        }
                    };
                    if locate_hunk(&h, len, &at).is_ok() { "" } else { "It is different in the project now." }
                }
            };
            let mut code = String::from_utf8_lossy(nth_line_bytes(&data, &at)).into_owned();
            code.truncate(code.floor_char_boundary(MOST_ON_A_PAGE));
            // What a line is can depend on those before it, such as one in the middle of a comment.
            let mut lines = pieces(&point.path, &String::from_utf8_lossy(&data), at.start() - 1);
            lines.truncate(code.lines().count());
            // Out of their file they begin at the left, and only stand as far in as they do among each other.
            let depth = depth(&code);
            lines.iter_mut().for_each(|line| move_out(line.iter_mut().map(|(_, text)| text), depth));
            let code: String = code.split_inclusive('\n').map(|line| &line[indent(line).len().min(depth)..]).collect();
            Ok(Pointed { point, kind: "text/plain", data: code.into_bytes().into(), lines, now })
        })
    }
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// How much of their indentation all lines have in common. Empty ones don't count.
fn depth(code: &str) -> usize {
    let mut indents = code.lines().filter(|line| !line.trim().is_empty()).map(indent);
    let first = indents.next().unwrap_or_default();
    indents.fold(first.len(), |depth, next| first[..depth].bytes().zip(next.bytes()).take_while(|(a, b)| a == b).count())
}

/// Takes that much of it away from a line that is in pieces.
fn move_out<'a>(pieces: impl Iterator<Item = &'a mut String>, mut depth: usize) {
    for piece in pieces {
        let gone = indent(piece).len().min(depth);
        piece.drain(..gone);
        depth -= gone;
        if !piece.is_empty() {
            return;
        }
    }
}

// --- Whoever comes there later ---

const MOST_REMINDED: usize = 3;

/// Somebody changes lines that others have talked about. It hears that once for each piece of work, as
/// long as these lines were still what the message meant.
pub fn remind(ctx: &Ctx) -> Result<()> {
    let me = &ctx.who.name;
    let found = ctx.project.read(|view| {
        let Some(w) = work::current(view, me)? else { return Ok(None) };
        let mut found = vec![];
        for f in near::footprint(view, &w)?.files.iter().filter(|f| f.readable).take(50) {
            let Some(before) = f.before else { continue };
            if f.after.is_some_and(|after| after.hash == before.hash) {
                continue;
            }
            let points: Vec<Point> = view.all(
                "WHERE path = ?1 AND kind = 'place' AND first > 0
                   AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.id = message AND (m.sender = ?2 OR m.state = 'replaced'))
                   AND NOT EXISTS (SELECT 1 FROM receipts r WHERE r.message = points.message AND r.agent = ?2)
                   AND NOT EXISTS (SELECT 1 FROM told WHERE workspace = ?3 AND other = ?3 AND what = 'said M' || points.message)
                 ORDER BY message DESC LIMIT 20",
                (f.was.as_ref().unwrap_or(&f.path), me, w.id),
            )?;
            if points.is_empty() {
                continue;
            }
            let old_bytes = view.blob(before.hash)?;
            let old_len = count_lines(&old_bytes);
            let mut old_lines: Option<Vec<&[u8]>> = None;
            let changed: Arc<Vec<Hunk>> = match f.after {
                None => Arc::new(if old_len == 0 { vec![] } else { vec![Hunk { a: 0..old_len, b: 0..0 }] }),
                Some(after) => match view.versions.hunks.get(before.hash, after.hash) {
                    Some(h) => h,
                    None => {
                        let new_bytes = view.blob(after.hash)?;
                        let old = old_lines.get_or_insert_with(|| lines(&old_bytes));
                        let new = lines(&new_bytes);
                        view.diff_hunks_lines(before.hash, after.hash, old, &new)
                    }
                },
            };
            // Per distinct `p.file != before.hash`: `(line_count, hunks(p.file -> before))`.
            let mut known: HashMap<Hash, (usize, Arc<Vec<Hunk>>)> = HashMap::new();
            for p in points {
                let Some(at) = p.lines() else { continue };
                let there = if p.file == before.hash {
                    locate_hunk(&[], old_len, &at).ok()
                } else {
                    let (meant_len, meant_hunks) = match known.entry(p.file) {
                        Entry::Occupied(known) => known.into_mut(),
                        Entry::Vacant(slot) => {
                            let text = view.blob(p.file)?;
                            let (len, h) = match view.versions.hunks.get(p.file, before.hash) {
                                Some(h) => (count_lines(&text), h),
                                None => {
                                    let meant_lines = lines(&text);
                                    let len = meant_lines.len();
                                    let old = old_lines.get_or_insert_with(|| lines(&old_bytes));
                                    let h = view.diff_hunks_lines(p.file, before.hash, &meant_lines, old);
                                    (len, h)
                                }
                            };
                            slot.insert((len, h))
                        }
                    };
                    locate_hunk(meant_hunks, *meant_len, &at).ok()
                };
                if let Some(there) = there
                    && locate_hunk(&changed, old_len, &there).is_err()
                {
                    found.push(p);
                }
            }
        }
        found.sort_by_key(|p| Reverse(p.message));
        found.dedup_by_key(|p| p.message);
        found.truncate(MOST_REMINDED);
        Ok((!found.is_empty()).then_some((w, found)))
    })?;
    let Some((w, found)) = found else { return Ok(()) };
    ctx.project.write(|tx| {
        let mut said = vec![];
        for p in &found {
            if near::first_time(tx, w.id, w.id, &format!("said {}", p.message))? {
                let m = tx.message(p.message)?;
                let what = if p.name.is_empty() { format!("{}:{}-{}", p.path, p.first, p.last) } else { format!("{} in {}", p.name, p.path) };
                said.push(format!("You are changing {}, and {} by {} is about it, {} ago: \"{}\"", one_line(&what, 200), m.id, m.sender, ago(m.at), one_line(&m.text, 160)));
            }
        }
        if said.is_empty() { Ok(()) } else { talk::tell(tx, &[me], &said.join("\n"), None) }
    })
}

#[cfg(test)]
mod tests {
    use super::super::story::lines_of;
    use super::*;
    use knujia_core::diff::hunks;
    use knujia_core::time::worked;

    /// `path:first-last name`, as far as each is known.
    fn read(text: &str) -> Vec<String> {
        let all = hints(text);
        all.iter().map(|h| format!("{}{}{}", h.path, h.lines.as_ref().map_or(String::new(), |l| format!(":{}-{}", l.start(), l.end())), if h.name.is_empty() { String::new() } else { format!(" {}", h.name) })).collect()
    }

    #[test]
    fn whatever_agents_write_anyway_is_a_place() {
        for (text, places) in [
            ("See setup.rs:130-134 and page.rs:12.", &["setup.rs:130-134", "page.rs:12-12"][..]),
            ("(`src/a.rs:3:7`), src/a.rs#L4-L9, b.rs:5–8", &["src/a.rs:3-3", "src/a.rs:4-9", "b.rs:5-8"]),
            ("land() in landing.rs", &["landing.rs land", "landing.rs"]),
            ("`open`, Stop::default and wait_s in work.rs", &["work.rs wait_s", "work.rs Stop::default", "work.rs open", "work.rs"]),
            ("work.rs sweep(), sandbox.rs (profile())", &["work.rs", "work.rs sweep", "sandbox.rs", "sandbox.rs profile"]),
            ("lines 4-6 of a.rs, b.rs line 7", &["a.rs:4-6", "a.rs", "b.rs", "b.rs:7-7"]),
            ("talk.rs:send and talk.rs::news()", &["talk.rs send", "talk.rs news"]),
            ("long.rs lines 10 to 20, and 3 more", &["long.rs", "long.rs:10-20"]),
            ("lines 10, 14 and 20-22 of long.rs", &["long.rs:10-10", "long.rs:14-14", "long.rs:20-22", "long.rs"]),
            ("long.rs line 10 and 3 files", &["long.rs", "long.rs:10-10"]),
            ("work.rs and stop()", &["work.rs", "work.rs stop", " stop"]),
            ("done with work.rs, `next` is what comes now", &["work.rs"]),
        ] {
            let (mut found, mut wanted) = (read(text), places.to_vec());
            found.sort();
            wanted.sort();
            assert_eq!(found, wanted, "{text}");
        }
    }

    #[test]
    fn what_only_looks_like_a_place_stays_text() {
        for text in ["tests in crates", "At 12:30, 3-4 of us", "https://a.b/c.rs:12", "ben@example.com", "v1.2: done", "and/or", "It works. Fine.", "one ` and", ":::", "()", "()()", "in in in", "line 4", "", "a:b", "..:3"] {
            assert!(read(text).is_empty(), "{text}: {:?}", read(text));
        }
    }

    #[test]
    fn however_long_a_text_is_it_is_read_quickly() {
        let before = worked();
        for part in ["a() in b.rs ", "b.rs a() ", ")", "(", "`", "a.rs:1-", "::", "in ", "a.rs in ", "\u{0}ä"] {
            assert!(hints(&part.repeat(20_000)).len() <= 4 * MOST, "{part}");
        }
        assert!((worked() - before).as_secs() < 20, "{:?}", worked() - before);
    }

    /// Where a place is said to be, the same lines are there. And of a difference, `-` and ` ` are the
    /// reader's lines, `+` and ` ` those of the writer.
    #[test]
    fn whatever_became_of_a_file_a_place_is_where_it_is_said_to_be() {
        for seed in 1..3000u64 {
            let mut state = seed;
            let mut dice = |n: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) as usize % n
            };
            let theirs: Vec<Vec<u8>> = (0..1 + dice(12)).map(|_| format!("{}\n", dice(9)).into_bytes()).collect();
            let mut yours = theirs.clone();
            for _ in 0..dice(4) {
                let at = dice(yours.len() + 1);
                if dice(2) == 0 { yours.insert(at, format!("{}\n", dice(9)).into_bytes()) } else if at < yours.len() { _ = yours.remove(at) }
            }
            let (theirs, yours): (Vec<&[u8]>, Vec<&[u8]>) = (theirs.iter().map(Vec::as_slice).collect(), yours.iter().map(Vec::as_slice).collect());
            let first = 1 + dice(theirs.len());
            let at = first..=first + dice(theirs.len() - first + 1);
            let wanted = theirs[first - 1..*at.end()].concat();
            match compare(&hunks(&theirs, &yours), &theirs, &yours, &at, usize::MAX) {
                Now::At(now) => assert_eq!(yours[now.start() - 1..*now.end()].concat(), wanted, "seed {seed}"),
                Now::Differs(Difference { text, .. }) => {
                    let of = |mark: char| text.lines().filter_map(|l| l.strip_prefix([' ', mark])).map(|l| format!("{l}\n")).collect::<String>();
                    assert_eq!(of('+').as_bytes(), wanted, "seed {seed}");
                    assert!(String::from_utf8(yours.concat()).unwrap().contains(&of('-')), "seed {seed}");
                }
            }
        }
    }

    // --- Verbatim reference copies before optimization ---

    #[derive(Debug, PartialEq, Eq)]
    enum RefNow {
        At(Lines),
        Differs { text: String, count: usize, there: usize },
    }

    fn as_ref_now(now: Now) -> RefNow {
        match now {
            Now::At(r) => RefNow::At(r),
            Now::Differs(Difference { text, count, there }) => RefNow::Differs { text, count, there },
        }
    }

    fn ref_compare(all: &[Hunk], theirs: &[&[u8]], yours: &[&[u8]], at: &Lines, most: usize) -> RefNow {
        let wanted = *at.start() - 1..(*at.end()).min(theirs.len());
        let (mut next, mut there, mut text, mut count, mut diff_there, mut is_same) = (0, 0, String::new(), 0, 0, true);
        let mut start = None;
        let mut push = |mark: char, line: &[u8]| {
            count += 1;
            diff_there += usize::from(mark == '-');
            if text.len() <= most {
                text += &format!("{mark}{}\n", readable(line).trim_end());
            }
        };
        let end = Hunk { a: theirs.len()..theirs.len(), b: yours.len()..yours.len() };
        for h in all.iter().chain([&end]) {
            let from = next.max(wanted.start);
            for line in theirs.get(from..h.a.start.min(wanted.end)).unwrap_or_default() {
                start.get_or_insert(there + (from - next) + 1);
                push(' ', line);
            }
            let touches = if h.a.is_empty() { wanted.start < h.a.start && h.a.start < wanted.end } else { h.a.start < wanted.end && wanted.start < h.a.end };
            if touches {
                is_same = false;
                h.b.clone().for_each(|i| push('-', yours[i]));
                (h.a.start.max(wanted.start)..h.a.end.min(wanted.end)).for_each(|i| push('+', theirs[i]));
            }
            (next, there) = (h.a.end, h.b.end);
        }
        match start {
            Some(start) if is_same => RefNow::At(start..=start + wanted.len() - 1),
            _ => RefNow::Differs { text, count, there: diff_there },
        }
    }

    fn ref_counted(text: &str, mut points: Vec<(usize, Point)>) -> Vec<Point> {
        let is_word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
        let said: Vec<String> = points.iter().map(|(_, p)| p.said.clone()).filter(|said| !said.is_empty()).collect();
        let (mut from, mut before, mut times) = (0, ' ', HashMap::<&str, u32>::new());
        for (at, c) in text.char_indices() {
            if at >= from && !is_word(before) && !"@/.".contains(before) {
                let means = |said: &&String| text[at..].strip_prefix(said.as_str()).is_some_and(|rest| !rest.starts_with(is_word));
                if let Some(said) = said.iter().filter(means).max_by_key(|said| said.len()) {
                    let times = times.entry(said).or_default();
                    points.iter_mut().filter(|(there, p)| *there == at && p.said == *said).for_each(|(_, p)| p.which = *times);
                    *times += 1;
                    from = at + said.len();
                }
            }
            before = c;
        }
        points.into_iter().map(|(_, p)| p).collect()
    }

    fn ref_hold_no_key(view: &View, points: &[(usize, Point)]) -> Result<()> {
        let trunk = view.head()?.tree;
        let mut seen: HashMap<Hash, Vec<usize>> = HashMap::new();
        for (_, p) in points {
            let new = match seen.entry(p.file) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => {
                    let there = find(view, trunk, &p.path)?;
                    let before = there.map(|f| view.blob(f.hash)).transpose()?.unwrap_or_default();
                    new.insert(if there.is_some_and(|f| f.hash == p.file) { vec![] } else { keys::new(&p.path, &before, &view.blob(p.file)?).into_iter().map(|key| key.line).collect() })
                }
            };
            if let Some(line) = new.iter().find(|line| p.lines().is_none_or(|lines| lines.contains(line))) {
                return Err(holds_a_key(&p.path, *line));
            }
        }
        Ok(())
    }

    fn ref_of(view: &View, message: MessageId) -> Result<Vec<Point>> {
        let mut all: Vec<Point> = view.all("WHERE message = ?1 ORDER BY rowid", (message,))?;
        for p in &mut all {
            if is_gone(view, p.file)? {
                (p.first, p.last, p.name) = (0, 0, if p.kind == Meant::File { "text/plain".into() } else { String::new() });
            }
        }
        Ok(all)
    }

    struct RefOther {
        text: Arc<[u8]>,
        hunks: Vec<Hunk>,
    }

    impl RefOther {
        fn now(&self, theirs: &[&[u8]], at: &Lines, most: usize) -> RefNow {
            ref_compare(&self.hunks, theirs, &lines(&self.text), at, most)
        }
    }

    struct RefBeside {
        text: Arc<[u8]>,
        yours: Option<Rc<RefOther>>,
        base: Option<Rc<RefOther>>,
        trunk: Option<Rc<RefOther>>,
        is_edited: bool,
    }

    impl RefBeside {
        fn read(view: &View, m: &Message, p: &Point, reader: &str) -> Result<RefBeside> {
            let text = view.blob(p.file)?;
            let mut known: HashMap<Hash, Rc<RefOther>> = HashMap::new();
            let mut other = |tree: Hash| -> Result<Option<Rc<RefOther>>> {
                let Some(f) = find(view, tree, &p.path)? else { return Ok(None) };
                if let Some(other) = known.get(&f.hash) {
                    return Ok(Some(other.clone()));
                }
                let theirs = view.blob(f.hash)?;
                let hunks = if f.hash == p.file { vec![] } else { hunks(&lines(&text), &lines(&theirs)) };
                Ok(Some(known.entry(f.hash).or_insert(Rc::new(RefOther { text: theirs, hunks })).clone()))
            };
            let trunk = view.head()?.tree;
            let mine = work::current(view, reader)?;
            let (yours, base) = (other(mine.as_ref().map_or(trunk, |w| w.tree))?, mine.map(|w| other(w.base_tree)).transpose()?.flatten());
            let trunk = other(trunk)?;
            let is_edited = match work::current(view, &m.sender)? {
                Some(w) => find(view, w.tree, &p.path)? != find(view, w.base_tree, &p.path)?,
                None => false,
            };
            Ok(RefBeside { yours, base, trunk, is_edited, text })
        }

        fn told(&self, m: &Message, p: &Point, at: &Lines, most: usize, is_news: bool) -> String {
            let theirs = lines(&self.text);
            let mut head = format!("\n{}:{}-{}", one_line(&p.path, 200), at.start(), at.end());
            if !p.name.is_empty() {
                head += &format!(" {}", one_line(&p.name, 80));
            }
            let has = |other: &Option<Rc<RefOther>>| other.as_ref().is_some_and(|other| matches!(other.now(&theirs, at, 0), RefNow::At(_)));
            let wanted = theirs.get(at.start() - 1..(*at.end()).min(theirs.len())).unwrap_or_default();
            let mut difference = None;
            let is_mine = match self.yours.as_ref().map(|yours| yours.now(&theirs, at, most)) {
                Some(RefNow::At(now)) => {
                    if now != *at {
                        head += &format!(", in yours {}-{}", now.start(), now.end());
                    }
                    true
                }
                None => {
                    head += if has(&self.base) { ", which you have deleted" } else { ", which you don't have" };
                    false
                }
                Some(RefNow::Differs { there, .. }) if there > 3 * wanted.len() + 20 => {
                    head += ", and yours has something else there";
                    false
                }
                Some(RefNow::Differs { text, count, .. }) => {
                    head += ", - yours, + theirs";
                    difference = Some((text, count));
                    false
                }
            };
            if is_mine {
            } else if has(&self.base) {
                head += if self.yours.is_some() { ". You have changed this yourself" } else { "" };
            } else if has(&self.trunk) {
                head += ". It is on trunk: save brings it";
            } else if self.is_edited {
                head += &format!(". To take it over: undo {} --at {}", p.path, m.sender);
            }
            let mut out = head + ":\n";
            let (code, count): (Vec<Cow<str>>, usize) = match &difference {
                Some((text, count)) => (text.lines().map(Cow::from).collect(), *count),
                None => (wanted.iter().scan(0, |size, line| (*size <= most).then(|| { *size += line.len(); String::from_utf8_lossy(line) })).collect(), wanted.len()),
            };
            for (i, line) in code.iter().enumerate() {
                if i > 0 && out.len() + line.len() > most {
                    let from = if difference.is_some() { *at.start() } else { at.start() + i };
                    let rest = if is_news { m.id.to_string() } else { format!("{}:{from}-{} --at {}", p.path, at.end(), m.sender) };
                    return format!("{out}… {} more lines: show {rest}", count - i);
                }
                out += line[..line.floor_char_boundary(most.max(200))].trim_end();
                out.push('\n');
            }
            out.truncate(out.trim_end().len());
            out
        }
    }

    fn ref_with(view: &View, m: &Message, reader: &str, most: usize) -> Result<String> {
        let all = ref_of(view, m.id)?;
        let names = all.iter().filter(|p| p.kind == Meant::Place && !p.name.is_empty()).count();
        let mut wanted: Vec<(Point, Lines)> = vec![];
        for p in all.into_iter().filter(|p| p.kind == Meant::Place && (p.name.is_empty() || names <= MOST_NAMES)) {
            if let Some(at) = p.lines()
                && !wanted.iter().any(|(w, there)| (&w.path, there) == (&p.path, &at))
            {
                wanted.push((p, at));
            }
        }
        let more = wanted.len().saturating_sub(MOST_PLACES);
        wanted.truncate(MOST_PLACES);
        let (mut out, mut left, mut files) = (String::new(), most, HashMap::new());
        for (i, (p, at)) in wanted.iter().enumerate() {
            let file = match files.entry((&p.path, p.file)) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(RefBeside::read(view, m, p, reader)?),
            };
            let text = file.told(m, p, at, left / (wanted.len() - i), most == MOST_AT_ONCE);
            left = left.saturating_sub(text.len());
            out += &text;
        }
        if more > 0 {
            out += &format!("\n{more} more places");
        }
        Ok(out)
    }

    fn ref_ready(view: &View, messages: &[Message], reader: &str, most: usize) -> Result<HashMap<MessageId, String>> {
        let (mut ready, mut size) = (HashMap::new(), 0);
        for m in messages {
            if size > most {
                break;
            }
            let text = ref_with(view, m, reader, MOST_AT_ONCE)?;
            size += text.len();
            ready.insert(m.id, text);
        }
        Ok(ready)
    }

    fn ref_pointed(project: &Project, message: MessageId, n: usize) -> Result<Pointed> {
        project.read(|view| {
            let point = ref_of(view, message)?.into_iter().nth(n).ok_or_else(|| err!("not_found", "{message} doesn't point at that.").status(404))?;
            let data = view.blob(point.file)?;
            if point.kind == Meant::File {
                let kind = kind_of(&point.said, &data).unwrap_or("text/plain");
                let lines = if kind == "text/plain" { pieces(&point.said, &String::from_utf8_lossy(&data[..data.len().min(MOST_ON_A_PAGE)]), 0) } else { vec![] };
                return Ok(Pointed { point, kind, data, lines, now: "" });
            }
            let there = lines(&data);
            let at = point.lines().unwrap_or(1..=there.len());
            let now = match find(view, view.head()?.tree, &point.path)? {
                Some(f) if f.hash == point.file => "",
                None => "This file is not in the project now.",
                Some(f) => {
                    let theirs = view.blob(f.hash)?;
                    let theirs = lines(&theirs);
                    match ref_compare(&hunks(&there, &theirs), &there, &theirs, &at, 0) {
                        RefNow::At(_) => "",
                        RefNow::Differs { .. } => "It is different in the project now.",
                    }
                }
            };
            let mut code = lines_of(&data, &at);
            code.truncate(code.floor_char_boundary(MOST_ON_A_PAGE));
            let mut lines = pieces(&point.path, &String::from_utf8_lossy(&data), at.start() - 1);
            lines.truncate(code.lines().count());
            let depth = depth(&code);
            lines.iter_mut().for_each(|line| move_out(line.iter_mut().map(|(_, text)| text), depth));
            let code: String = code.split_inclusive('\n').map(|line| &line[indent(line).len().min(depth)..]).collect();
            Ok(Pointed { point, kind: "text/plain", data: code.into_bytes().into(), lines, now })
        })
    }

    fn ref_remind_candidates(view: &View, me: &str) -> Result<Option<(Workspace, Vec<Point>)>> {
        let Some(w) = work::current(view, me)? else { return Ok(None) };
        let mut found = vec![];
        for f in near::footprint(view, &w)?.files.iter().filter(|f| f.readable).take(50) {
            let Some(before) = f.before else { continue };
            let points: Vec<Point> = view.all(
                "WHERE path = ?1 AND kind = 'place' AND first > 0
                   AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.id = message AND (m.sender = ?2 OR m.state = 'replaced'))
                   AND NOT EXISTS (SELECT 1 FROM receipts r WHERE r.message = points.message AND r.agent = ?2)
                   AND NOT EXISTS (SELECT 1 FROM told WHERE workspace = ?3 AND other = ?3 AND what = 'said M' || points.message)
                 ORDER BY message DESC LIMIT 20",
                (f.was.as_ref().unwrap_or(&f.path), me, w.id),
            )?;
            if points.is_empty() {
                continue;
            }
            let (old, new) = (view.blob(before.hash)?, view.content(f.after.map(|f| f.hash))?);
            let (old, new) = (lines(&old), lines(&new));
            let changed = hunks(&old, &new);
            let mut known: HashMap<Hash, RefOther> = HashMap::new();
            for p in points {
                let Some(at) = p.lines() else { continue };
                let meant = match known.entry(p.file) {
                    Entry::Occupied(known) => known.into_mut(),
                    Entry::Vacant(new) => {
                        let text = view.blob(p.file)?;
                        new.insert(RefOther { hunks: hunks(&lines(&text), &old), text })
                    }
                };
                if let RefNow::At(there) = ref_compare(&meant.hunks, &lines(&meant.text), &old, &at, 0)
                    && matches!(ref_compare(&changed, &old, &new, &there, 0), RefNow::Differs { .. })
                {
                    found.push(p);
                }
            }
        }
        found.sort_by_key(|p| Reverse(p.message));
        found.dedup_by_key(|p| p.message);
        found.truncate(MOST_REMINDED);
        Ok((!found.is_empty()).then_some((w, found)))
    }

    // --- Test fixtures ---

    fn put_tree(tx: &Tx, base: Hash, files: &[(&str, Option<&[u8]>)]) -> Result<(Hash, HashMap<String, Hash>)> {
        let mut draft = knujia_core::objects::Draft::new(&**tx);
        let mut edits = knujia_core::objects::Edits::new();
        let mut hashes = HashMap::new();
        for &(path, content) in files {
            match content {
                Some(bytes) => {
                    let h = draft.put_blob(bytes);
                    edits.insert(path.into(), Some(knujia_core::objects::FileRef { kind: FileKind::File, hash: h }));
                    hashes.insert(path.into(), h);
                }
                None => {
                    edits.insert(path.into(), None);
                }
            }
        }
        let tree = draft.apply(base, &edits)?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        Ok((tree, hashes))
    }

    fn land_files(project: &Project, agent: &str, files: &[(&str, Option<&[u8]>)]) -> (ChangeId, Hash, HashMap<String, Hash>) {
        project
            .write(|tx| {
                let base = tx.head()?.tree;
                let (tree, hashes) = put_tree(tx, base, files)?;
                let c = tx.add_change(Change { agent: agent.into(), summary: "land".into(), ..Change::new(ChangeKind::Land, tree) })?;
                Ok((c.id, tree, hashes))
            })
            .unwrap()
    }

    fn add_agent(tx: &Tx, name: &str) -> Result<()> {
        tx.run("INSERT OR IGNORE INTO agents (name, owner, person, model, session, at, seen, heard) VALUES (?1, 'eva', 0, '', 's', 1, 1, 1)", (name,))?;
        Ok(())
    }

    fn open_work(project: &Project, agent: &str, base_change: ChangeId, base_tree: Hash, edits: &[(&str, Option<&[u8]>)]) -> (WorkspaceId, Hash, HashMap<String, Hash>) {
        project
            .write(|tx| {
                add_agent(tx, agent)?;
                let (tree, hashes) = if edits.is_empty() { (base_tree, HashMap::new()) } else { put_tree(tx, base_tree, edits)? };
                let mut w = Workspace { base: base_change, base_tree, tree, ..work::blank(tx, agent)? };
                work::open(tx, &mut w)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, agent))?;
                Ok((w.id, tree, hashes))
            })
            .unwrap()
    }

    fn add_message(project: &Project, sender: &str, target: &str, text: &str, pts: &[Point]) -> Message {
        project
            .write(|tx| {
                add_agent(tx, sender)?;
                let id = MessageId(tx.insert("INSERT INTO messages (sender, target, text, state, at) VALUES (?1, ?2, ?3, 'said', 1000)", (sender, target, text))?);
                keep(tx, id, pts)?;
                tx.message(id)
            })
            .unwrap()
    }

    fn make_point(said: &str, path: &str, file: Hash, first: u32, last: u32, name: &str, kind: Meant) -> Point {
        Point { message: MessageId(0), said: said.into(), which: u32::MAX, path: path.into(), file, first, last, name: name.into(), kind }
    }

    fn make_numbered_file(n: usize, tag: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(n * 48);
        for i in 1..=n {
            out.extend_from_slice(format!("fn item_{tag}_{i:05}() {{ let v = {i}; /* {tag} */ }}\n").as_bytes());
        }
        out
    }

    // --- Comprehensive differential equivalence tests ---

    #[test]
    fn fast_line_helpers_match_core_lines_and_lines_of() {
        let samples: &[&[u8]] = &[
            b"",
            b"a",
            b"\n",
            b"\n\n",
            b"a\nb",
            b"a\nb\n",
            b"\n\x0b\n\x0b\n",
            b"0123456\n7890123\n4567890\n",
            b"01234567\n89012345\n67890123",
            b"bad \xff\xfe\nnext \x80\nlast",
        ];
        for sample in samples {
            let core = lines(sample);
            assert_eq!(count_lines(sample), core.len());
            let split = SplitText::new(Arc::from(*sample));
            assert_eq!(split.len(), core.len());
            assert_eq!(split.as_slices(), core);
            for first in 1..=core.len() + 2 {
                for last in [0, first, first + 1, core.len() + 3] {
                    let at = std::ops::RangeInclusive::new(first, last);
                    assert_eq!(String::from_utf8_lossy(nth_line_bytes(sample, &at)), lines_of(sample, &at), "at={at:?} sample={sample:?}");
                }
            }
        }
        let big = make_numbered_file(5_000, "helpers");
        let core = lines(&big);
        assert_eq!(count_lines(&big), core.len());
        let split = SplitText::new(Arc::from(big.as_slice()));
        assert_eq!(split.as_slices(), core);
        for at in [1..=1, 1..=10, 2500..=2510, 4995..=5010, 5001..=5005] {
            assert_eq!(String::from_utf8_lossy(nth_line_bytes(&big, &at)), lines_of(&big, &at), "big at={at:?}");
        }
    }

    #[test]
    fn compare_matches_reference_across_10000_seeds_and_boundaries() {
        // Explicit boundary cases: empty files, empty wanted, hunks at boundaries, empty-a insertions, non-UTF8, >200 KB.
        let non_utf8_a: Vec<&[u8]> = vec![b"line1 \xff\xfe  \r\n", b"line2 \x80\n", b"line3\n", b"line4 \xf0\x28\x8c\x28"];
        let non_utf8_b: Vec<&[u8]> = vec![b"line1 \xff\xfe  \r\n", b"ins \xff\n", b"line2 \x81\n", b"line3\n", b"line4 \xf0\x28\x8c\x28"];
        let h_non_utf8 = hunks(&non_utf8_a, &non_utf8_b);
        for most in [0, 1, 10, 40, usize::MAX] {
            for first in 1..=6 {
                for last in [0, first, first + 1, first + 4] {
                    let at = first..=last;
                    assert_eq!(as_ref_now(compare(&h_non_utf8, &non_utf8_a, &non_utf8_b, &at, most)), ref_compare(&h_non_utf8, &non_utf8_a, &non_utf8_b, &at, most), "non-utf8 {at:?} most={most}");
                }
            }
        }

        // Empty files & combinations.
        let empty: Vec<&[u8]> = vec![];
        let small: Vec<&[u8]> = vec![b"a\n", b"b\n", b"c\n"];
        for (a, b) in [(&empty, &empty), (&empty, &small), (&small, &empty), (&small, &small)] {
            let h = hunks(a, b);
            for at in [std::ops::RangeInclusive::new(1, 0), 1..=1, 1..=3, 2..=5, 4..=6] {
                for most in [0, 5, usize::MAX] {
                    assert_eq!(as_ref_now(compare(&h, a, b, &at, most)), ref_compare(&h, a, b, &at, most), "empty combo {at:?} most={most}");
                }
            }
        }

        // Synthetic hunks testing exact boundary positions:
        // - non-empty hunk ending right at wanted.start
        // - empty-a insertion right at wanted.start (must NOT touch)
        // - empty-a insertion strictly inside wanted (MUST touch)
        // - empty-a insertion right at wanted.end (must NOT touch)
        // - non-empty hunk starting right at wanted.end
        let a_lines: Vec<Vec<u8>> = (0..12).map(|i| format!("a{i}\n").into_bytes()).collect();
        let b_lines: Vec<Vec<u8>> = (0..16).map(|i| format!("b{i}\n").into_bytes()).collect();
        let a_ref: Vec<&[u8]> = a_lines.iter().map(Vec::as_slice).collect();
        let b_ref: Vec<&[u8]> = b_lines.iter().map(Vec::as_slice).collect();
        let synth_cases: Vec<Vec<Hunk>> = vec![
            vec![],
            vec![Hunk { a: 0..3, b: 0..5 }],
            vec![Hunk { a: 3..3, b: 3..6 }],
            vec![Hunk { a: 5..5, b: 5..8 }],
            vec![Hunk { a: 7..7, b: 7..9 }],
            vec![Hunk { a: 7..10, b: 7..8 }],
            vec![Hunk { a: 1..3, b: 1..4 }, Hunk { a: 3..3, b: 4..6 }, Hunk { a: 7..7, b: 10..12 }, Hunk { a: 8..11, b: 13..15 }],
            vec![Hunk { a: 0..2, b: 0..0 }, Hunk { a: 4..4, b: 2..5 }, Hunk { a: 6..8, b: 7..11 }, Hunk { a: 10..12, b: 13..16 }],
        ];
        for (ci, hs) in synth_cases.iter().enumerate() {
            for first in 1..=14 {
                for last in [0, first, first + 1, first + 3, first + 6, 15] {
                    if last != 0 && last < first {
                        continue;
                    }
                    let at = first..=last;
                    for most in [0, 8, usize::MAX] {
                        assert_eq!(as_ref_now(compare(hs, &a_ref, &b_ref, &at, most)), ref_compare(hs, &a_ref, &b_ref, &at, most), "synth case {ci} at={at:?} most={most}");
                    }
                }
            }
        }

        // >200 KB file with scattered edits.
        let big_a = make_numbered_file(5_000, "a");
        assert!(big_a.len() > 200_000);
        let mut big_b_lines: Vec<&[u8]> = lines(&big_a);
        big_b_lines.insert(10, b"inserted_top\n");
        big_b_lines[1500] = b"edited_1500\n";
        big_b_lines.remove(3000);
        big_b_lines.insert(4500, b"inserted_bottom_1\n");
        big_b_lines.insert(4501, b"inserted_bottom_2\n");
        let big_a_lines = lines(&big_a);
        let big_h = hunks(&big_a_lines, &big_b_lines);
        for at in [1..=10, 10..=12, 11..=20, 1495..=1505, 1500..=1500, 2995..=3005, 4495..=4505, 4990..=5010, 5001..=5005] {
            for most in [0, 120, usize::MAX] {
                assert_eq!(as_ref_now(compare(&big_h, &big_a_lines, &big_b_lines, &at, most)), ref_compare(&big_h, &big_a_lines, &big_b_lines, &at, most), "big file at={at:?} most={most}");
            }
        }

        // 10,000 seeded random diffs (small + medium, including empty files, out-of-bounds, and varying `most`).
        for seed in 1..=10_000u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut dice = |n: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) as usize % n
            };
            let len = dice(20);
            let theirs: Vec<Vec<u8>> = (0..len).map(|_| format!("{}\n", dice(6)).into_bytes()).collect();
            let mut yours = theirs.clone();
            for _ in 0..dice(6) {
                let pos = dice(yours.len() + 1);
                match dice(3) {
                    0 => yours.insert(pos, format!("{}\n", dice(6)).into_bytes()),
                    1 if pos < yours.len() => {
                        yours.remove(pos);
                    }
                    2 if pos < yours.len() => yours[pos] = format!("{}\n", dice(6)).into_bytes(),
                    _ => {}
                }
            }
            let t: Vec<&[u8]> = theirs.iter().map(Vec::as_slice).collect();
            let y: Vec<&[u8]> = yours.iter().map(Vec::as_slice).collect();
            let hs = hunks(&t, &y);
            let first = 1 + dice(len + 3);
            let last = if dice(10) == 0 && first == 1 { 0 } else { first + dice(len + 3) };
            let at = first..=last;
            let most = match dice(4) {
                0 => 0,
                1 => dice(25),
                2 => 100,
                _ => usize::MAX,
            };
            assert_eq!(as_ref_now(compare(&hs, &t, &y, &at, most)), ref_compare(&hs, &t, &y, &at, most), "seed {seed} at={at:?} most={most} hs={hs:?}");
        }
    }

    #[test]
    fn counted_matches_reference_across_edge_cases_and_fuzz() {
        let h = Hash::of(b"x");
        // Empty cases.
        assert_eq!(counted("hello world", vec![]), ref_counted("hello world", vec![]));
        assert_eq!(counted("", vec![(0, make_point("a.rs", "a.rs", h, 1, 1, "", Meant::Place))]), ref_counted("", vec![(0, make_point("a.rs", "a.rs", h, 1, 1, "", Meant::Place))]));

        // Edge cases: prefix overlaps, duplicate (at, said), out-of-order, empty said, blocking chars, UTF-8.
        let text = "See a.rs:1-10, a.rs:1, a.rs, foo/a.rs, user@a.rs, x.a.rs, äa.rs, a.rsü, –a.rs–, a.rs:1-10 and a.rs!";
        let mut pts = vec![];
        for (i, pat) in ["a.rs:1-10", "a.rs:1", "a.rs", "", "–a.rs–"].iter().enumerate() {
            if pat.is_empty() {
                pts.push((0, make_point("", "a.rs", h, 1, 2, "", Meant::Place)));
                continue;
            }
            for (pos, _) in text.match_indices(pat) {
                pts.push((pos, make_point(pat, &format!("p{i}.rs"), h, 1, 1, "", Meant::Place)));
            }
        }
        // Add duplicate (at, said) and reverse order.
        if let Some(first) = pts.first().cloned() {
            pts.push(first);
        }
        pts.reverse();
        assert_eq!(counted(text, pts.clone()), ref_counted(text, pts));

        // 500 seeded random fuzz tests.
        let vocab = ["a.rs", "a.rs:1", "a.rs:1-20", "work.rs", "work.rs:5", "line 3", "lines 3 to 9", "next()", "Queue::next", "ä_fn()", "foo-bar"];
        let seps = [" ", ", ", " (", "\n", "/", "@", ".", "-", "_", "ä", "–", ": ", "`", ""];
        for seed in 1..=500u64 {
            let mut state = seed.wrapping_mul(0x517c_c1b7_2722_0a95);
            let mut dice = |n: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) as usize % n
            };
            let mut text = String::new();
            let mut pts = vec![];
            for _ in 0..1 + dice(30) {
                text.push_str(seps[dice(seps.len())]);
                let pos = text.len();
                let tok = vocab[dice(vocab.len())];
                text.push_str(tok);
                if dice(3) == 0 {
                    pts.push((pos, make_point(tok, "f.rs", h, 1, 2, "", Meant::Place)));
                    if dice(5) == 0 {
                        pts.push((pos, make_point(tok, "g.rs", h, 3, 4, "", Meant::Place)));
                    }
                }
            }
            if dice(4) == 0 {
                pts.push((0, make_point("", "f.rs", h, 1, 1, "", Meant::Place)));
            }
            // Shuffle points so order is arbitrary.
            for i in (1..pts.len()).rev() {
                let j = dice(i + 1);
                pts.swap(i, j);
            }
            assert_eq!(counted(&text, pts.clone()), ref_counted(&text, pts), "counted seed {seed}");
        }
    }

    #[test]
    fn beside_with_ready_and_of_match_reference() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("pts", &dir.path().join("pts.db")).unwrap();

        let base_a = make_numbered_file(60, "base");
        let non_utf8 = b"line 1\nline 2 \xff\xfe\nline 3\nline 4\n".to_vec();
        let big_file = make_numbered_file(4_500, "big");
        assert!(big_file.len() > 200_000);
        let (c1, t1, h1) = land_files(&project, "eva", &[("src/a.rs", Some(&base_a)), ("src/raw.bin", Some(&non_utf8)), ("src/big.rs", Some(&big_file)), ("src/gone.rs", Some(b"secret 1\nsecret 2\nsecret 3\n"))]);

        // Ann edits src/a.rs (small edit) and adds src/unlanded.rs in her workspace.
        let mut ann_a = base_a.clone();
        ann_a.splice(0..0, b"// ann header\n".iter().copied());
        let (_, _, h_ann) = open_work(&project, "ann", c1, t1, &[("src/a.rs", Some(&ann_a)), ("src/unlanded.rs", Some(b"fn u1() {}\nfn u2() {}\n"))]);

        // Land a new trunk version of src/a.rs (c2) so Ben (still on c1) is behind trunk.
        let trunk_a = make_numbered_file(60, "base").into_iter().chain(b"fn landed_later() {}\n".iter().copied()).collect::<Vec<u8>>();
        let (c2, t2, h2) = land_files(&project, "kim", &[("src/a.rs", Some(&trunk_a)), ("src/only_trunk.rs", Some(b"fn on_trunk() {}\n"))]);

        // Ben has a workspace based on c1 where he edited src/a.rs, deleted src/raw.bin, and heavily rewrote src/big.rs.
        let ben_a = String::from_utf8(base_a.clone()).unwrap().replace("item_base_00010", "item_ben_00010").into_bytes();
        let ben_big = make_numbered_file(4_500, "completely_different_ben");
        let _ = open_work(&project, "ben", c1, t1, &[("src/a.rs", Some(&ben_a)), ("src/raw.bin", None), ("src/big.rs", Some(&ben_big))]);

        // Cid has a workspace on c2 with shifted src/big.rs (identical lines shifted down by 3).
        let mut cid_big = b"// 1\n// 2\n// 3\n".to_vec();
        cid_big.extend_from_slice(&big_file);
        let _ = open_work(&project, "cid", c2, t2, &[("src/big.rs", Some(&cid_big))]);

        // Dan has no workspace (reads straight from trunk c2).
        project.write(|tx| add_agent(tx, "dan")).unwrap();

        // Messages exercising every branch:
        // m1: unchanged trunk, shifted, user-edited small diff, massive diff, deleted, non-UTF8, out-of-bounds, >MOST_PLACES.
        let m1_pts = vec![
            make_point("a.rs:10-12", "src/a.rs", h1["src/a.rs"], 10, 12, "", Meant::Place),
            make_point("a.rs:10-12", "src/a.rs", h1["src/a.rs"], 10, 12, "", Meant::Place), // duplicate (path, at)
            make_point("a.rs:58-70", "src/a.rs", h1["src/a.rs"], 58, 70, "", Meant::Place), // at.end() > theirs.len()
            make_point("a.rs:90-95", "src/a.rs", h1["src/a.rs"], 90, 95, "", Meant::Place), // empty wanted (at.start() > theirs.len())
            make_point("raw.bin:1-3", "src/raw.bin", h1["src/raw.bin"], 1, 3, "", Meant::Place),
            make_point("big.rs:100-115", "src/big.rs", h1["src/big.rs"], 100, 115, "", Meant::Place),
            make_point("unlanded.rs:1-2", "src/unlanded.rs", h_ann["src/unlanded.rs"], 1, 2, "u1", Meant::Place),
            make_point("only_trunk.rs:1", "src/only_trunk.rs", h2["src/only_trunk.rs"], 1, 1, "on_trunk", Meant::Place),
            make_point("a.rs:1-4", "src/a.rs", h_ann["src/a.rs"], 1, 4, "", Meant::Place),
            make_point("a.rs:20-25", "src/a.rs", h2["src/a.rs"], 20, 25, "", Meant::Place),
            make_point("a.rs:60-61", "src/a.rs", h2["src/a.rs"], 60, 61, "", Meant::Place),
            make_point("a.rs:30-32", "src/a.rs", h1["src/a.rs"], 30, 32, "", Meant::Place), // 11th -> > MOST_PLACES
        ];
        let m1 = add_message(&project, "ann", "ben", "many places", &m1_pts);

        // m2: > MOST_NAMES named places + forgotten file + Meant::File.
        let m2_pts = vec![
            make_point("f1", "src/a.rs", h1["src/a.rs"], 1, 2, "f1", Meant::Place),
            make_point("f2", "src/a.rs", h1["src/a.rs"], 3, 4, "f2", Meant::Place),
            make_point("f3", "src/a.rs", h1["src/a.rs"], 5, 6, "f3", Meant::Place),
            make_point("f4", "src/a.rs", h1["src/a.rs"], 7, 8, "f4", Meant::Place),
            make_point("gone.rs:1-2", "src/gone.rs", h1["src/gone.rs"], 1, 2, "", Meant::Place),
            make_point("gone.rs:2-3", "src/gone.rs", h1["src/gone.rs"], 2, 3, "", Meant::Place),
            make_point("gone.rs", "src/gone.rs", h1["src/gone.rs"], 0, 0, "text/plain", Meant::File),
        ];
        let m2 = add_message(&project, "kim", "ben", "names and gone", &m2_pts);

        // m3: empty points.
        let m3 = add_message(&project, "ann", "ben", "no places", &[]);

        // Mark src/gone.rs as forgotten.
        project
            .write(|tx| {
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'src/gone.rs', 'eva', 500)", (h1["src/gone.rs"],))?;
                Ok(())
            })
            .unwrap();
        project.forget_versions();

        let msgs = [m1.clone(), m2.clone(), m3.clone()];
        for pass in 0..2 {
            if pass == 0 {
                project.forget_versions();
            }
            project
                .read(|view| {
                    for m in &msgs {
                        assert_eq!(of(view, m.id)?, ref_of(view, m.id)?, "of pass={pass} m={}", m.id);
                    }
                    for reader in ["ben", "cid", "dan", "ann"] {
                        for m in &msgs {
                            for most in [200, MOST_AT_ONCE, 8_000] {
                                let actual = with(view, m, reader, most)?;
                                let expected = ref_with(view, m, reader, most)?;
                                assert_eq!(actual, expected, "with pass={pass} reader={reader} m={} most={most}", m.id);
                            }
                        }
                        for most in [100, 1_500, 20_000] {
                            let actual = ready(view, &msgs, reader, most)?;
                            let expected = ref_ready(view, &msgs, reader, most)?;
                            assert_eq!(actual, expected, "ready pass={pass} reader={reader} most={most}");
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn hold_no_key_matches_reference() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("keys", &dir.path().join("keys.db")).unwrap();
        let secret = ["xoxp", "-", "48Tz1Qw6Yn3Hd5Jf9Gs2Vx7Lk0Mb4Rc8Pa1Ze6Uo"].concat();
        let trunk_with_key = format!("header\ntoken {secret}\nfooter\n");
        let trunk_clean = "line 1\nline 2\nline 3\n";
        let (_, t1, h1) = land_files(&project, "eva", &[("old.log", Some(trunk_with_key.as_bytes())), ("clean.rs", Some(trunk_clean.as_bytes()))]);

        // Add edited blob with a new key on line 2 (not on trunk).
        let edited_with_key = format!("line 1\nlet k = \"{secret}\";\nline 3\n");
        let h_edited = project
            .write(|tx| {
                let (_, hashes) = put_tree(tx, t1, &[("clean.rs", Some(edited_with_key.as_bytes()))])?;
                Ok(hashes["clean.rs"])
            })
            .unwrap();

        let cases: Vec<Vec<(usize, Point)>> = vec![
            vec![],
            vec![(0, make_point("old.log:2", "old.log", h1["old.log"], 2, 2, "", Meant::Place))],
            vec![
                (0, make_point("old.log:1", "old.log", h1["old.log"], 1, 1, "", Meant::Place)),
                (10, make_point("old.log:2", "old.log", h1["old.log"], 2, 2, "", Meant::Place)),
                (20, make_point("clean.rs:1", "clean.rs", h1["clean.rs"], 1, 3, "", Meant::Place)),
            ],
            vec![(0, make_point("clean.rs:1", "clean.rs", h_edited, 1, 1, "", Meant::Place))],
            vec![(0, make_point("clean.rs:2", "clean.rs", h_edited, 2, 2, "", Meant::Place))],
            vec![
                (0, make_point("clean.rs:1", "clean.rs", h_edited, 1, 1, "", Meant::Place)),
                (10, make_point("clean.rs:2", "clean.rs", h_edited, 2, 2, "", Meant::Place)),
            ],
            vec![(0, make_point("clean.rs", "clean.rs", h_edited, 0, 0, "", Meant::Place))],
        ];
        project
            .read(|view| {
                for (i, pts) in cases.iter().enumerate() {
                    let a = hold_no_key(view, pts).map_err(|e| (e.code.clone(), e.message.clone()));
                    let b = ref_hold_no_key(view, pts).map_err(|e| (e.code.clone(), e.message.clone()));
                    assert_eq!(a, b, "hold_no_key case {i}");
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn pointed_matches_reference() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("ptd", &dir.path().join("ptd.db")).unwrap();
        let big = make_numbered_file(5_000, "v1");
        assert!(big.len() > MOST_ON_A_PAGE);
        let raw = b"fn a() {\n    // \xff\xfe\n    let x = 1;\n}\n".to_vec();
        let png = b"\x89PNG\r\n\x1a\nfake_png_bytes".to_vec();
        let (_, _, h1) = land_files(&project, "eva", &[("src/big.rs", Some(&big)), ("src/raw.rs", Some(&raw)), ("src/empty.rs", Some(b"")), ("src/del.rs", Some(b"fn del() {}\n")), ("src/gone.rs", Some(b"secret\nline 2\n")), ("shot.png", Some(&png))]);

        let pts = vec![
            make_point("shot.png", "shot.png", h1["shot.png"], 0, 0, "image/png", Meant::File),
            make_point("big.rs", "big.rs", h1["src/big.rs"], 0, 0, "text/plain", Meant::File),
            make_point("big.rs:100-110", "src/big.rs", h1["src/big.rs"], 100, 110, "", Meant::Place),
            make_point("big.rs:1-5000", "src/big.rs", h1["src/big.rs"], 1, 5000, "", Meant::Place),
            make_point("big.rs", "src/big.rs", h1["src/big.rs"], 0, 0, "", Meant::Place),
            make_point("raw.rs:2-3", "src/raw.rs", h1["src/raw.rs"], 2, 3, "", Meant::Place),
            make_point("empty.rs", "src/empty.rs", h1["src/empty.rs"], 0, 0, "", Meant::Place),
            make_point("del.rs:1", "src/del.rs", h1["src/del.rs"], 1, 1, "", Meant::Place),
            make_point("gone.rs:2", "src/gone.rs", h1["src/gone.rs"], 2, 2, "", Meant::Place),
            make_point("big.rs:2500-2505", "src/big.rs", h1["src/big.rs"], 2500, 2505, "", Meant::Place),
        ];
        let msg = add_message(&project, "ann", "ben", "all pointed", &pts);

        // Now modify src/big.rs on trunk (line 2502 changed, lines 100-110 untouched) and delete src/del.rs, forget src/gone.rs.
        let big_v2 = String::from_utf8(big).unwrap().replace("item_v1_02502", "item_v2_02502").into_bytes();
        land_files(&project, "kim", &[("src/big.rs", Some(&big_v2)), ("src/del.rs", None)]);
        project
            .write(|tx| {
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'src/gone.rs', 'eva', 500)", (h1["src/gone.rs"],))?;
                Ok(())
            })
            .unwrap();

        for pass in 0..2 {
            if pass == 0 {
                project.forget_versions();
            }
            for n in 0..=pts.len() {
                let actual = project.pointed(msg.id, n);
                let expected = ref_pointed(&project, msg.id, n);
                match (actual, expected) {
                    (Ok(a), Ok(b)) => {
                        assert_eq!(a.point, b.point, "pass={pass} n={n} point");
                        assert_eq!(a.kind, b.kind, "pass={pass} n={n} kind");
                        assert_eq!(a.data, b.data, "pass={pass} n={n} data");
                        assert_eq!(a.lines, b.lines, "pass={pass} n={n} lines");
                        assert_eq!(a.now, b.now, "pass={pass} n={n} now");
                    }
                    (Err(a), Err(b)) => assert_eq!((&a.code, &a.message), (&b.code, &b.message), "pass={pass} n={n} err"),
                    (a, b) => panic!("mismatch pass={pass} n={n}: {:?} vs {:?}", a.is_ok(), b.is_ok()),
                }
            }
        }
    }

    #[test]
    fn remind_matches_reference_across_scenarios() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("rem", &dir.path().join("rem.db")).unwrap();

        // Trunk v1: unchanged file, shifted file, moved file, deleted file, forgotten file, empty file.
        let f_same = make_numbered_file(80, "same");
        let f_shift_v1 = make_numbered_file(80, "shift");
        let f_move = make_numbered_file(40, "move");
        let f_del = make_numbered_file(20, "del");
        let f_gone = make_numbered_file(20, "gone");
        let (_, _, h1) = land_files(&project, "eva", &[
            ("src/same.rs", Some(&f_same)),
            ("src/shift.rs", Some(&f_shift_v1)),
            ("src/old_name.rs", Some(&f_move)),
            ("src/del.rs", Some(&f_del)),
            ("src/gone.rs", Some(&f_gone)),
            ("src/empty.rs", Some(b"")),
        ]);

        // Trunk v2: shift.rs gets 5 lines inserted at top (lines 20-25 move to 25-30) and line 60 edited (breaks point at 60).
        let mut f_shift_v2 = b"// 1\n// 2\n// 3\n// 4\n// 5\n".to_vec();
        f_shift_v2.extend_from_slice(String::from_utf8(f_shift_v1).unwrap().replace("item_shift_00060", "item_shift_v2_60").as_bytes());
        let (c2, t2, h2) = land_files(&project, "kim", &[("src/shift.rs", Some(&f_shift_v2))]);

        // Messages from ann about each case (eve hasn't read any).
        // 1) same.rs: p.file == before.hash, lines 10-12 (edited by eve) and lines 70-72 (untouched by eve) and out-of-bounds 90-95.
        let _m1 = add_message(&project, "ann", "all", "same edited", &[make_point("same.rs:10-12", "src/same.rs", h1["src/same.rs"], 10, 12, "", Meant::Place)]);
        let _m2 = add_message(&project, "ann", "all", "same untouched", &[make_point("same.rs:70-72", "src/same.rs", h1["src/same.rs"], 70, 72, "", Meant::Place)]);
        let _m3 = add_message(&project, "ann", "all", "same oob", &[make_point("same.rs:90-95", "src/same.rs", h1["src/same.rs"], 90, 95, "", Meant::Place)]);
        // 2) shift.rs: p.file != before.hash, lines 20-25 (still intact at 25-30, edited by eve -> SHOULD remind), lines 60-61 (already changed in v2 -> must NOT remind).
        let _m4 = add_message(&project, "ann", "all", "shift intact", &[make_point("shift.rs:20-25", "src/shift.rs", h1["src/shift.rs"], 20, 25, "", Meant::Place)]);
        let _m5 = add_message(&project, "ann", "all", "shift stale", &[make_point("shift.rs:60-61", "src/shift.rs", h1["src/shift.rs"], 60, 61, "", Meant::Place)]);
        // 3) moved file: old_name.rs -> new_name.rs with line 5 edited.
        let _m6 = add_message(&project, "ann", "all", "moved file", &[make_point("old_name.rs:5-6", "src/old_name.rs", h1["src/old_name.rs"], 5, 6, "", Meant::Place)]);
        // 4) deleted file in eve's workspace.
        let _m7 = add_message(&project, "ann", "all", "deleted file", &[make_point("del.rs:3-5", "src/del.rs", h1["src/del.rs"], 3, 5, "", Meant::Place)]);
        // 5) forgotten p.file: blob replaced with 1-line notice; point at lines 10-12 is now out of bounds -> must NOT remind.
        let _m8 = add_message(&project, "ann", "all", "forgotten file", &[make_point("gone.rs:10-12", "src/gone.rs", h1["src/gone.rs"], 10, 12, "", Meant::Place)]);
        // 6) empty file.
        let _m9 = add_message(&project, "ann", "all", "empty file", &[make_point("empty.rs:1-2", "src/empty.rs", h1["src/empty.rs"], 1, 2, "", Meant::Place)]);
        // Ensure h2 is used too: point at shift.rs using before.hash (h2) with at.end() > old.len().
        let _m10 = add_message(&project, "ann", "all", "shift clamped", &[make_point("shift.rs:80-120", "src/shift.rs", h2["src/shift.rs"], 80, 120, "", Meant::Place)]);

        // Simulate forgotten blob replacement (1-line notice) on src/gone.rs.
        project
            .write(|tx| {
                let notice = b"eva has taken out for good what was here.\n";
                tx.run(
                    "UPDATE objects SET size = ?2, data = ?3 WHERE hash = ?1 AND is_tree = 0",
                    (h1["src/gone.rs"], notice.len() as i64, [crate::forget::GONE, notice.as_slice()].concat()),
                )?;
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'src/gone.rs', 'eva', 500)", (h1["src/gone.rs"],))?;
                Ok(())
            })
            .unwrap();

        // Eve's workspace based on c2 edits same.rs (line 11), shift.rs (line 27 and line 84), moves old_name.rs -> new_name.rs (line 5), deletes del.rs, edits gone.rs and empty.rs.
        let eve_same = String::from_utf8(f_same).unwrap().replace("item_same_00011", "item_eve_00011").into_bytes();
        let eve_shift = String::from_utf8(f_shift_v2).unwrap().replace("item_shift_00022", "item_eve_00022").replace("item_shift_00079", "item_eve_00079").into_bytes();
        let eve_move = String::from_utf8(f_move).unwrap().replace("item_move_00005", "item_eve_00005").into_bytes();
        let _ = open_work(&project, "eve", c2, t2, &[
            ("src/same.rs", Some(&eve_same)),
            ("src/shift.rs", Some(&eve_shift)),
            ("src/old_name.rs", None),
            ("src/new_name.rs", Some(&eve_move)),
            ("src/del.rs", None),
            ("src/gone.rs", Some(b"rewritten\n")),
            ("src/empty.rs", Some(b"now non empty\n")),
        ]);

        // Compare reference expected messages against actual `remind(&ctx)` on cold & warm cache.
        let who = Caller::named("eve");
        let ctx = Ctx { project: &project, who: &who, id: "", late: false };
        for pass in 0..2 {
            if pass == 0 {
                project.forget_versions();
            }
            // Clear previous reminder messages and `told` entries before each pass.
            project
                .write(|tx| {
                    tx.run("DELETE FROM told", ())?;
                    tx.run("DELETE FROM receipts WHERE message IN (SELECT id FROM messages WHERE sender = '')", ())?;
                    tx.run("DELETE FROM messages WHERE sender = ''", ())?;
                    Ok(())
                })
                .unwrap();
            let expected = project.read(|view| ref_remind_candidates(view, "eve")).unwrap();
            remind(&ctx).unwrap();
            let actual_told: Vec<String> = project.read(|view| view.column("SELECT what FROM told ORDER BY what", ())).unwrap();
            let mut expected_told: Vec<String> = expected.as_ref().map_or_else(Vec::new, |(_, pts)| pts.iter().map(|p| format!("said {}", p.message)).collect());
            expected_told.sort();
            assert_eq!(actual_told, expected_told, "remind pass={pass}");
            assert!(!actual_told.is_empty(), "expected at least one reminder");
            // Verify forgotten/stale/untouched messages were NOT reminded.
            let actual_msgs: Vec<String> = project.read(|view| view.column("SELECT text FROM messages WHERE sender = ''", ())).unwrap();
            let joined = actual_msgs.join("\n");
            assert!(!joined.contains("forgotten file") && !joined.contains("shift stale") && !joined.contains("same untouched") && !joined.contains("same oob") && !joined.contains("empty file"), "{joined}");
        }
    }

    // --- Release hot-path benchmark ---

    #[test]
    #[ignore]
    fn bench_points_hot_paths() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn median(mut d: Vec<Duration>) -> Duration {
            d.sort();
            d[d.len() / 2]
        }

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();

        // 1 & 2. Large 5,000-line files for `with` / `ready` and `pointed`.
        let file_a = make_numbered_file(5_000, "file_a");
        let file_b = make_numbered_file(5_000, "file_b");
        let (c1, t1, h1) = land_files(&project, "eva", &[("src/file_a.rs", Some(&file_a)), ("src/file_b.rs", Some(&file_b))]);

        // Message with 10 places across 2 large 5,000-line files (unchanged trunk).
        let unchanged_pts: Vec<Point> = (0..10)
            .map(|i| {
                let path = if i < 5 { "src/file_a.rs" } else { "src/file_b.rs" };
                let start = (i % 5) * 900 + 50;
                make_point(&format!("{path}:{start}-{}", start + 10), path, h1[path], start as u32, (start + 10) as u32, "", Meant::Place)
            })
            .collect();
        let m_unchanged = add_message(&project, "ann", "ben", "check these 10 places", &unchanged_pts);
        let _ = open_work(&project, "ben", c1, t1, &[]);

        // Benchmark 1a/1b: with_unchanged_trunk_10_places (cold & warm).
        {
            let mut cold = Vec::with_capacity(5);
            for _ in 0..5 {
                project.forget_versions();
                project
                    .read(|view| {
                        let t0 = Instant::now();
                        let out = with(view, &m_unchanged, "ben", MOST_AT_ONCE)?;
                        cold.push(t0.elapsed());
                        assert!(!out.is_empty());
                        black_box(out);
                        Ok(())
                    })
                    .unwrap();
            }
            let mut warm = Vec::with_capacity(5);
            project
                .read(|view| {
                    let _ = with(view, &m_unchanged, "ben", MOST_AT_ONCE)?;
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let out = with(view, &m_unchanged, "ben", MOST_AT_ONCE)?;
                        warm.push(t0.elapsed());
                        black_box(out);
                    }
                    Ok(())
                })
                .unwrap();
            println!("with_unchanged_trunk_10_places_cold: {:?}", median(cold));
            println!("with_unchanged_trunk_10_places_warm: {:?}", median(warm));
        }

        // Benchmark 2: with_edited_yours_warm_cache (10 places in 5,000-line file, p.file != yours, 20 agent deliveries).
        let mut edited_a = b"// header 1\n// header 2\n".to_vec();
        edited_a.extend_from_slice(String::from_utf8(file_a.clone()).unwrap().replace("item_file_a_00505", "item_edited_00505").replace("item_file_a_02505", "item_edited_02505").as_bytes());
        let (c2, t2, _) = land_files(&project, "kim", &[("src/file_a.rs", Some(&edited_a))]);
        let mut readers = Vec::with_capacity(20);
        for i in 0..20 {
            let name = format!("reader_{i:02}");
            let _ = open_work(&project, &name, c2, t2, &[]);
            readers.push(name);
        }
        let edited_pts: Vec<Point> = (0..10)
            .map(|i| {
                let start = i * 500 + 1;
                make_point(&format!("file_a.rs:{start}-{}", start + 10), "src/file_a.rs", h1["src/file_a.rs"], start as u32, (start + 10) as u32, "", Meant::Place)
            })
            .collect();
        let m_edited = add_message(&project, "ann", "all", "10 places in edited file", &edited_pts);
        {
            let mut times = Vec::with_capacity(5);
            // Warm once.
            project.read(|view| ready(view, std::slice::from_ref(&m_edited), &readers[0], 8_000).map(drop)).unwrap();
            for _ in 0..5 {
                project
                    .read(|view| {
                        let t0 = Instant::now();
                        for r in &readers {
                            let res = ready(view, std::slice::from_ref(&m_edited), r, 8_000)?;
                            black_box(res);
                        }
                        times.push(t0.elapsed());
                        Ok(())
                    })
                    .unwrap();
            }
            println!("with_edited_yours_warm_cache (20 deliveries): {:?}", median(times));
        }

        // Benchmark 3: remind_unchanged_and_edited (10 files x 5,000 lines, 10 points per file: 5 p.file==before, 5 p.file!=before).
        let dir_rem = tempfile::tempdir().unwrap();
        let proj_rem = Project::open("bench_rem", &dir_rem.path().join("rem.db")).unwrap();
        let v1_files: Vec<(String, Vec<u8>)> = (0..10).map(|i| (format!("src/m_{i:02}.rs"), make_numbered_file(5_000, &format!("m{i}")))).collect();
        let v1_refs: Vec<(&str, Option<&[u8]>)> = v1_files.iter().map(|(p, b)| (p.as_str(), Some(b.as_slice()))).collect();
        let (_, _, rh1) = land_files(&proj_rem, "eva", &v1_refs);
        let v2_files: Vec<(String, Vec<u8>)> = v1_files
            .iter()
            .enumerate()
            .map(|(i, (p, b))| {
                let mut shifted = format!("// top {i}\n").into_bytes();
                shifted.extend_from_slice(b);
                (p.clone(), shifted)
            })
            .collect();
        let v2_refs: Vec<(&str, Option<&[u8]>)> = v2_files.iter().map(|(p, b)| (p.as_str(), Some(b.as_slice()))).collect();
        let (rc2, rt2, rh2) = land_files(&proj_rem, "kim", &v2_refs);
        // 10 points per file: 5 using before.hash (rh2) and 5 using older rh1.
        for (i, (path, _)) in v2_files.iter().enumerate() {
            for j in 0..10 {
                let hash = if j < 5 { rh2[path] } else { rh1[path] };
                let start = (j * 450 + 20) as u32;
                let pt = make_point(&format!("{path}:{start}-{}", start + 5), path, hash, start, start + 5, "", Meant::Place);
                add_message(&proj_rem, "ann", "all", &format!("note {i}_{j}"), &[pt]);
            }
        }
        // Workspace edits line 2500 (touching one point in each file) in all 10 files.
        let wk_files: Vec<(String, Vec<u8>)> = v2_files
            .iter()
            .enumerate()
            .map(|(i, (p, b))| {
                let s = String::from_utf8(b.clone()).unwrap().replace(&format!("item_m{i}_02272"), &format!("item_wk{i}_02272"));
                (p.clone(), s.into_bytes())
            })
            .collect();
        let wk_refs: Vec<(&str, Option<&[u8]>)> = wk_files.iter().map(|(p, b)| (p.as_str(), Some(b.as_slice()))).collect();
        let _ = open_work(&proj_rem, "eve", rc2, rt2, &wk_refs);
        let eve_caller = Caller::named("eve");
        let eve_ctx = Ctx { project: &proj_rem, who: &eve_caller, id: "", late: false };
        {
            let mut cold = Vec::with_capacity(5);
            for _ in 0..5 {
                proj_rem
                    .write(|tx| {
                        tx.run("DELETE FROM told", ())?;
                        tx.run("DELETE FROM receipts WHERE message IN (SELECT id FROM messages WHERE sender = '')", ())?;
                        tx.run("DELETE FROM messages WHERE sender = ''", ())?;
                        Ok(())
                    })
                    .unwrap();
                proj_rem.forget_versions();
                let t0 = Instant::now();
                remind(&eve_ctx).unwrap();
                cold.push(t0.elapsed());
            }
            let mut warm = Vec::with_capacity(5);
            // Warm versions cache (and footprint cache).
            proj_rem
                .write(|tx| {
                    tx.run("DELETE FROM told", ())?;
                    tx.run("DELETE FROM receipts WHERE message IN (SELECT id FROM messages WHERE sender = '')", ())?;
                    tx.run("DELETE FROM messages WHERE sender = ''", ())?;
                    Ok(())
                })
                .unwrap();
            remind(&eve_ctx).unwrap();
            for _ in 0..5 {
                proj_rem
                    .write(|tx| {
                        tx.run("DELETE FROM told", ())?;
                        tx.run("DELETE FROM receipts WHERE message IN (SELECT id FROM messages WHERE sender = '')", ())?;
                        tx.run("DELETE FROM messages WHERE sender = ''", ())?;
                        Ok(())
                    })
                    .unwrap();
                let t0 = Instant::now();
                remind(&eve_ctx).unwrap();
                warm.push(t0.elapsed());
            }
            println!("remind_unchanged_and_edited_cold: {:?}", median(cold));
            println!("remind_unchanged_and_edited_warm: {:?}", median(warm));
        }

        // Benchmark 4: hold_no_key_20_trunk_points (20 points on 20 unmodified 100 KB trunk files).
        let dir_keys = tempfile::tempdir().unwrap();
        let proj_keys = Project::open("bench_keys", &dir_keys.path().join("keys.db")).unwrap();
        let k_files: Vec<(String, Vec<u8>)> = (0..20).map(|i| (format!("src/k_{i:02}.rs"), make_numbered_file(2_200, &format!("k{i}")))).collect();
        assert!(k_files[0].1.len() >= 100_000);
        let k_refs: Vec<(&str, Option<&[u8]>)> = k_files.iter().map(|(p, b)| (p.as_str(), Some(b.as_slice()))).collect();
        let (_, _, kh) = land_files(&proj_keys, "eva", &k_refs);
        let k_pts: Vec<(usize, Point)> = k_files
            .iter()
            .enumerate()
            .map(|(i, (p, _))| (i * 10, make_point(&format!("{p}:10-20"), p, kh[p], 10, 20, "", Meant::Place)))
            .collect();
        {
            let mut times = Vec::with_capacity(5);
            proj_keys
                .read(|view| {
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        for _ in 0..20 {
                            hold_no_key(view, &k_pts)?;
                        }
                        times.push(t0.elapsed());
                    }
                    Ok(())
                })
                .unwrap();
            println!("hold_no_key_20_trunk_points (x20): {:?}", median(times));
        }

        // Benchmark 5: counted_large_message_40_points (32 KB message with 40 distinct `said` patterns).
        {
            let mut msg_text = String::with_capacity(34_000);
            let mut pts = Vec::with_capacity(40);
            let h = Hash::of(b"c");
            for i in 0..40 {
                let pat = format!("module_{i:02}.rs:{}-{}", i * 10 + 1, i * 10 + 15);
                msg_text.push_str("Here is a detailed note about ");
                let pos = msg_text.len();
                msg_text.push_str(&pat);
                pts.push((pos, make_point(&pat, &format!("src/module_{i:02}.rs"), h, (i * 10 + 1) as u32, (i * 10 + 15) as u32, "", Meant::Place)));
                msg_text.push_str(" explaining why the surrounding logic behaves this way in practice. ");
                while msg_text.len() < (i + 1) * 820 {
                    msg_text.push_str("Some ordinary prose without matching code references here. ");
                }
            }
            assert!(msg_text.len() >= 32_768);
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                for _ in 0..50 {
                    black_box(counted(&msg_text, pts.clone()));
                }
                times.push(t0.elapsed());
            }
            println!("counted_large_message_40_points (x50): {:?}", median(times));
        }

        // Benchmark 6: pointed_repeat_5000_line_file (repeat Project::pointed on a 5,000-line file changed on trunk).
        {
            // Warm once.
            let _ = project.pointed(m_edited.id, 0).unwrap();
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                for i in 0..10 {
                    black_box(project.pointed(m_edited.id, i).unwrap());
                }
                times.push(t0.elapsed());
            }
            println!("pointed_repeat_5000_line_file (10 places): {:?}", median(times));
        }
    }
}
