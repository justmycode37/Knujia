//! Three-way merges: of texts by lines, and of whole snapshots. `yours` is the work of one agent,
//! `trunk` is what has landed meanwhile, and `base` is what both started from.

use crate::diff::{Hunk, hunks, is_text, lines};
use crate::objects::{Delta, Draft, Edits, FileRef, Kind, Node, Source, diff_trees};
use crate::paths::fold_name;
use crate::{Hash, Result, words};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet};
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

pub fn has_markers(text: &[u8]) -> bool {
    lines(text).iter().any(|line| line.starts_with(OPEN.as_bytes()) || line.starts_with(CLOSE.as_bytes()) || line.trim_ascii_end() == BASE.as_bytes())
}

/// Merges two versions of a text. Works on bytes, so text that isn't valid UTF-8 survives.
///
/// Only resolves a conflict when the combined result is certain.
pub fn merge_text(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    merge_text_inner(base, yours, trunk, labels, true, false)
}

/// An older collision that nobody has settled: where its four markers stand.
struct Block {
    open: usize,
    base: usize,
    split: usize,
    close: usize,
}

/// All that are complete. Anything else that looks like a marker is text: half of one that somebody
/// left, or an example in a document. If one marker could be two lines, more of it counts as written by
/// somebody, and less as what was there before.
fn marker_blocks(lines: &[&[u8]]) -> Vec<Block> {
    let mut blocks = vec![];
    // The last line that may begin one, the last two that may be its first half, and what only lacks its
    // end. The other half of whatever begins after that may never come.
    let (mut open, mut half, mut nearly) = (None, None, None);
    for (i, line) in lines.iter().enumerate() {
        match line.trim_ascii_end() {
            _ if line.starts_with(OPEN.as_bytes()) => open = Some(i),
            l if l == BASE.as_bytes() => half = open.map(|open| (open, i)).or(half),
            l if l == SPLIT.as_bytes() && let Some((open_at, base)) = half => {
                nearly = Some(Block { open: open_at, base, split: i, close: i });
                (open, half) = (None, None);
            }
            _ if line.starts_with(CLOSE.as_bytes()) => {
                blocks.extend(nearly.take().map(|block| Block { close: i, ..block }));
                (open, half) = (None, None);
            }
            _ => {}
        }
    }
    blocks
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

/// How many collisions of a document are worth a look. Each look reads all of it.
const DOC_COLLISIONS: usize = 100;

fn merge_text_inner(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels, allow_moved: bool, doc: bool) -> TextMerge {
    let base = lines(base);
    let (mut y, mut t) = (Side::new(&base, yours), Side::new(&base, trunk));
    let blocks = marker_blocks(&base);
    for side in [&mut y, &mut t] {
        side.keep_whole(&marker_blocks(&side.lines), |h| Hunk { a: h.b, b: h.a });
        side.keep_whole(&blocks, |h| h);
    }
    // If one side moved a unique block (>= 4 non-blank lines) elsewhere in the file while the
    // other side edited inside that block, carry the edit to the block's new location first.
    if allow_moved && let Some(mut moved) = merge_moved_blocks(&base, &y, &t, labels, doc) {
        push_unique(&mut moved.resolved, "moved with its block");
        return moved;
    }
    let mut out = Out::default();
    let mut regions = vec![];
    let mut resolved = vec![];
    // Everything in the base before this is dealt with.
    let mut done = 0;
    let mut asked = 0..DOC_COLLISIONS;
    let mut last_side = None;
    let mut last_hunk_nonblank: Vec<&[u8]> = vec![];
    while let Some(start) = [y.next(), t.next()].into_iter().flatten().map(|h| h.a.start).min() {
        let (y_start, t_start) = (y.position(start), t.position(start));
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
        // Guard against two opposite-side hunks separated only by blank line(s) that each insert
        // near-duplicate multi-line blocks (e.g. a diff anchor splitting the same new method on
        // opposite sides of a blank line).
        if y_changed != t_changed && last_side.is_some_and(|last| last != y_changed) {
            let gap_is_blank = base[done..start].iter().all(|l| l.trim_ascii().is_empty());
            let cur_lines = if y_changed {
                &y.lines[y_start..y.position(end)]
            } else {
                &t.lines[t_start..t.position(end)]
            };
            if gap_is_blank && !last_hunk_nonblank.is_empty() {
                let cur_nb: Vec<&[u8]> = cur_lines.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect();
                if cur_nb.len() >= 5 && last_hunk_nonblank.len() >= 5 {
                    let prev_set: HashSet<&[u8]> = last_hunk_nonblank.iter().copied().collect();
                    let shared = cur_nb.iter().filter(|l| prev_set.contains(*l)).count();
                    let smaller = cur_nb.len().min(last_hunk_nonblank.len());
                    if shared * 2 >= smaller {
                        return whole_conflict(&base.concat(), yours, trunk, labels);
                    }
                }
            }
        }
        if y_changed != t_changed {
            last_side = Some(y_changed);
            let cur_lines = if y_changed {
                &y.lines[y_start..y.position(end)]
            } else {
                &t.lines[t_start..t.position(end)]
            };
            last_hunk_nonblank = if cur_lines.len() >= 5 {
                cur_lines.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect()
            } else {
                vec![]
            };
        } else {
            last_side = None;
            last_hunk_nonblank.clear();
        }
        out.extend(&base[done..start]);
        done = end;
        let old = &base[start..end];
        let mine = &y.lines[y_start..y.position(end)];
        let theirs = &t.lines[t_start..t.position(end)];
        if !t_changed || mine == theirs {
            out.extend(mine);
        } else if !y_changed {
            out.extend(theirs);
        } else if let Some((lines_out, why)) = resolve_certain(old, mine, theirs) {
            push_unique(&mut resolved, why);
            out.extend_owned(&lines_out);
        } else if doc && asked.next().is_some() && let Some((lines_out, why)) = resolve_doc(&base, start..end, [(&y.lines, y_start..y.position(end)), (&t.lines, t_start..t.position(end))]) {
            push_unique(&mut resolved, why);
            out.extend_owned(&lines_out);
        } else {
            emit_conflict_zealous(old, mine, theirs, y_start, labels, &mut out, &mut regions);
        }
    }
    out.extend(&base[done..]);
    if moved_apart([&base, &y.lines, &t.lines], &out.text) {
        return whole_conflict(&base.concat(), yours, trunk, labels);
    }
    TextMerge { text: out.text, regions, resolved }
}

/// Whether both sides moved the same line, but to different places: every version has it once, and the
/// result twice. What is between markers is looked at anyway.
fn moved_apart(versions: [&[&[u8]]; 3], merged: &[u8]) -> bool {
    let mut twice = count(&lines(merged), |line| !line.trim_ascii().is_empty());
    twice.retain(|_, count| *count == 2);
    !twice.is_empty() && {
        let counts = versions.map(|version| count(version, |line| twice.contains_key(line)));
        twice.keys().any(|line| counts.iter().all(|count| count.get(line) == Some(&1)))
    }
}

/// How often each of the lines asked for is there outside of markers. Only between them counts as once.
fn count<'a>(lines: &[&'a [u8]], wanted: impl Fn(&[u8]) -> bool) -> HashMap<&'a [u8], usize> {
    let mut count = HashMap::new();
    let blocks = marker_blocks(lines);
    let mut from = 0;
    for (open, next) in blocks.iter().map(|b| (b.open, b.close + 1)).chain([(lines.len(), 0)]) {
        lines[from..open].iter().filter(|line| wanted(line)).for_each(|line| *count.entry(*line).or_insert(0) += 1);
        from = next;
    }
    for line in blocks.iter().flat_map(|b| &lines[b.open..b.close]).filter(|line| wanted(line)) {
        count.entry(*line).or_insert(1);
    }
    count
}

