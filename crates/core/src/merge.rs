//! Three-way merges: of texts by lines, and of whole snapshots. `yours` is the work of one agent,
//! `trunk` is what has landed meanwhile, and `base` is what both started from.

use crate::diff::{Hunk, hunks, is_text, lines};
use crate::objects::{Delta, Draft, Edits, FileRef, Kind, Node, Source, diff_trees};
use crate::paths::fold_name;
use crate::{Hash, Result, sealed, words};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hasher};
use std::ops::Range;

/// One disagreement in a file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Region {
    /// Where it starts in the merged file, markers included.
    pub line: usize,
    /// Where it starts in your version.
    pub your_line: usize,
    pub base: String,
    pub yours: String,
    pub trunk: String,
}

words! {
    pub enum Clash {
        Content = "content",
        BothAdded = "both added",
        Binary = "binary",
        TrunkDeleted = "you changed, trunk deleted",
        YouDeleted = "you deleted, trunk changed",
        Path = "path clash",
        BothRenamed = "both renamed",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: Clash,
    /// What the workspace holds after a sync, and what is left to decide.
    pub detail: String,
    /// Set when the file has conflict markers to resolve.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<Region>,
}

#[derive(Debug, Default)]
pub struct TextMerge {
    pub text: Vec<u8>,
    pub regions: Vec<Region>,
    /// Short plain-English notes on how conflicts were solved automatically.
    pub resolved: Vec<String>,
}

/// What the conflict markers call the two sides.
#[derive(Clone, Debug)]
pub struct Labels {
    pub yours: String,
    pub trunk: String,
}

impl Default for Labels {
    fn default() -> Labels {
        Labels { yours: "your work".into(), trunk: "landed".into() }
    }
}

// Distinct from Git's own labels, so a file about merge conflicts isn't mistaken for one.
const OPEN: &str = "<<<<<<< yours: ";
const BASE: &str = "||||||| before";
const SPLIT: &str = "=======";
const CLOSE: &str = ">>>>>>> theirs: ";
/// Older hubs wrote this, and work from then still has it.
const OLD_CLOSE: &str = ">>>>>>> trunk: ";

fn closes(line: &[u8]) -> bool {
    [CLOSE, OLD_CLOSE].iter().any(|close| line.starts_with(close.as_bytes()))
}

/// Whether a line belongs to a collision, and not to the file.
pub fn is_marker(line: &[u8]) -> bool {
    line.starts_with(OPEN.as_bytes()) || closes(line) || [BASE, SPLIT].iter().any(|marker| line.trim_ascii_end() == marker.as_bytes())
}

pub fn has_markers(text: &[u8]) -> bool {
    text.split_inclusive(|c| *c == b'\n').any(|line| match line.first() {
        Some(b'<') => line.starts_with(OPEN.as_bytes()),
        Some(b'>') => closes(line),
        Some(b'|') => line.trim_ascii_end() == BASE.as_bytes(),
        _ => false,
    })
}

/// Merges two versions of a text. Works on bytes, so text that isn't valid UTF-8 survives.
///
/// Only resolves a conflict when the combined result is certain.
pub fn merge_text(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    merge_text_inner(base, yours, trunk, labels, false)
}

/// An older collision that nobody has settled: where its four markers stand.
struct Block {
    open: usize,
    base: usize,
    split: usize,
    close: usize,
}

/// Scans for complete conflict marker blocks, also noting whether any `OPEN` line or any marker
/// line appeared at all.
fn scan_markers(lines: &[&[u8]]) -> (Vec<Block>, bool, bool) {
    let mut blocks = vec![];
    let (mut any_open, mut any_marker) = (false, false);
    // The last line that may begin one, the last two that may be its first half, and what only lacks its
    // end. The other half of whatever begins after that may never come.
    let (mut open, mut half, mut nearly) = (None, None, None);
    for (i, line) in lines.iter().enumerate() {
        match line.first() {
            Some(b'<') if line.starts_with(OPEN.as_bytes()) => {
                any_open = true;
                any_marker = true;
                open = Some(i);
            }
            Some(b'|') if line.trim_ascii_end() == BASE.as_bytes() => {
                any_marker = true;
                half = open.map(|open| (open, i)).or(half);
            }
            Some(b'=') if line.trim_ascii_end() == SPLIT.as_bytes() => {
                any_marker = true;
                if let Some((open_at, base)) = half {
                    nearly = Some(Block { open: open_at, base, split: i, close: i });
                    (open, half) = (None, None);
                }
            }
            Some(b'>') if closes(line) => {
                any_marker = true;
                blocks.extend(nearly.take().map(|block| Block { close: i, ..block }));
                (open, half) = (None, None);
            }
            _ => {}
        }
    }
    (blocks, any_open, any_marker)
}

/// All that are complete. Anything else that looks like a marker is text: half of one that somebody
/// left, or an example in a document. If one marker could be two lines, more of it counts as written by
/// somebody, and less as what was there before.
fn marker_blocks(lines: &[&[u8]]) -> Vec<Block> {
    scan_markers(lines).0
}

/// Three versions of the same lines without the markers of older collisions: of the first what was there
/// before, and of the others both of the versions between them. A collision inside the markers of another
/// one would have the same lines in it several times, and nobody could tell which of them count.
fn without_markers<'a>(versions: [&[&'a [u8]]; 3]) -> [Vec<&'a [u8]>; 3] {
    let blocks = versions.map(marker_blocks);
    let texts = [0, 1, 2].map(|i| blocks[i].iter().map(|b| &versions[i][b.open..=b.close]).collect::<HashSet<_>>());
    [0, 1, 2].map(|i| {
        let (mut left, mut done) = (vec![], 0);
        for b in &blocks[i] {
            // What all three have has nothing to do with this.
            if texts.iter().all(|texts| texts.contains(&versions[i][b.open..=b.close])) {
                continue;
            }
            left.extend_from_slice(&versions[i][done..b.open]);
            if i == 0 {
                left.extend_from_slice(&versions[i][b.base + 1..b.split]);
            } else {
                left.extend_from_slice(&versions[i][b.open + 1..b.base]);
                left.extend_from_slice(&versions[i][b.split + 1..b.close]);
            }
            done = b.close + 1;
        }
        left.extend_from_slice(&versions[i][done..]);
        left
    })
}

fn push_unique(list: &mut Vec<String>, note: &str) {
    if !list.iter().any(|s| s == note) {
        list.push(note.to_string());
    }
}

fn hunks_have_marker(lines: &[&[u8]], hunks: &[Hunk]) -> bool {
    hunks.iter().any(|h| lines[h.b.clone()].iter().any(|l| is_marker(l)))
}

/// A change that only one side made.
struct Lone<'a> {
    yours: bool,
    /// What is new in it.
    new: HashMap<&'a [u8], usize>,
    /// Where it begins in the base, in your version and in trunk's.
    at: [usize; 3],
    /// Byte offset of `base[at[0]]` inside `base_bytes`.
    base_bytes_at: usize,
    /// How long the result was before it, in bytes and in lines.
    out: (usize, usize),
    /// Base range and emitted slice range (in `yours` or `trunk`), finalized if not absorbed by `twin`.
    base_range: Range<usize>,
    emitted: Range<usize>,
}

/// Per-line count deltas across changed hunks for algebraic `comes_back` detection.
#[derive(Default)]
struct LineDelta {
    dy: isize,
    dt: isize,
    dn: isize,
    inside: bool,
}

#[derive(Default)]
struct ComesBack<'a> {
    deltas: HashMap<&'a [u8], LineDelta>,
}

fn line_key(line: &[u8]) -> Option<&[u8]> {
    let trimmed = line.trim_ascii();
    trimmed.iter().any(in_word).then_some(trimmed)
}

impl<'a> ComesBack<'a> {
    fn add_dn(&mut self, lines: &[&'a [u8]], sign: isize) {
        for &line in lines {
            if let Some(key) = line_key(line) {
                self.deltas.entry(key).or_default().dn += sign;
            }
        }
    }

    fn mark_inside(&mut self, lines: &[&'a [u8]]) {
        for &line in lines {
            if let Some(key) = line_key(line) {
                self.deltas.entry(key).or_default().inside = true;
            }
        }
    }

    fn record_replacement(&mut self, old: &[&'a [u8]], emitted: &[&'a [u8]]) {
        self.add_dn(old, -1);
        self.add_dn(emitted, 1);
    }

    /// Exact algebraic equivalent of `comes_back` when no input conflict markers interfere:
    /// untouched lines have `dy = dt = dn = 0` and cannot satisfy `dn > min(dy, dt)`, so only lines
    /// touched by hunks can trigger, and `base` is scanned only if a candidate exists.
    fn triggers(mut self, base: &[&'a [u8]], y: &Side<'a>, t: &Side<'a>) -> bool {
        for h in &y.hunks {
            for &line in &base[h.a.clone()] {
                if let Some(key) = line_key(line) {
                    self.deltas.entry(key).or_default().dy -= 1;
                }
            }
            for &line in &y.lines[h.b.clone()] {
                if let Some(key) = line_key(line) {
                    self.deltas.entry(key).or_default().dy += 1;
                }
            }
        }
        for h in &t.hunks {
            for &line in &base[h.a.clone()] {
                if let Some(key) = line_key(line) {
                    self.deltas.entry(key).or_default().dt -= 1;
                }
            }
            for &line in &t.lines[h.b.clone()] {
                if let Some(key) = line_key(line) {
                    self.deltas.entry(key).or_default().dt += 1;
                }
            }
        }
        let mut candidates: HashMap<&'a [u8], usize> = self
            .deltas
            .iter()
            .filter(|(_, d)| {
                d.dy <= 0
                    && d.dt <= 0
                    && d.dy >= -1
                    && d.dt >= -1
                    && if d.inside { d.dn > 0 } else { d.dn > d.dy.min(d.dt) }
            })
            .map(|(&k, _)| (k, 0))
            .collect();
        if candidates.is_empty() {
            return false;
        }
        if candidates.len() == 1 {
            let &target = candidates.keys().next().expect("len is 1");
            let mut seen = 0usize;
            for &line in base {
                if line.trim_ascii() == target {
                    seen += 1;
                    if seen > 1 {
                        return false;
                    }
                }
            }
            return seen == 1;
        }
        let mut alive = candidates.len();
        for &line in base {
            if let Some(seen) = candidates.get_mut(line.trim_ascii()) {
                *seen += 1;
                if *seen == 2 {
                    alive -= 1;
                    if alive == 0 {
                        return false;
                    }
                }
            }
        }
        candidates.values().any(|&seen| seen == 1)
    }
}

/// How many collisions of a document are worth a look. Each look reads all of it.
const DOC_COLLISIONS: usize = 100;

fn merge_text_inner(base_bytes: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels, doc: bool) -> TextMerge {
    merge_text_with_hunks(base_bytes, yours, trunk, labels, doc).0
}

fn merge_text_with_hunks<'a>(base_bytes: &'a [u8], yours: &'a [u8], trunk: &'a [u8], labels: &Labels, doc: bool) -> (TextMerge, Vec<&'a [u8]>, Side<'a>, Side<'a>) {
    let base = lines(base_bytes);
    let (mut y, mut t) = (Side::new(&base, yours), Side::new(&base, trunk));
    let (blocks, base_open, base_marker) = scan_markers(&base);
    let (y_blocks, y_open, y_marker) = if base_marker || hunks_have_marker(&y.lines, &y.hunks) {
        scan_markers(&y.lines)
    } else {
        (vec![], false, false)
    };
    let (t_blocks, t_open, t_marker) = if base_marker || hunks_have_marker(&t.lines, &t.hunks) {
        scan_markers(&t.lines)
    } else {
        (vec![], false, false)
    };
    let any_open = base_open || y_open || t_open;
    let any_marker = base_marker || y_marker || t_marker;
    if !y_blocks.is_empty() {
        y.keep_whole(&y_blocks, |h| Hunk { a: h.b, b: h.a });
    }
    if !t_blocks.is_empty() {
        t.keep_whole(&t_blocks, |h| Hunk { a: h.b, b: h.a });
    }
    if !blocks.is_empty() {
        y.keep_whole(&blocks, |h| h);
        t.keep_whole(&blocks, |h| h);
    }
    if doc {
        y.keep_apart(&base, &t.hunks);
        t.keep_apart(&base, &y.hunks);
    }
    let [places, y_places, t_places] = [Places::default(), Places::default(), Places::default()];
    let mut out = Out { text: Vec::with_capacity(base_bytes.len().max(yours.len()).max(trunk.len())), count: 0 };
    let mut regions = vec![];
    let mut resolved = vec![];
    // Everything in the base before this is dealt with.
    let mut done = 0;
    let mut done_bytes = 0;
    // The last change, if only one side made it.
    let mut last: Option<Lone> = None;
    let mut asked = 0..DOC_COLLISIONS;
    let mut doc_state = DocState::default();
    let mut cb = ComesBack::default();
    while let Some(mut start) = [y.next(), t.next()].into_iter().flatten().map(|h| h.a.start).min() {
        let (mut y_start, mut t_start) = (y.position(start), t.position(start));
        let (y_first, t_first) = (y.at, t.at);
        let mut end = start;
        // Grow the range until neither side has another change in or touching it.
        loop {
            let before = (end, y.at, t.at);
            end = y.take(end);
            end = t.take(end);
            if before == (end, y.at, t.at) {
                break;
            }
        }
        let (y_changed, t_changed) = (y.at > y_first, t.at > t_first);
        let alone = y_changed != t_changed;
        let mut here = None;
        if alone {
            let (new, there, there_lines, at, other_first) = if y_changed {
                (&y.lines[y_start..y.position(end)], &t_places, &t.lines, t_start, t_first)
            } else {
                (&t.lines[t_start..t.position(end)], &y_places, &y.lines, y_start, y_first)
            };
            let old = &base[start..end];
            if other_first > 0
                && new
                    .iter()
                    .chain(old)
                    .find_map(|line| indent(line))
                    .is_some_and(|within| within > 0 && places.is_elsewhere(&base, start, there, there_lines, at, within))
            {
                return (whole_conflict(base_bytes, yours, trunk, labels), base, y, t);
            }
            here = Some(new_lines(old, new));
        }
        // Both may have added the same block, one before a blank line or a brace and one after it. Then it
        // is one collision, with both in it.
        let prev = last.take();
        let twin = prev.as_ref().is_some_and(|prev| {
            prev.yours != y_changed && !base[done..start].iter().any(|l| l.iter().any(in_word)) && here.as_ref().is_some_and(|here| is_same_block(&prev.new, here))
        });
        if twin {
            let prev = prev.expect("twin requires prev");
            [start, y_start, t_start] = prev.at;
            out.text.truncate(prev.out.0);
            out.count = prev.out.1;
            done = start;
            done_bytes = prev.base_bytes_at;
        } else if let Some(prev) = prev
            && !any_open
        {
            let emitted = if prev.yours { &y.lines[prev.emitted] } else { &t.lines[prev.emitted] };
            cb.record_replacement(&base[prev.base_range], emitted);
        }
        let gap_bytes: usize = base[done..start].iter().map(|l| l.len()).sum();
        out.extend_raw(&base_bytes[done_bytes..done_bytes + gap_bytes], start - done);
        let start_bytes = done_bytes + gap_bytes;
        let old_bytes: usize = base[start..end].iter().map(|l| l.len()).sum();
        done = end;
        done_bytes = start_bytes + old_bytes;
        let (y_lines, t_lines) = (y_start..y.position(end), t_start..t.position(end));
        last = here.filter(|_| !twin).map(|new| Lone {
            yours: y_changed,
            new,
            at: [start, y_start, t_start],
            base_bytes_at: start_bytes,
            out: (out.text.len(), out.count),
            base_range: start..end,
            emitted: if y_changed { y_lines.clone() } else { t_lines.clone() },
        });
        let old = &base[start..end];
        let (mine, theirs) = (&y.lines[y_lines.clone()], &t.lines[t_lines.clone()]);
        if twin {
            emit_conflict_zealous(old, mine, theirs, y_start, labels, &mut out, &mut regions, (!any_open).then_some(&mut cb));
            continue;
        }
        if !t_changed || mine == theirs {
            out.extend(mine);
            if !any_open && !alone {
                cb.record_replacement(old, mine);
            }
        } else if !y_changed {
            out.extend(theirs);
        } else if let Some((one, why)) = resolve_certain(old, mine, theirs) {
            push_unique(&mut resolved, why);
            out.extend(one);
            if !any_open {
                cb.record_replacement(old, one);
            }
        } else if doc
            && asked.next().is_some()
            && let Some((both, why)) = doc_state.resolve(&base, start..end, (&y, y_first, y_lines), (&t, t_first, t_lines))
        {
            push_unique(&mut resolved, why);
            out.extend(&both);
            if !any_open {
                cb.record_replacement(old, &both);
            }
        } else {
            emit_conflict_zealous(old, mine, theirs, y_start, labels, &mut out, &mut regions, (!any_open).then_some(&mut cb));
        }
    }
    if let Some(prev) = last.take()
        && !any_open
    {
        let emitted = if prev.yours { &y.lines[prev.emitted] } else { &t.lines[prev.emitted] };
        cb.record_replacement(&base[prev.base_range], emitted);
    }
    debug_assert_eq!(done_bytes + base[done..].iter().map(|l| l.len()).sum::<usize>(), base_bytes.len());
    out.extend_raw(&base_bytes[done_bytes..], base.len() - done);
    let is_back = if !any_open && (regions.is_empty() || !any_marker) {
        cb.triggers(&base, &y, &t)
    } else {
        comes_back([&base, &y.lines, &t.lines], &out.text)
    };
    if is_back {
        return (whole_conflict(base_bytes, yours, trunk, labels), base, y, t);
    }
    (TextMerge { text: out.text, regions, resolved }, base, y, t)
}

/// A text with each collision settled by taking one side: yours if that is 0, or trunk's.
fn settle(text: &[u8], side: usize) -> Vec<u8> {
    let all = lines(text);
    let (mut out, mut done) = (vec![], 0);
    for b in marker_blocks(&all) {
        out.extend_from_slice(&all[done..b.open]);
        out.extend_from_slice(if side == 0 { &all[b.open + 1..b.base] } else { &all[b.split + 1..b.close] });
        done = b.close + 1;
    }
    out.extend_from_slice(&all[done..]);
    out.concat()
}

/// Whether a line that was there once has come back: one side deleted it and the other moved it, or both
/// moved it to different places. No lines collide then. Whoever settles what is between markers sees the
/// line there, but not that it is twice elsewhere.
fn comes_back(versions: [&[&[u8]]; 3], merged: &[u8]) -> bool {
    let [base, yours, trunk] = versions.map(|lines| count(lines).0);
    let (now, inside) = count(&lines(merged));
    base.into_iter().filter(|(_, was)| *was == 1).any(|(line, _)| {
        let [yours, trunk] = [&yours, &trunk].map(|side| side.get(line).copied().unwrap_or(0));
        yours.max(trunk) < 2 && now.get(line).is_some_and(|now| *now > yours.min(trunk).max(inside.contains(line).into()))
    })
}

/// How far in a line begins, if it says anything.
fn indent(line: &[u8]) -> Option<usize> {
    line.iter().position(|c| !c.is_ascii_whitespace())
}

/// How many lines around another one are looked at.
const DEEP: usize = 50;

/// How many direct backward steps `Places` takes before building the full jump table.
const PLACES_WALK_BUDGET: usize = 2048;

/// What the lines of a text are in: the function, the class around it. Built lazily so merges with
/// few or unindented edits avoid scanning the whole file.
#[derive(Default)]
struct Places<'a> {
    /// For each line the last one before it that is further out, and is one that something can be in.
    around: OnceCell<Vec<Option<usize>>>,
    walk_steps: Cell<usize>,
    times: OnceCell<HashMap<&'a [u8], usize>>,
    has_one_queries: Cell<usize>,
}

impl<'a> Places<'a> {
    fn build_around(lines: &[&[u8]]) -> Vec<Option<usize>> {
        let mut around: Vec<Option<usize>> = Vec::with_capacity(lines.len());
        for at in 0..lines.len() {
            let entry = match (indent(lines[at]), at.checked_sub(1)) {
                (Some(within), _) => Self::further_out_table(lines, &around, at, within),
                // Many blank lines are one step, or each edit among them would walk past all of them.
                (None, Some(before)) if indent(lines[before]).is_none() => around[before],
                (None, before) => before,
            };
            around.push(entry);
        }
        around
    }

    /// The last line before `at` that begins further out than `within`. What only closes something, or
    /// is for a preprocessor, holds nothing.
    fn further_out_table(lines: &[&[u8]], around: &[Option<usize>], at: usize, within: usize) -> Option<usize> {
        let mut now = at.checked_sub(1);
        while let Some(at) = now.filter(|at| {
            let line = lines[*at];
            line.starts_with(b"#") || !line.iter().any(in_word) || indent(line).is_none_or(|here| here >= within)
        }) {
            now = around[at];
        }
        now
    }

