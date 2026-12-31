//! Who is working where, and who is in whose way. Two agents who change the same function, or whose
//! edits don't merge, both hear of it once, before either of them lands. That one calls what the
//! other is changing isn't said until it is on trunk: in the trials nobody ever did anything about it.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::edits::{Edit, between};
use crate::show::users::{Used, family, is_import};
use crate::versions::last;
use crate::{talk, work};
use knujia_code::{Change as What, Kind, SymbolChange};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Options, has_markers, merge_file};
use knujia_core::objects::{Draft, FileRef, Source};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// What some work changes, and what it has begun to call.
pub struct Footprint {
    /// Sorted by path.
    pub files: Vec<Touched>,
    /// Where those that moved stand in `files`, by the path they had before.
    moved: HashMap<String, usize>,
}

pub struct Touched {
    pub path: String,
    /// Where it was before this work moved it.
    was: Option<String>,
    before: Option<FileRef>,
    after: Option<FileRef>,
    pub changes: Vec<SymbolChange>,
    uses: Arc<HashMap<String, Vec<usize>>>,
}

/// Work with more files than this moves things around. Function by function it says nothing.
const MANY: usize = 300;

pub fn footprint(view: &View, w: &Workspace) -> Result<Arc<Footprint>> {
    view.project.versions.footprints.get("", &[Some(w.base_tree), Some(w.tree)], || {
        let edits = between(view, w.base_tree, w.tree, |_| true)?;
        let few = edits.len() <= MANY;
        let files = edits.into_iter().map(|Edit { path, from: was, before, after }| {
            let hashes = (before.map(|f| f.hash), after.map(|f| f.hash));
            // The marks of a collision would be functions, too.
            let is_readable = few && !has_markers(&view.content(hashes.1)?);
            let mut changes = if is_readable { view.changes_between(&path, hashes.0, hashes.1)? } else { vec![] };
            // Half of an edit can't be read, and then functions seem to be gone that are still there.
            if changes.iter().any(|c| c.change == What::Removed) && view.is_broken(&path, hashes.0, hashes.1)? {
                changes.retain(|c| c.change != What::Removed);
            }
            let uses = if is_readable && after.is_some() { view.new_uses(&path, hashes.0, hashes.1)? } else { Arc::default() };
            Ok(Touched { path, was, before, after, changes, uses })
        });
        Ok(Footprint::new(files.collect::<Result<_>>()?))
    })
}

impl Touched {
    /// `store(), set() in src/work.rs`
    fn in_words(&self) -> String {
        if self.changes.is_empty() { self.path.clone() } else { format!("{} in {}", some(self.changes.iter().map(|c| called(&c.name, c.kind)), 4), self.path) }
    }
}

impl Footprint {
    fn new(files: Vec<Touched>) -> Footprint {
        let moved = files.iter().enumerate().filter_map(|(i, f)| Some((f.was.clone()?, i))).collect();
        Footprint { files, moved }
    }

    fn file(&self, path: &str) -> Option<&Touched> {
        let at = self.files.binary_search_by(|f| f.path.as_str().cmp(path)).ok();
        at.or_else(|| self.moved.get(path).copied()).map(|at| &self.files[at])
    }

    pub fn has(&self, path: &str) -> bool {
        self.file(path).is_some()
    }

    pub fn edits(&self, path: &str, name: &str) -> bool {
        self.file(path).is_some_and(|f| f.changes.iter().any(|c| c.name == name && !matches!(c.change, What::Added { .. })))
    }

