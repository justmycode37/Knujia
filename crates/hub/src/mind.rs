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
use knujia_core::{Hash, Result, err, reply};
use parking_lot::Mutex;
use std::cell::OnceCell;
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
        let (head_id, head_tree) = head_of(view)?;
        let w = work::current(view, &ctx.who.name)?;
        let mut new = vec![];
        for r in read.iter().take(MANY) {
            let at = if find(view, head_tree, &r.path)?.is_some_and(|file| file.hash == r.hash) {
                head_id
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
    remember_at(tx, who, tx.path_id(&r.path)?, r, at, heard)
}

fn remember_at(tx: &Tx, who: &str, path_id: i64, r: &Read, at: ChangeId, heard: bool) -> Result<()> {
    let (first, last) = r.lines.unwrap_or((0, 0));
    // Whoever reads an old version again has still heard about the new one.
    tx.run(
        "INSERT INTO seen (agent, path, first, last, hash, at, heard) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT DO UPDATE SET hash = excluded.hash, at = max(at, excluded.at), heard = min(heard, excluded.heard)",
        (who, path_id, first, last, r.hash, at, heard),
    )?;
    Ok(())
}

fn cached_path_id(tx: &Tx, cache: &mut HashMap<String, i64>, path: &str) -> Result<i64> {
    if let Some(&id) = cache.get(path) {
        return Ok(id);
    }
    let id = tx.path_id(path)?;
    cache.insert(path.into(), id);
    Ok(id)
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
    by: ChangeId,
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
        let head = head_of(view)?;
        let w = work::current(view, who)?;
        let now = (head.0, w.as_ref().map_or(head.1, |w| w.tree));
        if *up_to_date == Some(now) {
            return Ok(None);
        }
        let base = base.into_iter().chain(w.as_ref().map(|w| w.base)).min().unwrap_or(head.0);
        Ok(Some((now, look(view, who, w.as_ref(), base, head)?)))
    })?;
    let Some((now, mut found)) = found else { return Ok(()) };
    if !found.is_empty() {
        ctx.project.write(|tx| {
            let mut ids = std::mem::take(&mut found.path_ids);
            for (from, to) in &found.moved {
                let to_id = cached_path_id(tx, &mut ids, to)?;
                let from_id = cached_path_id(tx, &mut ids, from)?;
                tx.run("UPDATE OR REPLACE seen SET path = ?1 WHERE agent = ?2 AND path = ?3", (to_id, who, from_id))?;
            }
            for path in &found.paths {
                let id = cached_path_id(tx, &mut ids, path)?;
                tx.run("UPDATE seen SET at = ?1 WHERE agent = ?2 AND path = ?3", (now.0, who, id))?;
            }
            for r in &found.learned {
                let id = cached_path_id(tx, &mut ids, &r.path)?;
                remember_at(tx, who, id, r, now.0, true)?;
            }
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
    /// Path ids already known from `all_seen`, avoiding repeated `paths` lookups on write.
    path_ids: HashMap<String, i64>,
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

/// Loads all `seen` rows for one agent together with each path's id and latest change, using the
/// primary keys of `seen` `(agent, path, first, last)` and `change_paths` `(path, change)`.
const ALL_SEEN_SQL: &str = "SELECT s.path, p.path, s.first, s.last, s.hash, s.at, s.heard,
       (SELECT max(c.change) FROM change_paths c WHERE c.path = s.path)
FROM seen s
JOIN paths p ON p.id = s.path
WHERE s.agent = ?1";

struct SeenPath {
    id: i64,
    latest: Option<ChangeId>,
    entries: Vec<Seen>,
}

impl SeenPath {
    fn is_stale(&self) -> bool {
        self.latest.is_some_and(|max| self.entries.iter().any(|s| max > s.at))
    }
}

fn head_of(view: &View) -> Result<(ChangeId, Hash)> {
    view.row("SELECT id, tree FROM changes ORDER BY id DESC LIMIT 1", ())?
        .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
}

fn change_tree(view: &View, id: ChangeId) -> Result<Hash> {
    match view.value("SELECT tree FROM changes WHERE id = ?1", (id,))? {
        Some(tree) => Ok(tree),
        None => Ok(view.get_change(id)?.tree),
    }
}

fn all_seen(view: &View, who: &str) -> Result<HashMap<String, SeenPath>> {
    let rows: Vec<(i64, String, u32, u32, Hash, ChangeId, bool, Option<ChangeId>)> = view.rows(ALL_SEEN_SQL, (who,))?;
    let mut by_path: HashMap<String, SeenPath> = HashMap::new();
    for (id, path, first, last, hash, at, heard, latest) in rows {
        let entry = by_path.entry(path).or_insert_with(|| SeenPath { id, latest, entries: vec![] });
        entry.entries.push(Seen { lines: (first > 0).then_some((first, last)), hash, at, heard });
    }
    Ok(by_path)
}

fn look(view: &View, who: &str, w: Option<&Workspace>, base: ChangeId, (head_id, head_tree): (ChangeId, Hash)) -> Result<Found> {
    let is_behind = w.is_some_and(|w| w.base != head_id);
    if is_behind && w.is_some_and(|w| !w.has_edits()) {
        return Ok(Found { is_behind: true, ..Found::default() });
    }
    // Its own edits rely on things too, also on some it hasn't read.
    let mine = w.map(|w| near::footprint(view, w)).transpose()?;
    if is_behind && mine.as_ref().is_none_or(|mine| mine.files.is_empty()) {
        return Ok(Found { is_behind: true, ..Found::default() });
    }
    let calls = w.zip(mine.as_deref()).map(|(w, mine)| near::Calls::of(view, w.tree, mine)).transpose()?;
    let mut seen_by_path = all_seen(view, who)?;
    let mut found = Found { is_behind, ..Found::default() };
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for (path, seen) in &seen_by_path {
        if !seen.is_stale() {
            continue;
        }
        if !is_behind {
            found.paths.push(path.clone());
            found.path_ids.insert(path.clone(), seen.id);
            paths.insert(path.clone());
        } else if seen.latest.is_some_and(|max| max > base)
            || (mine.as_ref().is_some_and(|m| m.has(path)) && find(view, head_tree, path)?.is_none())
        {
            paths.insert(path.clone());
        }
    }
    if base < head_id && mine.as_ref().is_some_and(|mine| !mine.files.is_empty()) {
        let changed = diff_trees(view, change_tree(view, base)?, head_tree)?;
        if changed.len() <= MANY {
            paths.extend(changed.into_iter().map(|d| d.path));
        }
    }
    let mut todo: Vec<(String, Option<i64>, Vec<Seen>)> = paths
        .into_iter()
        .map(|path| match seen_by_path.remove(&path) {
            Some(s) => (path, Some(s.id), s.entries),
            None => (path, None, vec![]),
        })
        .collect();
    while let Some((path, path_id, seen)) = todo.pop() {
        let edits = mine.as_ref().is_some_and(|m| m.has(&path));
        let now = find(view, head_tree, &path)?.map(|f| f.hash);
        if is_behind && now.is_none() && !edits {
            continue;
        }
        let since = if is_behind && now.is_some() {
            base
        } else {
            seen.iter().map(|s| s.at).chain(mine.is_some().then_some(base)).min().unwrap_or(base)
        };
        let steps = steps(view, &path, path_id, who, since)?;
        if steps.is_empty() {
            continue;
        }
        // The last time, as it may have come back in between.
        if now.is_none()
            && let Some(gone) = steps.iter().rev().find(|s| s.after.is_none())
        {
            if seen.iter().any(|s| s.at >= gone.id) || !edits && (is_behind || seen.is_empty()) {
                continue;
            }
            let concern = if edits { Concern::Edits } else { Concern::Skimmed };
            let to = moved_to(view, &path, gone.id)?;
            let text = to.as_ref().map_or_else(|| format!("{path} is gone"), |to| format!("{path} is {to} now"));
            found.items.push(Item { concern, text, by: gone.id });
            if let Some(to) = to {
                found.moved.push((path.clone(), to.clone()));
                if !is_behind {
                    found.paths.push(to.clone());
                }
                todo.push((to, None, seen));
            }
            found.learned.extend(gone.before.map(|hash| Read { path, hash, lines: None }));
            continue;
        }
        let Some(now) = now else { continue };
        let concerns = Concerns {
            view,
            path: &path,
            seen: &seen,
            mine: calls.as_ref(),
            base,
            is_behind,
            collides: w.is_some_and(|w| w.conflicts.iter().any(|c| c.path == path)),
            read: OnceCell::new(),
        };
        if let Some((item, learned)) = concerns.about(&steps, now)? {
            found.items.push(item);
            found.learned.extend(learned);
        }
    }
    found.items.sort_by_key(|item| (item.concern, std::cmp::Reverse(item.by)));
    Ok(found)
}

impl View<'_> {
    fn seen(&self, who: &str, path: &str) -> Result<Vec<Seen>> {
        let rows: Vec<(u32, u32, Hash, ChangeId, bool)> =
            self.rows("SELECT first, last, hash, at, heard FROM seen WHERE agent = ?1 AND path = (SELECT id FROM paths WHERE path = ?2)", (who, path))?;
        Ok(rows.into_iter().map(|(first, last, hash, at, heard)| Seen { lines: (first > 0).then_some((first, last)), hash, at, heard }).collect())
    }
}

/// Fetches the newest 100 changes touching a path after `since` along with each previous tree and
/// rename source in one query. `agent != who` is filtered in Rust after `LIMIT 100`.
const STEPS_SQL: &str = "SELECT c.id, c.agent, c.tree, prev.tree, m.path
FROM change_paths cp
JOIN paths p ON p.id = cp.path
JOIN changes c ON c.id = cp.change
LEFT JOIN changes prev ON prev.id = c.id - 1
LEFT JOIN paths m ON m.id = cp.moved_from
WHERE p.path = ?1 AND cp.change > ?2
ORDER BY cp.change DESC LIMIT 100";

/// Same as [`STEPS_SQL`] when the `paths.id` is already known from [`ALL_SEEN_SQL`].
const STEPS_BY_ID_SQL: &str = "SELECT c.id, c.agent, c.tree, prev.tree, m.path
FROM change_paths cp
JOIN changes c ON c.id = cp.change
LEFT JOIN changes prev ON prev.id = c.id - 1
LEFT JOIN paths m ON m.id = cp.moved_from
WHERE cp.path = ?1 AND cp.change > ?2
ORDER BY cp.change DESC LIMIT 100";

/// What one change did to a file.
struct Step {
    id: ChangeId,
    before: Option<Hash>,
    after: Option<Hash>,
}

/// The changes that others made to a file, oldest first.
fn steps(view: &View, path: &str, path_id: Option<i64>, who: &str, since: ChangeId) -> Result<Vec<Step>> {
    let rows: Vec<(ChangeId, String, Hash, Option<Hash>, Option<String>)> = match path_id {
        Some(id) => view.rows(STEPS_BY_ID_SQL, (id, since))?,
        None => view.rows(STEPS_SQL, (path, since))?,
    };
    let mut steps = Vec::with_capacity(rows.len());
    for (id, agent, tree, before_tree, from) in rows.into_iter().rev() {
        if agent == who {
            continue;
        }
        let Some(before_tree) = before_tree else {
            let prev = ChangeId(id.0.saturating_sub(1));
            return Err(err!("not_found", "There is no {prev} in this project.").status(404));
        };
        let hash = |file: Option<FileRef>| file.map(|f| f.hash);
        steps.push(Step {
            id,
            before: hash(find(view, before_tree, from.as_deref().unwrap_or(path))?),
            after: hash(find(view, tree, path)?),
        });
    }
    Ok(steps)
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
    /// Line-range outlines for `seen`, populated only when needed.
    read: OnceCell<Parts<'a>>,
}

impl<'a> Concerns<'a> {
    /// What has to be said about the file, and what the agent learns from it.
    fn about(&self, steps: &[Step], now: Hash) -> Result<Option<(Item, Vec<Read>)>> {
        // Without functions or sections a file is one thing.
        if self.view.file(self.path, Some(now))?.outline.is_empty() {
            let new = steps.last().filter(|step| !self.is_behind && self.seen.iter().any(|s| s.at < step.id));
            return Ok(new.map(|step| (Item { concern: Concern::Read, text: format!("{} is different", self.path), by: step.id }, vec![])));
        }
        // For each name: the first and the last step that matters, and why.
        let mut names: BTreeMap<String, (usize, usize, Concern)> = BTreeMap::new();
        for (i, step) in steps.iter().enumerate() {
            for change in self.changes(step.before, step.after)? {
                if matches!(change.change, What::Added { .. }) || (self.collides && change.change == What::Body) {
                    continue;
                }
                if let Some(concern) = self.concern(&change, step)?.filter(|c| c.wants(&change)) {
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
        Ok(Some((Item { concern, text: format!("{}: {}", self.path, in_words(&said)), by: steps[by].id }, learned)))
    }

    /// What is different between two versions. That more files may use something is no news, as those who could
    /// before still can, and then only what is inside counts.
    fn changes(&self, before: Option<Hash>, after: Option<Hash>) -> Result<Vec<SymbolChange>> {
        if before == after {
            return Ok(vec![]);
        }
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
    fn read(&self) -> Result<&Parts<'a>> {
        if let Some(read) = self.read.get() {
            return Ok(read);
        }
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
        Ok(self.read.get_or_init(|| read))
    }

    /// Why a change to something in this file concerns the agent, if it does.
    fn concern(&self, change: &SymbolChange, step: &Step) -> Result<Option<Concern>> {
        // Up to which change it knows about this, and why. That it has read the whole file says nothing
        // about a body, as those are passed over in silence.
        let body = change.change == What::Body;
        if self.is_behind {
            if body || step.id <= self.base {
                return Ok(None);
            }
            let Some(mine) = self.mine else { return Ok(None) };
            let candidate = if change.kind != Kind::Value && mine.work.edits(self.path, &change.name) {
                Some(Concern::Edits)
            } else {
                let has_use = mine.work.has(self.path) || change.public;
                (has_use && change.kind != Kind::Section && self.used_in(change)?.is_some()).then_some(Concern::Calls)
            };
            let Some(candidate) = candidate else { return Ok(None) };
            if self.seen.iter().any(|s| s.lines.is_none() && s.at >= step.id) {
                return Ok(None);
            }
            if self.seen.iter().any(|s| s.lines.is_some() && s.at >= step.id) {
                let read = self.read()?;
                if read.names.get(&change.name).into_iter().flatten().any(|&(s, _)| s.at >= step.id) {
                    return Ok(None);
                }
            }
            return Ok(Some(candidate));
        }
        let read = self.read()?;
        let (mut knows, mut why) = (None, None);
        for &(s, concern) in read.all.iter().chain(read.names.get(&change.name).into_iter().flatten()) {
            if !body || concern == Concern::Read {
                knows = knows.max(Some(s.at));
            }
            if !s.heard {
                why = Some(why.map_or(concern, |why: Concern| why.min(concern)));
            }
        }
        if knows.is_some_and(|at| at >= step.id) {
            return Ok(None);
        }
        let mine = self.mine.filter(|_| step.id > self.base);
        if mine.is_some_and(|mine| mine.work.edits(self.path, &change.name)) {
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
    let mut changes: BTreeMap<ChangeId, Vec<&str>> = BTreeMap::new();
    for item in first {
        changes.entry(item.by).or_default().push(&item.text);
    }
    let part = |(id, texts): (&ChangeId, &Vec<&str>)| {
        let by = view.get_change(*id)?;
        Ok(format!("{how}, {id} {}:{}{}", called::author(view, &by.agent, &by.detail)?, if texts.len() > 1 { "\n- " } else { " " }, texts.join("\n- ")))
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Caller;
    use crate::project::Project;
    use knujia_core::objects::{Draft, EMPTY_TREE, Edits, Kind as ObjKind};
    use serde_json::{Map, Value, json};
    use std::time::Instant;

    // --- Verbatim reference implementation (baseline before optimization) ---

    struct RefSeen {
        lines: Option<(u32, u32)>,
        hash: Hash,
        at: ChangeId,
        heard: bool,
    }

    struct RefStep {
        change: Change,
        before: Option<Hash>,
        after: Option<Hash>,
    }

    struct RefItem {
        concern: Concern,
        text: String,
        by: Change,
    }

    #[derive(Default)]
    struct RefFound {
        items: Vec<RefItem>,
        paths: Vec<String>,
        moved: Vec<(String, String)>,
        learned: Vec<Read>,
        is_behind: bool,
    }

    impl RefFound {
        fn is_empty(&self) -> bool {
            self.paths.is_empty() && self.moved.is_empty() && self.learned.is_empty()
        }
    }

    #[derive(Default)]
    struct RefParts<'a> {
        all: Vec<(&'a RefSeen, Concern)>,
        names: HashMap<String, Vec<(&'a RefSeen, Concern)>>,
    }

    fn ref_stale(view: &View, who: &str) -> Result<Vec<String>> {
        view.column(
            "SELECT path FROM paths WHERE id IN
               (SELECT path FROM seen WHERE agent = ?1 AND EXISTS (SELECT 1 FROM change_paths c WHERE c.path = seen.path AND c.change > seen.at))",
            (who,),
        )
    }

    fn ref_seen(view: &View, who: &str, path: &str) -> Result<Vec<RefSeen>> {
        let rows: Vec<(u32, u32, Hash, ChangeId, bool)> = view.rows(
            "SELECT first, last, hash, at, heard FROM seen WHERE agent = ?1 AND path = (SELECT id FROM paths WHERE path = ?2)",
            (who, path),
        )?;
        Ok(rows.into_iter().map(|(first, last, hash, at, heard)| RefSeen { lines: (first > 0).then_some((first, last)), hash, at, heard }).collect())
    }

    fn ref_moved_from(view: &View, path: &str, by: ChangeId) -> Result<Option<String>> {
        view.value(
            "SELECT f.path FROM change_paths c JOIN paths p ON p.id = c.path JOIN paths f ON f.id = c.moved_from WHERE p.path = ?1 AND c.change = ?2",
            (path, by),
        )
    }

    fn ref_steps(view: &View, path: &str, who: &str, since: ChangeId) -> Result<Vec<RefStep>> {
        let mut steps = vec![];
        for change in view.changes_of(path, since, 100)?.into_iter().rev().filter(|c| c.agent != who) {
            let before = view.get_change(ChangeId(change.id.0 - 1))?.tree;
            let from = ref_moved_from(view, path, change.id)?;
            let hash = |file: Option<FileRef>| file.map(|f| f.hash);
            steps.push(RefStep { before: hash(find(view, before, from.as_deref().unwrap_or(path))?), after: hash(find(view, change.tree, path)?), change });
        }
        Ok(steps)
    }

    struct RefConcerns<'a> {
        view: &'a View<'a>,
        path: &'a str,
        seen: &'a [RefSeen],
        mine: Option<&'a near::Calls<'a>>,
        base: ChangeId,
        is_behind: bool,
        collides: bool,
    }

    impl RefConcerns<'_> {
        fn about(&self, steps: &[RefStep], head: &Change) -> Result<Option<(RefItem, Vec<Read>)>> {
            let Some(now) = find(self.view, head.tree, self.path)?.map(|f| f.hash) else { return Ok(None) };
            if self.view.file(self.path, Some(now))?.outline.is_empty() {
                let new = steps.last().filter(|step| !self.is_behind && self.seen.iter().any(|s| s.at < step.change.id));
                return Ok(new.map(|step| (RefItem { concern: Concern::Read, text: format!("{} is different", self.path), by: step.change.clone() }, vec![])));
            }
            let read = self.read()?;
            let mut names: BTreeMap<String, (usize, usize, Concern)> = BTreeMap::new();
            for (i, step) in steps.iter().enumerate() {
                for change in self.changes(step.before, step.after)? {
                    if let Some(concern) = self.concern(&change, step, &read)?.filter(|c| c.wants(&change) && !(self.collides && change.change == What::Body)) {
                        let entry = names.entry(change.name).or_insert((i, i, concern));
                        (entry.1, entry.2) = (i, entry.2.min(concern));
                    }
                }
            }
            let mut said: Vec<Said> = vec![];
            let mut by = 0;
            let mut since: HashMap<usize, HashMap<String, SymbolChange>> = HashMap::new();
            for (name, (first, latest, concern)) in names {
                let all = match since.entry(first) {
                    Entry::Occupied(all) => all.into_mut(),
                    Entry::Vacant(new) => new.insert(self.changes(steps[first].before, Some(now))?.into_iter().rev().map(|c| (c.name.clone(), c)).collect()),
                };
                if let Some(change) = all.remove(&name).filter(|c| concern.wants(c)) {
                    said.push(Said { concern, text: String::new(), change, first });
                    by = by.max(latest);
                }
            }
            let Some(concern) = said.iter().map(|s| s.concern).min() else { return Ok(None) };
            let learned = said
                .iter()
                .map(|Said { change, first, .. }| {
                    let hash = if change.change == What::Removed { steps[*first].before.unwrap_or(now) } else { now };
                    Read { path: self.path.into(), hash, lines: Some((*change.lines.start() as u32, *change.lines.end() as u32)) }
                })
                .collect();
            said.sort_by_key(|s| (s.change.change == What::Body, s.concern));
            for s in said.iter_mut().take(IN_WORDS) {
                s.text = self.in_a_few_words(&s.change, steps[s.first].before, now)?;
                if s.concern == Concern::Calls {
                    s.text += &self.used_in(&s.change)?.map_or(String::new(), |place| format!(" (you use it in {place})"));
                }
            }
            Ok(Some((RefItem { concern, text: format!("{}: {}", self.path, in_words(&said)), by: steps[by].change.clone() }, learned)))
        }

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

        fn read(&self) -> Result<RefParts<'_>> {
            let mut read = RefParts::default();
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

        fn concern(&self, change: &SymbolChange, step: &RefStep, read: &RefParts) -> Result<Option<Concern>> {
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
            let can_wait = self.is_behind && (body || change.kind == Kind::Value);
            if !can_wait && mine.is_some_and(|mine| mine.work.edits(self.path, &change.name)) {
                return Ok(Some(Concern::Edits));
            }
            if why == Some(Concern::Read) && body {
                return Ok(why);
            }
            let has_use = self.mine.is_some_and(|mine| mine.work.has(self.path)) || change.public;
            if has_use && !body && change.kind != Kind::Section && mine.is_some() && self.used_in(change)?.is_some() {
                return Ok(Some(Concern::Calls));
            }
            if crate::show::is_test(self.path, &change.name) && !self.mine.is_some_and(|mine| mine.work.has(self.path)) {
                return Ok(None);
            }
            Ok(why.filter(|why| has_use || *why == Concern::Read))
        }

        fn used_in(&self, change: &SymbolChange) -> Result<Option<String>> {
            self.mine.map_or(Ok(None), |mine| mine.find(self.path, change))
        }

        fn in_a_few_words(&self, change: &SymbolChange, before: Option<Hash>, now: Hash) -> Result<String> {
            let text = change.to_string();
            let name = near::called(&change.name, change.kind);
            Ok(match &change.change {
                What::Signature { .. } if change.kind == Kind::Value && text.len() > 80 => format!("{name} changed"),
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

    fn ref_look(view: &View, who: &str, w: Option<&Workspace>, base: ChangeId, head: &Change) -> Result<RefFound> {
        let is_behind = w.is_some_and(|w| w.base != head.id);
        let mut found = RefFound { paths: ref_stale(view, who)?, is_behind, ..RefFound::default() };
        let mut paths: BTreeSet<String> = found.paths.iter().cloned().collect();
        let mine = w.map(|w| near::footprint(view, w)).transpose()?;
        let calls = w.zip(mine.as_deref()).map(|(w, mine)| near::Calls::of(view, w.tree, mine)).transpose()?;
        if base < head.id && mine.as_ref().is_some_and(|mine| !mine.files.is_empty()) {
            let changed = diff_trees(view, view.get_change(base)?.tree, head.tree)?;
            if changed.len() <= MANY {
                paths.extend(changed.into_iter().map(|d| d.path));
            }
        }
        let mut todo: Vec<(String, Vec<RefSeen>)> = paths.into_iter().map(|path| Ok((path.clone(), ref_seen(view, who, &path)?))).collect::<Result<_>>()?;
        while let Some((path, seen)) = todo.pop() {
            let since = seen.iter().map(|s| s.at).chain(mine.is_some().then_some(base)).min().unwrap_or(base);
            let steps = ref_steps(view, &path, who, since)?;
            let concerns = RefConcerns { view, path: &path, seen: &seen, mine: calls.as_ref(), base, is_behind, collides: w.is_some_and(|w| w.conflicts.iter().any(|c| c.path == path)) };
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
                found.items.push(RefItem { concern, text, by: gone.change.clone() });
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
            found.paths.clear();
        }
        found.items.sort_by_key(|item| (item.concern, std::cmp::Reverse(item.by.id)));
        Ok(found)
    }

    fn ref_say(view: &View, found: &RefFound) -> Result<String> {
        let how = if found.is_behind { "Trunk (save to pull)" } else { "Changed" };
        let (first, more) = found.items.split_at(found.items.len().min(LINES));
        let mut changes: BTreeMap<ChangeId, (&Change, Vec<&str>)> = BTreeMap::new();
        for item in first {
            changes.entry(item.by.id).or_insert((&item.by, vec![])).1.push(&item.text);
        }
        let part = |(id, (by, texts)): (&ChangeId, &(&Change, Vec<&str>))| {
            Ok(format!("{how}, {id} {}:{}{}", called::author(view, &by.agent, &by.detail)?, if texts.len() > 1 { "\n- " } else { " " }, texts.join("\n- ")))
        };
        let mut text = changes.iter().map(part).collect::<Result<Vec<_>>>()?.join("\n");
        if !more.is_empty() {
            text += &format!("\nAlso changed: {}", some(more.iter().map(|i| i.text.split([':', ' ']).next().unwrap_or_default()), 6));
        }
        Ok(text)
    }

    #[derive(Debug, PartialEq, Eq)]
    struct LookSnapshot {
        items: Vec<(Concern, String, ChangeId)>,
        paths: Vec<String>,
        moved: Vec<(String, String)>,
        learned: Vec<(String, Hash, Option<(u32, u32)>)>,
        is_behind: bool,
        is_empty: bool,
        said: Option<String>,
    }

    fn actual_snapshot(view: &View, found: &Found) -> Result<LookSnapshot> {
        let mut paths = found.paths.clone();
        paths.sort();
        Ok(LookSnapshot {
            items: found.items.iter().map(|i| (i.concern, i.text.clone(), i.by)).collect(),
            paths,
            moved: found.moved.clone(),
            learned: found.learned.iter().map(|r| (r.path.clone(), r.hash, r.lines)).collect(),
            is_behind: found.is_behind,
            is_empty: found.is_empty(),
            said: (!found.items.is_empty()).then(|| say(view, found)).transpose()?,
        })
    }

    fn reference_snapshot(view: &View, found: &RefFound) -> Result<LookSnapshot> {
        let mut paths = found.paths.clone();
        paths.sort();
        Ok(LookSnapshot {
            items: found.items.iter().map(|i| (i.concern, i.text.clone(), i.by.id)).collect(),
            paths,
            moved: found.moved.clone(),
            learned: found.learned.iter().map(|r| (r.path.clone(), r.hash, r.lines)).collect(),
            is_behind: found.is_behind,
            is_empty: found.is_empty(),
            said: (!found.items.is_empty()).then(|| ref_say(view, found)).transpose()?,
        })
    }

    fn assert_look_equivalent(view: &View, who: &str, w: Option<&Workspace>, base: ChangeId, label: &str) -> LookSnapshot {
        let head = view.head().unwrap();
        let expected = reference_snapshot(view, &ref_look(view, who, w, base, &head).unwrap()).unwrap();
        let actual = actual_snapshot(view, &look(view, who, w, base, (head.id, head.tree)).unwrap()).unwrap();
        assert_eq!(actual, expected, "mismatch in {label}");
        actual
    }

    // --- Fixture helpers ---

    fn realistic_detail(seq: usize) -> Json<Map<String, Value>> {
        let v = json!({
            "checks": [
                { "name": "cargo-test", "passed": true, "ms": 1420 + seq, "ran": 184, "output": format!("running 184 tests (change {seq})\ntest result: ok. 184 passed; 0 failed; 0 ignored; finished in 1.42s\n") },
                { "name": "cargo-clippy", "passed": true, "ms": 630 + (seq % 50), "output": "Checking knujia-core v0.1.0\nChecking knujia-hub v0.1.0\nFinished dev profile\n" },
                { "name": "rustfmt", "passed": true, "ms": 115, "output": "" }
            ],
            "reviews": [
                { "agent": "opus-rev", "model": "claude-opus-5-6", "verdict": "approve", "text": format!("Reviewed change {seq}: signatures, error codes, and edge cases look solid. No regressions found in downstream callers.") },
                { "agent": "astra-rev", "model": "gpt-6.3-astra", "verdict": "approve", "text": format!("Verified diff {seq} against architecture invariants and concurrency rules; clean and minimal.") }
            ],
            "proof": [
                format!("cargo test -p knujia-hub --quiet # 184 passed for step {seq}"),
                format!("cargo clippy -p knujia-hub --all-targets -- -D warnings # clean at step {seq}")
            ],
            "merged": {
                "base": seq.saturating_sub(1),
                "conflicts": [],
                "files": [format!("src/mod_{:02}.rs", seq % 60), format!("src/mod_{:02}.rs", (seq + 7) % 60)],
                "note": "Merged cleanly on first attempt without manual conflict resolution."
            }
        });
        Json(v.as_object().unwrap().clone())
    }

    fn module_source(module: usize, sig_rev: &[usize; 8], body_rev: &[usize; 8]) -> String {
        let mut s = format!("//! Module {module:02}.\n\npub struct Mod{module:02} {{\n    pub count: usize,\n    limit: usize,\n}}\n\n");
        for f in 0..8 {
            let extra = if sig_rev[f] == 0 { String::new() } else { format!(", rev: u{}", 8 << (sig_rev[f] % 3)) };
            let vis = if f < 6 { "pub " } else { "" };
            s.push_str(&format!(
                "/// Function {f} of module {module:02}.\n{vis}fn func_{module:02}_{f}(a: usize{extra}) -> usize {{\n    let base = a + {};\n    base * {}\n}}\n\n",
                body_rev[f] + 1,
                f + 2,
            ));
        }
        s
    }

    struct Env {
        _dir: tempfile::TempDir,
        project: Arc<Project>,
    }

    impl Env {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("mind-test", &dir.path().join("mind-test.db")).unwrap();
            project
                .write(|tx| {
                    for name in ["ann", "ben", "cid"] {
                        tx.run("INSERT INTO agents (name, person, model, session, at, seen) VALUES (?1, 0, 'claude-opus-5-6', 's', 1, 1)", (name,))?;
                    }
                    Ok(())
                })
                .unwrap();
            Env { _dir: dir, project }
        }

        fn apply_tree(tx: &Tx, base_tree: Hash, files: &[(&str, Option<&str>)]) -> Result<Hash> {
            let mut draft = Draft::new(&**tx);
            let mut edits = Edits::new();
            for &(path, content) in files {
                let entry = content.map(|text| {
                    let bytes: Arc<[u8]> = text.as_bytes().to_vec().into();
                    let hash = Hash::of(&bytes);
                    draft.new.blobs.insert(hash, bytes);
                    FileRef { kind: ObjKind::File, hash }
                });
                edits.insert(path.into(), entry);
            }
            let tree = draft.apply(base_tree, &edits)?.tree;
            tx.put(&tx.pack(draft.new)?)?;
            Ok(tree)
        }

        fn land(&self, agent: &str, files: &[(&str, Option<&str>)], detail: Option<Json<Map<String, Value>>>) -> Change {
            self.project
                .write(|tx| {
                    let head = tx.head()?;
                    let tree = Self::apply_tree(tx, head.tree, files)?;
                    tx.add_change(Change {
                        agent: agent.into(),
                        summary: format!("Change by {agent}"),
                        detail: detail.unwrap_or_default(),
                        ..Change::new(ChangeKind::Land, tree)
                    })
                })
                .unwrap()
        }

        fn set_workspace(&self, agent: &str, base: ChangeId, edits: &[(&str, Option<&str>)], conflicts: Vec<Open>) -> Workspace {
            self.project
                .write(|tx| {
                    tx.run("UPDATE workspaces SET state = 'closed' WHERE agent = ?1 AND state = 'active'", (agent,))?;
                    let base_tree = tx.get_change(base)?.tree;
                    let tree = if edits.is_empty() { base_tree } else { Self::apply_tree(tx, base_tree, edits)? };
                    let id = WorkspaceId(tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, taken, at, updated)
                         VALUES (?1, 'active', ?2, ?3, ?4, '', ?5, '[]', 1, 1)",
                        (agent, base, base_tree, tree, Json(conflicts)),
                    )?);
                    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (id, agent))?;
                    tx.workspace(id)
                })
                .unwrap()
        }

        fn record_seen(&self, agent: &str, path: &str, at: ChangeId, lines: Option<(u32, u32)>, heard: bool) {
            self.project
                .write(|tx| {
                    let tree = tx.get_change(at)?.tree;
                    let hash = find(&**tx, tree, path)?.expect("file must exist at change").hash;
                    remember(tx, agent, &Read { path: path.into(), hash, lines }, at, heard)
                })
                .unwrap();
        }

        fn ctx<'a>(&'a self, caller: &'a Caller) -> Ctx<'a> {
            Ctx { project: &self.project, who: caller, id: "", late: false }
        }

        fn unread_messages(&self, agent: &str) -> Vec<String> {
            self.project
                .read(|view| {
                    view.column(
                        "SELECT m.text FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.read IS NULL ORDER BY m.id",
                        (agent,),
                    )
                })
                .unwrap()
        }
    }

    // --- Differential equivalence tests ---

    #[test]
    fn behind_with_no_edits_matches_reference_and_emits_nothing() {
        let env = Env::new();
        let initial: Vec<(String, String)> = (0..12).map(|i| (format!("src/m{i:02}.rs"), module_source(i, &[0; 8], &[0; 8]))).collect();
        let mut init_refs: Vec<(&str, Option<&str>)> = initial.iter().map(|(p, c)| (p.as_str(), Some(c.as_str()))).collect();
        init_refs.push(("schema.sql", Some("a\nb\nc\n")));
        let c2 = env.land("ben", &init_refs, None);
        for (i, (p, _)) in initial.iter().enumerate() {
            env.record_seen("ann", p, c2.id, (i % 2 == 1).then_some((1, 15)), false);
        }
        env.record_seen("ann", "schema.sql", c2.id, None, false);

        // Changes before base: signature change, body change, rename, deletion, non-outline edit.
        let mod0_v2 = module_source(0, &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 8]);
        let mod1_v2 = module_source(1, &[0; 8], &[1, 0, 0, 0, 0, 0, 0, 0]);
        let c3 = env.land("ben", &[("src/m00.rs", Some(&mod0_v2)), ("src/m01.rs", Some(&mod1_v2)), ("schema.sql", Some("x\ny\nz\n"))], None);
        let base = env.land("ben", &[("src/m02.rs", None), ("src/m03.rs", None), ("src/m03_moved.rs", Some(&initial[3].1))], None);
        // Changes after base while ann is behind with zero edits.
        let mod4_v2 = module_source(4, &[2, 1, 0, 0, 0, 0, 0, 0], &[0; 8]);
        env.land("ben", &[("src/m04.rs", Some(&mod4_v2)), ("src/m05.rs", None)], None);
        let _ = c3;

        let w = env.set_workspace("ann", base.id, &[], vec![]);
        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "behind_no_edits"))).unwrap();
        assert!(snap.is_behind && snap.is_empty && snap.items.is_empty());
    }

    #[test]
    fn behind_with_edits_calling_and_editing_changed_symbols_matches_reference() {
        let env = Env::new();
        let calc = "pub const LIMIT: usize = 10;\n\npub fn compute(x: usize) -> usize {\n    x + 1\n}\n\npub fn helper(y: usize) -> usize {\n    y + 2\n}\n\nfn private_fn() -> usize {\n    3\n}\n";
        let edited = "pub const RATE: usize = 5;\n\npub fn target(v: u8) -> u8 {\n    v + 1\n}\n\npub fn body_only(v: u8) -> u8 {\n    v + 2\n}\n";
        let caller = "use crate::calc;\n\npub fn entry() -> usize {\n    0\n}\n";
        let untouched = module_source(9, &[0; 8], &[0; 8]);
        let c2 = env.land("ben", &[("src/calc.rs", Some(calc)), ("src/edited.rs", Some(edited)), ("src/caller.rs", Some(caller)), ("src/untouched.rs", Some(&untouched))], None);
        for (p, lines) in [("src/calc.rs", Some((1, 8))), ("src/edited.rs", None), ("src/untouched.rs", Some((1, 18)))] {
            env.record_seen("ann", p, c2.id, lines, false);
        }
        // Pre-base change to untouched and calc::helper.
        let untouched_v2 = module_source(9, &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 8]);
        let calc_v2 = calc.replace("helper(y: usize)", "helper(y: u64)");
        let base = env.land("ben", &[("src/untouched.rs", Some(&untouched_v2)), ("src/calc.rs", Some(&calc_v2))], None);

        // Ann edits caller (begins calling calc::compute) and edited (edits target, RATE, and body_only).
        let caller_ann = "use crate::calc;\n\npub fn entry() -> usize {\n    calc::compute(42)\n}\n";
        let edited_ann = "pub const RATE: usize = 6;\n\npub fn target(v: u8) -> u8 {\n    v + 10\n}\n\npub fn body_only(v: u8) -> u8 {\n    v + 20\n}\n";
        let w = env.set_workspace("ann", base.id, &[("src/caller.rs", Some(caller_ann)), ("src/edited.rs", Some(edited_ann))], vec![]);

        // Post-base changes on trunk: calc::compute signature changes, edited::target signature changes,
        // edited::RATE (Kind::Value) and edited::body_only (What::Body) also change (both must wait while behind).
        let calc_v3 = calc_v2.replace("compute(x: usize)", "compute(x: usize, scale: usize)");
        let edited_v2 = "pub const RATE: usize = 99;\n\npub fn target(v: u16) -> u16 {\n    v + 1\n}\n\npub fn body_only(v: u8) -> u8 {\n    v + 99\n}\n";
        env.land("ben", &[("src/calc.rs", Some(&calc_v3)), ("src/edited.rs", Some(edited_v2))], None);

        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "behind_with_edits"))).unwrap();
        assert!(snap.is_behind && snap.paths.is_empty());
        assert_eq!(snap.items.len(), 2, "{snap:#?}");
        assert_eq!(snap.items[0].0, Concern::Edits);
        assert!(snap.items[0].1.contains("src/edited.rs: target(") && !snap.items[0].1.contains("RATE") && !snap.items[0].1.contains("body_only"));
        assert_eq!(snap.items[1].0, Concern::Calls);
        assert!(snap.items[1].1.contains("src/calc.rs: compute() takes scale: usize too (you use it in src/caller.rs:4)"));
    }

    #[test]
    fn behind_with_edited_file_deleted_or_renamed_before_base_matches_reference() {
        let env = Env::new();
        let old_src = module_source(0, &[0; 8], &[0; 8]);
        let del_src = module_source(1, &[0; 8], &[0; 8]);
        let other_src = module_source(2, &[0; 8], &[0; 8]);
        let c2 = env.land("ben", &[("src/old.rs", Some(&old_src)), ("src/del.rs", Some(&del_src)), ("src/other.rs", Some(&other_src))], None);
        // Ann reads both files at C2.
        env.record_seen("ann", "src/old.rs", c2.id, None, false);
        env.record_seen("ann", "src/del.rs", c2.id, None, false);
        // Before Ann's base: Ben renames old.rs -> renamed.rs and deletes del.rs.
        let c3 = env.land("ben", &[("src/old.rs", None), ("src/renamed.rs", Some(&old_src)), ("src/del.rs", None)], None);
        let base = env.land("ben", &[("src/other.rs", Some(&module_source(2, &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 8])))], None);
        // Ann's workspace is at `base`, and locally adds/edits src/old.rs and src/del.rs so mine.has(...) is true!
        let ann_old = format!("{old_src}\npub fn added_by_ann() {{}}\n");
        let ann_del = format!("{del_src}\npub fn also_ann() {{}}\n");
        let w = env.set_workspace("ann", base.id, &[("src/old.rs", Some(&ann_old)), ("src/del.rs", Some(&ann_del))], vec![]);
        // Trunk advances past base (and modifies src/renamed.rs too).
        let renamed_v2 = module_source(0, &[2, 0, 0, 0, 0, 0, 0, 0], &[0; 8]);
        env.land("ben", &[("src/renamed.rs", Some(&renamed_v2))], None);

        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "behind_deleted_renamed_before_base"))).unwrap();
        assert!(snap.is_behind);
        assert!(snap.items.iter().any(|(c, t, id)| *c == Concern::Edits && t == "src/old.rs is src/renamed.rs now" && *id == c3.id), "{snap:#?}");
        assert!(snap.items.iter().any(|(c, t, id)| *c == Concern::Edits && t == "src/del.rs is gone" && *id == c3.id), "{snap:#?}");
        assert_eq!(snap.moved, vec![("src/old.rs".into(), "src/renamed.rs".into())]);
    }

    #[test]
    fn behind_learned_dedup_suppresses_already_heard_symbols_across_calls() {
        let env = Env::new();
        let api = "pub fn alpha(x: u8) -> u8 {\n    x + 1\n}\n\npub fn beta(y: u8) -> u8 {\n    y + 2\n}\n";
        let caller = "use crate::api;\n\npub fn run() -> u8 {\n    0\n}\n";
        let base = env.land("ben", &[("src/api.rs", Some(api)), ("src/caller.rs", Some(caller))], None);
        env.record_seen("ann", "src/api.rs", base.id, Some((1, 3)), false);

        let caller_v1 = "use crate::api;\n\npub fn run() -> u8 {\n    api::alpha(1)\n}\n";
        let w = env.set_workspace("ann", base.id, &[("src/caller.rs", Some(caller_v1))], vec![]);
        let api_v2 = "pub fn alpha(x: u16) -> u16 {\n    x + 1\n}\n\npub fn beta(y: u16) -> u16 {\n    y + 2\n}\n";
        env.land("ben", &[("src/api.rs", Some(api_v2))], None);

        let ann = Caller::named("ann");
        // Call 1: hears about alpha().
        env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "learned_call_1"))).unwrap();
        outdated(&env.ctx(&ann), Some(base.id)).unwrap();
        let msgs1 = env.unread_messages("ann");
        assert_eq!(msgs1.len(), 1);
        assert!(msgs1[0].contains("alpha("), "{msgs1:?}");

        // Call 2: unrelated trunk landing invalidates up_to_date cache; learned entry must suppress alpha().
        env.land("ben", &[("src/unrelated.rs", Some("pub fn u() {}\n"))], None);
        let snap2 = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "learned_call_2"))).unwrap();
        assert!(snap2.items.is_empty(), "alpha must be suppressed by learned dedup: {snap2:#?}");
        outdated(&env.ctx(&ann), Some(base.id)).unwrap();
        assert_eq!(env.unread_messages("ann").len(), 1);

        // Call 3: Ann starts calling beta() too, AND alpha() changes again. Both must fire!
        let caller_v2 = "use crate::api;\n\npub fn run() -> u8 {\n    api::alpha(1) + api::beta(2)\n}\n";
        let w2 = env.set_workspace("ann", base.id, &[("src/caller.rs", Some(caller_v2))], vec![]);
        let api_v3 = "pub fn alpha(x: u32) -> u32 {\n    x + 1\n}\n\npub fn beta(y: u16) -> u16 {\n    y + 2\n}\n";
        env.land("ben", &[("src/api.rs", Some(api_v3))], None);
        let snap3 = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w2), base.id, "learned_call_3"))).unwrap();
        assert_eq!(snap3.items.len(), 1, "{snap3:#?}");
        assert!(snap3.items[0].1.contains("alpha(") && snap3.items[0].1.contains("beta("), "{snap3:#?}");
    }

    #[test]
    fn up_to_date_line_ranges_sections_only_opens_and_collides_match_reference() {
        let env = Env::new();
        let code = module_source(0, &[0; 8], &[0; 8]);
        let doc = "# Top\n\nIntro.\n\n## Details\n\nOld text.\n";
        let c2 = env.land("ben", &[("src/m00.rs", Some(&code)), ("docs/guide.md", Some(doc))], None);
        // Ann reads a tight range covering <= JUST_THIS functions (Read); Cid reads whole range > JUST_THIS (Skimmed).
        env.record_seen("ann", "src/m00.rs", c2.id, Some((9, 15)), false);
        env.record_seen("cid", "src/m00.rs", c2.id, Some((1, 50)), false);
        env.record_seen("cid", "docs/guide.md", c2.id, None, false);

        // Change body of func_00_0, open visibility of private func_00_6 with unchanged body,
        // open visibility of private func_00_7 with changed body, and change section body in guide.md.
        let mut code_v2 = module_source(0, &[0; 8], &[1, 0, 0, 0, 0, 0, 0, 1]);
        code_v2 = code_v2.replace("\nfn func_00_6(", "\npub fn func_00_6(");
        code_v2 = code_v2.replace("\nfn func_00_7(", "\npub fn func_00_7(");
        let head = env.land("ben", &[("src/m00.rs", Some(&code_v2)), ("docs/guide.md", Some("# Top\n\nIntro.\n\n## Details\n\nNew text.\n"))], None);

        let w_ann = env.set_workspace("ann", head.id, &[], vec![]);
        let w_cid = env.set_workspace("cid", head.id, &[], vec![]);
        let snap_ann = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w_ann), head.id, "up_to_date_read"))).unwrap();
        let snap_cid = env.project.read(|view| Ok(assert_look_equivalent(view, "cid", Some(&w_cid), head.id, "up_to_date_skimmed"))).unwrap();
        assert!(!snap_ann.is_behind && snap_ann.items.len() == 1 && snap_ann.items[0].1.contains("inside func_00_0()"), "{snap_ann:#?}");
        assert!(!snap_cid.is_behind && snap_cid.items.len() == 1 && snap_cid.items[0].1.contains("docs/guide.md: inside Details"), "{snap_cid:#?}");

        // With collides on src/m00.rs, body changes are suppressed for ann.
        let conflict = Open { path: "src/m00.rs".into(), marked: true, what: String::new(), hash: None, seen: false, told: false };
        let w_ann_col = env.set_workspace("ann", head.id, &[], vec![conflict]);
        let snap_col = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w_ann_col), head.id, "up_to_date_collides"))).unwrap();
        assert!(snap_col.items.is_empty(), "{snap_col:#?}");
    }

    #[test]
    fn renames_single_chained_and_bounce_back_match_reference() {
        let env = Env::new();
        let src_a = module_source(0, &[0; 8], &[0; 8]);
        let src_b = module_source(1, &[0; 8], &[0; 8]);
        let c2 = env.land("ben", &[("src/a.rs", Some(&src_a)), ("src/b.rs", Some(&src_b))], None);
        env.record_seen("ann", "src/a.rs", c2.id, None, false);
        env.record_seen("ann", "src/b.rs", c2.id, None, false);

        // Single rename with simultaneous signature change on a.rs -> a1.rs.
        let src_a_edited = module_source(0, &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 8]);
        env.land("ben", &[("src/a.rs", None), ("src/a1.rs", Some(&src_a_edited))], None);
        // Bounce-back rename chain on b.rs: b.rs -> tmp.rs -> b.rs -> final.rs.
        env.land("ben", &[("src/b.rs", None), ("src/tmp.rs", Some(&src_b))], None);
        env.land("ben", &[("src/tmp.rs", None), ("src/b.rs", Some(&src_b))], None);
        let src_b_edited = module_source(1, &[0, 1, 0, 0, 0, 0, 0, 0], &[0; 8]);
        let head = env.land("ben", &[("src/b.rs", None), ("src/final.rs", Some(&src_b_edited))], None);

        let w = env.set_workspace("ann", head.id, &[], vec![]);
        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), head.id, "renames_chain_bounce"))).unwrap();
        assert!(snap.items.iter().any(|(_, t, _)| t == "src/a.rs is src/a1.rs now"), "{snap:#?}");
        assert!(snap.items.iter().any(|(_, t, _)| t.contains("src/a1.rs: func_00_0(")), "{snap:#?}");
        assert!(snap.items.iter().any(|(_, t, _)| t == "src/b.rs is src/final.rs now"), "{snap:#?}");
        assert!(snap.items.iter().any(|(_, t, _)| t.contains("src/final.rs: func_01_1(")), "{snap:#?}");
    }

    #[test]
    fn agent_equal_to_who_is_filtered_after_limit_100() {
        let env = Env::new();
        let init = "pub fn early(x: u8) -> u8 { x }\npub fn own(y: u8) -> u8 { y }\n";
        let c2 = env.land("ben", &[("src/churn.rs", Some(init))], None);
        env.record_seen("ann", "src/churn.rs", c2.id, None, false);

        // 10 changes by ben modifying `early`.
        env.project
            .write(|tx| {
                let mut tree = tx.head()?.tree;
                for i in 1..=10 {
                    let src = format!("pub fn early(x: u8, b{i}: u8) -> u8 {{ x }}\npub fn own(y: u8) -> u8 {{ y }}\n");
                    tree = Env::apply_tree(tx, tree, &[("src/churn.rs", Some(&src))])?;
                    tx.add_change(Change { agent: "ben".into(), summary: format!("ben {i}"), ..Change::new(ChangeKind::Land, tree) })?;
                }
                // 95 changes by ann: 5 of ben's changes remain inside the newest 100.
                for i in 1..=95 {
                    let src = format!("pub fn early(x: u8, b10: u8) -> u8 {{ x }}\npub fn own(y: u8, a{i}: u8) -> u8 {{ y }}\n");
                    tree = Env::apply_tree(tx, tree, &[("src/churn.rs", Some(&src))])?;
                    tx.add_change(Change { agent: "ann".into(), summary: format!("ann {i}"), ..Change::new(ChangeKind::Land, tree) })?;
                }
                Ok(())
            })
            .unwrap();

        let head95 = env.project.read(|view| view.head()).unwrap();
        let w95 = env.set_workspace("ann", head95.id, &[], vec![]);
        let snap95 = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w95), head95.id, "limit_100_95_own"))).unwrap();
        assert_eq!(snap95.items.len(), 1, "5 of ben's changes still within LIMIT 100: {snap95:#?}");

        // 5 more changes by ann => 100 newest changes are all by ann, pushing all of ben's changes past LIMIT 100!
        env.project
            .write(|tx| {
                let mut tree = tx.head()?.tree;
                for i in 96..=100 {
                    let src = format!("pub fn early(x: u8, b10: u8) -> u8 {{ x }}\npub fn own(y: u8, a{i}: u8) -> u8 {{ y }}\n");
                    tree = Env::apply_tree(tx, tree, &[("src/churn.rs", Some(&src))])?;
                    tx.add_change(Change { agent: "ann".into(), summary: format!("ann {i}"), ..Change::new(ChangeKind::Land, tree) })?;
                }
                Ok(())
            })
            .unwrap();

        let head100 = env.project.read(|view| view.head()).unwrap();
        let w100 = env.set_workspace("ann", head100.id, &[], vec![]);
        let snap100 = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w100), head100.id, "limit_100_100_own"))).unwrap();
        assert!(snap100.items.is_empty(), "all 100 newest changes belong to ann: {snap100:#?}");
    }

    #[test]
    fn non_outline_files_match_reference_behind_and_up_to_date() {
        let env = Env::new();
        let c2 = env.land("ben", &[("schema.sql", Some("create table t(a int);\n")), ("notes.txt", Some("hello\n"))], None);
        env.record_seen("ann", "schema.sql", c2.id, None, false);
        env.record_seen("ann", "notes.txt", c2.id, None, false);
        let head = env.land("ben", &[("schema.sql", Some("create table t(a int, b int);\n")), ("notes.txt", Some("world\n"))], None);

        // Behind with edits to schema.sql: non-outline files must still produce nothing.
        let w_behind = env.set_workspace("ann", c2.id, &[("schema.sql", Some("create table t(a int, c int);\n"))], vec![]);
        let snap_behind = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w_behind), c2.id, "non_outline_behind"))).unwrap();
        assert!(snap_behind.items.is_empty(), "{snap_behind:#?}");

        // Up to date: both non-outline files report "{path} is different".
        let w_now = env.set_workspace("ann", head.id, &[], vec![]);
        let snap_now = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w_now), head.id, "non_outline_up_to_date"))).unwrap();
        assert_eq!(snap_now.items.len(), 2, "{snap_now:#?}");
        assert!(snap_now.items.iter().all(|(c, t, _)| *c == Concern::Read && t.ends_with(" is different")), "{snap_now:#?}");
    }

    #[test]
    fn say_with_more_than_six_items_and_git_origin_matches_reference() {
        let env = Env::new();
        let initial: Vec<(String, String)> = (0..10).map(|i| (format!("src/f{i:02}.rs"), module_source(i, &[0; 8], &[0; 8]))).collect();
        let init_refs: Vec<(&str, Option<&str>)> = initial.iter().map(|(p, c)| (p.as_str(), Some(c.as_str()))).collect();
        let c2 = env.land("ben", &init_refs, None);
        for (p, _) in &initial {
            env.record_seen("ann", p, c2.id, None, false);
        }
        // Land 10 changes across different authors including a Git-origin change with rich detail JSON.
        for i in 0..10 {
            let src = module_source(i, &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 8]);
            let detail = if i == 9 {
                let mut m = realistic_detail(i).0;
                m.insert("origin".into(), json!({ "commit": "abc1234" }));
                Some(Json(m))
            } else {
                Some(realistic_detail(i))
            };
            let author = if i == 9 { "External Dev" } else if i % 2 == 0 { "ben" } else { "cid" };
            env.land(author, &[(&format!("src/f{i:02}.rs"), Some(&src))], detail);
        }
        let head = env.project.read(|view| view.head()).unwrap();
        let w = env.set_workspace("ann", head.id, &[], vec![]);
        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), head.id, "say_over_six_items"))).unwrap();
        assert_eq!(snap.items.len(), 10);
        let said = snap.said.as_deref().unwrap();
        assert!(said.contains("from Git, by \"External Dev\"") && said.contains("\nAlso changed:"), "{said}");
    }

    #[test]
    fn behind_with_more_than_many_changed_files_still_checks_stale_seen() {
        let env = Env::new();
        let api = "pub fn api_call(x: u8) -> u8 { x }\n";
        let caller = "use crate::api;\npub fn go() -> u8 { 0 }\n";
        let base = env.land("ben", &[("src/api.rs", Some(api)), ("src/caller.rs", Some(caller))], None);
        env.record_seen("ann", "src/api.rs", base.id, None, false);

        let w = env.set_workspace("ann", base.id, &[("src/caller.rs", Some("use crate::api;\npub fn go() -> u8 { api::api_call(1) }\n"))], vec![]);
        // Land > MANY (305) new files PLUS a signature change to src/api.rs.
        env.project
            .write(|tx| {
                let head = tx.head()?;
                let bulk: Vec<(String, String)> = (0..305).map(|i| (format!("bulk/f{i:03}.txt"), format!("v{i}\n"))).collect();
                let mut edits: Vec<(&str, Option<&str>)> = bulk.iter().map(|(p, c)| (p.as_str(), Some(c.as_str()))).collect();
                edits.push(("src/api.rs", Some("pub fn api_call(x: u16) -> u16 { x }\n")));
                let tree = Env::apply_tree(tx, head.tree, &edits)?;
                tx.add_change(Change { agent: "ben".into(), summary: "huge landing".into(), ..Change::new(ChangeKind::Land, tree) })?;
                Ok(())
            })
            .unwrap();

        let snap = env.project.read(|view| Ok(assert_look_equivalent(view, "ann", Some(&w), base.id, "behind_over_many"))).unwrap();
        assert_eq!(snap.items.len(), 1, "stale seen src/api.rs must still fire when changed.len() > MANY: {snap:#?}");
        assert!(snap.items[0].1.contains("api_call("), "{snap:#?}");
    }

    #[test]
    fn randomized_history_and_reads_match_reference_across_modes() {
        for seed in 1..=3u64 {
            let mut rng = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed * 2 + 1);
            let mut next = |bound: usize| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                (rng >> 33) as usize % bound
            };
            let env = Env::new();
            let mut sigs = [[0usize; 8]; 6];
            let mut bodies = [[0usize; 8]; 6];
            let mut names: Vec<String> = (0..6).map(|i| format!("src/r{i}.rs")).collect();
            let mut alive = [true; 6];
            let init_texts: Vec<String> = (0..6).map(|i| module_source(i, &sigs[i], &bodies[i])).collect();
            let mut init_refs: Vec<(&str, Option<&str>)> = names.iter().zip(&init_texts).map(|(p, c)| (p.as_str(), Some(c.as_str()))).collect();
            init_refs.push(("data.txt", Some("v0\n")));
            let mut base_id = env.land("ben", &init_refs, None).id;
            let mut data_rev = 0usize;

            for step in 0..24 {
                let op = next(6);
                match op {
                    0 | 1 => {
                        // Land a signature or body edit by ben or ann on a live file.
                        let idx = next(6);
                        if alive[idx] {
                            let f = next(8);
                            if op == 0 { sigs[idx][f] += 1; } else { bodies[idx][f] += 1; }
                            let src = module_source(idx, &sigs[idx], &bodies[idx]);
                            let author = if next(5) == 0 { "ann" } else { "ben" };
                            env.land(author, &[(&names[idx], Some(&src))], None);
                        }
                    }
                    2 => {
                        // Rename or recreate a file.
                        let idx = next(6);
                        if alive[idx] {
                            let old = names[idx].clone();
                            let new = format!("src/r{idx}_v{step}.rs");
                            let src = module_source(idx, &sigs[idx], &bodies[idx]);
                            env.land("ben", &[(&old, None), (&new, Some(&src))], None);
                            names[idx] = new;
                        } else {
                            let src = module_source(idx, &sigs[idx], &bodies[idx]);
                            env.land("ben", &[(&names[idx], Some(&src))], None);
                            alive[idx] = true;
                        }
                    }
                    3 => {
                        // Edit non-outline file.
                        data_rev += 1;
                        env.land("ben", &[("data.txt", Some(&format!("v{data_rev}\n")))], None);
                    }
                    4 => {
                        // Ann records a whole-file or line-range read at current head.
                        let head = env.project.read(|view| view.head()).unwrap();
                        let idx = next(6);
                        if alive[idx] {
                            let lines = (next(2) == 0).then(|| {
                                let start = (next(6) * 5 + 1) as u32;
                                (start, start + 6)
                            });
                            env.record_seen("ann", &names[idx], head.id, lines, next(4) == 0);
                        } else {
                            env.record_seen("ann", "data.txt", head.id, None, false);
                        }
                    }
                    _ => {
                        // Advance base_id sometimes.
                        base_id = env.project.read(|view| view.head()).unwrap().id;
                    }
                }
                let head = env.project.read(|view| view.head()).unwrap();
                let mode = next(4);
                let ws = match mode {
                    0 => None,
                    1 => Some(env.set_workspace("ann", base_id, &[], vec![])),
                    2 => {
                        let target = next(6);
                        let call_code = format!("use crate::r{target};\npub fn caller() -> usize {{\n    r{target}::func_{target:02}_0(1)\n}}\n");
                        Some(env.set_workspace("ann", base_id, &[("src/ann_call.rs", Some(&call_code))], vec![]))
                    }
                    _ => Some(env.set_workspace("ann", head.id, &[], vec![])),
                };
                let old_base = if mode == 3 && base_id < head.id { base_id } else { ws.as_ref().map_or(head.id, |w| w.base) };
                env.project
                    .read(|view| Ok(assert_look_equivalent(view, "ann", ws.as_ref(), old_base, &format!("seed={seed} step={step} mode={mode}"))))
                    .unwrap();
            }
        }
    }

    #[test]
    fn batched_seen_query_uses_primary_keys_without_table_scans() {
        let env = Env::new();
        let c2 = env.land("ben", &[("src/a.rs", Some("pub fn a() {}\n"))], None);
        env.record_seen("ann", "src/a.rs", c2.id, None, false);
        let plan: Vec<String> = env
            .project
            .read(|view| {
                let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {ALL_SEEN_SQL}"), ("ann",))?;
                Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
            })
            .unwrap();
        let joined = plan.join("\n");
        assert!(joined.contains("SEARCH s USING PRIMARY KEY (agent=?)"), "{joined}");
        assert!(joined.contains("SEARCH p USING INTEGER PRIMARY KEY"), "{joined}");
        assert!(joined.contains("SEARCH c USING PRIMARY KEY (path=?)"), "{joined}");
        assert!(!joined.contains("SCAN "), "unexpected full scan:\n{joined}");
    }

    #[test]
    fn skinny_steps_query_uses_primary_keys_without_temp_sort() {
        let env = Env::new();
        env.land("ben", &[("src/a.rs", Some("pub fn a() {}\n"))], None);
        let plan: Vec<String> = env
            .project
            .read(|view| {
                let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {STEPS_SQL}"), ("src/a.rs", ChangeId(1)))?;
                Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
            })
            .unwrap();
        let joined = plan.join("\n");
        assert!(joined.contains("SEARCH p USING COVERING INDEX") || joined.contains("SEARCH p USING INDEX"), "{joined}");
        assert!(joined.contains("SEARCH cp USING PRIMARY KEY (path=? AND change>?)"), "{joined}");
        assert!(joined.contains("SEARCH c USING INTEGER PRIMARY KEY"), "{joined}");
        assert!(joined.contains("SEARCH prev USING INTEGER PRIMARY KEY"), "{joined}");
        assert!(joined.contains("SEARCH m USING INTEGER PRIMARY KEY"), "{joined}");
        assert!(!joined.contains("SCAN "), "unexpected full scan:\n{joined}");
        assert!(!joined.contains("USE TEMP B-TREE"), "unexpected temp sort:\n{joined}");

        let by_id_plan: Vec<String> = env
            .project
            .read(|view| {
                let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {STEPS_BY_ID_SQL}"), (1i64, ChangeId(1)))?;
                Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
            })
            .unwrap();
        let by_id_joined = by_id_plan.join("\n");
        assert!(by_id_joined.contains("SEARCH cp USING PRIMARY KEY (path=? AND change>?)"), "{by_id_joined}");
        assert!(!by_id_joined.contains("SCAN "), "unexpected full scan:\n{by_id_joined}");
        assert!(!by_id_joined.contains("USE TEMP B-TREE"), "unexpected temp sort:\n{by_id_joined}");
    }

    // --- Release benchmark ---

    #[test]
    #[ignore]
    fn bench_mind_outdated() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench-mind", &dir.path().join("bench-mind.db")).unwrap();

        // Build a mature project: 200 changes across 60 Rust files with multi-function outlines & realistic detail JSON blobs.
        let mut sigs = [[0usize; 8]; 60];
        let mut bodies = [[0usize; 8]; 60];
        let mut seen_at_c10: Vec<(String, Hash, Option<(u32, u32)>)> = Vec::with_capacity(50);

        project
            .write(|tx| {
                for name in ["ann", "ben", "cid"] {
                    tx.run("INSERT INTO agents (name, person, model, session, at, seen) VALUES (?1, 0, 'claude-opus-5-6', 's', 1, 1)", (name,))?;
                }
                // C2: create all 60 Rust modules.
                let initial: Vec<(String, String)> = (0..60).map(|i| (format!("src/mod_{i:02}.rs"), module_source(i, &sigs[i], &bodies[i]))).collect();
                let init_refs: Vec<(&str, Option<&str>)> = initial.iter().map(|(p, c)| (p.as_str(), Some(c.as_str()))).collect();
                let mut tree = Env::apply_tree(tx, *EMPTY_TREE, &init_refs)?;
                tx.add_change(Change {
                    agent: "ben".into(),
                    summary: "Initial 60 Rust modules".into(),
                    detail: realistic_detail(2),
                    ..Change::new(ChangeKind::Land, tree)
                })?;

                // C3..=C200 (198 landings => head = C200).
                for seq in 3..=200usize {
                    let (m1, m2) = if seq <= 150 {
                        // C3..=C150: rotate across all 60 files so every seen file has multiple pre-base changes.
                        ((seq * 7) % 60, (seq * 11 + 3) % 60)
                    } else {
                        // C151..=C200: active development concentrated in 15 files (mod_35..mod_49).
                        let a = 35 + (seq % 15);
                        let b = 35 + ((seq + 5) % 15);
                        (a, b)
                    };
                    let f1 = seq % 6;
                    let f2 = (seq + 3) % 6;
                    if seq % 2 == 0 {
                        sigs[m1][f1] += 1;
                    } else {
                        bodies[m1][f1] += 1;
                    }
                    bodies[m2][f2] += 1;
                    let p1 = format!("src/mod_{m1:02}.rs");
                    let p2 = format!("src/mod_{m2:02}.rs");
                    let s1 = module_source(m1, &sigs[m1], &bodies[m1]);
                    let s2 = module_source(m2, &sigs[m2], &bodies[m2]);
                    let mut edits: Vec<(&str, Option<&str>)> = vec![(&p1, Some(&s1))];
                    if m2 != m1 {
                        edits.push((&p2, Some(&s2)));
                    }
                    tree = Env::apply_tree(tx, tree, &edits)?;
                    let author = if seq % 3 == 0 { "cid" } else { "ben" };
                    tx.add_change(Change {
                        agent: author.into(),
                        summary: format!("Land change {seq}"),
                        detail: realistic_detail(seq),
                        ..Change::new(ChangeKind::Land, tree)
                    })?;

                    // At C10, capture the 50 files ann reads (25 whole-file + 25 line-range).
                    if seq == 10 {
                        for i in 0..50 {
                            let path = format!("src/mod_{i:02}.rs");
                            let hash = find(&**tx, tree, &path)?.expect("module exists at C10").hash;
                            let lines = (i % 2 == 1).then_some((1, 20));
                            seen_at_c10.push((path, hash, lines));
                        }
                    }
                }
                Ok(())
            })
            .unwrap();

        assert_eq!(project.read(|view| view.head()).unwrap().id, ChangeId(200));

        let reset_seen = || {
            project
                .write(|tx| {
                    tx.run("DELETE FROM seen WHERE agent = 'ann'", ())?;
                    tx.run("DELETE FROM receipts WHERE agent = 'ann'", ())?;
                    for (path, hash, lines) in &seen_at_c10 {
                        remember(tx, "ann", &Read { path: path.clone(), hash: *hash, lines: *lines }, ChangeId(10), false)?;
                    }
                    Ok(())
                })
                .unwrap();
        };

        let set_ws = |base: ChangeId, with_edits: bool| {
            project
                .write(|tx| {
                    tx.run("UPDATE workspaces SET state = 'closed' WHERE agent = 'ann' AND state = 'active'", ())?;
                    let base_tree = tx.get_change(base)?.tree;
                    let tree = if with_edits {
                        let e0 = "use crate::mod_02;\n\npub fn ann_edit_0() -> usize {\n    mod_02::func_02_0(1)\n}\n";
                        let e1 = "use crate::mod_03;\n\npub fn ann_edit_1() -> usize {\n    mod_03::func_03_0(2)\n}\n";
                        Env::apply_tree(tx, base_tree, &[("src/mod_00.rs", Some(e0)), ("src/mod_01.rs", Some(e1))])?
                    } else {
                        base_tree
                    };
                    let id = WorkspaceId(tx.insert(
                        "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, taken, at, updated)
                         VALUES ('ann', 'active', ?1, ?2, ?3, '', '[]', '[]', 1, 1)",
                        (base, base_tree, tree),
                    )?);
                    tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'ann'", (id,))?;
                    Ok(())
                })
                .unwrap();
        };

        let ann = Caller::named("ann");
        let ctx = Ctx { project: &project, who: &ann, id: "", late: false };
        let median = |vals: &[f64]| {
            let mut sorted = vals.to_vec();
            sorted.sort_by(|a, b| a.total_cmp(b));
            sorted[sorted.len() / 2]
        };

        const RUNS: usize = 5;

        // 1. behind_no_edits_50_seen
        reset_seen();
        set_ws(ChangeId(150), false);
        project.up_to_date.forget("ann");
        outdated(&ctx, Some(ChangeId(150))).unwrap(); // warmup
        let mut behind_no_edits = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let iters = 20;
            let mut total = std::time::Duration::ZERO;
            for _ in 0..iters {
                project.up_to_date.forget("ann");
                let start = Instant::now();
                outdated(&ctx, Some(ChangeId(150))).unwrap();
                total += start.elapsed();
            }
            behind_no_edits.push(total.as_secs_f64() * 1e6 / iters as f64);
        }

        // 2. behind_2_edits_50_seen
        reset_seen();
        set_ws(ChangeId(150), true);
        project.up_to_date.forget("ann");
        outdated(&ctx, Some(ChangeId(150))).unwrap(); // warmup
        let mut behind_2_edits = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let iters = 20;
            let mut total = std::time::Duration::ZERO;
            for _ in 0..iters {
                reset_seen();
                project.up_to_date.forget("ann");
                let start = Instant::now();
                outdated(&ctx, Some(ChangeId(150))).unwrap();
                total += start.elapsed();
            }
            behind_2_edits.push(total.as_secs_f64() * 1e6 / iters as f64);
        }

        // 3. up_to_date_50_seen_stale
        set_ws(ChangeId(200), false);
        reset_seen();
        project.up_to_date.forget("ann");
        outdated(&ctx, Some(ChangeId(200))).unwrap(); // warmup
        let mut up_to_date_stale = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let iters = 5;
            let mut total = std::time::Duration::ZERO;
            for _ in 0..iters {
                reset_seen();
                project.up_to_date.forget("ann");
                let start = Instant::now();
                outdated(&ctx, Some(ChangeId(200))).unwrap();
                total += start.elapsed();
            }
            up_to_date_stale.push(total.as_secs_f64() * 1e6 / iters as f64);
        }

        eprintln!("BENCH behind_no_edits_50_seen  runs_us={behind_no_edits:.1?} median_us={:.1}", median(&behind_no_edits));
        eprintln!("BENCH behind_2_edits_50_seen   runs_us={behind_2_edits:.1?} median_us={:.1}", median(&behind_2_edits));
        eprintln!("BENCH up_to_date_50_seen_stale runs_us={up_to_date_stale:.1?} median_us={:.1}", median(&up_to_date_stale));
    }
}
