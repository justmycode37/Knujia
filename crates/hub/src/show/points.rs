//! What a message points at. There is no syntax to learn: agents write `landing.rs:120-140` and
//! "land() in landing.rs" anyway, and the hub looks it up in what the writer has in front of it. These lines
//! are kept with the message, so everybody sees what the writer saw, landed or not. What looks like a
//! place and is none stays text. A message can bring files, too.

use super::code::{defined, fits, named, range};
use super::sheet::{Line, pieces};
use super::story::lines_of;
use super::*;
use crate::forget::is_gone;
use crate::project::{Project, Tx};
use crate::proof;
use knujia_core::diff::{Hunk, hunks, lines, media};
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

/// Says of each which one of the same words it is, as somebody counts who goes through the text and takes the longest
/// that begins at a place. The page does just that.
fn counted(text: &str, mut points: Vec<(usize, Point)>) -> Vec<Point> {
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

/// What nobody may say, nobody may point at either, unless everybody has it on trunk already.
fn hold_no_key(view: &View, points: &[(usize, Point)]) -> Result<()> {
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
        let count = if is_text(&f.text) { lines(&f.text).len() } else { 0 };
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
    for p in &mut all {
        // The word that stands in its place has none of these lines, and is no picture.
        if is_gone(view, p.file)? {
            (p.first, p.last, p.name) = (0, 0, if p.kind == Meant::File { "text/plain".into() } else { String::new() });
        }
    }
    Ok(all)
}

// --- What a reader gets ---

/// Whoever names more functions than this tells what it did, and doesn't point at them.
const MOST_NAMES: usize = 3;

/// How much of it comes with the news, in characters. The rest is one call away.
const MOST_AT_ONCE: usize = 2_000;

/// More places than this bring no lines: nobody reads them all, and each is compared with what the reader has.
const MOST_PLACES: usize = 10;

/// The lines that come with these messages, in at most so many characters for all of them. To work that out takes as
/// long as the files are, so nobody may do it while everybody waits who wants to write.
pub fn ready(view: &View, messages: &[Message], reader: &str, most: usize) -> Result<HashMap<MessageId, String>> {
    let (mut ready, mut size) = (HashMap::new(), 0);
    for m in messages {
        if size > most {
            break;
        }
        let text = with(view, m, reader, MOST_AT_ONCE)?;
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
    let all = of(view, m.id)?;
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
            Entry::Vacant(new) => new.insert(Beside::read(view, m, p, reader)?),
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

/// `all` is what differs between the two. To find that takes long, so it is done once for a file.
fn compare(all: &[Hunk], theirs: &[&[u8]], yours: &[&[u8]], at: &Lines, most: usize) -> Now {
    let wanted = *at.start() - 1..(*at.end()).min(theirs.len());
    // Up to where both are the same, and by how much the lines have moved.
    let (mut next, mut there, mut found, mut is_same) = (0, 0, Difference { text: String::new(), count: 0, there: 0 }, true);
    let mut start = None;
    let mut push = |mark: char, line: &[u8]| {
        found.count += 1;
        found.there += usize::from(mark == '-');
        if found.text.len() <= most {
            found.text += &format!("{mark}{}\n", readable(line).trim_end());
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
        Some(start) if is_same => Now::At(start..=start + wanted.len() - 1),
        _ => Now::Differs(found),
    }
}

/// Another version of a file that a message points at.
struct Other {
    text: Arc<[u8]>,
    hunks: Vec<Hunk>,
}

impl Other {
    fn now(&self, theirs: &[&[u8]], at: &Lines, most: usize) -> Now {
        compare(&self.hunks, theirs, &lines(&self.text), at, most)
    }
}

/// A file that a message points at, beside what its reader has. All of it is compared once, however many places in it
/// are meant.
struct Beside {
    text: Arc<[u8]>,
    yours: Option<Rc<Other>>,
    /// What the reader's work began with.
    base: Option<Rc<Other>>,
    trunk: Option<Rc<Other>>,
    /// The writer has edits in it that haven't landed.
    is_edited: bool,
}

impl Beside {
    fn read(view: &View, m: &Message, p: &Point, reader: &str) -> Result<Beside> {
        let text = view.blob(p.file)?;
        let mut known: HashMap<Hash, Rc<Other>> = HashMap::new();
        let mut other = |tree: Hash| -> Result<Option<Rc<Other>>> {
            let Some(f) = find(view, tree, &p.path)? else { return Ok(None) };
            if let Some(other) = known.get(&f.hash) {
                return Ok(Some(other.clone()));
            }
            let theirs = view.blob(f.hash)?;
            let hunks = if f.hash == p.file { vec![] } else { hunks(&lines(&text), &lines(&theirs)) };
            Ok(Some(known.entry(f.hash).or_insert(Rc::new(Other { text: theirs, hunks })).clone()))
        };
        let trunk = view.head()?.tree;
        let mine = work::current(view, reader)?;
        let (yours, base) = (other(mine.as_ref().map_or(trunk, |w| w.tree))?, mine.map(|w| other(w.base_tree)).transpose()?.flatten());
        let trunk = other(trunk)?;
        let is_edited = match work::current(view, &m.sender)? {
            Some(w) => find(view, w.tree, &p.path)? != find(view, w.base_tree, &p.path)?,
            None => false,
        };
        Ok(Beside { yours, base, trunk, is_edited, text })
    }

    fn told(&self, m: &Message, p: &Point, at: &Lines, most: usize, is_news: bool) -> String {
        let theirs = lines(&self.text);
        let mut head = format!("\n{}:{}-{}", one_line(&p.path, 200), at.start(), at.end());
        if !p.name.is_empty() {
            head += &format!(" {}", one_line(&p.name, 80));
        }
        let has = |other: &Option<Rc<Other>>| other.as_ref().is_some_and(|other| matches!(other.now(&theirs, at, 0), Now::At(_)));
        let wanted = theirs.get(at.start() - 1..(*at.end()).min(theirs.len())).unwrap_or_default();
        let mut difference = None;
        let is_mine = match self.yours.as_ref().map(|yours| yours.now(&theirs, at, most)) {
            Some(Now::At(now)) => {
                if now != *at {
                    head += &format!(", in yours {}-{}", now.start(), now.end());
                }
                true
            }
            None => {
                head += if has(&self.base) { ", which you have deleted" } else { ", which you don't have" };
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
        if is_mine {
        } else if has(&self.base) {
            // Nothing brings it back but they themselves.
            head += if self.yours.is_some() { ". You have changed this yourself" } else { "" };
        } else if has(&self.trunk) {
            head += ". It is on trunk: save brings it";
        } else if self.is_edited {
            head += &format!(". To take it over: undo {} --at {}", p.path, m.sender);
        }
        let mut out = head + ":\n";
        let (code, count): (Vec<Cow<str>>, usize) = match &difference {
            Some(found) => (found.text.lines().map(Cow::from).collect(), found.count),
            None => (wanted.iter().scan(0, |size, line| (*size <= most).then(|| { *size += line.len(); String::from_utf8_lossy(line) })).collect(), wanted.len()),
        };
        for (i, line) in code.iter().enumerate() {
            if i > 0 && out.len() + line.len() > most {
                // The message itself has more of it, and whoever has read that needs the file. A difference has no lines of its own.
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
            let point = of(view, message)?.into_iter().nth(n).ok_or_else(|| err!("not_found", "{message} doesn't point at that.").status(404))?;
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
                    match compare(&hunks(&there, &theirs), &there, &theirs, &at, 0) {
                        Now::At(_) => "",
                        Now::Differs(_) => "It is different in the project now.",
                    }
                }
            };
            let mut code = lines_of(&data, &at);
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
            let mut known: HashMap<Hash, Other> = HashMap::new();
            for p in points {
                let Some(at) = p.lines() else { continue };
                let meant = match known.entry(p.file) {
                    Entry::Occupied(known) => known.into_mut(),
                    Entry::Vacant(new) => {
                        let text = view.blob(p.file)?;
                        new.insert(Other { hunks: hunks(&lines(&text), &old), text })
                    }
                };
                if let Now::At(there) = compare(&meant.hunks, &lines(&meant.text), &old, &at, 0)
                    && matches!(compare(&changed, &old, &new, &there, 0), Now::Differs(_))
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
    use super::*;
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
}
