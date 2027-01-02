//! Why code is the way it is: the changes that touched exactly this function, also when it had
//! another name or was in another file. This is instead of blame.
//!
//! Nothing is stored for it. Going back through the versions of a file, most of them have the
//! function word for word, and that is seen without understanding the file.

use super::*;
use crate::versions::Blame;
use knujia_code::{became, may_become};
use knujia_core::diff::{hunks, lines as split};
use knujia_core::objects::{FileRef, Kind as FileKind};
use std::fmt::Write;

pub struct Step {
    pub change: Change,
    /// What it was called until then, or where it was.
    pub was: Option<String>,
}

/// What has a story: some lines of a file, or a symbol, which can also be found under another name.
#[derive(Clone)]
struct Part {
    path: String,
    symbol: Option<Symbol>,
    text: String,
}

impl Part {
    fn new(f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Part {
        Part { path: f.path.clone(), symbol: symbol.cloned(), text: lines_of(&f.text, lines).trim().into() }
    }

    fn called(&self) -> Option<&str> {
        self.symbol.as_ref().and_then(|s| words::last_name(&s.name))
    }

    /// What a function does, whatever its comments and its formatting.
    fn does(&self) -> Option<(u64, u64)> {
        self.symbol.as_ref().filter(|s| s.kind == Kind::Function).map(|s| (s.usage, s.inside))
    }
}

/// The most versions of a file that are looked at. Not a time, or the same question would have
/// another answer whenever the computer is busy.
const MOST: usize = 500;

/// One skinny row from a batched path-history query, avoiding full `Change` JSON deserialization
/// unless the change actually enters the result.
struct HistoryRow {
    change: ChangeId,
    tree: Hash,
    before: Hash,
    moved_from: Option<String>,
}

/// Walks a file's history backwards in SQL batches, switching paths transparently on renames.
struct HistoryCursor<'a> {
    view: &'a View<'a>,
    path: String,
    below: ChangeId,
    /// Stored in ascending order so `pop()` yields the newest change first in O(1).
    buf: Vec<HistoryRow>,
    batches: usize,
    first_batch: usize,
    exhausted: bool,
}

impl<'a> HistoryCursor<'a> {
    fn new(view: &'a View<'a>, path: &str, below: ChangeId, first_batch: usize) -> Self {
        HistoryCursor { view, path: path.into(), below, buf: Vec::new(), batches: 0, first_batch, exhausted: false }
    }

    fn switch_path(&mut self, path: &str, below: ChangeId) {
        if self.path != path {
            self.path.clear();
            self.path.push_str(path);
            self.below = below;
            self.buf.clear();
            self.batches = 0;
            self.exhausted = false;
        }
    }

    fn next(&mut self, remaining: usize) -> Result<Option<HistoryRow>> {
        if let Some(row) = self.buf.pop() {
            return Ok(Some(row));
        }
        if self.exhausted || remaining == 0 {
            return Ok(None);
        }
        let limit = match self.batches {
            0 => self.first_batch,
            1 => 64,
            _ => remaining,
        }
        .min(remaining);
        let sql = "SELECT c.change, ch.tree, prev.tree, m.path \
                   FROM paths p \
                   JOIN change_paths c ON c.path = p.id \
                   JOIN changes ch ON ch.id = c.change \
                   LEFT JOIN changes prev ON prev.id = c.change - 1 \
                   LEFT JOIN paths m ON m.id = c.moved_from \
                   WHERE p.path = ?1 AND c.change < ?2 \
                   ORDER BY c.change DESC \
                   LIMIT ?3";
        let raw: Vec<(ChangeId, Hash, Option<Hash>, Option<String>)> = self.view.rows(sql, (&self.path, self.below, limit as i64))?;
        if raw.len() < limit {
            self.exhausted = true;
        }
        if let Some((oldest, ..)) = raw.last() {
            self.below = *oldest;
        }
        self.buf = raw.into_iter().rev().map(|(change, tree, before, moved_from)| HistoryRow { change, tree, before: before.unwrap_or(*EMPTY_TREE), moved_from }).collect();
        self.batches += 1;
        Ok(self.buf.pop())
    }
}

enum SmallRef {
    Missing,
    TooLarge,
    File(FileRef),
}

/// Looks up a file in a tree and verifies its size in one `find()` + `size()` pass.
fn small_ref_in(view: &View, tree: Hash, path: &str) -> Result<SmallRef> {
    let Some(file) = find(view, tree, path)? else { return Ok(SmallRef::Missing) };
    if view.size(file.hash)? > MAX_TEXT as u64 {
        return Ok(SmallRef::TooLarge);
    }
    Ok(SmallRef::File(file))
}

fn file_from_ref(view: &View, path: &str, file: FileRef) -> Result<File> {
    Ok(File { path: path.into(), hash: file.hash, sealed: file.kind == FileKind::Sealed, text: shown(view, file)? })
}

/// Hydrates full `Change` rows for a strictly descending list of unique `ChangeId`s in one query.
pub(super) fn load_changes(view: &View, ids: &[ChangeId]) -> Result<Vec<Change>> {
    match ids {
        [] => Ok(vec![]),
        [id] => Ok(vec![view.get_change(*id)?]),
        _ => {
            let mut json = String::with_capacity(ids.len() * 8 + 2);
            json.push('[');
            for (i, id) in ids.iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(json, "{}", id.0);
            }
            json.push(']');
            let changes: Vec<Change> = view.all("WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY id DESC", (&json,))?;
            if changes.len() != ids.len() {
                return ids.iter().map(|id| view.get_change(*id)).collect();
            }
            Ok(changes)
        }
    }
}

fn of_lines(look: &Look, f: &File, lines: &Lines) -> Result<Vec<Step>> {
    Ok(origins(look, f, lines)?.into_iter().map(|(change, _)| Step { change, was: None }).collect())
}