/// Emits a conflict minimizing its scope zealously: lines common to both sides at the edges OR
/// between two real differences are emitted outside the conflict markers, including with an empty
/// base. Runs in linear/O(N log N) time and is symmetric in `mine` and `theirs`.
fn emit_conflict_zealous(
    old: &[&[u8]],
    mine: &[&[u8]],
    theirs: &[&[u8]],
    y_start: usize,
    labels: &Labels,
    out: &mut Out,
    regions: &mut Vec<Region>,
) {
    let marked = mine;
    let [old, mine, theirs] = &without_markers([old, mine, theirs]);
    if mine == theirs && mine.len() < marked.len() {
        // The same collision on both sides, under other names. Nobody has settled it.
        return out.extend(marked);
    }
    let head = mine.iter().zip(theirs).take_while(|(a, b)| a == b).count();
    let tail = mine[head..].iter().rev().zip(theirs[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    out.extend(&mine[..head]);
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
    let pairs: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> = if swapped {
        raw.into_iter().map(|h| (h.b, h.a)).collect()
    } else {
        raw.into_iter().map(|h| (h.a, h.b)).collect()
    };

    // Align `o` against `first` once (linear) so middle common runs that also existed in `o` split
    // `o` cleanly across the resulting sub-conflicts.
    let o_hunks = if !o.is_empty() && pairs.len() >= 2 { hunks(o, first) } else { vec![] };
    let mut oh_idx = 0usize;
    let mut o_pos = 0usize;

    for (i, (mr, tr)) in pairs.iter().enumerate() {
        let sub_o = if i + 1 == pairs.len() {
            let s = &o[o_pos..];
            o_pos = o.len();
            s
        } else if o.is_empty() {
            &[]
        } else {
            let (c_start, c_end) = if swapped {
                (tr.end, pairs[i + 1].1.start)
            } else {
                (mr.end, pairs[i + 1].0.start)
            };
            while oh_idx < o_hunks.len() && o_hunks[oh_idx].b.end <= c_start {
                oh_idx += 1;
            }
            let covered = o_hunks.get(oh_idx).is_some_and(|h| h.b.start < c_end);
            if !covered {
                let shift_o = match oh_idx.checked_sub(1).map(|k| &o_hunks[k]) {
                    Some(h) => c_start - h.b.end + h.a.end,
                    None => c_start,
                };
                let c_len = c_end - c_start;
                if shift_o >= o_pos && shift_o + c_len <= o.len() && o[shift_o..shift_o + c_len] == first[c_start..c_end] {
                    let s = &o[o_pos..shift_o];
                    o_pos = shift_o + c_len;
                    s
                } else {
                    &[]
                }
            } else {
                &[]
            }
        };
        let sub_m = &m[mr.clone()];
        let sub_t = &t[tr.clone()];
        regions.push(Region {
            line: out.count + 1,
            your_line: y_start + head + mr.start + 1,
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
        if i + 1 < pairs.len() {
            out.extend(&m[mr.end..pairs[i + 1].0.start]);
        }
    }
    out.extend(&mine[mine.len() - tail..]);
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

    fn extend_owned(&mut self, lines: &[Vec<u8>]) {
        lines.iter().for_each(|line| self.line(line));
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

/// Resolves a conflicting hunk only when the combined result is certain without guessing,
/// returning the merged lines and a short plain-English description of how it was solved.
fn resolve_certain(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<(Vec<Vec<u8>>, &'static str)> {
    if let Some(r) = resolve_shared_edge(old, mine, theirs) {
        return Some((r, "same change plus more"));
    }
    if let Some(r) = resolve_shared_interior(old, mine, theirs) {
        return Some((r, "same change plus more"));
    }
    if let Some(r) = resolve_whitespace(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_intraline_tokens(old, mine, theirs) {
        let why = if is_single_import(old[0]) { "both imports kept" } else { "disjoint edits on one line" };
        return Some((r, why));
    }
    if let Some(r) = resolve_import_list(old, mine, theirs) {
        return Some((r, "both imports kept"));
    }
    if let Some(r) = resolve_imports(old, mine, theirs) {
        return Some((r, "both imports kept"));
    }
    None
}

/// Both sides made the exact same change at one edge of `old`, and one side left the rest of `old`
/// untouched while the other side also edited or extended that rest. Also handles both sides
/// inserting the exact same multi-line block plus one side inserting a second blank-line-separated
/// independent block.
fn resolve_shared_edge(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    let head = mine.iter().zip(theirs).take_while(|(a, b)| a == b).count();
    let tail = mine[head..].iter().rev().zip(theirs[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    if old.is_empty() {
        // Cherry-pick / backport + new block: both inserted the exact same >=3-line block A, and
        // one side also inserted an independent blank-line-separated >=3-line balanced block B.
        let non_blank = |s: &[&[u8]]| s.iter().filter(|l| !l.trim_ascii().is_empty()).count();
        if head >= 3 {
            let (shared, m_rest, t_rest) = (&mine[..head], &mine[head..], &theirs[head..]);
            let extra = if m_rest.is_empty() { Some(t_rest) } else if t_rest.is_empty() { Some(m_rest) } else { None };
            if let Some(extra) = extra
                && non_blank(shared) >= 3
                && non_blank(extra) >= 3
                && (shared.last().is_some_and(|l| l.trim_ascii().is_empty()) || extra.first().is_some_and(|l| l.trim_ascii().is_empty()))
                && delimiters_balanced_block(shared)
                && delimiters_balanced_block(extra)
                && block_identity(shared) != block_identity(extra)
            {
                let winner = if m_rest.is_empty() { theirs } else { mine };
                return Some(winner.iter().map(|l| l.to_vec()).collect());
            }
        }
        if tail >= 3 {
            let (m_rest, t_rest) = (&mine[..mine.len() - tail], &theirs[..theirs.len() - tail]);
            let shared = &mine[mine.len() - tail..];
            let extra = if m_rest.is_empty() { Some(t_rest) } else if t_rest.is_empty() { Some(m_rest) } else { None };
            if let Some(extra) = extra
                && non_blank(shared) >= 3
                && non_blank(extra) >= 3
                && (extra.last().is_some_and(|l| l.trim_ascii().is_empty()) || shared.first().is_some_and(|l| l.trim_ascii().is_empty()))
                && delimiters_balanced_block(shared)
                && delimiters_balanced_block(extra)
                && block_identity(shared) != block_identity(extra)
            {
                let winner = if m_rest.is_empty() { theirs } else { mine };
                return Some(winner.iter().map(|l| l.to_vec()).collect());
            }
        }
        return None;
    }
    if head > 0 && !old.starts_with(&mine[..head]) {
        let m_rest = &mine[head..];
        let t_rest = &theirs[head..];
        if !m_rest.is_empty() && old.len() > m_rest.len() && old.ends_with(m_rest) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if !t_rest.is_empty() && old.len() > t_rest.len() && old.ends_with(t_rest) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
        if m_rest.is_empty() && !t_rest.is_empty() && old.len() <= head && old.last() == Some(&mine[head - 1]) && !old[..old.len() - 1].contains(&mine[head - 1]) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if t_rest.is_empty() && !m_rest.is_empty() && old.len() <= head && old.last() == Some(&theirs[head - 1]) && !old[..old.len() - 1].contains(&theirs[head - 1]) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
    }
    if tail > 0 && !old.ends_with(&mine[mine.len() - tail..]) {
        let m_rest = &mine[..mine.len() - tail];
        let t_rest = &theirs[..theirs.len() - tail];
        if !m_rest.is_empty() && old.len() > m_rest.len() && old.starts_with(m_rest) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if !t_rest.is_empty() && old.len() > t_rest.len() && old.starts_with(t_rest) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
        if m_rest.is_empty() && !t_rest.is_empty() && old.len() <= tail && old.first() == Some(&mine[0]) && !old[1..].contains(&mine[0]) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if t_rest.is_empty() && !m_rest.is_empty() && old.len() <= tail && old.first() == Some(&theirs[0]) && !old[1..].contains(&theirs[0]) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
    }
    None
}

/// Both sides made an identical edit in the interior of a hunk (e.g. `old = [a, b, c]`,
/// `mine = [A, B, c]`, `theirs = [a, B, C]` -> `[A, B, C]`).
fn resolve_shared_interior(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() < 2 || mine.len() < 2 || theirs.len() < 2 {
        return None;
    }
    let old_set: HashSet<&[u8]> = old.iter().copied().collect();
    for (mi, &line) in mine.iter().enumerate() {
        if line.trim_ascii().is_empty() || old_set.contains(line) {
            continue;
        }
        // Must appear once in mine and once in theirs.
        if mine.iter().filter(|&&l| l == line).count() != 1 {
            continue;
        }
        let Some(ti) = theirs.iter().position(|&l| l == line) else { continue };
        if theirs.iter().filter(|&&l| l == line).count() != 1 {
            continue;
        }
        let (m_pre, m_suf) = (&mine[..mi], &mine[mi + 1..]);
        let (t_pre, t_suf) = (&theirs[..ti], &theirs[ti + 1..]);
        if !m_pre.is_empty() && !t_suf.is_empty() && m_pre.len() + t_suf.len() < old.len()
            && old.starts_with(m_pre) && old.ends_with(t_suf)
        {
            return Some(t_pre.iter().chain([&line]).chain(m_suf).map(|l| l.to_vec()).collect());
        }
        if !t_pre.is_empty() && !m_suf.is_empty() && t_pre.len() + m_suf.len() < old.len()
            && old.starts_with(t_pre) && old.ends_with(m_suf)
        {
            return Some(m_pre.iter().chain([&line]).chain(t_suf).map(|l| l.to_vec()).collect());
        }
    }
    None
}

/// Detects when one side relocated a unique multi-line block (`>= 4` non-blank lines) while the
/// other side edited inside that block, carrying the edit cleanly to the block's new location.
fn merge_moved_blocks(base: &[&[u8]], y: &Side, t: &Side, labels: &Labels, doc: bool) -> Option<TextMerge> {
    if let Some(res) = try_apply_moved(base, y, t, true, labels, doc) {
        return Some(res);
    }
    try_apply_moved(base, t, y, false, labels, doc)
}

fn try_apply_moved(base: &[&[u8]], mover: &Side, editor: &Side, mover_is_yours: bool, labels: &Labels, doc: bool) -> Option<TextMerge> {
    // Quick bail-out: mover must have both a pure deletion (>= 4 lines) and a pure insertion (>= 4 lines).
    let dels: Vec<&Hunk> = mover.hunks.iter().filter(|h| h.b.is_empty() && h.a.len() >= 4).collect();
    let inss: Vec<&Hunk> = mover.hunks.iter().filter(|h| h.a.is_empty() && h.b.len() >= 4).collect();
    if dels.is_empty() || inss.is_empty() {
        return None;
    }
    fn norm_lines<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect()
    }
    let mut rewritten_editor = false;
    let mut new_editor_lines: Vec<Vec<u8>> = editor.lines.iter().map(|l| l.to_vec()).collect();
    // Apply edits from back to front so earlier line indices stay valid.
    let mut pairs: Vec<(&Hunk, &Hunk, Vec<Vec<u8>>)> = vec![];
    for del in &dels {
        // Editor must have a hunk overlapping `del.a` (and contained within `del.a`) with non-empty edit.
        let edits: Vec<&Hunk> = editor.hunks.iter().filter(|h| h.a.start >= del.a.start && h.a.end <= del.a.end && h.a.start < del.a.end && !h.b.is_empty()).collect();
        if edits.is_empty() {
            continue;
        }
        // Make sure editor has no hunk straddling the boundary of `del.a`.
        if editor.hunks.iter().any(|h| (h.a.start < del.a.start && h.a.end > del.a.start) || (h.a.start < del.a.end && h.a.end > del.a.end)) {
            continue;
        }
        let old_block = &base[del.a.clone()];
        let old_lead = old_block.iter().take_while(|l| l.trim_ascii().is_empty()).count();
        let old_trail = old_block[old_lead..].iter().rev().take_while(|l| l.trim_ascii().is_empty()).count();
        let old_core_range = (del.a.start + old_lead)..(del.a.end - old_trail);
        let old_core = &base[old_core_range.clone()];
        let old_norm = norm_lines(old_core);
        if old_norm.len() < 4 {
            continue;
        }
        // All editor edits inside `del.a` must fall inside the non-blank core.
        if edits.iter().any(|h| h.a.start < old_core_range.start || h.a.end > old_core_range.end) {
            continue;
        }
        // Find a unique matching insertion in `mover`.
        let matches: Vec<&Hunk> = inss.iter().copied().filter(|ins| norm_lines(&mover.lines[ins.b.clone()]) == old_norm).collect();
        if matches.len() != 1 {
            continue;
        }
        let ins = matches[0];
        // Insertion site must not overlap with an edit in `editor`.
        if editor.hunks.iter().any(|h| h.a.start <= ins.a.start && h.a.end >= ins.a.start) {
            continue;
        }
        // Reconstruct editor's modified version of `old_core`.
        let mut ed_core: Vec<&[u8]> = vec![];
        let mut cur = old_core_range.start;
        for h in &edits {
            ed_core.extend_from_slice(&base[cur..h.a.start]);
            ed_core.extend_from_slice(&editor.lines[h.b.clone()]);
            cur = h.a.end;
        }
        ed_core.extend_from_slice(&base[cur..old_core_range.end]);
        let moved_block = &mover.lines[ins.b.clone()];
        let mov_lead = moved_block.iter().take_while(|l| l.trim_ascii().is_empty()).count();
        let mov_trail = moved_block[mov_lead..].iter().rev().take_while(|l| l.trim_ascii().is_empty()).count();
        let mov_core = &moved_block[mov_lead..moved_block.len() - mov_trail];
        // Merge old_core -> (mov_core, ed_core): handles both verbatim moves and uniform re-indents,
        // even when surrounding blank lines moved from the trailing edge to the leading edge.
        let merged_core = if mov_core == old_core {
            ed_core.iter().map(|l| l.to_vec()).collect()
        } else if let Some(reindented) = apply_uniform_indent(old_core, mov_core, &ed_core) {
            reindented
        } else {
            continue;
        };
        let mut merged_block = Vec::with_capacity(mov_lead + merged_core.len() + mov_trail);
        merged_block.extend(moved_block[..mov_lead].iter().map(|l| l.to_vec()));
        merged_block.extend(merged_core);
        merged_block.extend(moved_block[moved_block.len() - mov_trail..].iter().map(|l| l.to_vec()));
        pairs.push((del, ins, merged_block));
    }
    if pairs.is_empty() {
        return None;
    }
    // Rewrite mover's inserted block with `merged_block` and revert editor's edit at `del.a` back
    // to `base[del.a]` so the standard 3-way merge cleanly deletes `del.a` and inserts `merged_block`.
    let mut m_lines: Vec<Vec<u8>> = mover.lines.iter().map(|l| l.to_vec()).collect();
    pairs.sort_by_key(|(_, ins, _)| std::cmp::Reverse(ins.b.start));
    for (_, ins, merged_block) in &pairs {
        m_lines.splice(ins.b.clone(), merged_block.iter().cloned());
    }
    pairs.sort_by_key(|(del, _, _)| std::cmp::Reverse(del.a.start));
    for (del, _, _) in &pairs {
        // Locate `del.a` in `editor.lines` and restore it to `base[del.a]` (so mover's deletion wins cleanly).
        let edits: Vec<&Hunk> = editor.hunks.iter().filter(|h| h.a.start >= del.a.start && h.a.end <= del.a.end && h.a.start < del.a.end).collect();
        for h in edits.into_iter().rev() {
            new_editor_lines.splice(h.b.clone(), base[h.a.clone()].iter().map(|l| l.to_vec()));
            rewritten_editor = true;
        }
    }
    if !rewritten_editor {
        return None;
    }
    let m_bytes: Vec<u8> = m_lines.into_iter().flatten().collect();
    let e_bytes: Vec<u8> = new_editor_lines.into_iter().flatten().collect();
    let b_bytes: Vec<u8> = base.concat();
    let (y_bytes, t_bytes) = if mover_is_yours { (m_bytes, e_bytes) } else { (e_bytes, m_bytes) };
    Some(merge_text_inner(&b_bytes, &y_bytes, &t_bytes, labels, false, doc))
}

/// Token-level three-way merge for a single line modified on both sides.
///
/// Version numbers (like `v2.55.0`), identifiers, and quoted strings are kept as atomic tokens so
/// edits inside one version/string never combine into a hybrid value. Non-overlapping token hunks
/// must be separated by at least two non-whitespace tokens (or a comma plus a token).
fn resolve_intraline_tokens(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() == 1 && mine.len() == 1 && theirs.len() == 1 {
        return resolve_intraline_one(old[0], mine[0], theirs[0]).map(|line| vec![line]);
    }
    // Multi-line comment block where each line is either changed on one side only or resolves
    // cleanly at the token level (e.g. JSDoc `@param` + `@returns` lines edited together).
    if old.len() >= 2 && old.len() <= 8 && mine.len() == old.len() && theirs.len() == old.len() {
        let is_comment = |l: &[u8]| {
            let t = l.trim_ascii();
            t.starts_with(b"* ") || t.starts_with(b"//") || t.starts_with(b"/** ") || t.starts_with(b"# ")
        };
        if old.iter().all(|l| is_comment(l)) && mine.iter().all(|l| is_comment(l)) && theirs.iter().all(|l| is_comment(l)) {
            let mut out = Vec::with_capacity(old.len());
            for i in 0..old.len() {
                if mine[i] == old[i] {
                    out.push(theirs[i].to_vec());
                } else if theirs[i] == old[i] || mine[i] == theirs[i] {
                    out.push(mine[i].to_vec());
                } else {
                    out.push(resolve_intraline_one(old[i], mine[i], theirs[i])?);
                }
            }
            return Some(out);
        }
    }
    None
}

fn resolve_intraline_one(o: &[u8], m: &[u8], t: &[u8]) -> Option<Vec<u8>> {
    if o.len() > 500 || m.len() > 500 || t.len() > 500 {
        return None;
    }
    if o.trim_ascii().starts_with(b"|") {
        return None;
    }
    let (ot, mt, tt) = (tokenize_line(o)?, tokenize_line(m)?, tokenize_line(t)?);
    let (hm, ht) = (hunks(&ot, &mt), hunks(&ot, &tt));
    if hm.is_empty() || ht.is_empty() {
        return None;
    }
    // Reject if both sides added or moved the same identifier token (prevents duplicating moved
    // tokens such as `CallerBoundsIterator` or `mixed_script_confusables`).
    let is_ident = |tok: &[u8]| tok.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_');
    let m_added_id: HashSet<&[u8]> = hm
        .iter()
        .flat_map(|h| mt[h.b.clone()].iter().copied().filter(|t| is_ident(t) && !ot[h.a.clone()].contains(t)))
        .collect();
    let t_added_id: HashSet<&[u8]> = ht
        .iter()
        .flat_map(|h| tt[h.b.clone()].iter().copied().filter(|t| is_ident(t) && !ot[h.a.clone()].contains(t)))
        .collect();
    if m_added_id.iter().any(|id| t_added_id.contains(id)) {
        return None;
    }
    let m_del_id: HashSet<&[u8]> = hm
        .iter()
        .flat_map(|h| ot[h.a.clone()].iter().copied().filter(|t| is_ident(t) && !mt[h.b.clone()].contains(t)))
        .collect();
    let t_del_id: HashSet<&[u8]> = ht
        .iter()
        .flat_map(|h| ot[h.a.clone()].iter().copied().filter(|t| is_ident(t) && !tt[h.b.clone()].contains(t)))
        .collect();
    if m_added_id.iter().any(|id| t_del_id.contains(id)) || t_added_id.iter().any(|id| m_del_id.contains(id)) {
        return None;
    }
    let is_ws = |tok: &[u8]| tok.iter().all(|b| b.is_ascii_whitespace());
    let mut out: Vec<&[u8]> = vec![];
    let (mut im, mut it, mut done) = (0usize, 0usize, 0usize);
    while im < hm.len() || it < ht.len() {
        let nm = hm.get(im);
        let nt = ht.get(it);
        match (nm, nt) {
            (Some(a), Some(b)) => {
                // Identical edit on both sides?
                if a.a == b.a && mt[a.b.clone()] == tt[b.b.clone()] {
                    out.extend_from_slice(&ot[done..a.a.start]);
                    out.extend_from_slice(&mt[a.b.clone()]);
                    done = a.a.end;
                    im += 1;
                    it += 1;
                    continue;
                }
                let (first, second) = if a.a.start <= b.a.start { (a, b) } else { (b, a) };
                // Overlap or touching?
                if first.a.end >= second.a.start {
                    return None;
                }
                // Require safe separation between the two edits: at least 2 non-whitespace tokens
                // (or a `,` plus at least 1 non-whitespace token in a list).
                let gap = &ot[first.a.end..second.a.start];
                let non_ws = gap.iter().filter(|tok| !is_ws(tok)).count();
                if non_ws < 2 {
                    return None;
                }
                // Emit whichever comes first.
                if a.a.start < b.a.start {
                    out.extend_from_slice(&ot[done..a.a.start]);
                    out.extend_from_slice(&mt[a.b.clone()]);
                    done = a.a.end;
                    im += 1;
                } else {
                    out.extend_from_slice(&ot[done..b.a.start]);
                    out.extend_from_slice(&tt[b.b.clone()]);
                    done = b.a.end;
                    it += 1;
                }
            }
            (Some(a), None) => {
                out.extend_from_slice(&ot[done..a.a.start]);
                out.extend_from_slice(&mt[a.b.clone()]);
                done = a.a.end;
                im += 1;
            }
            (None, Some(b)) => {
                out.extend_from_slice(&ot[done..b.a.start]);
                out.extend_from_slice(&tt[b.b.clone()]);
                done = b.a.end;
                it += 1;
            }
            (None, None) => break,
        }
    }
    out.extend_from_slice(&ot[done..]);
    let merged: Vec<u8> = out.into_iter().flat_map(|s| s.iter().copied()).collect();
    // Never produce unbalanced delimiters when both inputs were balanced.
    if balanced_line(m) && balanced_line(t) && !balanced_line(&merged) {
        return None;
    }
    Some(merged)
}

/// Splits a single line into tokens where identifiers, version numbers (`v2.55.0`, `1.2.3`), and
/// quoted string literals stay atomic. Returns `None` if a string literal is unclosed.
fn tokenize_line(line: &[u8]) -> Option<Vec<&[u8]>> {
    let mut toks = vec![];
    let mut i = 0;
    while i < line.len() {
        let b = line[i];
        if b == b'"' || b == b'\'' || b == b'`' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < line.len() {
                if esc {
                    esc = false;
                } else if line[i] == b'\\' {
                    esc = true;
                } else if line[i] == b {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if i == start + 1 || line[i - 1] != b {
                return None;
            }
            toks.push(&line[start..i]);
        } else if b.is_ascii_whitespace() {
            let start = i;
            while i < line.len() && line[i].is_ascii_whitespace() {
                i += 1;
            }
            toks.push(&line[start..i]);
        } else if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < line.len() && (line[i].is_ascii_alphanumeric() || line[i] == b'_') {
                i += 1;
            }
            // Keep dotted version/decimal tokens atomic (e.g. `v2.55.0`, `3.14`, `1.0.0-rc1`).
            while i + 1 < line.len() && line[i] == b'.' && line[i + 1].is_ascii_digit() {
                i += 1;
                while i < line.len() && (line[i].is_ascii_alphanumeric() || line[i] == b'_' || line[i] == b'-') {
                    i += 1;
                }
            }
            toks.push(&line[start..i]);
        } else if i + 1 < line.len()
            && matches!(&line[i..i + 2], b"::" | b"->" | b"=>" | b"==" | b"!=" | b"<=" | b">=" | b"&&" | b"||")
        {
            toks.push(&line[i..i + 2]);
            i += 2;
        } else {
            toks.push(&line[i..i + 1]);
            i += 1;
        }
    }
    Some(toks)
}

fn balanced_line(line: &[u8]) -> bool {
    let mut stack = vec![];
    let mut q: Option<u8> = None;
    let mut esc = false;
    for &b in line {
        if let Some(quote) = q {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == quote {
                q = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => q = Some(b),
            b'(' | b'[' | b'{' => stack.push(b),
            b')' if stack.pop() != Some(b'(') => return false,
            b']' if stack.pop() != Some(b'[') => return false,
            b'}' if stack.pop() != Some(b'{') => return false,
            _ => {}
        }
    }
    q.is_none() && stack.is_empty()
}

/// Resolves conflicts where both sides made the same non-blank edit (differing only in blank lines
/// or horizontal whitespace), or one side only changed trailing whitespace / uniform indentation.
fn resolve_whitespace(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<(Vec<Vec<u8>>, &'static str)> {
    fn strip_end<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter().map(|l| l.trim_ascii_end()).collect()
    }
    // 1. One side only changed trailing whitespace / line endings (CRLF vs LF).
    if !old.is_empty() {
        let (ob, mb, tb) = (strip_end(old), strip_end(mine), strip_end(theirs));
        if mb == ob && tb != ob {
            return Some((theirs.iter().map(|l| l.to_vec()).collect(), "whitespace normalized"));
        }
        if tb == ob && mb != ob {
            return Some((mine.iter().map(|l| l.to_vec()).collect(), "whitespace normalized"));
        }
    }
    // 2. Both sides produced the exact same non-blank lines modulo trailing whitespace.
    fn non_blank<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter().map(|l| l.trim_ascii_end()).filter(|l| !l.is_empty()).collect()
    }
    let (nm, nt) = (non_blank(mine), non_blank(theirs));
    if !nm.is_empty() && nm == nt {
        let no = non_blank(old);
        if nm != no {
            // Both made the exact same substantive edit; pick the side with more formatting changes
            // (e.g. added blank lines around the block) deterministically.
            let chosen = if mine.len() >= theirs.len() { mine } else { theirs };
            return Some((chosen.iter().map(|l| l.to_vec()).collect(), "whitespace normalized"));
        }
    }
    // 3. One side only shifted leading indentation uniformly (e.g. wrapped block in `if`), while the
    // other side edited content inside the block.
    if !old.is_empty() {
        if let Some(res) = apply_uniform_indent(old, mine, theirs) {
            return Some((res, "re-indented"));
        }
        if let Some(res) = apply_uniform_indent(old, theirs, mine) {
            return Some((res, "re-indented"));
        }
    }
    None
}

/// If `shifted` is identical to `old` except every non-blank line gained or lost the exact same
/// leading whitespace prefix, apply that indentation shift to `edited`.
fn apply_uniform_indent(old: &[&[u8]], shifted: &[&[u8]], edited: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() != shifted.len() {
        return None;
    }
    enum Delta<'a> {
        Add(&'a [u8]),
        Remove(&'a [u8]),
    }
    let mut delta: Option<Delta> = None;
    for (&o, &s) in old.iter().zip(shifted) {
        if o.trim_ascii().is_empty() && s.trim_ascii().is_empty() {
            continue;
        }
        if let Some(rest) = s.strip_suffix(o) {
            if rest.is_empty() || !rest.iter().all(|b| *b == b' ' || *b == b'\t') {
                return None;
            }
            match delta {
                None => delta = Some(Delta::Add(rest)),
                Some(Delta::Add(d)) if d == rest => {}
                _ => return None,
            }
        } else {
            let rest = o.strip_suffix(s)?;
            if rest.is_empty() || !rest.iter().all(|b| *b == b' ' || *b == b'\t') {
                return None;
            }
            match delta {
                None => delta = Some(Delta::Remove(rest)),
                Some(Delta::Remove(d)) if d == rest => {}
                _ => return None,
            }
        }
    }
    let delta = delta?;
    let mut out = Vec::with_capacity(edited.len());
    for &line in edited {
        if line.trim_ascii().is_empty() {
            out.push(line.to_vec());
        } else {
            match delta {
                Delta::Add(prefix) => {
                    let mut v = Vec::with_capacity(prefix.len() + line.len());
                    v.extend_from_slice(prefix);
                    v.extend_from_slice(line);
                    out.push(v);
                }
                Delta::Remove(prefix) => {
                    let rest = line.strip_prefix(prefix)?;
                    out.push(rest.to_vec());
                }
            }
        }
    }
    Some(out)
}

/// True if `line` is a self-contained single-line import statement (including CommonJS `require`
/// and single-line JSDoc `@typedef {import(...)}` type imports).
fn is_single_import(line: &[u8]) -> bool {
    let s = line.trim_ascii();
    if s.is_empty() {
        return false;
    }
    // Must have balanced braces/parens on one line (never a multi-line import block).
    let (mut b, mut p) = (0i32, 0i32);
    for &c in s {
        match c {
            b'{' => b += 1,
            b'}' => b -= 1,
            b'(' => p += 1,
            b')' => p -= 1,
            _ => {}
        }
        if b < 0 || p < 0 {
            return false;
        }
    }
    if b != 0 || p != 0 {
        return false;
    }
    (s.starts_with(b"use ") && s.ends_with(b";"))
        || (s.starts_with(b"using ") && s.ends_with(b";"))
        || s.starts_with(b"#include ")
        || s.starts_with(b"import ")
        || (s.starts_with(b"from ") && s.windows(8).any(|w| w == b" import "))
        || s.starts_with(b"require ")
        || s.starts_with(b"require_relative ")
        || is_commonjs_require(s)
        || is_jsdoc_import(s)
}

fn is_commonjs_require(s: &[u8]) -> bool {
    let rest = s
        .strip_prefix(b"const ")
        .or_else(|| s.strip_prefix(b"let "))
        .or_else(|| s.strip_prefix(b"var "));
    let Some(rest) = rest else { return false };
    let Some(eq) = rest.iter().position(|&c| c == b'=') else { return false };
    let lhs = rest[..eq].trim_ascii();
    let rhs = rest[eq + 1..].trim_ascii().strip_suffix(b";").unwrap_or(rest[eq + 1..].trim_ascii()).trim_ascii();
    !lhs.is_empty() && lhs.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') && rhs.starts_with(b"require(") && rhs.ends_with(b")")
}

fn is_jsdoc_import(s: &[u8]) -> bool {
    s.starts_with(b"/** @typedef {import(") && s.ends_with(b"*/")
}

/// Extracts all locally bound names or module-list prefixes from a single-line import so two
/// imports touching the same symbol or `{...}` group are never duplicated side by side.
fn import_keys(line: &[u8]) -> Vec<Vec<u8>> {
    let s = line.trim_ascii();
    let s = s.strip_suffix(b";").unwrap_or(s).trim_ascii();
    let mut keys = vec![];
    if is_commonjs_require(s)
        && let Some(eq) = s.iter().position(|&c| c == b'=')
    {
        if let Some(var) = s[..eq].split(|b| b.is_ascii_whitespace()).rfind(|w| !w.is_empty()) {
            keys.push(var.to_vec());
        }
        return keys;
    }
    if is_jsdoc_import(s) {
        let inner = s.strip_suffix(b"*/").unwrap_or(s).trim_ascii();
        if let Some(name) = inner.split(|b| b.is_ascii_whitespace()).rfind(|w| !w.is_empty()) {
            keys.push(name.to_vec());
        }
        return keys;
    }
    if let (Some(l), Some(r)) = (s.iter().position(|&c| c == b'{'), s.iter().rposition(|&c| c == b'}'))
        && l < r
    {
        // Key the module prefix itself (e.g. `use crate::core::`) so two brace-imports from the
        // same module are merged by `resolve_import_list`, never pasted as two lines.
        keys.push(s[..l].trim_ascii().to_vec());
        for part in s[l + 1..r].split(|&c| c == b',') {
            let p = part.trim_ascii();
            if !p.is_empty() {
                let sym = p.windows(4).rposition(|w| w == b" as ").map_or(p, |i| p[i + 4..].trim_ascii());
                keys.push(sym.to_vec());
            }
        }
        return keys;
    }
    if let Some(pos) = s.windows(4).rposition(|w| w == b" as ") {
        let alias = s[pos + 4..].trim_ascii();
        if alias != b"_" && !alias.is_empty() {
            keys.push(alias.to_vec());
            return keys;
        }
    }
    if let Some(pos) = s.windows(8).position(|w| w == b" import ") {
        for part in s[pos + 8..].split(|&c| c == b',') {
            let p = part.trim_ascii();
            if !p.is_empty() {
                let sym = p.windows(4).rposition(|w| w == b" as ").map_or(p, |i| p[i + 4..].trim_ascii());
                keys.push(sym.to_vec());
            }
        }
        return keys;
    }
    if (s.starts_with(b"use ") || s.starts_with(b"import "))
        && let Some(tail) = s.rsplit(|c| *c == b':' || *c == b'\\' || *c == b'.' || *c == b' ').next()
        && !tail.is_empty()
        && tail != b"*"
    {
        keys.push(tail.to_vec());
    }
    keys
}

/// Merges single-line import blocks by set operations (keep untouched, add both sides' additions,
/// drop deletions, deduplicate), preserving alphabetical order when the inputs were sorted.
fn resolve_imports(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    let all_imports = |ls: &[&[u8]]| ls.iter().all(|l| l.trim_ascii().is_empty() || is_single_import(l));
    let has_import = |ls: &[&[u8]]| ls.iter().any(|l| is_single_import(l));
    if !all_imports(old) || !all_imports(mine) || !all_imports(theirs) {
        return None;
    }
    if !has_import(mine) && !has_import(theirs) {
        return None;
    }
    // Only merge pure additions or adjacent edits; never resolve when one side deleted an import
    // while the other modified the same region (often an API removal/rename).
    if !old.is_empty() && (mine.is_empty() || theirs.is_empty()) {
        return None;
    }
    let no_internal_blanks = |ls: &[&[u8]]| {
        let trimmed = ls.iter().skip_while(|l| l.trim_ascii().is_empty()).collect::<Vec<_>>();
        let end = trimmed.iter().rposition(|l| !l.trim_ascii().is_empty()).map_or(0, |i| i + 1);
        trimmed[..end].iter().all(|l| !l.trim_ascii().is_empty())
    };
    if !no_internal_blanks(old) || !no_internal_blanks(mine) || !no_internal_blanks(theirs) {
        return None;
    }
    fn items<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter().copied().filter(|l| !l.trim_ascii().is_empty()).collect()
    }
    let (oi, mi, ti) = (items(old), items(mine), items(theirs));
    let o_set: HashSet<&[u8]> = oi.iter().copied().collect();
    let m_set: HashSet<&[u8]> = mi.iter().copied().collect();
    let t_set: HashSet<&[u8]> = ti.iter().copied().collect();

    // If one side deleted a base import that the other side did NOT delete, and the other side
    // replaced/added something in the same region, don't guess (could be an API rename/removal).
    let m_deleted = oi.iter().any(|l| !m_set.contains(l));
    let t_deleted = oi.iter().any(|l| !t_set.contains(l));
    if m_deleted || t_deleted {
        return None;
    }

    // Check for colliding local bindings or shared module prefixes across added imports.
    let m_added: Vec<&[u8]> = mi.iter().copied().filter(|l| !o_set.contains(l)).collect();
    let t_added: Vec<&[u8]> = ti.iter().copied().filter(|l| !o_set.contains(l)).collect();
    let m_keys: HashSet<Vec<u8>> = m_added.iter().flat_map(|l| import_keys(l)).collect();
    for ta in &t_added {
        if m_added.contains(ta) {
            continue;
        }
        if import_keys(ta).iter().any(|k| m_keys.contains(k)) {
            return None;
        }
    }
    // Also check collisions against kept base imports (e.g. `use a::Foo;` vs `use a::{Foo, Bar};`).
    let o_keys: HashSet<Vec<u8>> = oi.iter().flat_map(|l| import_keys(l)).collect();
    if m_added.iter().chain(&t_added).any(|a| import_keys(a).iter().any(|k| o_keys.contains(k))) {
        return None;
    }

    let mut out: Vec<&[u8]> = vec![];
    let mut seen: HashSet<&[u8]> = HashSet::new();
    // Keep everything from `theirs` that wasn't deleted by `mine`, then append `mine`'s new additions.
    for &l in &ti {
        if (!o_set.contains(l) || m_set.contains(l)) && seen.insert(l) {
            out.push(l);
        }
    }
    for &l in &mi {
        if !o_set.contains(l) && seen.insert(l) {
            out.push(l);
        }
    }
    // If both `mine` and `theirs` were alphabetically sorted, keep the merged imports sorted too.
    let is_sorted = |ls: &[&[u8]]| ls.windows(2).all(|w| w[0] <= w[1]);
    if is_sorted(&mi) && is_sorted(&ti) {
        out.sort_unstable();
    }
    // Preserve leading/trailing blank lines if both sides had them.
    let lead_blank = mine.first().is_some_and(|l| l.trim_ascii().is_empty()) || theirs.first().is_some_and(|l| l.trim_ascii().is_empty());
    let trail_blank = mine.last().is_some_and(|l| l.trim_ascii().is_empty()) || theirs.last().is_some_and(|l| l.trim_ascii().is_empty());
    let mut result = Vec::with_capacity(out.len() + 2);
    if lead_blank {
        result.push(b"\n".to_vec());
    }
    result.extend(out.into_iter().map(|l| l.to_vec()));
    if trail_blank {
        result.push(b"\n".to_vec());
    }
    Some(result)
}

/// Merges single-line comma-separated import lists such as:
///   `use crate::core::{A, B, C};`
///   `import { a, b } from './mod';`
///   `from pkg import a, b`
fn resolve_import_list(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() != 1 || mine.len() != 1 || theirs.len() != 1 {
        return None;
    }
    let (o, m, t) = (old[0], mine[0], theirs[0]);
    if !is_single_import(o) || !is_single_import(m) || !is_single_import(t) {
        return None;
    }
    fn split_list(line: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
        if let (Some(l), Some(r)) = (line.iter().position(|&c| c == b'{'), line.iter().rposition(|&c| c == b'}'))
            && l < r
        {
            return Some((&line[..=l], &line[l + 1..r], &line[r..]));
        }
        if let Some(pos) = line.windows(8).position(|w| w == b" import ") {
            let nl = if line.ends_with(b"\r\n") { 2 } else if line.ends_with(b"\n") { 1 } else { 0 };
            return Some((&line[..pos + 8], &line[pos + 8..line.len() - nl], &line[line.len() - nl..]));
        }
        None
    }
    // Also accept Rust single-item collapse (`use a::{X, Y};` -> `use a::X;` when Y was removed).
    fn split_list_or_single<'a>(line: &'a [u8], brace_prefix: &'a [u8], brace_suffix: &'a [u8]) -> Option<(&'a [u8], &'a [u8], &'a [u8])> {
        if let Some(s) = split_list(line) {
            return Some(s);
        }
        let mod_prefix = brace_prefix.strip_suffix(b"{")?;
        let end_suffix = brace_suffix.strip_prefix(b"}")?;
        let rest = line.strip_prefix(mod_prefix)?.strip_suffix(end_suffix)?;
        if !rest.is_empty() && !rest.contains(&b'{') && !rest.contains(&b'}') && !rest.contains(&b',') {
            return Some((brace_prefix, rest, brace_suffix));
        }
        None
    }
    let (op, om, os) = split_list(o)?;
    let (mp, mm, ms) = split_list_or_single(m, op, os)?;
    let (tp, tm, ts) = split_list_or_single(t, op, os)?;
    if op != mp || op != tp || os != ms || os != ts {
        return None;
    }
    fn parse_items(body: &[u8]) -> Option<(bool, Vec<&[u8]>)> {
        let padded = body.starts_with(b" ") && body.ends_with(b" ");
        let mut items = vec![];
        for part in body.split(|&c| c == b',') {
            let item = part.trim_ascii();
            if item.is_empty() {
                continue;
            }
            // Only plain identifiers / `a as b` / `self`, never nested braces or quotes.
            if !item.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b' ' | b':' | b'*')) {
                return None;
            }
            items.push(item);
        }
        (!items.is_empty()).then_some((padded, items))
    }
    let ((padded, oi), (_, mi), (_, ti)) = (parse_items(om)?, parse_items(mm)?, parse_items(tm)?);
    let o_set: HashSet<&[u8]> = oi.iter().copied().collect();
    let m_set: HashSet<&[u8]> = mi.iter().copied().collect();
    // Reject if both sides added items that refer to the same base symbol (e.g. `Foo` vs `Foo as _`).
    fn base_sym(item: &[u8]) -> &[u8] {
        item.windows(4).position(|w| w == b" as ").map_or(item, |i| item[..i].trim_ascii())
    }
    let m_added_syms: HashSet<&[u8]> = mi.iter().copied().filter(|x| !o_set.contains(x)).map(base_sym).collect();
    for &item in &ti {
        if !o_set.contains(item) && !m_set.contains(item) && m_added_syms.contains(base_sym(item)) {
            return None;
        }
    }

    let mut out: Vec<&[u8]> = vec![];
    let mut seen: HashSet<&[u8]> = HashSet::new();
    for &item in &ti {
        if (!o_set.contains(item) || m_set.contains(item)) && seen.insert(item) {
            out.push(item);
        }
    }
    for &item in &mi {
        if !o_set.contains(item) && seen.insert(item) {
            out.push(item);
        }
    }
    if out.is_empty() {
        return None;
    }
    // Preserve sorted order if both sides were sorted (case-sensitive or case-insensitive).
    let sorted_ci = |ls: &[&[u8]]| ls.windows(2).all(|w| w[0].to_ascii_lowercase() <= w[1].to_ascii_lowercase());
    let sorted = |ls: &[&[u8]]| ls.windows(2).all(|w| w[0] <= w[1]);
    if sorted(&mi) && sorted(&ti) {
        out.sort_unstable();
    } else if sorted_ci(&mi) && sorted_ci(&ti) {
        out.sort_by_key(|a| a.to_ascii_lowercase());
    }
    let mut line = Vec::with_capacity(o.len() + 64);
    line.extend_from_slice(op);
    if padded {
        line.push(b' ');
    }
    for (i, item) in out.iter().enumerate() {
        if i > 0 {
            line.extend_from_slice(b", ");
        }
        line.extend_from_slice(item);
    }
    if padded {
        line.push(b' ');
    }
    line.extend_from_slice(os);
    Some(vec![line])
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

/// True for structured prose/documentation formats (Markdown, AsciiDoc, reStructuredText) that
/// have no programming-language grammar but clear structural units (bullet items, headings, includes).
fn is_doc_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("");
    ext.eq_ignore_ascii_case("md")
        || ext.eq_ignore_ascii_case("markdown")
        || ext.eq_ignore_ascii_case("adoc")
        || ext.eq_ignore_ascii_case("asciidoc")
        || ext.eq_ignore_ascii_case("rst")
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

fn is_adoc_include(line: &[u8]) -> bool {
    let t = line.trim_ascii();
    t.starts_with(b"include::") && t.ends_with(b"]")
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

/// Extracts issue/PR references (`#12345`) and inline code spans (`` `...` ``) that identify the
/// specific subject of a doc entry, so two versions of the same entry are never kept side by side.
fn doc_refs<'a>(ls: &[&'a [u8]]) -> HashSet<&'a [u8]> {
    let mut refs = HashSet::new();
    for &line in ls {
        let mut i = 0;
        while i < line.len() {
            if line[i] == b'#' {
                let start = i;
                i += 1;
                while i < line.len() && line[i].is_ascii_digit() {
                    i += 1;
                }
                if i >= start + 3 {
                    refs.insert(&line[start..i]);
                }
            } else {
                i += 1;
            }
        }
    }
    refs
}

fn first_nonblank<'a>(ls: &[&'a [u8]]) -> Option<&'a [u8]> {
    ls.iter().map(|l| l.trim_ascii()).find(|l| !l.is_empty())
}

/// The headings that what comes next is under, the nearest first.
fn doc_under<'a>(before: &[&'a [u8]]) -> Vec<&'a [u8]> {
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

