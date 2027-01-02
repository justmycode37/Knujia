//! What each agent has in its head. Git keeps directories up to date. This keeps minds up to date:
//! an agent hears what is no longer as it has read it, once, and nothing about anything else.
//!
//! `seen` has what an agent has read: a version of a file, which lines of it, and up to which change
//! on trunk it knows how that has gone on. Whenever trunk has moved, the changes since then are
//! looked at one by one: which functions did they change, and which of those has the agent read,
//! edited, or begun to call?
//!
//! As long as its directory still has the old version, only what its own edits rely on is said. What
//! it has merely read may change again before it matters, so that comes with the new version.
//!
//! The words: it has *seen* a version of a file, either read it or only *heard* what is new in it. It
//! knows about everything up to the change `at`. What it learns from an answer is `learned`.

use crate::hub::Ctx;
use crate::meant::only_opens;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::view::taken_back;
use crate::{called, near, talk, work};
use knujia_code::{Change as What, Kind, SymbolChange};
use knujia_core::commands::{Keep, Moment};
use knujia_core::ids::*;
use knujia_core::objects::{FileRef, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::wire::Read;
use knujia_core::{Hash, Result, reply};
use parking_lot::Mutex;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// For which state of trunk and of its own work each agent has heard everything. Whoever holds the
/// lock is the only one who tells that agent something, as programs run several hooks at once.
#[derive(Default)]
pub struct UpToDate(Mutex<HashMap<String, Arc<Mutex<Option<(ChangeId, Hash)>>>>>);

/// The agent has read these parts of files, in its own directory.
pub fn read(ctx: &Ctx, read: &[Read]) -> Result<()> {
    if read.is_empty() || ctx.who.person {
        return Ok(());
    }
    let new = ctx.project.read(|view| {
        let head = view.head()?;
        let w = work::current(view, &ctx.who.name)?;
        let mut new = vec![];
        for r in read.iter().take(MANY) {
            let at = if find(view, head.tree, &r.path)?.is_some_and(|file| file.hash == r.hash) {
                head.id
            } else if let Some(w) = &w
                && find(view, w.tree, &r.path)?.is_some()
            {
                w.base
            } else {
                // Anything else is no part of the project, such as what a build has made.
                continue;
            };
            if !view.seen(&ctx.who.name, &r.path)?.iter().any(|s| (s.lines, s.hash, s.heard) == (r.lines, r.hash, false) && s.at >= at) {
                new.push((r, at));
            }
        }
        Ok(new)
    })?;
    if new.is_empty() {
        return Ok(());
    }
    ctx.project.write(|tx| new.iter().try_for_each(|(r, at)| remember(tx, &ctx.who.name, r, *at, false)))?;
    ctx.project.up_to_date.forget(&ctx.who.name);
    Ok(())
}

fn remember(tx: &Tx, who: &str, r: &Read, at: ChangeId, heard: bool) -> Result<()> {
    let (first, last) = r.lines.unwrap_or((0, 0));
    // Whoever reads an old version again has still heard about the new one.
    tx.run(
        "INSERT INTO seen (agent, path, first, last, hash, at, heard) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT DO UPDATE SET hash = excluded.hash, at = max(at, excluded.at), heard = min(heard, excluded.heard)",
        (who, tx.path_id(&r.path)?, first, last, r.hash, at, heard),
    )?;
    Ok(())
}

/// What it has written itself and landed, it has in its head too. Up to its base, or up to the
/// landed change when nothing else landed in between.
pub fn wrote(tx: &Tx, s: &Submission, change: ChangeId) -> Result<()> {
    let files = diff_trees(&**tx, s.base_tree, s.tree)?;
    let few = files.len() <= MANY;
    let at = if s.base.0 + 1 == change.0 { change } else { s.base };
    let mut written = files.into_iter().filter(|_| few).filter_map(|d| Some(Read { path: d.path, hash: d.after?.hash, lines: None }));
    written.try_for_each(|r| remember(tx, &s.agent, &r, at, false))
}

/// Its conversation is over, or was shortened. So it has to hear again who is in its way, too.
pub fn forget(tx: &Tx, who: &str) -> Result<()> {
    tx.run("DELETE FROM seen WHERE agent = ?1", (who,))?;
    tx.run("DELETE FROM told WHERE what NOT LIKE 'has %' AND workspace IN (SELECT id FROM workspaces WHERE agent = ?1 AND state = 'active')", (who,))?;
    Ok(())
}

impl UpToDate {
    fn of(&self, who: &str) -> Arc<Mutex<Option<(ChangeId, Hash)>>> {
        self.0.lock().entry(who.into()).or_default().clone()
    }

    /// Whatever it knows has changed, so the next answer looks again. Only after a transaction, as
    /// whoever tells something holds the lock while it waits for one.
    pub fn forget(&self, who: &str) {
        *self.of(who).lock() = None;
    }
}

// --- What is no longer true ---

struct Seen {
    /// `None` for the whole file.
    lines: Option<(u32, u32)>,
    hash: Hash,
    at: ChangeId,
    heard: bool,
}

/// Why something concerns an agent. What comes first matters most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Concern {
    /// It has changed this itself, and that hasn't landed.
    Edits,
    /// It has begun to call this.
    Calls,
    /// It has looked at just this.
    Read,
    /// It has read all of the file.
    Skimmed,
}

