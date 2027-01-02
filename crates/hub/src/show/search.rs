//! A question in words: code, reasons, tasks and messages in one list, the best first.

use knujia_core::objects::{FileRef, Kind as FileKind, Tree};
use knujia_core::paths::leading;
use std::collections::HashMap;
use std::ops::ControlFlow;
use super::users::is_import;
use super::*;
use crate::versions::last;
use memchr::memmem;

/// What somebody looks for: words, or a text in quotes that has to be there exactly.
struct Wanted {
    words: Vec<Word>,
    exact: Option<String>,
    exact_finder: Option<memmem::Finder<'static>>,
}

struct Word {
    /// As the index has it.
    key: String,
    /// The rarer a word is, the more it says.
    weight: f64,
    /// Prebuilt matcher for `key.trim_end_matches('*')`.
    finder: memmem::Finder<'static>,
}

impl Word {
    fn new(key: String, weight: f64) -> Word {
        let finder = memmem::Finder::new(key.trim_end_matches('*')).into_owned();
        Word { key, weight, finder }
    }
}

impl Wanted {
    fn new(words: Vec<Word>, exact: Option<String>) -> Wanted {
        let exact_finder = exact.as_deref().map(|s| memmem::Finder::new(s).into_owned());
        Wanted { words, exact, exact_finder }
    }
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
const SHOWN: usize = 8;

pub fn search(look: &Look, what: &str) -> Result<Reply> {
    let exact = what.strip_prefix('"').map(|text| text.trim_end_matches('"').to_string()).filter(|text| !text.trim().is_empty());
    let names: Vec<&str> = words::names(what).collect();
    let mut keys: BTreeSet<String> = names.iter().filter(|name| exact.is_some() || !words::says_nothing(name)).map(|name| words::wanted(name)).collect();
    // The last word of an exact text may go on, so it can't be asked for as a whole.
    if let Some(last) = names.last().filter(|_| exact.as_ref().is_some_and(|text| text.ends_with(words::is_letter))) {
        keys.remove(&words::wanted(last));
        if keys.is_empty() {
            keys.insert(format!("{}*", words::stem(&last.to_lowercase())));
        }
    }
    if keys.is_empty() {
        keys.extend(names.iter().map(|name| words::wanted(name)));
    }
    if keys.is_empty() && look.within.is_empty() {
        return Err(err!("not_found", "There is no word in \"{}\" to look for.", short(what, 80)).status(404).next("Add a word that stands near it, or say where with --path."));
    }
    let mut words = vec![];
    for key in keys.into_iter().take(12) {
        let count: usize = [Rows::File, Rows::Change, Rows::Task, Rows::Message].iter().map(|kind| look.index.find(*kind, std::slice::from_ref(&key), 2000).map(|f| f.len())).sum::<Result<usize>>()?;
        words.push(Word::new(key, (8000.0 / (count as f64 + 1.0)).ln().max(0.2)));
    }
    // The rarest first: those are given up last.
    words.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let wanted = Wanted::new(words, exact);
    let (mut hits, more) = in_code(look, &wanted)?;
    if look.within.is_empty() {
        hits.extend(in_texts(look, &wanted)?);
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    // One line for one thing is enough, and what has only one common word of five isn't an answer.
    let Some(best) = hits.first().map(|h| h.score) else { return gone(look, what)?.map_or_else(|| Err(nothing(look, what)?), Ok) };
    let mut seen = HashSet::new();
    hits.retain(|h| h.score > best * 0.35 && seen.insert(h.place.clone()));
    let narrower = "narrow it with another word, or with --path";
    Ok(reply! {
        "found": look.fit(hits.into_iter().map(|h| h.line), SHOWN, narrower),
        "and": more.then(|| format!("There are more files that have this: {narrower}")),
    })
}

/// Asks for all of the words, then for all but one, then for each alone, until there is enough.
fn candidates(look: &Look, kind: Rows, wanted: &Wanted, mark: fn(&str) -> String) -> Result<Vec<i64>> {
    let all: Vec<String> = wanted.words.iter().map(|w| mark(&w.key)).collect();
    let place = if kind == Rows::File { look.place() } else { vec![] };
    let mut found: Vec<i64> = vec![];
    let mut seen: HashSet<i64> = HashSet::new();
    let mut query: Vec<String> = Vec::with_capacity(all.len() + place.len());
    let mut ask = |keys: &[String]| -> Result<bool> {
        query.clear();
        query.extend_from_slice(keys);
        query.extend_from_slice(&place);
        for id in look.index.find(kind, &query, MOST)? {
            if seen.insert(id) {
                found.push(id);
            }
        }
        Ok(found.len() >= MOST / 2)
    };
    // With text in quotes, all of it has to be there.
    if !ask(&all)? && wanted.exact.is_none() {
        let mut subset: Vec<String> = Vec::with_capacity(all.len());
        let mut done = false;
        for i in (0..all.len()).rev() {
            subset.clear();
            subset.extend_from_slice(&all[..i]);
            subset.extend_from_slice(&all[i + 1..]);
            if ask(&subset)? {
                done = true;
                break;
            }
        }
        if !done {
            for key in &all {
                if ask(std::slice::from_ref(key))? {
                    break;
                }
            }
        }
    }
    found.truncate(MOST);
    Ok(found)
}

/// The second result says whether there may be more.
fn in_code(look: &Look, wanted: &Wanted) -> Result<(Vec<Hit>, bool)> {
    let having = candidates(look, Rows::File, wanted, str::to_string)?;
    // Files in which something is called like that.
    let naming = if wanted.exact.is_none() { candidates(look, Rows::File, wanted, words::in_name)? } else { vec![] };
    let is_cut = having.len() == MOST;
    let mut paths = look.paths(naming)?;
    let named: HashSet<String> = paths.iter().cloned().collect();
    for path in look.paths(having)? {
        if !named.contains(&path) {
            paths.push(path);
        }
    }
    let (files, left_out) = look.files(paths)?;
    let mut found: Vec<(f64, File, Vec<usize>)> = files.into_par_iter().filter(|f| is_text(&f.text)).filter_map(|f| in_file(&f, wanted).map(|(score, lines)| (score, f, lines))).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
    // Finding out what is in a file takes a hundred times longer than looking for words in it, so
    // only the best get that far.
    let (mut best, mut others): (Vec<_>, Vec<_>) = found.into_iter().partition(|(_, f, _)| named.contains(&f.path));
    best.truncate(SHOWN);
    others.truncate(SHOWN);
    best.extend(others);
    let versions = look.versions;
    Ok((best.into_par_iter().flat_map_iter(|(score, f, lines)| in_best(versions, &f, wanted, score, &lines)).collect(), is_cut || left_out))
}

/// Returns `text` borrowed if it has no ASCII uppercase bytes, else lowercases into `buf`.
#[inline]
fn ascii_lower<'a>(text: &'a str, buf: &'a mut String) -> &'a str {
    if !text.as_bytes().iter().any(u8::is_ascii_uppercase) {
        return text;
    }
    buf.clear();
    buf.push_str(text);
    buf.make_ascii_lowercase();
    buf.as_str()
}

/// Borrows `text` when it contains no ASCII uppercase bytes; otherwise allocates a lowercased copy.
#[inline]
fn ascii_lower_cow(text: &str) -> Cow<'_, str> {
    if !text.as_bytes().iter().any(u8::is_ascii_uppercase) { Cow::Borrowed(text) } else { Cow::Owned(text.to_ascii_lowercase()) }
}

thread_local! {
    /// Thread-local scratch buffer for ASCII lowercasing in `in_file` to avoid per-file 100 KiB allocations.
    static LOWER_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Maximum `LOWER_BUF` capacity kept across calls so a single large file never pins thread memory.
const MAX_SCRATCH_CAP: usize = 256 << 10;

/// Copies `src` into `dst` with ASCII uppercase lowercased in one pass; returns whether all bytes are ASCII.
fn copy_ascii_lower(src: &[u8], dst: &mut Vec<u8>) -> bool {
    dst.resize(src.len(), 0);
    let (src_chunks, src_rem) = src.as_chunks::<32>();
    let (dst_chunks, dst_rem) = dst.as_chunks_mut::<32>();
    let mut high = 0u8;
    for (sc, dc) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        for i in 0..32 {
            let b = sc[i];
            high |= b;
            dc[i] = b | (u8::from(b.wrapping_sub(b'A') < 26) << 5);
        }
    }
    for (&b, d) in src_rem.iter().zip(dst_rem.iter_mut()) {
        high |= b;
        *d = b | (u8::from(b.wrapping_sub(b'A') < 26) << 5);
    }
    high < 0x80
}

/// The 1-based `one_based`-th line of `bytes`, matching `readable(bytes).lines().nth(one_based - 1)`.
fn nth_line_bytes(bytes: &[u8], one_based: usize) -> &[u8] {
    let start = if one_based <= 1 {
        0
    } else {
        match memchr::memchr_iter(b'\n', bytes).nth(one_based - 2) {
            Some(nl) => nl + 1,
            None => return b"",
        }
    };
    if start >= bytes.len() {
        return b"";
    }
    match memchr::memchr(b'\n', &bytes[start..]) {
        Some(off) => {
            let line = &bytes[start..start + off];
            line.strip_suffix(b"\r").unwrap_or(line)
        }
        None => &bytes[start..],
    }
}

/// The best line of a file, and what is called like that or said to be that, which says more.
fn in_best(versions: &Versions, f: &File, wanted: &Wanted, score: f64, lines: &[usize]) -> Vec<Hit> {
    let file = f.read(versions);
    let symbols = &file.outline;
    // Neither tests nor imports are where something is done.
    let aside = |is: bool| if is { 0.6 } else { 1.0 };
    let lead = leading(&f.path);
    let mut hits: Vec<Hit> = Vec::with_capacity(4);
    if wanted.exact.is_none() && !symbols.is_empty() && !wanted.words.is_empty() {
        let in_path = weight(&f.path, wanted) * 0.4;
        // Keep only the top 3 `(score, symbol_index)` with stable tie-breaking so we never format discarded symbols.
        let mut top: [(f64, usize); 3] = [(0.0, 0); 3];
        let mut top_len = 0usize;
        let mut name_buf = String::new();
        let mut about_buf = String::new();
        for (idx, s) in symbols.iter().enumerate() {
            let name = s.name.rsplit("::").next().unwrap_or_default();
            let name_small = ascii_lower(name, &mut name_buf);
            let about_small = if s.about.is_empty() { "" } else { ascii_lower(&s.about, &mut about_buf) };
            let (mut named, mut said) = (0.0, 0.0);
            for w in &wanted.words {
                if has_word(name, name_small, &w.finder) {
                    named += w.weight;
                    said += w.weight;
                } else if !s.about.is_empty() && has_word(&s.about, about_small, &w.finder) {
                    said += w.weight;
                }
            }
            if said <= 0.0 {
                continue;
            }
            let raw = said * 1.4 + named * 0.3 + in_path;
            if top_len == 3 && raw >= 0.0 && !raw.total_cmp(&top[2].0).is_gt() {
                continue;
            }
            let sym_score = raw * aside(is_test(&f.path, &s.name));
            if top_len == 3 && !sym_score.total_cmp(&top[2].0).is_gt() {
                continue;
            }
            let pos = (0..top_len).find(|&p| sym_score.total_cmp(&top[p].0).is_gt()).unwrap_or(top_len);
            if top_len < 3 {
                top_len += 1;
            }
            for p in (pos + 1..top_len).rev() {
                top[p] = top[p - 1];
            }
            top[pos] = (sym_score, idx);
        }
        for &(sym_score, idx) in &top[..top_len] {
            let s = &symbols[idx];
            let line = format!("{lead}:{}: `{}` {}", s.lines.start(), one_line(&s.signature, 100), one_line(&s.about, 60));
            hits.push(Hit { score: sym_score, place: format!("{} {}", f.path, call(s)), line: line.trim_end().into() });
        }
    }
    let name = knujia_code::at(symbols, lines[0]).map_or(String::new(), |s| format!(" {}", call(s)));
    let line = readable(nth_line_bytes(&f.text, lines[0]));
    let others = if lines.len() > 1 { format!(" (also {})", some(&lines[1..], 6)) } else { String::new() };
    let place = format!("{}{name}", f.path);
    hits.push(Hit { score: score * aside(is_test(&f.path, name.trim()) || is_import(&line)), place, line: format!("{lead}:{}{name}: `{}`{others}", lines[0], excerpt(&line, wanted, 100)) });
    hits
}

/// How far apart words can be and still be about the same.
const NEAR: usize = 5;

/// Converts byte-offset hits `(at, bit)` into deduplicated `(line, bits)` and returns the best line score.
fn score_hits(bytes: &[u8], mut hits: Vec<(usize, u32)>, needs_sort: bool, in_path: f64, wanted: &Wanted) -> Option<(f64, Vec<usize>)> {
    if hits.is_empty() {
        return (in_path > 0.0).then(|| (in_path * 0.8, vec![1]));
    }
    if needs_sort {
        hits.sort_by_key(|&(at, _)| at);
    }
    let (mut pos, mut cur_line, mut out_len) = (0usize, 1usize, 0usize);
    for idx in 0..hits.len() {
        let (at, bit) = hits[idx];
        if at > pos {
            cur_line += memchr::memchr_iter(b'\n', &bytes[pos..at]).count();
            pos = at;
        }
        if out_len > 0 && hits[out_len - 1].0 == cur_line {
            hits[out_len - 1].1 |= bit;
        } else {
            hits[out_len] = (cur_line, bit);
            out_len += 1;
        }
    }
    hits.truncate(out_len);
    let sum = |mut bits: u32| -> f64 {
        let mut total = 0.0;
        while bits != 0 {
            let i = bits.trailing_zeros() as usize;
            total += wanted.words[i].weight;
            bits &= bits - 1;
        }
        total
    };
    let path_bonus = in_path * 0.5;
    let mut counts = [0u32; 32];
    let mut window_bits = 0u32;
    let (mut lo, mut hi) = (0usize, 0usize);
    let mut best: Option<(f64, usize)> = None;
    // Of lines that are as good, the first.
    for &(line, bits) in &hits {
        let max_line = line.saturating_add(NEAR);
        while hi < hits.len() && hits[hi].0 <= max_line {
            let mut b = hits[hi].1;
            while b != 0 {
                let k = b.trailing_zeros() as usize;
                if counts[k] == 0 {
                    window_bits |= 1u32 << k;
                }
                counts[k] += 1;
                b &= b - 1;
            }
            hi += 1;
        }
        let min_line = line.saturating_sub(NEAR);
        while hits[lo].0 < min_line {
            let mut b = hits[lo].1;
            while b != 0 {
                let k = b.trailing_zeros() as usize;
                counts[k] -= 1;
                if counts[k] == 0 {
                    window_bits &= !(1u32 << k);
                }
                b &= b - 1;
            }
            lo += 1;
        }
        let score = sum(window_bits) + sum(bits) * 0.3 + path_bonus;
        match best {
            None => best = Some((score, line)),
            Some((best_score, _)) if score > best_score + 1e-9 => best = Some((score, line)),
            _ => {}
        }
    }
    let (score, line) = best.or_else(|| (in_path > 0.0).then_some((in_path * 0.8, 1)))?;
    Some((score, vec![line]))
}

/// How well a file fits, and the lines for it, the best first.
fn in_file(f: &File, wanted: &Wanted) -> Option<(f64, Vec<usize>)> {
    if let Some(finder) = &wanted.exact_finder {
        // Any valid UTF-8 needle without U+FFFD matches the exact same lines in raw bytes as in lossy UTF-8.
        let lossy = wanted.exact.as_ref().is_some_and(|s| s.contains('\u{fffd}'));
        let owned = lossy.then(|| f.str());
        let bytes = owned.as_deref().map_or(&*f.text, str::as_bytes);
        let (mut pos, mut cur_line) = (0usize, 1usize);
        let mut lines: Vec<usize> = vec![];
        for at in finder.find_iter(bytes).take(500) {
            if at > pos {
                cur_line += memchr::memchr_iter(b'\n', &bytes[pos..at]).count();
                pos = at;
            }
            if lines.last() != Some(&cur_line) {
                lines.push(cur_line);
            }
        }
        return (!lines.is_empty()).then(|| (10.0 + lines.len().min(20) as f64 / 20.0, lines));
    }
    if wanted.words.is_empty() {
        return None;
    }
    let in_path = weight(&f.path, wanted);
    // Single-pass ASCII validation + lowercasing into a thread-local scratch buffer skips `from_utf8` and heap churn.
    let ascii_res = LOWER_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let all_ascii = copy_ascii_lower(&f.text, &mut buf);
        let out = if all_ascii {
            let res = if let [only] = wanted.words.as_slice() {
                if let Some(at) = only.finder.find_iter(&buf).find(|&at| is_word_start_ascii(&f.text, at)) {
                    let line = 1 + memchr::memchr_iter(b'\n', &buf[..at]).count();
                    Some((only.weight + only.weight * 0.3 + in_path * 0.5, vec![line]))
                } else {
                    (in_path > 0.0).then(|| (in_path * 0.8, vec![1]))
                }
            } else {
                let mut hits: Vec<(usize, u32)> = vec![];
                let mut matched_words = 0usize;
                for (i, w) in wanted.words.iter().enumerate() {
                    let before = hits.len();
                    let bit = 1u32 << i;
                    hits.extend(w.finder.find_iter(&buf).filter(|&at| is_word_start_ascii(&f.text, at)).take(500).map(|at| (at, bit)));
                    if hits.len() > before {
                        matched_words += 1;
                    }
                }
                score_hits(&buf, hits, matched_words > 1, in_path, wanted)
            };
            Some(res)
        } else {
            None
        };
        if buf.capacity() > MAX_SCRATCH_CAP {
            *buf = Vec::new();
        }
        out
    });
    if let Some(res) = ascii_res {
        return res;
    }
    let text = f.str();
    let bytes = text.as_bytes();
    let small = ascii_lower_cow(&text);
    if let [only] = wanted.words.as_slice() {
        if let Some(at) = occurrences(&text, &small, &only.finder).next() {
            let line = 1 + memchr::memchr_iter(b'\n', &bytes[..at]).count();
            return Some((only.weight + only.weight * 0.3 + in_path * 0.5, vec![line]));
        }
        return (in_path > 0.0).then(|| (in_path * 0.8, vec![1]));
    }
    let mut hits: Vec<(usize, u32)> = vec![];
    let mut matched_words = 0usize;
    for (i, w) in wanted.words.iter().enumerate() {
        let before = hits.len();
        let bit = 1u32 << i;
        hits.extend(occurrences(&text, &small, &w.finder).take(500).map(|at| (at, bit)));
        if hits.len() > before {
            matched_words += 1;
        }
    }
    score_hits(bytes, hits, matched_words > 1, in_path, wanted)
}

