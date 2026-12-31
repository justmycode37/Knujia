//! A question in words: code, reasons, tasks and messages in one list, the best first.

use super::edits::call;
use super::users::is_import;
use super::index::Kind;
use super::{File, Look, code, one_line, outline, readable, short, words};
use crate::rows::TaskState;
use crate::versions::Versions;
use knujia_code::Symbol;
use knujia_core::diff::is_text;
use knujia_core::ids::*;
use knujia_core::reply::{Reply, some};
use knujia_core::time::ago;
use knujia_core::{Result, err, reply};
use memchr::memmem;
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// What somebody looks for.
struct Wanted {
    words: Vec<Word>,
    /// Text in quotes has to be there exactly.
    exact: Vec<String>,
    /// Somebody asks for a reason, so what was said about the code counts more than the code.
    why: bool,
}

struct Word {
    /// As the index has it.
    key: String,
    /// The rarer a word is, the more it says.
    weight: f64,
}

struct Hit {
    score: f64,
    /// Which thing in which file it is.
    place: String,
    line: String,
}

/// The most of each kind that are looked at.
const MOST: usize = 60;
/// How many are shown.
const SHOWN: usize = 12;

pub fn search(look: &Look, what: &str) -> Result<Reply> {
    let mut wanted = Wanted { words: vec![], exact: vec![], why: names_why(what) };
    let mut keys = BTreeSet::new();
    for (i, part) in what.split('"').enumerate() {
        if i % 2 == 1 && !part.trim().is_empty() {
            wanted.exact.push(part.into());
        }
        // The last word in quotes may go on, so it can't be asked for as a whole.
        let names: Vec<&str> = words::names(part).collect();
        let whole = if i % 2 == 1 && part.ends_with(words::is_letter) { names.len().saturating_sub(1) } else { names.len() };
        keys.extend(names[..whole].iter().filter(|w| i % 2 == 1 || !words::says_nothing(w)).map(|w| words::wanted(w)));
        if whole < names.len() {
            keys.insert(format!("{}*", words::stem(&names[whole].to_lowercase())));
        }
    }
    if keys.is_empty() {
        keys.extend(words::names(what).map(words::wanted));
    }
    if keys.is_empty() && look.within.is_empty() {
        return Err(err!("not_found", "There is no word in \"{}\" to look for.", short(what, 80)).status(404).next("Add a word that stands near it, or say where with path."));
    }
    for key in keys.into_iter().take(12) {
        let count: usize = [Kind::File, Kind::Change, Kind::Task, Kind::Message].iter().map(|kind| look.index.find(*kind, std::slice::from_ref(&key), 2000).map(|f| f.len())).sum::<Result<usize>>()?;
        wanted.words.push(Word { weight: (8000.0 / (count as f64 + 1.0)).ln().max(0.2), key });
    }
    // The rarest first: those are given up last.
    wanted.words.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let (mut hits, more) = in_code(look, &wanted)?;
    if look.within.is_empty() {
        hits.extend(in_texts(look, &wanted)?);
    }
    if hits.is_empty() {
        return Err(nothing(look, what)?);
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    // What has only one common word of five isn't an answer.
    let best = hits[0].score;
    hits.retain(|h| h.score > best * 0.35);
    let narrower = "narrow it with another word, or with path";
    let mut reply = reply! { "found": look.fit(hits.into_iter().map(|h| h.line).collect(), SHOWN, narrower) };
    if more {
        reply.put("and", format!("There are more files that have this: {narrower}"));
    }
    Ok(reply)
}

/// Asks for all of the words, then for fewer, those that say most first, until there is enough. The
/// second result says whether there is much more that has all of them.
fn candidates(look: &Look, kind: Kind, wanted: &Wanted, mark: fn(&str) -> String) -> Result<(Vec<i64>, bool)> {
    let count = wanted.words.len();
    let few = count.min(6);
    let mut sets: Vec<(f64, Vec<String>)> = (1..1usize << few)
        .map(|set| {
            let chosen = wanted.words.iter().enumerate().filter(|(i, _)| set >> i & 1 == 1 || *i >= few && set + 1 == 1 << few);
            chosen.fold((0.0, vec![]), |(sum, mut keys), (_, w)| { keys.push(mark(&w.key)); (sum + w.weight, keys) })
        })
        .collect();
    sets.sort_by(|a, b| b.0.total_cmp(&a.0));
    // With text in quotes, all of it has to be there.
    sets.truncate(if wanted.exact.is_empty() { 14 } else { 1 });
    let mut found: Vec<i64> = vec![];
    let mut more = false;
    for (i, (_, keys)) in sets.iter().enumerate() {
        let ids = look.index.find(kind, keys, MOST)?;
        more |= i == 0 && ids.len() == MOST;
        for id in ids {
            if !found.contains(&id) {
                found.push(id);
            }
        }
        if found.len() >= MOST / 2 {
            break;
        }
    }
    found.truncate(MOST);
    Ok((found, more))
}

fn in_code(look: &Look, wanted: &Wanted) -> Result<(Vec<Hit>, bool)> {
    let path_of = |id: i64| look.view.value::<String>("SELECT path FROM paths WHERE id = ?1", (id,));
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut more = false;
    // Files in which something is called like that.
    let mut naming: BTreeSet<String> = BTreeSet::new();
    if look.within.is_empty() {
        if wanted.exact.is_empty() {
            for id in candidates(look, Kind::File, wanted, words::in_name)?.0 {
                naming.extend(path_of(id)?);
            }
        }
        let (ids, is_cut) = candidates(look, Kind::File, wanted, str::to_string)?;
        more = is_cut;
        for id in ids {
            paths.extend(path_of(id)?);
        }
        paths.extend(look.fresh()?.iter().cloned());
        paths.extend(naming.iter().cloned());
    } else {
        paths.extend(look.all_within(3000)?);
    }
    let versions = look.versions;
    let (files, left_out) = look.files(paths.into_iter().collect())?;
    let mut found: Vec<(f64, File, Vec<usize>)> = files.into_par_iter().filter(|f| is_text(&f.text)).filter_map(|f| in_file(&f, wanted).map(|(score, lines)| (score, f, lines))).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
    // Finding out what is in a file takes a hundred times longer than looking for words in it, so
    // only the best get that far.
    let mut hits: Vec<Hit> = found.iter().filter(|(_, f, _)| naming.contains(&f.path)).take(SHOWN).collect::<Vec<_>>().into_par_iter().flat_map_iter(|(_, f, _)| names_in(versions, f, wanted)).collect();
    found.truncate(SHOWN);
    let lines: Vec<Hit> = found
        .into_par_iter()
        .map(|(score, f, lines)| {
            let text = readable(&f.text);
            let symbols = outline(versions, &f);
            let at = lines[0];
            let around = knujia_code::at(&symbols, at);
            let name = around.map_or(String::new(), |s| format!(" {}", call(s)));
            let others = if lines.len() > 1 { format!(" (also {})", some(&lines[1..], 6)) } else { String::new() };
            let line = text.lines().nth(at - 1).unwrap_or_default();
            // Neither tests nor imports are where something is done.
            let aside = if code::is_test(&f.path, name.trim()) || is_import(line) { 0.6 } else { 1.0 };
            // What is said about a thing is shown with the thing.
            let line = match around.filter(|s| wanted.exact.is_empty() && at == *s.lines.start() && !s.about.is_empty()) {
                Some(s) => thing(&f, s),
                None => format!("{}:{at}{name}: `{}`{others}", f.path, excerpt(line, wanted, 140)),
            };
            Hit { score: score * aside, place: format!("{}{name}", f.path), line }
        })
        .collect();
    // One line for one thing is enough.
    hits.extend(lines.into_iter().filter(|l| !hits.iter().any(|h| h.place == l.place)).collect::<Vec<_>>());
    Ok((hits, more || left_out > 0))
}

fn thing(f: &File, s: &Symbol) -> String {
    let about = if s.about.is_empty() { String::new() } else { format!(" {}", one_line(&s.about, 100)) };
    format!("{}:{}: `{}`{about}", f.path, s.lines.start(), one_line(&s.signature, 140))
}

/// What is called like that says more than any line in which the words are.
fn names_in(versions: &Versions, f: &File, wanted: &Wanted) -> Vec<Hit> {
    let around = weight(&f.path, wanted) * 0.4;
    let mut hits: Vec<Hit> = outline(versions, f)
        .iter()
        .filter_map(|s| {
            let named = weight(&s.name, wanted);
            let aside = if code::is_test(&f.path, &s.name) { 0.5 } else { 1.0 };
            (named > 0.0).then(|| Hit { score: (named * 1.5 + weight(&s.about, wanted) * 0.7 + around) * aside, place: format!("{} {}", f.path, call(s)), line: thing(f, s) })
        })
        .collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(3);
    hits
}

fn names_why(what: &str) -> bool {
    words::names(what).any(|w| w.eq_ignore_ascii_case("why"))
}

/// How far apart words can be and still be about the same.
const NEAR: usize = 5;

/// How well a file fits, and the lines for it, the best first.
fn in_file(f: &File, wanted: &Wanted) -> Option<(f64, Vec<usize>)> {
    let text = readable(&f.text);
    let starts: Vec<usize> = std::iter::once(0).chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|at| at + 1)).collect();
    let line = |at: usize| starts.partition_point(|start| *start <= at);
    if !wanted.exact.is_empty() {
        let mut lines: Vec<usize> = memmem::find_iter(text.as_bytes(), &wanted.exact[0]).take(500).map(line).collect();
        lines.dedup();
        return (!lines.is_empty() && wanted.exact.iter().all(|e| text.contains(e))).then(|| (10.0 + lines.len().min(20) as f64 / 20.0, lines));
    }
    // The same places in small letters. Only ASCII, so that they stay where they are.
    let small = text.to_ascii_lowercase();
    // Which of the words each line has, as bits.
    let mut has: BTreeMap<usize, u32> = BTreeMap::new();
    for (i, w) in wanted.words.iter().enumerate() {
        occurrences(&text, &small, &w.key).take(500).for_each(|at| *has.entry(line(at)).or_default() |= 1 << i);
    }
    let sum = |bits: u32| wanted.words.iter().enumerate().filter(|(i, _)| bits >> i & 1 == 1).map(|(_, w)| w.weight).sum::<f64>();
    let in_path = weight(&f.path, wanted);
    let score = |(line, bits): (&usize, &u32)| (sum(has.range(line.saturating_sub(NEAR)..=line + NEAR).fold(0, |all, (_, bits)| all | bits)) + sum(*bits) * 0.3 + in_path * 0.5, *line);
    // Of lines that are as good, the first.
    let best = has.iter().map(score).reduce(|best, next| if next.0 > best.0 + 1e-9 { next } else { best });
    let (score, line) = best.or_else(|| (in_path > 0.0).then_some((in_path * 0.8, 1)))?;
    Some((score, vec![line]))
}