impl Concern {
    fn wants(self, change: &SymbolChange) -> bool {
        match (self, &change.change) {
            (_, What::Added { .. }) => false,
            (_, What::Removed | What::Signature { .. }) => true,
            // What is in a function is no matter for those who call it.
            (Concern::Edits | Concern::Read, What::Body) => true,
            // A section of a document is all there is to it.
            (Concern::Skimmed, What::Body) => change.kind == Kind::Section,
            (Concern::Calls, What::Body) => false,
        }
    }
}

/// One file with what an agent has to hear about it.
struct Item {
    concern: Concern,
    text: String,
    by: Change,
}

/// Puts into an agent's inbox what is no longer as it believes. `base` is what its directory was
/// based on before this call.
pub fn outdated(ctx: &Ctx, base: Option<ChangeId>) -> Result<()> {
    let who = &ctx.who.name;
    if ctx.who.person {
        return Ok(());
    }
    let up_to_date = ctx.project.up_to_date.of(who);
    let mut up_to_date = up_to_date.lock();
    let found = ctx.project.read(|view| {
        let head = view.head()?;
        let w = work::current(view, who)?;
        let now = (head.id, w.as_ref().map_or(head.tree, |w| w.tree));
        if *up_to_date == Some(now) {
            return Ok(None);
        }
        let base = base.into_iter().chain(w.as_ref().map(|w| w.base)).min().unwrap_or(head.id);
        Ok(Some((now, look(view, who, w.as_ref(), base, &head)?)))
    })?;
    let Some((now, found)) = found else { return Ok(()) };
    if !found.is_empty() {
        ctx.project.write(|tx| {
            for (from, to) in &found.moved {
                tx.run("UPDATE OR REPLACE seen SET path = ?1 WHERE agent = ?2 AND path = ?3", (tx.path_id(to)?, who, tx.path_id(from)?))?;
            }
            for path in &found.paths {
                tx.run("UPDATE seen SET at = ?1 WHERE agent = ?2 AND path = ?3", (now.0, who, tx.path_id(path)?))?;
            }
            found.learned.iter().try_for_each(|r| remember(tx, who, r, now.0, true))?;
            if !found.items.is_empty() {
                talk::tell(tx, &[who], &say(tx, &found)?, None)?;
            }
            Ok(())
        })?;
    }
    *up_to_date = Some(now);
    Ok(())
}

#[derive(Default)]
struct Found {
    items: Vec<Item>,
    /// What was looked at, so that it needn't be looked at again.
    paths: Vec<String>,
    moved: Vec<(String, String)>,
    /// What the agent knows once it has heard this.
    learned: Vec<Read>,
    /// Its directory doesn't have the newest trunk.
    is_behind: bool,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.moved.is_empty() && self.learned.is_empty()
    }
}

/// A landing with this many files is a new project. Nobody wants to hear about each of them.
const MANY: usize = 300;