/// Fast word-start check when `bytes` is known to be all ASCII.
#[inline]
fn is_word_start_ascii(bytes: &[u8], at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let prev = bytes[at - 1];
    if !prev.is_ascii_alphanumeric() || prev.is_ascii_digit() {
        return true;
    }
    prev.is_ascii_lowercase() && bytes.get(at).is_some_and(u8::is_ascii_uppercase)
}

/// Whether byte offset `at` starts a word (or camelCase / post-digit subword) in `text`.
#[inline]
fn is_word_start(text: &str, at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let bytes = text.as_bytes();
    let prev = bytes[at - 1];
    if prev < 0x80 {
        if !prev.is_ascii_alphanumeric() || prev.is_ascii_digit() {
            return true;
        }
        if !prev.is_ascii_lowercase() {
            return false;
        }
        match bytes.get(at).copied() {
            Some(b) if b < 0x80 => b.is_ascii_uppercase(),
            Some(_) => text[at..].starts_with(char::is_uppercase),
            None => false,
        }
    } else {
        let before = text[..at].chars().next_back().unwrap_or(' ');
        !before.is_alphanumeric() || before.is_numeric() || (before.is_lowercase() && text[at..].starts_with(char::is_uppercase))
    }
}

/// Where a word begins in a text, also as a part of a name. `small` is the text in small letters.
fn occurrences<'t, 'f: 't>(text: &'t str, small: &'t str, finder: &'f memmem::Finder<'static>) -> impl Iterator<Item = usize> + 't {
    finder.find_iter(small.as_bytes()).filter(move |&at| is_word_start(text, at))
}

#[inline]
fn has_word(text: &str, small: &str, finder: &memmem::Finder<'static>) -> bool {
    occurrences(text, small, finder).next().is_some()
}

/// How much of what is wanted is in a text.
fn weight(text: &str, wanted: &Wanted) -> f64 {
    let small = ascii_lower_cow(text);
    wanted.words.iter().filter(|w| has_word(text, &small, &w.finder)).map(|w| w.weight).sum()
}

/// Weights for `a`, `b`, and `"{a} {b}"` in one pass without concatenating them.
fn weight_parts(a: &str, b: &str, wanted: &Wanted) -> (f64, f64, f64) {
    let a_small = ascii_lower_cow(a);
    let b_small = ascii_lower_cow(b);
    let (mut wa, mut wb, mut wboth) = (0.0, 0.0, 0.0);
    for w in &wanted.words {
        let in_a = has_word(a, &a_small, &w.finder);
        let in_b = has_word(b, &b_small, &w.finder);
        if in_a {
            wa += w.weight;
        }
        if in_b {
            wb += w.weight;
        }
        if in_a || in_b {
            wboth += w.weight;
        }
    }
    (wa, wb, wboth)
}

/// The part of a text that has the words.
fn excerpt(text: &str, wanted: &Wanted, most: usize) -> String {
    let first = wanted
        .exact_finder
        .as_ref()
        .and_then(|finder| finder.find(text.as_bytes()))
        .or_else(|| {
            let small = ascii_lower_cow(text);
            wanted.words.iter().find_map(|w| occurrences(text, &small, &w.finder).next())
        })
        .unwrap_or(0);
    // As much before it as after it, if there is that much.
    let start = if text.len() <= most { 0 } else { text.floor_char_boundary(first.saturating_sub(most / 3)) };
    let start = if start == 0 { 0 } else { start + text[start..].find(' ').filter(|gap| start + gap < first).map_or(0, |gap| gap + 1) };
    format!("{}{}", if start > 0 { "…" } else { "" }, one_line(&text[start..], most)).replace('`', "'")
}

fn in_texts(look: &Look, wanted: &Wanted) -> Result<Vec<Hit>> {
    let mut hits = vec![];
    let mut add = |scale: f64, head: String, title: &str, text: String| {
        let has_exact = |text: &str| wanted.exact_finder.as_ref().is_none_or(|finder| finder.find(text.as_bytes()).is_some());
        let title_exact = has_exact(title);
        if title_exact || has_exact(&text) {
            let (score, use_title_only) = if wanted.exact.is_none() {
                let (w_title, w_text, w_both) = weight_parts(title, &text, wanted);
                (w_both * scale, w_title >= w_text)
            } else {
                (10.0, title_exact && weight(title, wanted) >= weight(&text, wanted))
            };
            // What it is about, and if that isn't what was asked for, the part that is.
            let part = if use_title_only { String::new() } else { format!(" `{}`", excerpt(&text, wanted, 100)) };
            hits.push(Hit { score, place: head.clone(), line: format!("{head}{}{part}", one_line(title, 90)) });
        }
    };
    for id in candidates(look, Rows::Change, wanted, str::to_string)? {
        let c = look.view.get_change(ChangeId(id))?;
        // A reason tells more than a line of the code that has the same words.
        add(1.5, format!("{} {}, {} ago: ", c.id, crate::called::author(look.view, &c.agent, &c.detail)?, ago(c.at)), &c.summary, format!("{} {}", c.why, c.ruled_out));
    }
    for id in candidates(look, Rows::Task, wanted, str::to_string)? {
        let t = look.view.task(TaskId(id))?;
        add(1.0, format!("{} ({}): ", t.id, t.state), &t.title, format!("{} {}", t.spec, t.result));
    }
    for id in candidates(look, Rows::Message, wanted, str::to_string)? {
        let m = look.view.message(MessageId(id))?;
        // What the hub said itself is told better by what it was about.
        if !m.sender.is_empty() {
            add(1.0, format!("{} by {}, {} ago:", m.id, crate::called::by(look.view, &m.sender)?, ago(m.at)), "", m.text);
        }
    }
    Ok(hits)
}

/// So many of the last changes are looked through for something that is gone.
const BACK: i64 = 1000;
/// Directories with at most this many known paths seek `change_paths` per path instead of scanning batches.
const GONE_DIR_PATHS: usize = 256;

const GONE_SUBPATHS_SQL: &str = "SELECT id, path FROM paths WHERE path >= ?1 AND path < ?2 LIMIT ?3";
const GONE_EXACT_PATH_SQL: &str = "SELECT id FROM paths WHERE path = ?1";
const GONE_EXACT_FILE_SQL: &str = "SELECT c.change, prev.tree
     FROM paths p
     CROSS JOIN change_paths c ON c.path = p.id
     CROSS JOIN changes prev ON prev.id = c.change - 1
     WHERE p.path = ?1 AND c.moved_from IS NULL AND c.change < ?2 AND c.change >= ?3
     UNION ALL
     SELECT c.change, prev.tree
     FROM paths m
     CROSS JOIN change_paths c ON c.moved_from = m.id
     CROSS JOIN changes prev ON prev.id = c.change - 1
     WHERE m.path = ?1 AND c.moved_from IS NOT NULL AND c.change < ?2 AND c.change >= ?3
     ORDER BY 1 DESC";
