//! Who is working where, and who is in whose way. Two agents who change the same function, or whose
//! edits don't merge, both hear of it once, before either of them lands. That one calls what the
//! other is changing isn't said until it is on trunk: in the trials nobody ever did anything about it.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::edits::{Edit, between};
use crate::show::users::{Used, family, is_import};
use crate::versions::last;
use crate::{called, taken, talk, work};
use knujia_code::{Change as What, File, Kind, SymbolChange};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Options, has_markers, merge_file};
use knujia_core::objects::{Draft, FileRef, Source, portion};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;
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
    readable: bool,
    pub changes: Vec<SymbolChange>,
}

/// Work with more files than this moves things around. Function by function it says nothing.
const MANY: usize = 300;

/// Whether it says something function by function. The marks of a collision would be functions, too.
fn is_code(view: &View, e: &Edit) -> Result<bool> {
    for file in [e.before, e.after].into_iter().flatten() {
        if !knujia_code::will_read(&e.path, view.size(file.hash)?) {
            return Ok(false);
        }
    }
    Ok(!has_markers(&view.content(e.after.map(|f| f.hash))?))
}

pub fn footprint(view: &View, w: &Workspace) -> Result<Arc<Footprint>> {
    view.project.versions.footprints.get("", &[Some(w.base_tree), Some(w.tree)], || {
        let edits = between(view, w.base_tree, w.tree, |_| true)?;
        let few = edits.len() <= MANY;
        let mut readable = vec![false; edits.len()];
        if few {
            let mut wanted = vec![];
            for (i, e) in edits.iter().enumerate() {
                if is_code(view, e)? {
                    readable[i] = true;
                    wanted.extend(e.before.map(|f| (e.path.as_str(), f.hash)));
                    wanted.extend(e.after.map(|f| (e.path.as_str(), f.hash)));
                }
            }
            view.warm_files(wanted)?;
        }
        let files = edits.into_iter().zip(readable).map(|(Edit { path, from: was, before, after }, readable)| {
            let changes = if readable { view.readable_changes(&path, before.map(|f| f.hash), after.map(|f| f.hash))? } else { vec![] };
            Ok(Touched { path, was, before, after, readable, changes })
        });
        Ok(Footprint::new(files.collect::<Result<_>>()?))
    })
}

/// Short edit summaries for `show`: parses only the first `max` files per uncached workspace, in one parallel batch.
pub fn glance_edits(view: &View, workspaces: &[&Workspace], max: usize) -> Result<Vec<String>> {
    let key = max.to_string();
    let mut out = vec![String::new(); workspaces.len()];
    let mut todo = vec![];
    for (i, w) in workspaces.iter().enumerate() {
        let trees = [Some(w.base_tree), Some(w.tree)];
        if let Some(cached) = view.project.versions.glances.peek(&key, &trees) {
            out[i] = (*cached).clone();
            continue;
        }
        if let Some(fp) = view.project.versions.footprints.peek("", &trees) {
            out[i] = fp.in_words(max);
            continue;
        }
        let edits = between(view, w.base_tree, w.tree, |_| true)?;
        let (few, more) = (edits.len() <= MANY, edits.len().saturating_sub(max));
        let shown: Vec<(bool, Edit)> = edits.into_iter().take(max).map(|e| Ok((few && is_code(view, &e)?, e))).collect::<Result<_>>()?;
        todo.push((i, trees, shown, more));
    }
    view.warm_files(todo.iter().flat_map(|(_, _, shown, _)| shown).filter(|(ok, _)| *ok).flat_map(|(_, e)| e.before.into_iter().chain(e.after).map(|f| (e.path.as_str(), f.hash))))?;
    for (i, trees, shown, more) in todo {
        let list: Vec<String> = shown.into_iter().map(|(ok, e)| Ok(file_in_words(&e.path, &if ok { view.readable_changes(&e.path, e.before.map(|f| f.hash), e.after.map(|f| f.hash))? } else { vec![] }))).collect::<Result<_>>()?;
        let text = if more > 0 { format!("{}; and {more} more files", list.join("; ")) } else { list.join("; ") };
        view.project.versions.glances.insert(&key, &trees, text.clone());
        out[i] = text;
    }
    Ok(out)
}