/// Full-file per-line blame for a trunk file `f` at `look.upto`, cached and incrementally updated
/// in `Versions::blames` keyed by `(path, last_change, file_hash, sealed, since)`.
fn blame_of(look: &Look, f: &File) -> Result<Option<Arc<Blame>>> {
    let since = look.since();
    // Fast exact-hit probe when `look.upto` itself is the file's last change (0 SQL queries).
    if let Some(blame) = look.versions.blames.get(&f.path, look.upto, f.hash, f.sealed, since) {
        return Ok(Some(blame));
    }
    let mut cursor = HistoryCursor::new(look.view, &f.path, ChangeId(look.upto.0 + 1), 2);
    let Some(first) = cursor.next(MOST)? else { return Ok(None) };
    let last_change = first.change;
    if last_change != look.upto
        && let Some(blame) = look.versions.blames.get(&f.path, last_change, f.hash, f.sealed, since)
    {
        return Ok(Some(blame));
    }

    let mut a_text = f.text.clone();
    let mut a_lines = split(&a_text);
    let mut origins: Vec<Option<ChangeId>> = vec![None; a_lines.len()];
    let mut left: Vec<(usize, usize)> = a_lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim_ascii().is_empty())
        .map(|(at, _)| (at, at))
        .collect();
    if left.is_empty() {
        let blame = Arc::new(Blame { origins, steps: 0, complete: true });
        look.versions.blames.put(&f.path, last_change, f.hash, f.sealed, since, blame.clone());
        return Ok(Some(blame));
    }

    let mut pending = Some(first);
    let mut cur_path = f.path.clone();
    let mut cur_hash = f.hash;
    let mut cur_sealed = f.sealed;
    let mut steps = 0usize;
    let mut complete = false;

    enum NextDiff {
        Diff(ChangeId, Arc<[u8]>),
        Done,
    }

    let next_diff = |pending: &mut Option<HistoryRow>,
                     cursor: &mut HistoryCursor,
                     steps: &mut usize,
                     complete: &mut bool,
                     cur_path: &mut String,
                     cur_hash: &mut Hash,
                     cur_sealed: &mut bool,
                     left: &mut Vec<(usize, usize)>,
                     origins: &mut [Option<ChangeId>]|
     -> Result<NextDiff> {
        while *steps < MOST && !left.is_empty() {
            let row = match pending.take() {
                Some(row) => row,
                None => match cursor.next(MOST - *steps)? {
                    Some(row) => row,
                    None => {
                        *complete = true;
                        return Ok(NextDiff::Done);
                    }
                },
            };
            // Incremental hit on any cached ancestor whose full history still fits within `MOST`.
            if *steps > 0
                && let Some(cached) = look.versions.blames.get(cur_path, row.change, *cur_hash, *cur_sealed, since)
                && *steps + cached.steps <= MOST
                && cached.complete
            {
                for &(cur_line, orig_line) in left.iter() {
                    origins[orig_line] = cached.origins.get(cur_line).copied().flatten();
                }
                left.clear();
                *steps += cached.steps;
                *complete = cached.complete;
                return Ok(NextDiff::Done);
            }
            *steps += 1;
            if row.change <= since {
                for (_, orig_line) in left.drain(..) {
                    origins[orig_line] = Some(row.change);
                }
                *complete = true;
                return Ok(NextDiff::Done);
            }
            let next_path = row.moved_from.as_deref().unwrap_or(cur_path);
            match small_ref_in(look.view, row.before, next_path)? {
                SmallRef::TooLarge => {
                    *complete = true;
                    return Ok(NextDiff::Done);
                }
                SmallRef::Missing => {
                    for (_, orig_line) in left.drain(..) {
                        origins[orig_line] = Some(row.change);
                    }
                    *complete = true;
                    return Ok(NextDiff::Done);
                }
                SmallRef::File(bref) => {
                    let bsealed = bref.kind == FileKind::Sealed;
                    if row.moved_from.is_some() {
                        *cur_path = next_path.into();
                        cursor.switch_path(cur_path, row.change);
                    }
                    if bref.hash == *cur_hash && bsealed == *cur_sealed {
                        continue;
                    }
                    *cur_hash = bref.hash;
                    *cur_sealed = bsealed;
                    return Ok(NextDiff::Diff(row.change, shown(look.view, bref)?));
                }
            }
        }
        if left.is_empty() {
            *complete = true;
        }
        Ok(NextDiff::Done)
    };

    // Ping-pong two text slots so every revision's line slice is computed once and carried into the
    // next revision's diff with at most two blobs live in memory.
    loop {
        let NextDiff::Diff(change_a, b_text) = next_diff(&mut pending, &mut cursor, &mut steps, &mut complete, &mut cur_path, &mut cur_hash, &mut cur_sealed, &mut left, &mut origins)? else {
            break;
        };
        let b_lines = split(&b_text);
        for orig_line in go_back_lines(&b_lines, &a_lines, &mut left) {
            origins[orig_line] = Some(change_a);
        }
        drop(a_lines);
        let NextDiff::Diff(change_b, next_a) = next_diff(&mut pending, &mut cursor, &mut steps, &mut complete, &mut cur_path, &mut cur_hash, &mut cur_sealed, &mut left, &mut origins)? else {
            break;
        };
        a_text = next_a;
        a_lines = split(&a_text);
        for orig_line in go_back_lines(&a_lines, &b_lines, &mut left) {
            origins[orig_line] = Some(change_b);
        }
    }

    let blame = Arc::new(Blame { origins, steps, complete });
    look.versions.blames.put(&f.path, last_change, f.hash, f.sealed, since, blame.clone());
    Ok(Some(blame))
}

enum ResolvedBlame {
    Empty,
    Direct { blame: Arc<Blame>, start: usize, end: usize },
    Edited { pairs: Vec<(usize, Option<ChangeId>)> },
}

fn resolve_blame(look: &Look, f: &File, lines: &Lines) -> Result<ResolvedBlame> {
    if f.text.len() > MAX_TEXT || lines.is_empty() {
        return Ok(ResolvedBlame::Empty);
    }
    let start = lines.start().saturating_sub(1);
    let end = *lines.end();
    let trunk = look.trunk()?;
    if look.tree != trunk
        && let Some(edit) = edits::between(look.view, trunk, look.tree, |p| p == f.path)?.into_iter().find(|e| e.path == f.path)
    {
        let f_lines = split(&f.text);
        let mut left: Vec<(usize, usize)> = f_lines
            .iter()
            .enumerate()
            .take(end)
            .skip(start)
            .filter(|(_, line)| !line.trim_ascii().is_empty())
            .map(|(at, _)| (at, at))
            .collect();
        if left.is_empty() {
            return Ok(ResolvedBlame::Empty);
        }
        let path = edit.from.as_ref().unwrap_or(&edit.path);
        let SmallRef::File(bref) = small_ref_in(look.view, trunk, path)? else { return Ok(ResolvedBlame::Empty) };
        let bsealed = bref.kind == FileKind::Sealed;
        let before = if bref.hash == f.hash && bsealed == f.sealed {
            File { path: path.clone(), ..f.clone() }
        } else {
            let before = file_from_ref(look.view, path, bref)?;
            _ = go_back_lines(&split(&before.text), &f_lines, &mut left);
            before
        };
        if left.is_empty() {
            return Ok(ResolvedBlame::Empty);
        }
        let Some(blame) = blame_of(look, &before)? else { return Ok(ResolvedBlame::Empty) };
        let pairs = left.into_iter().map(|(trunk_line, orig_line)| (orig_line, blame.origins.get(trunk_line).copied().flatten())).collect();
        return Ok(ResolvedBlame::Edited { pairs });
    }
    // Avoid triggering a cold full-file blame walk if the requested range has no non-empty lines.
    let blame = match look.versions.blames.get(&f.path, look.upto, f.hash, f.sealed, look.since()) {
        Some(hit) => Some(hit),
        None => {
            if !split(&f.text).iter().take(end).skip(start).any(|line| !line.trim_ascii().is_empty()) {
                return Ok(ResolvedBlame::Empty);
            }
            blame_of(look, f)?
        }
    };
    let Some(blame) = blame else { return Ok(ResolvedBlame::Empty) };
    let avail = blame.origins.len().min(end);
    if start < avail {
        Ok(ResolvedBlame::Direct { blame, start, end: avail })
    } else {
        Ok(ResolvedBlame::Empty)
    }
}

/// Maps `f`'s lines in `shown` (1-indexed half-open) back to their trunk `ChangeId`s without hydrating
/// full `Change` rows.
pub(super) fn origin_ids(look: &Look, f: &File, shown: std::ops::Range<usize>) -> Result<Vec<Option<ChangeId>>> {
    let mut out = vec![None; shown.len()];
    if shown.is_empty() {
        return Ok(out);
    }
    let base = shown.start - 1;
    match resolve_blame(look, f, &(shown.start..=shown.end - 1))? {
        ResolvedBlame::Empty => {}
        ResolvedBlame::Direct { blame, start, end } => {
            let copy_len = (end - start).min(out.len());
            out[..copy_len].copy_from_slice(&blame.origins[start..start + copy_len]);
        }
        ResolvedBlame::Edited { pairs } => {
            for (orig_line, cid) in pairs {
                if let Some(slot) = out.get_mut(orig_line.saturating_sub(base)) {
                    *slot = cid;
                }
            }
        }
    }
    Ok(out)
}

/// The changes that these lines come from, the newest first, each with the lines that it was the last
/// to touch. They count from 0, and empty ones come from nowhere.
pub fn origins(look: &Look, f: &File, lines: &Lines) -> Result<Vec<(Change, Vec<usize>)>> {
    let mut grouped: BTreeMap<Reverse<ChangeId>, Vec<usize>> = BTreeMap::new();
    match resolve_blame(look, f, lines)? {
        ResolvedBlame::Empty => return Ok(vec![]),
        ResolvedBlame::Direct { blame, start, end } => {
            for (offset, cid) in blame.origins[start..end].iter().enumerate() {
                if let Some(cid) = *cid {
                    grouped.entry(Reverse(cid)).or_default().push(start + offset);
                }
            }
        }
        ResolvedBlame::Edited { pairs } => {
            for (orig_line, cid) in pairs {
                if let Some(cid) = cid {
                    grouped.entry(Reverse(cid)).or_default().push(orig_line);
                }
            }
        }
    }
    if grouped.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<ChangeId> = grouped.keys().map(|Reverse(id)| *id).collect();
    let changes = load_changes(look.view, &ids)?;
    Ok(changes.into_iter().zip(grouped.into_values()).collect())
}

/// Finds lines in the version before: where each is now, and where it was in the beginning. Those that
/// aren't there are new, and given back. `lines` must be sorted by current line index.
fn go_back_lines(before: &[&[u8]], after: &[&[u8]], lines: &mut Vec<(usize, usize)>) -> Vec<usize> {
    let hunks = hunks(before, after);
    let mut new = vec![];
    let mut hi = 0;
    lines.retain_mut(|(line, first)| {
        while hi < hunks.len() && hunks[hi].b.start <= *line {
            hi += 1;
        }
        match hi.checked_sub(1).and_then(|k| hunks.get(k)) {
            Some(h) if h.b.contains(line) => {
                new.push(*first);
                false
            }
            Some(h) => {
                *line = *line - h.b.end + h.a.end;
                true
            }
            None => true,
        }
    });
    new
}

