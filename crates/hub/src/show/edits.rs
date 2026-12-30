//! What somebody changed: in words first, line by line for those who ask for a certain file.

use super::one_line;
use crate::near::called;
use crate::project::View;
use knujia_code::{Change, Kind, Symbol};
use knujia_core::diff::{hunks, is_text, lines};
use knujia_core::merge::renames;
use knujia_core::objects::{Source, diff_trees};
use knujia_core::reply::some;
use knujia_core::{Hash, Result};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

/// One edited file.
pub struct Edit {
    pub path: String,
    /// Where it was, if it was moved.
    pub from: Option<String>,
    before: Option<Hash>,
    after: Option<Hash>,
}

/// The files that differ between two snapshots, as far as they are wanted.
pub fn between(view: &View, from: Hash, to: Hash, wanted: impl Fn(&str) -> bool) -> Result<Vec<Edit>> {
    let deltas = diff_trees(view, from, to)?;
    let moved = renames(view, &deltas)?;
    let mut old: HashMap<&str, _> = moved.iter().map(|(gone, new)| (&*new.path, *gone)).collect();
    let gone: Vec<&str> = moved.iter().map(|(gone, _)| &*gone.path).collect();
    let mut edits = vec![];
    for d in deltas.iter().filter(|d| wanted(&d.path) && !gone.contains(&&*d.path)) {
        let from = old.remove(&*d.path);
        let before = from.map_or(d.before, |from| from.before);
        edits.push(Edit { path: d.path.clone(), from: from.map(|from| from.path.clone()), before: before.map(|f| f.hash), after: d.after.map(|f| f.hash) });
    }
    Ok(edits)
}

/// One line for each file: `src/land.rs: land(a: Args, proof: Proof), was land(a: Args); body of retry()`.
pub fn in_words(source: &dyn Source, edits: &[Edit]) -> Result<Vec<String>> {
    let texts = edits.iter().map(|e| if e.before == e.after { Ok(None) } else { e.texts(source).map(Some) }).collect::<Result<Vec<_>>>()?;
    let one = |(e, texts): (&Edit, Option<[Option<Arc<[u8]>>; 2]>)| {
        let from = e.from.as_ref().map_or(String::new(), |from| format!(", was {from}"));
        // Without texts it was only moved, or is another kind of file now.
        let words = texts.map_or(String::new(), |[a, b]| format!(": {}", words(&e.path, a.as_deref(), b.as_deref()).join("; ")));
        format!("{}{from}{words}", e.path)
    };
    Ok(edits.par_iter().zip(texts).map(one).collect())
}

impl Edit {
    fn texts(&self, source: &dyn Source) -> Result<[Option<Arc<[u8]>>; 2]> {
        Ok([self.before.map(|h| source.blob(h)).transpose()?, self.after.map(|h| source.blob(h)).transpose()?])
    }

    /// The changed lines, each part under the name of the function it is in.
    pub fn lines(&self, source: &dyn Source, most: usize) -> Result<String> {
        let [before, after] = self.texts(source)?;
        let (before, after) = (before.unwrap_or_default(), after.unwrap_or_default());
        if !is_text(&before) || !is_text(&after) {
            return Ok(words(&self.path, Some(&before), Some(&after)).join("; "));
        }
        let symbols = knujia_code::outline(&self.path, &after);
        let (a, b) = (lines(&before), lines(&after));
        let mut out = String::new();
        // How far the new text is written out.
        let mut at: Option<usize> = None;
        let hunks = hunks(&a, &b);
        for (i, h) in hunks.iter().enumerate() {
            let size: usize = a[h.a.clone()].iter().chain(&b[h.b.clone()]).map(|line| line.len().min(LONGEST) + 1).sum();
            if out.len() + size > most {
                let left: usize = hunks[i..].iter().map(|h| h.a.len() + h.b.len()).sum();
                out += &format!("… {left} more changed lines\n");
                break;
            }
            let start = match at {
                Some(at) if h.b.start <= at + 4 => at,
                _ => {
                    at.into_iter().flat_map(|at| &b[at..at + 2]).for_each(|line| push(&mut out, ' ', line));
                    let name = knujia_code::at(&symbols, h.b.start + 1).map_or(String::new(), |s| format!(" {}", call(s)));
                    out += &format!("@@ {}{name}\n", h.b.start + 1);
                    h.b.start.saturating_sub(2)
                }
            };
            b[start..h.b.start].iter().for_each(|line| push(&mut out, ' ', line));
            a[h.a.clone()].iter().for_each(|line| push(&mut out, '-', line));
            b[h.b.clone()].iter().for_each(|line| push(&mut out, '+', line));
            at = Some(h.b.end);
        }
        Ok(out)
    }
}

/// The most things that are told about one file.
const MOST: usize = 10;
/// A longer line is cut.
const LONGEST: usize = 300;

fn push(out: &mut String, sign: char, line: &[u8]) {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end_matches(['\n', '\r']);
    out.push(sign);
    out.push_str(&line[..line.floor_char_boundary(LONGEST)]);
    out.push('\n');
}

/// What changed in a file, function by function. If its language isn't known, how many lines.
pub fn words(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<String> {
    let size = |data: &[u8]| format!("{} bytes", data.len());
    match (before, after) {
        (None, None) => vec![],
        (Some(_), None) => vec!["gone".into()],
        (None, Some(text)) if !is_text(text) => vec![format!("new, {}", size(text))],
        (None, Some(text)) => {
            let names = knujia_code::outline(path, text).iter().filter(|s| !s.name.contains("::") || s.kind == Kind::Function).map(call).collect::<Vec<_>>();
            let new = format!("new, {} lines", lines(text).len());
            vec![if names.is_empty() { new } else { format!("{new}: {}", some(names, 8)) }]
        }
        (Some(a), Some(b)) if !is_text(a) || !is_text(b) => vec![format!("{}, was {}", size(b), size(a))],
        (Some(a), Some(b)) => {
            let changes = knujia_code::changes(&knujia_code::outline(path, a), &knujia_code::outline(path, b));
            // Whoever only uses something doesn't care about its body, so those come last and short.
            let (bodies, others): (Vec<_>, Vec<_>) = changes.iter().partition(|c| c.change == Change::Body);
            let mut out: Vec<String> = others.iter().take(MOST).map(|c| one_line(&c.to_string(), 200)).collect();
            if others.len() > MOST {
                out.push(format!("{} more", others.len() - MOST));
            }
            if !bodies.is_empty() {
                out.push(format!("body of {}", some(bodies.iter().map(|c| called(&one_line(&c.name, 100), c.kind)), MOST)));
            }
            if !out.is_empty() {
                return out;
            }
            let hunks = hunks(&lines(a), &lines(b));
            let (gone, new) = hunks.iter().fold((0, 0), |(gone, new), h| (gone + h.a.len(), new + h.b.len()));
            vec![format!("+{new} -{gone} lines")]
        }
    }
}

/// `Queue::next()`
pub fn call(s: &Symbol) -> String {
    called(&one_line(&s.name, 100), s.kind)
}