/// Whether the last item or section in `ls` ends there, and doesn't go on in what is `after` it. A
/// blank line that was there before can cut a new entry in two, and its first half looks whole.
fn doc_whole(ls: &[&[u8]], after: &[&[u8]]) -> bool {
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

/// The lines that begin something: an item, a section, or that are all there is to it.
fn doc_openings<'a>(ls: &[&'a [u8]]) -> HashSet<&'a [u8]> {
    ls.iter().filter(|l| doc_bullet_indent(l).is_some() || doc_heading_level(l).is_some() || is_adoc_include(l)).map(|l| l.trim_ascii()).collect()
}

fn doc_distinct(base: &[&[u8]], a: &[&[u8]], b: &[&[u8]]) -> bool {
    let (Some(fa), Some(fb)) = (first_nonblank(a), first_nonblank(b)) else {
        return false;
    };
    if fa == fb || !doc_openings(a).is_disjoint(&doc_openings(b)) {
        return false;
    }
    // Never duplicate an entry whose opening line still exists in `base` unless one side moved it
    // (handled by checking non-heading entries against `base`; headings may move across sections).
    let is_heading = doc_heading_level(fa).is_some() && doc_heading_level(fb).is_some();
    if !is_heading
        && base.iter().any(|l| {
            let t = l.trim_ascii();
            t == fa || t == fb
        })
    {
        return false;
    }
    let sa: HashSet<&[u8]> = a.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect();
    let sb: HashSet<&[u8]> = b.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect();
    if sa.is_subset(&sb) || sb.is_subset(&sa) {
        return false;
    }
    // Reject if both sides mention the exact same new issue/PR number (`#12345`).
    let ra = doc_refs(a);
    let rb = doc_refs(b);
    if ra.iter().any(|r| rb.contains(r)) {
        let base_refs = doc_refs(base);
        if ra.iter().any(|r| rb.contains(r) && !base_refs.contains(r)) {
            return false;
        }
    }
    true
}

