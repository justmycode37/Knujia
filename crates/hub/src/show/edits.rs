//! What somebody changed: in words first, line by line for those who ask for a certain file.

use super::*;
use crate::near::called;
use knujia_code::Change as What;
use knujia_core::diff::{Hunk, hunks, lines};
use knujia_core::merge::{has_markers, renames};
use knujia_core::objects::{Delta, FileRef, Kind as FileKind, portion};
use knujia_core::paths::leading;
use knujia_core::sealed::names;
use std::collections::HashMap;
use std::fmt::Write as _;

/// One edited file.
pub struct Edit {
    pub path: String,
    /// Where it was, if it was moved.
    pub from: Option<String>,
    pub before: Option<FileRef>,
    pub after: Option<FileRef>,
}

/// The files that differ between two snapshots, as far as they are wanted.
pub fn between(view: &View, from: Hash, to: Hash, wanted: impl Fn(&str) -> bool) -> Result<Vec<Edit>> {
    let deltas = diff_trees(view, from, to)?;
    if deltas.is_empty() {
        return Ok(vec![]);
    }
    let moved = renames(view, &deltas)?;
    if moved.is_empty() {
        return Ok(deltas
            .into_iter()
            .filter(|d| wanted(&d.path))
            .map(|d| Edit { path: d.path, from: None, before: d.before, after: d.after })
            .collect());
    }
    let mut gone: HashSet<&str> = HashSet::with_capacity(moved.len());
    let mut old: HashMap<&str, &Delta> = HashMap::with_capacity(moved.len());
    for &(removed, added) in &moved {
        gone.insert(&removed.path);
        old.insert(&added.path, removed);
    }
    let edit = |d: &Delta| {
        let from = old.get(&*d.path);
        Edit { path: d.path.clone(), from: from.map(|from| from.path.clone()), before: from.map_or(d.before, |from| from.before), after: d.after }
    };
    Ok(deltas.iter().filter(|d| wanted(&d.path) && !gone.contains(&*d.path)).map(edit).collect())
}

/// One line for each file: `src/land.rs: land(a: Args, proof: Proof), was land(a: Args); body of retry()`.
pub fn in_words<'a>(view: &impl std::borrow::Borrow<View<'a>>, edits: &[Edit]) -> Result<Vec<String>> {
    let view = view.borrow();
    in_words_from(view, Some(&view.versions), edits)
}

fn in_words_from(source: &dyn Source, versions: Option<&Versions>, edits: &[Edit]) -> Result<Vec<String>> {
    // It was only moved, or is another kind of file now.
    let is_same = |e: &Edit| e.before.map(|f| f.hash) == e.after.map(|f| f.hash);
    let needs_texts = |e: &Edit| !is_same(e) && e.after.is_some();
    let size = |e: &Edit| -> Result<u64> {
        if !needs_texts(e) {
            return Ok(0);
        }
        [e.before, e.after].iter().flatten().try_fold(0, |sum, file| Ok(sum + source.size(file.hash)?))
    };
    let one = |(e, [a, b]): (&Edit, [Option<Arc<[u8]>>; 2])| {
        let mut line = leading(&e.path);
        if let Some(from) = &e.from {
            line.push_str(", was ");
            line.push_str(from);
        }
        if !is_same(e) {
            line.push_str(": ");
            line.push_str(&words(versions, &e.path, e.raw_hashes(), a.as_deref(), b.as_deref()));
        }
        line
    };
    let (mut left, mut all) = (edits, Vec::with_capacity(edits.len()));
    while !left.is_empty() {
        let now = portion(left, size)?;
        left = &left[now.len()..];
        let texts = now.iter().map(|e| if needs_texts(e) { e.texts(source) } else { Ok([None, None]) }).collect::<Result<Vec<_>>>()?;
        if now.len() <= 1 {
            all.extend(now.iter().zip(texts).map(one));
        } else {
            all.par_extend(now.par_iter().zip(texts).map(one));
        }
    }
    Ok(all)
}

enum Outline {
    Cached(Arc<knujia_code::File>),
    Owned(Vec<Symbol>),
}

impl Outline {
    fn as_slice(&self) -> &[Symbol] {
        match self {
            Outline::Cached(file) => &file.outline,
            Outline::Owned(symbols) => symbols,
        }
    }
}

/// Fetches a file's outline through `Versions` when its raw bytes match `hash`, skipping unknown
/// languages and oversized or empty texts so `Versions` is never polluted with empty entries.
fn outline_for(versions: Option<&Versions>, path: &str, hash: Option<Hash>, text: &[u8]) -> Outline {
    if text.is_empty() || !knujia_code::will_read(path, text.len() as u64) {
        return Outline::Owned(vec![]);
    }
    match (versions, hash) {
        (Some(versions), Some(hash)) => Outline::Cached(versions.read(path, hash, text)),
        _ => Outline::Owned(knujia_code::outline(path, text)),
    }
}

/// A longer line is cut.
const LONGEST: usize = 220;
/// So many lines around a change are shown with it.
const AROUND: usize = 2;

impl Edit {
    fn is_sealed(&self) -> bool {
        [self.before, self.after].iter().flatten().any(|file| file.kind == FileKind::Sealed)
    }

    /// Blob hashes matching the exact bytes returned by [`Edit::texts`]. Sealed edits rewrite both
    /// sides through `sealed::names`, so neither side may read or populate `Versions`.
    fn raw_hashes(&self) -> [Option<Hash>; 2] {
        if self.is_sealed() { [None, None] } else { [self.before.map(|f| f.hash), self.after.map(|f| f.hash)] }
    }

    fn texts(&self, source: &dyn Source) -> Result<[Option<Arc<[u8]>>; 2]> {
        let text = |file: Option<FileRef>| file.map(|file| source.blob(file.hash)).transpose();
        let [before, after] = [text(self.before)?, text(self.after)?];
        if !self.is_sealed() {
            return Ok([before, after]);
        }
        // Everybody sees which values are others now, and nobody which.
        let after = after.map(|text| names(&text, before.as_deref().unwrap_or_default()).into());
        Ok([before.map(|text| names(&text, b"").into()), after])
    }

    /// The changed lines among those that are wanted, each part under the name of the function it is
    /// in. If there is no room for all of them, also the line where the rest begins. Lines count as in
    /// the new file, and what is gone belongs to the line behind it. `before` is the version that
    /// still has it, or nothing for those who can't get to it.
    pub fn lines(&self, view: &View, wanted: &Lines, most: usize, before: &str) -> Result<(String, Option<usize>)> {
        self.lines_from(view, Some(&view.versions), wanted, most, before)
    }