fn look(view: &View, who: &str, w: Option<&Workspace>, base: ChangeId, head: &Change) -> Result<Found> {
    let is_behind = w.is_some_and(|w| w.base != head.id);
    let mut found = Found { paths: stale(view, who)?, is_behind, ..Found::default() };
    let mut paths: BTreeSet<String> = found.paths.iter().cloned().collect();
    // Its own edits rely on things too, also on some it hasn't read.
    let mine = w.map(|w| near::footprint(view, w)).transpose()?;
    let calls = w.zip(mine.as_deref()).map(|(w, mine)| near::Calls::of(view, w.tree, mine)).transpose()?;
    if base < head.id && mine.as_ref().is_some_and(|mine| !mine.files.is_empty()) {
        let changed = diff_trees(view, view.get_change(base)?.tree, head.tree)?;
        if changed.len() <= MANY {
            paths.extend(changed.into_iter().map(|d| d.path));
        }
    }
    let mut todo: Vec<(String, Vec<Seen>)> = paths.into_iter().map(|path| Ok((path.clone(), view.seen(who, &path)?))).collect::<Result<_>>()?;
    while let Some((path, seen)) = todo.pop() {
        let since = seen.iter().map(|s| s.at).chain(mine.is_some().then_some(base)).min().unwrap_or(base);
        let steps = steps(view, &path, who, since)?;
        let concerns = Concerns { view, path: &path, seen: &seen, mine: calls.as_ref(), base, is_behind, collides: w.is_some_and(|w| w.conflicts.iter().any(|c| c.path == path)) };
        // The last time, as it may have come back in between.
        if let Some(gone) = steps.iter().rev().find(|s| s.after.is_none())
            && find(view, head.tree, &path)?.is_none()
        {
            let edits = mine.as_ref().is_some_and(|m| m.has(&path));
            if seen.iter().any(|s| s.at >= gone.change.id) || !edits && (is_behind || seen.is_empty()) {
                continue;
            }
            let concern = if edits { Concern::Edits } else { Concern::Skimmed };
            let to = moved_to(view, &path, gone.change.id)?;
            let text = to.as_ref().map_or_else(|| format!("{path} is gone"), |to| format!("{path} is {to} now"));
            found.items.push(Item { concern, text, by: gone.change.clone() });
            if let Some(to) = to {
                found.moved.push((path.clone(), to.clone()));
                found.paths.push(to.clone());
                todo.push((to, seen));
            }
            found.learned.extend(gone.before.map(|hash| Read { path, hash, lines: None }));
            continue;
        }
        if let Some((item, learned)) = concerns.about(&steps, head)? {
            found.items.push(item);
            found.learned.extend(learned);
        }
    }
    if is_behind {
        // What it has read is looked at again when it gets the new version.
        found.paths.clear();
    }
    found.items.sort_by_key(|item| (item.concern, std::cmp::Reverse(item.by.id)));
    Ok(found)
}

/// The files an agent has read that have changed since.
fn stale(view: &View, who: &str) -> Result<Vec<String>> {
    view.column(
        "SELECT path FROM paths WHERE id IN
           (SELECT path FROM seen WHERE agent = ?1 AND EXISTS (SELECT 1 FROM change_paths c WHERE c.path = seen.path AND c.change > seen.at))",
        (who,),
    )
}

impl View<'_> {
    fn seen(&self, who: &str, path: &str) -> Result<Vec<Seen>> {
        let rows: Vec<(u32, u32, Hash, ChangeId, bool)> =
            self.rows("SELECT first, last, hash, at, heard FROM seen WHERE agent = ?1 AND path = (SELECT id FROM paths WHERE path = ?2)", (who, path))?;
        Ok(rows.into_iter().map(|(first, last, hash, at, heard)| Seen { lines: (first > 0).then_some((first, last)), hash, at, heard }).collect())
    }
}

/// What one change did to a file.
struct Step {
    change: Change,
    before: Option<Hash>,
    after: Option<Hash>,
}

/// The changes that others made to a file, oldest first.
fn steps(view: &View, path: &str, who: &str, since: ChangeId) -> Result<Vec<Step>> {
    let mut steps = vec![];
    for change in view.changes_of(path, since, 100)?.into_iter().rev().filter(|c| c.agent != who) {
        let before = view.get_change(ChangeId(change.id.0 - 1))?.tree;
        let from = moved_from(view, path, change.id)?;
        let hash = |file: Option<FileRef>| file.map(|f| f.hash);
        steps.push(Step { before: hash(find(view, before, from.as_deref().unwrap_or(path))?), after: hash(find(view, change.tree, path)?), change });
    }
    Ok(steps)
}

fn moved_from(view: &View, path: &str, by: ChangeId) -> Result<Option<String>> {
    view.value("SELECT f.path FROM change_paths c JOIN paths p ON p.id = c.path JOIN paths f ON f.id = c.moved_from WHERE p.path = ?1 AND c.change = ?2", (path, by))
}