    /// Where it has begun to call something that is defined in `path`. A false alarm costs more than
    /// a missing one, so a file that has something of its own with that name doesn't count. What is
    /// private can only be meant next to its file and below.
    pub fn calls(&self, view: &View, path: &str, c: &SymbolChange) -> Result<Option<String>> {
        let used = Used { path, kind: c.kind, whole: &c.name, name: last(&c.name), is_only: false };
        let home = &path[..path.rfind('/').map_or(0, |at| at + 1)];
        for f in self.files.iter().filter(|f| c.public || f.path.starts_with(home)) {
            let (Some(uses), Some(after)) = (f.uses.get(used.name), f.after) else { continue };
            let text = view.blob(after.hash)?;
            let is_elsewhere = f.path != path;
            if is_elsewhere && (!refers(&f.path, &text, path, &c.name) || view.outline(&f.path, Some(after.hash))?.iter().any(|s| last(&s.name) == used.name)) {
                continue;
            }
            let text = String::from_utf8_lossy(&text);
            if is_elsewhere && used.is_variable_in(&text) {
                continue;
            }
            let lines: Vec<&str> = text.lines().collect();
            let is_meant = |at: &&usize| lines.get(**at - 1).is_some_and(|line| is_import(line) || used.is_on(line, &f.path, &text));
            if let Some(at) = uses.iter().take(20).find(is_meant) {
                return Ok(Some(format!("{}:{at}", f.path)));
            }
        }
        Ok(None)
    }

    /// `store(), set() in src/work.rs; src/a.txt`
    pub fn in_words(&self, max: usize) -> String {
        self.in_words_of(max, |_| true)
    }

    /// The same, of some of its files.
    pub fn in_words_of(&self, max: usize, is_meant: impl Fn(&str) -> bool) -> String {
        let files: Vec<&Touched> = self.files.iter().filter(|f| is_meant(&f.path)).collect();
        let more = files.len().saturating_sub(max);
        let list = files.into_iter().take(max).map(Touched::in_words).collect::<Vec<_>>().join("; ");
        if more > 0 { format!("{list}; and {more} more files") } else { list }
    }
}

pub fn called(name: &str, kind: Kind) -> String {
    if kind == Kind::Function { format!("{name}()") } else { name.into() }
}

/// Whether the file `user`, which uses some name, can mean the one that is defined in `path`. There
/// are many functions called `new`, so it also has to mention the type, or the file: `near` for
/// `hub/src/near.rs`, `code` for `code/src/lib.rs`.
pub fn refers(user: &str, text: &[u8], path: &str, name: &str) -> bool {
    if family(user) != family(path) {
        return false;
    }
    const SAY_NOTHING: [&str; 7] = ["src", "lib", "mod", "index", "main", "init", "__init__"];
    let from = name.rsplit("::").nth(1).or_else(|| path.rsplit('/').map(|part| part.split('.').next().unwrap_or_default()).find(|part| !part.is_empty() && !SAY_NOTHING.contains(part)));
    let Some(from) = from.map(str::as_bytes) else { return false };
    let is_in_word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-' || !c.is_ascii();
    text.split(|c| !is_in_word(c)).any(|word| word == from || word.split(|c| *c == b'_' || *c == b'-').any(|part| part == from))
}

/// What stands on these lines: functions, and types only where nothing smaller is meant.
pub fn names_at(view: &View, path: &str, version: Hash, (first, end): (usize, usize)) -> Result<BTreeSet<String>> {
    // The hub may never have seen the version that was read.
    if !view.has(version, false)? {
        return Ok(BTreeSet::new());
    }
    let outline = view.outline(path, Some(version))?;
    let here = outline.iter().filter(|s| *s.lines.start() <= end && *s.lines.end() >= first);
    // Inside a type is not the type: whoever reads one method hasn't read them all.
    let around = |s: &&knujia_code::Symbol| *s.lines.start() < first && matches!(s.kind, Kind::Type | Kind::Section) && outline.iter().any(|i| i.name.len() > s.name.len() && i.name.starts_with(&format!("{}::", s.name)));
    Ok(here.filter(|s| !around(s)).map(|s| s.name.clone()).collect())
}