    fn lines_from(&self, source: &dyn Source, versions: Option<&Versions>, wanted: &Lines, most: usize, before: &str) -> Result<(String, Option<usize>)> {
        let [old, new] = self.texts(source)?.map(Option::unwrap_or_default);
        if !is_text(&old) || !is_text(&new) {
            return Ok((words(None, &self.path, [None, None], Some(&old), Some(&new)), None));
        }
        let (a, b) = (lines(&old), lines(&new));
        let hunks = hunks(&a, &b);
        if hunks.is_empty() {
            return Ok((String::new(), None));
        }
        let end_wanted = *wanted.end();
        let change = |n: usize| -> Option<usize> {
            let idx = hunks.partition_point(|h| hunk_change_end(h) < n);
            let h = hunks.get(idx)?;
            let at = (h.b.start + 1).max(n);
            (at <= end_wanted).then_some(at)
        };
        // Where to begin, so that the next change comes with what is around it.
        let begin = |n: usize| change(n).map(|at| at.saturating_sub(AROUND).max(n));
        let Some(first) = begin(*wanted.start()) else { return Ok((String::new(), None)) };
        let symbols = if new.is_empty() || !knujia_code::will_read(&self.path, new.len() as u64) || lines_have_markers(&b) {
            Outline::Owned(vec![])
        } else {
            outline_for(versions, &self.path, self.raw_hashes()[1], &new)
        };
        let mut out = String::with_capacity(most.min(8192));
        let mut part = String::with_capacity(256);
        let mut has_change = false;
        let mut h_idx = hunks.partition_point(|h| hunk_hi(h, b.len()) < first);
        while h_idx < hunks.len() {
            let win_start = hunk_lo(&hunks[h_idx]).max(first);
            if win_start > end_wanted {
                break;
            }
            let mut win_end = hunk_hi(&hunks[h_idx], b.len());
            let mut next_h = h_idx + 1;
            while next_h < hunks.len() && hunk_lo(&hunks[next_h]) <= win_end + 1 {
                win_end = win_end.max(hunk_hi(&hunks[next_h], b.len()));
                next_h += 1;
            }
            let win_end = win_end.min(end_wanted);
            let Some(at) = change(win_start) else { break };
            let mut cur_h = h_idx;
            for n in win_start..=win_end {
                part.clear();
                if n == win_start {
                    let _ = write!(part, "@@ {at}");
                    if let Some(s) = knujia_code::at(symbols.as_slice(), at) {
                        part.push(' ');
                        part.push_str(&call(s));
                    }
                    part.push('\n');
                }
                while cur_h < next_h && hunk_change_end(&hunks[cur_h]) < n {
                    cur_h += 1;
                }
                let (gone, is_new) = if cur_h < next_h {
                    let h = &hunks[cur_h];
                    let gone = if h.b.start + 1 == n { h.a.clone() } else { 0..0 };
                    let is_new = h.b.start < n && n <= h.b.end;
                    (gone, is_new)
                } else {
                    (0..0, false)
                };
                for i in gone.clone() {
                    // However much is gone at once, it goes on behind it.
                    if !has_change && part.len() > most {
                        let _ = write!(part, "… {} more lines are gone here", gone.end - i);
                        if !before.is_empty() {
                            let _ = write!(part, ": show {}:{}-{} --at {before}", self.from.as_ref().unwrap_or(&self.path), i + 1, gone.end);
                        }
                        part.push('\n');
                        break;
                    }
                    write_line(&mut part, '-', a[i]);
                }
                if let Some(line) = b.get(n - 1) {
                    write_line(&mut part, if is_new { '+' } else { ' ' }, line);
                }
                if has_change && out.len() + part.len() > most {
                    return Ok((out, begin(n)));
                }
                out.push_str(&part);
                has_change |= is_new || !gone.is_empty();
            }
            h_idx = next_h;
        }
        Ok((out, None))
    }
}

fn hunk_lo(h: &Hunk) -> usize {
    h.b.start.saturating_sub(AROUND) + 1
}

fn hunk_hi(h: &Hunk, b_len: usize) -> usize {
    h.b.end.saturating_add(AROUND).min(b_len).max(h.b.start + 1)
}

fn hunk_change_end(h: &Hunk) -> usize {
    h.b.end.max(h.b.start + 1)
}

fn lines_have_markers(lines: &[&[u8]]) -> bool {
    lines.iter().any(|line| matches!(line.first(), Some(b'<' | b'>' | b'|')) && has_markers(line))
}

fn has_markers_fast(text: &[u8]) -> bool {
    let check = |start: usize| {
        matches!(text.get(start), Some(b'<' | b'>' | b'|')) && {
            let end = memchr::memchr(b'\n', &text[start..]).map_or(text.len(), |i| start + i + 1);
            has_markers(&text[start..end])
        }
    };
    check(0) || memchr::memchr_iter(b'\n', text).any(|nl| check(nl + 1))
}

fn write_line(out: &mut String, sign: char, line: &[u8]) {
    let has_nl = line.ends_with(b"\n");
    let raw = if has_nl { &line[..line.len() - 1] } else { line };
    let text = readable(raw);
    out.push(sign);
    if text.len() > LONGEST {
        out.push_str(&text[..text.floor_char_boundary(LONGEST)]);
        out.push('…');
    } else {
        out.push_str(&text);
    }
    out.push('\n');
    if !has_nl {
        out.push_str("\\ No newline at end of file\n");
    }
}

/// The most things that are told about one file.
const MOST: usize = 5;

fn line_count(text: &[u8]) -> usize {
    if text.is_empty() {
        return 0;
    }
    memchr::memchr_iter(b'\n', text).count() + usize::from(!text.ends_with(b"\n"))
}

/// Formats at most `max` items like `some(...)`, without formatting items that will only be counted.
fn format_some<T>(items: impl IntoIterator<Item = T>, max: usize, mut fmt: impl FnMut(T) -> String) -> String {
    let mut out = String::new();
    let (mut shown, mut extra) = (0, 0);
    for item in items {
        if shown < max {
            if shown > 0 {
                out.push_str(", ");
            }
            out.push_str(&fmt(item));
            shown += 1;
        } else {
            extra += 1;
        }
    }
    if extra > 0 {
        let _ = write!(out, " and {extra} more");
    }
    out
}

/// What changed in a file, function by function. If its language isn't known, how many lines.
fn words(versions: Option<&Versions>, path: &str, hashes: [Option<Hash>; 2], before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let size = |text: &[u8]| if is_text(text) { format!("{} lines", line_count(text)) } else { format!("{} bytes", text.len()) };
    let (a, b) = match (before, after) {
        (_, None) => return "gone".into(),
        // Whoever reads that as code finds things that nobody has written.
        (_, Some(text)) if has_markers_fast(text) => return "still has both versions in it".into(),
        (None, Some(text)) => {
            let names = if path.ends_with(".json") {
                String::new()
            } else {
                let outline = outline_for(versions, path, hashes[1], text);
                format_some(outline.as_slice().iter().filter(|s| !s.name.contains("::") || s.kind == Kind::Function), 5, call)
            };
            return format!("new, {}{}", size(text), if names.is_empty() { String::new() } else { format!(": {names}") });
        }
        (Some(a), Some(b)) if !is_text(a) || !is_text(b) || has_markers_fast(a) => return format!("{}, was {}", size(b), size(a)),
        (Some(a), Some(b)) => (a, b),
    };
    let changes = if !knujia_code::will_read(path, a.len() as u64) && !knujia_code::will_read(path, b.len() as u64) {
        vec![]
    } else {
        let old = outline_for(versions, path, hashes[0], a);
        let new = outline_for(versions, path, hashes[1], b);
        if old.as_slice().is_empty() && new.as_slice().is_empty() {
            vec![]
        } else {
            knujia_code::changes(old.as_slice(), new.as_slice())
        }
    };
    if changes.is_empty() {
        let (gone, new) = hunks(&lines(a), &lines(b)).iter().fold((0, 0), |(gone, new), h| (gone + h.a.len(), new + h.b.len()));
        return format!("+{new} -{gone} lines");
    }
    let test = is_test(path, "");
    let (most, cap) = if test { (2, 60) } else { (MOST, 120) };
    // Whoever only uses something doesn't care about its body, so those come last and short.
    let mut out = Vec::with_capacity(most + 2);
    let mut others = 0usize;
    let mut has_bodies = false;
    for c in &changes {
        if c.change == What::Body {
            has_bodies = true;
            continue;
        }
        if others < most {
            let text = c.to_string();
            if matches!(c.change, What::Signature { .. }) && c.kind == Kind::Value && text.len() > 80 {
                out.push(format!("{} changed", called(&one_line(&c.name, 80), c.kind)));
            } else {
                out.push(one_line(&text, cap));
            }
        }
        others += 1;
    }
    if others > most {
        out.push(format!("{} more", others - most));
    }
    if has_bodies {
        let body_cap = if test { 45 } else { 80 };
        let bodies = format_some(
            changes.iter().filter(|c| c.change == What::Body),
            most,
            |c| called(&one_line(&c.name, body_cap), c.kind),
        );
        out.push(format!("body of {bodies}"));
    }
    out.join("; ")
}