fn moved_to(view: &View, path: &str, by: ChangeId) -> Result<Option<String>> {
    view.value("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path JOIN paths f ON f.id = c.moved_from WHERE f.path = ?1 AND c.change = ?2", (path, by))
}

/// Whoever reads lines with more functions than this on them isn't after one of them.
const JUST_THIS: usize = 5;

/// What an agent has to do with one file.
struct Concerns<'a> {
    view: &'a View<'a>,
    path: &'a str,
    seen: &'a [Seen],
    mine: Option<&'a near::Calls<'a>>,
    base: ChangeId,
    /// Its directory doesn't have the newest trunk.
    is_behind: bool,
    /// Both versions are in its file.
    collides: bool,
}

impl Concerns<'_> {
    /// What has to be said about the file, and what the agent learns from it.
    fn about(&self, steps: &[Step], head: &Change) -> Result<Option<(Item, Vec<Read>)>> {
        let Some(now) = find(self.view, head.tree, self.path)?.map(|f| f.hash) else { return Ok(None) };
        // Without functions or sections a file is one thing.
        if self.view.file(self.path, Some(now))?.outline.is_empty() {
            let new = steps.last().filter(|step| !self.is_behind && self.seen.iter().any(|s| s.at < step.change.id));
            return Ok(new.map(|step| (Item { concern: Concern::Read, text: format!("{} is different", self.path), by: step.change.clone() }, vec![])));
        }
        let read = self.read()?;
        // For each name: the first and the last step that matters, and why.
        let mut names: BTreeMap<String, (usize, usize, Concern)> = BTreeMap::new();
        for (i, step) in steps.iter().enumerate() {
            for change in self.changes(step.before, step.after)? {
                if let Some(concern) = self.concern(&change, step, &read)?.filter(|c| c.wants(&change) && !(self.collides && change.change == What::Body)) {
                    let steps = names.entry(change.name).or_insert((i, i, concern));
                    (steps.1, steps.2) = (i, steps.2.min(concern));
                }
            }
        }
        let mut said: Vec<Said> = vec![];
        let mut by = 0;
        // What counts is the way from what it knows to how it is now, not every step.
        let mut since: HashMap<usize, HashMap<String, SymbolChange>> = HashMap::new();
        for (name, (first, latest, concern)) in names {
            let all = match since.entry(first) {
                Entry::Occupied(all) => all.into_mut(),
                // Of two with one name the first counts.
                Entry::Vacant(new) => new.insert(self.changes(steps[first].before, Some(now))?.into_iter().rev().map(|c| (c.name.clone(), c)).collect()),
            };
            if let Some(change) = all.remove(&name).filter(|c| concern.wants(c)) {
                said.push(Said { concern, text: String::new(), change, first });
                by = by.max(latest);
            }
        }
        let Some(concern) = said.iter().map(|s| s.concern).min() else { return Ok(None) };
        let learned = said.iter().map(|Said { change, first, .. }| {
            // Of what is gone, its lines are those in the version that still had it.
            let hash = if change.change == What::Removed { steps[*first].before.unwrap_or(now) } else { now };
            Read { path: self.path.into(), hash, lines: Some((*change.lines.start() as u32, *change.lines.end() as u32)) }
        });
        let learned = learned.collect();
        said.sort_by_key(|s| (s.change.change == What::Body, s.concern));
        for s in said.iter_mut().take(IN_WORDS) {
            s.text = self.in_a_few_words(&s.change, steps[s.first].before, now)?;
            if s.concern == Concern::Calls {
                s.text += &self.used_in(&s.change)?.map_or(String::new(), |place| format!(" (you use it in {place})"));
            }
        }
        Ok(Some((Item { concern, text: format!("{}: {}", self.path, in_words(&said)), by: steps[by].change.clone() }, learned)))
    }

    /// What is different between two versions. That more files may use something is no news, as those who could
    /// before still can, and then only what is inside counts.
    fn changes(&self, before: Option<Hash>, after: Option<Hash>) -> Result<Vec<SymbolChange>> {
        let mut changes = self.view.changes_between(self.path, before, after)?;
        let opens = |c: &SymbolChange| matches!(&c.change, What::Signature { before, after } if only_opens(before, after));
        if changes.iter().any(opens) {
            let (old, new) = (self.view.file(self.path, before)?, self.view.file(self.path, after)?);
            let inside: HashSet<(&str, u64)> = old.outline.iter().map(|s| (s.name.as_str(), s.inside)).collect();
            let same: HashSet<&str> = new.outline.iter().filter(|s| inside.contains(&(s.name.as_str(), s.inside))).map(|s| s.name.as_str()).collect();
            changes.retain(|c| !opens(c) || !same.contains(c.name.as_str()));
            changes.iter_mut().filter(|c| opens(c)).for_each(|c| c.change = What::Body);
        }
        Ok(changes)
    }

    /// What it has read of the file: all of it, or some names.
    fn read(&self) -> Result<Parts<'_>> {
        let mut read = Parts::default();
        for s in self.seen {
            let Some(lines) = s.lines else {
                read.all.push((s, Concern::Skimmed));
                continue;
            };
            let names = near::names_at(self.view, self.path, s.hash, (lines.0 as usize, lines.1 as usize))?;
            let concern = if names.len() <= JUST_THIS { Concern::Read } else { Concern::Skimmed };
            names.into_iter().for_each(|name| read.names.entry(name).or_default().push((s, concern)));
        }
        Ok(read)
    }

    /// Why a change to something in this file concerns the agent, if it does.
    fn concern(&self, change: &SymbolChange, step: &Step, read: &Parts) -> Result<Option<Concern>> {
        // Up to which change it knows about this, and why. That it has read the whole file says nothing
        // about a body, as those are passed over in silence.
        let body = change.change == What::Body;
        let (mut knows, mut why) = (None, None);
        for &(s, concern) in read.all.iter().chain(read.names.get(&change.name).into_iter().flatten()) {
            if !body || concern == Concern::Read {
                knows = knows.max(Some(s.at));
            }
            if !s.heard {
                why = Some(why.map_or(concern, |why: Concern| why.min(concern)));
            }
        }
        if knows.is_some_and(|at| at >= step.change.id) {
            return Ok(None);
        }
        let why = why.filter(|_| !self.is_behind);
        let mine = self.mine.filter(|_| step.change.id > self.base);
        // What is only inside comes with the next save, which says so. Before that nobody acts on it.
        let can_wait = self.is_behind && (body || change.kind == Kind::Value);
        if !can_wait && mine.is_some_and(|mine| mine.work.edits(self.path, &change.name)) {
            return Ok(Some(Concern::Edits));
        }
        if why == Some(Concern::Read) && body {
            return Ok(why);
        }
        // Whoever leaves the file as it is has no use for its private parts.
        let has_use = self.mine.is_some_and(|mine| mine.work.has(self.path)) || change.public;
        if has_use && !body && change.kind != Kind::Section && mine.is_some() && self.used_in(change)?.is_some() {
            return Ok(Some(Concern::Calls));
        }
        // Test-method churn only matters when editing that test file.
        if crate::show::is_test(self.path, &change.name) && !self.mine.is_some_and(|mine| mine.work.has(self.path)) {
            return Ok(None);
        }
        Ok(why.filter(|why| has_use || *why == Concern::Read))
    }

    /// Where the agent has begun to use it.
    fn used_in(&self, change: &SymbolChange) -> Result<Option<String>> {
        self.mine.map_or(Ok(None), |mine| mine.find(self.path, change))
    }

    fn in_a_few_words(&self, change: &SymbolChange, before: Option<Hash>, now: Hash) -> Result<String> {
        let text = change.to_string();
        let name = near::called(&change.name, change.kind);
        Ok(match &change.change {
            // The text of a constant. Whoever needs it reads it.
            What::Signature { .. } if change.kind == Kind::Value && text.len() > 80 => format!("{name} changed"),
            // Nobody wants to compare two long lines.
            What::Signature { after, .. } if text.len() > 140 => format!("{name} is now {}", short(after, 140)),
            What::Removed => {
                let old = self.view.file(self.path, before)?;
                let new = self.view.file(self.path, Some(now))?;
                let renamed = old.outline.iter().find(|s| s.name == change.name).and_then(|s| knujia_code::became(s, &new.outline));
                renamed.map_or(text, |s| format!("{name} is {} now", near::called(&s.name, s.kind)))
            }
            _ => text,
        })
    }
}

