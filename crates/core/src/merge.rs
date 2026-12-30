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
    let base = lines(base);
    let (mut y, mut t) = (Side::new(&base, yours), Side::new(&base, trunk));
    let mut out = Out::default();
    let mut regions = vec![];
    let mut kept_both = vec![];
    // Everything in the base before this is dealt with.
    let mut done = 0;
    let mut last_side = None;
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
        if y_changed != t_changed {
            if start == done && last_side.is_some_and(|last| last != y_changed) {
                kept_both.push(out.count + 1);
            }
            last_side = Some(y_changed);
        } else {
            last_side = None;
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
        } else if keep_both && old.is_empty() && separate(mine, theirs) {
            kept_both.push(out.count + 1);
            out.extend(theirs);
            out.extend(mine);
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

/// Whether two additions in the same place look like separate things, such as two new functions.
/// Additions that open alike are more likely two versions of one thing.
fn separate(a: &[&[u8]], b: &[&[u8]]) -> bool {
    let words = |lines: &[&[u8]]| -> Vec<Vec<u8>> {
        lines.iter().map(|l| l.trim_ascii()).filter(|l| l.iter().any(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c >= 0x80)).map(Vec::from).collect()
    };
    let (a, b) = (words(a), words(b));
    let inside = |x: &[Vec<u8>], y: &[Vec<u8>]| x.iter().all(|line| y.contains(line));
    !a.is_empty() && !b.is_empty() && a[0] != b[0] && !inside(&a, &b) && !inside(&b, &a)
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
