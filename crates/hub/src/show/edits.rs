//! What somebody changed: in words first, line by line for those who ask for a certain file.

use super::*;
use crate::near::called;
use knujia_code::Change as What;
use knujia_core::diff::{hunks, lines};
use knujia_core::merge::{has_markers, renames};
use knujia_core::objects::{Delta, FileRef, Kind as FileKind, portion};
use knujia_core::paths::leading;
use knujia_core::sealed::names;
use std::collections::HashMap;
use std::ops::Range;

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
    let moved = renames(view, &deltas)?;
    let gone: HashSet<&str> = moved.iter().map(|(gone, _)| &*gone.path).collect();
    let old: HashMap<&str, _> = moved.iter().map(|(gone, new)| (&*new.path, *gone)).collect();
    let edit = |d: &Delta| {
        let from = old.get(&*d.path);
        Edit { path: d.path.clone(), from: from.map(|from| from.path.clone()), before: from.map_or(d.before, |from| from.before), after: d.after }
    };
    Ok(deltas.iter().filter(|d| wanted(&d.path) && !gone.contains(&*d.path)).map(edit).collect())
}

/// One line for each file: `src/land.rs: land(a: Args, proof: Proof), was land(a: Args); body of retry()`.
pub fn in_words(source: &dyn Source, edits: &[Edit]) -> Result<Vec<String>> {
    // It was only moved, or is another kind of file now.
    let is_same = |e: &Edit| e.before.map(|f| f.hash) == e.after.map(|f| f.hash);
    let needs_texts = |e: &Edit| !is_same(e) && e.after.is_some();
    let size = |e: &Edit| [e.before, e.after].iter().flatten().filter(|_| needs_texts(e)).try_fold(0, |sum, file| Ok(sum + source.size(file.hash)?));
    let one = |(e, [a, b]): (&Edit, [Option<Arc<[u8]>>; 2])| {
        let from = e.from.as_ref().map_or(String::new(), |from| format!(", was {from}"));
        let words = if is_same(e) { String::new() } else { format!(": {}", words(&e.path, a.as_deref(), b.as_deref())) };
        format!("{}{from}{words}", leading(&e.path))
    };
    let (mut left, mut all) = (edits, vec![]);
    while !left.is_empty() {
        let now = portion(left, size)?;
        left = &left[now.len()..];
        let texts = now.iter().map(|e| if needs_texts(e) { e.texts(source) } else { Ok([None, None]) }).collect::<Result<Vec<_>>>()?;
        all.par_extend(now.par_iter().zip(texts).map(one));
    }
    Ok(all)
}

/// A longer line is cut.
const LONGEST: usize = 220;
/// So many lines around a change are shown with it.
const AROUND: usize = 2;

impl Edit {
    fn texts(&self, source: &dyn Source) -> Result<[Option<Arc<[u8]>>; 2]> {
        let text = |file: Option<FileRef>| file.map(|file| source.blob(file.hash)).transpose();
        let [before, after] = [text(self.before)?, text(self.after)?];
        if [self.before, self.after].iter().flatten().all(|file| file.kind != FileKind::Sealed) {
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
    pub fn lines(&self, source: &dyn Source, wanted: &Lines, most: usize, before: &str) -> Result<(String, Option<usize>)> {
        let [old, new] = self.texts(source)?.map(Option::unwrap_or_default);
        if !is_text(&old) || !is_text(&new) {
            return Ok((words(&self.path, Some(&old), Some(&new)), None));
        }
        let (a, b) = (lines(&old), lines(&new));
        // What to show: at each line, which ones are gone before it, and whether it is new.
        let mut shown: BTreeMap<usize, (Range<usize>, bool)> = BTreeMap::new();
        for h in hunks(&a, &b) {
            for n in h.b.start.saturating_sub(AROUND)..(h.b.end + AROUND).min(b.len()) {
                shown.entry(n + 1).or_default().1 |= h.b.contains(&n);
            }
            shown.entry(h.b.start + 1).or_default().0 = h.a;
        }
        let from = |n: usize| shown.range(n..).take_while(|(n, _)| *n <= wanted.end());
        let change = |n: usize| from(n).find(|(_, (gone, is_new))| *is_new || !gone.is_empty()).map(|(n, _)| *n);
        // Where to begin, so that the next change comes with what is around it.
        let begin = |n: usize| change(n).map(|at| at.saturating_sub(AROUND).max(n));
        let Some(first) = begin(*wanted.start()) else { return Ok((String::new(), None)) };
        let symbols = if has_markers(&new) { vec![] } else { knujia_code::outline(&self.path, &new) };
        let (mut out, mut last, mut has_change) = (String::new(), 0, false);
        for (n, (gone, is_new)) in from(first) {
            let mut part = String::new();
            if out.is_empty() || *n > last + 1 {
                let Some(at) = change(*n) else { break };
                part = format!("@@ {at}{}\n", knujia_code::at(&symbols, at).map_or(String::new(), |s| format!(" {}", call(s))));
            }
            for i in gone.clone() {
                // However much is gone at once, it goes on behind it.
                if !has_change && part.len() > most {
                    let how = if before.is_empty() { String::new() } else { format!(": show {}:{}-{} --at {before}", self.from.as_ref().unwrap_or(&self.path), i + 1, gone.end) };
                    part += &format!("… {} more lines are gone here{how}\n", gone.end - i);
                    break;
                }
                write(&mut part, '-', a[i]);
            }
            if let Some(line) = b.get(n - 1) {
                write(&mut part, if *is_new { '+' } else { ' ' }, line);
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
}

fn write(out: &mut String, sign: char, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let cut = if text.len() > LONGEST { "…" } else { "" };
    let end = if line.ends_with(b"\n") { "" } else { "\\ No newline at end of file\n" };
    *out += &format!("{sign}{}{cut}\n{end}", &text[..text.floor_char_boundary(LONGEST)]);
}

/// The most things that are told about one file.
const MOST: usize = 5;

/// What changed in a file, function by function. If its language isn't known, how many lines.
fn words(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let size = |text: &[u8]| if is_text(text) { format!("{} lines", lines(text).len()) } else { format!("{} bytes", text.len()) };
    let (a, b) = match (before, after) {
        (_, None) => return "gone".into(),
        // Whoever reads that as code finds things that nobody has written.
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
    // Whoever only uses something doesn't care about its body, so those come last and short.
    let (bodies, others): (Vec<_>, Vec<_>) = changes.iter().partition(|c| c.change == What::Body);
    let mut out: Vec<String> = others.iter().take(most).map(|c| {
        let text = c.to_string();
        if matches!(c.change, What::Signature { .. }) && c.kind == Kind::Value && text.len() > 80 {
            format!("{} changed", called(&one_line(&c.name, 80), c.kind))
        } else {
            one_line(&text, cap)
        }
    }).collect();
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

/// `Queue::next()`
pub fn call(s: &Symbol) -> String {
    called(&one_line(&s.name, 100), s.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::{PORTION, Tree};
    use std::cell::RefCell;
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
        let said = in_words(&source, &edits).unwrap();
        assert_eq!((said.len(), &*said[0], &*said[20], &*said[21]), (22, "0.bin: 3145728 bytes, was 3145728 bytes", "20.bin", "21.bin: gone"));
        assert!(source.most.get() as u64 <= PORTION && source.all.get() == 40 * LARGE, "{} at once", source.most.get());
    }
}
