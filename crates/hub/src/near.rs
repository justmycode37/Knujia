//! Who is working where, and who is in whose way. Two agents who change the same function, or one
//! who calls what the other changes, both hear of it once, before either of them lands.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::versions::last;
use crate::{mind, names, talk, work};
use knujia_code::{Change as What, Kind, SymbolChange};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Options, merge_file, renames};
use knujia_core::objects::{Delta, Draft, FileRef, Source, diff_trees, find};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::wire::Read;
use knujia_core::{Hash, Result};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    changes: Vec<SymbolChange>,
    uses: Arc<HashMap<String, usize>>,
}

/// The footprints of active work, each for a certain base and state.
#[derive(Default)]
pub struct Footprints(Mutex<HashMap<WorkspaceId, (Hash, Hash, Arc<Footprint>)>>);

/// Work with more files than this moves things around. Function by function it says nothing.
const MANY: usize = 300;

pub fn footprint(view: &View, w: &Workspace) -> Result<Arc<Footprint>> {
    if let Some((base, tree, known)) = view.project.near.0.lock().get(&w.id)
        && (*base, *tree) == (w.base_tree, w.tree)
    {
        return Ok(known.clone());
    }
    let deltas = diff_trees(view, w.base_tree, w.tree)?;
    let few = deltas.len() <= MANY;
    let moved = renames(view, &deltas)?;
    let gone: HashSet<&str> = moved.iter().map(|(old, _)| &*old.path).collect();
    let was: HashMap<&str, &Delta> = moved.iter().map(|(old, new)| (&*new.path, *old)).collect();
    let files = deltas.iter().filter(|d| !gone.contains(&*d.path)).map(|d| {
        let old = was.get(&*d.path);
        let (before, after) = (old.map_or(d.before, |old| old.before), d.after);
        let hash = |file: Option<FileRef>| file.map(|f| f.hash);
        Ok(Touched {
            path: d.path.clone(),
            was: old.map(|old| old.path.clone()),
            changes: if few { view.changes_between(&d.path, hash(before), hash(after))? } else { vec![] },
            uses: if few && after.is_some() { view.new_uses(&d.path, hash(before), hash(after))? } else { Arc::default() },
            before,
            after,
        })
    });
    let footprint = Arc::new(Footprint { files: files.collect::<Result<_>>()? });
    // Id 0 is work that hasn't begun.
    if w.id.0 != 0 {
        view.project.near.0.lock().insert(w.id, (w.base_tree, w.tree, footprint.clone()));
    }
    Ok(footprint)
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

    /// Where it has begun to call something that is defined in `path`.
    pub fn calls(&self, view: &View, path: &str, name: &str) -> Result<Option<String>> {
        for f in &self.files {
            if let (Some(line), Some(after)) = (f.uses.get(last(name)), f.after)
                && (f.path == path || refers(&view.blob(after.hash)?, path, name))
            {
                return Ok(Some(format!("{}:{line}", f.path)));
            }
        }
        Ok(None)
    }

    /// `store(), set() in src/work.rs; src/a.txt`
    pub fn in_words(&self, max: usize) -> String {
        let file = |f: &Touched| match f.changes.is_empty() {
            true => f.path.clone(),
            false => format!("{} in {}", some(f.changes.iter().map(|c| called(&c.name, c.kind)), 4), f.path),
        };
        let more = self.files.len().saturating_sub(max);
        let list = self.files.iter().take(max).map(file).collect::<Vec<_>>().join("; ");
        if more > 0 { format!("{list}; and {more} more files") } else { list }
    }
}

pub fn called(name: &str, kind: Kind) -> String {
    if kind == Kind::Function { format!("{name}()") } else { name.into() }
}

/// Whether a file that uses some name can mean the one that is defined in `path`. There are many
/// functions called `new`, so it also has to mention the type, or the file: `near` for
/// `hub/src/near.rs`, `code` for `code/src/lib.rs`.
pub fn refers(text: &[u8], path: &str, name: &str) -> bool {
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

/// The same fact, as each side has to hear it. `key` says when it is another one: nothing for "you
/// are at the same place", which is said once however many places there are.
struct Fact {
    key: String,
    to_me: String,
    to_them: String,
}

fn meetings(view: &View, w: &Workspace) -> Result<Vec<Meeting>> {
    if w.review.is_some() || !w.has_edits() {
        return Ok(vec![]);
    }
    let mine = footprint(view, w)?;
    let mut found = vec![];
    for other in others(view, &w.agent)?.into_iter().filter(Workspace::has_edits) {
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
        facts.extend(broken_calls(view, &theirs, &mine, &other.agent, &w.agent)?);
        facts.extend(broken_calls(view, &mine, &theirs, &w.agent, &other.agent)?.into_iter().map(|f| Fact { key: f.key, to_me: f.to_them, to_them: f.to_me }));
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
            if let Some(place) = caller.calls(view, &g.path, &c.name)? {
                found.push((&*g.path, c, place));
            }
        }
    }
    Ok(found)
}