/// `Queue::next()`
pub fn call(s: &Symbol) -> String {
    called(&one_line(&s.name, 100), s.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use knujia_core::objects::{Draft, Edits, NewObjects, PORTION, Tree};
    use knujia_core::sealed::Keys;
    use std::cell::RefCell;
    use std::hint::black_box;
    use std::ops::Range;
    use std::sync::Weak;

    /// Makes each content when it is asked for, and knows which ones somebody still has.
    #[derive(Default)]
    struct Counts {
        given: RefCell<Vec<Weak<[u8]>>>,
        most: Cell<usize>,
        all: Cell<usize>,
    }

    const LARGE: usize = 3 << 20;

    impl Source for Counts {
        fn tree(&self, _: Hash) -> Result<Arc<Tree>> {
            unreachable!()
        }
        fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
            let mut content = vec![0; LARGE];
            content[..32].copy_from_slice(&hash.0);
            let content: Arc<[u8]> = content.into();
            let mut given = self.given.borrow_mut();
            given.push(Arc::downgrade(&content));
            given.retain(|content| content.strong_count() > 0);
            self.most.set(self.most.get().max(given.len() * LARGE));
            self.all.set(self.all.get() + LARGE);
            Ok(content)
        }
        fn size(&self, _: Hash) -> Result<u64> {
            Ok(LARGE as u64)
        }
    }

    #[test]
    fn however_many_files_somebody_asks_about_only_a_portion_of_them_is_in_memory() {
        let file = |n: usize| Some(FileRef { kind: FileKind::File, hash: Hash::of(&n.to_le_bytes()) });
        let edit = |n: usize, before, after| Edit { path: format!("{n}.bin"), from: None, before, after };
        let mut edits: Vec<Edit> = (0..20).map(|n| edit(n, file(n), file(n + 100))).collect();
        // Nobody needs to look into these.
        edits.extend([edit(20, file(20), file(20)), edit(21, file(21), None)]);
        let source = Counts::default();
        let said = in_words_from(&source, None, &edits).unwrap();
        assert_eq!((said.len(), &*said[0], &*said[20], &*said[21]), (22, "0.bin: 3145728 bytes, was 3145728 bytes", "20.bin", "21.bin: gone"));
        assert!(source.most.get() as u64 <= PORTION && source.all.get() == 40 * LARGE, "{} at once", source.most.get());
    }

    // --- Verbatim reference copies of original `between`, `in_words`, `Edit::lines`, `words`, `write` ---

    fn ref_between(view: &View, from: Hash, to: Hash, wanted: impl Fn(&str) -> bool) -> Result<Vec<Edit>> {
        let deltas = diff_trees(view, from, to)?;
        let moved = renames(view, &deltas)?;
        let gone: HashSet<&str> = moved.iter().map(|(gone, _)| &*gone.path).collect();
        let old: HashMap<&str, _> = moved.iter().map(|(gone, new)| (&*new.path, *gone)).collect();
        let edit = |d: &Delta| {
            let from = old.get(&*d.path);
            Edit { path: d.path.clone(), from: from.map(|from| from.path.clone()), before: from.map_or(d.before, |from| from.before), after: d.after }
        };
        Ok(deltas.iter().filter(|d| wanted(&d.path) && !gone.contains(&*d.path)).map(edit).collect())
    }

    fn ref_texts(e: &Edit, source: &dyn Source) -> Result<[Option<Arc<[u8]>>; 2]> {
        let text = |file: Option<FileRef>| file.map(|file| source.blob(file.hash)).transpose();
        let [before, after] = [text(e.before)?, text(e.after)?];
        if [e.before, e.after].iter().flatten().all(|file| file.kind != FileKind::Sealed) {
            return Ok([before, after]);
        }
        let after = after.map(|text| names(&text, before.as_deref().unwrap_or_default()).into());
        Ok([before.map(|text| names(&text, b"").into()), after])
    }

    fn ref_in_words(source: &dyn Source, edits: &[Edit]) -> Result<Vec<String>> {
        let is_same = |e: &Edit| e.before.map(|f| f.hash) == e.after.map(|f| f.hash);
        let needs_texts = |e: &Edit| !is_same(e) && e.after.is_some();
        let size = |e: &Edit| [e.before, e.after].iter().flatten().filter(|_| needs_texts(e)).try_fold(0, |sum, file| Ok(sum + source.size(file.hash)?));
        let one = |(e, [a, b]): (&Edit, [Option<Arc<[u8]>>; 2])| {
            let from = e.from.as_ref().map_or(String::new(), |from| format!(", was {from}"));
            let words = if is_same(e) { String::new() } else { format!(": {}", ref_words(&e.path, a.as_deref(), b.as_deref())) };
            format!("{}{from}{words}", leading(&e.path))
        };
        let (mut left, mut all) = (edits, vec![]);
        while !left.is_empty() {
            let now = portion(left, size)?;
            left = &left[now.len()..];
            let texts = now.iter().map(|e| if needs_texts(e) { ref_texts(e, source) } else { Ok([None, None]) }).collect::<Result<Vec<_>>>()?;
            all.par_extend(now.par_iter().zip(texts).map(one));
        }
        Ok(all)
    }

    fn ref_write(out: &mut String, sign: char, line: &[u8]) {
        let text = String::from_utf8_lossy(line);
        let text = text.strip_suffix('\n').unwrap_or(&text);
        let cut = if text.len() > LONGEST { "…" } else { "" };
        let end = if line.ends_with(b"\n") { "" } else { "\\ No newline at end of file\n" };
        *out += &format!("{sign}{}{cut}\n{end}", &text[..text.floor_char_boundary(LONGEST)]);
    }

    fn ref_lines(e: &Edit, source: &dyn Source, wanted: &Lines, most: usize, before: &str) -> Result<(String, Option<usize>)> {
        let [old, new] = ref_texts(e, source)?.map(Option::unwrap_or_default);
        if !is_text(&old) || !is_text(&new) {
            return Ok((ref_words(&e.path, Some(&old), Some(&new)), None));
        }
        let (a, b) = (lines(&old), lines(&new));
        let mut shown: BTreeMap<usize, (Range<usize>, bool)> = BTreeMap::new();
        for h in hunks(&a, &b) {
            for n in h.b.start.saturating_sub(AROUND)..(h.b.end + AROUND).min(b.len()) {
                shown.entry(n + 1).or_default().1 |= h.b.contains(&n);
            }
            shown.entry(h.b.start + 1).or_default().0 = h.a;
        }
        let from = |n: usize| shown.range(n..).take_while(|(n, _)| *n <= wanted.end());
        let change = |n: usize| from(n).find(|(_, (gone, is_new))| *is_new || !gone.is_empty()).map(|(n, _)| *n);
        let begin = |n: usize| change(n).map(|at| at.saturating_sub(AROUND).max(n));
        let Some(first) = begin(*wanted.start()) else { return Ok((String::new(), None)) };
        let symbols = if has_markers(&new) { vec![] } else { knujia_code::outline(&e.path, &new) };
        let (mut out, mut last, mut has_change) = (String::new(), 0, false);
        for (n, (gone, is_new)) in from(first) {
            let mut part = String::new();
            if out.is_empty() || *n > last + 1 {
                let Some(at) = change(*n) else { break };
                part = format!("@@ {at}{}\n", knujia_code::at(&symbols, at).map_or(String::new(), |s| format!(" {}", call(s))));
            }
            for i in gone.clone() {
                if !has_change && part.len() > most {
                    let how = if before.is_empty() { String::new() } else { format!(": show {}:{}-{} --at {before}", e.from.as_ref().unwrap_or(&e.path), i + 1, gone.end) };
                    part += &format!("… {} more lines are gone here{how}\n", gone.end - i);
                    break;
                }
                ref_write(&mut part, '-', a[i]);
            }
            if let Some(line) = b.get(n - 1) {
                ref_write(&mut part, if *is_new { '+' } else { ' ' }, line);
            }
            if has_change && out.len() + part.len() > most {
                return Ok((out, begin(*n)));
            }
            out += &part;
            last = *n;
            has_change |= *is_new || !gone.is_empty();
        }
        Ok((out, None))
    }

    fn ref_words(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
        let size = |text: &[u8]| if is_text(text) { format!("{} lines", lines(text).len()) } else { format!("{} bytes", text.len()) };
        let (a, b) = match (before, after) {
            (_, None) => return "gone".into(),
            (_, Some(text)) if has_markers(text) => return "still has both versions in it".into(),
            (None, Some(text)) => {
                let names: Vec<String> = if path.ends_with(".json") {
                    vec![]
                } else {
                    knujia_code::outline(path, text).iter().filter(|s| !s.name.contains("::") || s.kind == Kind::Function).map(call).collect()
                };
                return format!("new, {}{}", size(text), if names.is_empty() { String::new() } else { format!(": {}", some(names, 5)) });
            }
            (Some(a), Some(b)) if !is_text(a) || !is_text(b) || has_markers(a) => return format!("{}, was {}", size(b), size(a)),
            (Some(a), Some(b)) => (a, b),
        };
        let changes = knujia_code::changes(&knujia_code::outline(path, a), &knujia_code::outline(path, b));
        let test = is_test(path, "");
        let (most, cap) = if test { (2, 60) } else { (MOST, 120) };
        let (bodies, others): (Vec<_>, Vec<_>) = changes.iter().partition(|c| c.change == What::Body);
        let mut out: Vec<String> = others
            .iter()
            .take(most)
            .map(|c| {
                let text = c.to_string();
                if matches!(c.change, What::Signature { .. }) && c.kind == Kind::Value && text.len() > 80 {
                    format!("{} changed", called(&one_line(&c.name, 80), c.kind))
                } else {
                    one_line(&text, cap)
                }
            })
            .collect();
        if others.len() > most {
            out.push(format!("{} more", others.len() - most));
        }
        if !bodies.is_empty() {
            out.push(format!("body of {}", some(bodies.iter().map(|c| called(&one_line(&c.name, if test { 45 } else { 80 }), c.kind)), most)));
        }
        if out.is_empty() {
            let (gone, new) = hunks(&lines(a), &lines(b)).iter().fold((0, 0), |(gone, new), h| (gone + h.a.len(), new + h.b.len()));
            out.push(format!("+{new} -{gone} lines"));
        }
        out.join("; ")
    }

    // --- Test fixtures ---

    fn put_blobs(project: &Project, blobs: &[&[u8]]) -> Vec<Hash> {
        let mut new = NewObjects::default();
        let mut hashes = Vec::with_capacity(blobs.len());
        for &data in blobs {
            let h = Hash::of(data);
            new.blobs.insert(h, data.into());
            hashes.push(h);
        }
        let packed = project.read(|view| view.pack(new)).unwrap();
        project.write(|tx| tx.put(&packed)).unwrap();
        hashes
    }

    fn fref(kind: FileKind, hash: Hash) -> FileRef {
        FileRef { kind, hash }
    }

    fn make_rust_file(file_idx: usize, funcs: usize, edited: bool) -> Vec<u8> {
        let mut s = String::with_capacity(funcs * 220);
        s.push_str(&format!("//! Module {file_idx}.\n\npub struct Worker{file_idx} {{\n    pub count: usize,\n    pub label: String,\n}}\n\nimpl Worker{file_idx} {{\n"));
        for f in 0..funcs {
            let extra_arg = if edited && f == 0 { ", factor: usize" } else { "" };
            s.push_str(&format!("    /// Computes step {f}.\n    pub fn step_{f}(&mut self, x: usize{extra_arg}) -> usize {{\n"));
            s.push_str(&format!("        let mut acc = self.count.wrapping_add(x + {f});\n"));
            if edited && f % 10 == 2 {
                s.push_str(&format!("        acc = acc.wrapping_mul({});\n", f + 7));
            } else {
                s.push_str(&format!("        acc = acc.wrapping_mul({});\n", f + 3));
            }
            s.push_str("        for i in 0..4 {\n");
            s.push_str("            acc ^= (acc << 3).wrapping_add(i);\n");
            s.push_str("        }\n");
            if edited && f % 15 == 5 {
                s.push_str("        self.count = acc.saturating_add(1);\n");
            } else {
                s.push_str("        self.count = acc;\n");
            }
            s.push_str("        acc\n    }\n\n");
        }
        if edited {
            s.push_str("    pub fn added_helper(&self) -> usize {\n        self.count + 1\n    }\n");
        }
        s.push_str("}\n");
        s.into_bytes()
    }

    #[test]
    fn in_words_matches_reference_across_file_types_and_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();

        let keys = Keys::new(&[[7u8; 32]]);
        let sealed_v1 = keys.seal(true, b"# secret comment\nA=one\nB=two\nPUBLIC_X=open\n", b"").unwrap();
        let sealed_v2 = keys.seal(true, b"# secret comment\nA=one\nB=changed\nC=three\nPUBLIC_X=open\n", &sealed_v1).unwrap();

        let code_v1 = concat!(
            "pub const BIG_CONST: &str = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\";\n",
            "pub fn keep() -> i32 { 1 }\n",
            "pub fn body_a() -> i32 { 1 }\n",
            "pub fn body_b() -> i32 { 2 }\n",
            "pub fn body_c() -> i32 { 3 }\n",
            "pub fn body_d() -> i32 { 4 }\n",
            "pub fn body_e() -> i32 { 5 }\n",
            "pub fn body_f() -> i32 { 6 }\n",
            "pub fn gone_one() {}\n",
            "pub fn sig_one(a: u8) -> u8 { a }\n",
            "pub fn sig_two(a: u8) -> u8 { a }\n",
        );
        let code_v2 = concat!(
            "pub const BIG_CONST: &str = \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\";\n",
            "pub fn keep() -> i32 { 1 }\n",
            "pub fn body_a() -> i32 { 10 }\n",
            "pub fn body_b() -> i32 { 20 }\n",
            "pub fn body_c() -> i32 { 30 }\n",
            "pub fn body_d() -> i32 { 40 }\n",
            "pub fn body_e() -> i32 { 50 }\n",
            "pub fn body_f() -> i32 { 60 }\n",
            "pub fn sig_one(a: u8, b: u16) -> u8 { a }\n",
            "pub fn sig_two(a: u8, c: u32) -> u8 { a }\n",
            "pub fn added_1() {}\n",
            "pub fn added_2() {}\n",
            "pub fn added_3() {}\n",
            "pub fn added_4() {}\n",
        );
        let ws_only_v1 = b"pub fn same() -> i32 {\n    1\n}\n";
        let ws_only_v2 = b"// comment added\npub fn same() -> i32 {\n    1\n}\n\n";
        let new_many_syms = b"pub struct S;\nimpl S {\n    pub fn m1() {}\n    pub fn m2() {}\n}\npub fn f1() {}\npub fn f2() {}\npub fn f3() {}\npub fn f4() {}\n";
        let new_few_syms = b"pub fn solo() {}\n";
        let new_json = b"{\"alpha\": 1, \"beta\": [2, 3]}\n";
        let mod_json_v1 = b"{\"alpha\": 1}\n";
        let mod_json_v2 = b"{\"alpha\": 2, \"gamma\": 3}\n";
        let new_md = b"# Intro\nhello\n## Details\nworld\n";
        let new_txt = b"line one\nline two\nline three";
        let new_empty = b"";
        let bin_a = b"\x00\x01\x02\x03binary_a";
        let bin_b = b"\x00\x04\x05\x06\x07binary_b";
        let bin_rs = b"fn x() {}\n\x00binary";
        let conflict = b"fn f() {\n<<<<<<< yours: a\n1\n||||||| before\n0\n=======\n2\n>>>>>>> theirs: b\n}\n";
        let underline_only = b"Heading\n=======\nbody\n";
        let underline_v2 = b"Heading\n=======\nbody changed\n";

        let blobs: Vec<&[u8]> = vec![
            code_v1.as_bytes(),
            code_v2.as_bytes(),
            ws_only_v1,
            ws_only_v2,
            new_many_syms,
            new_few_syms,
            new_json,
            mod_json_v1,
            mod_json_v2,
            new_md,
            new_txt,
            new_empty,
            bin_a,
            bin_b,
            bin_rs,
            conflict,
            underline_only,
            underline_v2,
            &sealed_v1,
            &sealed_v2,
        ];
        let h = put_blobs(&project, &blobs);
        let f = |i: usize| Some(fref(FileKind::File, h[i]));
        let s = |i: usize| Some(fref(FileKind::Sealed, h[i]));

        let edits = vec![
            Edit { path: "src/lib.rs".into(), from: None, before: f(0), after: f(1) },
            Edit { path: "src/lib_test.rs".into(), from: None, before: f(0), after: f(1) },
            Edit { path: "src/ws.rs".into(), from: None, before: f(2), after: f(3) },
            Edit { path: "src/same.rs".into(), from: None, before: f(0), after: f(0) },
            Edit { path: "src/moved_same.rs".into(), from: Some("src/old_same.rs".into()), before: f(0), after: f(0) },
            Edit { path: "src/moved_edit.rs".into(), from: Some("src/old_edit.rs".into()), before: f(0), after: f(1) },
            Edit { path: "src/deleted.rs".into(), from: None, before: f(0), after: None },
            Edit { path: "src/new_many.rs".into(), from: None, before: None, after: f(4) },
            Edit { path: "src/new_few.rs".into(), from: None, before: None, after: f(5) },
            Edit { path: "data/cfg.json".into(), from: None, before: None, after: f(6) },
            Edit { path: "data/mod.json".into(), from: None, before: f(7), after: f(8) },
            Edit { path: "docs/readme.md".into(), from: None, before: None, after: f(9) },
            Edit { path: "notes.txt".into(), from: None, before: None, after: f(10) },
            Edit { path: "empty.txt".into(), from: None, before: None, after: f(11) },
            Edit { path: "blob.bin".into(), from: None, before: f(12), after: f(13) },
            Edit { path: "text_to_bin.rs".into(), from: None, before: f(2), after: f(13) },
            Edit { path: "bin_to_text.rs".into(), from: None, before: f(12), after: f(2) },
            Edit { path: "new_bin.rs".into(), from: None, before: None, after: f(14) },
            Edit { path: "new_bin.bin".into(), from: None, before: None, after: f(12) },
            Edit { path: "conflict_after.rs".into(), from: None, before: f(2), after: f(15) },
            Edit { path: "conflict_before.rs".into(), from: None, before: f(15), after: f(2) },
            Edit { path: "conflict_new.rs".into(), from: None, before: None, after: f(15) },
            Edit { path: "underline.md".into(), from: None, before: f(16), after: f(17) },
            // Sealed: both, before-only, after-only, new, deleted.
            Edit { path: ".env".into(), from: None, before: s(18), after: s(19) },
            Edit { path: ".env.unsealed".into(), from: None, before: s(18), after: f(19) },
            Edit { path: ".env.newly_sealed".into(), from: None, before: f(18), after: s(19) },
            Edit { path: ".env.new".into(), from: None, before: None, after: s(19) },
            Edit { path: ".env.gone".into(), from: None, before: s(18), after: None },
        ];

        // Cold pass and warm pass must both match reference byte-for-byte.
        project
            .read(|view| {
                let expected = ref_in_words(view, &edits)?;
                let cold = in_words(view, &edits)?;
                assert_eq!(cold, expected, "cold in_words mismatch");
                let warm = in_words(view, &edits)?;
                assert_eq!(warm, expected, "warm in_words mismatch");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn sealed_files_never_poison_versions_and_ignore_cached_raw_outlines() {
        let raw_v1 = b"#sealed:00000000000000000000000000000000:1111\nSECRET=sealed:00000000000000000000000000000000:2222\ndef keep():\n    return 1\n";
        let raw_v2 = b"#sealed:00000000000000000000000000000000:1111\nSECRET=sealed:00000000000000000000000000000000:3333\ndef keep():\n    return 2\n";
        let raw_outline_v1 = knujia_code::outline("cfg.py", raw_v1);
        let raw_outline_v2 = knujia_code::outline("cfg.py", raw_v2);
        let redacted_v1 = names(raw_v1, b"");
        let redacted_v2 = names(raw_v2, raw_v1);
        let redacted_outline_v2 = knujia_code::outline("cfg.py", &redacted_v2);
        // Sanity check: raw and redacted outlines actually differ (line numbers shifted by dropped #sealed line).
        assert_ne!(raw_outline_v2, redacted_outline_v2, "fixture must distinguish raw vs redacted outlines");
        assert_ne!(raw_outline_v1, knujia_code::outline("cfg.py", &redacted_v1));

        // Direction 1: sealed diff on cold Versions must NOT poison `Versions` for subsequent raw readers.
        for (before_kind, after_kind) in [
            (FileKind::Sealed, FileKind::Sealed),
            (FileKind::Sealed, FileKind::File),
            (FileKind::File, FileKind::Sealed),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("test", &dir.path().join("test.db")).unwrap();
            let h = put_blobs(&project, &[raw_v1, raw_v2]);
            let edits = vec![
                Edit { path: "cfg.py".into(), from: None, before: Some(fref(before_kind, h[0])), after: Some(fref(after_kind, h[1])) },
                Edit { path: "new_sealed.py".into(), from: None, before: None, after: Some(fref(FileKind::Sealed, h[1])) },
            ];
            project
                .read(|view| {
                    assert_eq!(in_words(view, &edits)?, ref_in_words(view, &edits)?);
                    assert_eq!(edits[0].lines(view, &(1..=usize::MAX), 4096, "C1")?, ref_lines(&edits[0], view, &(1..=usize::MAX), 4096, "C1")?);
                    assert_eq!(edits[1].lines(view, &(1..=usize::MAX), 4096, "C1")?, ref_lines(&edits[1], view, &(1..=usize::MAX), 4096, "C1")?);
                    assert_eq!(view.file("cfg.py", Some(h[0]))?.outline, raw_outline_v1, "Versions poisoned for before ({before_kind:?}/{after_kind:?})");
                    assert_eq!(view.file("cfg.py", Some(h[1]))?.outline, raw_outline_v2, "Versions poisoned for after ({before_kind:?}/{after_kind:?})");
                    assert_eq!(view.file("new_sealed.py", Some(h[1]))?.outline, raw_outline_v2, "Versions poisoned for new sealed file");
                    Ok(())
                })
                .unwrap();
        }

        // Direction 2: pre-warmed raw `Versions` must NOT leak raw outlines/line numbers into sealed diffs.
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        let h = put_blobs(&project, &[raw_v1, raw_v2]);
        let sealed_edit = Edit { path: "cfg.py".into(), from: None, before: Some(fref(FileKind::Sealed, h[0])), after: Some(fref(FileKind::Sealed, h[1])) };
        project
            .read(|view| {
                // Warm Versions with raw bytes first.
                assert_eq!(view.file("cfg.py", Some(h[0]))?.outline, raw_outline_v1);
                assert_eq!(view.file("cfg.py", Some(h[1]))?.outline, raw_outline_v2);
                assert_eq!(in_words(view, std::slice::from_ref(&sealed_edit))?, ref_in_words(view, std::slice::from_ref(&sealed_edit))?);
                assert_eq!(
                    sealed_edit.lines(view, &(1..=usize::MAX), 4096, "C1")?,
                    ref_lines(&sealed_edit, view, &(1..=usize::MAX), 4096, "C1")?,
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn edit_lines_matches_reference_across_hunks_budgets_ranges_and_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();

        // Multi-hunk Rust file with gaps of 1, 2, 3, 4, 5, 6 unchanged lines, pure insertion, pure deletion at EOF.
        let mut multi_a = String::new();
        let mut multi_b = String::new();
        multi_a.push_str("fn alpha() {\n    let a0 = 0;\n");
        multi_b.push_str("fn alpha() {\n    let a0 = 999;\n");
        for gap in [1usize, 2, 3, 4, 5, 6] {
            for k in 0..gap {
                let line = format!("    let keep_{gap}_{k} = {k};\n");
                multi_a.push_str(&line);
                multi_b.push_str(&line);
            }
            multi_a.push_str(&format!("    let old_{gap} = {gap};\n"));
            multi_b.push_str(&format!("    let new_{gap} = {};\n", gap * 10));
        }
        multi_a.push_str("}\nfn beta() {\n    let x = 1;\n    let y = 2;\n    let z = 3;\n}\n// trailing deleted 1\n// trailing deleted 2\n");
        multi_b.push_str("}\nfn beta() {\n    let x = 1;\n    let inserted = 42;\n    let y = 2;\n    let z = 3;\n}\n");

        // Huge single-hunk deletion for truncation hint testing.
        let big_del_a: Vec<u8> = (1..=60).map(|i| format!("let deleted_line_{i:03} = \"payload_{i:03}\";\n")).collect::<String>().into_bytes();
        let big_del_b = b"let survivor = 1;\n".to_vec();

        // Long lines (> LONGEST = 220), multi-byte UTF-8 straddling byte 220, missing trailing newline, non-UTF-8.
        let long_ascii = format!("fn long_fn() {{ let s = \"{}\"; }}\n", "a".repeat(260));
        let long_utf8 = format!("fn utf8_fn() {{ let s = \"{}{}\"; }}", "x".repeat(200), "🦀é".repeat(30)); // no trailing \n!
        let bad_utf8_a: Vec<u8> = [b"fn raw() {\n    let a = \"\xff\xfe".as_slice(), &vec![b'z'; 240], b"\";\xc3\n}\n".as_slice()].concat();
        let bad_utf8_b: Vec<u8> = [b"fn raw() {\n    let b = \"\xfe\xff".as_slice(), &vec![b'q'; 240], b"\";\xc3".as_slice()].concat(); // no trailing \n!

        // Conflict markers in `new` (suppresses symbols in @@ headers).
        let conflict_a = b"fn f() {\n    let x = 1;\n}\n";
        let conflict_b = b"fn f() {\n<<<<<<< yours: w\n    let x = 2;\n=======\n    let x = 3;\n>>>>>>> theirs: t\n}\n";

        // Sealed pair.
        let keys = Keys::new(&[[9u8; 32]]);
        let sealed_a = keys.seal(true, b"A=1\nB=2\nC=3\n", b"").unwrap();
        let sealed_b = keys.seal(true, b"A=1\nB=99\nC=3\nD=4\n", &sealed_a).unwrap();

        let bin_a = b"\x00\x01bin_old";
        let bin_b = b"\x00\x02bin_new_longer";

        let blobs: Vec<&[u8]> = vec![
            multi_a.as_bytes(),
            multi_b.as_bytes(),
            &big_del_a,
            &big_del_b,
            long_ascii.as_bytes(),
            long_utf8.as_bytes(),
            &bad_utf8_a,
            &bad_utf8_b,
            conflict_a,
            conflict_b,
            &sealed_a,
            &sealed_b,
            bin_a,
            bin_b,
            b"no_newline_old",
            b"no_newline_new",
        ];
        let h = put_blobs(&project, &blobs);
        let f = |i: usize| Some(fref(FileKind::File, h[i]));
        let s = |i: usize| Some(fref(FileKind::Sealed, h[i]));

        let cases = vec![
            Edit { path: "src/multi.rs".into(), from: None, before: f(0), after: f(1) },
            Edit { path: "src/same.rs".into(), from: None, before: f(0), after: f(0) },
            Edit { path: "src/deleted.rs".into(), from: None, before: f(2), after: None },
            Edit { path: "src/created.rs".into(), from: None, before: None, after: f(1) },
            Edit { path: "src/big_del.rs".into(), from: Some("src/old_del.rs".into()), before: f(2), after: f(3) },
            Edit { path: "src/long.rs".into(), from: None, before: f(4), after: f(5) },
            Edit { path: "src/bad_utf8.rs".into(), from: None, before: f(6), after: f(7) },
            Edit { path: "src/conflict.rs".into(), from: None, before: f(8), after: f(9) },
            Edit { path: ".env".into(), from: None, before: s(10), after: s(11) },
            Edit { path: ".env.mixed".into(), from: None, before: s(10), after: f(11) },
            Edit { path: "bin.dat".into(), from: None, before: f(12), after: f(13) },
            Edit { path: "one_line.txt".into(), from: None, before: f(14), after: f(15) },
        ];

        let ranges = [
            1..=usize::MAX,
            0..=usize::MAX,
            1..=1,
            1..=5,
            3..=10,
            10..=25,
            20..=35,
            std::ops::RangeInclusive::new(10, 5),
            500..=600,
        ];
        let budgets = [0usize, 1, 40, 120, 350, 1000, 100_000];

        project
            .read(|view| {
                for pass in ["cold", "warm"] {
                    for edit in &cases {
                        for before in ["C5", ""] {
                            for wanted in &ranges {
                                for &most in &budgets {
                                    let expected = ref_lines(edit, view, wanted, most, before)?;
                                    let actual = edit.lines(view, wanted, most, before)?;
                                    assert_eq!(actual, expected, "pass={pass} path={} wanted={wanted:?} most={most} before={before:?}", edit.path);
                                }
                            }
                        }
                        // Full pagination walk from 1..=usize::MAX with tight budgets.
                        for most in [60usize, 200, 500] {
                            let mut cur = 1usize;
                            let mut steps = 0;
                            loop {
                                let wanted = cur..=usize::MAX;
                                let expected = ref_lines(edit, view, &wanted, most, "C9")?;
                                let actual = edit.lines(view, &wanted, most, "C9")?;
                                assert_eq!(actual, expected, "pass={pass} paginate path={} start={cur} most={most}", edit.path);
                                steps += 1;
                                assert!(steps < 500, "pagination did not terminate for {}", edit.path);
                                match actual.1 {
                                    Some(next) => {
                                        assert!(next > cur || steps == 1);
                                        cur = next;
                                    }
                                    None => break,
                                }
                            }
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn edit_lines_matches_reference_on_random_inputs() {
        const SEED: u64 = 0x5EED_ED17_5000_0001;
        let mut rng = SEED;
        let mut next = || -> usize {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng as usize
        };

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();

        let vocab: &[&[u8]] = &[
            b"fn f0() {\n",
            b"fn f1(x: i32) {\n",
            b"    let a = 1;\n",
            b"    let b = 2;\n",
            b"    let c = 3;\n",
            b"}\n",
            b"\n",
            b"// comment\n",
            b"let bad = \"\xff\xfe\";\n",
        ];

        let mut all_blobs: Vec<Vec<u8>> = Vec::new();
        for _ in 0..200 {
            let len_a = next() % 30;
            let mut a = Vec::new();
            for _ in 0..len_a {
                a.extend_from_slice(vocab[next() % vocab.len()]);
            }
            if !a.is_empty() && next().is_multiple_of(5) {
                a.pop(); // drop trailing newline
            }
            let mut b = a.clone();
            // Mutate b by replacing/inserting/deleting a few line-sized chunks.
            let mut b_lines: Vec<Vec<u8>> = lines(&b).into_iter().map(|l| l.to_vec()).collect();
            for _ in 0..(next() % 6) {
                let op = next() % 3;
                if op == 0 && !b_lines.is_empty() {
                    let idx = next() % b_lines.len();
                    b_lines.remove(idx);
                } else if op == 1 {
                    let idx = next() % (b_lines.len() + 1);
                    b_lines.insert(idx, vocab[next() % vocab.len()].to_vec());
                } else if !b_lines.is_empty() {
                    let idx = next() % b_lines.len();
                    b_lines[idx] = vocab[next() % vocab.len()].to_vec();
                }
            }
            b.clear();
            for l in &b_lines {
                b.extend_from_slice(l);
            }
            if !b.is_empty() && next().is_multiple_of(5) && b.ends_with(b"\n") {
                b.pop();
            }
            all_blobs.push(a);
            all_blobs.push(b);
        }
        let slices: Vec<&[u8]> = all_blobs.iter().map(Vec::as_slice).collect();
        let hashes = put_blobs(&project, &slices);

        project
            .read(|view| {
                for trial in 0..200 {
                    let edit = Edit {
                        path: if trial % 3 == 0 { "src/rand.rs".into() } else { "notes.txt".into() },
                        from: (trial % 7 == 0).then(|| "src/old.rs".into()),
                        before: Some(fref(FileKind::File, hashes[trial * 2])),
                        after: Some(fref(FileKind::File, hashes[trial * 2 + 1])),
                    };
                    let start = next() % 25;
                    let end = if next().is_multiple_of(3) { usize::MAX } else { start.saturating_add(next() % 20) };
                    let wanted = start..=end;
                    for most in [0usize, 30, 120, 400, 10_000] {
                        let before = if trial % 2 == 0 { "C3" } else { "" };
                        let expected = ref_lines(&edit, view, &wanted, most, before)?;
                        let actual = edit.lines(view, &wanted, most, before)?;
                        assert_eq!(actual, expected, "seed={SEED:#x} trial={trial} wanted={wanted:?} most={most}");
                    }
                    assert_eq!(
                        in_words(view, std::slice::from_ref(&edit))?,
                        ref_in_words(view, std::slice::from_ref(&edit))?,
                        "seed={SEED:#x} trial={trial} in_words",
                    );
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn between_matches_reference_with_and_without_renames() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();

        let (t0, t1, t2) = project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                let big_a = make_rust_file(1, 20, false);
                let big_b = make_rust_file(1, 20, true);
                let stay = b"pub fn stay() {}\n";
                let stay_v2 = b"pub fn stay() { let _ = 1; }\n";
                let mut e0 = Edits::new();
                e0.insert("src/a.rs".into(), Some(fref(FileKind::File, draft.put_blob(big_a.as_slice()))));
                e0.insert("src/stay.rs".into(), Some(fref(FileKind::File, draft.put_blob(stay.as_slice()))));
                let t0 = draft.apply(*EMPTY_TREE, &e0)?.tree;

                // No renames: edit stay.rs only.
                let mut e1 = Edits::new();
                e1.insert("src/stay.rs".into(), Some(fref(FileKind::File, draft.put_blob(stay_v2.as_slice()))));
                let t1 = draft.apply(t0, &e1)?.tree;

                // Rename src/a.rs -> src/renamed_a.rs with slight edit, plus edit stay.rs.
                let mut e2 = Edits::new();
                e2.insert("src/a.rs".into(), None);
                e2.insert("src/renamed_a.rs".into(), Some(fref(FileKind::File, draft.put_blob(big_b.as_slice()))));
                e2.insert("src/stay.rs".into(), Some(fref(FileKind::File, draft.put_blob(stay_v2.as_slice()))));
                let t2 = draft.apply(t0, &e2)?.tree;

                tx.put(&tx.pack(draft.new)?)?;
                Ok((t0, t1, t2))
            })
            .unwrap();

        let key = |e: &Edit| (e.path.clone(), e.from.clone(), e.before, e.after);
        project
            .read(|view| {
                for (from, to) in [(t0, t0), (t0, t1), (t0, t2)] {
                    for filter in [true, false] {
                        let pred = |p: &str| filter || p.contains("renamed");
                        let got: Vec<_> = between(view, from, to, pred)?.iter().map(key).collect();
                        let exp: Vec<_> = ref_between(view, from, to, pred)?.iter().map(key).collect();
                        assert_eq!(got, exp);
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn marker_and_line_count_helpers_match_core_across_edge_cases() {
        let cases: &[&[u8]] = &[
            b"",
            b"\n",
            b"a",
            b"a\n",
            b"a\nb",
            b"a\nb\n",
            b"<<<<<<< yours: a",
            b"<<<<<<< yours: a\n",
            b"a\n<<<<<<< yours: a\n",
            b"a\n>>>>>>> theirs: b\n",
            b"a\n>>>>>>> trunk: b\n",
            b"a\n||||||| before\n",
            b"a\n||||||| before   \r\n",
            b"a\n||||||| before extra\n",
            b"a\n=======\n",
            b"a\n<<<<<<< not_ours\n",
            b"a\n<foo>\n>bar\n|baz\n",
            b"\xff\xfe\n<<<<<<< yours: x\n\xc3",
            b"\xff\xfe\n=======\n\xc3",
        ];
        for &text in cases {
            assert_eq!(line_count(text), lines(text).len(), "line_count mismatch for {text:?}");
            assert_eq!(has_markers_fast(text), has_markers(text), "has_markers_fast mismatch for {text:?}");
            assert_eq!(lines_have_markers(&lines(text)), has_markers(text), "lines_have_markers mismatch for {text:?}");
        }
    }

    #[test]
    #[ignore]
    fn bench_show_edits() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();

        // 1) 40 modified ~500-line Rust files (40 funcs * ~12 lines = ~500 lines each).
        let mut raw_40: Vec<Vec<u8>> = Vec::with_capacity(80);
        for i in 0..40 {
            raw_40.push(make_rust_file(i, 40, false));
            raw_40.push(make_rust_file(i, 40, true));
        }
        // 2) 3,000-line Rust file with 40 scattered hunks (250 funcs * ~12 lines ~= 3,006 lines).
        let mut large_a = String::with_capacity(130_000);
        let mut large_b = String::with_capacity(130_000);
        large_a.push_str("//! Large Rust file.\n\npub struct Engine { pub state: usize }\n\nimpl Engine {\n");
        large_b.push_str("//! Large Rust file.\n\npub struct Engine { pub state: usize }\n\nimpl Engine {\n");
        for f in 0..250usize {
            let hunk = f % 6 == 0 && f < 240; // 40 scattered hunks
            let sig = format!("    pub fn op_{f:03}(&mut self, v: usize) -> usize {{\n");
            large_a.push_str(&sig);
            large_b.push_str(&sig);
            for line_i in 0..8 {
                if hunk && line_i == 3 {
                    large_a.push_str(&format!("        let tmp_{line_i} = v.wrapping_add({f});\n"));
                    large_b.push_str(&format!("        let tmp_{line_i} = v.wrapping_mul({} + 1);\n        let extra_{f} = tmp_{line_i} ^ 0x55;\n", f + 2));
                } else {
                    let body = format!("        let x_{line_i} = self.state.wrapping_add(v + {line_i});\n");
                    large_a.push_str(&body);
                    large_b.push_str(&body);
                }
            }
            large_a.push_str("        self.state = x_7;\n        x_7\n    }\n\n");
            large_b.push_str("        self.state = x_7;\n        x_7\n    }\n\n");
        }
        large_a.push_str("}\n");
        large_b.push_str("}\n");

        let mut all_slices: Vec<&[u8]> = raw_40.iter().map(Vec::as_slice).collect();
        all_slices.push(large_a.as_bytes());
        all_slices.push(large_b.as_bytes());
        let hashes = put_blobs(&project, &all_slices);

        let edits_40: Vec<Edit> = (0..40)
            .map(|i| Edit {
                path: format!("src/mod_{i:02}.rs"),
                from: None,
                before: Some(fref(FileKind::File, hashes[i * 2])),
                after: Some(fref(FileKind::File, hashes[i * 2 + 1])),
            })
            .collect();
        let large_edit = Edit {
            path: "src/engine.rs".into(),
            from: None,
            before: Some(fref(FileKind::File, hashes[80])),
            after: Some(fref(FileKind::File, hashes[81])),
        };

        // Sanity check equivalence before timing.
        project
            .read(|view| {
                assert_eq!(in_words(view, &edits_40)?, ref_in_words(view, &edits_40)?);
                let mut cur = 1;
                while let Some(next) = {
                    let got = large_edit.lines(view, &(cur..=usize::MAX), 4000, "C1")?;
                    let exp = ref_lines(&large_edit, view, &(cur..=usize::MAX), 4000, "C1")?;
                    assert_eq!(got, exp);
                    got.1
                } {
                    cur = next;
                }
                Ok(())
            })
            .unwrap();

        let median_us = |mut runs: Vec<u128>| -> u128 {
            runs.sort_unstable();
            runs[runs.len() / 2]
        };

        let paginate_large = |view: &View| -> usize {
            let mut cur = 1usize;
            let mut total_bytes = 0usize;
            loop {
                let (text, next) = large_edit.lines(view, &(cur..=usize::MAX), 4000, "C1").unwrap();
                total_bytes += text.len();
                match next {
                    Some(n) => cur = n,
                    None => break,
                }
            }
            total_bytes
        };

        // Warm Versions once for warm benchmarks.
        project
            .read(|view| {
                let warm_pairs: Vec<(&str, Hash)> = edits_40
                    .iter()
                    .flat_map(|e| [(e.path.as_str(), e.before.unwrap().hash), (e.path.as_str(), e.after.unwrap().hash)])
                    .chain([(large_edit.path.as_str(), large_edit.before.unwrap().hash), (large_edit.path.as_str(), large_edit.after.unwrap().hash)])
                    .collect();
                view.warm_files(warm_pairs)
            })
            .unwrap();

        // 1a. in_words_40_rust_files_warm_versions (Versions warm, knujia_code::READ evicted — steady-state hub)
        let mut runs = Vec::new();
        for _ in 0..5 {
            knujia_code::forget();
            let t0 = Instant::now();
            project
                .read(|view| {
                    black_box(in_words(view, &edits_40)?);
                    Ok(())
                })
                .unwrap();
            runs.push(t0.elapsed().as_micros());
        }
        eprintln!("in_words_40_rust_files_warm_versions: median={} us (runs={:?})", median_us(runs.clone()), runs);

        // 1b. in_words_40_rust_files_warm_both (Versions + knujia_code::READ both warm)
        let mut runs = Vec::new();
        project
            .read(|view| {
                let _ = in_words(view, &edits_40)?;
                for _ in 0..5 {
                    let t0 = Instant::now();
                    black_box(in_words(view, &edits_40)?);
                    runs.push(t0.elapsed().as_micros());
                }
                Ok(())
            })
            .unwrap();
        eprintln!("in_words_40_rust_files_warm_both: median={} us (runs={:?})", median_us(runs.clone()), runs);

        // 2. in_words_40_rust_files_cold_versions (both Versions and READ cold)
        let mut runs = Vec::new();
        for _ in 0..5 {
            project.forget_versions();
            let t0 = Instant::now();
            project
                .read(|view| {
                    black_box(in_words(view, &edits_40)?);
                    Ok(())
                })
                .unwrap();
            runs.push(t0.elapsed().as_micros());
        }
        eprintln!("in_words_40_rust_files_cold_versions: median={} us (runs={:?})", median_us(runs.clone()), runs);

        // Re-warm Versions for edit_lines warm benchmarks.
        project
            .read(|view| view.warm_files([(large_edit.path.as_str(), large_edit.before.unwrap().hash), (large_edit.path.as_str(), large_edit.after.unwrap().hash)]))
            .unwrap();

        // 3a. edit_lines_large_file_warm_versions (Versions warm, READ evicted)
        let mut runs = Vec::new();
        for _ in 0..5 {
            knujia_code::forget();
            let t0 = Instant::now();
            project
                .read(|view| {
                    black_box(paginate_large(view));
                    Ok(())
                })
                .unwrap();
            runs.push(t0.elapsed().as_micros());
        }
        eprintln!("edit_lines_large_file_warm_versions: median={} us (runs={:?})", median_us(runs.clone()), runs);

        // 3b. edit_lines_large_file_warm_both (Versions + READ both warm)
        let mut runs = Vec::new();
        project
            .read(|view| {
                black_box(paginate_large(view));
                for _ in 0..5 {
                    let t0 = Instant::now();
                    black_box(paginate_large(view));
                    runs.push(t0.elapsed().as_micros());
                }
                Ok(())
            })
            .unwrap();
        eprintln!("edit_lines_large_file_warm_both: median={} us (runs={:?})", median_us(runs.clone()), runs);

        // 4. edit_lines_large_file_cold_versions (both Versions and READ cold)
        let mut runs = Vec::new();
        for _ in 0..5 {
            project.forget_versions();
            let t0 = Instant::now();
            project
                .read(|view| {
                    black_box(paginate_large(view));
                    Ok(())
                })
                .unwrap();
            runs.push(t0.elapsed().as_micros());
        }
        eprintln!("edit_lines_large_file_cold_versions: median={} us (runs={:?})", median_us(runs.clone()), runs);
    }
}