/// The work of everybody else who is here, or only of those who edit something in these files and
/// directories. Everything in a directory lies between two paths, because "0" comes after "/".
pub fn others(view: &View, who: &str, paths: Option<&[String]>) -> Result<Vec<Workspace>> {
    let paths = paths.map(serde_json::to_string).transpose()?;
    let mut all: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND review IS NULL AND agent <> ?1 AND (?2 IS NULL OR id IN (
           SELECT e.workspace FROM json_each(?2) named
           CROSS JOIN paths p ON p.path = named.value OR p.path > named.value || '/' AND p.path < named.value || '0'
           CROSS JOIN edits e ON e.path = p.id))
         ORDER BY id",
        (who, paths),
    )?;
    all.retain(|w| view.project.is_here(&w.agent));
    Ok(all)
}

// --- Who is in whose way ---

/// One place that two agents change, which both have to know.
struct Meeting {
    path: String,
    /// `store(), set() in src/work.rs`
    place: String,
    merges: bool,
}

impl Meeting {
    /// What is said only once. That they are at the same place is, however many places there are.
    fn key(&self) -> String {
        if self.merges { String::new() } else { format!("lines {}", self.path) }
    }

    fn in_words(&self, other: &str) -> String {
        if self.merges { format!("{other} is changing {} too", self.place) } else { format!("Your edits and those of {other} don't merge: {}", self.place) }
    }
}

/// Whoever is settling a conflict has both versions in their files, which says nothing about what
/// they will do.
fn is_readable(w: &Workspace) -> bool {
    w.has_edits() && !w.conflicts.iter().any(|c| c.marked)
}

fn meetings(view: &View, w: &Workspace) -> Result<Vec<(Workspace, Vec<Meeting>)>> {
    if w.review.is_some() || !is_readable(w) {
        return Ok(vec![]);
    }
    let mine = footprint(view, w)?;
    let near: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND review IS NULL AND agent <> ?1
           AND id IN (SELECT e.workspace FROM edits mine CROSS JOIN edits e ON e.path = mine.path AND e.workspace <> ?2 WHERE mine.workspace = ?2)
         ORDER BY id",
        (&w.agent, w.id),
    )?;
    let mut found = vec![];
    for other in near.into_iter().filter(|w| view.project.is_here(&w.agent) && is_readable(w)) {
        let theirs = footprint(view, &other)?;
        let mut places = vec![];
        for f in &mine.files {
            let Some(g) = theirs.file(&f.path).or_else(|| theirs.file(f.was.as_deref()?)) else { continue };
            let path = || f.path.clone();
            if f.after.is_some() != g.after.is_some() {
                places.push(Meeting { place: format!("one of you deletes {}", f.path), path: path(), merges: false });
            } else if let Some(place) = collision(view, w, f, &other, g)? {
                places.push(Meeting { place, path: path(), merges: false });
            } else {
                let both = f.changes.iter().filter(|c| c.kind == Kind::Function && g.changes.iter().any(|d| (&d.name, d.kind) == (&c.name, c.kind)));
                let both = some(both.map(|c| called(&c.name, c.kind)), 4);
                if !both.is_empty() {
                    places.push(Meeting { place: format!("{both} in {}", f.path), path: path(), merges: true });
                }
            }
        }
        if !places.is_empty() {
            found.push((other, places));
        }
    }
    Ok(found)
}

/// What this work has begun to call, and trunk has changed since its base. Such work merges without
/// a conflict and is broken all the same, which nobody sees where no check does.
pub fn outdated_calls(view: &View, w: &Workspace, trunk: Hash) -> Result<Vec<String>> {
    if w.base_tree == trunk {
        return Ok(vec![]);
    }
    let landed = footprint(view, &Workspace { id: WorkspaceId(0), tree: trunk, ..w.clone() })?;
    let mine = footprint(view, w)?;
    let mut found = vec![];
    for g in &landed.files {
        for c in g.changes.iter().filter(|c| matches!(c.kind, Kind::Function | Kind::Type) && matches!(c.change, What::Signature { .. } | What::Removed)) {
            let Some(place) = mine.calls(view, &g.path, c)? else { continue };
            let moved = landed.files.iter().find(|f| f.changes.iter().any(|new| new.name == c.name && matches!(new.change, What::Added { .. })));
            found.push(match moved.filter(|_| c.change == What::Removed) {
                Some(to) => format!("{place}: {} is in {} now, not in {}", called(&c.name, c.kind), to.path, g.path),
                None => format!("{place}: {c} ({})", g.path),
            });
        }
    }
    Ok(found)
}