/// Where a word begins in a text, also as a part of a name. `small` is the text in small letters.
fn occurrences<'t>(text: &'t str, small: &'t str, key: &'t str) -> impl Iterator<Item = usize> + 't {
    let key = key.trim_end_matches('*');
    memmem::find_iter(small.as_bytes(), key).filter(move |at| {
        let before = text[..*at].chars().next_back().unwrap_or(' ');
        !before.is_alphanumeric() || text[*at..].starts_with(char::is_uppercase) && before.is_lowercase() || before.is_numeric()
    })
}

/// How much of what is wanted is in a text.
fn weight(text: &str, wanted: &Wanted) -> f64 {
    let small = text.to_ascii_lowercase();
    wanted.words.iter().filter(|w| occurrences(text, &small, &w.key).next().is_some()).map(|w| w.weight).sum()
}

/// The part of a text that has the words.
fn excerpt(text: &str, wanted: &Wanted, most: usize) -> String {
    let small = text.to_ascii_lowercase();
    let first = wanted.exact.first().and_then(|e| text.find(e.as_str())).or_else(|| wanted.words.iter().find_map(|w| occurrences(text, &small, &w.key).next())).unwrap_or(0);
    // As much before it as after it, if there is that much.
    let start = if text.len() <= most { 0 } else { text.floor_char_boundary(first.saturating_sub(most / 3)) };
    let start = if start == 0 { 0 } else { start + text[start..].find(' ').filter(|gap| start + gap < first).map_or(0, |gap| gap + 1) };
    format!("{}{}", if start > 0 { "…" } else { "" }, one_line(&text[start..], most)).replace('`', "'")
}

