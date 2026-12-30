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
    /// Lines where both sides changed the same spot without contradicting each other, and both
    /// were kept. That is a guess, so it is reported.
    pub kept_both: Vec<usize>,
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
const CLOSE: &str = ">>>>>>> trunk: ";

pub fn has_markers(text: &[u8]) -> bool {
    lines(text).iter().any(|line| line.starts_with(OPEN.as_bytes()) || line.starts_with(CLOSE.as_bytes()) || line.trim_ascii_end() == BASE.as_bytes())
}

/// Merges two versions of a text. Works on bytes, so text that isn't valid UTF-8 survives.
///
/// Like Git, it calls changes to neighbouring lines a conflict. With `keep_both` it doesn't, and it
/// also keeps two separate additions in the same place.
pub fn merge_text(base: &[u8], yours: &[u8], trunk: &[u8], keep_both: bool, labels: &Labels) -> TextMerge {
    merge_text_inner(base, yours, trunk, keep_both, labels, true)
}

fn merge_text_inner(base: &[u8], yours: &[u8], trunk: &[u8], keep_both: bool, labels: &Labels, allow_moved: bool) -> TextMerge {
    let base = lines(base);
    let (mut y, mut t) = (Side::new(&base, yours), Side::new(&base, trunk));
    // If one side moved a unique block (>= 4 non-blank lines) elsewhere in the file while the
    // other side edited inside that block, carry the edit to the block's new location first.
    if allow_moved && let Some(moved) = merge_moved_blocks(&base, &y, &t, keep_both, labels) {
        return moved;
    }
    let mut out = Out::default();
    let mut regions = vec![];
    let mut kept_both = vec![];
    // Everything in the base before this is dealt with.
    let mut done = 0;
    let mut last_side = None;
    let mut last_hunk_id: Option<&[u8]> = None;
    let mut last_hunk_nonblank: Vec<&[u8]> = vec![];
    while let Some(start) = [y.next(), t.next()].into_iter().flatten().map(|h| h.a.start).min() {
        let (y_start, t_start) = (y.position(start), t.position(start));
        let (y_first, t_first) = (y.at, t.at);
        let mut end = start;
        if keep_both {
            // What is added in front of a line has nothing to do with a change to that line.
            let (y_adds, t_adds) = (y.adds_at(start), t.adds_at(start));
            if !t_adds || y_adds {
                end = y.take_first(start, end);
            }
            if !y_adds || t_adds {
                end = t.take_first(start, end);
            }
        }
        // Grow the range until neither side has another change in it.
        loop {
            let before = (end, y.at, t.at);
            end = y.take(end, !keep_both);
            end = t.take(end, !keep_both);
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
            if keep_both && start == done {
                let cur_id = block_identity(cur_lines);
                if last_hunk_id.is_some() && last_hunk_id == cur_id {
                    return merge_text_strict(&base, yours, trunk, labels);
                }
                kept_both.push(out.count + 1);
            }
        }
        if y_changed != t_changed {
            last_side = Some(y_changed);
            let cur_lines = if y_changed {
                &y.lines[y_start..y.position(end)]
            } else {
                &t.lines[t_start..t.position(end)]
            };
            last_hunk_id = block_identity(cur_lines);
            last_hunk_nonblank = if cur_lines.len() >= 5 {
                cur_lines.iter().map(|l| l.trim_ascii()).filter(|l| !l.is_empty()).collect()
            } else {
                vec![]
            };
        } else {
            last_side = None;
            last_hunk_id = None;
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
        } else if let Some(resolved) = resolve_certain(old, mine, theirs) {
            out.extend_owned(&resolved);
        } else if keep_both && old.is_empty() && separate(mine, theirs) {
            kept_both.push(out.count + 1);
            // Never place a new section header (`[sec]`, `## heading`) ahead of plain body lines,
            // which would move the body lines into the wrong section.
            if starts_section(theirs) && !starts_section(mine) {
                out.extend(mine);
                out.extend(theirs);
            } else {
                out.extend(theirs);
                out.extend(mine);
            }
        } else if keep_both && let Some(resolved) = resolve_trailing_comma_add(old, mine, theirs) {
            kept_both.push(out.count + 1);
            out.extend_owned(&resolved);
        } else {
            // Lines both sides agree on at the edges are not part of the disagreement.
            let head = mine.iter().zip(theirs).take_while(|(a, b)| a == b).count();
            let tail = mine[head..].iter().rev().zip(theirs[head..].iter().rev()).take_while(|(a, b)| a == b).count();
            let middle = |side: &[&[u8]]| -> Vec<u8> { side[head..side.len() - tail].concat() };
            let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
            out.extend(&mine[..head]);
            regions.push(Region { line: out.count + 1, your_line: y_start + head + 1, base: text(old.concat()), yours: text(middle(mine)), trunk: text(middle(theirs)) });
            out.marker(OPEN, &labels.yours);
            out.extend(&mine[head..mine.len() - tail]);
            out.marker(BASE, "");
            out.extend(old);
            out.marker(SPLIT, "");
            out.extend(&theirs[head..theirs.len() - tail]);
            out.marker(CLOSE, &labels.trunk);
            out.extend(&mine[mine.len() - tail..]);
        }
    }
    out.extend(&base[done..]);
    TextMerge { text: out.text, regions, kept_both }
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

    fn adds_at(&self, start: usize) -> bool {
        self.next().is_some_and(|h| h.a.start == start && h.a.is_empty())
    }

    fn take_first(&mut self, start: usize, end: usize) -> usize {
        match self.next() {
            Some(h) if h.a.start == start => {
                let end = end.max(h.a.end);
                self.at += 1;
                end
            }
            _ => end,
        }
    }

    /// Takes the changes in a range of the base that ends at `end`, and says where it ends then.
    fn take(&mut self, mut end: usize, neighbours: bool) -> usize {
        while let Some(h) = self.next().filter(|h| h.a.start < end || neighbours && h.a.start == end) {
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

/// Resolves a conflicting hunk only when the combined result is certain without guessing:
/// - same change at an edge plus an additional edit on the other side,
/// - whitespace / uniform indentation-only change on one side (or identical non-blank edits),
/// - single-line import blocks (deduplicated, preserving sorted order),
/// - single-line brace/from import item lists (`use a::{X, Y};`, `from a import X, Y`).
fn resolve_certain(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if let Some(r) = resolve_shared_edge(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_shared_interior(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_whitespace(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_intraline_tokens(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_import_list(old, mine, theirs) {
        return Some(r);
    }
    if let Some(r) = resolve_imports(old, mine, theirs) {
        return Some(r);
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
    if head > 0 {
        let m_rest = &mine[head..];
        let t_rest = &theirs[head..];
        if !m_rest.is_empty() && old.len() > m_rest.len() && old.ends_with(m_rest) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if !t_rest.is_empty() && old.len() > t_rest.len() && old.ends_with(t_rest) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
        if m_rest.is_empty() && !t_rest.is_empty() && old.last() == Some(&mine[head - 1]) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if t_rest.is_empty() && !m_rest.is_empty() && old.last() == Some(&theirs[head - 1]) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
    }
    if tail > 0 {
        let m_rest = &mine[..mine.len() - tail];
        let t_rest = &theirs[..theirs.len() - tail];
        if !m_rest.is_empty() && old.len() > m_rest.len() && old.starts_with(m_rest) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if !t_rest.is_empty() && old.len() > t_rest.len() && old.starts_with(t_rest) {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
        }
        if m_rest.is_empty() && !t_rest.is_empty() && old.first() == Some(&mine[0]) {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if t_rest.is_empty() && !m_rest.is_empty() && old.first() == Some(&theirs[0]) {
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

/// Helper used when a keep_both duplicate-key fallback re-runs strictly.
fn merge_text_strict(base: &[&[u8]], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    let b: Vec<u8> = base.concat();
    merge_text(&b, yours, trunk, false, labels)
}

/// Detects when one side relocated a unique multi-line block (`>= 4` non-blank lines) while the
/// other side edited inside that block, carrying the edit cleanly to the block's new location.
fn merge_moved_blocks(base: &[&[u8]], y: &Side, t: &Side, keep_both: bool, labels: &Labels) -> Option<TextMerge> {
    if let Some(res) = try_apply_moved(base, y, t, true, keep_both, labels) {
        return Some(res);
    }
    try_apply_moved(base, t, y, false, keep_both, labels)
}

fn try_apply_moved(base: &[&[u8]], mover: &Side, editor: &Side, mover_is_yours: bool, keep_both: bool, labels: &Labels) -> Option<TextMerge> {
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
        let old_norm = norm_lines(old_block);
        if old_norm.len() < 4 {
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
        // Reconstruct editor's modified version of `del.a`.
        let mut ed_block: Vec<&[u8]> = vec![];
        let mut cur = del.a.start;
        for h in &edits {
            ed_block.extend_from_slice(&base[cur..h.a.start]);
            ed_block.extend_from_slice(&editor.lines[h.b.clone()]);
            cur = h.a.end;
        }
        ed_block.extend_from_slice(&base[cur..del.a.end]);
        let moved_block = &mover.lines[ins.b.clone()];
        // Merge old_block -> (moved_block, ed_block): handles both verbatim moves and uniform re-indents!
        let merged_block = if moved_block == old_block {
            ed_block.iter().map(|l| l.to_vec()).collect()
        } else if let Some(reindented) = apply_uniform_indent(old_block, moved_block, &ed_block) {
            reindented
        } else {
            continue;
        };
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
    Some(merge_text_inner(&b_bytes, &y_bytes, &t_bytes, keep_both, labels, false))
}

/// Token-level three-way merge for a single line modified on both sides.
///
/// Version numbers (like `v2.55.0`), identifiers, and quoted strings are kept as atomic tokens so
/// edits inside one version/string never combine into a hybrid value. Non-overlapping token hunks
/// must be separated by at least two non-whitespace tokens (or a comma plus a token).
fn resolve_intraline_tokens(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() != 1 || mine.len() != 1 || theirs.len() != 1 {
        return None;
    }
    let (o, m, t) = (old[0], mine[0], theirs[0]);
    if o.len() > 250 || m.len() > 250 || t.len() > 250 {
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
    Some(vec![merged])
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
fn resolve_whitespace(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    fn strip_end<'a>(ls: &[&'a [u8]]) -> Vec<&'a [u8]> {
        ls.iter().map(|l| l.trim_ascii_end()).collect()
    }
    // 1. One side only changed trailing whitespace / line endings (CRLF vs LF).
    if !old.is_empty() {
        let (ob, mb, tb) = (strip_end(old), strip_end(mine), strip_end(theirs));
        if mb == ob && tb != ob {
            return Some(theirs.iter().map(|l| l.to_vec()).collect());
        }
        if tb == ob && mb != ob {
            return Some(mine.iter().map(|l| l.to_vec()).collect());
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
            return Some(chosen.iter().map(|l| l.to_vec()).collect());
        }
    }
    // 3. One side only shifted leading indentation uniformly (e.g. wrapped block in `if`), while the
    // other side edited content inside the block.
    if !old.is_empty() {
        if let Some(res) = apply_uniform_indent(old, mine, theirs) {
            return Some(res);
        }
        if let Some(res) = apply_uniform_indent(old, theirs, mine) {
            return Some(res);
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

/// True if `line` is a self-contained single-line import statement.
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
}

/// Extracts all locally bound names or module-list prefixes from a single-line import so two
/// imports touching the same symbol or `{...}` group are never duplicated side by side.
fn import_keys(line: &[u8]) -> Vec<Vec<u8>> {
    let s = line.trim_ascii();
    let s = s.strip_suffix(b";").unwrap_or(s).trim_ascii();
    let mut keys = vec![];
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
    let ((op, om, os), (mp, mm, ms), (tp, tm, ts)) = (split_list(o)?, split_list(m)?, split_list(t)?);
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

/// Handles both sides appending an entry to a comma-separated list whose last line lacked a
/// trailing comma: both added `,` to `old[0]` and appended distinct items.
fn resolve_trailing_comma_add(old: &[&[u8]], mine: &[&[u8]], theirs: &[&[u8]]) -> Option<Vec<Vec<u8>>> {
    if old.len() != 1 || mine.len() < 2 || theirs.len() < 2 {
        return None;
    }
    let orig = old[0].trim_ascii_end();
    if orig.ends_with(b",") {
        return None;
    }
    let with_comma = |l: &[u8]| l.trim_ascii_end().strip_suffix(b",") == Some(orig);
    if !with_comma(mine[0]) || !with_comma(theirs[0]) || mine[0] != theirs[0] {
        return None;
    }
    let (m_add, t_add) = (&mine[1..], &theirs[1..]);
    if !separate(m_add, t_add) {
        return None;
    }
    let mut out = Vec::with_capacity(1 + t_add.len() + m_add.len());
    out.push(theirs[0].to_vec());
    for (i, &line) in t_add.iter().enumerate() {
        if i + 1 == t_add.len() && !line.trim_ascii_end().ends_with(b",") {
            let trimmed = line.trim_ascii_end();
            let nl = &line[trimmed.len()..];
            let mut v = Vec::with_capacity(line.len() + 1);
            v.extend_from_slice(trimmed);
            v.push(b',');
            v.extend_from_slice(nl);
            out.push(v);
        } else {
            out.push(line.to_vec());
        }
    }
    out.extend(m_add.iter().map(|l| l.to_vec()));
    Some(out)
}

/// True if the first non-blank line of `lines` opens a section header (`[sec]`, `## heading`).
fn starts_section(lines: &[&[u8]]) -> bool {
    let Some(first) = lines.iter().map(|l| l.trim_ascii()).find(|l| !l.is_empty()) else {
        return false;
    };
    (first.starts_with(b"[") && first.ends_with(b"]"))
        || first.starts_with(b"# ")
        || first.starts_with(b"## ")
        || first.starts_with(b"### ")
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

/// Whether two additions in the same place look like separate things, such as two new functions.
/// Additions that open alike (after skipping attributes/decorators/comments), define the same
/// key/symbol, or have unbalanced delimiters are treated as conflicts.
fn separate(a: &[&[u8]], b: &[&[u8]]) -> bool {
    fn words<'a>(lines: &[&'a [u8]]) -> Vec<&'a [u8]> {
        lines.iter().map(|l| l.trim_ascii()).filter(|l| l.iter().any(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c >= 0x80)).collect()
    }
    let (wa, wb) = (words(a), words(b));
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    if block_identity(a) == block_identity(b) {
        return false;
    }
    let inside = |x: &[&[u8]], y: &[&[u8]]| x.iter().all(|line| y.contains(line));
    if inside(&wa, &wb) || inside(&wb, &wa) {
        return false;
    }
    // Reject if the additions look like partial/unbalanced fragments of a block.
    if !delimiters_balanced_block(a) || !delimiters_balanced_block(b) {
        return false;
    }
    true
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
    pub keep_both: bool,
    pub labels: Option<&'a dyn Fn(&str) -> Labels>,
    pub syntax: Option<&'a dyn Syntax>,
}

/// Someone who understands languages. The merge by lines comes first, and asks when it isn't sure.
pub trait Syntax {
    /// Whether this is valid in the language of the file, or `None` if that isn't known.
    fn is_valid(&self, path: &str, text: &[u8]) -> Option<bool>;
    /// Merges three versions by what they mean, or gives up.
    fn merge(&self, path: &str, base: &[u8], yours: &[u8], trunk: &[u8]) -> Option<Vec<u8>>;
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
    // Two versions of a new file are never both kept: that would paste one after the other.
    let keep = options.keep_both && base.is_some();
    let mut merged = merge_text(&b, &y, &t, keep, &labels);
    if let Some(syntax) = options.syntax {
        merged = with_syntax(syntax, path, &b, &y, &t, base.is_some(), keep, &labels, merged);
    }
    Ok(FileMerge::Text(kind, merged))
}

/// Gives `syntax` a turn when line merging conflicted, guessed, or broke a file that parsed on both
/// sides.
fn with_syntax(
    syntax: &dyn Syntax,
    path: &str,
    base: &[u8],
    yours: &[u8],
    trunk: &[u8],
    has_base: bool,
    keep_both: bool,
    labels: &Labels,
    merged: TextMerge,
) -> TextMerge {
    let had_markers = has_markers(base) || has_markers(yours) || has_markers(trunk);
    let try_merge = || {
        if !has_base {
            return None;
        }
        let text = syntax.merge(path, base, yours, trunk)?;
        (!has_markers(&text) || had_markers).then_some(TextMerge { text, regions: vec![], kept_both: vec![] })
    };
    let tried = !merged.regions.is_empty() || !merged.kept_both.is_empty();
    if tried && let Some(clean) = try_merge() {
        return clean;
    }
    if !merged.regions.is_empty() {
        return merged;
    }
    if syntax.is_valid(path, &merged.text) == Some(false)
        && syntax.is_valid(path, yours) == Some(true)
        && syntax.is_valid(path, trunk) == Some(true)
    {
        if !tried && let Some(clean) = try_merge() {
            return clean;
        }
        if keep_both {
            let strict = merge_text(base, yours, trunk, false, labels);
            if !strict.regions.is_empty() {
                return strict;
            }
        }
        return whole_conflict(base, yours, trunk, labels);
    }
    merged
}

/// A single conflict over the part where the three versions differ, when a clean line merge broke
/// syntax and no line-level hunk overlapped.
fn whole_conflict(base: &[u8], yours: &[u8], trunk: &[u8], labels: &Labels) -> TextMerge {
    let (b, y, t) = (lines(base), lines(yours), lines(trunk));
    let head = b.iter().zip(&y).zip(&t).take_while(|((a, b), c)| a == b && b == c).count();
    let tail = b[head..].iter().rev().zip(y[head..].iter().rev()).zip(t[head..].iter().rev()).take_while(|((a, b), c)| a == b && b == c).count();
    let (mb, my, mt) = (&b[head..b.len() - tail], &y[head..y.len() - tail], &t[head..t.len() - tail]);
    let text = |s: &[&[u8]]| String::from_utf8_lossy(&s.concat()).into_owned();
    let mut out = Out::default();
    out.extend(&y[..head]);
    let region = Region { line: out.count + 1, your_line: head + 1, base: text(mb), yours: text(my), trunk: text(mt) };
    out.marker(OPEN, &labels.yours);
    out.extend(my);
    out.marker(BASE, "");
    out.extend(mb);
    out.marker(SPLIT, "");
    out.extend(mt);
    out.marker(CLOSE, &labels.trunk);
    out.extend(&y[y.len() - tail..]);
    TextMerge { text: out.text, regions: vec![region], kept_both: vec![] }
}

#[derive(Debug, Default)]
pub struct Merged {
    pub conflicts: Vec<Conflict>,
    /// Files changed on both sides that merged cleanly.
    pub merged: Vec<String>,
    /// Places where both sides were kept: the path and the line.
    pub kept_both: Vec<(String, usize)>,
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
                    self.settle(draft, &moved.path, mine.before, moved.after.unwrap_or(t), t)?;
                    self.edits.insert(path.into(), None);
                }
                _ => self.conflict(path, Clash::YouDeleted, "Trunk's changed version is in place. Delete it again if it should still go.", vec![]),
            },
            (Some(y), None) => match self.they_moved.to(draft, path)? {
                Some(moved) if !self.mine.contains_key(moved.path.as_str()) => self.settle(draft, &moved.path, mine.before, y, moved.after.unwrap_or(y))?,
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
                if merge.regions.is_empty() {
                    self.out.merged.push(path.into());
                    self.out.kept_both.extend(merge.kept_both.iter().map(|line| (path.to_string(), *line)));
                } else {
                    let clash = if before.is_some() { Clash::Content } else { Clash::BothAdded };
                    self.conflict(path, clash, "Both versions are in the file between conflict markers. Edit it so both intents survive, then remove the markers.", merge.regions);
                }
                FileRef { kind, hash: draft.put_blob(merge.text) }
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
                self.out.kept_both.retain(|(p, _)| *p != path);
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
        let free = (1..).map(|n| if n == 1 { format!("{}.yours", parts[i]) } else { format!("{}.yours-{n}", parts[i]) }).find(|name| !taken.contains(&fold_name(name)));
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
        let pairs = from.iter().flat_map(|a| to.iter().map(move |b| (*a, *b))).filter(|(a, b)| !tiny || name(&a.path) == name(&b.path));
        matcher.settle(pairs.map(|(a, b)| (closeness(&a.path, &b.path), a, b)).collect());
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

    fn merge(base: &str, yours: &str, trunk: &str, keep_both: bool) -> (String, usize, Vec<usize>) {
        let m = merge_text(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), keep_both, &Labels::default());
        (String::from_utf8(m.text).unwrap(), m.regions.len(), m.kept_both)
    }

    #[test]
    fn changes_in_different_places_combine() {
        let base = text(&["a", "b", "c", "d", "e"]);
        assert_eq!(merge(&base, &text(&["A", "b", "c", "d", "e"]), &text(&["a", "b", "c", "d", "E"]), false), (text(&["A", "b", "c", "d", "E"]), 0, vec![]));
        assert_eq!(merge("a\n", "a\nx\n", "a\nx\n", false), ("a\nx\n".into(), 0, vec![]));
    }

    #[test]
    fn a_conflict_carries_all_three_versions() {
        let m = merge_text(b"a\nb\nc\n", b"a\nmine\nc\n", b"a\ntheirs\nc\n", false, &Labels { yours: "T1 by\nann".into(), trunk: "C2".into() });
        assert_eq!(m.regions, [Region { line: 2, your_line: 2, base: "b\n".into(), yours: "mine\n".into(), trunk: "theirs\n".into() }]);
        assert_eq!(String::from_utf8_lossy(&m.text), "a\n<<<<<<< yours: T1 by ann\nmine\n||||||| before\nb\n=======\ntheirs\n>>>>>>> trunk: C2\nc\n");
        assert!(has_markers(&m.text));
        assert!(!has_markers(b"<<<<<<< HEAD\n=======\n>>>>>>> main\n"));
    }

    #[test]
    fn two_new_functions_in_one_place_are_both_kept_whole() {
        let base = "fn a() {\n    1\n}\n";
        let add = |name: &str, n: usize| format!("{base}\nfn {name}() {{\n    {n}\n}}\n");
        assert_eq!(merge(base, &add("b", 2), &add("c", 3), true), (format!("{}\nfn b() {{\n    2\n}}\n", add("c", 3)), 0, vec![4]));
        assert_eq!(merge(base, &add("b", 2), &add("c", 3), false).1, 1);
        assert_eq!(merge(base, &add("b", 2), &add("b", 3), true).1, 1, "two versions of one function");
        assert_eq!(merge("a\n", "a\nx = 1\n", "a\nx = 1\ny = 2\n", true).1, 1);
    }

    #[test]
    fn changes_to_neighbouring_lines_are_kept_and_reported() {
        let base = text(&["a", "b", "c"]);
        for (y, t, want, at) in [
            (text(&["A", "b", "c"]), text(&["a", "B", "c"]), text(&["A", "B", "c"]), vec![2]),
            (text(&["a", "x", "b", "c"]), text(&["a", "B", "c"]), text(&["a", "x", "B", "c"]), vec![3]),
            (text(&["a", "B", "c"]), text(&["a", "b", "x", "c"]), text(&["a", "B", "x", "c"]), vec![3]),
            (text(&["b", "c"]), text(&["a", "B", "c"]), text(&["B", "c"]), vec![1]),
            (text(&["A", "b", "c"]), text(&["a", "b", "C"]), text(&["A", "b", "C"]), vec![]),
        ] {
            assert_eq!(merge(&base, &y, &t, true), (want.clone(), 0, at.clone()), "{y:?} {t:?}");
            assert_eq!(merge(&base, &t, &y, true).0, want);
            assert_eq!(merge(&base, &y, &t, false).1, usize::from(!at.is_empty()));
        }
        assert_eq!(merge(&base, "X\nc\n", "a\nB\nc\n", true).1, 1);
    }

    #[test]
    fn lines_never_run_together() {
        assert_eq!(merge("a\n", "a\nmine", "a\ntheirs", true).0, "a\ntheirs\nmine");
        assert_eq!(merge("a\nb\n", "a\nz", "a\nb\nw\n", true).0, "a\nz\nw\n");
        assert_eq!(merge("a\nb", "a\nmine", "a\ntheirs", false).0.lines().count(), 8);
    }

    #[test]
    fn bytes_that_are_not_utf8_survive() {
        let m = merge_text(b"\xe9\na\nb\nc\n", b"\xe9\nA\nb\nc\n", b"\xe9\na\nb\nC\xff\n", false, &Labels::default());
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
            assert_eq!((merge(&b, &y, &b, false).0, merge(&b, &b, &t, false).0, merge(&b, &y, &y, false).0), (y.clone(), t.clone(), y.clone()));
            let (one, two) = (merge(&b, &y, &t, false), merge(&b, &t, &y, false));
            assert_eq!(one.1, two.1);
            assert!(one.1 > 0 || one.0 == two.0);
            let both = merge(&b, &y, &t, true).0;
            for line in y.lines().filter(|l| l.starts_with('y')).chain(t.lines().filter(|l| l.starts_with('t'))) {
                assert!(both.contains(line), "lost {line} in {both:?}");
            }
        }
    }

    type Files<'a> = &'a [(&'a str, &'a str)];

    fn trees(base: Files, yours: Files, trunk: Files, keep_both: bool) -> (BTreeMap<String, String>, Vec<Conflict>) {
        let mut store = MemoryStore::default();
        let [b, y, t] = [base, yours, trunk].map(|files| snapshot(&mut store, files));
        let mut draft = Draft::new(&store);
        let (tree, merged) = merge_trees(&mut draft, b, y, t, &Options { keep_both, ..Options::default() }).unwrap();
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
        assert_eq!(trees(&[("a", "1")], &[("a", "1"), ("x/b", "2")], &[("a", "3")], false), (map(&[("a", "3"), ("x/b", "2")]), vec![]));
    }

    #[test]
    fn an_edit_follows_a_file_that_moved() {
        let (old, moved, edited) = (body(), body().replace("v0 = 0", "v0 = 100"), body().replace("v9 = 9", "v9 = 900"));
        let want = body().replace("v0 = 0", "v0 = 100").replace("v9 = 9", "v9 = 900");
        for (y, t) in [([("new/x", moved.as_str())], [("old/x", edited.as_str())]), ([("old/x", edited.as_str())], [("new/x", moved.as_str())])] {
            assert_eq!(trees(&[("old/x", &old)], &y, &t, false), (map(&[("new/x", &want)]), vec![]));
        }
        assert_eq!(trees(&[("old/x", &old)], &[("new/x", &moved)], &[("new/x", &edited)], false), (map(&[("new/x", &want)]), vec![]), "both moved it to the same place");
        assert_eq!(trees(&[("a", &old)], &[("b", &old)], &[("c", &old)], false).1[0].kind, Clash::BothRenamed);
    }

    #[test]
    fn copies_are_never_mixed_up() {
        let (x, edited) = (body(), format!("{}more\n", body()));
        // The folder moved. Both files have the same content, so only their names tell them apart.
        let got = trees(&[("a/p", &x), ("a/q", &x)], &[("b/p", &x), ("b/q", &x)], &[("a/p", &x), ("a/q", &edited)], false);
        assert_eq!(got, (map(&[("b/p", &x), ("b/q", &edited)]), vec![]));
        // Here nothing tells them apart, so nobody guesses.
        let (files, conflicts) = trees(&[("a", &x)], &[("b", &x), ("c", &x)], &[("a", &edited)], false);
        assert_eq!((conflicts[0].kind, &files["a"]), (Clash::YouDeleted, &edited));
        // Tiny files are the same by chance.
        assert_eq!(trees(&[("a", "")], &[("b", "")], &[("a", "x")], false).1[0].kind, Clash::YouDeleted);
    }

    #[test]
    fn a_change_beats_a_deletion_and_says_so() {
        let edited = format!("{}more\n", body());
        for (y, t, kind) in [(Some(&edited), None, Clash::TrunkDeleted), (None, Some(&edited), Clash::YouDeleted)] {
            let side = |file: Option<&'static str>| file.map(|f| ("a", f)).into_iter().collect::<Vec<_>>();
            let [y, t] = [y, t].map(|f| side(f.map(|f| &*f.clone().leak())));
            let (files, conflicts) = trees(&[("a", &body())], &y, &t, false);
            assert_eq!((files, conflicts[0].kind), (map(&[("a", &edited)]), kind));
        }
    }

    #[test]
    fn two_new_files_are_never_pasted_together() {
        assert_eq!(trees(&[], &[("n", "mine\n")], &[("n", "theirs\n")], true).1[0].kind, Clash::BothAdded);
        let (files, conflicts) = trees(&[("a", "\0\u{1}")], &[("a", "\0\u{2}")], &[("a", "\0\u{3}")], true);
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
            let (files, conflicts) = trees(&[], &yours, &trunk, false);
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
    fn syntax_resolves_conflicts_and_upgrades_guesses() {
        let syn = StubSyntax { balanced: true, answer: Some(b"fn a() { 1 }\nfn b() { 2 }\n".to_vec()) };
        let opts = Options { keep_both: false, syntax: Some(&syn), ..Options::default() };
        let m = merge_one(Some("fn a() {}\n"), "fn a() { 1 }\n", "fn a() { 2 }\n", "a.rs", &opts);
        assert!(m.regions.is_empty() && m.kept_both.is_empty());
        assert_eq!(m.text, b"fn a() { 1 }\nfn b() { 2 }\n");

        // When keep_both guessed, Syntax replaces it and clears kept_both.
        let opts = Options { keep_both: true, syntax: Some(&syn), ..Options::default() };
        let m = merge_one(Some("a\nb\n"), "A\nb\n", "a\nB\n", "a.rs", &opts);
        assert!(m.regions.is_empty() && m.kept_both.is_empty());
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
        let opts = Options { keep_both: false, syntax: Some(&syn), ..Options::default() };
        let m = merge_one(Some(base), yours, trunk, "a.rs", &opts);
        assert_eq!(m.regions.len(), 1);
        assert!(has_markers(&m.text));

        // Unknown extension leaves line merge alone.
        let m = merge_one(Some(base), yours, trunk, "a.txt", &opts);
        assert!(m.regions.is_empty());

        // If one input was already broken, a broken merge is not turned into a conflict.
        let m = merge_one(Some(base), "1\n2\n3\n4\n}\n", trunk, "a.rs", &opts);
        assert!(m.regions.is_empty());

        // If Syntax::merge rescues a broken clean merge, take its result.
        let rescue = StubSyntax { balanced: true, answer: Some(b"1\n2\n3\n4\n".to_vec()) };
        let opts = Options { keep_both: false, syntax: Some(&rescue), ..Options::default() };
        let m = merge_one(Some(base), yours, trunk, "a.rs", &opts);
        assert!(m.regions.is_empty());
        assert_eq!(m.text, b"1\n2\n3\n4\n");
    }

    #[test]
    fn settling_a_conflict_keeps_it_settled_on_the_next_merge() {
        let base = "a\nb\nc\nd\ne\n";
        let yours = "a\nmine\nc\nd\ne\n";
        let trunk = "a\ntheirs\nc\nd\ne\n";
        let first = merge(base, yours, trunk, false);
        assert_eq!(first.1, 1);
        // After resolving against trunk, merging with a later trunk change elsewhere stays clean.
        let settled = "a\nboth\nc\nd\ne\n";
        let trunk2 = "a\ntheirs\nc\nd\nE\n";
        let second = merge(trunk, settled, trunk2, false);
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
        assert_eq!(trees(base, with_new, renamed, false), (want.clone(), vec![]));
        assert_eq!(trees(base, renamed, with_new, false), (want, vec![]));

        // If the old directory still has a surviving file, do not guess a directory rename.
        let partial = &[("new/a.rs", a.as_str()), ("old/b.rs", b.as_str())];
        assert_eq!(trees(base, with_new, partial, false), (map(&[("new/a.rs", &a), ("old/b.rs", &b), ("old/c.rs", added)]), vec![]));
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
        let (files, conflicts) = trees(&refs(&base_owned), &refs(&edited_owned), &refs(&moved_owned), false);
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert!(files["new/f7.rs"].contains("v0 = 10") && files["new/f7.rs"].contains("v9 = 99"));
        assert!(!files.contains_key("old/f7.rs"));
    }

    #[test]
    fn same_change_plus_more_resolves_cleanly() {
        // Shared prefix edit: yours changed a->A, trunk changed a->A AND b->B.
        assert_eq!(merge("a\nb\nc\n", "A\nb\nc\n", "A\nB\nc\n", false).0, "A\nB\nc\n");
        // Shared interior edit: yours changed a->A, b->B; trunk changed b->B, c->C.
        assert_eq!(merge("a\nb\nc\n", "A\nB\nc\n", "a\nB\nC\n", false).0, "A\nB\nC\n");
        // Cherry-picked block plus a second blank-line-separated block (like git/ce5664b1).
        let base = "top\n";
        let blk_a = "if test -f /a; then\n  run_a\nfi\n";
        let blk_b = "if test -f /b; then\n  run_b\nfi\n";
        let y = format!("{base}\n{blk_a}");
        let t = format!("{base}\n{blk_a}\n{blk_b}");
        assert_eq!(merge(base, &y, &t, false), (t.clone(), 0, vec![]));
        assert_eq!(merge(base, &t, &y, false), (t, 0, vec![]));
    }

    #[test]
    fn whitespace_and_uniform_indentation_shifts_merge_cleanly() {
        // Trailing whitespace / blank lines around an identical edit.
        let base = "a\nb\nc\n";
        assert_eq!(merge(base, "a\nB\nc\n", "a\n\nB\n\nc\n", false).1, 0);
        // Uniform indentation shift (wrapping a block in `if`) + content edit inside.
        let base = "x = 1;\ny = 2;\nz = 3;\n";
        let indented = "    x = 1;\n    y = 2;\n    z = 3;\n";
        let edited = "x = 1;\ny = 20;\nz = 3;\n";
        let want = "    x = 1;\n    y = 20;\n    z = 3;\n";
        assert_eq!(merge(base, indented, edited, false).0, want);
        assert_eq!(merge(base, edited, indented, false).0, want);
    }

    #[test]
    fn import_blocks_and_import_lists_merge_and_deduplicate() {
        // Sorted single-line imports merge and deduplicate in sorted order.
        let base = "use a::A;\nuse d::D;\n";
        let y = "use a::A;\nuse b::B;\nuse c::C;\nuse d::D;\n";
        let t = "use a::A;\nuse c::C;\nuse d::D;\n";
        assert_eq!(merge(base, y, t, false), (y.into(), 0, vec![]));
        // Colliding local bindings stay a conflict.
        assert_eq!(merge("use a::A;\n", "use a::A;\nuse x::Foo;\n", "use a::A;\nuse y::Foo;\n", false).1, 1);
        // Single-line brace import list preserves insertion position (cargo/ce0b8e85).
        let b = "use crate::core::{nightly_features_allowed, CliUnstable, Shell, SourceId, Workspace};\n";
        let y = "use crate::core::{nightly_features_allowed, CliUnstable, Dependency, Shell, SourceId, Workspace};\n";
        let t = "use crate::core::{features, CliUnstable, Shell, SourceId, Workspace};\n";
        let want = "use crate::core::{features, CliUnstable, Dependency, Shell, SourceId, Workspace};\n";
        assert_eq!(merge(b, y, t, false), (want.into(), 0, vec![]));
        // Same base symbol with `as _` stays a conflict (rust-clippy/2a16bb2f).
        let b = "use ty::{self, Ty};\n";
        let y = "use ty::{self, Foo as _, Ty};\n";
        let t = "use ty::{self, Ty, Foo};\n";
        assert_eq!(merge(b, y, t, false).1, 1);
    }

    #[test]
    fn intraline_disjoint_tokens_merge_without_corrupting_versions() {
        // Disjoint code edits on one line merge cleanly (real git/git case).
        let b = "\tchar *branch = strrchr(refname, '/') + 1;\n";
        let y = "\tchar *branch = strrchr(ref->name, '/') + 1;\n";
        let t = "\tconst char *branch = strrchr(refname, '/') + 1;\n";
        let want = "\tconst char *branch = strrchr(ref->name, '/') + 1;\n";
        assert_eq!(merge(b, y, t, false), (want.into(), 0, vec![]));
        // Version numbers stay atomic and NEVER merge into a hybrid version!
        assert_eq!(merge("DEF_VER=v2.55.0\n", "DEF_VER=v2.56.0\n", "DEF_VER=v2.55.1\n", false).1, 1);
        // Adding the same identifier in two places on one line stays a conflict.
        assert_eq!(merge("#![expect(a, b)]\n", "#![expect(x, a, b)]\n", "#![expect(a, b, x)]\n", false).1, 1);
    }

    #[test]
    fn moved_blocks_carry_edits_to_their_new_location() {
        let base = "fn top() {}\n\nfn helper() {\n    let a = 1;\n    let b = 2;\n    let c = a + b;\n    println!(\"{c}\");\n}\n\nfn bottom() {}\n";
        let moved = "fn top() {}\n\nfn bottom() {}\n\nfn helper() {\n    let a = 1;\n    let b = 2;\n    let c = a + b;\n    println!(\"{c}\");\n}\n";
        let edited = base.replace("let b = 2;", "let b = 20;");
        let want = moved.replace("let b = 2;", "let b = 20;");
        assert_eq!(merge(base, moved, &edited, false), (want.clone(), 0, vec![]));
        assert_eq!(merge(base, &edited, moved, false), (want, 0, vec![]));
    }

    #[test]
    fn trailing_comma_lists_and_section_headers_stay_valid() {
        // Both sides add a trailing comma and a new entry.
        let b = "{\n  \"a\": 1\n}\n";
        let y = "{\n  \"a\": 1,\n  \"b\": 2\n}\n";
        let t = "{\n  \"a\": 1,\n  \"c\": 3\n}\n";
        let want = "{\n  \"a\": 1,\n  \"c\": 3,\n  \"b\": 2\n}\n";
        assert_eq!(merge(b, y, t, true).0, want);
        // Section header is placed after plain entries (cargo/1e800abc, prometheus/f83f3dc7).
        let b = "[package]\nname = \"a\"\n";
        let y = "[package]\nname = \"a\"\nlicense = \"MIT\"\n";
        let t = "[package]\nname = \"a\"\n\n[[bin]]\nname = \"b\"\n";
        let want = "[package]\nname = \"a\"\nlicense = \"MIT\"\n\n[[bin]]\nname = \"b\"\n";
        assert_eq!(merge(b, y, t, true).0, want);
        assert_eq!(merge(b, t, y, true).0, want);
    }

    #[test]
    fn duplicate_keys_and_near_duplicate_blocks_stay_conflicts() {
        // Duplicate TOML/JSON keys on adjacent lines or same spot never merge cleanly.
        let b = "a = 1\nb = 2\n";
        let y = "a = 1\ntoml_edit = \"0.10\"\nb = 2\n";
        let t = "a = 1\ntoml_edit = { version = \"0.13\" }\n";
        assert_eq!(merge(b, y, t, true).1, 1);
        // Two versions of the same JSON key at the same spot conflict.
        assert_eq!(merge("{\n}\n", "{\n  \"x\": true\n}\n", "{\n  \"x\": false\n}\n", true).1, 1);
        // Two attributes + different functions ARE separate; same function stays conflict.
        let b = "fn a() {}\n";
        let y = "fn a() {}\n\n#[test]\nfn b() {\n    1\n}\n";
        let t = "fn a() {}\n\n#[test]\nfn c() {\n    2\n}\n";
        assert_eq!(merge(b, y, t, true).1, 0);
        let t_same = "fn a() {}\n\n#[test]\nfn b() {\n    2\n}\n";
        assert_eq!(merge(b, y, t_same, true).1, 1);
    }

    #[test]
    fn clean_merges_never_introduce_conflict_markers() {
        for seed in 1..2000 {
            let mut next = random(seed);
            let base: Vec<String> = (0..next(10)).map(|_| format!("{}\n", ["a", "b", "c", "}", ""][next(5)])).collect();
            let (b, y, t) = (base.concat(), edit(&mut next, &base, "y").concat(), edit(&mut next, &base, "t").concat());
            for keep in [false, true] {
                let m = merge_text(b.as_bytes(), y.as_bytes(), t.as_bytes(), keep, &Labels::default());
                if m.regions.is_empty() {
                    assert!(!has_markers(&m.text), "seed {seed} keep={keep}: markers in clean merge");
                }
            }
        }
    }
}