fn join_doc_blocks(first: &[&[u8]], second: &[&[u8]], blank_between: bool) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = first.iter().map(|l| l.to_vec()).collect();
    let has_gap = first.last().is_some_and(|l| l.trim_ascii().is_empty())
        || second.first().is_some_and(|l| l.trim_ascii().is_empty());
    if blank_between && !has_gap {
        out.push(b"\n".to_vec());
    }
    out.extend(second.iter().map(|l| l.to_vec()));
    out
}

/// Splits `ls` into leading bullet items (possibly empty) followed by one or more heading sections,
/// returning `Some((bullets, sections, section_level))` when `ls` contains a heading section.
fn split_bullets_and_sections<'a>(ls: &'a [&'a [u8]]) -> Option<(&'a [&'a [u8]], &'a [&'a [u8]], usize)> {
    if !fences_balanced(ls) {
        return None;
    }
    let mut in_fence = false;
    let mut first_heading = None;
    for (i, &line) in ls.iter().enumerate() {
        if is_code_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && doc_heading_level(line).is_some() {
            first_heading = Some(i);
            break;
        }
    }
    let h = first_heading?;
    let (pre, rest) = (&ls[..h], &ls[h..]);
    let level = doc_section_level(rest)?;
    if !pre.iter().all(|l| l.trim_ascii().is_empty()) && doc_list_indent(pre).is_none() {
        return None;
    }
    Some((pre, rest, level))
}

fn is_doc_table_row(line: &[u8]) -> bool {
    let t = line.trim_ascii();
    t.starts_with(b"|") && t.ends_with(b"|") && t.len() >= 3 && !t.iter().all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
}

fn table_row_key(line: &[u8]) -> Option<&[u8]> {
    let t = line.trim_ascii().strip_prefix(b"|")?;
    let cell = t.split(|&b| b == b'|').next()?.trim_ascii();
    (!cell.is_empty()).then_some(cell)
}

/// Resolves conflicts in structured documentation files (Markdown, AsciiDoc, reStructuredText)
/// when both sides add or edit independent bullet items, heading sections, table rows, or
/// AsciiDoc includes.
fn resolve_doc(base: &[&[u8]], at: Range<usize>, sides: [(&[&[u8]], Range<usize>); 2]) -> Option<(Vec<Vec<u8>>, &'static str)> {
    let old = &base[at.clone()];
    let [mine, theirs] = sides.each_ref().map(|(ls, at)| &ls[at.clone()]);
    // Never auto-merge into an empty document or inside a fenced code block.
    if base.iter().all(|l| l.trim_ascii().is_empty()) || !fences_balanced(&base[..at.start]) {
        return None;
    }
    // What was unreleased when one side wrote about it is under a release now.
    let [under_mine, under_theirs] = sides.each_ref().map(|(ls, at)| doc_under(&ls[..at.start]));
    if under_mine != under_theirs || sides.iter().any(|(ls, at)| !doc_whole(&ls[at.clone()], &ls[at.end..])) {
        return None;
    }
    if old.is_empty() {
        // 1. Both sides added independent bullet items at the same list position.
        if let (Some(im), Some(it)) = (doc_list_indent(mine), doc_list_indent(theirs))
            && im == it
            && doc_distinct(base, mine, theirs)
        {
            let blank = mine.iter().any(|l| l.trim_ascii().is_empty()) || theirs.iter().any(|l| l.trim_ascii().is_empty());
            return Some((join_doc_blocks(mine, theirs, blank), "both list items kept"));
        }
        // 2. One side added plain bullet items in the current section while the other added
        // (optional bullet items plus) a new heading section: keep plain bullets above the new heading.
        for (bullets, with_sec) in [(mine, theirs), (theirs, mine)] {
            if doc_list_indent(bullets).is_some()
                && let Some((pre, _sec, _lv)) = split_bullets_and_sections(with_sec)
                && doc_distinct(base, bullets, with_sec)
            {
                let blank = pre.iter().all(|l| l.trim_ascii().is_empty())
                    || bullets.iter().any(|l| l.trim_ascii().is_empty());
                return Some((join_doc_blocks(bullets, with_sec, blank), "both list items kept"));
            }
        }
        // 3. Both sides added independent heading sections at the same heading level.
        if let (Some(lm), Some(lt)) = (doc_section_level(mine), doc_section_level(theirs))
            && lm == lt
            && doc_distinct(base, mine, theirs)
        {
            return Some((join_doc_blocks(mine, theirs, true), "both sections kept"));
        }
        // 4. Both sides added independent AsciiDoc `include::...[]` directives.
        let all_inc = |ls: &[&[u8]]| ls.iter().any(|l| is_adoc_include(l)) && ls.iter().all(|l| l.trim_ascii().is_empty() || is_adoc_include(l));
        if all_inc(mine) && all_inc(theirs) && doc_distinct(base, mine, theirs) {
            let blank = mine.iter().any(|l| l.trim_ascii().is_empty()) || theirs.iter().any(|l| l.trim_ascii().is_empty());
            return Some((join_doc_blocks(mine, theirs, blank), "both includes kept"));
        }
        // 5. Both sides added distinct Markdown table rows with different first-column keys.
        let all_rows = |ls: &[&[u8]]| !ls.is_empty() && ls.iter().all(|l| is_doc_table_row(l));
        if all_rows(mine) && all_rows(theirs) && doc_distinct(base, mine, theirs) {
            let mk: HashSet<&[u8]> = mine.iter().filter_map(|l| table_row_key(l)).collect();
            let tk: HashSet<&[u8]> = theirs.iter().filter_map(|l| table_row_key(l)).collect();
            if mk.len() == mine.len() && tk.len() == theirs.len() && mk.is_disjoint(&tk) {
                return Some((join_doc_blocks(mine, theirs, false), "both table rows kept"));
            }
        }
        return None;
    }
    // 6. One side modified a bullet item (or section body without renaming its heading) while the
    // other side left `old` untouched and only prepended/appended an independent item or section.
    for (ed, ins) in [(mine, theirs), (theirs, mine)] {
        if let Some(oi) = doc_list_indent(old)
            && doc_list_indent(ed) == Some(oi)
        {
            if let Some(added) = ins.strip_prefix(old)
                && doc_list_indent(added) == Some(oi)
                && doc_distinct(base, ed, added)
            {
                let blank = added.first().is_some_and(|l| l.trim_ascii().is_empty()) || old.last().is_some_and(|l| l.trim_ascii().is_empty());
                return Some((join_doc_blocks(ed, added, blank), "both list items kept"));
            }
            if let Some(added) = ins.strip_suffix(old)
                && doc_list_indent(added) == Some(oi)
                && doc_distinct(base, added, ed)
            {
                let blank = added.last().is_some_and(|l| l.trim_ascii().is_empty()) || old.first().is_some_and(|l| l.trim_ascii().is_empty());
                return Some((join_doc_blocks(added, ed, blank), "both list items kept"));
            }
        }
        if let Some(lv) = doc_section_level(old)
            && doc_section_level(ed) == Some(lv)
            && first_nonblank(old) == first_nonblank(ed)
        {
            if let Some(added) = ins.strip_prefix(old)
                && doc_section_level(added) == Some(lv)
                && doc_distinct(base, ed, added)
            {
                return Some((join_doc_blocks(ed, added, true), "both sections kept"));
            }
            if let Some(added) = ins.strip_suffix(old)
                && doc_section_level(added) == Some(lv)
                && doc_distinct(base, added, ed)
            {
                return Some((join_doc_blocks(added, ed, true), "both sections kept"));
            }
        }
    }
    // 7. Adjacent disjoint line edits in documentation prose: one side left the leading line(s)
    // of `old` untouched and edited only the rest, while the other left the trailing line(s) of
    // `old` untouched and edited only the start (never renaming headings or deleting content).
    if old.len() >= 2 && fences_balanced(old) && fences_balanced(mine) && fences_balanced(theirs) {
        let has_heading = |ls: &[&[u8]]| ls.iter().any(|l| doc_heading_level(l).is_some());
        if !has_heading(old) && !has_heading(mine) && !has_heading(theirs) {
            for (head_side, tail_side) in [(mine, theirs), (theirs, mine)] {
                for split in 1..old.len() {
                    let (o_head, o_tail) = old.split_at(split);
                    if let (Some(new_tail), Some(new_head)) = (head_side.strip_prefix(o_head), tail_side.strip_suffix(o_tail))
                        && !new_head.is_empty()
                        && !new_tail.is_empty()
                        && new_head != o_head
                        && new_tail != o_tail
                    {
                        let mut out = Vec::with_capacity(new_head.len() + new_tail.len());
                        out.extend(new_head.iter().map(|l| l.to_vec()));
                        out.extend(new_tail.iter().map(|l| l.to_vec()));
                        return Some((out, "adjacent prose lines merged"));
                    }
                }
            }
        }
    }
    None
}

fn delimiters_balanced_block(lines: &[&[u8]]) -> bool {
    let mut stack = vec![];
    for line in lines {
        // Reset single-line string state per line to avoid tripping on comments/apostrophes like `don't`.
        let mut q: Option<u8> = None;
        let mut esc = false;
        let trimmed = line.trim_ascii();
        if trimmed.starts_with(b"//") || trimmed.starts_with(b"# ") || trimmed.starts_with(b"* ") {
            continue;
        }
        for &b in trimmed {
            if let Some(quote) = q {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == quote {
                    q = None;
                }
                continue;
            }
            match b {
                b'"' => q = Some(b),
                b'(' | b'[' | b'{' => stack.push(b),
                b')' if stack.pop() != Some(b'(') => return false,
                b']' if stack.pop() != Some(b'[') => return false,
                b'}' if stack.pop() != Some(b'{') => return false,
                _ => {}
            }
        }
    }
    stack.is_empty()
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
    /// Whether this is valid in the language of the file, or `None` if that isn't known.
    fn is_valid(&self, path: &str, text: &[u8]) -> Option<bool>;
    /// Merges three versions by what they mean, or gives up.
    fn merge(&self, path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>>;
    /// Whether what the lines came to says nothing twice. If any of them collided it also has to have
    /// all it needs from both sides.
    fn is_sound(&self, path: &str, versions: [&[u8]; 3], merged: &[u8], collided: bool) -> bool;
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
    let labels = options.labels.map(|labels| labels(path)).unwrap_or_default();
    let doc = base.is_some() && is_doc_path(path);
    let mut merged = merge_text_inner(&b, &y, &t, &labels, true, doc);
    if let Some(syntax) = options.syntax
        && !has_markers(&y)
        && !has_markers(&t)
    {
        merged = with_syntax(syntax, path, &b, &y, &t, base.is_some(), &labels, merged);
    }
    if !doc && !merged.resolved.is_empty() && rests_on_what_is_gone(&b, &y, &t) {
        merged = whole_conflict(&b, &y, &t, &labels);
    }
    Ok(FileMerge::Text(kind, merged))
}

/// Whether one side has done away with a word everywhere, and the other uses it in new places: a
/// function that is gone, a type with another name. No lines have to collide for that to be broken.
fn rests_on_what_is_gone(base: &[u8], yours: &[u8], trunk: &[u8]) -> bool {
    fn count(text: &[u8]) -> HashMap<&[u8], usize> {
        let mut count = HashMap::new();
        for word in text.split(|c| !c.is_ascii_alphanumeric() && *c != b'_' && c.is_ascii()).filter(|word| word.len() > 4) {
            *count.entry(word).or_default() += 1;
        }
        count
    }
    let (yours, trunk) = (count(yours), count(trunk));
    count(base).into_iter().filter(|(_, was)| *was > 2).any(|(word, was)| {
        let now = [&yours, &trunk].map(|side| side.get(word).copied().unwrap_or(0));
        now.contains(&0) && now.iter().any(|now| *now > was)
    })
}

/// Gives `syntax` a turn when line merging conflicted, or broke what was right on both sides.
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
        (!has_markers(&text)).then_some(TextMerge {
            text,
            regions: vec![],
            resolved: vec!["merged by syntax".into()],
        })
    };
    if !merged.regions.is_empty() {
        return try_merge().unwrap_or(merged);
    }
    let broke = syntax.is_valid(path, &merged.text) == Some(false) && [yours, trunk].iter().all(|side| syntax.is_valid(path, side) == Some(true));
    if broke || !syntax.is_sound(path, [base, yours, trunk], &merged.text, !merged.resolved.is_empty()) {
        if let Some(clean) = try_merge() {
            return clean;
        }
        return whole_conflict(base, yours, trunk, labels);
    }
    merged
}

/// Conflicts over the differing part of the file, minimized zealously, when a clean line merge
/// broke syntax and no line-level hunk overlapped.
fn whole_conflict(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    let (b, y, t) = (lines(base), lines(yours), lines(trunk));
    let head = b.iter().zip(&y).zip(&t).take_while(|((a, b), c)| a == b && b == c).count();
    let tail = b[head..].iter().rev().zip(y[head..].iter().rev()).zip(t[head..].iter().rev()).take_while(|((a, b), c)| a == b && b == c).count();
    let (mb, my, mt) = (&b[head..b.len() - tail], &y[head..y.len() - tail], &t[head..t.len() - tail]);
    let mut out = Out::default();
    let mut regions = vec![];
    out.extend(&y[..head]);
    emit_conflict_zealous(mb, my, mt, head, labels, &mut out, &mut regions);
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
            // If you added a file into a directory that trunk renamed whole, follow the directory.
            if mine.before.is_none()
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
            (None, None) => {
                // If both sides moved it, but to different places, there would be two copies.
                if let (Some(here), Some(there)) = (self.i_moved.to(draft, path)?, self.they_moved.to(draft, path)?)
                    && here.path != there.path
                {
                    self.conflict(&here.path, Clash::BothRenamed, format!("You moved {path} here, and trunk moved it to {}. Both copies are in place. Keep one.", there.path), vec![]);
                }
            }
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

/// How alike two files are, from 0 to 1000: the share of lines they have in common, in any order.
fn likeness(source: &dyn Source, known: &mut HashMap<Hash, Vec<Hash>>, a: Option<FileRef>, b: Option<FileRef>) -> Result<usize> {
    let (Some(a), Some(b)) = (a, b) else { return Ok(0) };
    let (x, y) = (source.size(a.hash)?, source.size(b.hash)?);
    if x < 40 || y < 40 || x > y * 5 / 2 || y > x * 5 / 2 {
        return Ok(0);
    }
    for file in [a, b] {
        if let std::collections::hash_map::Entry::Vacant(entry) = known.entry(file.hash) {
            let data = source.blob(file.hash)?;
            let mut list: Vec<Hash> = if is_text(&data) { lines(&data).iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).map(Hash::of).collect() } else { vec![] };
            list.sort_unstable();
            entry.insert(list);
        }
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
    use std::collections::BTreeMap;

    fn text(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    fn merge(base: &str, yours: &str, trunk: &str) -> (String, usize, Vec<String>) {
        let m = merge_text(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &Labels::default());
        (String::from_utf8(m.text).unwrap(), m.regions.len(), m.resolved)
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

        // Non-empty base where middle common line was added by both sides still stays outside.
        let m3 = merge_text(b"orig\n", b"y1\nshared\ny2\n", b"t1\nshared\nt2\n", &Labels::default());
        assert_eq!(m3.regions.len(), 2);
        let out3 = String::from_utf8(m3.text).unwrap();
        assert!(out3.contains(">>>>>>> theirs: landed\nshared\n<<<<<<< yours: your work\n"));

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
    fn a_line_that_both_moved_does_not_hide_behind_another_conflict() {
        let m = merge_text(b"A\nB\nC\nD\nE\nF\nG\nH\nI\nJ\n", b"A\nD\nB\nC\nE\nF\nG\nH\nI\nX\n", b"A\nB\nC\nE\nF\nD\nG\nH\nI\nY\n", &Labels::default());
        let text = String::from_utf8(m.text).unwrap();
        let merged: Vec<&[u8]> = lines(text.as_bytes());
        let inside = |i: usize| marker_blocks(&merged).iter().any(|b| b.open < i && i < b.close);
        assert!((0..merged.len()).filter(|i| merged[*i] == b"D\n" && !inside(*i)).count() < 2, "{text}");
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
    fn many_older_collisions_do_not_make_it_slow() {
        let block = |i: usize| format!("{OPEN}a\n{i}\n{BASE}\n{SPLIT}\n{CLOSE}b\nx{i}\n");
        let text = |change: usize| (0..10_000).map(|i| if i % 3 == change { block(i).replace('x', "y") } else { block(i) }).collect::<String>();
        let begun = std::time::Instant::now();
        merge_text(text(3).as_bytes(), text(0).as_bytes(), text(1).as_bytes(), &Labels::default());
        // Nor do many that begin and don't end.
        let open = |line: &str| format!("{}{line}{}", format!("{OPEN}a\n").repeat(30_000), (0..30_000).map(|i| format!("{i}\n")).collect::<String>());
        merge_text(open("").as_bytes(), open("x\n").as_bytes(), open("y\n").as_bytes(), &Labels::default());
        assert!(begun.elapsed().as_secs() < 30, "{:?}", begun.elapsed());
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
        fn is_sound(&self, _: &str, _: [&[u8]; 3], _: &[u8], _: bool) -> bool {
            true
        }

        fn is_valid(&self, path: &str, text: &[u8]) -> Option<bool> {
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
        assert_eq!(merge("a\nb\nc\n", "A\nb\nc\n", "A\nB\nc\n"), ("A\nB\nc\n".into(), 0, vec!["same change plus more".into()]));
        // Shared interior edit: yours changed a->A, b->B; trunk changed b->B, c->C.
        assert_eq!(merge("a\nb\nc\n", "A\nB\nc\n", "a\nB\nC\n"), ("A\nB\nC\n".into(), 0, vec!["same change plus more".into()]));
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
    fn whitespace_and_uniform_indentation_shifts_merge_cleanly() {
        // Trailing whitespace / blank lines around an identical edit.
        let base = "a\nb\nc\n";
        let r = merge(base, "a\nB\nc\n", "a\n\nB\n\nc\n");
        assert_eq!((r.1, r.2), (0, vec!["whitespace normalized".into()]));
        // Uniform indentation shift (wrapping a block in `if`) + content edit inside.
        let base = "x = 1;\ny = 2;\nz = 3;\n";
        let indented = "    x = 1;\n    y = 2;\n    z = 3;\n";
        let edited = "x = 1;\ny = 20;\nz = 3;\n";
        let want = "    x = 1;\n    y = 20;\n    z = 3;\n";
        assert_eq!(merge(base, indented, edited), (want.into(), 0, vec!["re-indented".into()]));
        assert_eq!(merge(base, edited, indented), (want.into(), 0, vec!["re-indented".into()]));
    }

    #[test]
    fn import_blocks_and_import_lists_merge_and_deduplicate() {
        // Sorted single-line imports merge and deduplicate in sorted order.
        let base = "use a::A;\nuse d::D;\n";
        let y = "use a::A;\nuse b::B;\nuse c::C;\nuse d::D;\n";
        let t = "use a::A;\nuse c::C;\nuse d::D;\n";
        assert_eq!(merge(base, y, t), (y.into(), 0, vec!["both imports kept".into()]));
        // Colliding local bindings stay a conflict.
        assert_eq!(merge("use a::A;\n", "use a::A;\nuse x::Foo;\n", "use a::A;\nuse y::Foo;\n").1, 1);
        // Single-line brace import list preserves insertion position (cargo/ce0b8e85).
        let b = "use crate::core::{nightly_features_allowed, CliUnstable, Shell, SourceId, Workspace};\n";
        let y = "use crate::core::{nightly_features_allowed, CliUnstable, Dependency, Shell, SourceId, Workspace};\n";
        let t = "use crate::core::{features, CliUnstable, Shell, SourceId, Workspace};\n";
        let want = "use crate::core::{features, CliUnstable, Dependency, Shell, SourceId, Workspace};\n";
        assert_eq!(merge(b, y, t), (want.into(), 0, vec!["both imports kept".into()]));
        // Same base symbol with `as _` stays a conflict (rust-clippy/2a16bb2f).
        let b = "use ty::{self, Ty};\n";
        let y = "use ty::{self, Foo as _, Ty};\n";
        let t = "use ty::{self, Ty, Foo};\n";
        assert_eq!(merge(b, y, t).1, 1);
    }

    #[test]
    fn intraline_disjoint_tokens_merge_without_corrupting_versions() {
        // Disjoint code edits on one line merge cleanly (real git/git case).
        let b = "\tchar *branch = strrchr(refname, '/') + 1;\n";
        let y = "\tchar *branch = strrchr(ref->name, '/') + 1;\n";
        let t = "\tconst char *branch = strrchr(refname, '/') + 1;\n";
        let want = "\tconst char *branch = strrchr(ref->name, '/') + 1;\n";
        assert_eq!(merge(b, y, t), (want.into(), 0, vec!["disjoint edits on one line".into()]));
        // Version numbers stay atomic and NEVER merge into a hybrid version!
        assert_eq!(merge("DEF_VER=v2.55.0\n", "DEF_VER=v2.56.0\n", "DEF_VER=v2.55.1\n").1, 1);
        // Adding the same identifier in two places on one line stays a conflict.
        assert_eq!(merge("#![expect(a, b)]\n", "#![expect(x, a, b)]\n", "#![expect(a, b, x)]\n").1, 1);
    }

    #[test]
    fn moved_blocks_carry_edits_to_their_new_location() {
        let mid: String = (0..10).map(|i| format!("fn mid_{i}() {{}}\n")).collect();
        let helper = "fn helper() {\n    let a = 1;\n    let b = 2;\n    let c = a + b;\n    println!(\"{c}\");\n}\n";
        let base = format!("fn top() {{}}\n\n{helper}\n{mid}");
        let moved = format!("fn top() {{}}\n\n{mid}\n{helper}");
        let edited = base.replace("let b = 2;", "let b = 20;");
        let want = moved.replace("let b = 2;", "let b = 20;");
        assert_eq!(merge(&base, &moved, &edited), (want.clone(), 0, vec!["moved with its block".into()]));
        assert_eq!(merge(&base, &edited, &moved), (want, 0, vec!["moved with its block".into()]));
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
        // Single-item Rust import collapse merges cleanly (cargo/ba584a95).
        let bi = "use crate::util::{indented_lines, ProcessBuilder};\n";
        let yi = "use crate::util::{indented_lines, iter_join, ProcessBuilder};\n";
        let ti = "use crate::util::indented_lines;\n";
        let wi = "use crate::util::{indented_lines, iter_join};\n";
        assert_eq!(merge(bi, yi, ti), (wi.into(), 0, vec!["both imports kept".into()]));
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
        // Both add 5.6, and each adds another one.
        let base = "= Notes\n\ninclude::5.4.adoc[]\n";
        let yours = "= Notes\n\ninclude::5.7.adoc[]\n\ninclude::5.6.adoc[]\n\ninclude::5.4.adoc[]\n";
        let trunk = "= Notes\n\ninclude::5.6.adoc[]\n\ninclude::5.5.adoc[]\n\ninclude::5.4.adoc[]\n";
        let merged = merge_one(Some(base), yours, trunk, "index.adoc", &Options::default());
        assert!(!merged.regions.is_empty() || String::from_utf8(merged.text).unwrap().matches("5.6").count() == 1);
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
    fn markdown_bullet_items_sections_and_asciidoc_includes_merge_cleanly() {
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

        // Same PR number (#101) stays a conflict (two versions of the same entry).
        let t_same_pr = "# Changes\n\n* Reworded second item (#101).\n\n* First item.\n";
        assert_eq!(merge_one(Some(b), y, t_same_pr, "CHANGELOG.md", &opts).regions.len(), 1);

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

        // AsciiDoc includes merge cleanly; non-doc `.rs` files never use doc merging.
        let ba = "= Notes\n\ninclude::5.5.0.adoc[]\n";
        let ya = "= Notes\n\ninclude::5.6.0.adoc[]\n\ninclude::5.5.0.adoc[]\n";
        let ta = "= Notes\n\ninclude::5.5.1.adoc[]\n\ninclude::5.5.0.adoc[]\n";
        let ma = merge_one(Some(ba), ya, ta, "index.adoc", &opts);
        assert!(ma.regions.is_empty());
        assert_eq!(ma.resolved, vec!["both includes kept"]);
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
}