    /// The lines that something is in that begins `within` and comes before the line `at`.
    fn around(&self, lines: &[&'a [u8]], at: usize, within: usize) -> Vec<&'a [u8]> {
        if within == 0 || at == 0 {
            return vec![];
        }
        if let Some(table) = self.around.get() {
            return std::iter::successors(Self::further_out_table(lines, table, at, within), |at| table[*at])
                .take(DEEP)
                .map(|at| lines[at].trim_ascii())
                .collect();
        }
        // Walk backwards directly while total work stays small; fall back to the O(N) jump table if
        // many blank/deeply-indented lines accumulate.
        let mut out = vec![];
        let mut limit = within;
        let mut i = at;
        let mut steps = self.walk_steps.get();
        while i > 0 && limit > 0 && out.len() < DEEP {
            steps += 1;
            if steps > PLACES_WALK_BUDGET {
                self.walk_steps.set(steps);
                let table = self.around.get_or_init(|| Self::build_around(lines));
                return std::iter::successors(Self::further_out_table(lines, table, at, within), |at| table[*at])
                    .take(DEEP)
                    .map(|at| lines[at].trim_ascii())
                    .collect();
            }
            i -= 1;
            let line = lines[i];
            if let Some(h) = indent(line)
                && h < limit
            {
                limit = h;
                if !line.starts_with(b"#") && line.iter().any(in_word) {
                    out.push(line.trim_ascii());
                }
            }
        }
        self.walk_steps.set(steps);
        out
    }

    /// Whether this line is there, and only once. Of two equal ones nobody knows which is which.
    fn has_one(&self, lines: &[&'a [u8]], target: &[u8]) -> bool {
        if let Some(times) = self.times.get() {
            return times.get(target) == Some(&1);
        }
        let queries = self.has_one_queries.get();
        if queries < 4 {
            self.has_one_queries.set(queries + 1);
            let mut found = 0usize;
            for line in lines {
                if line.trim_ascii() == target {
                    found += 1;
                    if found > 1 {
                        return false;
                    }
                }
            }
            return found == 1;
        }
        let count = || {
            lines.iter().fold(HashMap::new(), |mut times, line| {
                *times.entry(line.trim_ascii()).or_default() += 1;
                times
            })
        };
        self.times.get_or_init(count).get(target) == Some(&1)
    }

    /// Whether an edit made here comes into something else there. Many functions look alike, so the lines
    /// around an edit can fit to another one. What only has another name now is still the same: then the old
    /// one is gone, and the new one wasn't there.
    fn is_elsewhere(&self, lines: &[&'a [u8]], at: usize, there: &Places<'a>, there_lines: &[&'a [u8]], at_there: usize, within: usize) -> bool {
        if within == 0 {
            return false;
        }
        let (before, now) = (self.around(lines, at, within), there.around(there_lines, at_there, within));
        if before == now {
            return false;
        }
        let new: Vec<_> = now.iter().filter(|line| !before.contains(line)).collect();
        before.iter().filter(|line| !now.contains(line)).any(|old| {
            new.iter().any(|new| {
                self.has_one(lines, old) && there.has_one(there_lines, old) || self.has_one(lines, new) && there.has_one(there_lines, new)
            })
        })
    }
}

/// Whether two changes add the same, or nearly the same block. Lines without a word are in every block.
fn is_same_block(a: &HashMap<&[u8], usize>, b: &HashMap<&[u8], usize>) -> bool {
    let shared: usize = a.iter().map(|(line, count)| b.get(line).unwrap_or(&0).min(count)).sum();
    let smaller = a.values().sum::<usize>().min(b.values().sum());
    smaller > 0 && a == b || smaller >= 2 && shared == smaller || smaller >= 4 && shared * 2 >= smaller
}

/// Whether this is part of a word, in whatever language: what isn't ASCII has no other meaning in code.
fn in_word(c: &u8) -> bool {
    c.is_ascii_alphanumeric() || *c == b'_' || !c.is_ascii()
}

/// How often each line with a word in it is there more often than before.
fn new_lines<'a>(old: &[&'a [u8]], now: &[&'a [u8]]) -> HashMap<&'a [u8], usize> {
    let mut count = HashMap::new();
    for line in now.iter().map(|l| l.trim_ascii()).filter(|l| l.iter().any(in_word)) {
        *count.entry(line).or_default() += 1;
    }
    for line in old {
        count.entry(line.trim_ascii()).and_modify(|count: &mut usize| *count = count.saturating_sub(1));
    }
    count
}

/// How often each line with a word in it is there, and which are between markers. Those count as once.
/// What only was there before doesn't: it's gone, whichever side somebody takes.
fn count<'a>(lines: &[&'a [u8]]) -> (HashMap<&'a [u8], usize>, HashSet<&'a [u8]>) {
    let says = |line: &&'a [u8]| Some(line.trim_ascii()).filter(|line| line.iter().any(in_word));
    let (mut count, mut inside) = (HashMap::new(), HashSet::new());
    let mut from = 0;
    for b in marker_blocks(lines) {
        lines[from..b.open].iter().filter_map(says).for_each(|line| *count.entry(line).or_default() += 1);
        inside.extend(lines[b.open + 1..b.base].iter().chain(&lines[b.split + 1..b.close]).filter_map(says));
        from = b.close + 1;
    }
    lines[from..].iter().filter_map(says).for_each(|line| *count.entry(line).or_default() += 1);
    inside.iter().for_each(|line| _ = count.entry(line).or_insert(1));
    (count, inside)
}

/// Emits a conflict minimizing its scope zealously: lines common to both sides at the edges OR
/// between two real differences are emitted outside the conflict markers. Runs in linear/O(N log N) time and is symmetric in `mine` and `theirs`.
#[allow(clippy::too_many_arguments)]
fn emit_conflict_zealous<'a>(
    old: &[&'a [u8]],
    mine: &[&'a [u8]],
    theirs: &[&'a [u8]],
    y_start: usize,
    labels: &Labels,
    out: &mut Out,
    regions: &mut Vec<Region>,
    mut cb: Option<&mut ComesBack<'a>>,
) {
    let marked = [mine, theirs];
    let [old, mine, theirs] = &without_markers([old, mine, theirs]);
    if let Some(cb) = cb.as_deref_mut() {
        cb.add_dn(old, -1);
    }
    if mine == theirs {
        // An older collision that one side has settled is settled. If both still have one here, it stays.
        let is_open = marked.iter().all(|side| !marker_blocks(side).is_empty());
        let emitted = if is_open { marked[0] } else { mine };
        if let Some(cb) = cb {
            cb.add_dn(emitted, 1);
        }
        return out.extend(emitted);
    }
    let head = mine.iter().zip(theirs).take_while(|(a, b)| a == b).count();
    let tail = mine[head..].iter().rev().zip(theirs[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    out.extend(&mine[..head]);
    if let Some(cb) = cb.as_deref_mut() {
        cb.add_dn(&mine[..head], 1);
    }
    let old_head = old.iter().zip(&mine[..head]).take_while(|(a, b)| a == b).count();
    let old_tail = old[old_head..]
        .iter()
        .rev()
        .zip(mine[mine.len() - tail..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let o = &old[old_head..old.len() - old_tail];
    let m = &mine[head..mine.len() - tail];
    let t = &theirs[head..theirs.len() - tail];

    let text = |ls: &[&[u8]]| String::from_utf8_lossy(&ls.concat()).into_owned();
    let (first, swapped) = if m <= t { (m, false) } else { (t, true) };
    let second = if swapped { m } else { t };
    let raw = hunks(first, second);
    let pairs: Vec<(Range<usize>, Range<usize>)> = if swapped {
        raw.into_iter().map(|h| (h.b, h.a)).collect()
    } else {
        raw.into_iter().map(|h| (h.a, h.b)).collect()
    };

    // What both have in the middle parts a collision in two, if it's clear what was there before in each:
    // if nothing was, or if the same lines were there too.
    let o_hunks = if !o.is_empty() && pairs.len() >= 2 { hunks(o, first) } else { vec![] };
    let in_old = |both: Range<usize>| {
        let after = o_hunks.partition_point(|h| h.b.end <= both.start);
        let free = o_hunks.get(after).is_none_or(|h| h.b.start >= both.end);
        free.then(|| after.checked_sub(1).map_or(both.start, |before| both.start - o_hunks[before].b.end + o_hunks[before].a.end))
    };
    let (mut from, mut o_from) = ((0, 0), 0);
    for (i, (mr, tr)) in pairs.iter().enumerate() {
        let next = pairs.get(i + 1);
        let len = next.map_or(0, |next| next.0.start - mr.end);
        let o_to = match next {
            None => o.len(),
            Some(_) if o.is_empty() => 0,
            Some(_) => match in_old(if swapped { tr.end..tr.end + len } else { mr.end..mr.end + len }) {
                Some(to) => to,
                None => continue,
            },
        };
        let (sub_o, sub_m, sub_t) = (&o[o_from..o_to], &m[from.0..mr.end], &t[from.1..tr.end]);
        regions.push(Region {
            line: out.count + 1,
            your_line: y_start + head + from.0 + 1,
            base: text(sub_o),
            yours: text(sub_m),
            trunk: text(sub_t),
        });
        out.marker(OPEN, &labels.yours);
        out.extend(sub_m);
        out.marker(BASE, "");
        out.extend(sub_o);
        out.marker(SPLIT, "");
        out.extend(sub_t);
        out.marker(CLOSE, &labels.trunk);
        out.extend(&m[mr.end..mr.end + len]);
        if let Some(cb) = cb.as_deref_mut() {
            cb.mark_inside(sub_m);
            cb.mark_inside(sub_t);
            cb.add_dn(&m[mr.end..mr.end + len], 1);
        }
        (from, o_from) = ((mr.end + len, tr.end + len), if o.is_empty() { 0 } else { o_to + len });
    }
    out.extend(&mine[mine.len() - tail..]);
    if let Some(cb) = cb {
        cb.add_dn(&mine[mine.len() - tail..], 1);
    }
}

/// One of the two versions, and how far the merge has come in it.
struct Side<'a> {
    lines: Vec<&'a [u8]>,
    hunks: Vec<Hunk>,
    /// The next change.
    at: usize,
}

impl<'a> Side<'a> {
    fn new(base: &[&'a [u8]], text: &'a [u8]) -> Side<'a> {
        let lines = lines(text);
        Side { hunks: hunks(base, &lines), lines, at: 0 }
    }

    fn next(&self) -> Option<&Hunk> {
        self.hunks.get(self.at)
    }

    /// Where a line of the base is in this version, as far as changes have been taken.
    fn position(&self, line: usize) -> usize {
        match self.at.checked_sub(1).map(|i| &self.hunks[i]) {
            Some(h) => line - h.a.end + h.b.end,
            None => line,
        }
    }

    /// Makes one change of all that touch a block, and of the whole block. `turn` gives a change with the
    /// range first in which the blocks are, and back.
    fn keep_whole(&mut self, blocks: &[Block], turn: fn(Hunk) -> Hunk) {
        let mut blocks = blocks.iter().peekable();
        let mut whole: Vec<Hunk> = vec![];
        for mut h in std::mem::take(&mut self.hunks).into_iter().map(turn) {
            // The last one has grown over a block that this one is in too.
            if let Some(last) = whole.pop_if(|last| last.a.end > h.a.start) {
                let end = last.a.end.max(h.a.end);
                h = Hunk { a: last.a.start..end, b: last.b.start..h.b.end + (end - h.a.end) };
            }
            while blocks.next_if(|block| block.close < h.a.start).is_some() {}
            while let Some(block) = blocks.next_if(|block| block.open < h.a.end) {
                let (start, end) = (h.a.start.min(block.open), h.a.end.max(block.close + 1));
                h = Hunk { a: start..end, b: h.b.start - (h.a.start - start)..h.b.end + (end - h.a.end) };
            }
            whole.push(h);
        }
        self.hunks = whole.into_iter().map(turn).collect();
    }

    /// In a document, a new paragraph above one that the other side changed has nothing to do with it: an
    /// empty line is between them. The line above the new one is empty too, and which of the two is new
    /// can be chosen, so it's that one. Not beside a heading: what was unreleased can be under a release
    /// now.
    fn keep_apart(&mut self, base: &[&[u8]], other: &[Hunk]) {
        let has_heading = |h: &Hunk| base[h.a.clone()].iter().any(|line| doc_heading_level(line).is_some());
        let mut others = other.iter().filter(|h| !h.a.is_empty() && !h.b.is_empty() && !has_heading(h)).peekable();
        let (mut at, mut is_code) = (0, false);
        for h in self.hunks.iter_mut().filter(|h| h.a.is_empty() && h.a.start > 0) {
            let (p, new) = (h.a.start, h.b.clone());
            is_code ^= !fences_balanced(&base[at..p]);
            at = p;
            while others.next_if(|h| h.a.start < p).is_some() {}
            let above = base[p - 1];
            if !is_code && others.peek().is_some_and(|h| h.a.start == p) && above.trim_ascii().is_empty() && above == self.lines[new.end - 1] {
                *h = Hunk { a: p - 1..p - 1, b: new.start - 1..new.end - 1 };
            }
        }
    }

    /// Takes the changes in or touching a range of the base that ends at `end`.
    fn take(&mut self, mut end: usize) -> usize {
        while let Some(h) = self.next().filter(|h| h.a.start <= end) {
            end = end.max(h.a.end);
            self.at += 1;
        }
        end
    }
}

#[derive(Default)]
struct Out {
    text: Vec<u8>,
    count: usize,
}

impl Out {
    fn extend(&mut self, lines: &[&[u8]]) {
        lines.iter().for_each(|line| self.line(line));
    }

    /// Appends a contiguous slice of lines already separated by `\n` (except possibly the last),
    /// matching `extend` without per-line boundary checks.
    fn extend_raw(&mut self, bytes: &[u8], line_count: usize) {
        if line_count == 0 {
            return;
        }
        if self.text.last().is_some_and(|c| *c != b'\n') {
            self.text.push(b'\n');
        }
        self.text.extend_from_slice(bytes);
        self.count += line_count;
    }

    fn line(&mut self, line: &[u8]) {
        // The last line of a file may have no line break. If something follows, it needs one.
        if self.text.last().is_some_and(|c| *c != b'\n') {
            self.text.push(b'\n');
        }
        self.text.extend_from_slice(line);
        self.count += 1;
    }

    fn marker(&mut self, marker: &str, label: &str) {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        self.line(format!("{marker}{label}\n").as_bytes());
    }
}

/// The version that has what both did, if that is certain, and how it was found.
fn resolve_certain<'a, 'b>(old: &[&'a [u8]], mine: &'b [&'a [u8]], theirs: &'b [&'a [u8]]) -> Option<(&'b [&'a [u8]], &'static str)> {
    if let Some(more) = resolve_shared_edge(old, mine, theirs) {
        return Some((more, "same change plus more"));
    }
    resolve_whitespace(old, mine, theirs).map(|formatted| (formatted, "whitespace normalized"))
}

/// Both made the same change at one edge, and one of them did something else after it. Gives that one.
fn resolve_shared_edge<'a, 'b>(old: &[&'a [u8]], mine: &'b [&'a [u8]], theirs: &'b [&'a [u8]]) -> Option<&'b [&'a [u8]]> {
    let sides = [(mine, theirs), (theirs, mine)];
    if old.is_empty() {
        // Both added the same block, and one of them another one next to it.
        let is_block = |ls: &[&[u8]]| ls.iter().filter(|l| !l.trim_ascii().is_empty()).count() >= 3 && is_balanced(ls);
        let is_pair = |first: &[&[u8]], second: &[&[u8]]| {
            let ends = [first.last(), second.first()];
            ends.iter().flatten().any(|l| l.trim_ascii().is_empty()) && is_block(first) && is_block(second) && block_identity(first) != block_identity(second)
        };
        let has_another = |(less, more): &(&[&[u8]], &[&[u8]])| {
            more.strip_prefix(*less).is_some_and(|rest| is_pair(less, rest)) || more.strip_suffix(*less).is_some_and(|rest| is_pair(rest, less))
        };
        return sides.into_iter().find(has_another).map(|(_, more)| more);
    }
    // Whether `less` is `old` with only the change that both made to its first line. It has to be clear what
    // that took the place of, or `less` may have deleted something there that `more` has edited. If `more`
    // also has something new that is like it, that may be what became of it.
    let is_less = |old: &[&[u8]], less: &[&[u8]], more: &[&[u8]], shared: usize| {
        let (same, rest) = less.split_at(shared);
        let (Some([was]), [now]) = (old.strip_suffix(rest), same) else { return false };
        let is_there = || new_lines(rest, &more[shared..]).iter().any(|(line, count)| *count > 0 && is_alike(was, line));
        !rest.is_empty() && was != now && is_alike(was, now) && !is_there()
    };
    let head = mine.iter().zip(theirs).take_while(|(a, b)| a == b).count();
    let tail = mine[head..].iter().rev().zip(theirs[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let turned = |ls: &[&'a [u8]]| ls.iter().rev().copied().collect::<Vec<_>>();
    let at_the_top = sides.into_iter().find(|(less, more)| is_less(old, less, more, head));
    at_the_top.or_else(|| sides.into_iter().find(|(less, more)| is_less(&turned(old), &turned(less), &turned(more), tail))).map(|(_, more)| more)
}

/// Whether one line may have become the other: they share half of their words.
fn is_alike(a: &[u8], b: &[u8]) -> bool {
    let [a, b] = [a, b].map(|line| line.split(|c| !in_word(c)).filter(|word| !word.is_empty()).collect::<HashSet<_>>());
    !a.is_empty() && a.intersection(&b).count() * 2 >= a.len().max(b.len())
}

/// One side only changed the whitespace at the end of lines, or both made the same change with other blank
/// lines around it.
fn resolve_whitespace<'a, 'b>(old: &[&[u8]], mine: &'b [&'a [u8]], theirs: &'b [&'a [u8]]) -> Option<&'b [&'a [u8]]> {
    let [o, m, t] = [old, mine, theirs].map(|ls| ls.iter().map(|l| l.trim_ascii_end()).collect::<Vec<_>>());
    if !o.is_empty() && (m == o) != (t == o) {
        return Some(if m == o { theirs } else { mine });
    }
    let [o, m, t] = [o, m, t].map(|ls| ls.into_iter().filter(|l| !l.is_empty()).collect::<Vec<_>>());
    // The one with more blank lines, and then the one without spaces at the end of lines.
    (!m.is_empty() && m == t && m != o).then_some(if (mine.len(), Reverse(mine)) >= (theirs.len(), Reverse(theirs)) { mine } else { theirs })
}

/// Extracts a defined key or top-level declaration identifier from a block's opening line so two
/// versions of the same key/function/test are never kept side by side.
fn block_identity<'a>(lines: &[&'a [u8]]) -> Option<&'a [u8]> {
    // Skip blank lines, doc comments, and attributes/decorators (`#[...]`, `@Test`, `/* ... */`, `///`).
    let mut in_block_comment = false;
    let mut sig = None;
    for line in lines {
        let l = line.trim_ascii();
        if l.is_empty() {
            continue;
        }
        if in_block_comment {
            if l.windows(2).any(|w| w == b"*/") {
                in_block_comment = false;
            }
            continue;
        }
        if l.starts_with(b"/*") {
            if !l.windows(2).any(|w| w == b"*/") {
                in_block_comment = true;
            }
            continue;
        }
        if l.starts_with(b"#[") || l.starts_with(b"@") || l.starts_with(b"//") {
            continue;
        }
        sig = Some(l);
        break;
    }
    let sig = sig?;
    // Key-value assignment (`key = ...`, `"key": ...`, `key: ...`), never `::` or `==`/`!=`/`<=`/`>=`.
    for i in 0..sig.len() {
        let c = sig[i];
        let prev = i.checked_sub(1).map(|p| sig[p]);
        let next = sig.get(i + 1).copied();
        let is_single_eq = c == b'=' && !matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) && next != Some(b'=') && next != Some(b'>');
        let is_single_colon = c == b':' && prev != Some(b':') && next != Some(b':');
        if is_single_eq || is_single_colon {
            let lhs = sig[..i].trim_ascii();
            if !lhs.is_empty()
                && !lhs.contains(&b'(')
                && lhs.len() <= 80
                && !lhs.starts_with(b"if ")
                && !lhs.starts_with(b"for ")
                && !lhs.starts_with(b"while ")
                && !lhs.starts_with(b"return ")
            {
                return Some(lhs);
            }
            break;
        }
    }
    Some(sig)
}

/// Documents that have no grammar here, but lists and headings.
fn is_doc_path(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default();
    ["md", "markdown", "adoc", "asciidoc", "rst"].iter().any(|doc| end.eq_ignore_ascii_case(doc))
}

fn is_code_fence(line: &[u8]) -> bool {
    let t = line.trim_ascii_start();
    t.starts_with(b"```") || t.starts_with(b"~~~")
}

fn fences_balanced(ls: &[&[u8]]) -> bool {
    ls.iter().filter(|l| is_code_fence(l)).count().is_multiple_of(2)
}

fn doc_bullet_indent(line: &[u8]) -> Option<usize> {
    let indent = line.iter().take_while(|b| **b == b' ' || **b == b'\t').count();
    let rest = &line[indent..];
    (rest.starts_with(b"* ") || rest.starts_with(b"- ") || rest.starts_with(b"+ ")).then_some(indent)
}

fn doc_heading_level(line: &[u8]) -> Option<usize> {
    if line.starts_with(b"#") {
        let n = line.iter().take_while(|b| **b == b'#').count();
        return (1..=6).contains(&n).then_some(n).filter(|_| line.get(n) == Some(&b' '));
    }
    if line.starts_with(b"=") {
        let n = line.iter().take_while(|b| **b == b'=').count();
        return (1..=6).contains(&n).then_some(n).filter(|_| line.get(n) == Some(&b' '));
    }
    None
}

/// Returns the bullet indentation if `ls` consists exclusively of one or more complete bullet list
/// items at that indent (including indented continuation paragraphs and fenced code blocks).
fn doc_list_indent(ls: &[&[u8]]) -> Option<usize> {
    if !fences_balanced(ls) {
        return None;
    }
    let first = ls.iter().copied().find(|l| !l.trim_ascii().is_empty())?;
    let indent = doc_bullet_indent(first)?;
    let mut in_fence = false;
    for &line in ls {
        if is_code_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.trim_ascii().is_empty() {
            continue;
        }
        if doc_heading_level(line).is_some() {
            return None;
        }
        if let Some(bi) = doc_bullet_indent(line) {
            if bi < indent {
                return None;
            }
            continue;
        }
        let leading = line.iter().take_while(|b| **b == b' ' || **b == b'\t').count();
        if leading <= indent {
            return None;
        }
    }
    Some(indent)
}

/// Returns the heading level if `ls` consists of one or more complete sections starting at `level`.
fn doc_section_level(ls: &[&[u8]]) -> Option<usize> {
    if !fences_balanced(ls) {
        return None;
    }
    let first = ls.iter().copied().find(|l| !l.trim_ascii().is_empty())?;
    let level = doc_heading_level(first)?;
    let mut in_fence = false;
    for &line in ls {
        if is_code_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && doc_heading_level(line).is_some_and(|lv| lv < level) {
            return None;
        }
    }
    Some(level)
}

/// Monotonic heading stack advanced forward across a document, equivalent to the enclosing headings
/// before `pos` (outermost to innermost).
#[derive(Default)]
struct HeadingCursor<'a> {
    at: usize,
    stack: Vec<(usize, &'a [u8])>,
}

impl<'a> HeadingCursor<'a> {
    fn advance(&mut self, lines: &[&'a [u8]], pos: usize) -> &[(usize, &'a [u8])] {
        for &line in &lines[self.at..pos] {
            if let Some(lv) = doc_heading_level(line) {
                while self.stack.last().is_some_and(|(top, _)| *top >= lv) {
                    self.stack.pop();
                }
                self.stack.push((lv, line.trim_ascii()));
            }
        }
        self.at = pos;
        &self.stack
    }
}

/// Whether the last item or section in `ls` ends there, and doesn't go on in what comes next. A
/// blank line that was there before can cut a new entry in two, and its first half looks whole.
fn doc_whole_next(ls: &[&[u8]], section_level: Option<usize>, next: Option<&[u8]>) -> bool {
    let Some(next) = next else { return true };
    let next_level = doc_heading_level(next);
    if let Some(level) = section_level {
        return next_level.is_some_and(|next| next <= level);
    }
    let indent = |l: &[u8]| l.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
    match ls.iter().rev().find_map(|l| doc_bullet_indent(l)) {
        Some(bullet) => next_level.is_some() || indent(next) <= bullet,
        None => true,
    }
}

/// The lines that begin an item or a section.
fn doc_openings<'a>(ls: &[&'a [u8]]) -> HashSet<&'a [u8]> {
    ls.iter().filter(|l| doc_bullet_indent(l).is_some() || doc_heading_level(l).is_some()).map(|l| l.trim_ascii()).collect()
}

fn join_doc_blocks<'a>(first: &[&'a [u8]], second: &[&'a [u8]], blank_between: bool) -> Vec<&'a [u8]> {
    let has_gap = [first.last(), second.first()].iter().flatten().any(|l| l.trim_ascii().is_empty());
    let gap: &[&[u8]] = if blank_between && !has_gap { &[b"\n"] } else { &[] };
    [first, gap, second].concat()
}

/// The numbers of issues in it, like `#123`. Two entries about the same one are two versions of one.
fn doc_refs<'a>(ls: &[&'a [u8]]) -> HashSet<&'a [u8]> {
    let is_ref = |word: &&[u8]| word.len() > 2 && word[0] == b'#' && word[1..].iter().all(u8::is_ascii_digit);
    ls.iter()
        .filter(|line| line.contains(&b'#'))
        .flat_map(|line| line.split(|c| !c.is_ascii_digit() && *c != b'#'))
        .filter(is_ref)
        .collect()
}

/// Incremental state shared across document collisions so fence parity, heading context, base refs,
/// and lookahead stay linear over the whole document instead of rescanning on every collision.
#[derive(Default)]
struct DocState<'a> {
    base_is_empty: OnceCell<bool>,
    base_refs: OnceCell<HashSet<&'a [u8]>>,
    fence_at: usize,
    fence_odd: bool,
    y_hunk_at: usize,
    t_hunk_at: usize,
    heading_changed: bool,
    y_under: HeadingCursor<'a>,
    t_under: HeadingCursor<'a>,
    next_non_blank: [usize; 2],
}

impl<'a> DocState<'a> {
    fn next_non_blank<'b>(&mut self, side_idx: usize, ls: &[&'b [u8]], from: usize) -> Option<&'b [u8]> {
        let cur = &mut self.next_non_blank[side_idx];
        if *cur < from {
            *cur = from;
        }
        while *cur < ls.len() && ls[*cur].trim_ascii().is_empty() {
            *cur += 1;
        }
        ls.get(*cur).copied()
    }

    fn headings_changed(&mut self, base: &[&'a [u8]], y: &Side<'a>, y_first: usize, t: &Side<'a>, t_first: usize) -> bool {
        if !self.heading_changed {
            let touches_heading = |h: &Hunk, side: &[&[u8]]| {
                base[h.a.clone()].iter().chain(&side[h.b.clone()]).any(|l| doc_heading_level(l).is_some())
            };
            if y.hunks[self.y_hunk_at..y_first].iter().any(|h| touches_heading(h, &y.lines))
                || t.hunks[self.t_hunk_at..t_first].iter().any(|h| touches_heading(h, &t.lines))
            {
                self.heading_changed = true;
            }
            self.y_hunk_at = y_first;
            self.t_hunk_at = t_first;
        }
        self.heading_changed
    }

    /// Keeps both if each side added items to the same list, or sections of the same level at the same place.
    fn resolve(
        &mut self,
        base: &[&'a [u8]],
        at: Range<usize>,
        yours: (&Side<'a>, usize, Range<usize>),
        trunk: (&Side<'a>, usize, Range<usize>),
    ) -> Option<(Vec<&'a [u8]>, &'static str)> {
        if !at.is_empty() {
            return None;
        }
        let (y, y_first, y_lines) = yours;
        let (t, t_first, t_lines) = trunk;
        let (mine, theirs) = (&y.lines[y_lines.clone()], &t.lines[t_lines.clone()]);
        // Cheap hunk-local structural checks first before touching the rest of the document.
        let list_indent = doc_list_indent(mine).filter(|i| doc_list_indent(theirs) == Some(*i));
        let section_level = if list_indent.is_none() {
            doc_section_level(mine).filter(|lv| doc_section_level(theirs) == Some(*lv))
        } else {
            None
        };
        if list_indent.is_none() && section_level.is_none() {
            return None;
        }
        if !doc_openings(mine).is_disjoint(&doc_openings(theirs)) {
            return None;
        }
        let next_mine = self.next_non_blank(0, &y.lines, y_lines.end);
        let next_theirs = self.next_non_blank(1, &t.lines, t_lines.end);
        if !doc_whole_next(mine, section_level, next_mine) || !doc_whole_next(theirs, section_level, next_theirs) {
            return None;
        }
        // Not in an empty document, and not inside of code.
        if *self.base_is_empty.get_or_init(|| base.iter().all(|l| l.trim_ascii().is_empty())) {
            return None;
        }
        for &line in &base[self.fence_at..at.start] {
            if is_code_fence(line) {
                self.fence_odd = !self.fence_odd;
            }
        }
        self.fence_at = at.start;
        if self.fence_odd {
            return None;
        }
        // What was unreleased when one side wrote about it is under a release now.
        if self.headings_changed(base, y, y_first, t, t_first)
            && self.y_under.advance(&y.lines, y_lines.start) != self.t_under.advance(&t.lines, t_lines.start)
        {
            return None;
        }
        // Only scan the whole base for `#refs` if both additions actually mention a common `#ref`.
        let mine_refs = doc_refs(mine);
        if !mine_refs.is_empty() {
            let theirs_refs = doc_refs(theirs);
            let mut shared = mine_refs.iter().filter(|r| theirs_refs.contains(*r)).peekable();
            if shared.peek().is_some() {
                let known = self.base_refs.get_or_init(|| doc_refs(base));
                if shared.any(|r| !known.contains(r)) {
                    return None;
                }
            }
        }
        if list_indent.is_some() {
            let is_blank = |l: &&[u8]| l.trim_ascii().is_empty();
            return Some((join_doc_blocks(mine, theirs, mine.iter().chain(theirs).any(is_blank)), "both list items kept"));
        }
        Some((join_doc_blocks(mine, theirs, true), "both sections kept"))
    }
}

fn is_balanced(lines: &[&[u8]]) -> bool {
    let mut open = vec![];
    for line in lines.iter().map(|line| line.trim_ascii()) {
        // An apostrophe in a comment opens nothing.
        if [&b"//"[..], b"# ", b"* "].iter().any(|start| line.starts_with(start)) {
            continue;
        }
        let (mut quoted, mut escaped) = (false, false);
        for &b in line {
            match b {
                _ if escaped => escaped = false,
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                _ if quoted => {}
                b'(' | b'[' | b'{' => open.push(b),
                b')' if open.pop() != Some(b'(') => return false,
                b']' if open.pop() != Some(b'[') => return false,
                b'}' if open.pop() != Some(b'{') => return false,
                _ => {}
            }
        }
    }
    open.is_empty()
}

pub enum FileMerge {
    /// Nothing new: the result is one of the versions.
    Same(FileRef),
    Text(Kind, TextMerge),
    /// Can't be merged by lines.
    Binary,
}

#[derive(Default)]
pub struct Options<'a> {
    pub labels: Option<&'a dyn Fn(&str) -> Labels>,
    pub syntax: Option<&'a dyn Syntax>,
}

/// Someone who understands languages. The merge by lines comes first, and asks when it isn't sure.
pub trait Syntax {
    /// Merges three versions by what they mean, or gives up.
    fn merge(&self, path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>>;
    /// Whether both sides added the same, and this has it from each.
    fn says_twice(&self, path: &str, versions: [&[u8]; 3], merged: &[u8]) -> bool;
    /// Whether a line merge is both syntactically unbroken and sound.
    fn accepts(&self, path: &str, versions: [&[u8]; 3], merged: &[u8], collided: bool) -> bool;
}

/// Merges one file that both sides changed.
pub fn merge_file(source: &dyn Source, path: &str, base: Option<FileRef>, yours: FileRef, trunk: FileRef, options: &Options) -> Result<FileMerge> {
    if [base, Some(yours), Some(trunk)].iter().flatten().any(|f| f.kind == Kind::Link) {
        return Ok(FileMerge::Binary);
    }
    let kind = if base.is_some_and(|b| b.kind == yours.kind) { trunk.kind } else { yours.kind };
    let old = base.map(|b| b.hash);
    if yours.hash == trunk.hash || old == Some(trunk.hash) {
        return Ok(FileMerge::Same(FileRef { kind, hash: yours.hash }));
    }
    if old == Some(yours.hash) {
        return Ok(FileMerge::Same(FileRef { kind, hash: trunk.hash }));
    }
    let (b, y, t) = (old.map(|h| source.blob(h)).transpose()?.unwrap_or_default(), source.blob(yours.hash)?, source.blob(trunk.hash)?);
    if ![&b, &y, &t].iter().all(|data| is_text(data)) {
        return Ok(FileMerge::Binary);
    }
    let mut labels = options.labels.map(|labels| labels(path)).unwrap_or_default();
    // Once a file is sealed, it stays that way, and nobody needs to read in a reply what they can't.
    if [yours, trunk].iter().any(|file| file.kind == Kind::Sealed) {
        if let Some(text) = sealed::merge(&b, &y, &t) {
            return Ok(FileMerge::Text(Kind::Sealed, TextMerge { text, ..TextMerge::default() }));
        }
        if [&b, &y, &t].iter().any(|text| sealed::as_whole(text)) {
            return Ok(FileMerge::Binary);
        }
        // What stands there can be read by everybody, so it can't look like a value.
        [&mut labels.yours, &mut labels.trunk].into_iter().for_each(|label| *label = label.replace('=', "-"));
        let mut merged = whole_conflict(&b, &y, &t, &labels);
        for part in merged.regions.iter_mut().flat_map(|region| [&mut region.base, &mut region.yours, &mut region.trunk]) {
            *part = String::from_utf8_lossy(&sealed::names(part.as_bytes(), b"")).into_owned();
        }
        return Ok(FileMerge::Text(Kind::Sealed, merged));
    }
    let doc = base.is_some() && is_doc_path(path);
    let (mut merged, base_lines, y_side, t_side) = merge_text_with_hunks(&b, &y, &t, &labels, doc);
    if let Some(syntax) = options.syntax
        && !has_markers(&y)
        && !has_markers(&t)
    {
        merged = with_syntax(syntax, path, &b, &y, &t, base.is_some(), &labels, merged);
    }
    if !doc && !merged.resolved.is_empty() && rests_on_what_is_gone_hunks(&base_lines, &y_side, &t_side) {
        merged = whole_conflict(&b, &y, &t, &labels);
    }
    Ok(FileMerge::Text(kind, merged))
}

/// Whether one side has done away with a word everywhere, and the other uses it in new places: a
/// function that is gone, a type with another name. No lines have to collide for that to be broken.
///
/// Only words removed by at least 3 in one side's hunks and added in the other's can drop to 0 on
/// one side while growing on the other, so untouched lines are only scanned if such a word exists.
fn rests_on_what_is_gone_hunks<'a>(base: &[&'a [u8]], y: &Side<'a>, t: &Side<'a>) -> bool {
    let words = |line: &'a [u8]| line.split(|c| !in_word(c)).filter(|word| word.len() > 4);
    let mut deltas: HashMap<&'a [u8], (isize, isize)> = HashMap::new();
    for h in &y.hunks {
        for &line in &base[h.a.clone()] {
            for word in words(line) {
                deltas.entry(word).or_default().0 -= 1;
            }
        }
        for &line in &y.lines[h.b.clone()] {
            for word in words(line) {
                deltas.entry(word).or_default().0 += 1;
            }
        }
    }
    deltas.retain(|_, (dy, _)| *dy <= -3 || *dy > 0);
    if deltas.is_empty() {
        return false;
    }
    for h in &t.hunks {
        for &line in &base[h.a.clone()] {
            for word in words(line) {
                if let Some((_, dt)) = deltas.get_mut(word) {
                    *dt -= 1;
                }
            }
        }
        for &line in &t.lines[h.b.clone()] {
            for word in words(line) {
                if let Some((_, dt)) = deltas.get_mut(word) {
                    *dt += 1;
                }
            }
        }
    }
    let mut candidates: HashMap<&'a [u8], (usize, usize)> = deltas
        .into_iter()
        .filter_map(|(word, (dy, dt))| {
            let need = if dy <= -3 && dt > 0 {
                (-dy) as usize
            } else if dt <= -3 && dy > 0 {
                (-dt) as usize
            } else {
                return None;
            };
            Some((word, (need, 0usize)))
        })
        .collect();
    if candidates.is_empty() {
        return false;
    }
    let mut alive = candidates.len();
    for &line in base {
        for word in words(line) {
            if let Some((need, got)) = candidates.get_mut(word) {
                *got += 1;
                if *got == *need + 1 {
                    alive -= 1;
                    if alive == 0 {
                        return false;
                    }
                }
            }
        }
    }
    candidates.values().any(|&(need, got)| got == need)
}

/// Gives `syntax` a turn when the lines collided, broke what was right on both sides, or say something
/// twice now.
fn with_syntax(
    syntax: &dyn Syntax,
    path: &str,
    base: &[u8],
    yours: &[u8],
    trunk: &[u8],
    has_base: bool,
    labels: &Labels,
    merged: TextMerge,
) -> TextMerge {
    let try_merge = || {
        if !has_base {
            return None;
        }
        let text = syntax.merge(path, base, yours, trunk)?;
        let comes_back = || comes_back([base, yours, trunk].map(lines).each_ref().map(Vec::as_slice), &text);
        (!has_markers(&text) && !comes_back()).then_some(TextMerge {
            text,
            regions: vec![],
            resolved: vec!["merged by syntax".into()],
        })
    };
    if !merged.regions.is_empty() {
        // Whoever settles a collision looks at what is between its markers, not whether that is there
        // already.
        let twice = || [0, 1].iter().any(|side| syntax.says_twice(path, [base, yours, trunk], &settle(&merged.text, *side)));
        return match try_merge() {
            Some(clean) => clean,
            None if twice() => whole_conflict(base, yours, trunk, labels),
            None => merged,
        };
    }
    if !syntax.accepts(path, [base, yours, trunk], &merged.text, !merged.resolved.is_empty()) {
        if let Some(clean) = try_merge() {
            return clean;
        }
        return whole_conflict(base, yours, trunk, labels);
    }
    merged
}

/// One collision over all that differs in the file, for what is wrong although no lines collided.
fn whole_conflict(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    let (b, y, t) = (lines(base), lines(yours), lines(trunk));
    let head = b.iter().zip(&y).zip(&t).take_while(|((a, b), c)| a == b && b == c).count();
    let tail = b[head..].iter().rev().zip(y[head..].iter().rev()).zip(t[head..].iter().rev()).take_while(|((a, b), c)| a == b && b == c).count();
    let (mb, my, mt) = (&b[head..b.len() - tail], &y[head..y.len() - tail], &t[head..t.len() - tail]);
    let mut out = Out::default();
    let mut regions = vec![];
    out.extend(&y[..head]);
    emit_conflict_zealous(mb, my, mt, head, labels, &mut out, &mut regions, None);
    out.extend(&y[y.len() - tail..]);
    TextMerge { text: out.text, regions, resolved: vec![] }
}

#[derive(Debug, Default)]
pub struct Merged {
    pub conflicts: Vec<Conflict>,
    /// Files changed on both sides that merged cleanly.
    pub merged: Vec<String>,
    /// Conflicts solved automatically: the path and a short note on how.
    pub resolved: Vec<(String, String)>,
}

/// Merges whole snapshots. The result is trunk with your changes on top. Files with conflicts are
/// in it too, with markers, so that a sync can write them out.
pub fn merge_trees(draft: &mut Draft, base: Hash, yours: Hash, trunk: Hash, options: &Options) -> Result<(Hash, Merged)> {
    if yours == base || yours == trunk {
        return Ok((trunk, Merged::default()));
    }
    if trunk == base {
        return Ok((yours, Merged::default()));
    }
    let mine = diff_trees(draft, base, yours)?;
    let theirs = diff_trees(draft, base, trunk)?;
    let mut merger = Merger {
        options,
        trunk,
        yours,
        mine: mine.iter().map(|d| (d.path.as_str(), d)).collect(),
        theirs: theirs.iter().map(|d| (d.path.as_str(), d)).collect(),
        i_moved: Moves::new(&mine),
        they_moved: Moves::new(&theirs),
        edits: Edits::new(),
        out: Merged::default(),
    };
    for delta in &mine {
        merger.add(draft, delta)?;
    }
    merger.relocate_theirs(draft, &theirs)?;
    merger.finish(draft, trunk)
}

struct Merger<'a> {
    options: &'a Options<'a>,
    trunk: Hash,
    yours: Hash,
    mine: HashMap<&'a str, &'a Delta>,
    theirs: HashMap<&'a str, &'a Delta>,
    i_moved: Moves<'a>,
    they_moved: Moves<'a>,
    /// What to change in trunk.
    edits: Edits,
    out: Merged,
}

impl Merger<'_> {
    fn conflict(&mut self, path: &str, kind: Clash, detail: impl Into<String>, regions: Vec<Region>) {
        self.out.conflicts.push(Conflict { path: path.into(), kind, detail: detail.into(), regions });
    }

    /// Adds one of your changes to trunk.
    fn add(&mut self, draft: &mut Draft, mine: &Delta) -> Result<()> {
        let path = mine.path.as_str();
        if self.edits.contains_key(path) {
            return Ok(());
        }
        let Some(theirs) = self.theirs.get(path).copied() else {
            // If you added a file into a directory that trunk renamed whole, follow the directory. A file
            // that you moved there has its own story, and would be in both.
            if mine.before.is_none()
                && self.i_moved.from(draft, path)?.is_none()
                && let Some(file) = mine.after
                && let Some(moved) = self.they_moved.relocate(draft, self.trunk, path)?
                && !self.mine.contains_key(moved.as_str())
            {
                let existing = match self.edits.get(&moved) {
                    Some(entry) => *entry,
                    None => crate::objects::find(draft, self.trunk, &moved)?,
                };
                if let Some(existing) = existing {
                    self.settle(draft, &moved, None, file, existing)?;
                } else {
                    self.out.resolved.push((moved.clone(), "followed renamed directory".into()));
                    self.edits.insert(moved, Some(file));
                }
                return Ok(());
            }
            self.edits.insert(path.into(), mine.after);
            return Ok(());
        };
        match (mine.after, theirs.after) {
            (Some(y), Some(t)) if y == t => {}
            (None, None) => match (self.i_moved.to(draft, path)?, self.they_moved.to(draft, path)?) {
                // There would be two copies.
                (Some(here), Some(there)) if here.path != there.path => {
                    self.conflict(&here.path, Clash::BothRenamed, format!("You moved {path} here, and trunk moved it to {}. Both copies are in place. Keep one.", there.path), vec![]);
                }
                // To move something is to go on with it, so this is a change against a deletion.
                (Some(here), None) if !self.theirs.contains_key(here.path.as_str()) => {
                    self.conflict(&here.path, Clash::TrunkDeleted, format!("You moved {path} here, and trunk deleted it. Your file is in place. Delete it if it should go."), vec![]);
                }
                (None, Some(there)) if !self.mine.contains_key(there.path.as_str()) => {
                    self.conflict(&there.path, Clash::YouDeleted, format!("Trunk moved {path} here, and you deleted it. Trunk's file is in place. Delete it again if it should still go."), vec![]);
                }
                _ => {}
            },
            (Some(y), Some(t)) => {
                // Both may have moved the same file to here.
                let before = match (mine.before, self.i_moved.from(draft, path)?, self.they_moved.from(draft, path)?) {
                    (None, Some(a), Some(b)) if a == b => self.mine.get(a).and_then(|d| d.before),
                    (before, ..) => before,
                };
                self.settle(draft, path, before, y, t)?;
            }
            (None, Some(t)) => match self.i_moved.to(draft, path)? {
                Some(moved) if !self.theirs.contains_key(moved.path.as_str()) => {
                    self.out.resolved.push((moved.path.clone(), "followed renamed file".into()));
                    self.settle(draft, &moved.path, mine.before, moved.after.unwrap_or(t), t)?;
                    self.edits.insert(path.into(), None);
                }
                _ => self.conflict(path, Clash::YouDeleted, "Trunk's changed version is in place. Delete it again if it should still go.", vec![]),
            },
            (Some(y), None) => match self.they_moved.to(draft, path)? {
                Some(moved) if !self.mine.contains_key(moved.path.as_str()) => {
                    self.out.resolved.push((moved.path.clone(), "followed renamed file".into()));
                    self.settle(draft, &moved.path, mine.before, y, moved.after.unwrap_or(y))?;
                }
                _ => {
                    self.edits.insert(path.into(), Some(y));
                    self.conflict(path, Clash::TrunkDeleted, "Your changed version is in place. Delete it if it should go.", vec![]);
                }
            },
        }
        Ok(())
    }

    /// Moves files trunk added into a directory that you renamed whole.
    fn relocate_theirs(&mut self, draft: &mut Draft, theirs: &[Delta]) -> Result<()> {
        for delta in theirs {
            if delta.before.is_some()
                || self.mine.contains_key(delta.path.as_str())
                || self.edits.contains_key(&delta.path)
            {
                continue;
            }
            let Some(file) = delta.after else { continue };
            if self.they_moved.from(draft, &delta.path)?.is_some() {
                continue;
            }
            let Some(moved) = self.i_moved.relocate(draft, self.yours, &delta.path)? else { continue };
            if self.theirs.contains_key(moved.as_str()) {
                continue;
            }
            self.edits.insert(delta.path.clone(), None);
            let existing = match self.edits.get(&moved) {
                Some(entry) => *entry,
                None => crate::objects::find(draft, self.trunk, &moved)?,
            };
            if let Some(yours) = existing {
                self.settle(draft, &moved, None, yours, file)?;
            } else {
                self.out.resolved.push((moved.clone(), "followed renamed directory".into()));
                self.edits.insert(moved, Some(file));
            }
        }
        Ok(())
    }

    /// Merges a file that both sides have at `path`.
    fn settle(&mut self, draft: &mut Draft, path: &str, before: Option<FileRef>, yours: FileRef, trunk: FileRef) -> Result<()> {
        let file = match merge_file(draft, path, before, yours, trunk, self.options)? {
            FileMerge::Same(file) => {
                self.out.merged.push(path.into());
                file
            }
            FileMerge::Binary => {
                self.conflict(path, Clash::Binary, "Both sides changed this file and it can't be merged by lines. Your version is in place. Keep it, or replace it with trunk's.", vec![]);
                yours
            }
            FileMerge::Text(kind, merge) => {
                let hash = draft.put_blob(merge.text);
                if merge.regions.is_empty() {
                    self.out.merged.push(path.into());
                    if !merge.resolved.is_empty() {
                        self.out.resolved.push((path.to_string(), merge.resolved.join(", ")));
                    }
                } else {
                    let clash = if before.is_some() { Clash::Content } else { Clash::BothAdded };
                    self.conflict(path, clash, "Both versions are in the file between conflict markers. Edit it so both intents survive, then remove the markers.", merge.regions);
                }
                FileRef { kind, hash }
            }
        };
        self.edits.insert(path.into(), Some(file));
        Ok(())
    }

    /// Puts the edits on trunk. What clashes with a name there is set aside, under a free name.
    fn finish(mut self, draft: &mut Draft, trunk: Hash) -> Result<(Hash, Merged)> {
        let mut asides: HashMap<String, String> = HashMap::new();
        loop {
            let applied = draft.apply(trunk, &self.edits)?;
            if applied.collisions.is_empty() {
                return Ok((applied.tree, self.out));
            }
            for path in applied.collisions {
                let file = self.edits.remove(&path).flatten();
                let aside = aside(draft, trunk, &path, &self.edits, &mut asides)?;
                self.edits.insert(aside.clone(), file);
                self.out.conflicts.retain(|c| c.path != path);
                self.out.merged.retain(|p| *p != path);
                self.out.resolved.retain(|(p, _)| *p != path);
                self.conflict(&aside, Clash::Path, format!("Trunk has a file or folder whose name clashes with {path}, so yours is here instead. Move it to a name that's free."), vec![]);
            }
        }
    }
}

/// Renames the part of a path that clashes with something in a snapshot, to a name nothing else
/// has. `asides` remembers it, so that everything from one directory stays together.
fn aside(source: &dyn Source, tree: Hash, path: &str, edits: &Edits, asides: &mut HashMap<String, String>) -> Result<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut dir = source.tree(tree)?;
    let mut i = 0;
    while i < parts.len() - 1 {
        let Some(Node::Dir(hash)) = dir.get(parts[i]) else { break };
        if dir.entries().iter().filter(|e| fold_name(&e.name) == fold_name(parts[i])).count() > 1 {
            break;
        }
        dir = source.tree(hash)?;
        i += 1;
    }
    let clash = parts[..=i].join("/");
    if !asides.contains_key(&clash) {
        let above: String = parts[..i].iter().map(|part| format!("{part}/")).collect();
        let next_to = edits.range(above.clone()..).map(|(p, _)| p).take_while(|p| p.starts_with(&above));
        let names = dir.entries().iter().map(|e| &*e.name).chain(next_to.map(|p| p[above.len()..].split('/').next().unwrap_or_default()));
        let taken: HashSet<Cow<str>> = names.map(fold_name).collect();
        let clash_dir = format!("{clash}/");
        let max_tail = edits
            .range(clash_dir.clone()..)
            .take_while(|(p, _)| p.starts_with(&clash_dir))
            .map(|(p, _)| p.len() - clash.len())
            .max()
            .unwrap_or(0)
            .max(path.len() - clash.len());
        let max_name = 255usize.min(1000usize.saturating_sub(above.len() + max_tail));
        let free = (1..)
            .map(|n| {
                let suffix = if n == 1 { ".yours".to_string() } else { format!(".yours-{n}") };
                let keep = parts[i].floor_char_boundary(max_name.saturating_sub(suffix.len()));
                format!("{}{suffix}", &parts[i][..keep])
            })
            .find(|name| !taken.contains(&fold_name(name)));
        asides.insert(clash.clone(), above + &free.unwrap_or_default());
    }
    Ok([&[asides[&clash].as_str()], &parts[i + 1..]].concat().join("/"))
}

/// Where one side moved files and directories to. Worked out when it is first needed.
struct Moves<'a> {
    deltas: &'a [Delta],
    found: OnceCell<(HashMap<&'a str, &'a Delta>, HashMap<&'a str, &'a str>)>,
    dirs: OnceCell<HashMap<String, String>>,
}

impl<'a> Moves<'a> {
    fn new(deltas: &'a [Delta]) -> Moves<'a> {
        Moves { deltas, found: OnceCell::new(), dirs: OnceCell::new() }
    }

    fn found(&self, source: &dyn Source) -> Result<&(HashMap<&'a str, &'a Delta>, HashMap<&'a str, &'a str>)> {
        if self.found.get().is_none() {
            let pairs = renames(source, self.deltas)?;
            let to = pairs.iter().map(|(from, to)| (from.path.as_str(), *to)).collect();
            let from = pairs.iter().map(|(from, to)| (to.path.as_str(), from.path.as_str())).collect();
            _ = self.found.set((to, from));
        }
        Ok(self.found.get().expect("it was just set"))
    }

    fn to(&self, source: &dyn Source, old: &str) -> Result<Option<&'a Delta>> {
        Ok(self.found(source)?.0.get(old).copied())
    }