fn file_in_words(path: &str, changes: &[SymbolChange]) -> String {
    if changes.is_empty() { path.to_string() } else { format!("{} in {path}", some(changes.iter().map(|c| called(&c.name, c.kind)), 4)) }
}

impl Touched {
    /// `store(), set() in src/work.rs`
    fn in_words(&self) -> String {
        file_in_words(&self.path, &self.changes)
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

/// What some work has begun to call. A landing can change thousands of names, so each file is read
/// once and not for each of them.
pub struct Calls<'a> {
    view: &'a View<'a>,
    pub work: &'a Footprint,
    files: Vec<(&'a Touched, Hash, Arc<File>)>,
    /// Of those files that were looked into, by their place in `files`.
    texts: RefCell<HashMap<usize, Rc<Text>>>,
}

struct Text {
    text: String,
    lines: Vec<Range<usize>>,
    /// The lines that this work has written.
    new: Vec<RangeInclusive<usize>>,
    /// What it says anywhere: words, and the parts of longer ones.
    words: HashSet<Vec<u8>>,
    /// What it has of its own.
    own: HashSet<String>,
}

impl<'a> Calls<'a> {
    pub fn of(view: &'a View<'a>, work: &'a Footprint) -> Result<Calls<'a>> {
        let readable: Vec<_> = work.files.iter().filter(|f| f.readable).filter_map(|f| Some((f, f.after?.hash))).collect();
        // They all stay in memory, and nobody writes more than a portion by hand.
        let readable = portion(&readable, |(_, hash)| view.size(*hash))?;
        let files = readable.iter().map(|&(f, hash)| Ok((f, hash, view.file(&f.path, Some(hash))?))).collect::<Result<_>>()?;
        Ok(Calls { view, work, files, texts: RefCell::default() })
    }

    fn text(&self, i: usize) -> Result<Rc<Text>> {
        if let Some(text) = self.texts.borrow().get(&i) {
            return Ok(text.clone());
        }
        let (f, hash, file) = &self.files[i];
        let blob = self.view.blob(*hash)?;
        let text = String::from_utf8_lossy(&blob).into_owned();
        let mut lines = vec![];
        for line in text.split_inclusive('\n') {
            let at = lines.last().map_or(0, |last: &Range<usize>| last.end);
            lines.push(at..at + line.len());
        }
        let text = Rc::new(Text {
            text,
            lines,
            new: self.view.new_lines(f.before.map(|b| b.hash), *hash)?,
            words: mentioned(&blob).map(<[u8]>::to_vec).collect(),
            own: file.outline.iter().map(|s| last(&s.name).to_string()).collect(),
        });
        self.texts.borrow_mut().insert(i, text.clone());
        Ok(text)
    }

    /// Where it has begun to call something that is defined in `path`. A false alarm costs more than
    /// a missing one, so a file that has something of its own with that name doesn't count. What is
    /// private can only be meant next to its file and below.
    pub fn find(&self, path: &str, c: &SymbolChange) -> Result<Option<String>> {
        let used = Used { path, kind: c.kind, whole: &c.name, name: last(&c.name), is_only: false };
        let home = &path[..path.rfind('/').map_or(0, |at| at + 1)];
        for (i, (f, _, file)) in self.files.iter().enumerate().filter(|(_, (f, ..))| c.public || f.path.starts_with(home)) {
            let Some(uses) = file.uses.get(used.name) else { continue };
            let is_elsewhere = f.path != path;
            if is_elsewhere && family(&f.path) != family(path) {
                continue;
            }
            let t = self.text(i)?;
            if is_elsewhere && (!owner(path, &c.name).is_some_and(|owner| t.words.contains(owner.as_bytes())) || t.own.contains(used.name) || used.is_variable_in(&t.text)) {
                continue;
            }
            let is_new = |at: &&usize| t.new.get(t.new.partition_point(|new| new.end() < *at)).is_some_and(|new| new.contains(*at));
            let is_meant = |at: &&usize| {
                let line = t.lines.get(**at - 1).map(|line| t.text[line.clone()].trim_end_matches(['\n', '\r']));
                line.is_some_and(|line| is_import(line) || used.is_on(line, &f.path, &t.text))
            };
            if let Some(at) = uses.iter().filter(is_new).take(20).find(is_meant) {
                return Ok(Some(format!("{}:{at}", f.path)));
            }
        }
        Ok(None)
    }
}

pub fn called(name: &str, kind: Kind) -> String {
    if kind == Kind::Function { format!("{name}()") } else { name.into() }
}

/// Whether the file `user`, which uses some name, can mean the one that is defined in `path`. There
/// are many functions called `new`, so it also has to mention the type, or the file: `near` for
/// `hub/src/near.rs`, `code` for `code/src/lib.rs`.
pub fn refers(user: &str, text: &[u8], path: &str, name: &str) -> bool {
    family(user) == family(path) && owner(path, name).is_some_and(|owner| mentioned(text).any(|word| word == owner.as_bytes()))
}

fn owner<'a>(path: &'a str, name: &'a str) -> Option<&'a str> {
    const SAY_NOTHING: [&str; 7] = ["src", "lib", "mod", "index", "main", "init", "__init__"];
    name.rsplit("::").nth(1).or_else(|| path.rsplit('/').map(|part| part.split('.').next().unwrap_or_default()).find(|part| !part.is_empty() && !SAY_NOTHING.contains(part)))
}

/// The words of a text, and the parts of those with a line in them.
fn mentioned(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let is_line = |c: &u8| *c == b'_' || *c == b'-';
    let words = text.split(move |c| !(c.is_ascii_alphanumeric() || is_line(c) || !c.is_ascii())).filter(|word| !word.is_empty());
    words.flat_map(move |word| std::iter::once(word).chain(word.split(is_line).filter(|part| part.len() < word.len())))
}

/// What stands on these lines: functions, and types only where nothing smaller is meant.
pub fn names_at(view: &View, path: &str, version: Hash, (first, end): (usize, usize)) -> Result<BTreeSet<String>> {
    // The hub may never have seen the version that was read.
    if !view.has(version, false)? {
        return Ok(BTreeSet::new());
    }
    let file = view.file(path, Some(version))?;
    let outline = &file.outline;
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
    /// The other one has it from here, and needn't hear of it.
    is_known: bool,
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
        let (taken, given) = (taken::had(view, &other, &w.agent)?, taken::had(view, w, &other.agent)?);
        let mut places = vec![];
        for f in &mine.files {
            let Some(g) = theirs.file(&f.path).or_else(|| theirs.file(f.was.as_deref()?)).filter(|g| !taken.contains(&taken::has(&g.path, g.after))) else { continue };
            let is_known = given.contains(&taken::has(&f.path, f.after));
            let mut meet = |place, merges| places.push(Meeting { path: f.path.clone(), place, merges, is_known });
            if f.after.is_some() != g.after.is_some() {
                meet(format!("one of you deletes {}", f.path), false);
            } else if let Some(place) = collision(view, w, f, &other, g)? {
                meet(place, false);
            } else {
                let both = f.changes.iter().filter(|c| c.kind == Kind::Function && g.changes.iter().any(|d| (&d.name, d.kind) == (&c.name, c.kind)));
                let both = some(both.map(|c| called(&c.name, c.kind)), 4);
                if !both.is_empty() {
                    meet(format!("{both} in {}", f.path), true);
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
    let calls = Calls::of(view, &mine)?;
    let mut new: HashMap<&str, &str> = HashMap::new();
    for (path, c) in landed.files.iter().flat_map(|f| f.changes.iter().map(|c| (&f.path, c))) {
        if matches!(c.change, What::Added { .. }) {
            new.entry(&c.name).or_insert(path);
        }
    }
    let (mut found, mut more, mut from) = (vec![], 0, BTreeSet::new());
    for g in &landed.files {
        for c in g.changes.iter().filter(|c| matches!(c.kind, Kind::Function | Kind::Type) && matches!(c.change, What::Signature { .. } | What::Removed)) {
            let Some(place) = calls.find(&g.path, c)? else { continue };
            if found.len() == ENOUGH {
                more += 1;
                from.insert(&g.path);
                continue;
            }
            found.push(match new.get(c.name.as_str()).filter(|_| c.change == What::Removed) {
                Some(to) => format!("{place}: {} is in {to} now, not in {}", called(&c.name, c.kind), g.path),
                None => format!("{place}: {c} ({})", g.path),
            });
        }
    }
    if more > 0 {
        found.push(format!("and {more} more from {}", some(from, 4)));
    }
    Ok(found)
}

/// Whoever has more to repair than this looks at the whole file.
const ENOUGH: usize = 12;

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
            FileMerge::Text(_, merged) if merged.regions.is_empty() => None,
            FileMerge::Text(_, merged) => {
                let file = view.project.versions.read(&f.path, a.hash, &draft.blob(a.hash)?);
                let at = |line: usize| knujia_code::at(&file.outline, line).map_or_else(|| format!("line {line}"), |s| called(&s.name, s.kind));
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
/// time now, and both sides hear it. What they have of each other they still have.
pub fn begin_anew(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run("DELETE FROM told WHERE what NOT LIKE 'has %' AND (workspace = ?1 OR other = ?1 AND workspace IN (SELECT id FROM workspaces WHERE state = 'active'))", (w,)).map(drop)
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
                for meeting in places.iter().filter(|meeting| me.id == w.id || !meeting.is_known) {
                    if is_new(&meeting.key())? {
                        // A person's folder stays as it is until somebody does that.
                        let settle = if by_a_person && !meeting.merges { format!(". Only you can settle that: undo {} --at {}", meeting.path, them.id) } else { String::new() };
                        news.push(meeting.in_words(&them.agent) + &settle);
                    }
                }
                if !news.is_empty() {
                    // Whoever knows that much needn't hear of the other's next function too.
                    is_new("")?;
                }
                // What the other one is on comes along if it is new. Only their first note is worth
                // a message of its own: many write another one with every save.
                let on = format!("{} is on {}", called::with_kind(tx, &them.agent)?, doing(tx, them)?);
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
/// `Kiwi (opus) edits store(), set() in src/work.rs, for T5 Faster saves: they skip what is there`
pub fn around(view: &View, who: &str, paths: &[String]) -> Result<Vec<String>> {
    let mut lines = vec![];
    let others = others(view, who, Some(paths))?;
    for w in others.iter().take(5) {
        let (print, taken) = (footprint(view, w)?, taken::had(view, w, who)?);
        let files = print.files.iter().filter(|f| paths.iter().any(|path| is_in(&f.path, path) || f.was.as_ref().is_some_and(|was| is_in(was, path)))).filter(|f| !taken.contains(&taken::has(&f.path, f.after)));
        let edits: Vec<String> = files.take(3).map(Touched::in_words).collect();
        if edits.is_empty() {
            continue;
        }
        lines.push(format!("{} edits {}, for {}", called::with_kind(view, &w.agent)?, edits.join("; "), doing(view, w)?));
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
            Footprint::new((100_000..200_000).map(|i| Touched { path: format!("src/new/{i}.rs"), was: (i % 2 == 0).then(|| format!("src/old/{i}.rs")), before: None, after: None, readable: false, changes: vec![] }).collect())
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
