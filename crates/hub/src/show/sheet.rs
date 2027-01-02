//! The code as people read it, on the only page that has any: a file, and beside each part of it the
//! change that made it. A folder is a list.

use super::address::{Visit, spot};
use super::code::{Entry, directory};
use super::story::{load_changes, origin_ids};
use super::*;
use crate::project::Project;
use crate::view::{Landed, known};
use knujia_code::{Colour, colours};
use std::collections::HashMap;
use std::ops::Range;

/// What stands at an address that is a place in the code.
pub enum Place {
    File(Sheet),
    Folder { path: String, entries: Vec<Entry>, more: usize },
}

pub struct Sheet {
    pub path: String,
    /// How many bytes it has, if it is no text.
    pub is_data: Option<usize>,
    /// The number of its first line that is here, and how many there are in all of the file.
    pub first: usize,
    pub count: usize,
    pub lines: Vec<Line>,
    pub parts: Vec<Part>,
    /// Which lines were asked for.
    pub chosen: Option<Lines>,
}

/// The pieces that a line is made of.
pub type Line = Vec<(Option<Colour>, String)>;

/// Some lines, counted as in the sheet from 0, and what made most of them as they are.
pub struct Part {
    pub lines: Range<usize>,
    pub by: Option<Origin>,
}

#[derive(Clone)]
pub struct Origin {
    pub change: Landed,
    pub why: String,
}

/// More lines than this are for a program and not for a page.
const MOST_LINES: usize = 3000;
/// The same for the letters in one of them.
const LONGEST: usize = 2000;
const MOST_ENTRIES: usize = 1000;
/// What stands between two functions is a part of its own from this many lines on.
const FEW: usize = 3;

impl Project {
    /// What a person sees at an address, unless it is the id of something.
    pub fn place(&self, visit: &Visit, what: &str) -> Result<Place> {
        let what = what.trim_matches('/');
        self.visited(|view| {
            let mut look = Look::by(view, visit, what, None)?;
            let (spot, lines) = spot(&mut look, what)?;
            if let Some(Node::Dir(dir)) = look.node(&spot.path)? {
                let (entries, more) = directory(&look, &spot.path, dir, MOST_ENTRIES)?;
                return Ok(Place::Folder { path: spot.path, entries, more });
            }
            let f = look.file(&spot.path)?.ok_or_else(|| unknown(what))?;
            sheet(&look, &f, spot.part.map(|(_, s)| s.lines).or(lines)).map(Place::File)
        })
    }
}

fn sheet(look: &Look, f: &File, chosen: Option<Lines>) -> Result<Sheet> {
    let mut sheet = Sheet { path: f.path.clone(), is_data: None, first: 1, count: 0, lines: vec![], parts: vec![], chosen: None };
    if !is_text(&f.text) {
        sheet.is_data = Some(f.text.len());
        return Ok(sheet);
    }
    let text = f.str();
    sheet.count = text.split_inclusive('\n').count();
    if let Some(chosen) = chosen {
        if *chosen.start() > sheet.count.max(1) {
            return Err(unknown(&format!("{}:{}", f.path, chosen.start())));
        }
        // What is asked for is there, and something before it.
        if *chosen.end() > MOST_LINES {
            sheet.first = chosen.start().saturating_sub(MOST_LINES / 10).max(1);
        }
        sheet.chosen = Some(*chosen.start()..=(*chosen.end()).min(sheet.count));
    }
    sheet.lines = pieces(&f.path, &text, sheet.first - 1);
    if sheet.lines.is_empty() {
        return Ok(sheet);
    }
    let shown = sheet.first..sheet.first + sheet.lines.len();

    let from = origin_ids(look, f, shown.clone())?;
    let is_empty: Vec<bool> = sheet.lines.iter().map(|line| line.iter().all(|(_, text)| text.trim().is_empty())).collect();
    let mut winners: Vec<(Range<usize>, Option<ChangeId>)> = vec![];
    let mut needed: BTreeSet<Reverse<ChangeId>> = BTreeSet::new();
    for lines in blocks(&f.read(look.versions).outline, shown, &is_empty) {
        let mut most: HashMap<ChangeId, usize> = HashMap::new();
        from[lines.clone()].iter().flatten().for_each(|&id| *most.entry(id).or_default() += 1);
        // Of two with the same number of lines, the newer one.
        let by = most.into_iter().max_by_key(|(id, count)| (*count, *id)).map(|(id, _)| id);
        if let Some(id) = by {
            needed.insert(Reverse(id));
        }
        winners.push((lines, by));
    }
    let ids: Vec<ChangeId> = needed.into_iter().map(|Reverse(id)| id).collect();
    let raw_changes = load_changes(look.view, &ids)?;
    let mut changes = Vec::with_capacity(raw_changes.len());
    for change in raw_changes {
        changes.push(look.known(change)?);
    }
    let origin_map: HashMap<ChangeId, Origin> = ids
        .into_iter()
        .zip(known(look.view, &changes)?.into_iter().zip(changes))
        .map(|(orig_id, (change, c))| (orig_id, Origin { change, why: c.why }))
        .collect();
    for (lines, by) in winners {
        let by = by.and_then(|id| origin_map.get(&id).cloned());
        match sheet.parts.last_mut() {
            Some(last) if last.by.as_ref().map(|w| w.change.id) == by.as_ref().map(|w| w.change.id) || by.is_none() => last.lines.end = lines.end,
            _ => sheet.parts.push(Part { lines, by }),
        }
    }
    Ok(sheet)
}