/// `to_me` is for the one who calls.
fn broken_calls(view: &View, changer: &Footprint, caller: &Footprint, changer_name: &str, caller_name: &str) -> Result<Vec<Fact>> {
    let fact = |(path, c, place): (&str, &SymbolChange, String)| Fact {
        key: format!("calls {}", c.name),
        to_me: format!("{changer_name} is changing what you use in {place}, not landed yet: {c} ({path})"),
        to_them: format!("{caller_name} has begun to use {} as it was, in {place}", called(&c.name, c.kind)),
    };
    Ok(calls(view, changer, caller)?.into_iter().map(fact).collect())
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
fn news<'a>(tx: &Tx, w: WorkspaceId, other: WorkspaceId, facts: impl Iterator<Item = (&'a str, &'a str)>) -> Result<Vec<&'a str>> {
    let mut news = vec![];
    for (key, text) in facts {
        if first_time(tx, w, other, key)? {
            news.push(text);
        }
    }
    if !news.is_empty() {
        // Whoever knows that much needn't hear of the other's next function in the same file.
        first_time(tx, w, other, "")?;
    }
    Ok(news)
}

/// `ben is on T5 Faster saves: store() keeps what it has`
fn doing(view: &View, w: &Workspace) -> Result<String> {
    let task = w.task.map(|id| view.task(id)).transpose()?;
    let on = task.map_or_else(|| "edits without a task".into(), |t| format!("{} {}", t.id, short(&t.title, 80)));
    let note = short(w.note.lines().next().unwrap_or_default(), 160);
    Ok(if note.is_empty() { on } else { format!("{on}: {note}") })
}

/// Tells an agent about work that is under way.
fn tell(tx: &Tx, who: &str, about: &Workspace, text: &str) -> Result<()> {
    let id = talk::tell(tx, "", &[who], text, None)?;
    tx.run("UPDATE messages SET target = ?1 WHERE id = ?2", (about.id.to_string(), id))?;
    Ok(())
}

/// This work has landed or was given up. Whoever hasn't heard yet that it is under way never will.
pub fn over(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run("UPDATE receipts SET read = ?1 WHERE read IS NULL AND (SELECT sender = '' AND target = ?2 FROM messages WHERE id = message)", (now(), w.to_string()))?;
    Ok(())
}

/// Edits came in. Tells both sides what they should know of each other, each thing once.
pub fn watch(ctx: &Ctx) -> Result<()> {
    meet(ctx, false).map(drop)
}

/// The same, and says all of it again to whoever asks for it with a save.
pub fn collisions(ctx: &Ctx) -> Result<Vec<String>> {
    meet(ctx, true)
}

fn meet(ctx: &Ctx, asked: bool) -> Result<Vec<String>> {
    let (w, meetings) = ctx.project.read(|view| {
        let Some(w) = work::current(view, &ctx.who.name)? else { return Ok((None, vec![])) };
        let meetings = meetings(view, &w)?;
        Ok((Some(w), meetings))
    })?;
    let Some(w) = w.filter(|_| !meetings.is_empty()) else { return Ok(vec![]) };
    ctx.project.write(|tx| {
        let mut all = vec![];
        for Meeting { other, facts } in &meetings {
            let mine = news(tx, w.id, other.id, facts.iter().map(|f| (f.key.as_str(), f.to_me.as_str())))?;
            let theirs = news(tx, other.id, w.id, facts.iter().map(|f| (f.key.as_str(), f.to_them.as_str())))?;
            if asked {
                all.push(format!("{}. {} is on {}", facts.iter().map(|f| f.to_me.as_str()).collect::<Vec<_>>().join(". "), other.agent, doing(tx, other)?));
            } else if !mine.is_empty() {
                tell(tx, &ctx.who.name, other, &format!("{}. {} is on {}", mine.join(". "), other.agent, doing(tx, other)?))?;
            }
            if !theirs.is_empty() {
                tell(tx, &other.agent, &w, &format!("{}. {} is on {}", theirs.join(". "), w.agent, doing(tx, &w)?))?;
            }
        }
        Ok(all)
    })
}

/// An agent is about to edit something, such as `src/a.rs:40-60`: is somebody else at it?
pub fn before(ctx: &Ctx, about: &str) -> Result<()> {
    let Some((path, lines)) = about.rsplit_once(':') else { return Ok(()) };
    let Some(lines) = lines.split_once('-').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))) else { return Ok(()) };
    let who = &ctx.who.name;
    let found = ctx.project.read(|view| {
        let Some(w) = work::current(view, who)? else { return Ok(None) };
        let Some(file) = find(view, w.tree, path)? else { return Ok(None) };
        let names = names_at(view, path, file.hash, (lines.0 as usize, lines.1 as usize))?;
        let mut there = vec![];
        for other in others(view, who)?.into_iter().filter(Workspace::has_edits) {
            let theirs = footprint(view, &other)?;
            let same = theirs.file(path).map(|f| f.changes.iter().filter(|c| c.kind == Kind::Function && names.contains(&c.name)).map(|c| called(&c.name, c.kind)).collect::<Vec<_>>());
            if let Some(same) = same.filter(|same| !same.is_empty()) {
                there.push((other, same));
            }
        }
        Ok(Some((w, file.hash, there)))
    })?;
    let Some((w, hash, there)) = found else { return Ok(()) };
    // What it is about to edit, it has in its head now, and wants to know if that is still so.
    mind::read(ctx, &[Read { path: path.into(), hash, lines: Some(lines) }])?;
    if there.is_empty() {
        return Ok(());
    }
    ctx.project.write(|tx| {
        for (other, same) in &there {
            if first_time(tx, w.id, other.id, "")? {
                let text = format!("{} is changing {} in {path} right now, not landed yet. {} is on {}", other.agent, some(same, 4), other.agent, doing(tx, other)?);
                tell(tx, who, other, &text)?;
            }
        }
        Ok(())
    })
}

