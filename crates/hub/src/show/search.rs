//! A question in words: code, reasons, tasks and messages in one list, the best first.

use knujia_core::paths::leading;
use super::users::is_import;
use super::*;
use crate::talk::distance;
use crate::versions::last;
use memchr::memmem;

/// What somebody looks for: words, or a text in quotes that has to be there exactly.
struct Wanted {
    words: Vec<Word>,
    exact: Option<String>,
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
    let mut wanted = Wanted { words: vec![], exact };
    for key in keys.into_iter().take(12) {
        let count: usize = [Rows::File, Rows::Change, Rows::Task, Rows::Message].iter().map(|kind| look.index.find(*kind, std::slice::from_ref(&key), 2000).map(|f| f.len())).sum::<Result<usize>>()?;
        wanted.words.push(Word { weight: (8000.0 / (count as f64 + 1.0)).ln().max(0.2), key });
    }
    // The rarest first: those are given up last.
    wanted.words.sort_by(|a, b| b.weight.total_cmp(&a.weight));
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
    let mut sets = vec![all.clone()];
    // With text in quotes, all of it has to be there.
    if wanted.exact.is_none() {
        sets.extend((0..all.len()).rev().map(|i| [&all[..i], &all[i + 1..]].concat()));
        sets.extend(all.into_iter().map(|key| vec![key]));
    }
    let mut found: Vec<i64> = vec![];
    for keys in sets {
        let place = if kind == Rows::File { look.place() } else { vec![] };
        let ids = look.index.find(kind, &[keys, place].concat(), MOST)?;
        found.extend(ids.into_iter().filter(|id| !found.contains(id)).collect::<Vec<_>>());
        if found.len() >= MOST / 2 {
            break;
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
    let named = look.paths(naming.clone())?;
    let (files, left_out) = look.files(look.paths([naming, having].concat())?)?;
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

/// The best line of a file, and what is called like that or said to be that, which says more.
fn in_best(versions: &Versions, f: &File, wanted: &Wanted, score: f64, lines: &[usize]) -> Vec<Hit> {
    let file = f.read(versions);
    let symbols = &file.outline;
    // Neither tests nor imports are where something is done.
    let aside = |is: bool| if is { 0.6 } else { 1.0 };
    let in_path = weight(&f.path, wanted) * 0.4;
    let thing = |s: &Symbol| {
        let name = s.name.rsplit("::").next().unwrap_or_default();
        let (named, said) = (weight(name, wanted), weight(&format!("{name} {}", s.about), wanted));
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
    hits.push(Hit { score: score * aside(is_test(&f.path, name.trim()) || is_import(line)), place, line: format!("{}:{}{name}: `{}`{others}", leading(&f.path), lines[0], excerpt(line, wanted, 100)) });
    hits
}

/// How far apart words can be and still be about the same.
const NEAR: usize = 5;

/// How well a file fits, and the lines for it, the best first.
fn in_file(f: &File, wanted: &Wanted) -> Option<(f64, Vec<usize>)> {
    let text = f.str();
    let starts: Vec<usize> = std::iter::once(0).chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|at| at + 1)).collect();
    let line = |at: usize| starts.partition_point(|start| *start <= at);
    if let Some(exact) = &wanted.exact {
        let mut lines: Vec<usize> = memmem::find_iter(text.as_bytes(), exact).take(500).map(line).collect();
        lines.dedup();
        return (!lines.is_empty()).then(|| (10.0 + lines.len().min(20) as f64 / 20.0, lines));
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
    let first = wanted.exact.as_ref().and_then(|exact| text.find(exact.as_str())).or_else(|| wanted.words.iter().find_map(|w| occurrences(text, &small, &w.key).next())).unwrap_or(0);
    // As much before it as after it, if there is that much.
    let start = if text.len() <= most { 0 } else { text.floor_char_boundary(first.saturating_sub(most / 3)) };
    let start = if start == 0 { 0 } else { start + text[start..].find(' ').filter(|gap| start + gap < first).map_or(0, |gap| gap + 1) };
    format!("{}{}", if start > 0 { "…" } else { "" }, one_line(&text[start..], most)).replace('`', "'")
}

fn in_texts(look: &Look, wanted: &Wanted) -> Result<Vec<Hit>> {
    let mut hits = vec![];
    let mut add = |scale: f64, head: String, title: &str, text: String| {
        let has_exact = |text: &str| wanted.exact.as_ref().is_none_or(|exact| text.contains(exact.as_str()));
        if has_exact(title) || has_exact(&text) {
            let score = if wanted.exact.is_none() { weight(&format!("{title} {text}"), wanted) * scale } else { 10.0 };
            // What it is about, and if that isn't what was asked for, the part that is.
            let part = if weight(title, wanted) >= weight(&text, wanted) && has_exact(title) { String::new() } else { format!(" `{}`", excerpt(&text, wanted, 100)) };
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

/// A name that nothing has any more: which change took it out, and where one can still read it.
fn gone(look: &Look, what: &str) -> Result<Option<Reply>> {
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
            // What is that large was made by a program.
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

/// The same for a path.
pub fn gone_path(look: &Look, path: &str) -> Result<Option<Reply>> {
    let last = |column: &str| look.view.row::<(ChangeId, String)>(&format!("SELECT c.change, n.path FROM paths p JOIN change_paths c ON c.{column} = p.id JOIN paths n ON n.id = c.path WHERE p.path = ?1 AND c.change <= ?2 ORDER BY c.change DESC LIMIT 1"), (path, look.upto));
    let (moved, touched) = (last("moved_from")?, last("path")?);
    let now = moved.as_ref().filter(|(id, _)| touched.as_ref().is_none_or(|(last, _)| last <= id)).map(|(_, now)| now.clone());
    let Some((id, _)) = moved.into_iter().chain(touched).max_by_key(|(id, _)| *id) else { return Ok(None) };
    Ok(Some(reply! { "gone": change_line(look.view, &look.view.get_change(id)?)?, "now": now, "it_was_in": format!("show {path} --at {}", ChangeId(id.0 - 1)) }))
}

/// There is nothing. What comes near it?
fn nothing(look: &Look, what: &str) -> Result<Error> {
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