const GONE_PATH_DIRECT_SQL: &str = "SELECT change FROM change_paths WHERE path = ?1 AND moved_from IS NULL AND change < ?2 AND change >= ?3";
const GONE_PATH_MOVED_SQL: &str = "SELECT change, path FROM change_paths WHERE moved_from = ?1 AND moved_from IS NOT NULL AND change < ?2 AND change >= ?3";
const GONE_PATH_BY_ID_SQL: &str = "SELECT path FROM paths WHERE id = ?1";
const GONE_BATCH_SQL: &str = "SELECT c.change, prev.tree, coalesce(c.moved_from, c.path)
     FROM change_paths c
     CROSS JOIN changes prev ON prev.id = c.change - 1
     WHERE c.change < ?1 AND c.change >= ?2
     ORDER BY c.change DESC";

/// Tracks byte budget, prebuilt matcher, and local caches across a `gone` walk.
struct GoneScan<'a> {
    name: &'a str,
    finder: memmem::Finder<'a>,
    left: u64,
    /// Cached `(size, negative_kind_mask)` per blob hash; bit 0 = plain negative, bit 1 = sealed negative.
    seen: HashMap<Hash, (u64, u8)>,
    /// Local lock-free cache of trees touched during this walk.
    trees: HashMap<Hash, Arc<Tree>>,
    /// Most recently accessed root tree, reused across files in the same commit.
    last_root: Option<(Hash, Arc<Tree>)>,
}

impl<'a> GoneScan<'a> {
    fn new(name: &'a str) -> GoneScan<'a> {
        GoneScan { name, finder: memmem::Finder::new(name.as_bytes()), left: MOST_BYTES * 16, seen: HashMap::new(), trees: HashMap::new(), last_root: None }
    }

    fn find_file(&mut self, view: &View, tree: Hash, path: &str) -> Result<Option<FileRef>> {
        let mut parts = path.split('/').peekable();
        let Some(first) = parts.next() else { return Ok(None) };
        let root_node = if let Some((h, t)) = &self.last_root
            && *h == tree
        {
            t.get(first)
        } else {
            let t = match self.trees.get(&tree) {
                Some(t) => t.clone(),
                None => {
                    let t = view.tree(tree)?;
                    self.trees.insert(tree, t.clone());
                    t
                }
            };
            let node = t.get(first);
            self.last_root = Some((tree, t));
            node
        };
        let mut at = match (root_node, parts.peek()) {
            (Some(Node::File(file)), None) => return Ok(Some(file)),
            (Some(Node::Dir(hash)), Some(_)) => hash,
            _ => return Ok(None),
        };
        while let Some(part) = parts.next() {
            let dir = match self.trees.get(&at) {
                Some(t) => t,
                None => {
                    let t = view.tree(at)?;
                    self.trees.entry(at).or_insert(t)
                }
            };
            match (dir.get(part), parts.peek()) {
                (Some(Node::File(file)), None) => return Ok(Some(file)),
                (Some(Node::Dir(hash)), Some(_)) => at = hash,
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    fn check(&mut self, look: &Look, id: ChangeId, before: Hash, path: &str) -> Result<ControlFlow<Option<Reply>>> {
        let Some(file) = self.find_file(look.view, before, path)? else { return Ok(ControlFlow::Continue(())) };
        let sealed_bit = 1u8 << u8::from(file.kind == FileKind::Sealed);
        let (size, neg_mask) = match self.seen.get(&file.hash) {
            Some(&entry) => entry,
            None => {
                let size = look.view.size(file.hash)?;
                self.seen.insert(file.hash, (size, 0));
                (size, 0)
            }
        };
        // What is that large was made by a program.
        if size > MOST_BYTES / 4 {
            return Ok(ControlFlow::Continue(()));
        }
        if size > self.left {
            return Ok(ControlFlow::Break(None));
        }
        self.left -= size;
        if neg_mask & sealed_bit != 0 {
            return Ok(ControlFlow::Continue(()));
        }
        let text = shown(look.view, file)?;
        let is_part = |at: Option<&u8>| at.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
        if self.finder.find_iter(&text).any(|at| !is_part(at.checked_sub(1).and_then(|at| text.get(at))) && !is_part(text.get(at + self.name.len()))) {
            let c = look.view.get_change(id)?;
            return Ok(ControlFlow::Break(Some(reply! { "gone": change_line(look.view, &c)?, "it_was_in": format!("{path}: show {path}:{} --at {}", self.name, ChangeId(id.0 - 1)) })));
        }
        if let Some(entry) = self.seen.get_mut(&file.hash) {
            entry.1 |= sealed_bit;
        }
        Ok(ControlFlow::Continue(()))
    }
}

/// A name that nothing has any more: which change took it out, and where one can still read it.
fn gone(look: &Look, what: &str) -> Result<Option<Reply>> {
    let Some(name) = what.trim().trim_end_matches("()").rsplit(['.', ':']).next().filter(|name| name.len() > 3 && name.chars().all(words::is_letter)) else { return Ok(None) };
    let (mut below, floor) = (look.upto.0 + 1, (look.upto.0 + 1 - BACK).max(1));
    if below <= floor {
        return Ok(None);
    }
    let mut scan = GoneScan::new(name);
    if !look.within.is_empty() {
        let (lo, hi) = (format!("{}/", look.within), format!("{}0", look.within));
        let mut subpaths: Vec<(i64, String)> = look.view.rows(GONE_SUBPATHS_SQL, (&lo, &hi, (GONE_DIR_PATHS + 1) as i64))?;
        if subpaths.is_empty() {
            // Exact file: seek directly through `change_paths` PK and `change_paths_moved`.
            let touched: Vec<(ChangeId, Hash)> = look.view.rows(GONE_EXACT_FILE_SQL, (&look.within, below, floor))?;
            for (id, before) in touched {
                if let ControlFlow::Break(found) = scan.check(look, id, before, &look.within)? {
                    return Ok(found);
                }
            }
            return Ok(None);
        }
        if subpaths.len() <= GONE_DIR_PATHS {
            if let Some(exact_id) = look.view.value::<i64>(GONE_EXACT_PATH_SQL, (&look.within,))? {
                subpaths.push((exact_id, look.within.clone()));
            }
            let mut touched: Vec<(ChangeId, i64, usize)> = vec![];
            for (idx, &(pid, _)) in subpaths.iter().enumerate() {
                for id in look.view.column::<ChangeId>(GONE_PATH_DIRECT_SQL, (pid, below, floor))? {
                    touched.push((id, pid, idx));
                }
                for (id, c_path) in look.view.rows::<(ChangeId, i64)>(GONE_PATH_MOVED_SQL, (pid, below, floor))? {
                    touched.push((id, c_path, idx));
                }
            }
            // Match `change_paths_change` reverse order `(change DESC, c.path DESC)`.
            touched.sort_unstable_by_key(|&(id, c_path, _)| (Reverse(id), Reverse(c_path)));
            let mut last_prev: Option<(ChangeId, Option<Hash>)> = None;
            for (id, _, idx) in touched {
                let before = match last_prev {
                    Some((prev_id, tree)) if prev_id == id => tree,
                    _ => {
                        let tree: Option<Hash> = look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?;
                        last_prev = Some((id, tree));
                        tree
                    }
                };
                if let Some(before) = before
                    && let ControlFlow::Break(found) = scan.check(look, id, before, &subpaths[idx].1)?
                {
                    return Ok(found);
                }
            }
            return Ok(None);
        }
    }
    let mut paths: HashMap<i64, Option<(String, bool)>> = HashMap::new();
    while below > floor {
        let low = (below - 50).max(floor);
        let touched: Vec<(ChangeId, Hash, i64)> = look.view.rows(GONE_BATCH_SQL, (below, low))?;
        below -= 50;
        for (id, before, pid) in touched {
            let entry = match paths.get(&pid) {
                Some(entry) => entry,
                None => {
                    let loaded = look.view.value::<String>(GONE_PATH_BY_ID_SQL, (pid,))?.map(|path| {
                        let ok = look.is_within(&path);
                        (path, ok)
                    });
                    paths.entry(pid).or_insert(loaded)
                }
            };
            let Some((path, true)) = entry.as_ref() else { continue };
            if let ControlFlow::Break(found) = scan.check(look, id, before, path)? {
                return Ok(found);
            }
        }
    }
    Ok(None)
}

/// The same for a path.
pub fn gone_path(look: &Look, path: &str) -> Result<Option<Reply>> {
    let last = |column: &str| look.view.row::<(ChangeId, String)>(&format!("SELECT c.change, n.path FROM paths p JOIN change_paths c ON c.{column} = p.id JOIN paths n ON n.id = c.path WHERE p.path = ?1 AND c.change <= ?2 ORDER BY c.change DESC LIMIT 1"), (path, look.upto));
    let (moved, touched) = (last("moved_from")?, last("path")?);
    let now = moved.as_ref().filter(|(id, _)| touched.as_ref().is_none_or(|(last, _)| last <= id)).map(|(_, now)| now.clone());
    let Some((id, _)) = moved.into_iter().chain(touched).max_by_key(|(id, _)| *id) else { return Ok(None) };
    Ok(Some(reply! { "gone": change_line(look.view, &look.view.get_change(id)?)?, "now": now, "it_was_in": format!("show {path} --at {}", ChangeId(id.0 - 1)) }))
}

/// Bitmask of ASCII bytes present in an all-ASCII string, for an O(1) edit-distance lower bound.
#[inline]
fn ascii_mask(bytes: &[u8]) -> u128 {
    let mut mask = 0u128;
    for &b in bytes {
        mask |= 1u128 << b;
    }
    mask
}

/// Exact Levenshtein distance if `<= most`, or `None` if `> most`, reusing `row`.
fn bounded_distance<T: Eq>(a: &[T], b: &[T], most: usize, row: &mut Vec<usize>) -> Option<usize> {
    if a.len().abs_diff(b.len()) > most {
        return None;
    }
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[prefix..], &b[prefix..]);
    let suffix = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - suffix], &b[..b.len() - suffix]);
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return Some(m);
    }
    if m == 0 {
        return Some(n);
    }
    if most == 0 {
        return None;
    }
    if most == 1 {
        return (n == 1 && m == 1).then_some(1);
    }
    let inf = most + 1;
    if row.len() <= m {
        row.resize(m + 1, inf);
    }
    for (j, slot) in row.iter_mut().take(m.min(most) + 1).enumerate() {
        *slot = j;
    }
    for (idx, x) in a.iter().enumerate() {
        let i = idx + 1;
        let j_lo = i.saturating_sub(most).max(1);
        let j_hi = (i + most).min(m);
        if j_hi == i + most {
            row[j_hi] = inf;
        }
        let mut corner = row[j_lo - 1];
        row[j_lo - 1] = if j_lo == 1 { i } else { inf };
        let mut row_min = row[j_lo - 1];
        for j in j_lo..=j_hi {
            let above = row[j];
            let left = row[j - 1];
            let cost = (corner + usize::from(*x != b[j - 1])).min(above + 1).min(left + 1);
            row[j] = cost;
            corner = above;
            if cost < row_min {
                row_min = cost;
            }
        }
        if row_min > most {
            return None;
        }
    }
    let d = row[m];
    (d <= most).then_some(d)
}

/// One lowercased query word prepared for `nothing()`.
struct NearWord {
    name: String,
    chars: Vec<char>,
    most: usize,
    is_ascii: bool,
    mask: u128,
}

/// There is nothing. What comes near it?
fn nothing(look: &Look, what: &str) -> Result<Error> {
    if let Some(theirs) = not_landed(look, what)? {
        return Ok(err!("not_found", "\"{}\" is not on trunk yet.", short(what, 80)).status(404).next(theirs));
    }
    // Deduplicate the first 5 words and group by leading char so `index.like` runs once per group.
    let mut groups: Vec<(char, Vec<NearWord>)> = vec![];
    for name in words::names(what).take(5).map(str::to_lowercase) {
        let Some(first) = name.chars().next() else { continue };
        let group = match groups.iter_mut().find(|(c, _)| *c == first) {
            Some((_, group)) => group,
            None => {
                groups.push((first, vec![]));
                &mut groups.last_mut().expect("just pushed").1
            }
        };
        if group.iter().any(|w| w.name == name) {
            continue;
        }
        let is_ascii = name.is_ascii();
        let chars: Vec<char> = name.chars().collect();
        let most = chars.len().div_ceil(4);
        let mask = if is_ascii { ascii_mask(name.as_bytes()) } else { 0 };
        group.push(NearWord { name, chars, most, is_ascii, mask });
    }
    let mut near: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut row: Vec<usize> = vec![];
    let mut other_chars: Vec<char> = vec![];
    let mut first_buf = [0u8; 4];
    for (first, group) in &groups {
        let prefix = words::defines(first.encode_utf8(&mut first_buf));
        for marked in look.index.like(&prefix)? {
            let other = &marked[marked.chars().next().map_or(0, char::len_utf8)..];
            let other_is_ascii = other.is_ascii();
            let mut other_mask: Option<u128> = None;
            let mut has_other_chars = false;
            for q in group {
                if other.starts_with(&q.name) {
                    let tail = &other[q.name.len()..];
                    let dist = if other_is_ascii { tail.len() } else { tail.chars().count() };
                    near.insert((dist, other.to_string()));
                    continue;
                }
                if q.name.len().abs_diff(other.len()) > q.most * 2 {
                    continue;
                }
                let dist = if q.is_ascii && other_is_ascii {
                    if q.name.len().abs_diff(other.len()) > q.most {
                        continue;
                    }
                    let om = *other_mask.get_or_insert_with(|| ascii_mask(other.as_bytes()));
                    let lower = (q.mask & !om).count_ones().max((om & !q.mask).count_ones()) as usize;
                    if lower > q.most {
                        continue;
                    }
                    bounded_distance(q.name.as_bytes(), other.as_bytes(), q.most, &mut row)
                } else {
                    if !has_other_chars {
                        other_chars.clear();
                        other_chars.extend(other.chars());
                        has_other_chars = true;
                    }
                    bounded_distance(&q.chars, &other_chars, q.most, &mut row)
                };
                if let Some(dist) = dist {
                    near.insert((dist, other.to_string()));
                }
            }
        }
    }
    let hint = if near.is_empty() { "Try another word for it. show without anything tells what there is.".into() } else { format!("There is {}.", some(near.into_iter().map(|(_, name)| name), 5)) };
    Ok(err!("not_found", "Nothing here has \"{}\".", short(what, 80)).status(404).next(hint))
}

