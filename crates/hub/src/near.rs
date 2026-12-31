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
use knujia_core::merge::{FileMerge, Options, merge_file};
use knujia_core::objects::{Draft, FileRef, Source};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// What some work changes, and what it has begun to call.
pub struct Footprint {
    pub files: Vec<Touched>,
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
            let mut changes = if few { view.changes_between(&path, hashes.0, hashes.1)? } else { vec![] };
            // Half of an edit can't be read, and then functions seem to be gone that are still there.
            if changes.iter().any(|c| c.change == What::Removed) && view.is_broken(&path, hashes.0, hashes.1)? {
                changes.retain(|c| c.change != What::Removed);
            }
            let uses = if few && after.is_some() { view.new_uses(&path, hashes.0, hashes.1)? } else { Arc::default() };
            Ok(Touched { path, was, before, after, changes, uses })
        });
        Ok(Footprint { files: files.collect::<Result<_>>()? })
    })
}

impl Touched {
    /// `store(), set() in src/work.rs`
    fn in_words(&self) -> String {
        if self.changes.is_empty() { self.path.clone() } else { format!("{} in {}", some(self.changes.iter().map(|c| called(&c.name, c.kind)), 4), self.path) }
    }
}

impl Footprint {
    fn file(&self, path: &str) -> Option<&Touched> {
        self.files.iter().find(|f| f.path == path || f.was.as_deref() == Some(path))
    }

    pub fn has(&self, path: &str) -> bool {
        self.file(path).is_some()
    }

    pub fn edits(&self, path: &str, name: &str) -> bool {
        self.file(path).is_some_and(|f| f.changes.iter().any(|c| c.name == name && !matches!(c.change, What::Added { .. })))
    }