/// Where the edits of two agents to one file don't merge, if so.
fn collision(view: &View, w: &Workspace, f: &Touched, other: &Workspace, g: &Touched) -> Result<Option<String>> {
    let (Some(mine), Some(theirs)) = (f.after, g.after) else { return Ok(None) };
    if mine == theirs {
        return Ok(None);
    }
    // Always in the same order, so that both sides get the same answer.
    let ((base_a, a), (base_b, b)) = if (w.base, w.id) < (other.base, other.id) { ((f.before, mine), (g.before, theirs)) } else { ((g.before, theirs), (f.before, mine)) };
    let hash = |f: FileRef| Some(f.hash);
    let place = view.project.versions.collisions.get(&f.path, &[base_a.and_then(hash), hash(a), base_b.and_then(hash), hash(b)], || {
        let options = Options { labels: None, syntax: Some(&knujia_code::Meaning) };
        let mut draft = Draft::new(view);
        let mut a = a;
        if base_a != base_b
            && let Some(newer) = base_b
        {
            // The older work gets what has landed since. If that already collides, it is about
            // trunk and not about the two.
            a = match merge_file(&draft, &f.path, base_a, a, newer, &options)? {
                FileMerge::Same(file) => file,
                FileMerge::Text(kind, merged) if merged.regions.is_empty() => FileRef { kind, hash: draft.put_blob(merged.text) },
                _ => return Ok(None),
            };
        }
        Ok(match merge_file(&draft, &f.path, base_b, a, b, &options)? {
            FileMerge::Same(_) => None,
            FileMerge::Binary => Some(f.path.clone()),
            FileMerge::Text(_, merged) => {
                let outline = knujia_code::outline(&f.path, &draft.blob(a.hash)?);
                let at = |line: usize| knujia_code::at(&outline, line).map_or_else(|| format!("line {line}"), |s| called(&s.name, s.kind));
                let mut places: Vec<String> = merged.regions.iter().map(|r| at(r.your_line)).collect();
                places.dedup();
                (!places.is_empty()).then(|| format!("{} in {}", some(places, 4), f.path))
            }
        })
    })?;
    Ok((*place).clone())
}

/// `true` only once for each of these.
pub fn first_time(tx: &Tx, w: WorkspaceId, other: WorkspaceId, what: &str) -> Result<bool> {
    Ok(tx.run("INSERT OR IGNORE INTO told (workspace, other, what) VALUES (?1, ?2, ?3)", (w, other, what))? > 0)
}

/// `T5 Faster saves: store() keeps what it has`
fn doing(view: &View, w: &Workspace) -> Result<String> {
    let note = short(w.note.lines().next().unwrap_or_default(), 100);
    let on = work::doing(view, w)?;
    Ok(if note.is_empty() { on } else { format!("{on}: {note}") })
}

/// This work has landed or was given up. What nobody has heard yet about it and other work, nobody
/// needs to hear: not that it is under way, and not who was in its way.
pub fn over(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run(
        "UPDATE receipts SET read = ?1 WHERE read IS NULL
           AND agent IN (SELECT agent FROM workspaces w WHERE id = ?3 OR state = 'active' AND EXISTS (SELECT 1 FROM told WHERE workspace = w.id AND other = ?3))
           AND (SELECT sender = '' AND (target LIKE ?2 || ' for W%' OR target LIKE 'W% for ' || ?2) FROM messages WHERE id = message)",
        (now(), w.to_string(), w),
    )?;
    Ok(())
}

/// From here on the workspace is other work. Whoever has met its agent there meets them for the first
/// time now, and both sides hear it.
pub fn begin_anew(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run("DELETE FROM told WHERE workspace = ?1 OR other = ?1 AND workspace IN (SELECT id FROM workspaces WHERE state = 'active')", (w,)).map(drop)
}