/// Who is just writing something of this name.
fn not_landed(look: &Look, what: &str) -> Result<Option<String>> {
    let name = what.trim_end_matches("()");
    for w in near::others(look.view, &look.who.name, None)? {
        for file in near::footprint(look.view, &w)?.files.iter().filter(|f| f.path.starts_with(&look.within)) {
            if let Some(c) = file.changes.iter().find(|c| c.name == name || last(&c.name) == name) {
                return Ok(Some(format!("{} is writing it: show {}:{} --at {}", w.agent, file.path, c.name, w.id)));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Project, Tx};
    use crate::talk::distance;
    use knujia_core::objects::{Draft, Edits, FileRef, Kind as ObjKind};
    use knujia_core::time::now;

    // --- Verbatim reference copies of original implementations for differential testing ---

    struct RefWanted {
        words: Vec<RefWord>,
        exact: Option<String>,
    }

    struct RefWord {
        key: String,
        weight: f64,
    }

    fn ref_occurrences<'t>(text: &'t str, small: &'t str, key: &'t str) -> impl Iterator<Item = usize> + 't {
        let key = key.trim_end_matches('*');
        memmem::find_iter(small.as_bytes(), key).filter(move |at| {
            let before = text[..*at].chars().next_back().unwrap_or(' ');
            !before.is_alphanumeric() || text[*at..].starts_with(char::is_uppercase) && before.is_lowercase() || before.is_numeric()
        })
    }

    fn ref_weight(text: &str, wanted: &RefWanted) -> f64 {
        let small = text.to_ascii_lowercase();
        wanted.words.iter().filter(|w| ref_occurrences(text, &small, &w.key).next().is_some()).map(|w| w.weight).sum()
    }

    fn ref_excerpt(text: &str, wanted: &RefWanted, most: usize) -> String {
        let small = text.to_ascii_lowercase();
        let first = wanted.exact.as_ref().and_then(|exact| text.find(exact.as_str())).or_else(|| wanted.words.iter().find_map(|w| ref_occurrences(text, &small, &w.key).next())).unwrap_or(0);
        let start = if text.len() <= most { 0 } else { text.floor_char_boundary(first.saturating_sub(most / 3)) };
        let start = if start == 0 { 0 } else { start + text[start..].find(' ').filter(|gap| start + gap < first).map_or(0, |gap| gap + 1) };
        format!("{}{}", if start > 0 { "…" } else { "" }, one_line(&text[start..], most)).replace('`', "'")
    }

    fn ref_in_file(f: &File, wanted: &RefWanted) -> Option<(f64, Vec<usize>)> {
        let text = f.str();
        let starts: Vec<usize> = std::iter::once(0).chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|at| at + 1)).collect();
        let line = |at: usize| starts.partition_point(|start| *start <= at);
        if let Some(exact) = &wanted.exact {
            let mut lines: Vec<usize> = memmem::find_iter(text.as_bytes(), exact).take(500).map(line).collect();
            lines.dedup();
            return (!lines.is_empty()).then(|| (10.0 + lines.len().min(20) as f64 / 20.0, lines));
        }
        let small = text.to_ascii_lowercase();
        let mut has: BTreeMap<usize, u32> = BTreeMap::new();
        for (i, w) in wanted.words.iter().enumerate() {
            ref_occurrences(&text, &small, &w.key).take(500).for_each(|at| *has.entry(line(at)).or_default() |= 1 << i);
        }
        let sum = |bits: u32| wanted.words.iter().enumerate().filter(|(i, _)| bits >> i & 1 == 1).map(|(_, w)| w.weight).sum::<f64>();
        let in_path = ref_weight(&f.path, wanted);
        let score = |(line, bits): (&usize, &u32)| (sum(has.range(line.saturating_sub(NEAR)..=line + NEAR).fold(0, |all, (_, bits)| all | bits)) + sum(*bits) * 0.3 + in_path * 0.5, *line);
        let best = has.iter().map(score).reduce(|best, next| if next.0 > best.0 + 1e-9 { next } else { best });
        let (score, line) = best.or_else(|| (in_path > 0.0).then_some((in_path * 0.8, 1)))?;
        Some((score, vec![line]))
    }

    fn ref_in_best(versions: &Versions, f: &File, wanted: &RefWanted, score: f64, lines: &[usize]) -> Vec<Hit> {
        let file = f.read(versions);
        let symbols = &file.outline;
        let aside = |is: bool| if is { 0.6 } else { 1.0 };
        let in_path = ref_weight(&f.path, wanted) * 0.4;
        let thing = |s: &Symbol| {
            let name = s.name.rsplit("::").next().unwrap_or_default();
            let (named, said) = (ref_weight(name, wanted), ref_weight(&format!("{name} {}", s.about), wanted));
            let line = format!("{}:{}: `{}` {}", leading(&f.path), s.lines.start(), one_line(&s.signature, 100), one_line(&s.about, 60));
            (said > 0.0).then(|| Hit { score: (said * 1.4 + named * 0.3 + in_path) * aside(is_test(&f.path, &s.name)), place: format!("{} {}", f.path, call(s)), line: line.trim_end().into() })
        };
        let mut hits: Vec<Hit> = if wanted.exact.is_none() { symbols.iter().filter_map(thing).collect() } else { vec![] };
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(3);
        let name = knujia_code::at(symbols, lines[0]).map_or(String::new(), |s| format!(" {}", call(s)));
        let text = f.str();
        let line = text.lines().nth(lines[0] - 1).unwrap_or_default();
        let others = if lines.len() > 1 { format!(" (also {})", some(&lines[1..], 6)) } else { String::new() };
        let place = format!("{}{name}", f.path);
        hits.push(Hit { score: score * aside(is_test(&f.path, name.trim()) || is_import(line)), place, line: format!("{}:{}{name}: `{}`{others}", leading(&f.path), lines[0], ref_excerpt(line, wanted, 100)) });
        hits
    }

    fn ref_gone(look: &Look, what: &str) -> Result<Option<Reply>> {
        let Some(name) = what.trim().trim_end_matches("()").rsplit(['.', ':']).next().filter(|name| name.len() > 3 && name.chars().all(words::is_letter)) else { return Ok(None) };
        let (mut below, mut left) = (look.upto.0 + 1, MOST_BYTES * 16);
        let until = below - BACK;
        while below > until.max(1) {
            let touched: Vec<(ChangeId, String)> = look.view.rows("SELECT c.change, coalesce(m.path, p.path) FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE c.change < ?1 AND c.change >= ?2 ORDER BY c.change DESC", (below, below - 50))?;
            below -= 50;
            for (id, path) in touched {
                let Some(before) = look.view.value::<Hash>("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))? else { continue };
                let Some(file) = find(look.view, before, &path)?.filter(|_| look.is_within(&path)) else { continue };
                let size = look.view.size(file.hash)?;
                if size > MOST_BYTES / 4 {
                    continue;
                }
                if size > left {
                    return Ok(None);
                }
                left -= size;
                let text = shown(look.view, file)?;
                let is_part = |at: Option<&u8>| at.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
                if memmem::find_iter(&text, name).any(|at| !is_part(at.checked_sub(1).and_then(|at| text.get(at))) && !is_part(text.get(at + name.len()))) {
                    let c = look.view.get_change(id)?;
                    return Ok(Some(reply! { "gone": change_line(look.view, &c)?, "it_was_in": format!("{path}: show {path}:{name} --at {}", ChangeId(id.0 - 1)) }));
                }
            }
        }
        Ok(None)
    }

    fn ref_nothing(look: &Look, what: &str) -> Result<Error> {
        let mut near: BTreeSet<(usize, String)> = BTreeSet::new();
        for name in words::names(what).take(5).map(str::to_lowercase) {
            let most = name.chars().count().div_ceil(4);
            for marked in look.index.like(&words::defines(&name.chars().take(1).collect::<String>()))? {
                let other: String = marked.chars().skip(1).collect();
                let is_longer = other.starts_with(&name);
                if is_longer || name.len().abs_diff(other.len()) <= most * 2 && distance(&name, &other) <= most {
                    near.insert((distance(&name, &other), other));
                }
            }
        }
        if let Some(theirs) = not_landed(look, what)? {
            return Ok(err!("not_found", "\"{}\" is not on trunk yet.", short(what, 80)).status(404).next(theirs));
        }
        let hint = if near.is_empty() { "Try another word for it. show without anything tells what there is.".into() } else { format!("There is {}.", some(near.into_iter().map(|(_, name)| name), 5)) };
        Ok(err!("not_found", "Nothing here has \"{}\".", short(what, 80)).status(404).next(hint))
    }

    // --- Shared test helpers ---

    fn make_wanted(words: &[(&str, f64)], exact: Option<&str>) -> (Wanted, RefWanted) {
        let prod = Wanted::new(
            words.iter().map(|(k, w)| Word::new((*k).into(), *w)).collect(),
            exact.map(String::from),
        );
        let reference = RefWanted {
            words: words.iter().map(|(k, w)| RefWord { key: (*k).into(), weight: *w }).collect(),
            exact: exact.map(String::from),
        };
        (prod, reference)
    }

    #[test]
    fn nth_line_bytes_matches_str_lines_across_line_endings_and_invalid_utf8() {
        let cases: &[&[u8]] = &[
            b"",
            b"\n",
            b"\r",
            b"\r\n",
            b"a",
            b"a\n",
            b"a\r",
            b"a\r\n",
            b"a\nb\nc",
            b"a\r\nb\r\nc\r",
            b"a\rb\n\nc\r\n",
            b"gr\xfc\xdfe\r\nsecond\xffline\nbare\r",
        ];
        for &bytes in cases {
            let full = readable(bytes);
            for n in 1..=6 {
                assert_eq!(readable(nth_line_bytes(bytes, n)), full.lines().nth(n - 1).unwrap_or_default(), "bytes={bytes:?} n={n}");
            }
        }
    }

    fn make_file(path: &str, content: &str) -> File {
        let bytes: Arc<[u8]> = content.as_bytes().into();
        File { path: path.into(), hash: Hash::of(&bytes), sealed: false, text: bytes }
    }

    fn make_look<'a>(view: &'a View<'a>, who: &'a Caller, tree: Hash, upto: ChangeId, within: &str) -> Look<'a> {
        Look {
            view,
            index: &view.project.index,
            versions: &view.versions,
            who,
            tree,
            upto,
            at: String::new(),
            within: within.into(),
            lines: None,
            closely: false,
            fresh: OnceCell::from(vec![]),
            trunk: OnceCell::from(tree),
            seen: RefCell::default(),
            heard: RefCell::default(),
            room: Cell::new(ROOM),
            visit: None,
        }
    }

    fn explain(view: &View, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params).unwrap();
        rows.into_iter().map(|(_, _, _, detail)| detail).collect()
    }

    fn add_commit(tx: &Tx, edits: &[(String, Option<(ObjKind, Vec<u8>)>)], summary: &str, at: i64) -> Change {
        let head = tx.head().unwrap();
        let mut draft = Draft::new(&**tx);
        let mapped: Edits = edits
            .iter()
            .map(|(path, content)| {
                let file = content.as_ref().map(|(kind, bytes)| FileRef { kind: *kind, hash: draft.put_blob(bytes.as_slice()) });
                (path.clone(), file)
            })
            .collect();
        let tree = draft.apply(head.tree, &mapped).unwrap().tree;
        tx.put(&tx.pack(draft.new).unwrap()).unwrap();
        tx.add_change(Change { agent: "ann".into(), model: "m".into(), summary: summary.into(), at, ..Change::new(ChangeKind::Land, tree) }).unwrap()
    }

    fn fast_insert_change(tx: &Tx, id: i64, tree: Hash, summary: &str, at: i64, touched: &[(i64, Option<i64>)]) {
        tx.run(
            "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at)
             VALUES (?1, ?2, ?3, 'land', 'ann', 'm', ?4, '', '', '', '{}', ?5)",
            (id, tree, tree, summary, at),
        )
        .unwrap();
        for &(pid, moved_from) in touched {
            tx.run("INSERT OR IGNORE INTO change_paths (path, change, moved_from) VALUES (?1, ?2, ?3)", (pid, id, moved_from)).unwrap();
        }
    }

    fn assert_hits_eq(actual: &[Hit], expected: &[Hit], ctx: &str) {
        assert_eq!(actual.len(), expected.len(), "{ctx}: hit count mismatch");
        for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(a.score.to_bits(), e.score.to_bits(), "{ctx} hit[{i}] score mismatch: {} vs {}", a.score, e.score);
            assert_eq!(a.place, e.place, "{ctx} hit[{i}] place mismatch");
            assert_eq!(a.line, e.line, "{ctx} hit[{i}] line mismatch");
        }
    }

    fn assert_err_eq(actual: &Error, expected: &Error, ctx: &str) {
        assert_eq!(actual.code, expected.code, "{ctx}: code mismatch");
        assert_eq!(actual.status, expected.status, "{ctx}: status mismatch");
        assert_eq!(actual.message, expected.message, "{ctx}: message mismatch");
        assert_eq!(actual.next, expected.next, "{ctx}: next mismatch");
    }

    // --- Differential tests for in_file, in_best, weight, excerpt ---

    #[test]
    fn in_file_and_in_best_match_reference_on_edge_cases() {
        let versions = Versions::default();
        let src = concat!(
            "use std::collections::HashMap;\n",
            "/// Parses incoming search queries with camelCase and über tokens.\n",
            "pub fn parseSearchQuery(input: &str) -> usize {\n",
            "    let httpServer2Name = input.len();\n",
            "    let alpha = 1;\n",
            "    let beta = 2;\n",
            "    let gamma = 3;\n",
            "    let delta = 4;\n",
            "    let epsilon = 5;\n",
            "    // Line 10 is distance 5 from line 5 (inside NEAR=5) and line 11 is distance 6 (outside).\n",
            "    let zeta_target = alpha + beta;\n",
            "    let far_target = 42;\n",
            "    httpServer2Name + zeta_target + far_target\n",
            "}\n",
            "\n",
            "/// Handles exact `backtick` excerpts and very long lines that need careful truncation around the matched word.\n",
            "pub fn handle_excerpt() {\n",
            "    let long = \"prefix padding words before the needle_word appears right in the middle of a very long line with `ticks` and trailing content\";\n",
            "}\n",
            "\n",
            "#[cfg(test)]\n",
            "mod tests {\n",
            "    #[test]\n",
            "    fn parse_search_query_test() {\n",
            "        assert_eq!(super::parseSearchQuery(\"x\"), 46);\n",
            "    }\n",
            "}\n",
        );

        let invalid_utf8 = File {
            path: "src/latin.rs".into(),
            hash: Hash::of(b"gr\xfc\xdfe search\r\npub fn parseSearchQuery() {}\n"),
            sealed: false,
            text: b"gr\xfc\xdfe search\r\npub fn parseSearchQuery() {}\n".as_slice().into(),
        };
        let files = [
            make_file("src/search_engine.rs", src),
            make_file("src/crlf_file.rs", &src.replace('\n', "\r\n")),
            make_file("src/bare_cr.rs", "pub fn alpha() {}\rlet beta = 1;\r"),
            make_file("src/empty.rs", ""),
            make_file("src/path_only_match.rs", "pub fn unrelated() {}\n"),
            make_file("src/unicode_café.rs", "/// Handles café and über requests.\npub fn café_handler() { let aÜ = 1; let büber = 2; }\n"),
            make_file("src/many_hits.rs", &(0..650).map(|i| format!("let hit_word = {i}; // repeat hit_word\n")).collect::<String>()),
            invalid_utf8,
        ];

        let queries: &[(&[(&str, f64)], Option<&str>)] = &[
            (&[("search", 4.2), ("query", 3.1)], None),
            (&[("alpha", 2.0), ("zeta", 5.0)], None),
            (&[("alpha", 2.0), ("far", 5.0)], None),
            (&[("server", 3.5), ("name", 1.2)], None),
            (&[("path", 4.0), ("only", 3.0)], None),
            (&[("hit_word", 2.5)], None),
            (&[("café", 4.5), ("über", 3.8)], None),
            (&[("needle_word", 6.0)], None),
            (&[("import", 2.0), ("hashmap", 3.0)], None),
            (&[("parse", 2.0), ("search", 2.0)], Some("parseSearchQuery")),
            (&[("hit", 2.0)], Some("hit_word")),
            (&[("search", 2.0)], Some("gr\u{fffd}\u{fffd}e")),
            (&[("missing", 3.0)], Some("does_not_exist_anywhere")),
            (&[], None),
        ];

        for f in &files {
            for (qi, &(words, exact)) in queries.iter().enumerate() {
                let (prod_w, ref_w) = make_wanted(words, exact);
                let actual = in_file(f, &prod_w);
                let expected = ref_in_file(f, &ref_w);
                assert_eq!(actual.is_some(), expected.is_some(), "file={} q={qi}: presence mismatch", f.path);
                if let (Some((a_score, a_lines)), Some((e_score, e_lines))) = (actual, expected) {
                    assert_eq!(a_score.to_bits(), e_score.to_bits(), "file={} q={qi}: score mismatch {a_score} vs {e_score}", f.path);
                    assert_eq!(a_lines, e_lines, "file={} q={qi}: lines mismatch", f.path);
                    let a_hits = in_best(&versions, f, &prod_w, a_score, &a_lines);
                    let e_hits = ref_in_best(&versions, f, &ref_w, e_score, &e_lines);
                    assert_hits_eq(&a_hits, &e_hits, &format!("file={} q={qi}", f.path));
                }
            }
        }
    }

    #[test]
    fn in_file_tie_breaking_and_near_window_match_reference() {
        // Explicit 1e-9 tie-breaking: equal scores keep first line, +5e-10 keeps first line, +2e-9 switches.
        let body = concat!(
            "w0\n", // line 1
            "\n\n\n\n\n\n\n\n\n",
            "w1\n", // line 11
            "\n\n\n\n\n\n\n\n\n",
            "w2\n", // line 21
            "\n\n\n\n\n\n\n\n\n",
            "w3\n", // line 31
        );
        let f = make_file("src/ties.rs", body);
        let cases: &[(&[(&str, f64)], usize)] = &[
            (&[("w0", 2.0), ("w1", 2.0)], 1),
            (&[("w0", 2.0), ("w1", 2.0 + 5e-10)], 1),
            (&[("w0", 2.0), ("w1", 2.0 + 2e-9)], 11),
            (&[("w0", 2.0), ("w1", 2.0 + 4e-10), ("w2", 2.0 + 4e-10), ("w3", 2.0 + 1.5e-9)], 31),
        ];
        for (i, &(words, expected_line)) in cases.iter().enumerate() {
            let (prod_w, ref_w) = make_wanted(words, None);
            let actual = in_file(&f, &prod_w).unwrap();
            let expected = ref_in_file(&f, &ref_w).unwrap();
            assert_eq!(actual.0.to_bits(), expected.0.to_bits(), "tie case {i} score");
            assert_eq!(actual.1, expected.1, "tie case {i} lines");
            assert_eq!(actual.1, vec![expected_line], "tie case {i} expected line");
        }

        // Exact NEAR = 5 boundary: gap 5 boosts, gap 6 does not.
        for gap in 1..=8 {
            let mut text = String::from("anchor\n");
            for _ in 1..gap {
                text.push_str("filler\n");
            }
            text.push_str("partner\n");
            let file = make_file("src/near.rs", &text);
            let (prod_w, ref_w) = make_wanted(&[("anchor", 3.0), ("partner", 4.0)], None);
            let actual = in_file(&file, &prod_w).unwrap();
            let expected = ref_in_file(&file, &ref_w).unwrap();
            assert_eq!(actual.0.to_bits(), expected.0.to_bits(), "near gap={gap}");
            assert_eq!(actual.1, expected.1, "near gap={gap}");
        }
    }

    #[test]
    fn in_file_and_in_best_match_reference_on_random_inputs() {
        let seed: u64 = 0x5EA8_C401_F11E_BEEF;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let vocab = [
            "alpha", "beta", "gamma", "delta", "search", "index", "cache", "tree", "blob", "merge", "split", "token",
            "café", "über", "CamelWord", "http2Server", "snake_case", "item", "node", "path",
        ];
        let versions = Versions::default();

        for case in 0..120 {
            let n_lines = (next_u64() % 80) as usize + 1;
            let mut content = String::new();
            for line_no in 0..n_lines {
                if line_no % 9 == 0 {
                    let sym = vocab[(next_u64() as usize) % vocab.len()];
                    let doc = vocab[(next_u64() as usize) % vocab.len()];
                    content.push_str(&format!("/// Does {doc} work.\npub fn fn_{sym}_{line_no}() {{\n"));
                } else {
                    let n_tok = (next_u64() % 6) as usize;
                    for t in 0..n_tok {
                        if t > 0 {
                            content.push(if next_u64() % 3 == 0 { '_' } else { ' ' });
                        }
                        content.push_str(vocab[(next_u64() as usize) % vocab.len()]);
                    }
                    content.push_str(if next_u64() % 5 == 0 { "\r\n" } else { "\n" });
                }
            }
            let path = format!("src/{}_{}.rs", vocab[(next_u64() as usize) % vocab.len()], case);
            let file = make_file(&path, &content);

            let n_words = ((next_u64() % 6) + 1) as usize;
            let mut words = Vec::with_capacity(n_words);
            for _ in 0..n_words {
                let raw = vocab[(next_u64() as usize) % vocab.len()].to_ascii_lowercase();
                let key = if next_u64() % 4 == 0 { format!("{raw}*") } else { raw };
                let weight = 0.2 + ((next_u64() % 800) as f64) / 100.0;
                words.push((key, weight));
            }
            let exact = (next_u64() % 4 == 0).then(|| vocab[(next_u64() as usize) % vocab.len()].to_string());
            let refs: Vec<(&str, f64)> = words.iter().map(|(k, w)| (k.as_str(), *w)).collect();
            let (prod_w, ref_w) = make_wanted(&refs, exact.as_deref());

            let actual = in_file(&file, &prod_w);
            let expected = ref_in_file(&file, &ref_w);
            assert_eq!(actual.is_some(), expected.is_some(), "seed={seed:#x} case={case}: in_file presence");
            if let (Some((as_, al)), Some((es, el))) = (actual, expected) {
                assert_eq!(as_.to_bits(), es.to_bits(), "seed={seed:#x} case={case}: in_file score");
                assert_eq!(al, el, "seed={seed:#x} case={case}: in_file lines");
                let ah = in_best(&versions, &file, &prod_w, as_, &al);
                let eh = ref_in_best(&versions, &file, &ref_w, es, &el);
                assert_hits_eq(&ah, &eh, &format!("seed={seed:#x} case={case}"));
            }
        }
    }

    // --- Differential tests for gone() ---

    #[test]
    fn gone_matches_reference_across_paths_renames_sealed_and_budget() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let base_time = now() - 10_000;

        project
            .write(|tx| {
                // C2: initial files including sealed file and files in sub/ and sub0/ and pkg (file-turned-dir).
                add_commit(
                    tx,
                    &[
                        ("src/target.rs".into(), Some((ObjKind::File, b"pub fn old_target_sym() {}\npub fn keep_me() {}\n".to_vec()))),
                        ("src/sub/a.rs".into(), Some((ObjKind::File, b"pub fn dir_both_sym() {}\npub fn sub_only_sym() {}\n".to_vec()))),
                        ("src/sub/b.rs".into(), Some((ObjKind::File, b"pub fn dir_both_sym() {}\n".to_vec()))),
                        ("src/sub0/trap.rs".into(), Some((ObjKind::File, b"pub fn sub0_sym() {}\n".to_vec()))),
                        ("src/rename_from.rs".into(), Some((ObjKind::File, b"pub fn moved_sym() {}\n".to_vec()))),
                        ("src/swap_a.rs".into(), Some((ObjKind::File, b"pub fn swap_a_sym() {}\n".to_vec()))),
                        ("src/swap_b.rs".into(), Some((ObjKind::File, b"pub fn swap_b_sym() {}\n".to_vec()))),
                        ("pkg".into(), Some((ObjKind::File, b"pub fn pkg_file_sym() {}\n".to_vec()))),
                        ("secrets.env".into(), Some((ObjKind::Sealed, b"OPEN_NAME=1\nSECRET_KEY=sealed:00000000000000000000000000000000:00\n".to_vec()))),
                        ("plain_same.env".into(), Some((ObjKind::File, b"OPEN_NAME=1\nSECRET_KEY=sealed:00000000000000000000000000000000:00\n".to_vec()))),
                    ],
                    "Seed initial files",
                    base_time,
                );
                // C3: remove old_target_sym from src/target.rs; remove dir_both_sym from both src/sub/a.rs and src/sub/b.rs.
                add_commit(
                    tx,
                    &[
                        ("src/target.rs".into(), Some((ObjKind::File, b"pub fn keep_me() {}\n".to_vec()))),
                        ("src/sub/a.rs".into(), Some((ObjKind::File, b"pub fn sub_only_sym() {}\n".to_vec()))),
                        ("src/sub/b.rs".into(), Some((ObjKind::File, b"pub fn other_b() {}\n".to_vec()))),
                    ],
                    "Remove target and dir_both",
                    base_time + 1000,
                );
                // C4: rename src/rename_from.rs -> src/rename_to.rs while dropping moved_sym, and swap swap_a/swap_b.
                add_commit(
                    tx,
                    &[
                        ("src/rename_from.rs".into(), None),
                        ("src/rename_to.rs".into(), Some((ObjKind::File, b"pub fn moved_sym_gone() {}\n".to_vec()))),
                        ("src/swap_a.rs".into(), Some((ObjKind::File, b"pub fn swap_b_sym() {}\n".to_vec()))),
                        ("src/swap_b.rs".into(), Some((ObjKind::File, b"pub fn swap_a_sym() {}\n".to_vec()))),
                    ],
                    "Rename and swap",
                    base_time + 2000,
                );
                // C5: convert pkg from file to directory, remove sub_only_sym and sub0_sym, remove sealed + plain_same.
                add_commit(
                    tx,
                    &[
                        ("pkg".into(), None),
                        ("pkg/mod.rs".into(), Some((ObjKind::File, b"pub fn pkg_dir_sym() {}\n".to_vec()))),
                        ("src/sub/a.rs".into(), Some((ObjKind::File, b"pub fn empty_now() {}\n".to_vec()))),
                        ("src/sub0/trap.rs".into(), Some((ObjKind::File, b"pub fn empty0() {}\n".to_vec()))),
                        ("secrets.env".into(), None),
                        ("plain_same.env".into(), None),
                    ],
                    "File to dir and sealed removal",
                    base_time + 3000,
                );
                // C6: remove pkg/mod.rs symbol.
                add_commit(
                    tx,
                    &[("pkg/mod.rs".into(), Some((ObjKind::File, b"pub fn empty_pkg() {}\n".to_vec())))],
                    "Clean pkg/mod.rs",
                    base_time + 4000,
                );
                Ok(())
            })
            .unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        project
            .read(|view| {
                let head = view.head()?;
                let withins = [
                    "",
                    "src/target.rs",
                    "src/sub",
                    "src/sub/a.rs",
                    "src/sub/b.rs",
                    "src/sub0",
                    "src/rename_from.rs",
                    "src/rename_to.rs",
                    "src/swap_a.rs",
                    "src/swap_b.rs",
                    "pkg",
                    "pkg/mod.rs",
                    "secrets.env",
                    "plain_same.env",
                    "does/not/exist.rs",
                ];
                let whats = [
                    "old_target_sym",
                    "old_target_sym()",
                    "crate::old_target_sym",
                    "dir_both_sym",
                    "sub_only_sym",
                    "sub0_sym",
                    "moved_sym",
                    "swap_a_sym",
                    "swap_b_sym",
                    "pkg_file_sym",
                    "pkg_dir_sym",
                    "OPEN_NAME",
                    "SECRET_KEY",
                    "sealed",
                    "never_existed_sym",
                    "ab", // too short (len <= 3)
                ];
                for within in withins {
                    let look = make_look(view, &who, head.tree, head.id, within);
                    for what in whats {
                        let actual = gone(&look, what)?;
                        let expected = ref_gone(&look, what)?;
                        assert_eq!(actual, expected, "gone mismatch for within={within:?} what={what:?}");
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn gone_budget_oversized_and_back_limit_match_reference() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let base_time = now() - 50_000;

        // Budget is MOST_BYTES * 16 = 32 MiB; max single file scanned is MOST_BYTES / 4 = 512 KiB.
        // Use 400 KiB blobs: 82 scans = 32.8 MiB > 32 MiB budget!
        let big_chunk = "x".repeat(400 * 1024);
        let blob_a = format!("{big_chunk}\npub fn filler_a() {{}}\n").into_bytes();
        let blob_b = format!("{big_chunk}\npub fn filler_b() {{}}\n").into_bytes();
        let oversized = vec![b'z'; (MOST_BYTES / 4) as usize + 1024];
        let target_blob = b"pub fn deep_hidden_sym() {}\n".to_vec();

        project
            .write(|tx| {
                // C2: plant deep_hidden_sym and oversized file.
                add_commit(
                    tx,
                    &[
                        ("src/deep.rs".into(), Some((ObjKind::File, target_blob.clone()))),
                        ("src/huge.rs".into(), Some((ObjKind::File, oversized.clone()))),
                        ("src/pad.rs".into(), Some((ObjKind::File, blob_a.clone()))),
                    ],
                    "Plant deep symbol",
                    base_time,
                );
                // C3: delete deep_hidden_sym and modify huge.rs (oversized should be skipped, NOT drain budget).
                add_commit(
                    tx,
                    &[
                        ("src/deep.rs".into(), Some((ObjKind::File, b"pub fn gone_now() {}\n".to_vec()))),
                        ("src/huge.rs".into(), Some((ObjKind::File, b"small\n".to_vec()))),
                    ],
                    "Delete deep symbol",
                    base_time + 1,
                );
                // C4..=C90: toggle pad.rs between identical 400 KiB blobs A and B (repeated blobs!).
                let mut draft = Draft::new(&**tx);
                let h_a = draft.put_blob(blob_a.as_slice());
                let h_b = draft.put_blob(blob_b.as_slice());
                let c3_tree = tx.head()?.tree;
                let mut edits_a = Edits::new();
                edits_a.insert("src/pad.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_a }));
                let tree_a = draft.apply(c3_tree, &edits_a)?.tree;
                let mut edits_b = Edits::new();
                edits_b.insert("src/pad.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_b }));
                let tree_b = draft.apply(c3_tree, &edits_b)?.tree;
                tx.put(&tx.pack(draft.new)?)?;

                let pad_pid = tx.path_id("src/pad.rs")?;
                for id in 4..=90i64 {
                    let tree = if id % 2 == 0 { tree_b } else { tree_a };
                    fast_insert_change(tx, id, tree, &format!("Toggle {id}"), base_time + id, &[(pad_pid, None)]);
                }
                Ok(())
            })
            .unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        project
            .read(|view| {
                // At C80 (~76 * 400 KiB = 30.4 MiB < 32 MiB): deep_hidden_sym IS found unfiltered.
                // At C90 (~86 * 400 KiB = 34.4 MiB > 32 MiB): unfiltered hits budget cutoff (None!),
                // while --path src/deep.rs still finds it immediately!
                for upto in [ChangeId(5), ChangeId(80), ChangeId(85), ChangeId(90)] {
                    let tree = view.get_change(upto)?.tree;
                    for within in ["", "src", "src/deep.rs", "src/pad.rs"] {
                        let look = make_look(view, &who, tree, upto, within);
                        for what in ["deep_hidden_sym", "filler_a", "never_there"] {
                            let actual = gone(&look, what)?;
                            let expected = ref_gone(&look, what)?;
                            assert_eq!(actual, expected, "upto={upto} within={within:?} what={what:?}");
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn gone_back_window_boundary_matches_reference() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let base_time = now() - 20_000;

        project
            .write(|tx| {
                let c2 = add_commit(tx, &[("src/old.rs".into(), Some((ObjKind::File, b"pub fn ancient_sym() {}\n".to_vec())))], "Add ancient", base_time);
                let c3 = add_commit(tx, &[("src/old.rs".into(), Some((ObjKind::File, b"pub fn replaced() {}\n".to_vec())))], "Drop ancient", base_time + 1);
                let _ = c2;
                let dummy_pid = tx.path_id("src/dummy.rs")?;
                // Add commits 4..=1010 touching src/dummy.rs (not in tree, just changes).
                for id in 4..=1010i64 {
                    fast_insert_change(tx, id, c3.tree, &format!("Noise {id}"), base_time + id, &[(dummy_pid, None)]);
                }
                Ok(())
            })
            .unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        project
            .read(|view| {
                // C3 dropped ancient_sym. BACK = 1000:
                // At upto = C1002: below = 1003, until = 3 -> C3 IS in [3, 1003) -> FOUND.
                // At upto = C1003: below = 1004, until = 4 -> C3 is NOT in [4, 1004) -> None.
                for upto in [ChangeId(1001), ChangeId(1002), ChangeId(1003), ChangeId(1004)] {
                    let tree = view.get_change(upto)?.tree;
                    for within in ["", "src", "src/old.rs"] {
                        let look = make_look(view, &who, tree, upto, within);
                        let actual = gone(&look, "ancient_sym")?;
                        let expected = ref_gone(&look, "ancient_sym")?;
                        assert_eq!(actual, expected, "BACK boundary upto={upto} within={within:?}");
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn gone_matches_reference_on_random_history() {
        let seed: u64 = 0x90AE_4157_0870_0003;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let base_time = now() - 10_000;
        let paths = [
            "src/a.rs",
            "src/b.rs",
            "src/sub/c.rs",
            "src/sub/d.rs",
            "src/sub0/e.rs",
            "docs/f.md",
            "secrets.env",
        ];
        let syms = ["alpha_fn", "beta_fn", "gamma_fn", "delta_fn", "epsil_fn", "OPEN_VAR"];

        project
            .write(|tx| {
                let mut current: BTreeMap<String, (ObjKind, Vec<u8>)> = BTreeMap::new();
                for step in 0..45i64 {
                    let mut edits = Vec::new();
                    let n_ops = (next_u64() % 3) + 1;
                    for _ in 0..n_ops {
                        let p = paths[(next_u64() as usize) % paths.len()].to_string();
                        match next_u64() % 5 {
                            0 if current.contains_key(&p) => {
                                current.remove(&p);
                                edits.push((p, None));
                            }
                            1 => {
                                // Rename an existing non-env file to another slot.
                                let dst = paths[(next_u64() as usize) % (paths.len() - 1)].to_string();
                                if p != dst && p != "secrets.env" && let Some(val) = current.remove(&p) {
                                    current.insert(dst.clone(), val.clone());
                                    edits.push((p, None));
                                    edits.push((dst, Some(val)));
                                }
                            }
                            _ => {
                                let kind = if p == "secrets.env" { ObjKind::Sealed } else { ObjKind::File };
                                let s1 = syms[(next_u64() as usize) % syms.len()];
                                let s2 = syms[(next_u64() as usize) % syms.len()];
                                let content = if kind == ObjKind::Sealed {
                                    format!("{s1}=1\nSECRET=sealed:00000000000000000000000000000000:00\n").into_bytes()
                                } else {
                                    format!("pub fn {s1}() {{}}\npub fn {s2}() {{}}\n").into_bytes()
                                };
                                current.insert(p.clone(), (kind, content.clone()));
                                edits.push((p, Some((kind, content))));
                            }
                        }
                    }
                    if !edits.is_empty() {
                        add_commit(tx, &edits, &format!("Step {step}"), base_time + step * 10);
                    }
                }
                Ok(())
            })
            .unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        let withins = ["", "src", "src/a.rs", "src/b.rs", "src/sub", "src/sub/c.rs", "src/sub0", "secrets.env", "missing.rs"];
        project
            .read(|view| {
                let head = view.head()?;
                for upto_raw in [head.id.0, (head.id.0 / 2).max(1)] {
                    let upto = ChangeId(upto_raw);
                    let tree = view.get_change(upto)?.tree;
                    for within in withins {
                        let look = make_look(view, &who, tree, upto, within);
                        for sym in syms.iter().chain(&["never_seen_sym"]) {
                            let actual = gone(&look, sym)?;
                            let expected = ref_gone(&look, sym)?;
                            assert_eq!(actual, expected, "seed={seed:#x} upto={upto} within={within:?} sym={sym:?}");
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    // --- Differential tests for nothing() ---

    #[test]
    fn prefix_distance_identity_holds_for_ascii_and_unicode() {
        let pairs = [
            ("search", "search"),
            ("search", "search_index"),
            ("s", "schedule_worker_00001"),
            ("café", "café_au_lait"),
            ("über", "überraschung"),
            ("αβ", "αβγδε"),
            ("a", "a🦀🔥"),
            ("", "anything_🦀"),
        ];
        for (prefix, full) in pairs {
            assert!(full.starts_with(prefix));
            let expected = distance(prefix, full);
            let tail = &full[prefix.len()..];
            let fast = if tail.is_ascii() { tail.len() } else { tail.chars().count() };
            assert_eq!(fast, expected, "prefix={prefix:?} full={full:?}");
        }
    }

    #[test]
    fn bounded_distance_and_ascii_mask_match_talk_distance() {
        let seed: u64 = 0xB0AD_ED17_5EED_0009;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let ascii_chars = b"abcdef_01";
        let uni_chars = ['a', 'b', 'é', 'ü', 'α', '🦀'];
        let mut row = vec![];

        for step in 0..2000 {
            let ascii = step < 1200;
            let len_a = (next_u64() % 18) as usize;
            let len_b = (next_u64() % 18) as usize;
            let (a, b): (String, String) = if ascii {
                (
                    (0..len_a).map(|_| ascii_chars[(next_u64() as usize) % ascii_chars.len()] as char).collect(),
                    (0..len_b).map(|_| ascii_chars[(next_u64() as usize) % ascii_chars.len()] as char).collect(),
                )
            } else {
                (
                    (0..len_a).map(|_| uni_chars[(next_u64() as usize) % uni_chars.len()]).collect(),
                    (0..len_b).map(|_| uni_chars[(next_u64() as usize) % uni_chars.len()]).collect(),
                )
            };
            let exact = distance(&a, &b);
            if ascii {
                let (ma, mb) = (ascii_mask(a.as_bytes()), ascii_mask(b.as_bytes()));
                let lower = (ma & !mb).count_ones().max((mb & !ma).count_ones()) as usize;
                assert!(lower <= exact, "seed={seed:#x} step={step}: mask lower {lower} > exact {exact} for {a:?} vs {b:?}");
            }
            let ac: Vec<char> = a.chars().collect();
            let bc: Vec<char> = b.chars().collect();
            for most in 0..=6 {
                let expected = (exact <= most).then_some(exact);
                let got = if ascii {
                    bounded_distance(a.as_bytes(), b.as_bytes(), most, &mut row)
                } else {
                    bounded_distance(&ac, &bc, most, &mut row)
                };
                assert_eq!(got, expected, "seed={seed:#x} step={step} most={most}: {a:?} vs {b:?} (exact={exact})");
            }
        }
    }

    #[test]
    fn nothing_matches_reference_for_ascii_unicode_prefixes_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let mut rust_code = String::new();
        // Many symbols starting with 's' (to exercise `some(..., 5)` count parity with > 5 hits).
        for i in 0..25 {
            rust_code.push_str(&format!("pub fn search_{i:02}() {{}}\n"));
        }
        for name in [
            "search",
            "searchable",
            "search_engine_very_long_prefix_match_name",
            "schedule",
            "scheduler",
            "serch_helper",
            "serial_port",
            "server_socket",
            "simple",
            "sample",
            "sample_extended_suffix",
            "café_latte",
            "café_mocha",
            "café_espresso",
            "über_fast",
            "über_slow",
            "über_extra_long_identifier_suffix",
            "αβγδ_one",
            "αβγδ_two",
            "αβγ_short",
            "zeta",
        ] {
            rust_code.push_str(&format!("pub fn {name}() {{}}\n"));
        }

        project
            .write(|tx| {
                add_commit(tx, &[("src/lib.rs".into(), Some((ObjKind::File, rust_code.into_bytes())))], "Seed symbols", now());
                Ok(())
            })
            .unwrap();
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        let queries = [
            "serch",
            "search_",
            "serch schedul smple",
            "serch serch serch", // duplicate words
            "serch schedul seril servr smple extra_sixth_word", // > 5 words, all starting with 's'
            "café",
            "cafe_latte",
            "café_lat",
            "über",
            "über_fst",
            "αβγδ",
            "αβγ",
            "totally_unknown_xyz",
            "z",
            "zeta_missing",
        ];

        project
            .read(|view| {
                let head = view.head()?;
                let look = make_look(view, &who, head.tree, head.id, "");
                for what in queries {
                    let actual = nothing(&look, what)?;
                    let expected = ref_nothing(&look, what)?;
                    assert_err_eq(&actual, &expected, &format!("nothing({what:?})"));
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn nothing_matches_reference_on_random_ascii_and_unicode_symbols() {
        let seed: u64 = 0xD157_A4CE_5EED_0007;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let ascii_alpha = b"abcdefgh_";
        let unicode_alpha = ['a', 'b', 'é', 'ü', 'α', 'β', '_'];

        let mut code = String::new();
        let mut symbols = Vec::new();
        for i in 0..400 {
            let mut s = String::new();
            let unicode = i % 4 == 0;
            s.push(if unicode { 'é' } else { 'a' });
            let len = (next_u64() % 10) as usize + 2;
            for _ in 0..len {
                if unicode {
                    s.push(unicode_alpha[(next_u64() as usize) % unicode_alpha.len()]);
                } else {
                    s.push(ascii_alpha[(next_u64() as usize) % ascii_alpha.len()] as char);
                }
            }
            s.push('z');
            code.push_str(&format!("pub fn {s}() {{}}\n"));
            symbols.push(s);
        }

        project
            .write(|tx| {
                add_commit(tx, &[("src/rand.rs".into(), Some((ObjKind::File, code.into_bytes())))], "Seed rand", now());
                Ok(())
            })
            .unwrap();
        project.index.catch_up(&project, Duration::from_secs(10)).unwrap();

        let who = Caller { name: "ann".into(), ..Caller::default() };
        project
            .read(|view| {
                let head = view.head()?;
                let look = make_look(view, &who, head.tree, head.id, "");
                for step in 0..100 {
                    let mut query_words = Vec::new();
                    let nw = (next_u64() % 5) as usize + 1;
                    for _ in 0..nw {
                        let base = &symbols[(next_u64() as usize) % symbols.len()];
                        let mut chars: Vec<char> = base.chars().collect();
                        match next_u64() % 4 {
                            0 if chars.len() > 2 => {
                                // Mutate one char
                                let idx = 1 + ((next_u64() as usize) % (chars.len() - 1));
                                chars[idx] = if chars[0] == 'é' { 'ü' } else { 'q' };
                            }
                            1 if chars.len() > 3 => {
                                // Truncate to prefix
                                let new_len = 2 + ((next_u64() as usize) % (chars.len() - 2));
                                chars.truncate(new_len);
                            }
                            2 => {
                                // Insert one char
                                let idx = 1 + ((next_u64() as usize) % chars.len());
                                chars.insert(idx, 'x');
                            }
                            _ => {
                                // Delete one char
                                if chars.len() > 2 {
                                    let idx = 1 + ((next_u64() as usize) % (chars.len() - 1));
                                    chars.remove(idx);
                                }
                            }
                        }
                        query_words.push(chars.into_iter().collect::<String>());
                    }
                    let what = query_words.join(" ");
                    let actual = nothing(&look, &what)?;
                    let expected = ref_nothing(&look, &what)?;
                    assert_err_eq(&actual, &expected, &format!("seed={seed:#x} step={step} what={what:?}"));
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn gone_query_plans_use_indexes_without_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let verify = |project: &Project, phase: &str| {
            project
                .read(|view| {
                    let sub = explain(view, GONE_SUBPATHS_SQL, ("src/", "src0", (GONE_DIR_PATHS + 1) as i64));
                    assert!(sub.iter().any(|l| l.contains("SEARCH paths USING COVERING INDEX sqlite_autoindex_paths_1")), "{phase} subpaths: {sub:?}");
                    assert!(sub.iter().all(|l| !l.contains("SCAN ")), "{phase} subpaths scan: {sub:?}");

                    let exact_path = explain(view, GONE_EXACT_PATH_SQL, ("src/target.rs",));
                    assert!(exact_path.iter().any(|l| l.contains("SEARCH paths USING COVERING INDEX sqlite_autoindex_paths_1")), "{phase} exact_path: {exact_path:?}");
                    assert!(exact_path.iter().all(|l| !l.contains("SCAN ")), "{phase} exact_path scan: {exact_path:?}");

                    let exact_file = explain(view, GONE_EXACT_FILE_SQL, ("src/target.rs", 1001_i64, 1_i64));
                    assert!(exact_file.iter().any(|l| l.contains("SEARCH p USING COVERING INDEX sqlite_autoindex_paths_1")), "{phase} exact_file paths p: {exact_file:?}");
                    assert!(exact_file.iter().any(|l| l.contains("SEARCH m USING COVERING INDEX sqlite_autoindex_paths_1")), "{phase} exact_file paths m: {exact_file:?}");
                    assert!(exact_file.iter().any(|l| l.contains("SEARCH c USING PRIMARY KEY (path=? AND change>? AND change<?)")), "{phase} exact_file PK: {exact_file:?}");
                    assert!(exact_file.iter().any(|l| l.contains("SEARCH c USING COVERING INDEX change_paths_moved (moved_from=? AND change>? AND change<?)")), "{phase} exact_file moved: {exact_file:?}");
                    assert!(exact_file.iter().all(|l| !l.contains("SCAN ") && !l.contains("TEMP B-TREE")), "{phase} exact_file scan/sort: {exact_file:?}");

                    let direct = explain(view, GONE_PATH_DIRECT_SQL, (1_i64, 1001_i64, 1_i64));
                    assert!(direct.iter().any(|l| l.contains("SEARCH change_paths USING PRIMARY KEY (path=? AND change>? AND change<?)")), "{phase} direct: {direct:?}");
                    assert!(direct.iter().all(|l| !l.contains("SCAN ")), "{phase} direct scan: {direct:?}");

                    let moved = explain(view, GONE_PATH_MOVED_SQL, (1_i64, 1001_i64, 1_i64));
                    assert!(moved.iter().any(|l| l.contains("SEARCH change_paths USING COVERING INDEX change_paths_moved (moved_from=? AND change>? AND change<?)")), "{phase} moved: {moved:?}");
                    assert!(moved.iter().all(|l| !l.contains("SCAN ")), "{phase} moved scan: {moved:?}");

                    let batch = explain(view, GONE_BATCH_SQL, (1001_i64, 951_i64));
                    assert!(batch.iter().any(|l| l.contains("SEARCH c USING INDEX change_paths_change (change>? AND change<?)")), "{phase} batch: {batch:?}");
                    assert!(batch.iter().any(|l| l.contains("SEARCH prev USING INTEGER PRIMARY KEY (rowid=?)")), "{phase} batch prev: {batch:?}");
                    assert!(batch.iter().all(|l| !l.contains("SCAN ") && !l.contains("TEMP B-TREE")), "{phase} batch scan/sort: {batch:?}");
                    Ok(())
                })
                .unwrap();
        };

        verify(&project, "empty_db");

        // Also verify query plans remain optimal after populating data and running ANALYZE.
        project
            .write(|tx| {
                let target_pid = tx.path_id("src/target.rs")?;
                let old_pid = tx.path_id("src/old.rs")?;
                let other_pids: Vec<i64> = (0..100).map(|i| tx.path_id(&format!("src/f{i:03}.rs")).unwrap()).collect();
                for id in 2..=1001i64 {
                    let mut touched: Vec<(i64, Option<i64>)> = (0..10).map(|k| (other_pids[(id as usize + k) % other_pids.len()], None)).collect();
                    if id == 500 {
                        touched.push((target_pid, Some(old_pid)));
                    } else if id % 200 == 0 {
                        touched.push((target_pid, None));
                    }
                    fast_insert_change(tx, id, *EMPTY_TREE, &format!("C{id}"), now() + id, &touched);
                }
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();

        verify(&project, "post_analyze");
    }

    /// Reproducible `--release` benchmark for `gone`, `nothing`, `in_file`, and `in_best`.
    /// Run with: `cargo test -p knujia-hub --release --lib show::search::tests::bench_show_search -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_show_search() {
        let median = |mut times: Vec<Duration>| -> Duration {
            times.sort();
            times[times.len() / 2]
        };
        let who = Caller { name: "ann".into(), ..Caller::default() };

        // --- Benchmarks 1 & 2: 1,000 commits, 20 files/commit, exact-file & dir-within gone() ---
        {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("b_gone_1000", &dir.path().join("p.db")).unwrap();
            let base_time = now() - 100_000;
            let body_other: Vec<u8> = (0..100).map(|i| format!("pub fn other_helper_{i}(x: usize) -> usize {{ x + {i} }}\n")).collect::<String>().into_bytes();
            let body_target_with: Vec<u8> = format!("pub fn vanished_target_fn() {{}}\n{}", String::from_utf8_lossy(&body_other)).into_bytes();
            let body_target_v2: Vec<u8> = format!("pub fn kept_target_fn_v2() {{}}\n{}", String::from_utf8_lossy(&body_other)).into_bytes();
            let body_target_v3: Vec<u8> = format!("pub fn kept_target_fn_v3() {{}}\n{}", String::from_utf8_lossy(&body_other)).into_bytes();
            let body_sub_with: Vec<u8> = format!("pub fn vanished_sub_fn() {{}}\n{}", String::from_utf8_lossy(&body_other)).into_bytes();

            project
                .write(|tx| {
                    let mut draft = Draft::new(&**tx);
                    let h_other = draft.put_blob(body_other.as_slice());
                    let h_target_with = draft.put_blob(body_target_with.as_slice());
                    let h_target_v2 = draft.put_blob(body_target_v2.as_slice());
                    let h_target_v3 = draft.put_blob(body_target_v3.as_slice());
                    let h_sub_with = draft.put_blob(body_sub_with.as_slice());

                    let mut init_edits = Edits::new();
                    init_edits.insert("src/target.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_target_with }));
                    for i in 0..20 {
                        init_edits.insert(format!("src/sub/s{i:02}.rs"), Some(FileRef { kind: ObjKind::File, hash: if i == 0 { h_sub_with } else { h_other } }));
                    }
                    for i in 0..200 {
                        init_edits.insert(format!("src/other/f{i:03}.rs"), Some(FileRef { kind: ObjKind::File, hash: h_other }));
                    }
                    let tree_with = draft.apply(*EMPTY_TREE, &init_edits)?.tree;

                    let mut edits_removed = Edits::new();
                    edits_removed.insert("src/target.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_target_v2 }));
                    edits_removed.insert("src/sub/s00.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_other }));
                    let tree_removed = draft.apply(tree_with, &edits_removed)?.tree;

                    let mut edits_recent = Edits::new();
                    edits_recent.insert("src/target.rs".into(), Some(FileRef { kind: ObjKind::File, hash: h_target_v3 }));
                    let tree_recent = draft.apply(tree_removed, &edits_recent)?.tree;

                    tx.put(&tx.pack(draft.new)?)?;

                    let target_pid = tx.path_id("src/target.rs")?;
                    let sub_pids: Vec<i64> = (0..20).map(|i| tx.path_id(&format!("src/sub/s{i:02}.rs")).unwrap()).collect();
                    let other_pids: Vec<i64> = (0..200).map(|i| tx.path_id(&format!("src/other/f{i:03}.rs")).unwrap()).collect();

                    // C2: initial tree with both symbols.
                    fast_insert_change(tx, 2, tree_with, "Initial", base_time + 2, &[(target_pid, None), (sub_pids[0], None)]);
                    // C3..=C49: noise commits before removal.
                    for id in 3..=49i64 {
                        let touched: Vec<(i64, Option<i64>)> = (0..20).map(|k| (other_pids[(id as usize * 7 + k * 13) % other_pids.len()], None)).collect();
                        fast_insert_change(tx, id, tree_with, &format!("Change {id}"), base_time + id, &touched);
                    }
                    // C50: removes vanished_target_fn from src/target.rs and vanished_sub_fn from src/sub/s00.rs.
                    let mut c50_touched: Vec<(i64, Option<i64>)> = (0..18).map(|k| (other_pids[k], None)).collect();
                    c50_touched.push((target_pid, None));
                    c50_touched.push((sub_pids[0], None));
                    fast_insert_change(tx, 50, tree_removed, "Remove vanished symbols", base_time + 50, &c50_touched);

                    // C51..=C1001: 20 files/commit; src/target.rs modified 2 commits back (C999) without target symbol;
                    // src/sub gets occasional touches (~1 every 50 commits).
                    for id in 51..=1001i64 {
                        let mut touched: Vec<(i64, Option<i64>)> = (0..20).map(|k| (other_pids[(id as usize * 11 + k * 17) % other_pids.len()], None)).collect();
                        if id == 999 {
                            touched[0] = (target_pid, None);
                        } else if id % 50 == 0 {
                            touched[0] = (sub_pids[(id as usize / 50) % sub_pids.len()], None);
                        }
                        let tree = if id >= 999 { tree_recent } else { tree_removed };
                        fast_insert_change(tx, id, tree, &format!("Change {id}"), base_time + id, &touched);
                    }
                    Ok(())
                })
                .unwrap();

            project
                .read(|view| {
                    let head = view.head()?;

                    // 1. gone_exact_file_1000_commits
                    let look_exact = make_look(view, &who, head.tree, head.id, "src/target.rs");
                    let _ = gone(&look_exact, "vanished_target_fn")?;
                    let mut times = Vec::with_capacity(5);
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let res = gone(&look_exact, "vanished_target_fn")?;
                        times.push(t0.elapsed());
                        assert!(res.is_some());
                    }
                    eprintln!("BENCH_MEDIAN {:<42} {:>10?} (runs: {:?})", "gone_exact_file_1000_commits", median(times.clone()), times);

                    // 2. gone_dir_within_1000_commits
                    let look_dir = make_look(view, &who, head.tree, head.id, "src/sub");
                    let _ = gone(&look_dir, "vanished_sub_fn")?;
                    let mut times = Vec::with_capacity(5);
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let res = gone(&look_dir, "vanished_sub_fn")?;
                        times.push(t0.elapsed());
                        assert!(res.is_some());
                    }
                    eprintln!("BENCH_MEDIAN {:<42} {:>10?} (runs: {:?})", "gone_dir_within_1000_commits", median(times.clone()), times);
                    Ok(())
                })
                .unwrap();
        }

        // --- Benchmark 3: gone_unfiltered_500_commits_duplicate_blobs ---
        {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("b_gone_dup", &dir.path().join("p.db")).unwrap();
            let base_time = now() - 100_000;

            project
                .write(|tx| {
                    let mut draft = Draft::new(&**tx);
                    // 10 distinct ~8 KiB blobs reused across 500 commits * 4 files = 2,000 touches (~16 MiB < 32 MiB budget).
                    let blobs: Vec<Hash> = (0..10)
                        .map(|b| {
                            let text: String = (0..160).map(|l| format!("pub fn pool_{b}_line_{l}(v: i64) -> i64 {{ v * 3 + {l} }}\n")).collect();
                            draft.put_blob(text.as_bytes())
                        })
                        .collect();

                    let mut trees = Vec::with_capacity(10);
                    for t in 0..10 {
                        let mut edits = Edits::new();
                        for f in 0..12 {
                            edits.insert(format!("src/mod_{f:02}.rs"), Some(FileRef { kind: ObjKind::File, hash: blobs[(t + f) % blobs.len()] }));
                        }
                        trees.push(draft.apply(*EMPTY_TREE, &edits)?.tree);
                    }
                    tx.put(&tx.pack(draft.new)?)?;

                    let pids: Vec<i64> = (0..12).map(|f| tx.path_id(&format!("src/mod_{f:02}.rs")).unwrap()).collect();
                    for id in 2..=501i64 {
                        let tree = trees[(id as usize) % trees.len()];
                        let touched: Vec<(i64, Option<i64>)> = (0..4).map(|k| (pids[(id as usize * 3 + k) % pids.len()], None)).collect();
                        fast_insert_change(tx, id, tree, &format!("Dup {id}"), base_time + id, &touched);
                    }
                    Ok(())
                })
                .unwrap();

            project
                .read(|view| {
                    let head = view.head()?;
                    let look = make_look(view, &who, head.tree, head.id, "");
                    let _ = gone(&look, "never_existed_symbol")?;
                    let mut times = Vec::with_capacity(5);
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let res = gone(&look, "never_existed_symbol")?;
                        times.push(t0.elapsed());
                        assert!(res.is_none());
                    }
                    eprintln!("BENCH_MEDIAN {:<42} {:>10?} (runs: {:?})", "gone_unfiltered_500_commits_duplicate_blobs", median(times.clone()), times);
                    Ok(())
                })
                .unwrap();
        }

        // --- Benchmark 4: nothing_50k_symbols_5_words ---
        {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("b_nothing_50k", &dir.path().join("p.db")).unwrap();

            // 50,000 defined symbols starting with 's' across 25 files (2,000 symbols/file < MOST_WORDS).
            let prefixes = ["schedule", "serialize", "search", "storage", "socket", "stream", "state", "snapshot", "service", "session"];
            project
                .write(|tx| {
                    let mut draft = Draft::new(&**tx);
                    let mut edits = Edits::new();
                    for file_idx in 0..25 {
                        let mut src = String::with_capacity(80 * 1024);
                        for j in 0..2000 {
                            let id = file_idx * 2000 + j;
                            let p = prefixes[id % prefixes.len()];
                            src.push_str(&format!("pub fn {p}_item_{id:05}() {{}}\n"));
                        }
                        if file_idx == 0 {
                            src.push_str("pub fn search_index() {}\npub fn schedule_worker() {}\npub fn serialize_packet() {}\npub fn storage_engine() {}\npub fn snap_prefix_long_name() {}\n");
                        }
                        let hash = draft.put_blob(src.as_bytes());
                        edits.insert(format!("src/s_{file_idx:02}.rs"), Some(FileRef { kind: ObjKind::File, hash }));
                    }
                    let tree = draft.apply(*EMPTY_TREE, &edits)?.tree;
                    tx.put(&tx.pack(draft.new)?)?;
                    tx.add_change(Change { agent: "ann".into(), model: "m".into(), summary: "50k symbols".into(), at: now(), ..Change::new(ChangeKind::Land, tree) })?;
                    Ok(())
                })
                .unwrap();
            project.index.catch_up(&project, Duration::from_secs(60)).unwrap();

            project
                .read(|view| {
                    let head = view.head()?;
                    let look = make_look(view, &who, head.tree, head.id, "");
                    let query = "serch_indxe schedul_workr serializ_pack storage_engi snap_prefix";
                    let _ = nothing(&look, query)?;
                    let mut times = Vec::with_capacity(5);
                    for _ in 0..5 {
                        let t0 = Instant::now();
                        let err = nothing(&look, query)?;
                        times.push(t0.elapsed());
                        assert!(err.is("not_found"));
                    }
                    eprintln!("BENCH_MEDIAN {:<42} {:>10?} (runs: {:?})", "nothing_50k_symbols_5_words", median(times.clone()), times);
                    Ok(())
                })
                .unwrap();
        }

        // --- Benchmark 5: in_file_and_in_best_60_files_100kb ---
        {
            let versions = Versions::default();
            let mut files = Vec::with_capacity(60);
            for f in 0..60 {
                let mut src = String::with_capacity(105 * 1024);
                src.push_str("use std::collections::{BTreeMap, HashMap};\n\n");
                for sym in 0..420 {
                    let extra = if sym == (f * 7) % 420 {
                        "    let result = search_index_query(cache_handle, token_stream);\n    pub fn handle_request_exact_marker(req: &str) -> usize { req.len() }\n"
                    } else if sym % 11 == 0 {
                        "    let cache_handle = build_cache_state(input);\n"
                    } else if sym % 17 == 0 {
                        "    let token_stream = parse_token_stream(input);\n"
                    } else {
                        "    let value = compute_step(input, 42);\n"
                    };
                    src.push_str(&format!(
                        "/// Processes pipeline stage {sym} for worker module {f} with cached state and metadata.\n\
                         pub fn process_stage_{f}_{sym}(input: &str) -> usize {{\n\
                         {extra}\
                             input.len() + {sym}\n\
                         }}\n\n"
                    ));
                }
                files.push(make_file(&format!("src/module_{f:02}.rs"), &src));
            }
            // Warm Versions outline cache (mirrors normal warm-hub search).
            for f in &files {
                let _ = f.read(&versions);
            }

            let (multi_w, _) = make_wanted(&[("search", 5.2), ("cache", 3.8), ("token", 4.1), ("stream", 3.4)], None);
            let (exact_w, _) = make_wanted(&[("handle_request_exact_marker", 6.0)], Some("handle_request_exact_marker(req: &str)"));

            let run_once = || {
                let mut multi_found: Vec<(f64, usize, Vec<usize>)> = files
                    .iter()
                    .enumerate()
                    .filter_map(|(i, f)| in_file(f, &multi_w).map(|(s, l)| (s, i, l)))
                    .collect();
                multi_found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| files[a.1].path.cmp(&files[b.1].path)));
                multi_found.truncate(SHOWN * 2);
                let mut hits = 0usize;
                for (score, idx, lines) in &multi_found {
                    hits += in_best(&versions, &files[*idx], &multi_w, *score, lines).len();
                }

                let mut exact_found: Vec<(f64, usize, Vec<usize>)> = files
                    .iter()
                    .enumerate()
                    .filter_map(|(i, f)| in_file(f, &exact_w).map(|(s, l)| (s, i, l)))
                    .collect();
                exact_found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| files[a.1].path.cmp(&files[b.1].path)));
                exact_found.truncate(SHOWN * 2);
                for (score, idx, lines) in &exact_found {
                    hits += in_best(&versions, &files[*idx], &exact_w, *score, lines).len();
                }
                hits
            };

            let warmup = run_once();
            assert!(warmup > 0);
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                let count = run_once();
                times.push(t0.elapsed());
                assert_eq!(count, warmup);
            }
            eprintln!("BENCH_MEDIAN {:<42} {:>10?} (runs: {:?})", "in_file_and_in_best_60_files_100kb", median(times.clone()), times);
        }
    }
}