#[derive(Default)]
struct Parts<'a> {
    all: Vec<(&'a Seen, Concern)>,
    names: HashMap<String, Vec<(&'a Seen, Concern)>>,
}

struct Said {
    concern: Concern,
    change: SymbolChange,
    /// Only of those that are said in words.
    text: String,
    /// The step from which on it isn't what the agent knows.
    first: usize,
}

const IN_WORDS: usize = 3;

/// `land(ctx, args, proof: Vec<String>), was land(ctx, args); settle() is gone; inside store(), set()`
fn in_words(said: &[Said]) -> String {
    let (bodies, others): (Vec<_>, Vec<_>) = said.iter().partition(|s| s.change.change == What::Body);
    let names = |list: &[&Said], max| some(list.iter().map(|s| near::called(&s.change.name, s.change.kind)), max);
    let mut words: Vec<String> = others.iter().take(IN_WORDS).map(|s| s.text.clone()).collect();
    if others.len() > IN_WORDS {
        words.push(format!("also {}", names(&others[IN_WORDS..], 4)));
    }
    if !bodies.is_empty() {
        words.push(format!("inside {}", names(&bodies, 3)));
    }
    words.join("; ")
}

/// More than this isn't read any more.
const LINES: usize = 6;

/// `Changed, C41 by opus-land: src/land.rs: land() …`
fn say(view: &View, found: &Found) -> Result<String> {
    let how = if found.is_behind { "Trunk (save to pull)" } else { "Changed" };
    let (first, more) = found.items.split_at(found.items.len().min(LINES));
    let mut changes: BTreeMap<ChangeId, (&Change, Vec<&str>)> = BTreeMap::new();
    for item in first {
        changes.entry(item.by.id).or_insert((&item.by, vec![])).1.push(&item.text);
    }
    let part = |(id, (by, texts)): (&ChangeId, &(&Change, Vec<&str>))| Ok(format!("{how}, {id} {}:{}{}", called::author(view, &by.agent, &by.detail)?, if texts.len() > 1 { "\n- " } else { " " }, texts.join("\n- ")));
    let mut text = changes.iter().map(part).collect::<Result<Vec<_>>>()?.join("\n");
    if !more.is_empty() {
        text += &format!("\nAlso changed: {}", some(more.iter().map(|i| i.text.split([':', ' ']).next().unwrap_or_default()), 6));
    }
    Ok(text)
}

// --- What a hook may say ---

/// Only at the end there is something. Everything else has been put into the inbox by those who found out.
pub fn moment(ctx: &Ctx, a: &Keep) -> Result<Reply> {
    if a.moment != Some(Moment::End) {
        return Ok(Reply::default());
    }
    let left = left_behind(ctx)?;
    let others = if left.is_some() { in_the_making(ctx)? } else { None };
    Ok(reply! { "before_you_stop": left, "others": others, "you_were_asked": unanswered(ctx)? })
}

/// Whoever stops in the middle often wants to ask their person for what a colleague is just making.
fn in_the_making(ctx: &Ctx) -> Result<Option<String>> {
    ctx.project.read(|view| {
        let others = near::others(view, &ctx.who.name, None)?;
        let on: Vec<String> = others.iter().filter(|w| w.task.is_some()).take(5).map(|w| Ok(format!("{} is on {}", called::by(view, &w.agent)?, work::doing(view, w)?))).collect::<Result<_>>()?;
        Ok((!on.is_empty()).then(|| format!("{}. If you miss what one of them makes, wait for it instead of asking your person: task --state open --needs <their task>, then start.", on.join(", "))))
    })
}

/// What an agent should settle before it stops. It hears that once for each piece of work: maybe it
/// has a reason to stop here, such as a question to its person.
fn left_behind(ctx: &Ctx) -> Result<Option<String>> {
    let who = &ctx.who.name;
    let left = ctx.project.read(|view| {
        let Some(w) = work::current(view, who)? else { return Ok(None) };
        if view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open'", (w.id,))?.is_some() {
            return Ok(None);
        }
        let edited = near::footprint(view, &w)?.in_words(3);
        let text = match (w.review, w.task) {
            (Some(review), _) => format!("{review} waits for your review. Call review."),
            (_, Some(task)) if edited.is_empty() => format!("{task} is still yours with no edits. Return it: task {task} --state open. Or continue."),
            (_, Some(task)) => format!("{task} unlanded ({edited}). Land it, or leave a note: save --note <what is left>."),
            _ if edited.is_empty() => return Ok(None),
            _ => format!("Unlanded edits ({edited}). Land them, or note them: save --note <what they are>."),
        };
        Ok(Some((w.id, text)))
    })?;
    let Some((w, text)) = left else { return Ok(None) };
    Ok(ctx.project.write(|tx| near::first_time(tx, w, w, "end"))?.then_some(text))
}