/// Whether this is with the hub as it is. Then it is for the others to get along with it.
fn is_handed_in(view: &View, w: &Workspace) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open' AND handed = ?2", (w.id, w.tree))?.is_some())
}

/// Edits came in. Tells both sides what they should know of each other, each thing once. It goes
/// into their inboxes and nowhere else, so nobody hears it in two places.
pub fn watch(ctx: &Ctx) -> Result<()> {
    let found = ctx.project.read(|view| {
        let Some(w) = work::current(view, &ctx.who.name)? else { return Ok(None) };
        let meetings = meetings(view, &w)?;
        Ok((!meetings.is_empty()).then_some((w, meetings)))
    })?;
    let Some((w, meetings)) = found else { return Ok(()) };
    ctx.project.write(|tx| {
        for (other, places) in &meetings {
            for (me, them) in [(&w, other), (other, &w)] {
                if is_handed_in(tx, me)? {
                    continue;
                }
                let is_new = |what: &str| first_time(tx, me.id, them.id, what);
                let mut news = vec![];
                let by_a_person = them.is_loose() && tx.is_person(&them.agent)?;
                for meeting in places {
                    if is_new(&meeting.key())? {
                        // A person's folder stays as it is until somebody does that.
                        let settle = if by_a_person && !meeting.merges { format!(". Only you can settle that: undo {} --at {}", meeting.path, them.agent) } else { String::new() };
                        news.push(meeting.in_words(&them.agent) + &settle);
                    }
                }
                if !news.is_empty() {
                    // Whoever knows that much needn't hear of the other's next function too.
                    is_new("")?;
                }
                // What the other one is on comes along if it is new. Only their first note is worth
                // a message of its own: many write another one with every save.
                let on = format!("{} is on {}", them.agent, doing(tx, them)?);
                let is_first_note = !them.note.is_empty() && is_new("note")?;
                if !them.is_loose() && (is_first_note || !news.is_empty()) && is_new(&format!("on {}", Hash::of(on.as_bytes()).short()))? {
                    news.push(on);
                }
                if !news.is_empty() {
                    talk::tell_about(tx, &[&me.agent], format!("{} for {}", them.id, me.id), &news.join(". "), None)?;
                }
            }
        }
        Ok(())
    })
}

// --- Around a task ---

/// Whether a path is this file, or lies in this directory.
pub fn is_in(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Others who work on these files, and what they do there. One line for each:
/// `ben edits store(), set() in src/work.rs, for T5 Faster saves: they skip what is there`
pub fn around(view: &View, who: &str, paths: &[String]) -> Result<Vec<String>> {
    let mut lines = vec![];
    let others = others(view, who, Some(paths))?;
    for w in others.iter().take(5) {
        let print = footprint(view, w)?;
        let files = print.files.iter().filter(|f| paths.iter().any(|path| is_in(&f.path, path) || f.was.as_ref().is_some_and(|was| is_in(was, path))));
        let edits: Vec<String> = files.take(3).map(Touched::in_words).collect();
        lines.push(format!("{} edits {}, for {}", w.agent, edits.join("; "), doing(view, w)?));
    }
    let more = others.len().saturating_sub(5);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_who_edit_the_same_hundred_thousand_files_find_each_other_at_once() {
        let print = || {
            Footprint::new((100_000..200_000).map(|i| Touched { path: format!("src/new/{i}.rs"), was: (i % 2 == 0).then(|| format!("src/old/{i}.rs")), before: None, after: None, changes: vec![], uses: Arc::default() }).collect())
        };
        let (mine, theirs) = (print(), print());
        let started = std::time::Instant::now();
        for f in &mine.files {
            assert_eq!(theirs.file(&f.path).unwrap().path, f.path);
            assert!(f.was.as_ref().is_none_or(|was| theirs.file(was).unwrap().path == f.path));
        }
        assert!(!theirs.has("src/old/100001.rs"));
        // It takes a hundredth of that. Comparing each with each takes minutes.
        assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    }
}