    fn from(&self, source: &dyn Source, new: &str) -> Result<Option<&'a str>> {
        Ok(self.found(source)?.1.get(new).copied())
    }

    /// Directories wholly renamed by this side: every moved file left for the same target,
    /// majority of deleted files moved there, and the old directory no longer exists in `tree`.
    fn dir_renames(&self, source: &dyn Source, tree: Hash) -> Result<&HashMap<String, String>> {
        if self.dirs.get().is_none() {
            let mut map = HashMap::new();
            let has_deletes = self.deltas.iter().any(|d| d.before.is_some() && d.after.is_none());
            let has_adds = self.deltas.iter().any(|d| d.before.is_none() && d.after.is_some());
            if has_deletes && has_adds {
                let (to, _) = self.found(source)?;
                let mut moved: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
                for (old, new_delta) in to {
                    let (old_dir, new_dir) = (parent(old), parent(&new_delta.path));
                    if !old_dir.is_empty() && old_dir != new_dir {
                        *moved.entry(old_dir).or_default().entry(new_dir).or_default() += 1;
                    }
                }
                if !moved.is_empty() {
                    let mut gone_in: HashMap<&str, usize> = HashMap::new();
                    for d in self.deltas {
                        if d.before.is_some() && d.after.is_none() {
                            let dir = parent(&d.path);
                            if !dir.is_empty() {
                                *gone_in.entry(dir).or_default() += 1;
                            }
                        }
                    }
                    for (old_dir, targets) in moved {
                        if targets.len() != 1 {
                            continue;
                        }
                        let (&new_dir, &count) = targets.iter().next().expect("len is 1");
                        let total_gone = gone_in.get(old_dir).copied().unwrap_or(0);
                        if count * 2 > total_gone && !dir_exists(source, tree, old_dir)? {
                            map.insert(old_dir.to_string(), new_dir.to_string());
                        }
                    }
                }
            }
            _ = self.dirs.set(map);
        }
        Ok(self.dirs.get().expect("it was just set"))
    }