/// Others may be waiting for an answer. While the agent is on something it hears that once.
fn unanswered(ctx: &Ctx) -> Result<Vec<String>> {
    let (w, asked) = ctx.project.read(|view| Ok((work::current(view, &ctx.who.name)?, talk::forgotten(view, &ctx.who.name)?)))?;
    let Some(w) = w.filter(|_| !asked.is_empty()) else { return Ok(asked) };
    ctx.project.write(|tx| {
        let mut new = vec![];
        for line in asked {
            if near::first_time(tx, w.id, w.id, &format!("asked {}", Hash::of(line.as_bytes()).short()))? {
                new.push(line);
            }
        }
        Ok(new)
    })
}

// --- After it has forgotten everything ---

/// Where an agent is and what it has to know, when it has forgotten everything.
pub fn recall(ctx: &Ctx) -> Result<Reply> {
    let who = &ctx.who.name;
    ctx.project.write(|tx| forget(tx, who))?;
    ctx.project.up_to_date.forget(who);
    ctx.project.memory.team_told.lock().remove(who);
    ctx.project.read(|view| {
        let mut reply = reply! { "you": who };
        match work::current(view, who)? {
            Some(w) => reply = reply.and(work::describe(view, &w, true)?),
            None => {
                let done: Vec<Change> = view.all("WHERE agent = ?1 ORDER BY id DESC LIMIT 3", (who,))?;
                reply.put("next", if done.is_empty() {
                    "Read, edit and test only in your own copy of the project. What you land from it goes to your person's folder."
                } else {
                    "You are on no task. Call start for the next one."
                });
                reply.put("you_landed", done.iter().map(landed).collect::<Vec<_>>());
                reply.put("not_on_trunk", crate::taken::left_for(view, who, "")?);
            }
        }
        Ok(reply)
    })
}