/// The story of these lines, which may be a symbol, as of the newest change in the version that
/// is looked at. The newest step comes first.
pub fn story(look: &Look, f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Result<Vec<Step>> {
    let mut story = if symbol.is_none() { of_lines(look, f, lines)? } else { of_symbol(look, f, symbol, lines)? };
    // What came before that is one first change for those who aren't in the project.
    if look.since().0 > 0 && let Some(at) = story.iter().position(|step| step.change.id <= look.since()) {
        story.truncate(at + 1);
        story[at].was = None;
    }
    story.into_iter().map(|step| Ok(Step { change: look.known(step.change)?, ..step })).collect()
}

fn of_symbol(look: &Look, f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Result<Vec<Step>> {
    let mut steps_out: Vec<(ChangeId, Option<String>)> = vec![];
    let mut part = Part::new(f, symbol, lines);
    let mut part_ref: Option<(Hash, bool)> = Some((f.hash, f.sealed));
    // The agent's own edits aren't on trunk yet, so the story begins with what they were made from.
    let trunk = look.trunk()?;
    if look.tree != trunk {
        let own = edits::between(look.view, trunk, look.tree, |_| true)?;
        if let Some(edit) = own.iter().find(|e| e.path == part.path) {
            let from_path = edit.from.as_ref().unwrap_or(&edit.path);
            let here = look.file_in(trunk, from_path)?;
            match earlier(look, (trunk, look.tree), from_path, here, || Ok(own.iter().map(|e| e.from.as_ref().unwrap_or(&e.path).clone()).collect()), &part)? {
                Some((before, bref)) => {
                    part = before;
                    part_ref = bref;
                }
                None => return Ok(vec![]),
            }
        }
    }
    let mut cursor = HistoryCursor::new(look.view, &part.path, ChangeId(look.upto.0 + 1), 8);
    let since = look.since();
    for step in 0..MOST {
        let Some(row) = cursor.next(MOST - step)? else { break };
        // What was before that isn't for them, so nobody looks for it either.
        if row.change <= since {
            steps_out.push((row.change, None));
            break;
        }
        let path = row.moved_from.as_deref().unwrap_or(&part.path).to_string();
        let here = match small_ref_in(look.view, row.before, &path)? {
            SmallRef::TooLarge => break,
            SmallRef::Missing => None,
            SmallRef::File(bref) => {
                let bkey = (bref.hash, bref.kind == FileKind::Sealed);
                // Identical blob before and after (e.g. pure rename): verbatim match is guaranteed
                // and text is unchanged, so skip reading the blob.
                if part_ref == Some(bkey) {
                    part.path = path;
                    cursor.switch_path(&part.path, row.change);
                    continue;
                }
                Some(file_from_ref(look.view, &path, bref)?)
            }
        };
        let Some((was, was_ref)) = earlier(
            look,
            (row.before, row.tree),
            &path,
            here,
            || look.view.column("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change = ?1 LIMIT 100", (row.change,)),
            &part,
        )? else {
            steps_out.push((row.change, None));
            break;
        };
        let is_renamed = was.called() != part.called();
        // Taken to another place, or formatted: that has nothing to do with why it is that way.
        if was.text != part.text && (is_renamed || was.does().is_none() || was.does() != part.does()) {
            let name = if is_renamed { was.symbol.as_ref().map(|s| s.name.clone()) } else { Some(was.path.clone()).filter(|p| *p != part.path) };
            steps_out.push((row.change, name));
        }
        part = was;
        part_ref = was_ref;
        cursor.switch_path(&part.path, row.change);
    }
    let ids: Vec<ChangeId> = steps_out.iter().map(|(id, _)| *id).collect();
    let changes = load_changes(look.view, &ids)?;
    Ok(changes.into_iter().zip(steps_out.into_iter().map(|(_, was)| was)).map(|(change, was)| Step { change, was }).collect())
}

/// The same part before a change: in its file, or else wherever the change took it from. If it was
/// renamed and rewritten at once, nobody can tell, and its story begins there.
fn earlier(
    look: &Look,
    (before, after): (Hash, Hash),
    path: &str,
    here: Option<File>,
    touched: impl FnOnce() -> Result<Vec<String>>,
    part: &Part,
) -> Result<Option<(Part, Option<(Hash, bool)>)>> {
    let here_ref = here.as_ref().map(|f| (f.hash, f.sealed));
    if let Some(f) = here.as_ref().filter(|f| f.str().contains(&part.text)) {
        return Ok(Some((Part { path: f.path.clone(), ..part.clone() }, here_ref)));
    }
    let Some(Symbol { name, .. }) = &part.symbol else { return Ok(None) };
    let found = |f: &File, s: &Symbol| Some(Part::new(f, Some(s), &s.lines));
    if let Some(f) = &here && let Some(s) = f.read(look.versions).outline.iter().find(|s| s.name == *name) {
        return Ok(found(f, s).map(|p| (p, here_ref)));
    }
    let touched = touched()?;
    let mut old: Vec<(&str, Hash)> = Vec::new();
    if let Some(f) = &here {
        old.push((path, f.hash));
    }
    for p in touched.iter().map(|p| &**p).filter(|p| *p != path) {
        if let Some(file) = find(look.view, before, p)? {
            old.push((p, file.hash));
        }
    }
    if old.is_empty() {
        return Ok(None);
    }

    // Resolve `this` from `part.path` alone first. Only if it is missing there (or a candidate in
    // `old` passes `may_become`) do we parse the remaining `after` files and build full `now`.
    let after_primary_hash = find(look.view, after, &part.path)?.map(|f| f.hash);
    let after_primary = look.view.file(&part.path, after_primary_hash)?;
    let mut built_now: Option<(Vec<Symbol>, Option<usize>)> = None;

    let target: Symbol = if let Some(s) = after_primary.outline.iter().find(|s| s.name == *name) {
        s.clone()
    } else {
        let (now, this_idx) = ensure_now(look.view, after, &part.path, after_primary_hash, &old, name, &mut built_now)?;
        let Some(idx) = this_idx else { return Ok(None) };
        now[idx].clone()
    };

    // Check `here` first (already parsed in Versions) before warming the rest of `old` in parallel.
    let start = if here.is_some() {
        let (p, hash) = old[0];
        for s in &look.view.file(p, Some(hash))?.outline {
            if may_become(s, &target) {
                let (now, this_idx) = ensure_now(look.view, after, &part.path, after_primary_hash, &old, name, &mut built_now)?;
                if let Some(idx) = this_idx && became(s, now).is_some_and(|m| std::ptr::eq(m, &now[idx])) {
                    return Ok(here.as_ref().and_then(|f| found(f, s)).map(|p| (p, here_ref)));
                }
            }
        }
        1
    } else {
        0
    };

    for chunk in old[start..].chunks(256) {
        if chunk.len() > 1 {
            look.view.warm_files(chunk.iter().copied())?;
        }
        for &(p, hash) in chunk {
            for s in &look.view.file(p, Some(hash))?.outline {
                if may_become(s, &target) {
                    let (now, this_idx) = ensure_now(look.view, after, &part.path, after_primary_hash, &old, name, &mut built_now)?;
                    if let Some(idx) = this_idx && became(s, now).is_some_and(|m| std::ptr::eq(m, &now[idx])) {
                        let f = look.file_in(before, p)?;
                        let fref = f.as_ref().map(|f| (f.hash, f.sealed));
                        return Ok(f.and_then(|f| found(&f, s)).map(|p| (p, fref)));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Lazily warms and collects all `after` outlines in the exact order `[part.path]` followed by `old`.
fn ensure_now<'b>(
    view: &View,
    after: Hash,
    part_path: &str,
    after_primary_hash: Option<Hash>,
    old: &[(&str, Hash)],
    name: &str,
    built_now: &'b mut Option<(Vec<Symbol>, Option<usize>)>,
) -> Result<(&'b [Symbol], Option<usize>)> {
    if built_now.is_none() {
        let mut after_files: Vec<(&str, Hash)> = Vec::with_capacity(old.len() + 1);
        if let Some(hash) = after_primary_hash {
            after_files.push((part_path, hash));
        }
        for &(p, _) in old {
            if p != part_path && let Some(file) = find(view, after, p)? {
                after_files.push((p, file.hash));
            }
        }
        if after_files.len() > 1 {
            for chunk in after_files.chunks(256) {
                view.warm_files(chunk.iter().copied())?;
            }
        }
        let mut now = Vec::new();
        for &(p, hash) in &after_files {
            now.extend(view.file(p, Some(hash))?.outline.iter().cloned());
        }
        let this_idx = now.iter().position(|s| s.name == name);
        *built_now = Some((now, this_idx));
    }
    match built_now.as_ref() {
        Some((now, idx)) => Ok((now.as_slice(), *idx)),
        None => Ok((&[], None)),
    }
}

/// These lines of a text. They count from 1.
pub fn lines_of(text: &[u8], lines: &Lines) -> String {
    let lines: Vec<&[u8]> = text.split_inclusive(|c| *c == b'\n').take(*lines.end()).skip(lines.start().saturating_sub(1)).collect();
    String::from_utf8_lossy(&lines.concat()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Project, Tx};
    use crate::show::sheet::Place;
    use knujia_core::objects::{Draft, Edits, FileRef, Kind as FileKind};
    use std::time::Duration;

    // --- Verbatim reference copies of original story/origins before optimization ---

    fn ref_last_change(look: &Look, path: &str, below: ChangeId) -> Result<Option<(Change, Hash, String)>> {
        let row = "SELECT c.change, m.path FROM change_paths c JOIN paths p ON p.id = c.path LEFT JOIN paths m ON m.id = c.moved_from WHERE p.path = ?1 AND c.change < ?2 ORDER BY c.change DESC LIMIT 1";
        let Some((id, moved_from)) = look.view.row::<(ChangeId, Option<String>)>(row, (path, below))? else { return Ok(None) };
        let before: Hash = look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?.unwrap_or(*EMPTY_TREE);
        Ok(Some((look.view.get_change(id)?, before, moved_from.unwrap_or_else(|| path.into()))))
    }

    fn ref_go_back(before: &File, after: &File, lines: &mut Vec<(usize, usize)>) -> Vec<usize> {
        let hunks = hunks(&split(&before.text), &split(&after.text));
        let mut new = vec![];
        lines.retain_mut(|(line, first)| match hunks.get(hunks.partition_point(|h| h.b.start <= *line).wrapping_sub(1)) {
            Some(h) if h.b.contains(line) => {
                new.push(*first);
                false
            }
            Some(h) => {
                *line = *line - h.b.end + h.a.end;
                true
            }
            None => true,
        });
        new
    }

    fn ref_origins(look: &Look, f: &File, lines: &Lines) -> Result<Vec<(Change, Vec<usize>)>> {
        let mut all = vec![];
        if f.text.len() > MAX_TEXT {
            return Ok(all);
        }
        let mut now = f.clone();
        let mut left: Vec<(usize, usize)> = split(&f.text)
            .iter()
            .enumerate()
            .take(*lines.end())
            .skip(lines.start().saturating_sub(1))
            .filter(|(_, line)| !line.trim_ascii().is_empty())
            .map(|(at, _)| (at, at))
            .collect();
        let trunk = look.view.get_change(look.upto)?.tree;
        if let Some(edit) = edits::between(look.view, trunk, look.tree, |_| true)?.into_iter().find(|e| e.path == f.path) {
            let path = edit.from.as_ref().unwrap_or(&edit.path);
            let Some(before) = (if look.is_small(trunk, path)? { look.file_in(trunk, path)? } else { None }) else { return Ok(all) };
            _ = ref_go_back(&before, &now, &mut left);
            now = before;
        }
        let mut below = ChangeId(look.upto.0 + 1);
        for _ in 0..MOST {
            if left.is_empty() {
                break;
            }
            let Some((change, before, path)) = ref_last_change(look, &now.path, below)? else { break };
            below = change.id;
            let is_past = change.id <= look.since();
            if !is_past && !look.is_small(before, &path)? {
                break;
            }
            let Some(before) = (if is_past { None } else { look.file_in(before, &path)? }) else {
                all.push((change, left.into_iter().map(|(_, first)| first).collect()));
                break;
            };
            let new = ref_go_back(&before, &now, &mut left);
            if !new.is_empty() {
                all.push((change, new));
            }
            now = before;
        }
        Ok(all)
    }

    fn ref_earlier(look: &Look, (before, after): (Hash, Hash), path: &str, touched: Vec<String>, part: &Part) -> Result<Option<Part>> {
        let here = look.file_in(before, path)?;
        if let Some(f) = here.as_ref().filter(|f| f.str().contains(&part.text)) {
            return Ok(Some(Part { path: f.path.clone(), ..part.clone() }));
        }
        let Some(Symbol { name, .. }) = &part.symbol else { return Ok(None) };
        let found = |f: &File, s: &Symbol| Some(Part::new(f, Some(s), &s.lines));
        if let Some(f) = &here && let Some(s) = f.read(look.versions).outline.iter().find(|s| s.name == *name) {
            return Ok(found(f, s));
        }
        let outline = |tree, path: &str| look.view.file(path, find(look.view, tree, path)?.map(|f| f.hash));
        let mut old = vec![];
        for path in [path].into_iter().chain(touched.iter().map(|p| &**p).filter(|p| *p != path)) {
            if find(look.view, before, path)?.is_some() {
                old.push(path);
            }
        }
        let mut now: Vec<Symbol> = vec![];
        for path in [&*part.path].into_iter().chain(old.iter().copied().filter(|p| *p != part.path)) {
            now.extend(outline(after, path)?.outline.iter().cloned());
        }
        let Some(this) = now.iter().find(|s| s.name == *name) else { return Ok(None) };
        for path in old {
            if let Some(s) = outline(before, path)?.outline.iter().find(|s| became(s, &now).is_some_and(|s| std::ptr::eq(s, this))) {
                return Ok(look.file_in(before, path)?.and_then(|f| found(&f, s)));
            }
        }
        Ok(None)
    }

    fn ref_of_symbol(look: &Look, f: &File, symbol: Option<&Symbol>, lines: &Lines) -> Result<Vec<Step>> {
        let mut story = vec![];
        let mut part = Part::new(f, symbol, lines);
        let trunk = look.view.get_change(look.upto)?.tree;
        let own = edits::between(look.view, trunk, look.tree, |_| true)?;
        if let Some(edit) = own.iter().find(|e| e.path == part.path) {
            let touched = own.iter().map(|e| e.from.as_ref().unwrap_or(&e.path).clone()).collect();
            match ref_earlier(look, (trunk, look.tree), edit.from.as_ref().unwrap_or(&edit.path), touched, &part)? {
                Some(before) => part = before,
                None => return Ok(story),
            }
        }
        let mut below = ChangeId(look.upto.0 + 1);
        for _ in 0..MOST {
            let Some((change, before, path)) = ref_last_change(look, &part.path, below)? else { break };
            below = change.id;
            if change.id <= look.since() {
                story.push(Step { change, was: None });
                break;
            }
            if !look.is_small(before, &path)? {
                break;
            }
            let touched = look.view.column("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change = ?1 LIMIT 100", (change.id,))?;
            let Some(was) = ref_earlier(look, (before, change.tree), &path, touched, &part)? else {
                story.push(Step { change, was: None });
                break;
            };
            let is_renamed = was.called() != part.called();
            if was.text != part.text && (is_renamed || was.does().is_none() || was.does() != part.does()) {
                let name = if is_renamed { was.symbol.as_ref().map(|s| s.name.clone()) } else { Some(was.path.clone()).filter(|path| *path != part.path) };
                story.push(Step { change, was: name });
            }
            part = was;
        }
        Ok(story)
    }

    // --- Test helpers ---

    fn commit_bytes(tx: &Tx, files: &[(&str, Option<(FileKind, &[u8])>)], summary: &str) -> Result<Change> {
        let mut draft = Draft::new(&**tx);
        let edits: Edits = files
            .iter()
            .map(|(path, content)| {
                let fref = content.map(|(kind, bytes)| FileRef { kind, hash: draft.put_blob(bytes) });
                ((*path).into(), fref)
            })
            .collect();
        let tree = draft.apply(tx.head()?.tree, &edits)?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        tx.add_change(Change { agent: "ann".into(), summary: summary.into(), why: format!("Why {summary}"), ..Change::new(ChangeKind::Land, tree) })
    }

    fn commit(tx: &Tx, files: &[(&str, Option<&str>)], summary: &str) -> Result<Change> {
        let bytes: Vec<(&str, Option<(FileKind, &[u8])>)> = files.iter().map(|(p, t)| (*p, t.map(|s| (FileKind::File, s.as_bytes())))).collect();
        commit_bytes(tx, &bytes, summary)
    }

    fn look_at<'a>(view: &'a View<'a>, who: &'a Caller, at: Option<&str>, since: Option<ChangeId>) -> Look<'a> {
        let mut look = Look::new(view, who, &Show { what: None, at: at.map(String::from), path: None }).unwrap();
        if since.is_some() {
            look.visit = Some(Visit { who, base: "/p/test", since });
        }
        look
    }

    fn steps_key(steps: &[Step]) -> Vec<(ChangeId, Option<String>)> {
        steps.iter().map(|s| (s.change.id, s.was.clone())).collect()
    }

    fn origins_key(res: &[(Change, Vec<usize>)]) -> Vec<(ChangeId, Vec<usize>)> {
        res.iter().map(|(c, lines)| (c.id, lines.clone())).collect()
    }

    fn assert_origins_equiv(look: &Look, f: &File, lines: &Lines, ctx: &str) {
        let got = origins(look, f, lines).unwrap();
        let want = ref_origins(look, f, lines).unwrap();
        assert_eq!(origins_key(&got), origins_key(&want), "origins mismatch ({ctx})");
        assert_eq!(got, want, "origins Change payload mismatch ({ctx})");
    }

    fn assert_symbol_equiv(look: &Look, f: &File, sym_name: &str, ctx: &str) {
        let parsed = f.read(look.versions);
        let sym = parsed.outline.iter().find(|s| s.name == sym_name).unwrap_or_else(|| panic!("symbol {sym_name} missing ({ctx})"));
        let got = of_symbol(look, f, Some(sym), &sym.lines).unwrap();
        let want = ref_of_symbol(look, f, Some(sym), &sym.lines).unwrap();
        assert_eq!(steps_key(&got), steps_key(&want), "of_symbol mismatch for {sym_name} ({ctx})");
    }

    fn median(mut times: Vec<Duration>) -> Duration {
        times.sort();
        times[times.len() / 2]
    }

    #[test]
    fn story_and_origins_match_reference_on_renames_moves_and_stubs() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("ann");

        let v1_a = "pub fn alpha(x: i32) -> i32 {\n    let a = x + 1;\n    a * 2\n}\n\npub fn stub_a() {}\n\npub fn dup_src(v: u32) -> u32 {\n    let y = v ^ 7;\n    y + 9\n}\n\npub fn stay(k: u32) -> u32 {\n    let z = k + 3;\n    z * 5\n}\n";
        let v1_b = "pub fn helper(n: usize) -> usize {\n    n + 10\n}\n";
        // C3: rename alpha -> beta (same file), stub_a -> stub_b (empty body NOTHING -> must NOT follow),
        // duplicate dup_src into dup_1 and dup_2 (ambiguous -> became returns None),
        // keep stay AND copy its body into stay_clone (same-name shadow in now -> must NOT map stay to stay_clone).
        let v2_a = "pub fn beta(x: i32) -> i32 {\n    let a = x + 1;\n    a * 2\n}\n\npub fn stub_b() {}\n\npub fn dup_1(v: u32) -> u32 {\n    let y = v ^ 7;\n    y + 9\n}\n\npub fn dup_2(v: u32) -> u32 {\n    let y = v ^ 7;\n    y + 9\n}\n\npub fn stay(k: u32) -> u32 {\n    let z = k + 3;\n    z * 5\n}\n\npub fn stay_clone(k: u32) -> u32 {\n    let z = k + 3;\n    z * 5\n}\n";
        // C4: pure file rename src/a.rs -> src/core.rs (identical bytes)
        // C5: cross-file move beta from src/core.rs into src/b.rs AND rename to gamma; also format beta first?
        let v3_core = "pub fn stub_b() {}\n\npub fn dup_1(v: u32) -> u32 {\n    let y = v ^ 7;\n    y + 9\n}\n\npub fn dup_2(v: u32) -> u32 {\n    let y = v ^ 7;\n    y + 9\n}\n\npub fn stay(k: u32) -> u32 {\n    let z = k + 3;\n    z * 5\n}\n\npub fn stay_clone(k: u32) -> u32 {\n    let z = k + 3;\n    z * 5\n}\n";
        let v3_b = "pub fn helper(n: usize) -> usize {\n    n + 10\n}\n\npub fn gamma(x: i32) -> i32 {\n    let a = x + 1;\n    a * 2\n}\n";
        // C6: comment & formatting only change on gamma (same does() -> skipped from story)
        let v4_b = "pub fn helper(n: usize) -> usize {\n    n + 10\n}\n\n/// Formatted gamma.\npub fn gamma(x: i32) -> i32 {\n    let a = x + 1;\n\n    a * 2\n}\n";
        // C7: real body edit on gamma
        let v5_b = "pub fn helper(n: usize) -> usize {\n    n + 10\n}\n\n/// Formatted gamma.\npub fn gamma(x: i32) -> i32 {\n    let a = x + 2;\n\n    a * 2\n}\n";

        let work_tree = project
            .write(|tx| {
                commit(tx, &[("src/a.rs", Some(v1_a)), ("src/b.rs", Some(v1_b))], "C2 initial")?;
                commit(tx, &[("src/a.rs", Some(v2_a))], "C3 renames and stubs")?;
                commit(tx, &[("src/a.rs", None), ("src/core.rs", Some(v2_a))], "C4 pure file rename")?;
                commit(tx, &[("src/core.rs", Some(v3_core)), ("src/b.rs", Some(v3_b))], "C5 cross-file move+rename")?;
                commit(tx, &[("src/b.rs", Some(v4_b))], "C6 formatting only")?;
                let c7 = commit(tx, &[("src/b.rs", Some(v5_b))], "C7 body edit")?;
                // Also build an uncommitted tree on top of C7 with a moved+edited file.
                let mut draft = Draft::new(&**tx);
                let edited_b = v5_b.replace("a * 2", "a * 3");
                let mut edits = Edits::new();
                edits.insert("src/b.rs".into(), None);
                edits.insert("src/b_local.rs".into(), Some(FileRef { kind: FileKind::File, hash: draft.put_blob(edited_b.as_bytes()) }));
                let wt = draft.apply(c7.tree, &edits)?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                Ok(wt)
            })
            .unwrap();

        project
            .read(|view| {
                let look = look_at(view, &who, Some("trunk"), None);
                let fb = look.file("src/b.rs")?.unwrap();
                let fcore = look.file("src/core.rs")?.unwrap();

                assert_symbol_equiv(&look, &fb, "gamma", "cross-file move + rename + format");
                assert_symbol_equiv(&look, &fb, "helper", "untouched across edits");
                assert_symbol_equiv(&look, &fcore, "stub_b", "empty body NOTHING stub");
                assert_symbol_equiv(&look, &fcore, "dup_1", "ambiguous became");
                assert_symbol_equiv(&look, &fcore, "stay_clone", "same-name shadow in now");
                assert_symbol_equiv(&look, &fcore, "stay", "surviving shadowed name");

                for range in [1..=10, 1..=3, 4..=10, std::ops::RangeInclusive::new(1, 0), 100..=200] {
                    assert_origins_equiv(&look, &fb, &range, &format!("src/b.rs {range:?}"));
                }
                for range in [1..=25, 1..=5, 6..=15] {
                    assert_origins_equiv(&look, &fcore, &range, &format!("src/core.rs {range:?}"));
                }
                // Uncommitted workspace edit + rename on top of trunk.
                let mut local = look_at(view, &who, Some("trunk"), None);
                local.tree = work_tree;
                let flocal = local.file("src/b_local.rs")?.unwrap();
                assert_symbol_equiv(&local, &flocal, "gamma", "uncommitted moved file");
                assert_origins_equiv(&local, &flocal, &(1..=10), "uncommitted moved file origins");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn story_and_origins_match_reference_with_outsider_since_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("somebody");

        project
            .write(|tx| {
                commit(tx, &[("a.rs", Some("fn f() -> u32 {\n    1\n}\nfn g() -> u32 {\n    10\n}\n"))], "C2")?;
                commit(tx, &[("other.rs", Some("fn x() {}\n"))], "C3 other")?;
                commit(tx, &[("a.rs", Some("fn f() -> u32 {\n    2\n}\nfn g() -> u32 {\n    10\n}\n"))], "C4")?;
                commit(tx, &[("a.rs", None), ("b.rs", Some("fn f() -> u32 {\n    2\n}\nfn g() -> u32 {\n    10\n}\n"))], "C5 pure rename")?;
                commit(tx, &[("other.rs", Some("fn x() { let _ = 1; }\n"))], "C6 other")?;
                commit(tx, &[("b.rs", Some("fn f() -> u32 {\n    2\n}\nfn g() -> u32 {\n    20\n}\n"))], "C7")?;
                Ok(())
            })
            .unwrap();

        // Query across different `since` values on the SAME Project to verify cache isolation.
        for since in [None, Some(ChangeId(0)), Some(ChangeId(2)), Some(ChangeId(3)), Some(ChangeId(4)), Some(ChangeId(5)), Some(ChangeId(6)), Some(ChangeId(7))] {
            project
                .read(|view| {
                    let look = look_at(view, &who, Some("trunk"), since);
                    let fb = look.file("b.rs")?.unwrap();
                    assert_origins_equiv(&look, &fb, &(1..=6), &format!("since={since:?}"));
                    assert_symbol_equiv(&look, &fb, "f", &format!("f since={since:?}"));
                    assert_symbol_equiv(&look, &fb, "g", &format!("g since={since:?}"));
                    Ok(())
                })
                .unwrap();
        }
        // Re-verify insider after outsider queries (and sheet place with different since).
        let visit_in = Visit { who: &who, base: "/p/p", since: None };
        let visit_out = Visit { who: &who, base: "/p/p", since: Some(ChangeId(5)) };
        let Place::File(s_in) = project.place(&visit_in, "b.rs").unwrap() else { panic!("expected file") };
        let Place::File(s_out) = project.place(&visit_out, "b.rs").unwrap() else { panic!("expected file") };
        assert_ne!(
            s_in.parts.iter().map(|p| p.by.as_ref().map(|b| b.change.id)).collect::<Vec<_>>(),
            s_out.parts.iter().map(|p| p.by.as_ref().map(|b| b.change.id)).collect::<Vec<_>>(),
        );
    }

    #[test]
    fn origins_and_story_match_reference_at_most_step_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("ann");

        // C1 is Start; add MOST + 8 changes touching `f.rs` (C2..=C(MOST+9)).
        let total = MOST + 8;
        let ids: Vec<ChangeId> = project
            .write(|tx| {
                let mut ids = Vec::with_capacity(total);
                for i in 0..total {
                    let text = format!(
                        "fn anchor() -> usize {{\n    42\n}}\n\nfn moving() -> usize {{\n    {i}\n}}\n\nfn mid() -> usize {{\n    {}\n}}\n",
                        if i < 5 { 0 } else { 1 }
                    );
                    ids.push(commit(tx, &[("f.rs", Some(&text))], &format!("rev {i}"))?.id);
                }
                Ok(ids)
            })
            .unwrap();

        // Check cold AND incremental across exact MOST boundary: 499, 500, 501, 502, 505, 508 steps!
        for cold in [true, false] {
            if cold {
                project.forget_versions();
            }
            for &count in &[MOST - 1, MOST, MOST + 1, MOST + 2, MOST + 5, total] {
                let cid = ids[count - 1];
                if cold {
                    project.forget_versions();
                }
                project
                    .read(|view| {
                        let look = look_at(view, &who, Some(&cid.to_string()), None);
                        let f = look.file("f.rs")?.unwrap();
                        assert_origins_equiv(&look, &f, &(1..=12), &format!("cold={cold} count={count} at={cid}"));
                        assert_symbol_equiv(&look, &f, "anchor", &format!("cold={cold} count={count} anchor"));
                        assert_symbol_equiv(&look, &f, "mid", &format!("cold={cold} count={count} mid"));
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }

    #[test]
    fn origins_and_story_handle_identical_hashes_large_files_binary_and_forget_versions() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("ann");

        let huge = vec![b'a'; MAX_TEXT + 1];
        let small_v1 = b"fn a() {\n    let x = 1;\n}\n";
        let small_v2 = b"fn a() {\n    let x = 2;\n}\n";
        let bad_utf8_v1 = b"fn u() {\n    // \xff\xfe\n    let x = 1;\n}\n";
        let bad_utf8_v2 = b"fn u() {\n    // \xff\xfe\n    let x = 2;\n}\n";

        project
            .write(|tx| {
                // File that starts huge (> MAX_TEXT), then shrinks to small, then mode changes (same hash).
                commit_bytes(tx, &[("big.rs", Some((FileKind::File, &huge))), ("utf.rs", Some((FileKind::File, bad_utf8_v1))), ("empty.rs", Some((FileKind::File, b"")))], "C2 huge+utf+empty")?;
                commit_bytes(tx, &[("big.rs", Some((FileKind::File, small_v1))), ("still_big.rs", Some((FileKind::File, &huge)))], "C3 shrink")?;
                // Identical blob hash, only mode changed (File -> Executable).
                commit_bytes(tx, &[("big.rs", Some((FileKind::Executable, small_v1))), ("utf.rs", Some((FileKind::File, bad_utf8_v2)))], "C4 mode+utf")?;
                commit_bytes(tx, &[("big.rs", Some((FileKind::Executable, small_v2)))], "C5 edit")?;
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let look = look_at(view, &who, Some("trunk"), None);
                for path in ["big.rs", "still_big.rs", "utf.rs", "empty.rs"] {
                    let f = look.file(path)?.unwrap();
                    assert_origins_equiv(&look, &f, &(1..=10), &format!("cold {path}"));
                    assert_origins_equiv(&look, &f, &(1..=10), &format!("warm {path}"));
                }
                let fbig = look.file("big.rs")?.unwrap();
                assert_symbol_equiv(&look, &fbig, "a", "big.rs after >MAX_TEXT ancestor");
                let futf = look.file("utf.rs")?.unwrap();
                assert_symbol_equiv(&look, &futf, "u", "invalid utf8");
                Ok(())
            })
            .unwrap();

        // Cache invalidation via forget_versions().
        project.forget_versions();
        project
            .read(|view| {
                let look = look_at(view, &who, Some("trunk"), None);
                let fbig = look.file("big.rs")?.unwrap();
                assert!(view.versions.blames.get("big.rs", look.upto, fbig.hash, fbig.sealed, ChangeId(0)).is_none());
                assert_origins_equiv(&look, &fbig, &(1..=10), "after forget_versions");
                assert!(view.versions.blames.get("big.rs", look.upto, fbig.hash, fbig.sealed, ChangeId(0)).is_some());
                // Hostile huge range must never OOM or panic.
                assert_origins_equiv(&look, &fbig, &(1..=usize::MAX), "huge inclusive range");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn incremental_blame_reuses_cached_ancestor_across_edits_renames_and_other_commits() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("ann");

        let base = "alpha_one\nbeta_two\ngamma_three\ndelta_four\nepsilon_five\nzeta_six\neta_seven\ntheta_eight\n";
        let v3 = base.replace("beta_two", "beta_v2");
        let v5 = v3.replace("gamma_three", "gamma_v3");
        let v6 = format!("{v5}iota_nine\n");

        let (c2, c3, c4, c5, c6) = project
            .write(|tx| {
                let c2 = commit(tx, &[("a.rs", Some(base))], "C2")?.id;
                let c3 = commit(tx, &[("a.rs", Some(&v3))], "C3")?.id;
                let c4 = commit(tx, &[("unrelated.rs", Some("x\n"))], "C4 unrelated")?.id;
                let c5 = commit(tx, &[("a.rs", None), ("b.rs", Some(&v5))], "C5 rename+edit")?.id;
                let c6 = commit(tx, &[("b.rs", Some(&v6))], "C6 append")?.id;
                Ok((c2, c3, c4, c5, c6))
            })
            .unwrap();

        project
            .read(|view| {
                // Warm cache at C3.
                let l3 = look_at(view, &who, Some(&c3.to_string()), None);
                let f3 = l3.file("a.rs")?.unwrap();
                assert_origins_equiv(&l3, &f3, &(1..=8), "warm C3");
                let b3 = view.versions.blames.get("a.rs", c3, f3.hash, f3.sealed, ChangeId(0)).unwrap();
                assert_eq!((b3.steps, b3.complete), (2, true));

                // Query at C4 (unrelated commit): hits exact cached C3 blame!
                let l4 = look_at(view, &who, Some(&c4.to_string()), None);
                let f4 = l4.file("a.rs")?.unwrap();
                assert_origins_equiv(&l4, &f4, &(1..=8), "unrelated C4 reuses C3");
                let b4 = blame_of(&l4, &f4)?.unwrap();
                assert!(Arc::ptr_eq(&b3, &b4), "C4 should return exact same Arc<Blame> as C3");

                // Query at C5 (rename a.rs -> b.rs + edit): incremental on top of cached C3!
                let l5 = look_at(view, &who, Some(&c5.to_string()), None);
                let f5 = l5.file("b.rs")?.unwrap();
                assert_origins_equiv(&l5, &f5, &(1..=8), "incremental rename C5");
                let b5 = view.versions.blames.get("b.rs", c5, f5.hash, f5.sealed, ChangeId(0)).unwrap();
                assert_eq!((b5.steps, b5.complete), (3, true));
                assert_eq!(b5.origins[..4], [Some(c2), Some(c3), Some(c5), Some(c2)]);

                // Query at C6 (edit b.rs): incremental on top of cached C5!
                let l6 = look_at(view, &who, Some(&c6.to_string()), None);
                let f6 = l6.file("b.rs")?.unwrap();
                assert_origins_equiv(&l6, &f6, &(1..=9), "incremental edit C6");
                let b6 = view.versions.blames.get("b.rs", c6, f6.hash, f6.sealed, ChangeId(0)).unwrap();
                assert_eq!((b6.steps, b6.complete), (4, true));
                assert_eq!(b6.origins[..4], [Some(c2), Some(c3), Some(c5), Some(c2)]);
                assert_eq!(b6.origins[8], Some(c6));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn batched_history_and_change_load_queries_use_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .read(|view| {
                let plan_hist: Vec<(i64, i64, i64, String)> = view.rows(
                    "EXPLAIN QUERY PLAN \
                     SELECT c.change, ch.tree, prev.tree, m.path \
                     FROM paths p \
                     JOIN change_paths c ON c.path = p.id \
                     JOIN changes ch ON ch.id = c.change \
                     LEFT JOIN changes prev ON prev.id = c.change - 1 \
                     LEFT JOIN paths m ON m.id = c.moved_from \
                     WHERE p.path = ?1 AND c.change < ?2 \
                     ORDER BY c.change DESC \
                     LIMIT ?3",
                    ("src/a.rs", 100i64, 64i64),
                )?;
                let details: Vec<&str> = plan_hist.iter().map(|r| r.3.as_str()).collect();
                assert!(!details.iter().any(|d| d.contains("SCAN") || d.contains("TEMP B-TREE")), "unexpected history plan: {details:?}");

                let plan_changes: Vec<(i64, i64, i64, String)> = view.rows(
                    "EXPLAIN QUERY PLAN SELECT id FROM changes WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY id DESC",
                    ("[1,2,3]",),
                )?;
                let cdetails: Vec<&str> = plan_changes.iter().map(|r| r.3.as_str()).collect();
                assert!(cdetails.iter().any(|d| d.contains("SEARCH changes USING INTEGER PRIMARY KEY")), "unexpected load_changes plan: {cdetails:?}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn story_and_origins_match_reference_on_random_history() {
        let seed: u64 = 0x5708_9001_CAFE_BEEF;
        let mut state = seed;
        let mut next_u64 = || -> u64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        let who = Caller::named("ann");

        // Track 4 logical files, allowing edits, renames, blank lines, and function renames/moves.
        let mut files: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for i in 0..4 {
            let mut fns = Vec::new();
            for j in 0..4 {
                fns.push(format!("pub fn f_{i}_{j}(x: i32) -> i32 {{\n    let a = x + {};\n    a + {}\n}}\n", i * 10 + j, j + 1));
            }
            files.insert(format!("src/f{i}.rs"), fns);
        }

        let mut head_id = ChangeId(1);
        project
            .write(|tx| {
                let init: Vec<(String, String)> = files.iter().map(|(p, fns)| (p.clone(), fns.join("\n"))).collect();
                let refs: Vec<(&str, Option<&str>)> = init.iter().map(|(p, s)| (p.as_str(), Some(s.as_str()))).collect();
                head_id = commit(tx, &refs, "init")?.id;

                for rev in 0..45 {
                    let mut edits: Vec<(String, Option<String>)> = Vec::new();
                    let paths: Vec<String> = files.keys().cloned().collect();
                    let pick = paths[(next_u64() as usize) % paths.len()].clone();
                    match next_u64() % 6 {
                        0 => {
                            // Pure file rename.
                            let new_path = format!("src/r_{rev}.rs");
                            let content = files.remove(&pick).unwrap();
                            let joined = content.join("\n");
                            files.insert(new_path.clone(), content);
                            edits.push((pick, None));
                            edits.push((new_path, Some(joined)));
                        }
                        1 if paths.len() >= 2 => {
                            // Cross-file move of one function (sometimes with rename).
                            let other = paths.iter().find(|p| **p != pick).unwrap().clone();
                            if files.get(&pick).unwrap().len() > 1 {
                                let mut moved = files.get_mut(&pick).unwrap().pop().unwrap();
                                if next_u64() % 2 == 0
                                    && let Some((_, rest)) = moved.split_once('(')
                                {
                                    moved = format!("pub fn mv_{rev}({rest}");
                                }
                                files.get_mut(&other).unwrap().push(moved);
                                edits.push((pick.clone(), Some(files[&pick].join("\n"))));
                                edits.push((other.clone(), Some(files[&other].join("\n"))));
                            }
                        }
                        2 => {
                            // Same-file rename of one function.
                            let list = files.get_mut(&pick).unwrap();
                            let idx = (next_u64() as usize) % list.len();
                            if let Some((_, rest)) = list[idx].split_once('(') {
                                list[idx] = format!("pub fn rn_{rev}({rest}");
                            }
                            edits.push((pick.clone(), Some(list.join("\n"))));
                        }
                        3 => {
                            // Add a new function (sometimes empty stub).
                            let list = files.get_mut(&pick).unwrap();
                            let body = if next_u64() % 3 == 0 {
                                format!("pub fn stub_{rev}() {{}}\n")
                            } else {
                                format!("pub fn add_{rev}(x: i32) -> i32 {{\n    x + {rev}\n}}\n")
                            };
                            list.push(body);
                            edits.push((pick.clone(), Some(list.join("\n"))));
                        }
                        _ => {
                            // Edit body of a function + insert blank lines.
                            let list = files.get_mut(&pick).unwrap();
                            let idx = (next_u64() as usize) % list.len();
                            list[idx] = format!("pub fn ed_{rev}(x: i32) -> i32 {{\n\n    let k = x + {rev};\n    k * 3\n}}\n");
                            edits.push((pick.clone(), Some(list.join("\n"))));
                        }
                    }
                    if !edits.is_empty() {
                        let refs: Vec<(&str, Option<&str>)> = edits.iter().map(|(p, s)| (p.as_str(), s.as_deref())).collect();
                        head_id = commit(tx, &refs, &format!("rev {rev}"))?.id;
                    }
                }
                Ok(())
            })
            .unwrap();

        // Walk historical snapshots incrementally AND randomly to stress both cold and incremental paths!
        let mut checkpoints: Vec<ChangeId> = (2..=head_id.0).step_by(3).map(ChangeId).collect();
        checkpoints.push(head_id);
        for &cid in &checkpoints {
            let since = match next_u64() % 4 {
                0 => Some(ChangeId((cid.0 / 2).max(1))),
                1 => Some(ChangeId(0)),
                _ => None,
            };
            project
                .read(|view| {
                    let look = look_at(view, &who, Some(&cid.to_string()), since);
                    let names: Vec<String> = view.names(look.tree, "src").into_iter().map(|n| format!("src/{n}")).collect();
                    for path in names {
                        let f = look.file(&path)?.unwrap();
                        let line_count = split(&f.text).len().max(1);
                        let a = ((next_u64() as usize) % line_count) + 1;
                        let b = (a + ((next_u64() as usize) % line_count)).min(line_count);
                        assert_origins_equiv(&look, &f, &(1..=line_count), &format!("seed={seed:#x} full {cid} {path} since={since:?}"));
                        assert_origins_equiv(&look, &f, &(a..=b), &format!("seed={seed:#x} slice {cid} {path} {a}-{b} since={since:?}"));
                        let parsed = f.read(look.versions);
                        for sym in parsed.outline.iter().take(4) {
                            assert_symbol_equiv(&look, &f, &sym.name, &format!("seed={seed:#x} {cid} {path}:{}", sym.name));
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

    fn make_500_line_file(rev: usize) -> String {
        let mut out = String::with_capacity(18_000);
        for func in 0..50 {
            // Each function is 10 lines -> 500 lines total.
            // Every revision modifies 1-2 lines in rotating functions so ~150 distinct changes survive.
            let body_val = if func == rev % 50 { rev } else if rev > func { rev - ((rev - func) % 50) } else { 0 };
            let extra = if func == (rev * 7) % 50 { rev * 3 + 1 } else { func * 11 };
            out.push_str(&format!(
                "/// Function {func} handles work unit {func}.\npub fn work_{func:02}(input: u64) -> u64 {{\n    let a = input.wrapping_add({func});\n    let b = a.wrapping_mul(31);\n    let c = b ^ {body_val};\n    let d = c.rotate_left(5);\n    let e = d.wrapping_add({extra});\n    e ^ (a >> 3)\n}}\n\n"
            ));
        }
        out
    }

    fn make_module_file(file_idx: usize, rev: usize, add_target: bool) -> String {
        let mut out = String::with_capacity(8_000);
        for f in 0..50 {
            let tweak = if f == 0 { rev } else { 0 };
            out.push_str(&format!(
                "pub fn m{file_idx:02}_f{f:02}(x: u64) -> u64 {{\n    let t = x.wrapping_add({});\n    t ^ {}\n}}\n",
                file_idx * 100 + f + tweak,
                f * 17 + 3
            ));
        }
        if add_target {
            out.push_str("pub fn brand_new_target(seed: u64) -> u64 {\n    let h = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);\n    h ^ (h >> 30)\n}\n");
        }
        out
    }

    #[test]
    #[ignore]
    fn bench_story_and_blame() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();
        let who = Caller::named("ann");

        // 1. Build 60-file project (~3,000 symbols) + 60-file creation commit for `brand_new_target`
        //    + 155 revisions of a 500-line Rust file `src/big.rs`.
        let (big_ids, target_head) = project
            .write(|tx| {
                // C2: create 60 multi-function Rust files (3,000 symbols) + src/big.rs rev 0.
                let mut init_owned: Vec<(String, String)> = (0..60).map(|i| (format!("src/mod_{i:02}.rs"), make_module_file(i, 0, false))).collect();
                init_owned.push(("src/big.rs".into(), make_500_line_file(0)));
                let init_refs: Vec<(&str, Option<&str>)> = init_owned.iter().map(|(p, s)| (p.as_str(), Some(s.as_str()))).collect();
                let c2 = commit(tx, &init_refs, "initial 60 modules + big.rs")?;

                // C3: touch all 60 files AND create `brand_new_target` in src/mod_00.rs.
                let c3_owned: Vec<(String, String)> = (0..60).map(|i| (format!("src/mod_{i:02}.rs"), make_module_file(i, 1, i == 0))).collect();
                let c3_refs: Vec<(&str, Option<&str>)> = c3_owned.iter().map(|(p, s)| (p.as_str(), Some(s.as_str()))).collect();
                let c3 = commit(tx, &c3_refs, "60-file refactor adding brand_new_target")?;

                // Follow-up commits touching src/mod_00.rs (leaving brand_new_target unchanged, then 1 edit).
                let mut target_head = c3.id;
                for r in 2..=6 {
                    let text = make_module_file(0, r, true);
                    target_head = commit(tx, &[("src/mod_00.rs", Some(&text))], &format!("mod_00 tweak {r}"))?.id;
                }

                // 154 more revisions of src/big.rs -> 155 total revisions of src/big.rs.
                let mut big_ids = vec![c2.id];
                for r in 1..155 {
                    let text = make_500_line_file(r);
                    big_ids.push(commit(tx, &[("src/big.rs", Some(&text))], &format!("big rev {r}"))?.id);
                }
                Ok((big_ids, target_head))
            })
            .unwrap();

        let c150 = big_ids[149]; // 150th revision of src/big.rs

        // Benchmark 1a: of_symbol hitting 60-file creation commit (warm Versions).
        project
            .read(|view| {
                let look = look_at(view, &who, Some(&target_head.to_string()), None);
                let f = look.file("src/mod_00.rs")?.unwrap();
                let parsed = f.read(look.versions);
                let sym = parsed.outline.iter().find(|s| s.name == "brand_new_target").unwrap();
                // Warm Versions with 1 call.
                let warm = of_symbol(&look, &f, Some(sym), &sym.lines)?;
                assert_eq!(warm.len(), 1);
                let mut times = Vec::with_capacity(5);
                for _ in 0..5 {
                    let t0 = Instant::now();
                    let res = of_symbol(&look, &f, Some(sym), &sym.lines)?;
                    times.push(t0.elapsed());
                    assert_eq!(res.len(), 1);
                }
                println!("of_symbol_created_in_60_file_commit_warm_versions: {:?}", median(times));
                Ok(())
            })
            .unwrap();

        // Benchmark 1b: of_symbol hitting 60-file creation commit (cold Versions).
        {
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                project.forget_versions();
                project
                    .read(|view| {
                        let look = look_at(view, &who, Some(&target_head.to_string()), None);
                        let f = look.file("src/mod_00.rs")?.unwrap();
                        let parsed = f.read(look.versions);
                        let sym = parsed.outline.iter().find(|s| s.name == "brand_new_target").unwrap();
                        let t0 = Instant::now();
                        let res = of_symbol(&look, &f, Some(sym), &sym.lines)?;
                        times.push(t0.elapsed());
                        assert_eq!(res.len(), 1);
                        Ok(())
                    })
                    .unwrap();
            }
            println!("of_symbol_created_in_60_file_commit_cold_versions: {:?}", median(times));
        }

        // Benchmark 2: origins on 500-line file with 150 revisions (cold cache).
        {
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                project.forget_versions();
                project
                    .read(|view| {
                        let look = look_at(view, &who, Some(&c150.to_string()), None);
                        let f = look.file("src/big.rs")?.unwrap();
                        let t0 = Instant::now();
                        let res = origins(&look, &f, &(1..=500))?;
                        times.push(t0.elapsed());
                        assert!(!res.is_empty());
                        Ok(())
                    })
                    .unwrap();
            }
            println!("origins_150_revisions_cold: {:?}", median(times));
        }

        // Benchmark 3: origins repeat view / web code page reload (warm cache).
        project
            .read(|view| {
                let look = look_at(view, &who, Some(&c150.to_string()), None);
                let f = look.file("src/big.rs")?.unwrap();
                let _ = origins(&look, &f, &(1..=500))?;
                let mut times = Vec::with_capacity(5);
                for _ in 0..5 {
                    let t0 = Instant::now();
                    let res = origins(&look, &f, &(1..=500))?;
                    times.push(t0.elapsed());
                    assert!(!res.is_empty());
                }
                println!("origins_150_revisions_repeat_hit: {:?}", median(times));
                Ok(())
            })
            .unwrap();

        // Benchmark 4: origins incremental after 1 new commit lands on top of cached blame.
        {
            project.forget_versions();
            // Warm C150 first.
            project
                .read(|view| {
                    let look = look_at(view, &who, Some(&big_ids[149].to_string()), None);
                    let f = look.file("src/big.rs")?.unwrap();
                    let _ = origins(&look, &f, &(1..=500))?;
                    Ok(())
                })
                .unwrap();
            let mut times = Vec::with_capacity(5);
            for step in 0..5 {
                let cid = big_ids[150 + step];
                project
                    .read(|view| {
                        let look = look_at(view, &who, Some(&cid.to_string()), None);
                        let f = look.file("src/big.rs")?.unwrap();
                        let t0 = Instant::now();
                        let res = origins(&look, &f, &(1..=500))?;
                        times.push(t0.elapsed());
                        assert!(!res.is_empty());
                        Ok(())
                    })
                    .unwrap();
            }
            println!("origins_150_revisions_incremental_1_landing: {:?}", median(times));
        }

        // Benchmark 5: full web code page load (`Project::place`) on repeat hit (measures Look::fresh + sheet + origins).
        {
            let visit = Visit { who: &who, base: "/p/bench", since: None };
            // Warm once.
            let Place::File(s) = project.place(&visit, "src/big.rs").unwrap() else { panic!("expected file") };
            assert_eq!(s.count, 500);
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                let Place::File(s) = project.place(&visit, "src/big.rs").unwrap() else { panic!("expected file") };
                times.push(t0.elapsed());
                assert_eq!(s.count, 500);
            }
            println!("web_sheet_155_revisions_repeat_hit: {:?}", median(times));
        }
    }
}
