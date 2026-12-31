//! What somebody changed: in words first, line by line for those who ask for a certain file.

use super::*;
use crate::near::called;
use knujia_code::Change as What;
use knujia_core::diff::{hunks, lines, unified};
use knujia_core::merge::renames;
use knujia_core::objects::{Delta, FileRef};
use std::collections::HashMap;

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
    let texts = edits.iter().map(|e| e.texts(source)).collect::<Result<Vec<_>>>()?;
    let one = |(e, [a, b]): (&Edit, [Option<Arc<[u8]>>; 2])| {
        let from = e.from.as_ref().map_or(String::new(), |from| format!(", was {from}"));
        // It was only moved, or is another kind of file now.
        let words = if e.before.map(|f| f.hash) == e.after.map(|f| f.hash) { String::new() } else { format!(": {}", words(&e.path, a.as_deref(), b.as_deref())) };
        format!("{}{from}{words}", e.path)
    };
    Ok(edits.par_iter().zip(texts).map(one).collect())
}

/// A longer line is cut.
const LONGEST: usize = 300;

impl Edit {
    fn texts(&self, source: &dyn Source) -> Result<[Option<Arc<[u8]>>; 2]> {
        let text = |file: Option<FileRef>| file.map(|file| source.blob(file.hash)).transpose();
        Ok([text(self.before)?, text(self.after)?])
    }

    /// The changed lines, each part under the name of the function it is in.
    pub fn lines(&self, source: &dyn Source, most: usize) -> Result<String> {
        let [before, after] = self.texts(source)?.map(Option::unwrap_or_default);
        if !is_text(&before) || !is_text(&after) {
            return Ok(words(&self.path, Some(&before), Some(&after)));
        }
        let symbols = knujia_code::outline(&self.path, &after);
        let diff = unified(&before, &after, 2);
        let Some(diff) = diff.strip_prefix("@@ ") else { return Ok(diff) };
        let mut out = String::new();
        // `-7,5 +7,5 @@` and the lines, which all begin with a sign.
        for part in diff.split("\n@@ ") {
            let (head, body) = part.split_once('\n').unwrap_or_default();
            let start: usize = head.split('+').nth(1).and_then(|new| new.split([',', ' ']).next()?.parse().ok()).unwrap_or(1);
            let at = start + body.lines().take_while(|line| line.starts_with(' ')).count();
            let name = knujia_code::at(&symbols, at).map_or(String::new(), |s| format!(" {}", call(s)));
            let body: String = body.lines().map(|line| format!("{}\n", &line[..line.floor_char_boundary(LONGEST)])).collect();
            if out.len() + body.len() > most {
                out += &format!("… more changes from line {at} on\n");
                break;
            }
            out += &format!("@@ {at}{name}\n{body}");
        }
        Ok(out)
    }
}

/// The most things that are told about one file.
const MOST: usize = 10;

/// What changed in a file, function by function. If its language isn't known, how many lines.
fn words(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let size = |text: &[u8]| if is_text(text) { format!("{} lines", lines(text).len()) } else { format!("{} bytes", text.len()) };
    let (a, b) = match (before, after) {
        (_, None) => return "gone".into(),
        (None, Some(text)) => {
            let names: Vec<String> = knujia_code::outline(path, text).iter().filter(|s| !s.name.contains("::") || s.kind == Kind::Function).map(call).collect();
            return format!("new, {}{}", size(text), if names.is_empty() { String::new() } else { format!(": {}", some(names, 8)) });
        }
        (Some(a), Some(b)) if !is_text(a) || !is_text(b) => return format!("{}, was {}", size(b), size(a)),
        (Some(a), Some(b)) => (a, b),
    };
    let changes = knujia_code::changes(&knujia_code::outline(path, a), &knujia_code::outline(path, b));
    // Whoever only uses something doesn't care about its body, so those come last and short.
    let (bodies, others): (Vec<_>, Vec<_>) = changes.iter().partition(|c| c.change == What::Body);
    let mut out: Vec<String> = others.iter().take(MOST).map(|c| one_line(&c.to_string(), 200)).collect();
    if others.len() > MOST {
        out.push(format!("{} more", others.len() - MOST));
    }
    if !bodies.is_empty() {
        out.push(format!("body of {}", some(bodies.iter().map(|c| called(&one_line(&c.name, 100), c.kind)), MOST)));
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