fn landed(c: &Change) -> String {
    format!("{} {} ago: {}", c.id, knujia_core::time::ago(c.at), c.summary)
}

/// How work has gone so far, for whoever goes on with it: what has landed, what was noted, and what
/// didn't work.
pub fn diary(view: &View, w: &Workspace) -> Result<Reply> {
    let Some(task) = w.task else { return Ok(Reply::default()) };
    let mut done: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 5", (task,))?;
    done.reverse();
    let mut notes: Vec<Checkpoint> = view.all(
        "JOIN workspaces w ON w.id = checkpoints.workspace WHERE w.task = ?1 AND checkpoints.by_hand AND checkpoints.note <> '' AND checkpoints.note <> ?2
         ORDER BY checkpoints.id DESC LIMIT 4",
        (task, &w.note),
    )?;
    notes.reverse();
    let mut wrong: Vec<String> = done.iter().filter(|c| !c.ruled_out.is_empty()).map(|c| short(&c.ruled_out, 200)).collect();
    let (gone, mut stands) = (taken_back(view)?, vec![]);
    for c in done {
        let by: Option<Change> = if gone.contains(&c.id) { view.first("JOIN submissions s ON s.change = changes.id WHERE s.undoes = ?1 ORDER BY changes.id DESC LIMIT 1", (c.id,))? } else { None };
        match by {
            Some(by) => wrong.push(format!("{} ({}, taken back by {}: {})", c.summary, c.id, by.agent, short(&by.why, 200))),
            None => stands.push(landed(&c)),
        }
    }
    let undone: Vec<String> = view.column(
        "SELECT e.text FROM events e JOIN checkpoints k ON k.id = CAST(substr(e.about, 2) AS INTEGER) JOIN workspaces w ON w.id = k.workspace
         WHERE e.id > (SELECT max(id) FROM events) - 5000 AND e.kind = 'undone' AND e.text <> '' AND e.about LIKE 'K%' AND w.task = ?1 ORDER BY e.id DESC LIMIT 4",
        (task,),
    )?;
    wrong.extend(undone.iter().rev().map(|why| format!("{} (undone)", short(why, 200))));
    Ok(reply! {
        "landed_for_it": stands,
        "earlier": notes.iter().map(|k| format!("{} ago: {}", knujia_core::time::ago(k.at), short(&k.note, 200))).collect::<Vec<_>>(),
        "didnt_work": wrong,
    })
}