fn in_texts(look: &Look, wanted: &Wanted) -> Result<Vec<Hit>> {
    let mut hits = vec![];
    let mut add = |scale: f64, head: String, title: &str, text: String| {
        let has_exact = |text: &str| wanted.exact.iter().all(|e| text.contains(e.as_str()));
        if has_exact(title) || has_exact(&text) {
            let (in_title, in_text) = (weight(title, wanted), weight(&text, wanted));
            let score = if wanted.exact.is_empty() { weight(&format!("{title} {text}"), wanted) * if wanted.why { 2.0 } else { 1.3 } } else { 10.0 };
            // What it is about, and if that isn't what was asked for, the part that is.
            let part = if in_title >= in_text && has_exact(title) { String::new() } else { format!(" `{}`", excerpt(&text, wanted, 150)) };
            let title = if title.is_empty() { String::new() } else { format!(" {}", one_line(title, 90)) };
            hits.push(Hit { score: score * scale, place: head.clone(), line: format!("{head}:{title}{part}") });
        }
    };
    for id in candidates(look, Kind::Change, wanted, str::to_string)?.0 {
        let c = look.view.get_change(ChangeId(id))?;
        add(1.0, format!("{} by {}, {} ago", c.id, c.agent, ago(c.at)), &c.summary, format!("{} {}", c.why, c.ruled_out));
    }
    for id in candidates(look, Kind::Task, wanted, str::to_string)?.0 {
        let t = look.view.task(TaskId(id))?;
        let scale = if t.state == TaskState::Cancelled { 0.4 } else { 0.8 };
        add(scale, format!("{} ({})", t.id, t.state), &t.title, format!("{} {} {}", t.wish, t.spec, t.result));
    }
    for id in candidates(look, Kind::Message, wanted, str::to_string)?.0 {
        let m = look.view.message(MessageId(id))?;
        // What the hub said itself is told better by what it was about.
        if !m.sender.is_empty() {
            add(0.8, format!("{} by {}, {} ago", m.id, m.sender, ago(m.at)), "", m.text);
        }
    }
    Ok(hits)
}

/// There is nothing. What comes near it?
fn nothing(look: &Look, what: &str) -> Result<knujia_core::Error> {
    let mut near: Vec<(usize, String)> = vec![];
    for name in words::names(what).take(5) {
        let name = name.to_lowercase();
        let start: String = name.chars().take(1).collect();
        for marked in look.index.like(&words::defines(&start))? {
            let other: String = marked.chars().skip(1).collect();
            let most = name.chars().count().div_ceil(4);
            let far = if name.len().abs_diff(other.len()) <= most * 2 { distance(&name, &other) } else { usize::MAX };
            if far <= most || other.starts_with(&name) {
                near.push((far, other));
            }
        }
    }
    near.sort();
    near.dedup();
    let error = err!("not_found", "Nothing here has \"{}\".", short(what, 80)).status(404);
    Ok(if near.is_empty() {
        error.next("Try another word for it. show without anything tells what there is.")
    } else {
        error.next(format!("There is {}.", some(near.into_iter().map(|(_, name)| name), 5)))
    })
}

/// How many letters have to be added, left out or replaced.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut before = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let replaced = before + usize::from(x != *y);
            before = row[j + 1];
            row[j + 1] = replaced.min(before + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