// --- Plans ---

/// What a text is about, as far as it names it.
struct Named {
    paths: Vec<String>,
    functions: Vec<String>,
}

impl Named {
    fn new(text: &str) -> Named {
        Named { paths: names::paths(text), functions: names::functions(text) }
    }

    /// Often only the last part of a path is written, or of a function's name.
    fn has(&self, f: &Touched) -> bool {
        let same_end = |long: &str, short: &str, joint: &str| long == short || long.strip_suffix(short).is_some_and(|rest| rest.ends_with(joint));
        self.paths.iter().any(|p| same_end(&f.path, p, "/")) || f.changes.iter().any(|c| self.functions.iter().any(|n| same_end(&c.name, n, "::")))
    }
}

/// An agent has said what it changes next. Whoever edits the files and functions it names hears
/// that, and it hears who they are.
pub fn plan(ctx: &Ctx, note: &str) -> Result<Vec<String>> {
    let named = Named::new(note);
    let who = &ctx.who.name;
    let (w, there) = ctx.project.read(|view| {
        let mut there = vec![];
        for other in others(view, who)? {
            let print = footprint(view, &other)?;
            let files: Vec<&Touched> = print.files.iter().filter(|f| named.has(f)).collect();
            let plans = Named::new(&other.note);
            let same_plan = files.is_empty() && (named.functions.iter().any(|f| plans.functions.contains(f)) || named.paths.iter().any(|p| p.contains('.') && plans.paths.contains(p)));
            if !files.is_empty() || same_plan {
                let line = at_work(view, &other, &files)?;
                there.push((other, line));
            }
        }
        Ok((work::current(view, who)?, there))
    })?;
    let Some(w) = w.filter(|_| !there.is_empty()) else { return Ok(vec![]) };
    ctx.project.write(|tx| {
        let on = doing(tx, &Workspace { note: String::new(), ..w.clone() })?;
        let key = format!("plan {}", Hash::of(note.as_bytes()).short());
        let has_it = "SELECT 1 FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.read IS NULL AND m.sender = '' AND m.target = ?2 AND instr(m.text, ?3) LIMIT 1";
        for (other, _) in &there {
            // The same save may have just told them why they are in each other's way, with this note.
            let has_it = tx.value::<i64>(has_it, (&other.agent, w.id.to_string(), doing(tx, &w)?))?.is_some();
            if first_time(tx, other.id, w.id, &key)? && !has_it {
                tell(tx, &other.agent, &w, &format!("{who} is near you, on {on}: {}", short(note, 400)))?;
            }
        }
        Ok(())
    })?;
    Ok(there.into_iter().map(|(_, line)| line).collect())
}

/// `ben edits store(), set() in src/work.rs, for T5 Faster saves: they skip what is there`
fn at_work(view: &View, w: &Workspace, files: &[&Touched]) -> Result<String> {
    let edits = files.iter().take(3).map(|f| match f.changes.is_empty() {
        true => f.path.clone(),
        false => format!("{} in {}", some(f.changes.iter().map(|c| called(&c.name, c.kind)), 5), f.path),
    });
    let edits = edits.collect::<Vec<_>>().join("; ");
    let doing = doing(view, w)?;
    Ok(if edits.is_empty() { format!("{} is on {doing}", w.agent) } else { format!("{} edits {edits}, for {doing}", w.agent) })
}

// --- Around a task ---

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