    /// If an ancestor directory of `path` was wholly renamed by this side, returns its new path.
    fn relocate(&self, source: &dyn Source, tree: Hash, path: &str) -> Result<Option<String>> {
        if !path.contains('/') {
            return Ok(None);
        }
        let dirs = self.dir_renames(source, tree)?;
        if dirs.is_empty() {
            return Ok(None);
        }
        let mut dir = parent(path);
        while !dir.is_empty() {
            if let Some(target) = dirs.get(dir) {
                let tail = &path[dir.len() + 1..];
                let moved = if target.is_empty() { tail.to_string() } else { format!("{target}/{tail}") };
                return Ok(Some(moved));
            }
            dir = parent(dir);
        }
        Ok(None)
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn dir_exists(source: &dyn Source, tree: Hash, dir: &str) -> Result<bool> {
    let mut at = tree;
    for part in dir.split('/') {
        match source.tree(at)?.get(part) {
            Some(Node::Dir(hash)) => at = hash,
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// Files that were moved: the deleted one and the added one that belongs to it. Every file is in
/// at most one pair, and if it isn't clear which belong together, they are in none.
pub fn renames<'a>(source: &dyn Source, deltas: &'a [Delta]) -> Result<Vec<(&'a Delta, &'a Delta)>> {
    let gone: Vec<&Delta> = deltas.iter().filter(|d| d.before.is_some_and(|f| f.kind != Kind::Link) && d.after.is_none()).collect();
    let added: Vec<&Delta> = deltas.iter().filter(|d| d.before.is_none() && d.after.is_some_and(|f| f.kind != Kind::Link)).collect();
    let mut matcher = Matcher::default();
    if gone.is_empty() || added.is_empty() {
        return Ok(matcher.pairs);
    }
    // The same content first.
    let mut by_content: BTreeMap<Hash, (Vec<&Delta>, Vec<&Delta>)> = BTreeMap::new();
    gone.iter().for_each(|d| by_content.entry(d.before.map_or(*crate::objects::EMPTY_TREE, |f| f.hash)).or_default().0.push(d));
    for d in &added {
        if let Some(same) = d.after.and_then(|f| by_content.get_mut(&f.hash)) {
            same.1.push(d);
        }
    }
    for (hash, (from, to)) in &by_content {
        // Tiny files are often the same by chance, so the name has to be the same too.
        let tiny = !to.is_empty() && source.size(*hash)? < 40;
        if from.len() * to.len() <= 256 {
            let pairs = from.iter().flat_map(|a| to.iter().map(move |b| (*a, *b))).filter(|(a, b)| !tiny || name(&a.path) == name(&b.path));
            matcher.settle(pairs.map(|(a, b)| (closeness(&a.path, &b.path), a, b)).collect());
            continue;
        }
        // Many equal files (e.g. N empty `__init__.py` moved across directories): pair by longest
        // common path suffix with a map so matching stays linear, and cap what is left.
        let max_k = from.iter().chain(to.iter()).map(|d| d.path.matches('/').count() + 1).max().unwrap_or(1).min(10);
        let mut rem_from = from.clone();
        let mut rem_to = to.clone();
        for k in (1..=max_k).rev() {
            if rem_from.is_empty() || rem_to.is_empty() {
                break;
            }
            let mut buckets: HashMap<&str, (Vec<&Delta>, Vec<&Delta>)> = HashMap::new();
            for &d in &rem_from {
                if let Some(suf) = path_suffix(&d.path, k) {
                    buckets.entry(suf).or_default().0.push(d);
                }
            }
            for &d in &rem_to {
                if let Some(suf) = path_suffix(&d.path, k)
                    && let Some(bucket) = buckets.get_mut(suf)
                {
                    bucket.1.push(d);
                }
            }
            let mut pairs = vec![];
            for (bf, bt) in buckets.values() {
                if bf.is_empty() || bt.is_empty() || bf.len() * bt.len() > 64 {
                    continue;
                }
                for &a in bf {
                    for &b in bt {
                        pairs.push((closeness(&a.path, &b.path), a, b));
                    }
                }
            }
            if !pairs.is_empty() {
                matcher.settle(pairs);
                rem_from.retain(|d| matcher.is_free(d));
                rem_to.retain(|d| matcher.is_free(d));
            }
        }
        if !tiny && rem_from.len() * rem_to.len() <= 256 {
            let pairs = rem_from.iter().flat_map(|a| rem_to.iter().map(move |b| (closeness(&a.path, &b.path), *a, *b))).collect();
            matcher.settle(pairs);
        }
    }
    // Same-basename likeness next (linear in directory size, so huge folder renames with edits still match).
    let mut known = HashMap::new();
    let (gone, added): (Vec<_>, Vec<_>) = (gone.into_iter().filter(|d| matcher.is_free(d)).collect(), added.into_iter().filter(|d| matcher.is_free(d)).collect());
    if !gone.is_empty() && !added.is_empty() {
        let mut by_name: HashMap<&str, (Vec<&Delta>, Vec<&Delta>)> = HashMap::new();
        for d in &gone {
            by_name.entry(name(&d.path)).or_default().0.push(*d);
        }
        for d in &added {
            if let Some(entry) = by_name.get_mut(name(&d.path)) {
                entry.1.push(*d);
            }
        }
        let mut pairs = vec![];
        for (from, to) in by_name.values() {
            known.clear();
            if from.is_empty() || to.is_empty() || from.len() * to.len() > 64 {
                continue;
            }
            for a in from {
                for b in to {
                    let score = likeness(source, &mut known, a.before, b.after)?;
                    if score >= 600 {
                        pairs.push((score * 100 + closeness(&a.path, &b.path), *a, *b));
                    }
                }
            }
        }
        matcher.settle(pairs);
    }
    // Comparing arbitrary pairs is quadratic, so a huge restructuring stops at exact + same-basename matches.
    let (gone, added): (Vec<_>, Vec<_>) = (gone.into_iter().filter(|d| matcher.is_free(d)).collect(), added.into_iter().filter(|d| matcher.is_free(d)).collect());
    if gone.len() * added.len() <= 2500 {
        let mut pairs = vec![];
        for a in &gone {
            for b in &added {
                let score = likeness(source, &mut known, a.before, b.after)?;
                if score >= 600 {
                    pairs.push((score * 100 + closeness(&a.path, &b.path), *a, *b));
                }
            }
        }
        matcher.settle(pairs);
    }
    Ok(matcher.pairs)
}

#[derive(Default)]
struct Matcher<'a> {
    pairs: Vec<(&'a Delta, &'a Delta)>,
    /// Paths that are in a pair, or that nobody can tell where they belong.
    used: HashSet<&'a str>,
}

impl<'a> Matcher<'a> {
    fn is_free(&self, delta: &Delta) -> bool {
        !self.used.contains(delta.path.as_str())
    }

    /// Takes the best pairs first. If two are equally good for a file, it gets neither.
    fn settle(&mut self, mut pairs: Vec<(usize, &'a Delta, &'a Delta)>) {
        pairs.sort_by_key(|pair| std::cmp::Reverse(pair.0));
        for rank in pairs.chunk_by(|a, b| a.0 == b.0) {
            let open: Vec<_> = rank.iter().filter(|(_, a, b)| self.is_free(a) && self.is_free(b)).collect();
            let mut count: HashMap<&str, usize> = HashMap::new();
            open.iter().flat_map(|(_, a, b)| [&a.path, &b.path]).for_each(|p| *count.entry(p).or_default() += 1);
            for (_, a, b) in open {
                if count[a.path.as_str()] == 1 && count[b.path.as_str()] == 1 {
                    self.pairs.push((a, b));
                }
                self.used.extend([a.path.as_str(), b.path.as_str()]);
            }
        }
    }
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The last `k` slash-separated components of `path`, or `None` if `path` has fewer than `k`.
fn path_suffix(path: &str, k: usize) -> Option<&str> {
    if k == 0 {
        return None;
    }
    let mut found = 0;
    for (idx, b) in path.bytes().enumerate().rev() {
        if b == b'/' {
            found += 1;
            if found == k {
                return Some(&path[idx + 1..]);
            }
        }
    }
    (found + 1 == k).then_some(path)
}

/// How much two paths have in common: parts at the end count most, because folders get renamed.
fn closeness(a: &str, b: &str) -> usize {
    let end = a.rsplit('/').zip(b.rsplit('/')).take_while(|(x, y)| x == y).count();
    let start = a.split('/').zip(b.split('/')).take_while(|(x, y)| x == y).count();
    end.min(9) * 10 + start.min(9)
}

/// How many lines are remembered to compare files. A file can have millions of them, and there can be many
/// such files: those after that count as unlike.
const KNOWN_LINES: usize = if cfg!(test) { 40_000 } else { 4_000_000 };

/// How alike two files are, from 0 to 1000: the share of lines they have in common, in any order.
fn likeness(source: &dyn Source, known: &mut HashMap<Hash, Vec<u64>>, a: Option<FileRef>, b: Option<FileRef>) -> Result<usize> {
    let (Some(a), Some(b)) = (a, b) else { return Ok(0) };
    let (x, y) = (source.size(a.hash)?, source.size(b.hash)?);
    if x < 40 || y < 40 || x > y * 5 / 2 || y > x * 5 / 2 {
        return Ok(0);
    }
    for file in [a, b].iter().filter(|file| !known.contains_key(&file.hash)).collect::<Vec<_>>() {
        if known.values().map(Vec::len).sum::<usize>() > KNOWN_LINES {
            return Ok(0);
        }
        let data = source.blob(file.hash)?;
        let hash = |line: &[u8]| {
            let mut hasher = DefaultHasher::new();
            hasher.write(line);
            hasher.finish()
        };
        let mut list: Vec<u64> = if is_text(&data) { lines(&data).iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).map(hash).collect() } else { vec![] };
        list.sort_unstable();
        known.insert(file.hash, list);
    }
    let (a, b) = (&known[&a.hash], &known[&b.hash]);
    let (mut i, mut j, mut common) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => (i, j, common) = (i + 1, j + 1, common + 1),
        }
    }
    Ok(2000 * common / (a.len() + b.len()).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::random;
    use crate::objects::tests::snapshot;
    use crate::objects::{EMPTY_TREE, MemoryStore, files};
    use crate::time::worked;
    use std::collections::BTreeMap;

    fn text(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    /// Merges, and once more with each letter and digit as one of another alphabet: no rule is only for English.
    fn merge(base: &str, yours: &str, trunk: &str) -> (String, usize, Vec<String>) {
        let one = |[base, yours, trunk]: [&str; 3]| {
            let m = merge_text(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &Labels::default());
            (String::from_utf8(m.text).unwrap(), m.regions.len(), m.resolved)
        };
        let merged = one([base, yours, trunk]);
        // Cyrillic, Devanagari, or Chinese.
        let alphabet = [0x400, 0x900, 0x4e00][(base.len() + yours.len()) % 3];
        let other = |c: char| if c.is_ascii_alphanumeric() { char::from_u32(alphabet + c as u32).unwrap() } else { c };
        let is_marker = |line: &str| ["<<<<<<<", "|||||||", ">>>>>>>"].iter().any(|marker| line.starts_with(marker));
        let written = |text: &str| text.split_inclusive('\n').map(|line| if is_marker(line) { line.to_string() } else { line.chars().map(other).collect() }).collect::<String>();
        let foreign = one([&written(base), &written(yours), &written(trunk)]);
        // Which of two equal lines is in a collision depends on which side comes first in the alphabet.
        assert_eq!(foreign.1 > 0, merged.1 > 0, "{base:?} {yours:?} {trunk:?}");
        assert!(merged.1 > 0 || foreign.0 == written(&merged.0), "{base:?} {yours:?} {trunk:?}");
        merged
    }

    #[test]
    fn changes_in_different_places_combine() {
        let base = text(&["a", "b", "c", "d", "e"]);
        assert_eq!(merge(&base, &text(&["A", "b", "c", "d", "e"]), &text(&["a", "b", "c", "d", "E"])), (text(&["A", "b", "c", "d", "E"]), 0, vec![]));
        assert_eq!(merge("a\n", "a\nx\n", "a\nx\n"), ("a\nx\n".into(), 0, vec![]));
    }

    #[test]
    fn a_conflict_carries_all_three_versions() {
        let m = merge_text(b"a\nb\nc\n", b"a\nmine\nc\n", b"a\ntheirs\nc\n", &Labels { yours: "T1 by\nann".into(), trunk: "C2".into() });
        assert_eq!(m.regions, [Region { line: 2, your_line: 2, base: "b\n".into(), yours: "mine\n".into(), trunk: "theirs\n".into() }]);
        assert_eq!(String::from_utf8_lossy(&m.text), "a\n<<<<<<< yours: T1 by ann\nmine\n||||||| before\nb\n=======\ntheirs\n>>>>>>> theirs: C2\nc\n");
        assert!(has_markers(&m.text));
        assert!(!has_markers(b"<<<<<<< HEAD\n=======\n>>>>>>> main\n"));
    }

    #[test]
    fn neighbouring_or_uncertain_changes_stay_conflicts() {
        let base = text(&["a", "b", "c"]);
        for (y, t) in [
            (text(&["A", "b", "c"]), text(&["a", "B", "c"])),
            (text(&["a", "x", "b", "c"]), text(&["a", "B", "c"])),
            (text(&["a", "B", "c"]), text(&["a", "b", "x", "c"])),
            (text(&["b", "c"]), text(&["a", "B", "c"])),
        ] {
            assert_eq!(merge(&base, &y, &t).1, 1, "{y:?} {t:?}");
        }
        assert_eq!(merge(&base, &text(&["A", "b", "c"]), &text(&["a", "b", "C"])), (text(&["A", "b", "C"]), 0, vec![]));
    }

    #[test]
    fn common_lines_at_edges_or_between_differences_stay_outside_conflicts() {
        // Empty base with shared edge lines and a shared middle line between two real differences.
        let m = merge_text(b"", b"head\ny1\ncommon\ny2\ntail\n", b"head\nt1\ncommon\nt2\ntail\n", &Labels::default());
        assert_eq!(m.regions.len(), 2);
        assert_eq!(m.regions[0].yours, "y1\n");
        assert_eq!(m.regions[0].trunk, "t1\n");
        assert_eq!(m.regions[0].base, "");
        assert_eq!(m.regions[1].yours, "y2\n");
        assert_eq!(m.regions[1].trunk, "t2\n");
        assert_eq!(m.regions[1].base, "");
        let out = String::from_utf8(m.text).unwrap();
        assert!(out.starts_with("head\n<<<<<<<"));
        assert!(out.contains(">>>>>>> theirs: landed\ncommon\n<<<<<<< yours: your work\n"));
        assert!(out.ends_with(">>>>>>> theirs: landed\ntail\n"));

        // Non-empty base where middle common line also existed in base splits base cleanly.
        let m2 = merge_text(b"o1\nmid\no2\n", b"y1\nmid\ny2\n", b"t1\nmid\nt2\n", &Labels::default());
        assert_eq!(m2.regions.len(), 2);
        assert_eq!((m2.regions[0].base.as_str(), m2.regions[1].base.as_str()), ("o1\n", "o2\n"));

        // If the old line may have become any of them, both sides are told whole, with what was there.
        let m3 = merge_text(b"orig\n", b"y1\nshared\ny2\n", b"t1\nshared\nt2\n", &Labels::default());
        assert_eq!(m3.regions, [Region { line: 1, your_line: 1, base: "orig\n".into(), yours: "y1\nshared\ny2\n".into(), trunk: "t1\nshared\nt2\n".into() }]);
        // Only where that isn't clear.
        let m3 = merge_text(b"o1\no2\nmid\no3\n", b"y1\nnew\ny2\nmid\ny3\n", b"t1\nnew\nt2\nmid\nt3\n", &Labels::default());
        let bases: Vec<_> = m3.regions.iter().map(|r| (r.your_line, r.base.as_str(), r.trunk.as_str())).collect();
        assert_eq!(bases, [(1, "o1\no2\n", "t1\nnew\nt2\n"), (5, "o3\n", "t3\n")]);

        // Edge lines that also matched base are trimmed from `base` too.
        let m4 = merge_text(b"a\nb\n", b"a\nx\n", b"a\ny\n", &Labels::default());
        assert_eq!(m4.regions.len(), 1);
        assert_eq!(m4.regions[0].base, "b\n");
    }

    #[test]
    fn merging_into_a_marked_file_keeps_older_markers_whole() {
        let first = merge_text(b"a\nb\nc\nd\ne\n", b"a\nmine\nc\nd\ne\n", b"a\ntheirs\nc\nd\ne\n", &Labels::default());
        assert_eq!(first.regions.len(), 1);
        // Edits outside the marked lines merge cleanly while keeping the existing markers intact.
        let outside = merge_text(b"a\nb\nc\nd\ne\n", &first.text, b"a\nb\nc\nd\nE\n", &Labels::default());
        assert!(outside.regions.is_empty());
        assert!(has_markers(&outside.text));
        assert!(String::from_utf8_lossy(&outside.text).ends_with("d\nE\n"));

        // What touches them collides with all of them, and there are no markers inside of markers.
        let other = merge_text(b"a\nb\nc\nd\ne\n", b"a\nother\nc\nd\ne\n", b"a\ntheirs\nc\nd\ne\n", &Labels::default());
        let both = merge_text(b"a\nb\nc\nd\ne\n", &first.text, &other.text, &Labels::default());
        let all: Vec<_> = both.regions.iter().map(|r| [&*r.base, &*r.yours, &*r.trunk]).collect();
        assert_eq!(all, [["b\n", "mine\n", "other\n"]]);
        // The same collision under another name is still there.
        let labels = Labels { trunk: "C7".into(), ..Labels::default() };
        let renamed = merge_text(b"a\nb\nc\nd\ne\n", b"a\nmine\nc\nd\ne\n", b"a\ntheirs\nc\nd\ne\n", &labels);
        assert_eq!(merge_text(b"a\nb\nc\nd\ne\n", &first.text, &renamed.text, &labels).text, first.text);
        // Two that settled the same collision in different ways began with what was there before it.
        let settled = merge_text(&first.text, b"a\nmine\ntheirs\nc\nd\ne\n", b"a\ntheirs\nmine\nc\nd\ne\n", &Labels::default());
        assert!(!settled.regions.is_empty() && settled.regions.iter().all(|r| [&r.base, &r.yours, &r.trunk].iter().all(|text| !has_markers(text.as_bytes()))), "{settled:?}");
    }

    #[test]
    fn a_line_that_both_moved_to_different_places_is_a_conflict() {
        let m = merge_text(b"moved\na\nb\nc\nd\ne\nf\n", b"a\nb\nmoved\nc\nd\ne\nf\n", b"a\nb\nc\nd\ne\nmoved\nf\n", &Labels::default());
        assert!(!m.regions.is_empty(), "{}", String::from_utf8_lossy(&m.text));
        // Two new ones that are the same may both be meant.
        let new = merge_text(b"a\nb\nc\nd\ne\nf\n", b"a\nnew\nb\nc\nd\ne\nf\n", b"a\nb\nc\nd\ne\nnew\nf\n", &Labels::default());
        assert!(new.regions.is_empty());
    }

    #[test]
    fn a_block_that_both_added_around_a_blank_line_is_a_conflict() {
        let block = "<a>\n  1\n  2\n  3\n</a>\n";
        let merged = |yours: &str, trunk: &str| merge("a\n\nb\n", &format!("a\n{yours}\nb\n"), &format!("a\n\n{trunk}b\n")).1;
        assert!(merged(block, block) > 0);
        assert_eq!(merged(block, &block.replace(['1', '2', '3', 'a'], "x")), 0);
    }

    #[test]
    fn the_same_change_comes_without_the_spaces_that_one_left_behind() {
        for (yours, trunk) in [("a\nx\ny \nb\n", "a\nx\ny\nb\n"), ("a\nx\ny\nb\n", "a\nx\ny \nb\n")] {
            let merged = merge("a\nold\nb\n", yours, trunk);
            assert_eq!((merged.0.as_str(), merged.1), ("a\nx\ny\nb\n", 0));
        }
    }

    #[test]
    fn an_edit_does_not_get_into_another_function() {
        let f = |name: &str, body: &[&str]| format!("fn {name}() {{\n{}}}\n\n", body.iter().map(|line| format!("    {line}\n")).collect::<String>());
        let (one, two) = (f("one", &["log();"]), f("two", &["log();", "end();"]));
        let edited = f("two", &["log();", "log();", "more();", "end();"]);
        // What is left of both is as if one had got the end of two.
        let left = f("one", &["log();", "end();"]);
        assert!(merge(&(one.clone() + &two), &(one + &edited), &left).1 > 0);
        // A copy with another name comes before it, and then it is another one itself.
        let changed = f("two", &["other();"]);
        assert!(merge(&two, &edited, &(f("three", &["log();", "end();"]) + &changed)).1 > 0);
        // With only another name it's still the same.
        assert_eq!(merge(&two, &edited, &two.replace("two", "three")), (edited.replace("two", "three"), 0, vec![]));
    }

    #[test]
    fn edits_among_many_blank_lines_do_not_make_it_slow() {
        // No two of them are equal. If each edit walked past those before it, this would take a minute.
        let blank = |i: usize| (0..20).map(|bit| if i >> bit & 1 == 0 { ' ' } else { '\t' }).collect::<String>() + "\n";
        let base: String = (0..30_000).map(blank).collect();
        let yours: String = (0..30_000).map(|i| blank(i) + if i % 3 == 0 { "  x\n" } else { "" }).collect();
        let m = merge_text(base.as_bytes(), yours.as_bytes(), format!("{base}end\n").as_bytes(), &Labels::default());
        assert!(m.regions.is_empty() && m.text == format!("{yours}end\n").as_bytes());
        assert!(worked().as_secs() < 10, "{:?}", worked());
    }

    fn settled(text: &str, side: usize) -> String {
        String::from_utf8(settle(text.as_bytes(), side)).unwrap()
    }

    /// One of them has also changed the end of the block before it. An empty line and a brace were between
    /// the two, and the same function was there twice, without a word if something else collided.
    #[test]
    fn a_block_that_both_added_after_one_that_only_one_changed_is_there_once() {
        let same = "    /// About it.\n    fn new() {\n        one();\n    }\n\n";
        let file = |top: &str, body: &str, new: &str| format!("{top}\n    fn a() {{\n{body}    }}\n\n{new}    /// The last.\n    fn z() {{\n    }}\n");
        let [base, yours, trunk] = [("a\n", "        x();\n", ""), ("b\n", "        many(|| {\n            y();\n        })\n", same), ("c\n", "        x();\n", same)].map(|(top, body, new)| file(top, body, new));
        for (yours, trunk) in [(&yours, &trunk), (&trunk, &yours)] {
            let (text, collisions, _) = merge(&base, yours, trunk);
            assert_eq!(collisions, 2, "{text}");
            for side in 0..2 {
                assert_eq!(settled(&text, side).matches("fn new()").count(), 1, "{text}");
            }
        }
    }

    #[test]
    fn a_line_that_both_added_around_a_blank_line_is_a_conflict() {
        assert!(merge("a\n\nb\n", "a\nnew\n\nb\n", "a\n\nnew\nb\n").1 > 0);
    }

    #[test]
    fn a_block_is_the_same_only_for_what_is_new_in_it() {
        // Brackets that all code has say nothing, whoever has more of them.
        let one = "fn a() {\n    1\n    2\n    3\n}\n";
        let other = "fn b() {\n    if x {\n        4\n    }\n    if y {\n        5\n    }\n    6\n}\n";
        for (yours, trunk) in [(one, other), (other, one)] {
            assert_eq!(merge("a\n\nb\n", &format!("a\n{yours}\nb\n"), &format!("a\n\n{trunk}b\n")).1, 0);
        }
        // Nor does what was there before.
        let (f, g) = ("f\none\ntwo\nthree\nfour\n", "g\none\ntwo\nthree\nfour\n");
        let edited = |text: &str| text.replace("one", "1").replace("four", "4");
        let merged = merge(&format!("{f}\n{g}"), &format!("{}\n{g}", f.replace('f', "F").replace("four", "x")), &format!("{f}\n{}", edited(g)));
        assert_eq!(merged.1, 0);
    }

    #[test]
    fn what_one_side_deleted_does_not_come_back_with_the_same_change() {
        let both_ways = [
            ["a\nb\nc\nd\n", "A\nd\n", "A\nb\nc\nD\n"],
            // What it was is in the other version as something else.
            ["send(user, data)\ndone()\n", "send(owner, data)\ndone()\n", "send(owner, data)\nsend(user, data, copy)\nfinish()\n"],
            ["run fast now\nlog end\n", "run safe now\nlog end\n", "run safe now\nrun fast now twice\nlog done\n"],
            ["x = 1\nvalidate(x)\nuse(x)\n", "x = 2\nuse(x)\n", "x = 2\nvalidate_strict(x)\nuse_2(x)\n"],
        ];
        // Turned round these two are no question: a diff takes the other of the equal lines, and both did the same.
        for [base, yours, trunk] in [["a\nb\nb\nc\n", "A\nb\nc\n", "A\nb\nB\nC\n"], ["a\n}\nb\n}\nc\n", "A\n}\nc\n", "A\n}\nB\nC\n"]] {
            assert!(merge(base, yours, trunk).1 > 0 && merge(base, trunk, yours).1 > 0, "{base:?}");
        }
        let turned = |text: &str| text.lines().rev().map(|line| format!("{line}\n")).collect::<String>();
        for [base, yours, trunk] in both_ways {
            for [y, t] in [[yours, trunk], [trunk, yours]] {
                assert!(merge(base, y, t).1 > 0, "{base:?} {y:?} {t:?}");
                assert!(merge(&turned(base), &turned(y), &turned(t)).1 > 0, "{base:?} {y:?} {t:?}, turned");
            }
        }
    }

    #[test]
    fn what_merges_is_what_both_did_whoever_is_who() {
        for seed in 1..4000 {
            let mut next = random(seed);
            // Which of several equal lines is meant nobody can know. Then only who is who may not matter.
            let brackets = next(2) == 0;
            // In some, each side also moves a block, near or far, and maybe further in. It does little else then.
            let moves = next(3) == 0;
            let base: Vec<String> = (0..2 + next(9)).map(|i| if brackets && next(5) == 0 { "}\n".into() } else { format!("line {i}\n") }).collect();
            // What a side does to a line, and what it writes behind it. Often both do the same.
            let mut work = |line: &String| {
                let mut one = || (if line == "}\n" || moves && next(4) > 0 { 0 } else { [0, 0, 1, 2, 3][next(5)] }, if next(4) == 0 { 1 + next(2) } else { 0 });
                let (yours, trunk) = (one(), one());
                [yours, if next(3) == 0 { yours } else { trunk }]
            };
            let work: Vec<_> = base.iter().map(&mut work).collect();
            let text = |all: &[(usize, usize)]| -> String {
                let line = |(at, (line, (to, new))): (usize, (&String, &(usize, usize)))| {
                    let to = [line.clone(), format!("edited {at}\n"), format!("changed {at}\n"), String::new()][*to].clone();
                    to + &(0..[0, 1, 5][*new]).map(|i| if brackets && i == 3 { "}\n".into() } else { match new { 1 => format!("line {} too\n", at + 1), _ => format!("new {at} {i}\n") } }).collect::<String>()
                };
                base.iter().zip(all).enumerate().map(line).collect()
            };
            let mut moved = |text: String| {
                let mut lines: Vec<String> = text.split_inclusive('\n').map(String::from).collect();
                if moves && !lines.is_empty() {
                    let from = next(lines.len());
                    let indent = ["", "    "][next(2)];
                    let block: Vec<String> = lines.drain(from..(from + 1 + next(3)).min(lines.len())).map(|line| format!("{indent}{line}")).collect();
                    let to = next(lines.len() + 1);
                    lines.splice(to..to, block);
                }
                lines.concat()
            };
            let [yours, trunk] = [0, 1].map(|side| moved(text(&work.iter().map(|sides| sides[side]).collect::<Vec<_>>())));
            let both = |a: usize, b: usize| if a == b || b == 0 { Some(a) } else { (a == 0).then_some(b) };
            let all: Option<Vec<_>> = work.iter().map(|[y, t]| Some((both(y.0, t.0)?, both(y.1, t.1)?))).collect();
            let (one, two) = (merge(&base.concat(), &yours, &trunk), merge(&base.concat(), &trunk, &yours));
            assert_eq!(one.1 == 0, two.1 == 0, "seed {seed}: {base:?}\n{yours}\n{trunk}\n{}\n{}", one.0, two.0);
            if one.1 == 0 && !brackets {
                let times = |text: &str, line: &String| text.lines().filter(|l| l.trim() == line.trim()).count();
                let back = base.iter().find(|line| times(&one.0, line) > times(&yours, line).min(times(&trunk, line)));
                assert_eq!(back, None, "seed {seed}: it came back\n{}\nyours\n{yours}\ntrunk\n{trunk}\nmerged\n{}", base.concat(), one.0);
            }
            // What one side deleted is gone for whoever settles every collision with that side.
            for (side, text) in [&yours, &trunk].into_iter().enumerate().filter(|_| !brackets) {
                let settled = settled(&one.0, side);
                let times = |text: &str, line: &String| text.lines().filter(|l| l.trim() == line.trim()).count();
                let back = base.iter().find(|line| times(text, line) == 0 && times(&settled, line) > 0);
                assert_eq!(back, None, "seed {seed}: it came back\n{}\nyours\n{yours}\ntrunk\n{trunk}\nmerged\n{}", base.concat(), one.0);
            }
            if one.1 == 0 && !brackets && !moves {
                let all = all.unwrap_or_else(|| panic!("seed {seed}: they disagree, and nobody hears of it: {base:?} {work:?}\n{}", one.0));
                assert_eq!((&one.0, &two.0), (&text(&all), &one.0), "seed {seed}: {base:?} {work:?}");
            }
        }
    }

    /// What is left of a text if every collision in it is settled with one side, yours or trunk's.
    #[test]
    fn a_deleted_line_does_not_hide_in_the_middle_of_a_collision() {
        let [base, moved, gone] = ["A\nD\nB\nC\n", "A1\nB\nC\nD\n", "A2\nB\nC\n"];
        for (yours, trunk, side) in [(moved, gone, 1), (gone, moved, 0)] {
            assert_eq!(settled(&merge(base, yours, trunk).0, side), gone);
        }
    }

    #[test]
    fn a_line_that_one_side_deleted_does_not_come_back_in_any_language() {
        for line in ["東京", "Москва", "Αθήνα", "القاهرة", "दिल्ली", "Paris"] {
            let (rest, last) = ("one\ntwo\nthree\nfour\nfive\n", "six\n");
            assert!(merge(&format!("{line}\n{rest}{last}"), &format!("{rest}{last}"), &format!("{rest}{line}\n{last}")).1 > 0, "{line}");
        }
    }

    #[test]
    fn a_line_that_both_moved_does_not_hide_behind_another_conflict() {
        let far = ["A\nB\nC\nD\nE\nF\nG\nH\nI\nJ\n", "A\nD\nB\nC\nE\nF\nG\nH\nI\nX\n", "A\nB\nC\nE\nF\nD\nG\nH\nI\nY\n"];
        // The other one is about the same line.
        let near = ["D\n2\n9\n", "2\n9\nD\n", "18\n23\n2\nD\n11\n9\n"];
        for [base, yours, trunk] in [far, near] {
            let text = merge(base, yours, trunk).0;
            let merged: Vec<&[u8]> = lines(text.as_bytes());
            let inside = |i: usize| marker_blocks(&merged).iter().any(|b| b.open < i && i < b.close);
            assert!((0..merged.len()).filter(|i| merged[*i] == b"D\n" && !inside(*i)).count() < 2, "{text}");
        }
    }

    #[test]
    fn what_only_looks_like_a_marker_is_text() {
        // Half of a collision, in a place that collides.
        let half = b"<<<<<<< yours: Ann\nleft\n||||||| before\nimportant new work\n";
        let m = merge_text(b"old\n", half, b"right\n", &Labels::default());
        assert_eq!(m.regions[0].yours.as_bytes(), half);
        // An example next to a line that both changed.
        let example = |line: &str| format!("a\n{OPEN}x\n1\n{BASE}\n0\n{SPLIT}\n2\n{CLOSE}y\n{line}\nb\n");
        let m = merge_text(example("old").as_bytes(), example("mine").as_bytes(), example("theirs").as_bytes(), &Labels::default());
        assert!(String::from_utf8(m.text).unwrap().starts_with(example("").trim_end_matches("\nb\n")));
        assert_eq!((m.regions.len(), &*m.regions[0].yours), (1, "mine\n"));
    }

    #[test]
    fn a_collision_that_an_older_hub_wrote_is_one_too() {
        assert!(has_markers(format!("a\n{OLD_CLOSE}C3\n").as_bytes()));
        let yours = format!("a\n{OPEN}ann\nmine\n{BASE}\nb\n{SPLIT}\nfirst\n{OLD_CLOSE}C2\nc\n");
        let m = merge_text(b"a\nfirst\nc\n", yours.as_bytes(), b"a\nsecond\nc\n", &Labels::default());
        assert_eq!(String::from_utf8(m.text).unwrap().matches(OPEN).count(), 1);
    }

    #[test]
    fn a_collision_that_one_side_has_settled_stays_settled() {
        // Several that touch each other, of which each side has settled some.
        for seed in 1..500 {
            let mut next = random(seed);
            let count = 1 + next(4);
            let text = |marked: &[bool]| {
                let block = |(i, marked): (usize, &bool)| if *marked { format!("{OPEN}a\nx{i}\n{BASE}\n{SPLIT}\ny{i}\n{CLOSE}b\ns{i}\n") } else { format!("x{i}\ny{i}\ns{i}\n") };
                format!("a\n{}c\n", marked.iter().enumerate().map(block).collect::<String>())
            };
            let [yours, trunk] = [0, 1].map(|_| (0..count).map(|_| next(2) == 0).collect::<Vec<_>>());
            let left: Vec<bool> = yours.iter().zip(&trunk).map(|(y, t)| *y && *t).collect();
            assert_eq!(merge(&text(&vec![true; count]), &text(&yours), &text(&trunk)), (text(&left), 0, vec![]), "seed {seed}");
            // As one change it stays open as long as both have something open in it.
            let left = if yours.contains(&true) && trunk.contains(&true) { yours.clone() } else { vec![false; count] };
            assert_eq!(merge("a\nb\nc\n", &text(&yours), &text(&trunk)), (text(&left), 0, vec![]), "seed {seed}");
        }
    }

    #[test]
    fn a_collision_that_nobody_has_settled_stays_even_with_nothing_on_both_sides() {
        let text = |name: &str| format!("a\n{OPEN}{name}\n{BASE}\ngone\n{SPLIT}\n{CLOSE}{name}\nb\n");
        for base in ["a\ngone\nb\n", "a\nb\n", &text("one")] {
            assert_eq!(merge(base, &text("two"), &text("three")).0, text("two"));
        }
    }

    #[test]
    fn a_long_document_that_one_side_wrote_anew_does_not_make_it_slow() {
        let text = |word: &str, last: &str| (0..40_000).map(|i| format!("{word} {i}\n")).collect::<String>() + last + "\n";
        let before = worked();
        let merged = merge_one(Some(&text("old", "end")), &text("new", "end"), &text("old", "The end."), "a.md", &Options::default());
        assert!(!merged.regions.is_empty());
        assert!((worked() - before).as_secs() < 10);
    }

    #[test]
    fn many_older_collisions_do_not_make_it_slow() {
        let block = |i: usize| format!("{OPEN}a\n{i}\n{BASE}\n{SPLIT}\n{CLOSE}b\nx{i}\n");
        let text = |change: usize| (0..10_000).map(|i| if i % 3 == change { block(i).replace('x', "y") } else { block(i) }).collect::<String>();
        let before = worked();
        merge_text(text(3).as_bytes(), text(0).as_bytes(), text(1).as_bytes(), &Labels::default());
        // Nor do many that begin and don't end.
        let open = |line: &str| format!("{}{line}{}", format!("{OPEN}a\n").repeat(30_000), (0..30_000).map(|i| format!("{i}\n")).collect::<String>());
        merge_text(open("").as_bytes(), open("x\n").as_bytes(), open("y\n").as_bytes(), &Labels::default());
        assert!((worked() - before).as_secs() < 30);
    }

    #[test]
    fn lines_never_run_together() {
        assert_eq!(merge("a\nb", "a\nmine", "a\ntheirs").0.lines().count(), 8);
    }

    #[test]
    fn bytes_that_are_not_utf8_survive() {
        let m = merge_text(b"\xe9\na\nb\nc\n", b"\xe9\nA\nb\nc\n", b"\xe9\na\nb\nC\xff\n", &Labels::default());
        assert_eq!(m.text, b"\xe9\nA\nb\nC\xff\n");
    }

    fn edit(next: &mut impl FnMut(usize) -> usize, base: &[String], tag: &str) -> Vec<String> {
        let mut out = base.to_vec();
        for _ in 0..1 + next(3) {
            let at = next(out.len() + 1);
            let (what, line) = (next(3), format!("{tag}{}\n", next(1000)));
            let end = (at + [0, 1 + next(2), 1][what]).min(out.len());
            out.splice(at..end, (what != 1).then_some(line));
        }
        out
    }

    #[test]
    fn merging_loses_nothing_and_does_not_care_who_is_who() {
        for seed in 1..4000 {
            let mut next = random(seed);
            let base: Vec<String> = (0..next(12)).map(|_| format!("{}\n", ["a", "b", "c", "}", ""][next(5)])).collect();
            let (y, t) = (edit(&mut next, &base, "y").concat(), edit(&mut next, &base, "t").concat());
            let b = base.concat();
            assert_eq!((merge(&b, &y, &b).0, merge(&b, &b, &t).0, merge(&b, &y, &y).0), (y.clone(), t.clone(), y.clone()));
            let (one, two) = (merge(&b, &y, &t), merge(&b, &t, &y));
            assert_eq!(one.1, two.1, "seed {seed}: asymmetric region count");
            assert!(one.1 > 0 || one.0 == two.0, "seed {seed}: asymmetric clean merge");
            for line in y.lines().filter(|l| l.starts_with('y')).chain(t.lines().filter(|l| l.starts_with('t'))) {
                assert!(one.0.contains(line), "seed {seed}: lost {line} in {:?}", one.0);
            }
            // Documents have rules of their own.
            let [one, two] = [(&y, &t), (&t, &y)].map(|(y, t)| merge_text_inner(b.as_bytes(), y.as_bytes(), t.as_bytes(), &Labels::default(), true));
            assert_eq!(one.regions.len(), two.regions.len(), "seed {seed}: asymmetric document");
            let text = String::from_utf8(one.text).unwrap();
            for line in y.lines().filter(|l| l.starts_with('y')).chain(t.lines().filter(|l| l.starts_with('t'))) {
                assert_eq!(text.matches(line).count(), y.matches(line).count() + t.matches(line).count(), "seed {seed}: {line} in {text:?}");
            }
            // Zealous check: no conflict region may share a common leading/trailing line between yours and trunk.
            let m = merge_text(b.as_bytes(), y.as_bytes(), t.as_bytes(), &Labels::default());
            for r in &m.regions {
                let yl = lines(r.yours.as_bytes());
                let tl = lines(r.trunk.as_bytes());
                assert!(yl.is_empty() || yl.first() != tl.first(), "seed {seed}: shared head in {r:?}");
                assert!(yl.is_empty() || yl.last() != tl.last(), "seed {seed}: shared tail in {r:?}");
            }
        }
    }

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn trees(base: Files, yours: Files, trunk: Files) -> (BTreeMap<String, String>, Vec<Conflict>) {
        let mut store = MemoryStore::default();
        let [b, y, t] = [base, yours, trunk].map(|files| snapshot(&mut store, files));
        let mut draft = Draft::new(&store);
        let (tree, merged) = merge_trees(&mut draft, b, y, t, &Options::default()).unwrap();
        let read = |file: FileRef| String::from_utf8_lossy(&draft.blob(file.hash).unwrap()).into_owned();
        (files(&draft, tree).unwrap().into_iter().map(|(path, file)| (path, read(file))).collect(), merged.conflicts)
    }

    fn map(files: Files) -> BTreeMap<String, String> {
        files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect()
    }

    fn body() -> String {
        (0..12).map(|i| format!("const v{i} = {i};\n")).collect()
    }

    #[test]
    fn unrelated_files_combine() {
        assert_eq!(trees(&[("a", "1")], &[("a", "1"), ("x/b", "2")], &[("a", "3")]), (map(&[("a", "3"), ("x/b", "2")]), vec![]));
    }

    #[test]
    fn an_edit_follows_a_file_that_moved() {
        let (old, moved, edited) = (body(), body().replace("v0 = 0", "v0 = 100"), body().replace("v9 = 9", "v9 = 900"));
        let want = body().replace("v0 = 0", "v0 = 100").replace("v9 = 9", "v9 = 900");
        for (y, t) in [([("new/x", moved.as_str())], [("old/x", edited.as_str())]), ([("old/x", edited.as_str())], [("new/x", moved.as_str())])] {
            assert_eq!(trees(&[("old/x", &old)], &y, &t), (map(&[("new/x", &want)]), vec![]));
        }
        assert_eq!(trees(&[("old/x", &old)], &[("new/x", &moved)], &[("new/x", &edited)]), (map(&[("new/x", &want)]), vec![]), "both moved it to the same place");
        assert_eq!(trees(&[("a", &old)], &[("b", &old)], &[("c", &old)]).1[0].kind, Clash::BothRenamed);
    }

    #[test]
    fn copies_are_never_mixed_up() {
        let (x, edited) = (body(), format!("{}more\n", body()));
        // The folder moved. Both files have the same content, so only their names tell them apart.
        let got = trees(&[("a/p", &x), ("a/q", &x)], &[("b/p", &x), ("b/q", &x)], &[("a/p", &x), ("a/q", &edited)]);
        assert_eq!(got, (map(&[("b/p", &x), ("b/q", &edited)]), vec![]));
        // Here nothing tells them apart, so nobody guesses.
        let (files, conflicts) = trees(&[("a", &x)], &[("b", &x), ("c", &x)], &[("a", &edited)]);
        assert_eq!((conflicts[0].kind, &files["a"]), (Clash::YouDeleted, &edited));
        // Tiny files are the same by chance.
        assert_eq!(trees(&[("a", "")], &[("b", "")], &[("a", "x")]).1[0].kind, Clash::YouDeleted);
    }

    #[test]
    fn a_change_beats_a_deletion_and_says_so() {
        let edited = format!("{}more\n", body());
        for (y, t, kind) in [(Some(&edited), None, Clash::TrunkDeleted), (None, Some(&edited), Clash::YouDeleted)] {
            let side = |file: Option<&'static str>| file.map(|f| ("a", f)).into_iter().collect::<Vec<_>>();
            let [y, t] = [y, t].map(|f| side(f.map(|f| &*f.clone().leak())));
            let (files, conflicts) = trees(&[("a", &body())], &y, &t);
            assert_eq!((files, conflicts[0].kind), (map(&[("a", &edited)]), kind));
        }
    }

    #[test]
    fn a_file_that_one_side_moved_and_the_other_deleted_stays_and_somebody_hears_of_it() {
        let (old, edited) = (body(), format!("{}more\n", body()));
        for new in [&old, &edited] {
            for (y, t, kind) in [(Some(new), None, Clash::TrunkDeleted), (None, Some(new), Clash::YouDeleted)] {
                let [y, t] = [y, t].map(|file| file.map(|text| ("new/x", text.as_str())).into_iter().collect::<Vec<_>>());
                let (files, conflicts) = trees(&[("old/x", &old)], &y, &t);
                assert_eq!(files, map(&[("new/x", new)]));
                assert_eq!(conflicts.iter().map(|c| (c.path.as_str(), c.kind)).collect::<Vec<_>>(), [("new/x", kind)]);
            }
        }
        // Who deletes it and has something else there has both hear of it already.
        let (_, conflicts) = trees(&[("old/x", &old)], &[("new/x", &old)], &[("new/x", "else\n")]);
        assert_eq!(conflicts.iter().map(|c| c.kind).collect::<Vec<_>>(), [Clash::BothAdded]);
        assert_eq!(trees(&[("old/x", &old)], &[], &[]), (map(&[]), vec![]));
    }

    #[test]
    fn whatever_becomes_of_files_both_have_it_or_hear_of_it() {
        #[derive(Clone, Debug, PartialEq)]
        struct One {
            path: Option<String>,
            edits: [bool; 2],
        }
        let write = |all: &[One]| -> Vec<(String, String)> {
            let line = |file: usize, at: usize, edits: [bool; 2]| match at {
                2 if edits[0] => format!("yours {file}\n"),
                9 if edits[1] => format!("trunk {file}\n"),
                _ => format!("line {at} of {file}\n"),
            };
            all.iter().enumerate().filter_map(|(file, one)| Some((one.path.clone()?, (0..12).map(|at| line(file, at, one.edits)).collect()))).collect()
        };
        for seed in 1..1500 {
            let mut next = random(seed);
            let base: Vec<One> = (0..1 + next(6)).map(|file| One { path: Some(format!("{}/{file}", ["a", "b", "a/c"][next(3)])), edits: [false; 2] }).collect();
            let [yours, trunk] = [0, 1].map(|side| {
                base.iter().enumerate().map(|(file, one)| {
                    let mut one = one.clone();
                    one.edits[side] = next(3) == 0;
                    match next(5) {
                        0 => one = One { path: None, edits: [false; 2] },
                        1 => one.path = Some(format!("{}/{file}", ["a", "b", "a/c", "d"][next(4)])),
                        _ => {}
                    }
                    one
                }).collect::<Vec<_>>()
            });
            // What both want, if they don't disagree about a file.
            let both = |((was, y), t): ((&One, &One), &One)| {
                let path = if y.path == t.path || t.path == was.path { &y.path } else { &t.path };
                let agree = y.path == t.path || t == was || y == was || y.path.is_some() && t.path.is_some() && (y.path == was.path || t.path == was.path);
                agree.then(|| One { path: path.clone(), edits: [y.edits[0] && path.is_some(), t.edits[1] && path.is_some()] })
            };
            let all: Option<Vec<One>> = base.iter().zip(&yours).zip(&trunk).map(both).collect();
            let [b, y, t] = [&base, &yours, &trunk].map(|all| write(all));
            let [b, y, t] = [&b, &y, &t].map(|files| files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect::<Vec<_>>());
            let (files, conflicts) = trees(&b, &y, &t);
            match all {
                Some(all) => {
                    let want = write(&all).into_iter().collect::<BTreeMap<_, _>>();
                    assert!(files == want && conflicts.is_empty(), "seed {seed}: {base:?}\n{yours:?}\n{trunk:?}\n{conflicts:?}\n{:?}\n{:?}", files.keys(), want.keys());
                }
                None => assert!(!conflicts.is_empty(), "seed {seed}: they disagree, and nobody hears of it: {base:?}\n{yours:?}\n{trunk:?}\n{:?}", files.keys()),
            }
        }
    }

    #[test]
    fn two_new_files_are_never_pasted_together() {
        assert_eq!(trees(&[], &[("n", "mine\n")], &[("n", "theirs\n")]).1[0].kind, Clash::BothAdded);
        let (files, conflicts) = trees(&[("a", "\0\u{1}")], &[("a", "\0\u{2}")], &[("a", "\0\u{3}")]);
        assert_eq!((files, conflicts[0].kind), (map(&[("a", "\0\u{2}")]), Clash::Binary));
    }

    #[test]
    fn names_that_clash_are_set_aside() {
        for (yours, trunk, want) in [
            (vec![("a/b", "mine")], vec![("a", "theirs")], vec![("a", "theirs"), ("a.yours/b", "mine")]),
            (vec![("a", "mine")], vec![("a/b", "theirs")], vec![("a/b", "theirs"), ("a.yours", "mine")]),
            (vec![("Docs/x", "mine"), ("Docs/y", "mine")], vec![("docs/x", "theirs")], vec![("docs/x", "theirs"), ("Docs.yours/x", "mine"), ("Docs.yours/y", "mine")]),
            (vec![("FOO", "mine"), ("foo.yours", "2")], vec![("foo", "theirs")], vec![("foo", "theirs"), ("FOO.yours-2", "mine"), ("foo.yours", "2")]),
            (vec![("FOO", "mine")], vec![("foo", "1"), ("FOO.yours", "2")], vec![("foo", "1"), ("FOO.yours", "2"), ("FOO.yours-2", "mine")]),
        ] {
            let (files, conflicts) = trees(&[], &yours, &trunk);
            assert_eq!((files, conflicts[0].kind), (map(&want), Clash::Path), "{yours:?} {trunk:?}");
        }
    }

    /// Whatever two sides do to a handful of clashing names, the merge ends, and nothing that
    /// someone wrote is gone.
    #[test]
    fn every_merge_of_snapshots_ends_well() {
        const NAMES: [&str; 10] = ["foo", "FOO", "foo/x", "Foo/X", "foo.yours", "FOO.yours/x", "readme.md", "README.md", "d/readme.md", "D/README.md"];
        for seed in 1..6000 {
            let mut next = random(seed);
            let mut store = MemoryStore::default();
            let mut side = |from: Hash, tag: &str, store: &mut MemoryStore| {
                let mut tree = from;
                for i in 0..next(4) {
                    let mut draft = Draft::new(store);
                    let text = if next(4) == 0 { body() } else { format!("{tag}{i}\n{}", if next(2) == 0 { body() } else { String::new() }) };
                    let file = (next(4) > 0).then(|| FileRef { kind: Kind::File, hash: draft.put_blob(text.into_bytes()) });
                    let applied = draft.apply(tree, &[(NAMES[next(NAMES.len())].to_string(), file)].into()).unwrap();
                    if applied.collisions.is_empty() {
                        tree = applied.tree;
                        let new = draft.new;
                        store.keep(new);
                    }
                }
                tree
            };
            let base = side(*EMPTY_TREE, "b", &mut store);
            let (yours, trunk) = (side(base, "y", &mut store), side(base, "t", &mut store));
            let mut draft = Draft::new(&store);
            let (tree, merged) = merge_trees(&mut draft, base, yours, trunk, &Options::default()).unwrap();
            let all: String = files(&draft, tree).unwrap().values().map(|f| String::from_utf8_lossy(&draft.blob(f.hash).unwrap()).into_owned()).collect();
            for (from, tag) in [(yours, "y"), (trunk, "t")] {
                for (path, file) in files(&store, from).unwrap() {
                    let text = String::from_utf8_lossy(&store.blob(file.hash).unwrap()).into_owned();
                    let line = text.lines().next().unwrap_or_default().to_string();
                    assert!(!line.starts_with(tag) || all.contains(&line), "seed {seed}: {line} of {path} is gone: {merged:?}");
                }
            }
        }
    }

    struct StubSyntax {
        balanced: bool,
        answer: Option<Vec<u8>>,
    }

    impl Syntax for StubSyntax {
        fn says_twice(&self, _: &str, _: [&[u8]; 3], _: &[u8]) -> bool {
            false
        }

        fn accepts(&self, path: &str, versions: [&[u8]; 3], merged: &[u8], _: bool) -> bool {
            let is_valid = |text: &[u8]| {
                if !path.ends_with(".rs") {
                    return None;
                }
                if !self.balanced {
                    return Some(true);
                }
                let mut depth = 0i32;
                for &b in text {
                    match b {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth < 0 {
                                return Some(false);
                            }
                        }
                        _ => {}
                    }
                }
                Some(depth == 0)
            };
            !(is_valid(merged) == Some(false) && [versions[1], versions[2]].iter().all(|side| is_valid(side) == Some(true)))
        }

        fn merge(&self, path: &str, _base: &[u8], _yours: &[u8], _trunk: &[u8]) -> Option<Vec<u8>> {
            path.ends_with(".rs").then(|| self.answer.clone()).flatten()
        }
    }

    fn merge_one(base: Option<&str>, yours: &str, trunk: &str, path: &str, options: &Options) -> TextMerge {
        let mut store = MemoryStore::default();
        let mut draft = Draft::new(&store);
        let put = |d: &mut Draft, s: &str| FileRef { kind: Kind::File, hash: d.put_blob(s.as_bytes()) };
        let b = base.map(|s| put(&mut draft, s));
        let (y, t) = (put(&mut draft, yours), put(&mut draft, trunk));
        let new = draft.new;
        store.keep(new);
        match merge_file(&store, path, b, y, t, options).unwrap() {
            FileMerge::Text(_, m) => m,
            _ => panic!("expected text merge"),
        }
    }

    #[test]
    fn syntax_resolves_conflicts_and_reports_how() {
        let syn = StubSyntax { balanced: true, answer: Some(b"fn a() { 1 }\nfn b() { 2 }\n".to_vec()) };
        let opts = Options { syntax: Some(&syn), ..Options::default() };
        let m = merge_one(Some("fn a() {}\n"), "fn a() { 1 }\n", "fn a() { 2 }\n", "a.rs", &opts);
        assert!(m.regions.is_empty());
        assert_eq!(m.resolved, vec!["merged by syntax"]);
        assert_eq!(m.text, b"fn a() { 1 }\nfn b() { 2 }\n");

        // Two brand-new files are never merged by Syntax either.
        let m = merge_one(None, "fn a() {}\n", "fn b() {}\n", "a.rs", &opts);
        assert_eq!(m.regions.len(), 1);
    }

    #[test]
    fn settling_a_conflict_keeps_it_settled_on_the_next_merge() {
        let base = "a\nb\nc\nd\ne\n";
        let yours = "a\nmine\nc\nd\ne\n";
        let trunk = "a\ntheirs\nc\nd\ne\n";
        let first = merge(base, yours, trunk);
        assert_eq!(first.1, 1);
        // After resolving against trunk, merging with a later trunk change elsewhere stays clean.
        let settled = "a\nboth\nc\nd\ne\n";
        let trunk2 = "a\ntheirs\nc\nd\nE\n";
        let second = merge(trunk, settled, trunk2);
        assert_eq!(second, ("a\nboth\nc\nd\nE\n".into(), 0, vec![]));
        assert!(!has_markers(second.0.as_bytes()));
    }

    #[test]
    fn a_new_file_follows_a_directory_that_was_renamed() {
        let a = body();
        let b = format!("// b\n{}", body());
        let added = "const fresh = true;\n";
        let base = &[("old/a.rs", a.as_str()), ("old/b.rs", b.as_str())];
        let renamed = &[("new/a.rs", a.as_str()), ("new/b.rs", b.as_str())];
        let with_new = &[("old/a.rs", a.as_str()), ("old/b.rs", b.as_str()), ("old/c.rs", added)];
        let want = map(&[("new/a.rs", &a), ("new/b.rs", &b), ("new/c.rs", added)]);
        // Both directions: trunk renamed dir while you added, and you renamed dir while trunk added.
        assert_eq!(trees(base, with_new, renamed), (want.clone(), vec![]));
        assert_eq!(trees(base, renamed, with_new), (want, vec![]));

        // If the old directory still has a surviving file, do not guess a directory rename.
        let partial = &[("new/a.rs", a.as_str()), ("old/b.rs", b.as_str())];
        assert_eq!(trees(base, with_new, partial), (map(&[("new/a.rs", &a), ("old/b.rs", &b), ("old/c.rs", added)]), vec![]));
    }

    #[test]
    fn large_directory_renames_with_edits_still_match_by_basename() {
        // 60 files (> sqrt(2500)) moved and each edited by one line.
        let base_owned: Vec<(String, String)> = (0..60).map(|i| (format!("old/f{i}.rs"), format!("// file {i}\n{}", body()))).collect();
        let moved_owned: Vec<(String, String)> = (0..60).map(|i| (format!("new/f{i}.rs"), format!("// file {i}\n{}", body().replace("v0 = 0", "v0 = 10")))).collect();
        let mut edited_owned = base_owned.clone();
        edited_owned[7].1 = edited_owned[7].1.replace("v9 = 9", "v9 = 99");
        fn refs(v: &[(String, String)]) -> Vec<(&str, &str)> {
            v.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect()
        }
        let (files, conflicts) = trees(&refs(&base_owned), &refs(&edited_owned), &refs(&moved_owned));
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert!(files["new/f7.rs"].contains("v0 = 10") && files["new/f7.rs"].contains("v9 = 99"));
        assert!(!files.contains_key("old/f7.rs"));
    }

    #[test]
    fn same_change_plus_more_resolves_cleanly() {
        // Shared prefix edit: yours changed a->A, trunk changed a->A AND b->B.
        assert_eq!(merge("a 1\nb\nc\n", "a 2\nb\nc\n", "a 2\nB\nc\n"), ("a 2\nB\nc\n".into(), 0, vec!["same change plus more".into()]));
        // Whether A was a or was put before it isn't clear.
        assert_eq!(merge("a\nb\nc\n", "A\nb\nc\n", "A\nB\nc\n").1, 1);
        // Cherry-picked block plus a second blank-line-separated block (like git/ce5664b1).
        let base = "top\n";
        let blk_a = "if test -f /a; then\n  run_a\nfi\n";
        let blk_b = "if test -f /b; then\n  run_b\nfi\n";
        let y = format!("{base}\n{blk_a}");
        let t = format!("{base}\n{blk_a}\n{blk_b}");
        assert_eq!(merge(base, &y, &t), (t.clone(), 0, vec!["same change plus more".into()]));
        assert_eq!(merge(base, &t, &y), (t, 0, vec!["same change plus more".into()]));
    }

    #[test]
    fn whitespace_around_the_same_edit_merges_cleanly() {
        // Trailing whitespace / blank lines around an identical edit.
        let base = "a\nb\nc\n";
        let r = merge(base, "a\nB\nc\n", "a\n\nB\n\nc\n");
        assert_eq!((r.1, r.2), (0, vec!["whitespace normalized".into()]));
    }

    #[test]
    fn deleting_a_block_ending_with_a_repeated_line_stays_a_conflict() {
        // Regression test (rails/fd41ea1f): deleting a block whose closing line (`end`) matches
        // an earlier closing line right after an edited line must not be mistaken for a shared-edge
        // extension.
        let base = "  check\n  end\n\n  def removed\n    body\n  end\n";
        let yours_del = "  check\n  end\n";
        let trunk_edit = "  check_v2\n  end\n\n  def removed\n    body\n  end\n";
        // Simulate a touching hunk where `mine` kept `check` + `end` (deleting 4 lines in between)
        // while `theirs` edited `check` -> `check_v2` and kept the 4 lines:
        let b_lines = lines(base.as_bytes());
        let y_lines = lines(yours_del.as_bytes());
        let t_lines = lines(trunk_edit.as_bytes());
        assert!(resolve_shared_edge(&b_lines, &y_lines, &t_lines).is_none());
        assert!(resolve_shared_edge(&b_lines, &t_lines, &y_lines).is_none());
    }

    #[test]
    fn many_long_files_that_moved_are_not_all_remembered() {
        let text = |i: usize, end: &str| (0..2000).map(|n| format!("{i} {n}\n")).collect::<String>() + end;
        // Under their old names all find each other, and under new ones as many as can be looked at.
        for (name, found) in [("f", 40..=40), ("g", 1..=20)] {
            let [old, new] = [("old", "f", ""), ("new", name, "x\n")].map(|(dir, name, end)| (0..40).map(|i| (format!("{dir}/{name}{i}"), text(i, end))).collect::<Vec<_>>());
            let mut store = MemoryStore::default();
            let [old, new] = [old, new].map(|files| snapshot(&mut store, &files.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>()));
            let count = renames(&store, &diff_trees(&store, old, new).unwrap()).unwrap().len();
            assert!(found.contains(&count), "{count}");
        }
    }

    #[test]
    fn moving_many_equal_files_stays_linear() {
        let mut store = MemoryStore::default();
        let mut base = vec![];
        let mut moved = vec![];
        for i in 0..2000 {
            base.push((format!("old/d{i}/__init__.py"), ""));
            moved.push((format!("new/d{i}/__init__.py"), ""));
        }
        let b_refs: Vec<(&str, &str)> = base.iter().map(|(p, c)| (p.as_str(), *c)).collect();
        let m_refs: Vec<(&str, &str)> = moved.iter().map(|(p, c)| (p.as_str(), *c)).collect();
        let b = snapshot(&mut store, &b_refs);
        let m = snapshot(&mut store, &m_refs);
        let deltas = diff_trees(&store, b, m).unwrap();
        let pairs = renames(&store, &deltas).unwrap();
        assert_eq!(pairs.len(), 2000);
    }

    #[test]
    fn long_clashing_names_stay_within_filesystem_limits() {
        // Two 255-byte case-colliding names (ASCII and multi-byte UTF-8) stay <= 255 bytes.
        let long_a = "A".repeat(255);
        let long_b = "a".repeat(255);
        let (files, conflicts) = trees(&[], &[(long_a.as_str(), "mine")], &[(long_b.as_str(), "theirs")]);
        assert_eq!(conflicts[0].kind, Clash::Path);
        for p in files.keys() {
            assert!(crate::paths::path_problem(p).is_none(), "invalid path {p:?} (len={})", p.len());
        }
        // Multi-byte UTF-8 254-byte name (127 two-byte chars) truncates on a char boundary.
        let utf_a = "Ä".repeat(127);
        let utf_b = "ä".repeat(127);
        let (files, conflicts) = trees(&[], &[(utf_a.as_str(), "mine")], &[(utf_b.as_str(), "theirs")]);
        assert_eq!(conflicts[0].kind, Clash::Path);
        for p in files.keys() {
            assert!(crate::paths::path_problem(p).is_none(), "invalid utf8 path {p:?}");
        }
        // Path near the 1000-byte total path limit stays <= 1000 bytes.
        let deep: String = (0..5).map(|i| format!("dir_{i:02}_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding_padding/")).collect();
        let rem = 1000 - deep.len();
        let p_a = format!("{deep}{}", "X".repeat(rem.min(255)));
        let p_b = format!("{deep}{}", "x".repeat(rem.min(255)));
        let (files, conflicts) = trees(&[], &[(p_a.as_str(), "mine")], &[(p_b.as_str(), "theirs")]);
        assert_eq!(conflicts[0].kind, Clash::Path);
        for p in files.keys() {
            assert!(crate::paths::path_problem(p).is_none(), "invalid deep path len={}: {:?}", p.len(), crate::paths::path_problem(p));
        }
    }

    #[test]
    fn a_new_entry_stays_whole_and_comes_once() {
        let merge = |base, yours, trunk, path| {
            let conflicts = |yours, trunk| merge_one(Some(base), yours, trunk, path, &Options::default()).regions.len();
            (conflicts(yours, trunk), conflicts(trunk, yours))
        };
        // The blank line that was there is the one inside your entry, so only its first half is new.
        let yours = "* Yours.\n\n    *Ann*\n\nSee 7.0.\n";
        assert_eq!(merge("\n\nSee 7.0.\n", yours, "* Theirs.\n\n\nSee 7.0.\n", "CHANGELOG.md"), (1, 1));
    }

    #[test]
    fn a_new_entry_does_not_end_up_in_a_release_it_was_not_in() {
        let base = "# Log\n\n## Unreleased\n\n### Fixed\n\n- One.\n\n## 1.0\n";
        let yours = base.replace("- One.\n", "- One.\n- Two.\n");
        let trunk = base.replace("- One.\n", "- One.\n- Three.\n").replace("## Unreleased\n", "## Unreleased\n\n### Fixed\n\n## 1.1\n");
        for (yours, trunk) in [(&yours, &trunk), (&trunk, &yours)] {
            assert_eq!(merge_one(Some(base), yours, trunk, "CHANGELOG.md", &Options::default()).regions.len(), 1);
        }
    }

    #[test]
    fn a_document_with_too_many_collisions_is_not_looked_at_again_for_each() {
        let entries = |entry: &str| (0..DOC_COLLISIONS + 50).map(|i| format!("Part {i}\n\nof it\n\n{entry}")).collect::<String>();
        let merged = merge_one(Some(&entries("")), &entries("- Yours.\n\n"), &entries("- Theirs.\n\n"), "notes.md", &Options::default());
        assert_eq!(merged.regions.len(), 50);
    }

    #[test]
    fn what_one_side_does_away_with_is_not_used_anew() {
        let syntax = StubSyntax { balanced: true, answer: Some(b"merged\n".to_vec()) };
        let options = Options { syntax: Some(&syntax), ..Options::default() };
        let conflicts = |yours: &str| merge_one(Some("old_loop(1)\nold_loop(2)\nold_loop(3)\n"), yours, "new_loop(1)\nnew_loop(2)\nnew_loop(3)\n", "a.rs", &options).regions.len();
        assert_eq!(conflicts("old_loop(1)\nold_loop(2)\nold_loop(3)\nold_loop(4)\n"), 1);
        assert_eq!(conflicts("old_loop(1)\nold_loop(2)\nold_loop(4)\n"), 0);
    }

    #[test]
    fn a_clean_merge_that_breaks_valid_code_becomes_a_conflict() {
        let syn = StubSyntax { balanced: true, answer: None };
        // Both sides are balanced, and their edits are far apart, yet the line merge is unbalanced.
        let base = "{\n1\n2\n3\n4\n}\n";
        let yours = "1\n2\n3\n4\n";
        let trunk = "{\n1\n2\n}\n{\n3\n4\n}\n";
        let opts = Options { syntax: Some(&syn), ..Options::default() };
        let m = merge_one(Some(base), yours, trunk, "a.rs", &opts);
        assert!(!m.regions.is_empty());
        assert!(has_markers(&m.text));

        // Unknown extension leaves line merge alone.
        let m = merge_one(Some(base), yours, trunk, "a.txt", &opts);
        assert!(m.regions.is_empty());

        // If one input was already broken, a broken merge is not turned into a conflict.
        let m = merge_one(Some(base), "1\n2\n3\n4\n}\n", trunk, "a.rs", &opts);
        assert!(m.regions.is_empty());

        // If Syntax::merge rescues a broken clean merge, take its result.
        let rescue = StubSyntax { balanced: true, answer: Some(b"1\n2\n3\n4\n".to_vec()) };
        let opts = Options { syntax: Some(&rescue), ..Options::default() };
        let m = merge_one(Some(base), yours, trunk, "a.rs", &opts);
        assert!(m.regions.is_empty());
        assert_eq!(m.resolved, vec!["merged by syntax"]);
        assert_eq!(m.text, b"1\n2\n3\n4\n");
    }

    #[test]
    fn what_is_rare_in_documents_is_a_conflict_and_not_a_guess() {
        let cases = [
            ["= Notes\n\ninclude::5.4.adoc[]\n", "= Notes\n\ninclude::5.6.adoc[]\n\ninclude::5.4.adoc[]\n", "= Notes\n\ninclude::5.5.adoc[]\n\ninclude::5.4.adoc[]\n"],
            ["| a | b |\n|---|---|\n| 1 | x |\n", "| a | b |\n|---|---|\n| 1 | x |\n| 2 | y |\n", "| a | b |\n|---|---|\n| 1 | x |\n| 3 | z |\n"],
            // An item next to a section, and next to an item or a section that the other one edited.
            ["# A\n\n* one\n", "# A\n\n* one\n* two\n", "# A\n\n* one\n\n# B\n\n* three\n"],
            ["# A\n\n* one\n", "# A\n\n* one, edited\n", "# A\n\n* one\n* two\n"],
            ["# A\n\ntext\n", "# A\n\nedited\n", "# A\n\ntext\n\n# B\n\nmore\n"],
        ];
        for [base, yours, trunk] in cases {
            for (y, t) in [(yours, trunk), (trunk, yours)] {
                let merged = merge_one(Some(base), y, t, "a.adoc", &Options::default());
                assert!(!merged.regions.is_empty(), "{}", String::from_utf8_lossy(&merged.text));
            }
        }
    }

    #[test]
    fn a_new_paragraph_beside_a_changed_one_is_no_collision() {
        let doc = |paragraphs: &[&str]| paragraphs.iter().map(|p| format!("{p}\n")).collect::<Vec<_>>().join("\n");
        let collisions = |[base, yours, trunk]: [&str; 3], path: &str| {
            let one = |yours, trunk| merge_one(Some(base), yours, trunk, path, &Options::default());
            assert_eq!(one(yours, trunk).regions.len(), one(trunk, yours).regions.len());
            (one(yours, trunk).regions.len(), String::from_utf8(one(yours, trunk).text).unwrap())
        };
        let base = doc(&["# About", "One.", "Two.", "Three."]);
        let changed = doc(&["# About", "One.", "Two, changed.", "Three."]);
        let above = doc(&["# About", "One.", "New.", "Two.", "Three."]);
        let below = doc(&["# About", "One.", "Two.", "New.", "Three."]);
        assert_eq!(collisions([&base, &above, &changed], "a.md"), (0, doc(&["# About", "One.", "New.", "Two, changed.", "Three."])));
        assert_eq!(collisions([&base, &below, &changed], "a.md"), (0, doc(&["# About", "One.", "Two, changed.", "New.", "Three."])));
        // Only in a document does an empty line part what has nothing to do with each other: not in code,
        // also if a document shows it.
        assert_eq!(collisions([&base, &above, &changed], "a.txt").0, 1);
        let [base, above, changed] = [base, above, changed].map(|text| text.replace("# About\n", "```\n") + "```\n");
        assert_eq!(collisions([&base, &above, &changed], "a.md").0, 1);
        // And not above a heading that has become another.
        let [open, new, released] = [&["## Unreleased", "Old."][..], &["New.", "## Unreleased", "Old."], &["## 2.0", "Old."]].map(|rest| doc(&[&["# Changes"], rest].concat()));
        assert_eq!(collisions([&open, &new, &released], "a.md").0, 1);
    }

    #[test]
    fn both_new_items_or_sections_of_a_document_stay() {
        let opts = Options::default();
        // Both sides add distinct bullet items to a Markdown list.
        let b = "# Changes\n\n* First item.\n";
        let y = "# Changes\n\n* Second item (#101).\n\n* First item.\n";
        let t = "# Changes\n\n* Third item (#102).\n\n* First item.\n";
        let m = merge_one(Some(b), y, t, "CHANGELOG.md", &opts);
        assert!(m.regions.is_empty());
        assert_eq!(m.resolved, vec!["both list items kept"]);
        let s = String::from_utf8(m.text).unwrap();
        assert!(s.contains("* Second item (#101).") && s.contains("* Third item (#102)."));

        // Two versions of the entry about one issue are a question.
        let same = "# Changes\n\n* Reworded second item (#101).\n\n* First item.\n";
        assert_eq!(merge_one(Some(b), y, same, "CHANGELOG.md", &opts).regions.len(), 1);

        // Renaming a heading (release cut) right next to a new bullet stays a conflict.
        let b_rel = "## Unreleased\n* Old.\n";
        let y_rel = "## Unreleased\n* New fix.\n* Old.\n";
        let t_rel = "## 2.0.0\n* Old.\n";
        assert_eq!(merge_one(Some(b_rel), y_rel, t_rel, "CHANGELOG.md", &opts).regions.len(), 1);

        // Both sides add distinct Markdown sections.
        let bs = "# Flags\n\n## Alpha\n\nDetails.\n";
        let ys = "# Flags\n\n## Alpha\n\nDetails.\n\n## Beta\n\nBeta details.\n";
        let ts = "# Flags\n\n## Alpha\n\nDetails.\n\n## Gamma\n\nGamma details.\n";
        let ms = merge_one(Some(bs), ys, ts, "docs/flags.md", &opts);
        assert!(ms.regions.is_empty());
        assert_eq!(ms.resolved, vec!["both sections kept"]);

        // Code never merges like that.
        assert_eq!(merge_one(Some(b), y, t, "code.rs", &opts).regions.len(), 1);
    }

    #[test]
    fn clean_merges_never_introduce_conflict_markers() {
        for seed in 1..2000 {
            let mut next = random(seed);
            let base: Vec<String> = (0..next(10)).map(|_| format!("{}\n", ["a", "b", "c", "}", ""][next(5)])).collect();
            let (b, y, t) = (base.concat(), edit(&mut next, &base, "y").concat(), edit(&mut next, &base, "t").concat());
            let m = merge_text(b.as_bytes(), y.as_bytes(), t.as_bytes(), &Labels::default());
            if m.regions.is_empty() {
                assert!(!has_markers(&m.text), "seed {seed}: markers in clean merge");
            }
        }
    }

    /// Unoptimized reference implementation of merge checks, kept strictly in tests to verify
    /// byte-for-byte equivalence across randomized differential fuzz suites.
    mod reference {
        use super::*;

        struct RefPlaces<'a> {
            lines: Vec<&'a [u8]>,
            around: Vec<Option<usize>>,
            times: OnceCell<HashMap<&'a [u8], usize>>,
        }

        impl<'a> RefPlaces<'a> {
            fn new(lines: Vec<&'a [u8]>) -> RefPlaces<'a> {
                let mut places = RefPlaces { around: Vec::with_capacity(lines.len()), lines, times: OnceCell::new() };
                for at in 0..places.lines.len() {
                    let around = match (indent(places.lines[at]), at.checked_sub(1)) {
                        (Some(within), _) => places.further_out(at, within),
                        (None, Some(before)) if indent(places.lines[before]).is_none() => places.around[before],
                        (None, before) => before,
                    };
                    places.around.push(around);
                }
                places
            }

            fn further_out(&self, at: usize, within: usize) -> Option<usize> {
                let mut now = at.checked_sub(1);
                while let Some(at) = now.filter(|at| {
                    let line = self.lines[*at];
                    line.starts_with(b"#") || !line.iter().any(in_word) || indent(line).is_none_or(|here| here >= within)
                }) {
                    now = self.around[at];
                }
                now
            }

            fn around(&self, at: usize, within: usize) -> Vec<&'a [u8]> {
                std::iter::successors(self.further_out(at, within), |at| self.around[*at])
                    .take(DEEP)
                    .map(|at| self.lines[at].trim_ascii())
                    .collect()
            }

            fn has_one(&self, line: &[u8]) -> bool {
                let count = || {
                    self.lines.iter().fold(HashMap::new(), |mut times, line| {
                        *times.entry(line.trim_ascii()).or_default() += 1;
                        times
                    })
                };
                self.times.get_or_init(count).get(line) == Some(&1)
            }

            fn is_elsewhere(&self, at: usize, there: &RefPlaces, at_there: usize, within: usize) -> bool {
                let (before, now) = (self.around(at, within), there.around(at_there, within));
                let new: Vec<_> = now.iter().filter(|line| !before.contains(line)).collect();
                before.iter().filter(|line| !now.contains(line)).any(|old| {
                    new.iter()
                        .any(|new| self.has_one(old) && there.has_one(old) || self.has_one(new) && there.has_one(new))
                })
            }
        }

        fn ref_doc_under<'a>(before: &[&'a [u8]]) -> Vec<&'a [u8]> {
            let mut level = usize::MAX;
            let mut under = vec![];
            for line in before.iter().rev() {
                if let Some(outer) = doc_heading_level(line).filter(|outer| *outer < level) {
                    level = outer;
                    under.push(line.trim_ascii());
                }
            }
            under
        }

        fn ref_doc_whole(ls: &[&[u8]], after: &[&[u8]]) -> bool {
            let Some(next) = after.iter().find(|l| !l.trim_ascii().is_empty()) else { return true };
            let next_level = doc_heading_level(next);
            if let Some(level) = doc_section_level(ls) {
                return next_level.is_some_and(|next| next <= level);
            }
            let indent = |l: &[u8]| l.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
            match ls.iter().rev().find_map(|l| doc_bullet_indent(l)) {
                Some(bullet) => next_level.is_some() || indent(next) <= bullet,
                None => true,
            }
        }

        fn ref_resolve_doc<'a>(base: &[&'a [u8]], at: Range<usize>, sides: [(&[&'a [u8]], Range<usize>); 2]) -> Option<(Vec<&'a [u8]>, &'static str)> {
            let [mine, theirs] = sides.each_ref().map(|(ls, at)| &ls[at.clone()]);
            if !at.is_empty() || base.iter().all(|l| l.trim_ascii().is_empty()) || !fences_balanced(&base[..at.start]) {
                return None;
            }
            let [under_mine, under_theirs] = sides.each_ref().map(|(ls, at)| ref_doc_under(&ls[..at.start]));
            if under_mine != under_theirs
                || sides.iter().any(|(ls, at)| !ref_doc_whole(&ls[at.clone()], &ls[at.end..]))
                || !doc_openings(mine).is_disjoint(&doc_openings(theirs))
            {
                return None;
            }
            let (refs, known) = (doc_refs(theirs), doc_refs(base));
            if doc_refs(mine).iter().any(|r| refs.contains(r) && !known.contains(r)) {
                return None;
            }
            let both = |of: fn(&[&[u8]]) -> Option<usize>| of(mine).is_some() && of(mine) == of(theirs);
            if both(doc_list_indent) {
                let is_blank = |l: &&[u8]| l.trim_ascii().is_empty();
                return Some((join_doc_blocks(mine, theirs, mine.iter().chain(theirs).any(is_blank)), "both list items kept"));
            }
            both(doc_section_level).then(|| (join_doc_blocks(mine, theirs, true), "both sections kept"))
        }

        fn ref_comes_back(versions: [&[&[u8]]; 3], merged: &[u8]) -> bool {
            let [base, yours, trunk] = versions.map(|lines| count(lines).0);
            let (now, inside) = count(&lines(merged));
            base.into_iter().filter(|(_, was)| *was == 1).any(|(line, _)| {
                let [yours, trunk] = [&yours, &trunk].map(|side| side.get(line).copied().unwrap_or(0));
                yours.max(trunk) < 2 && now.get(line).is_some_and(|now| *now > yours.min(trunk).max(inside.contains(line).into()))
            })
        }

        pub(super) fn ref_rests_on_what_is_gone(base: &[u8], yours: &[u8], trunk: &[u8]) -> bool {
            fn word_count(text: &[u8]) -> HashMap<&[u8], usize> {
                let mut count = HashMap::new();
                for word in text.split(|c| !in_word(c)).filter(|word| word.len() > 4) {
                    *count.entry(word).or_default() += 1;
                }
                count
            }
            let (yours, trunk) = (word_count(yours), word_count(trunk));
            word_count(base).into_iter().filter(|(_, was)| *was > 2).any(|(word, was)| {
                let now = [&yours, &trunk].map(|side| side.get(word).copied().unwrap_or(0));
                now.contains(&0) && now.iter().any(|now| *now > was)
            })
        }

        pub(super) fn ref_merge_text_inner(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels, doc: bool) -> TextMerge {
            let base_lines = lines(base);
            let (mut y, mut t) = (Side::new(&base_lines, yours), Side::new(&base_lines, trunk));
            let blocks = marker_blocks(&base_lines);
            for side in [&mut y, &mut t] {
                side.keep_whole(&marker_blocks(&side.lines), |h| Hunk { a: h.b, b: h.a });
                side.keep_whole(&blocks, |h| h);
            }
            if doc {
                y.keep_apart(&base_lines, &t.hunks);
                t.keep_apart(&base_lines, &y.hunks);
            }
            let [places, y_places, t_places] = [&base_lines, &y.lines, &t.lines].map(|ls| RefPlaces::new(ls.clone()));
            let mut out = Out::default();
            let mut regions = vec![];
            let mut resolved = vec![];
            let mut done = 0;
            let mut last: Option<Lone> = None;
            let mut asked = 0..DOC_COLLISIONS;
            while let Some(mut start) = [y.next(), t.next()].into_iter().flatten().map(|h| h.a.start).min() {
                let (mut y_start, mut t_start) = (y.position(start), t.position(start));
                let (y_first, t_first) = (y.at, t.at);
                let mut end = start;
                loop {
                    let before = (end, y.at, t.at);
                    end = y.take(end);
                    end = t.take(end);
                    if before == (end, y.at, t.at) {
                        break;
                    }
                }
                let (y_changed, t_changed) = (y.at > y_first, t.at > t_first);
                let alone = y_changed != t_changed;
                let mut here = None;
                if alone {
                    let (new, there, at) = if y_changed {
                        (&y.lines[y_start..y.position(end)], &t_places, t_start)
                    } else {
                        (&t.lines[t_start..t.position(end)], &y_places, y_start)
                    };
                    let old = &base_lines[start..end];
                    if new.iter().chain(old).find_map(|line| indent(line)).is_some_and(|within| places.is_elsewhere(start, there, at, within)) {
                        return whole_conflict(&base_lines.concat(), yours, trunk, labels);
                    }
                    here = Some(new_lines(old, new));
                }
                let twin = last.take().filter(|last| {
                    last.yours != y_changed
                        && !base_lines[done..start].iter().any(|l| l.iter().any(in_word))
                        && here.as_ref().is_some_and(|here| is_same_block(&last.new, here))
                });
                if let Some(twin) = &twin {
                    [start, y_start, t_start] = twin.at;
                    out.text.truncate(twin.out.0);
                    out.count = twin.out.1;
                    done = start;
                }
                out.extend(&base_lines[done..start]);
                done = end;
                last = here
                    .filter(|_| twin.is_none())
                    .map(|new| Lone { yours: y_changed, new, at: [start, y_start, t_start], base_bytes_at: 0, out: (out.text.len(), out.count), base_range: 0..0, emitted: 0..0 });
                let (y_lines, t_lines) = (y_start..y.position(end), t_start..t.position(end));
                let old = &base_lines[start..end];
                let (mine, theirs) = (&y.lines[y_lines.clone()], &t.lines[t_lines.clone()]);
                if twin.is_some() {
                    emit_conflict_zealous(old, mine, theirs, y_start, labels, &mut out, &mut regions, None);
                    continue;
                }
                if !t_changed || mine == theirs {
                    out.extend(mine);
                } else if !y_changed {
                    out.extend(theirs);
                } else if let Some((one, why)) = resolve_certain(old, mine, theirs) {
                    push_unique(&mut resolved, why);
                    out.extend(one);
                } else if doc
                    && asked.next().is_some()
                    && let Some((both, why)) = ref_resolve_doc(&base_lines, start..end, [(&y.lines, y_lines), (&t.lines, t_lines)])
                {
                    push_unique(&mut resolved, why);
                    out.extend(&both);
                } else {
                    emit_conflict_zealous(old, mine, theirs, y_start, labels, &mut out, &mut regions, None);
                }
            }
            out.extend(&base_lines[done..]);
            if ref_comes_back([&base_lines, &y.lines, &t.lines], &out.text) {
                return whole_conflict(&base_lines.concat(), yours, trunk, labels);
            }
            TextMerge { text: out.text, regions, resolved }
        }

        pub(super) fn ref_merge_file_text(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels, doc: bool) -> TextMerge {
            let mut merged = ref_merge_text_inner(base, yours, trunk, labels, doc);
            if !doc && !merged.resolved.is_empty() && ref_rests_on_what_is_gone(base, yours, trunk) {
                merged = whole_conflict(base, yours, trunk, labels);
            }
            merged
        }
    }

    fn merge_file_bytes(base: &[u8], yours: &[u8], trunk: &[u8], path: &str) -> TextMerge {
        let mut store = MemoryStore::default();
        let mut draft = Draft::new(&store);
        let put = |d: &mut Draft, bytes: &[u8]| FileRef { kind: Kind::File, hash: d.put_blob(bytes) };
        let (b, y, t) = (put(&mut draft, base), put(&mut draft, yours), put(&mut draft, trunk));
        let new = draft.new;
        store.keep(new);
        match merge_file(&store, path, Some(b), y, t, &Options::default()).unwrap() {
            FileMerge::Same(f) => TextMerge { text: store.blob(f.hash).unwrap().to_vec(), ..TextMerge::default() },
            FileMerge::Text(_, m) => m,
            FileMerge::Binary => panic!("expected text merge"),
        }
    }

    #[test]
    fn optimized_merge_matches_reference_byte_for_byte() {
        let labels = Labels::default();
        let assert_same = |seed: u64, kind: &str, base: &[u8], yours: &[u8], trunk: &[u8], doc: bool| {
            let expected = reference::ref_merge_file_text(base, yours, trunk, &labels, doc);
            let actual = if doc {
                merge_text_inner(base, yours, trunk, &labels, true)
            } else {
                // Avoid FileMerge::Same short-circuit when yours == trunk or base == yours/trunk
                // by testing both merge_text_inner and merge_file when inputs are distinct.
                if base != yours && base != trunk && yours != trunk {
                    merge_file_bytes(base, yours, trunk, "a.rs")
                } else {
                    let (mut m, base_lines, y_side, t_side) = merge_text_with_hunks(base, yours, trunk, &labels, false);
                    if !m.resolved.is_empty() && rests_on_what_is_gone_hunks(&base_lines, &y_side, &t_side) {
                        m = whole_conflict(base, yours, trunk, &labels);
                    }
                    m
                }
            };
            assert_eq!(actual.text, expected.text, "{kind} seed {seed}: text mismatch\nbase={base:?}\nyours={yours:?}\ntrunk={trunk:?}");
            assert_eq!(actual.regions, expected.regions, "{kind} seed {seed}: regions mismatch");
            assert_eq!(actual.resolved, expected.resolved, "{kind} seed {seed}: resolved mismatch");
        };

        // 1) 2,500 randomized code/text merges: indented blocks, braces, `#define`, markers,
        //    duplicate lines, moved lines, shared-edge/whitespace resolutions, word-removal,
        //    non-ASCII/non-UTF-8 bytes, and missing trailing newlines.
        let code_pool: &[&[u8]] = &[
            b"fn alpha_fn() {\n",
            b"fn beta_fn() {\n",
            b"    alpha_word(1);\n",
            b"    alpha_word(2);\n",
            b"    beta_word();\n",
            b"        nested_call();\n",
            b"    }\n",
            b"}\n",
            b"#define FLAG 1\n",
            b"\n",
            b"   \n",
            b"    \xd0\x9c\xd0\xbe\xd1\x81\xd0\xba\xd0\xb2\xd0\xb0();\n",
            b"    bad_\xff_word();\n",
            b"<<<<<<< yours: old\n",
            b"||||||| before\n",
            b"=======\n",
            b">>>>>>> theirs: old\n",
            b">>>>>>> trunk: legacy\n",
        ];
        for seed in 1..=2500 {
            let mut next = random(seed);
            let len = next(20);
            let mut base_lines: Vec<Vec<u8>> = (0..len)
                .map(|i| {
                    if next(4) == 0 {
                        format!("    unique_{i}();\n").into_bytes()
                    } else {
                        code_pool[next(code_pool.len())].to_vec()
                    }
                })
                .collect();
            if next(5) == 0 {
                // Inject a complete older conflict marker block.
                let block = format!("{OPEN}a\n    mine_blk();\n{BASE}\n    orig_blk();\n{SPLIT}\n    theirs_blk();\n{CLOSE}b\n");
                let at = next(base_lines.len() + 1);
                for (k, l) in lines(block.as_bytes()).into_iter().enumerate() {
                    base_lines.insert(at + k, l.to_vec());
                }
            }
            let mutate = |next: &mut dyn FnMut(usize) -> usize, src: &[Vec<u8>], tag: &str| -> Vec<u8> {
                let mut out = src.to_vec();
                let ops = 1 + next(4);
                for op in 0..ops {
                    match next(7) {
                        0 => {
                            // Insert line
                            let at = next(out.len() + 1);
                            let line = match next(5) {
                                0 => format!("    {tag}_added_{op}();\n").into_bytes(),
                                1 => b"    alpha_word(9);\n".to_vec(),
                                2 => b"    shared_add();\n".to_vec(),
                                3 => code_pool[next(code_pool.len())].to_vec(),
                                _ => format!("    {tag}_line_{op}() \n").into_bytes(),
                            };
                            out.insert(at, line);
                        }
                        1 if !out.is_empty() => {
                            // Delete line(s)
                            let at = next(out.len());
                            let n = (1 + next(2)).min(out.len() - at);
                            out.drain(at..at + n);
                        }
                        2 if !out.is_empty() => {
                            // Replace line (sometimes trailing-space only to hit resolve_whitespace)
                            let at = next(out.len());
                            if next(3) == 0 && out[at].ends_with(b"\n") {
                                let mut s = out[at][..out[at].len() - 1].to_vec();
                                s.extend_from_slice(b"  \n");
                                out[at] = s;
                            } else if next(2) == 0 {
                                out[at] = b"    shared_edit();\n".to_vec();
                            } else {
                                out[at] = format!("    {tag}_edit_{op}();\n").into_bytes();
                            }
                        }
                        3 if out.len() >= 2 => {
                            // Move a line or block (triggers comes_back / Places)
                            let from = next(out.len());
                            let len = (1 + next(2)).min(out.len() - from);
                            let blk: Vec<_> = out.drain(from..from + len).collect();
                            let to = next(out.len() + 1);
                            out.splice(to..to, blk);
                        }
                        4 => {
                            // Delete every occurrence of `alpha_word` (triggers rests_on_what_is_gone)
                            for line in &mut out {
                                if line.windows(10).any(|w| w == b"alpha_word") {
                                    *line = b"    renamed_fn();\n".to_vec();
                                }
                            }
                        }
                        5 => {
                            // Add a 3-line balanced block (triggers twin / resolve_shared_edge)
                            let at = next(out.len() + 1);
                            let blk = [b"fn blk() {\n".to_vec(), b"    step_one();\n".to_vec(), b"    step_two();\n".to_vec(), b"}\n".to_vec()];
                            out.splice(at..at, blk);
                        }
                        _ => {}
                    }
                }
                let mut bytes: Vec<u8> = out.into_iter().flatten().collect();
                if next(6) == 0 && bytes.ends_with(b"\n") {
                    bytes.pop();
                }
                bytes
            };
            let mut base_bytes: Vec<u8> = base_lines.iter().flatten().copied().collect();
            if next(6) == 0 && base_bytes.ends_with(b"\n") {
                base_bytes.pop();
            }
            let yours = mutate(&mut next, &base_lines, "y");
            let trunk = mutate(&mut next, &base_lines, "t");
            assert_same(seed, "code", &base_bytes, &yours, &trunk, false);
        }

        // 2) 2,500 randomized Markdown / AsciiDoc merges: headings, release cuts, fenced code
        //    blocks, nested bullets, `#refs`, blank docs, markers, and missing trailing newlines.
        let doc_pool: &[&[u8]] = &[
            b"# Top\n",
            b"## Unreleased\n",
            b"## 1.0\n",
            b"### Fixed\n",
            b"= Doc\n",
            b"== Sec\n",
            b"- item one (#101)\n",
            b"- item two (#102)\n",
            b"* star item\n",
            b"  - nested item\n",
            b"    continuation\n",
            b"```\n",
            b"~~~\n",
            b"  ```rust\n",
            b"plain paragraph\n",
            b"\n",
            b"  \n",
            b"=======\n",
            b"<<<<<<< yours: a\n",
        ];
        for seed in 1..=2500 {
            let mut next = random(seed + 100_000);
            let len = if next(15) == 0 { next(4) } else { 1 + next(20) };
            let base_lines: Vec<Vec<u8>> = if next(20) == 0 {
                // Blank-only document
                vec![b"\n".to_vec(); len]
            } else {
                (0..len).map(|_| doc_pool[next(doc_pool.len())].to_vec()).collect()
            };
            // Choose 1..=3 insertion points so both sides frequently collide at the same line.
            let spots: Vec<usize> = (0..1 + next(3)).map(|_| next(base_lines.len() + 1)).collect();
            let mutate_doc = |next: &mut dyn FnMut(usize) -> usize, src: &[Vec<u8>], tag: &str| -> Vec<u8> {
                let mut out = src.to_vec();
                let mut inserts: Vec<(usize, Vec<Vec<u8>>)> = vec![];
                for &spot in &spots {
                    let block: Vec<Vec<u8>> = match next(8) {
                        0 => vec![format!("- {tag} fix (#{}).\n", 101 + next(4)).into_bytes()],
                        1 => vec![format!("- {tag} item (#200).\n").into_bytes(), b"  detail line\n".to_vec()],
                        2 => vec![format!("* {tag} star.\n").into_bytes(), b"\n".to_vec()],
                        3 => vec![format!("## {tag} section\n").into_bytes(), b"\n".to_vec(), format!("Body {tag}.\n").into_bytes()],
                        4 => vec![b"- shared opening\n".to_vec()],
                        5 => vec![b"  - indented bullet\n".to_vec()],
                        6 => vec![b"```\n".to_vec(), format!("code {tag}\n").into_bytes(), if next(2) == 0 { b"```\n".to_vec() } else { b"unclosed\n".to_vec() }],
                        _ => vec![format!("plain {tag}\n").into_bytes()],
                    };
                    inserts.push((spot, block));
                }
                inserts.sort_by_key(|(at, _)| Reverse(*at));
                for (at, blk) in inserts {
                    let at = at.min(out.len());
                    out.splice(at..at, blk);
                }
                // Occasionally rename/insert/delete a heading or move a line.
                if next(3) == 0 && !out.is_empty() {
                    let at = next(out.len());
                    match next(4) {
                        0 => out[at] = format!("## Release {tag}\n").into_bytes(),
                        1 => out.insert(at, b"## 2.0\n".to_vec()),
                        2 => {
                            out.remove(at);
                        }
                        _ => {
                            let line = out.remove(at);
                            let to = next(out.len() + 1);
                            out.insert(to, line);
                        }
                    }
                }
                let mut bytes: Vec<u8> = out.into_iter().flatten().collect();
                if next(8) == 0 && bytes.ends_with(b"\n") {
                    bytes.pop();
                }
                bytes
            };
            let mut base_bytes: Vec<u8> = base_lines.iter().flatten().copied().collect();
            if next(8) == 0 && base_bytes.ends_with(b"\n") {
                base_bytes.pop();
            }
            let yours = mutate_doc(&mut next, &base_lines, "yours");
            let trunk = mutate_doc(&mut next, &base_lines, "trunk");
            assert_same(seed, "doc", &base_bytes, &yours, &trunk, true);
        }

        // 3) 1,000 targeted stress seeds: >DOC_COLLISIONS docs, `rests_on_what_is_gone` threshold
        //    boundaries (was=2 vs was=3), and `Places` with >10 blank lines / `#define` / `}`.
        for seed in 1..=1000 {
            let mut next = random(seed + 200_000);
            if matches!(seed, 100 | 500 | 1000) {
                let n = DOC_COLLISIONS + 5;
                let base: String = (0..n).map(|i| format!("## S{i}\n\n- base {i}\n\n")).collect();
                let yours: String = (0..n).map(|i| format!("## S{i}\n\n- y {i}\n- base {i}\n\n")).collect();
                let trunk: String = (0..n).map(|i| format!("## S{i}\n\n- t {i}\n- base {i}\n\n")).collect();
                assert_same(seed, "many_doc", base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), true);
                continue;
            }
            let count = 1 + next(5);
            let mut base = String::from("fn header() {\n");
            for i in 0..count {
                base.push_str(&format!("    target_token({i});\n"));
            }
            base.push_str("    common_line();\n}\n");
            // Both sides resolve via shared-edge / whitespace while one deletes `target_token`
            // everywhere and the other adds one more occurrence.
            let mut yours = base.replace("common_line();\n", "common_line(); \n");
            let mut trunk = base.replace("common_line();\n", "common_line_v2();\n");
            if next(2) == 0 {
                yours = yours.replace("target_token", "other_token");
            }
            if next(2) == 0 {
                trunk.push_str("    target_token(99);\n");
            }
            if next(3) == 0 {
                // Swap sides
                std::mem::swap(&mut yours, &mut trunk);
            }
            assert_same(seed, "gone", base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), false);
        }
    }

    #[test]
    fn lazy_places_matches_jump_table_before_and_after_budget() {
        let pool: &[&[u8]] = &[
            b"fn top() {\n",
            b"  if cond {\n",
            b"    for x in xs {\n",
            b"      inner();\n",
            b"        deep();\n",
            b"      }\n",
            b"    }\n",
            b"  }\n",
            b"}\n",
            b"#define MACRO 1\n",
            b"  #pragma once\n",
            b"\n",
            b"   \n",
            b"\t\n",
        ];
        for seed in 1..=300 {
            let mut next = random(seed + 300_000);
            let ls: Vec<&[u8]> = (0..25).map(|_| pool[next(pool.len())]).collect();
            let direct = Places::default();
            let table = Places::default();
            _ = table.around.set(Places::build_around(&ls));
            for at in 0..=ls.len() {
                for within in 0..=8 {
                    assert_eq!(direct.around(&ls, at, within), table.around(&ls, at, within), "seed {seed} at={at} within={within}");
                }
            }
        }
        // Force crossing `PLACES_WALK_BUDGET` mid-merge while `other_first > 0` so both walk and table paths run.
        let blank = |i: usize| (0..14).map(|bit| if i >> bit & 1 == 0 { ' ' } else { '\t' }).collect::<String>() + "\n";
        let base = format!("fn top() {{\n{}}}\n", (0..3_000).map(blank).collect::<String>());
        let yours = format!("fn top() {{\n{}}}\n", (0..3_000).map(|i| blank(i) + if i % 6 == 0 { "    step();\n" } else { "" }).collect::<String>());
        let trunk = base.replacen("fn top() {\n", "fn renamed_top() {\n", 1);
        let labels = Labels::default();
        let opt = merge_text_inner(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &labels, false);
        let ref_ = reference::ref_merge_text_inner(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &labels, false);
        assert_eq!(opt.text, ref_.text);
        assert_eq!(opt.regions, ref_.regions);
        assert_eq!(opt.resolved, ref_.resolved);
    }

    #[test]
    #[ignore]
    fn bench_merge_file_performance() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        fn bench(name: &str, path: &str, base: &[u8], yours: &[u8], trunk: &[u8], check: impl Fn(&TextMerge)) {
            let mut store = MemoryStore::default();
            let mut draft = Draft::new(&store);
            let put = |d: &mut Draft, bytes: &[u8]| FileRef { kind: Kind::File, hash: d.put_blob(bytes) };
            let (b, y, t) = (put(&mut draft, base), put(&mut draft, yours), put(&mut draft, trunk));
            let new = draft.new;
            store.keep(new);
            let opts = Options::default();

            // Warm-up + correctness check
            match merge_file(&store, path, Some(b), y, t, &opts).unwrap() {
                FileMerge::Text(_, m) => check(&m),
                _ => panic!("{name}: expected text merge"),
            }

            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                let res = merge_file(black_box(&store), black_box(path), black_box(Some(b)), black_box(y), black_box(t), black_box(&opts)).unwrap();
                black_box(&res);
                times.push(start.elapsed());
            }
            times.sort();
            let median = times[2];
            let fmt = |d: Duration| format!("{:.3} ms", d.as_secs_f64() * 1000.0);
            println!(
                "BENCH {name:<30} median={}  runs=[{}]",
                fmt(median),
                times.iter().map(|d| fmt(*d)).collect::<Vec<_>>().join(", ")
            );
        }

        // Build 30,000-line CHANGELOG.md (100 sections x 300 lines = 30,000 lines, containing #1..#10000).
        let build_changelog = |collisions: &[usize], shared_ref: bool| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
            let mut base = String::with_capacity(1_500_000);
            let mut yours = String::with_capacity(1_510_000);
            let mut trunk = String::with_capacity(1_510_000);
            let mut ref_id = 1usize;
            for sec in 0..100usize {
                let heading = format!("## Release {sec}\n\n");
                base.push_str(&heading);
                yours.push_str(&heading);
                trunk.push_str(&heading);
                if collisions.contains(&sec) {
                    if shared_ref {
                        yours.push_str(&format!("- Yours update for section {sec} (#{}).\n", sec + 100));
                        trunk.push_str(&format!("- Trunk update for section {sec} (#{}).\n", sec + 100));
                    } else {
                        yours.push_str(&format!("- Yours update for section {sec} (#{}).\n", 91_000 + sec));
                        trunk.push_str(&format!("- Trunk update for section {sec} (#{}).\n", 92_000 + sec));
                    }
                }
                for item in 0..297usize {
                    let r = ((ref_id - 1) % 10_000) + 1;
                    ref_id += 1;
                    let line = format!("- Entry {sec}.{item} fixing issue #{r}.\n");
                    base.push_str(&line);
                    yours.push_str(&line);
                    trunk.push_str(&line);
                }
                base.push('\n');
                yours.push('\n');
                trunk.push('\n');
            }
            (base.into_bytes(), yours.into_bytes(), trunk.into_bytes())
        };

        let c1 = vec![50];
        let c20: Vec<usize> = (0..20).map(|i| i * 5).collect();
        let c100: Vec<usize> = (0..100).collect();

        let (b, y, t) = build_changelog(&c1, false);
        bench("changelog_30k_1_collision", "CHANGELOG.md", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved == ["both list items kept"]);
        });

        let (b, y, t) = build_changelog(&c20, false);
        bench("changelog_30k_20_collisions", "CHANGELOG.md", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved == ["both list items kept"]);
        });

        let (b, y, t) = build_changelog(&c100, false);
        bench("changelog_30k_100_collisions", "CHANGELOG.md", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved == ["both list items kept"]);
        });

        let (b, y, t) = build_changelog(&c100, true);
        bench("changelog_30k_100_shared_ref", "CHANGELOG.md", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved == ["both list items kept"]);
        });

        // Build 50,000-line `.rs` file (5,000 functions x 10 lines = 50,000 lines).
        let build_rs = |y_edits: &[usize], t_edits: &[usize], resolved_at: Option<(usize, usize)>| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
            let mut base = String::with_capacity(1_800_000);
            let mut yours = String::with_capacity(1_800_000);
            let mut trunk = String::with_capacity(1_800_000);
            for f in 0..5000usize {
                let header = format!("fn func_{f}(input: usize) -> usize {{\n    let a = input + {f};\n    let b = a * 2;\n");
                let mid = format!("    let c = compute_{f}(b);\n    let d = combine_{f}(c, a);\n");
                let tail = format!("    let e = adjust_{f}(d);\n    let f_val = finalize_{f}(e);\n    f_val + 1\n}}\n\n");
                base.push_str(&header);
                base.push_str(&mid);
                base.push_str(&tail);

                yours.push_str(&header);
                trunk.push_str(&header);
                if y_edits.contains(&f) {
                    yours.push_str(&format!("    let c = compute_{f}_yours(b);\n    let d = combine_{f}(c, a);\n"));
                    trunk.push_str(&mid);
                } else if t_edits.contains(&f) {
                    yours.push_str(&mid);
                    trunk.push_str(&format!("    let c = compute_{f}_trunk(b);\n    let d = combine_{f}(c, a);\n"));
                } else if resolved_at.is_some_and(|(r1, _)| f == r1) {
                    // Shared edge edit: both change `c`, trunk also changes `d`.
                    yours.push_str(&format!("    let c = compute_{f}(b + 1);\n    let d = combine_{f}(c, a);\n"));
                    trunk.push_str(&format!("    let c = compute_{f}(b + 1);\n    let d = combine_{f}_v2(c, a);\n"));
                } else if resolved_at.is_some_and(|(_, r2)| f == r2) {
                    // Whitespace normalization: yours adds trailing space, trunk edits.
                    yours.push_str(&format!("    let c = compute_{f}(b);  \n    let d = combine_{f}(c, a);\n"));
                    trunk.push_str(&format!("    let c = compute_{f}_fast(b);\n    let d = combine_{f}(c, a);\n"));
                } else {
                    yours.push_str(&mid);
                    trunk.push_str(&mid);
                }
                yours.push_str(&tail);
                trunk.push_str(&tail);
            }
            (base.into_bytes(), yours.into_bytes(), trunk.into_bytes())
        };

        let (b, y, t) = build_rs(&[500, 1500, 2500, 3500, 4500], &[800, 1800, 2800, 3800, 4800], None);
        bench("code_50k_5_spread_edits_rs", "src/lib.rs", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.is_empty());
        });

        let (b, y, t) = build_rs(&[500, 1500, 2500, 3500, 4500], &[800, 1800, 2800, 3800, 4800], Some((1000, 3000)));
        bench("code_50k_2_resolved_rs", "src/lib.rs", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.len() == 2);
        });

        let (b, y, t) = build_rs(&[2500, 2502, 2504, 2506, 2508], &[2501, 2503, 2505, 2507, 2509], None);
        bench("code_50k_5_local_edits_rs", "src/lib.rs", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.is_empty());
        });

        let (b, y, t) = build_rs(&[2500, 2502, 2504, 2506, 2508], &[2501, 2503, 2505, 2507, 2509], Some((2510, 2512)));
        bench("code_50k_local_resolved_rs", "src/lib.rs", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.len() == 2);
        });

        // Build 50,000-line `.txt` file (indent 0 lines) with 5 small edits per side.
        let build_txt = |y_lines: &[usize], t_lines: &[usize]| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
            let mut base = String::with_capacity(1_500_000);
            let mut yours = String::with_capacity(1_500_000);
            let mut trunk = String::with_capacity(1_500_000);
            for i in 0..50_000usize {
                let l = format!("record {i:05} payload value alpha_{i} beta_{i}\n");
                base.push_str(&l);
                if y_lines.contains(&i) {
                    yours.push_str(&format!("record {i:05} payload value yours_{i} beta_{i}\n"));
                    trunk.push_str(&l);
                } else if t_lines.contains(&i) {
                    yours.push_str(&l);
                    trunk.push_str(&format!("record {i:05} payload value trunk_{i} beta_{i}\n"));
                } else {
                    yours.push_str(&l);
                    trunk.push_str(&l);
                }
            }
            (base.into_bytes(), yours.into_bytes(), trunk.into_bytes())
        };
        let (b, y, t) = build_txt(&[5_000, 15_000, 25_000, 35_000, 45_000], &[8_000, 18_000, 28_000, 38_000, 48_000]);
        bench("text_50k_5_spread_edits_txt", "data.txt", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.is_empty());
        });
        let (b, y, t) = build_txt(&[25_000, 25_004, 25_008, 25_012, 25_016], &[25_002, 25_006, 25_010, 25_014, 25_018]);
        bench("text_50k_5_local_edits_txt", "data.txt", &b, &y, &t, |m| {
            assert!(m.regions.is_empty() && m.resolved.is_empty());
        });
    }
}