/// The lines that are shown, cut into what has a colour and what has none. Nothing is made of the others:
/// there can be a million.
pub(super) fn pieces(path: &str, text: &str, before: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = vec![];
    let mut colours = colours(path, text.as_bytes()).into_iter().peekable();
    let mut start = text.split_inclusive('\n').take(before).map(str::len).sum();
    for line in text[start..].split_inclusive('\n').take(MOST_LINES) {
        let end = start + line.floor_char_boundary(line.trim_end_matches(['\n', '\r']).len().min(LONGEST));
        let (mut pieces, mut at) = (vec![], start);
        while let Some((range, colour)) = colours.peek() {
            let (from, to) = (range.start.max(at), range.end.min(end));
            if from < to {
                if at < from {
                    pieces.push((None, text[at..from].into()));
                }
                pieces.push((Some(*colour), text[from..to].into()));
                at = to;
            }
            // A comment can go on in the next line.
            if range.end > start + line.len() || range.start >= start + line.len() {
                break;
            }
            colours.next();
        }
        if at < end {
            pieces.push((None, text[at..end].into()));
        }
        if end + 2 < start + line.len() {
            pieces.push((None, "…".into()));
        }
        lines.push(pieces);
        start += line.len();
    }
    lines
}

/// The parts of a file: its functions and types, each with what little stands before it, and
/// elsewhere what stands together.
fn blocks(outline: &[Symbol], shown: Range<usize>, is_empty: &[bool]) -> Vec<Range<usize>> {
    let named: Vec<&Symbol> = outline.iter().filter(|s| s.kind != Kind::Value && shown.contains(s.lines.start())).collect();
    // One that has others in it isn't a part itself.
    let mut parts: Vec<Range<usize>> = vec![];
    for (i, s) in named.iter().enumerate() {
        let has_others = named.get(i + 1).is_some_and(|next| s.lines.contains(next.lines.start()));
        let (from, to) = (s.lines.start() - shown.start, s.lines.end().min(&(shown.end - 1)) + 1 - shown.start);
        if !has_others && parts.last().is_none_or(|last| last.end <= from) {
            parts.push(from..to);
        }
    }
    let mut cuts = vec![0];
    // Empty lines belong to what is above them.
    let next = |from: usize| (from..is_empty.len()).find(|at| !is_empty[*at]).unwrap_or(is_empty.len());
    let is_first = |at: &usize| !is_empty[*at] && (*at == 0 || is_empty[at - 1]);
    let has_none = parts.is_empty();
    let mut end = 0;
    for part in parts.into_iter().chain(std::iter::once(is_empty.len()..is_empty.len())) {
        let between = is_empty[end..part.start].iter().filter(|is_empty| !**is_empty).count();
        if between >= FEW || has_none {
            cuts.extend((end..part.start).filter(is_first).chain([next(end), part.start]));
        } else {
            // A few lines at the end belong to what is above them.
            cuts.push(if part.is_empty() { is_empty.len() } else { next(end) });
        }
        end = part.end;
    }
    cuts.push(is_empty.len());
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2).map(|two| two[0]..two[1]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_lines_that_are_shown_are_made() {
        let text = "\n".repeat(1_000_000);
        assert_eq!(pieces("a.txt", &text, 10).len(), MOST_LINES);
        assert_eq!(pieces("a.txt", &text, 999_990).len(), 10);
    }
}