    /// Where it has begun to call something that is defined in `path`. A false alarm costs more than
    /// a missing one, so a file that has something of its own with that name doesn't count.
    pub fn calls(&self, view: &View, path: &str, c: &SymbolChange) -> Result<Option<String>> {
        let used = Used { path, kind: c.kind, whole: &c.name, name: last(&c.name), is_only: false };
        for f in &self.files {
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
        let more = self.files.len().saturating_sub(max);
        let list = self.files.iter().take(max).map(Touched::in_words).collect::<Vec<_>>().join("; ");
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

/// The work of everybody else who is here.
fn others(view: &View, who: &str) -> Result<Vec<Workspace>> {
    let mut all: Vec<Workspace> = view.all("WHERE state = 'active' AND review IS NULL AND agent <> ?1 ORDER BY id", (who,))?;
    all.retain(|w| view.project.is_here(&w.agent));
    Ok(all)
}

// --- Who is in whose way ---

/// Something that two agents should know of each other.
struct Meeting {
    other: Workspace,
    facts: Vec<Fact>,
}

/// The same fact, as each side has to hear it. The keys say when it is another one: nothing for
/// "you are at the same place", which is said once however many places there are.
struct Fact {
    key: String,
    to_me: String,
    to_them: String,
}

/// Whoever is settling a conflict has both versions in their files, which says nothing about what
/// they will do.
fn is_readable(w: &Workspace) -> bool {
    w.has_edits() && !w.conflicts.iter().any(|c| c.marked)
}

fn meetings(view: &View, w: &Workspace) -> Result<Vec<Meeting>> {
    if w.review.is_some() || !is_readable(w) {
        return Ok(vec![]);
    }
    let mine = footprint(view, w)?;
    let mut found = vec![];
    for other in others(view, &w.agent)?.into_iter().filter(is_readable) {
        let theirs = footprint(view, &other)?;
        let mut facts = vec![];
        for f in &mine.files {
            let Some(g) = theirs.file(&f.path).or_else(|| theirs.file(f.was.as_deref()?)) else { continue };
            if f.after.is_some() != g.after.is_some() {
                let keeps = |who: &str| format!("{who} is changing {}, which you delete", f.path);
                let deletes = |who: &str| format!("{who} deletes {}, which you are changing", f.path);
                let (to_me, to_them) = if f.after.is_none() { (keeps(&other.agent), deletes(&w.agent)) } else { (deletes(&other.agent), keeps(&w.agent)) };
                facts.push(Fact { key: format!("lines {}", f.path), to_me, to_them });
                continue;
            }
            if let Some(place) = collision(view, w, f, &other, g)? {
                let say = |who: &str| format!("Your edits and those of {who} don't merge: {place}");
                facts.push(Fact { key: format!("lines {}", f.path), to_me: say(&other.agent), to_them: say(&w.agent) });
                continue;
            }
            let same = f.changes.iter().filter(|c| c.kind == Kind::Function && g.changes.iter().any(|d| d.name == c.name && d.kind == c.kind));
            let same = some(same.map(|c| called(&c.name, c.kind)), 4);
            if !same.is_empty() {
                let say = |who: &str| format!("{who} is changing {same} in {} too", f.path);
                facts.push(Fact { key: String::new(), to_me: say(&other.agent), to_them: say(&w.agent) });
            }
        }
        if !facts.is_empty() {
            found.push(Meeting { other, facts });
        }
    }
    Ok(found)
}

/// What one changes, in which file, and where the other has begun to call it.
fn calls<'a>(view: &View, changer: &'a Footprint, caller: &Footprint) -> Result<Vec<(&'a str, &'a SymbolChange, String)>> {
    let mut found = vec![];
    for g in &changer.files {
        for c in g.changes.iter().filter(|c| matches!(c.kind, Kind::Function | Kind::Type) && matches!(c.change, What::Signature { .. } | What::Removed)) {
            if let Some(place) = caller.calls(view, &g.path, c)? {
                found.push((&*g.path, c, place));
            }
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
    let moved = |c: &SymbolChange| landed.files.iter().find(|f| f.changes.iter().any(|new| new.name == c.name && matches!(new.change, What::Added { .. })));
    let line = |(path, c, place): (&str, &SymbolChange, String)| match moved(c).filter(|_| c.change == What::Removed) {
        Some(to) => format!("{place}: {} is in {} now, not in {path}", called(&c.name, c.kind), to.path),
        None => format!("{place}: {c} ({path})"),
    };
    Ok(calls(view, &landed, &*footprint(view, w)?)?.into_iter().map(line).collect())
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

/// What is news of a meeting for one of the two.
fn news<'a>(tx: &Tx, w: WorkspaceId, other: WorkspaceId, facts: &'a [Fact], side: fn(&Fact) -> &str) -> Result<Vec<&'a str>> {
    let mut news = vec![];
    for fact in facts {
        if first_time(tx, w, other, &fact.key)? {
            news.push(side(fact));
        }
    }
    if !news.is_empty() {
        // Whoever knows that much needn't hear of the other's next function in the same file.
        first_time(tx, w, other, "")?;
    }
    Ok(news)
}

/// `T5 Faster saves: store() keeps what it has`
fn doing(view: &View, w: &Workspace) -> Result<String> {
    let note = short(w.note.lines().next().unwrap_or_default(), 160);
    let on = work::doing(view, w)?;
    Ok(if note.is_empty() { on } else { format!("{on}: {note}") })
}

/// Tells the agent of some work about other work that is under way.
fn tell(tx: &Tx, me: &Workspace, other: &Workspace, text: &str) -> Result<()> {
    let id = talk::tell(tx, "", &[&me.agent], text, None)?;
    tx.run("UPDATE messages SET target = ?1 WHERE id = ?2", (format!("{} for {}", other.id, me.id), id))?;
    Ok(())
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

/// Whether this is with the hub as it is. Then it is for the others to get along with it.
fn is_handed_in(view: &View, w: &Workspace) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open' AND handed = ?2", (w.id, w.tree))?.is_some())
}

/// Edits came in. Tells both sides what they should know of each other, each thing once. It goes
/// into their inboxes and nowhere else, so nobody hears it in two places.
pub fn watch(ctx: &Ctx) -> Result<()> {
    let (w, meetings) = ctx.project.read(|view| {
        let Some(w) = work::current(view, &ctx.who.name)? else { return Ok((None, vec![])) };
        let meetings = meetings(view, &w)?;
        Ok((Some(w), meetings))
    })?;
    let Some(w) = w.filter(|_| !meetings.is_empty()) else { return Ok(()) };
    ctx.project.write(|tx| {
        for Meeting { other, facts } in &meetings {
            let sides: [(&Workspace, &Workspace, fn(&Fact) -> &str); 2] = [(&w, other, |f| &f.to_me), (other, &w, |f| &f.to_them)];
            for (me, them, side) in sides {
                if is_handed_in(tx, me)? {
                    continue;
                }
                let mut news = news(tx, me.id, them.id, facts, side)?;
                // What the other one is on comes along if it is new. Only their first note is worth
                // a message of its own: many write another one with every save.
                let on = format!("{} is on {}", them.agent, doing(tx, them)?);
                let is_first_note = !them.note.is_empty() && first_time(tx, me.id, them.id, "note")?;
                if (is_first_note || !news.is_empty()) && first_time(tx, me.id, them.id, &format!("on {}", Hash::of(on.as_bytes()).short()))? {
                    news.push(&on);
                }
                if !news.is_empty() {
                    tell(tx, me, them, &news.join(". "))?;
                }
            }
        }
        Ok(())
    })
}

// --- Around a task ---

/// `ben edits store(), set() in src/work.rs, for T5 Faster saves: they skip what is there`
fn at_work(view: &View, w: &Workspace, files: &[&Touched]) -> Result<String> {
    let edits = files.iter().take(3).map(|f| f.in_words()).collect::<Vec<_>>().join("; ");
    let doing = doing(view, w)?;
    Ok(if edits.is_empty() { format!("{} is on {doing}", w.agent) } else { format!("{} edits {edits}, for {doing}", w.agent) })
}

/// Which files others are editing.
pub type Crowd = BTreeMap<String, BTreeSet<WorkspaceId>>;

pub fn crowd(view: &View, who: &str) -> Result<Crowd> {
    let rows: Vec<(String, WorkspaceId)> = view.rows(
        "SELECT p.path, e.workspace FROM edits e JOIN paths p ON p.id = e.path JOIN workspaces w ON w.id = e.workspace
         WHERE w.state = 'active' AND w.review IS NULL AND w.agent <> ?1",
        (who,),
    )?;
    let mut crowd = Crowd::new();
    for (path, w) in rows {
        crowd.entry(path).or_default().insert(w);
    }
    Ok(crowd)
}

/// Who of them edits these files, or something in these directories.
pub fn who_is_at(crowd: &Crowd, paths: &[String]) -> BTreeSet<WorkspaceId> {
    let mut there = BTreeSet::new();
    for path in paths {
        let below = format!("{path}/");
        there.extend(crowd.get(path).into_iter().flatten());
        there.extend(crowd.range(below.clone()..).take_while(|(p, _)| p.starts_with(&below)).flat_map(|(_, w)| w));
    }
    there
}

/// Others who work on these files, and what they do there. One line for each.
pub fn around(view: &View, who: &str, paths: &[String]) -> Result<Vec<String>> {
    let mut lines = vec![];
    for id in who_is_at(&crowd(view, who)?, paths) {
        let w = view.workspace(id)?;
        if !view.project.is_here(&w.agent) {
            continue;
        }
        let print = footprint(view, &w)?;
        let files: Vec<&Touched> = print.files.iter().filter(|f| paths.iter().any(|p| f.path == *p || f.path.strip_prefix(p.as_str()).is_some_and(|rest| rest.starts_with('/')))).collect();
        lines.push(at_work(view, &w, &files)?);
    }
    let more = lines.len().saturating_sub(5);
    lines.truncate(5);
    if more > 0 {
        lines.push(format!("and {more} more"));
    }
    Ok(lines)
}
