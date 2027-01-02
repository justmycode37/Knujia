//! An agent's directory follows its work, without a checkout, a stash or a branch. Whatever a
//! command is about, it begins with [`take`]: the edits in the directory find their home here. And
//! it ends with [`place`]: what the directory should hold from now on.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::care::CHECKPOINTS;
use crate::{back, forget, merging, taken, talk, work};
use knujia_core::ids::{ChangeId, WorkspaceId};
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MAX_FILE, Source, diff_trees, find, missing};
use knujia_core::paths::{can_hold_keys, is_private_key, is_secret, link_problem, path_problem};
use knujia_core::sealed::is_sealed;
use knujia_core::reply::some;
use knujia_core::time::{self, now};
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// What is on an agent's disk, as far as the hub can keep it.
#[derive(Clone, Debug)]
pub struct Held {
    pub tree: Hash,
    /// The work that its edits belong to, if there is any.
    pub work: Option<WorkspaceId>,
    /// Files that can't be stored, and why. They stay where they are, and nothing touches them.
    pub left_out: BTreeMap<String, String>,
    /// What it was when the hub last heard from this directory.
    pub since: Hash,
}

impl Held {
    /// Something was edited since then.
    pub fn is_news(&self) -> bool {
        self.tree != self.since
    }
}

/// Where the edits in a directory belong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Home {
    /// In the work the directory was used for or what that has become a part of, or if it had none in what
    /// its agent does now.
    Work,
    /// The same, but it had timed out. Nobody took the task meanwhile, so its agent gets it back.
    Back,
    /// It had timed out, and somebody else goes on with it. The edits stay where they were made.
    Old,
    /// There is none, or it is over. They are loose until its agent starts or lands something.
    New,
}

struct Plan {
    /// The request says something about its directory that the hub has to remember.
    is_new: bool,
    held: Held,
    /// The files in which it has something that was taken out of the project for good.
    forgotten: Edits,
    packed: Packed,
    /// Where they belong, and that work before and after they came in.
    arrival: Option<(Home, Workspace, Workspace)>,
    /// What a person's folder has until it gets that. If the answer gets lost, it goes on from there.
    seen: Option<Workspace>,
    /// A person's edits that don't fit what they have elsewhere: work of its own, which agents hear of.
    apart: Option<Workspace>,
}

/// Takes in what a directory holds. Whatever the hub has got meanwhile is merged with what is new,
/// so it doesn't matter if an answer gets lost, or if an agent has two directories.
pub fn take(ctx: &Ctx, desk: &Desk, blobs: &Blobs) -> Result<Held> {
    let who = &ctx.who.name;
    if desk.edits.is_empty() {
        // Most calls bring nothing, and don't have to wait for those that write.
        let Plan { is_new, held, arrival, .. } = ctx.project.read(|view| plan_inner(view, who, desk, blobs, false))?;
        if !is_new && arrival.is_none() {
            return Ok(held);
        }
    }
    ctx.project.change(|view| plan_inner(view, who, desk, blobs, true), |tx, plan| write(tx, who, desk, plan))
}

pub fn unknown() -> Error {
    err!("unknown_snapshot", "The hub doesn't know the version this directory was made from.").status(409)
}

#[cfg(test)]
fn plan(view: &View, who: &str, desk: &Desk, blobs: &Blobs) -> Result<Plan> {
    plan_inner(view, who, desk, blobs, true)
}

fn plan_inner(view: &View, who: &str, desk: &Desk, blobs: &Blobs, pack: bool) -> Result<Plan> {
    let (since, turn, brought) = last_heard(view, who, desk)?;
    // It would follow trunk backwards.
    if desk.tree != *EMPTY_TREE && !desk.on.first().map_or(Ok(true), |on| back::is_on_trunk(view, *on))? {
        return Err(unknown());
    }
    if !view.has(since, true)? || (desk.tree != since && !view.has(desk.tree, true)?) {
        return Err(unknown());
    }
    let mut draft = Draft::new(view);
    let (tree, left_out) = apply(view, &mut draft, desk, blobs)?;
    let begins = begins_on(view, desk, since)?;
    let tree = with_not_offered(view, &mut draft, desk, tree, since, begins.as_ref())?;
    let (is_person, current_id) = agent_info(view, who)?;
    let mut current_ws: Option<Option<Workspace>> = None;
    let (home, before) = find_home(view, who, desk, brought, since, is_person, current_id, begins.as_ref(), &mut current_ws)?;
    let held = Held { tree, work: (home != Home::New).then_some(before.id), left_out, since };
    // Before it is merged with anything, or it would be in the text of a collision.
    let (tree, forgotten) = forget::without(view, &mut draft, since, tree, vec![])?;
    let mut after = before.clone();
    let (mut collided, mut seen, mut apart) = (vec![], None, None);
    let is_here = is_here(view, home, is_person, current_id, &before, begins.as_ref(), current_ws.as_ref())?;
    if let Some((on, taken)) = begins {
        // Everything in the directory looks new, but it is newer than what the hub has. Only an edit that isn't
        // in there comes back: it may be from another directory.
        let there = |tree: Hash, path: &str| find(&draft, tree, path);
        let mut missing = Edits::new();
        for d in diff_trees(&draft, before.base_tree, before.tree)? {
            let now = there(tree, &d.path)?;
            if now == d.before || now == there(on.tree, &d.path)? {
                missing.insert(d.path, d.after);
            }
        }
        let edits = [before.base_tree, draft.apply(before.base_tree, &missing)?.tree];
        after = Workspace { base: on.id, base_tree: on.tree, tree: taken::add(&mut draft, tree, edits)?.0, ..after };
        after.taken.0.extend(taken.into_iter().filter(|id| !before.taken.contains(id)));
    } else if before.tree == since {
        after.tree = tree;
    } else if held.is_news() {
        let (tree, merged) = merging::merge(view, &mut draft, &before, since, tree, before.tree)?;
        after.tree = tree;
        collided = merged.conflicts;
        if is_person {
            let has = as_seen(view, &before, since, desk.stamp)?.map(|w| Workspace { tree: held.tree, ..w });
            if collided.is_empty() {
                seen = has;
            } else if let Some(has) = has {
                // They have never got what came into it since, so it goes back to what the folder has.
                after = has;
            } else {
                after.tree = taken::add(&mut draft, before.tree, [since, held.tree])?.0;
                // What fits is in there now, so it is taken out of what doesn't.
                let tree = taken::add(&mut draft, held.tree, [after.tree, before.tree])?.0;
                apart = Some(Workspace { tree, ..on_top_of(view, who, since)? });
            }
            collided.clear();
        }
    }
    after.conflicts.0 = merging::unsettled(&draft, after.tree, &before.conflicts, &collided)?;
    let is_back = home == Home::Back && (held.is_news() || !desk.stays);
    let arrival = (after.tree != before.tree || after.conflicts.0 != before.conflicts.0 || is_back || is_here).then_some((home, before, after));
    // What was held has to be there too, or the next request can't be compared with it.
    let packed = if pack {
        let mut packed = view.pack(draft.new)?;
        packed.relies_on(held.tree);
        packed
    } else {
        Packed::default()
    };
    Ok(Plan { is_new: desk.stamp != 0 && (held.is_news() || desk.turn > turn), held, forgotten, packed, arrival, seen, apart })
}

fn write(tx: &Tx, who: &str, desk: &Desk, plan: Plan) -> Result<Option<Held>> {
    let Plan { is_new, mut held, forgotten, packed, arrival, seen, apart } = plan;
    let (heard, _, brought) = last_heard(tx, who, desk)?;
    let since = held.since;
    if heard != since || !tx.put(&packed)? {
        return Ok(None);
    }
    if !forgotten.is_empty() {
        forget::tell(tx, who, &forgotten)?;
    }
    if let Some((home, before, mut after)) = arrival {
        let begins = begins_on(tx, desk, since)?;
        let (is_person, current_id) = agent_info(tx, who)?;
        let mut current_ws: Option<Option<Workspace>> = None;
        let (home_now, now) = find_home(tx, who, desk, brought, since, is_person, current_id, begins.as_ref(), &mut current_ws)?;
        if (home_now, now.id, now.tree, now.base) != (home, before.id, before.tree, before.base) {
            return Ok(None);
        }
        let is_here = is_here(tx, home, is_person, current_id, &now, begins.as_ref(), current_ws.as_ref())?;
        match home {
            Home::New => {
                let current_now = load_current(tx, current_id, &mut current_ws)?;
                let is_forgotten = begins.is_some()
                    || is_older_than(current_now.as_ref(), desk)
                    || desk.workspace.is_some() && tx.value::<i64>("SELECT 1 FROM workspaces WHERE id = ?1 AND agent = ?2", (desk.workspace, who))?.is_none();
                // It begins without the edits, so that there is something to go back to.
                let mut begun = before.clone();
                work::open(tx, &mut begun)?;
                match current_now {
                    None => _ = work::go_to(tx, &mut begun)?,
                    // They come back to it after the review.
                    Some(now) if is_person => _ = tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (now.id, begun.id))?,
                    // The hub has forgotten what they are on, and this is all of it.
                    Some(_) if is_forgotten => work::is_on(tx, &begun)?,
                    Some(_) => tell_of_strays(tx, who, desk, begun.id)?,
                }
                (after.id, after.checkpoint) = (begun.id, begun.checkpoint);
            }
            Home::Back => work::revive(tx, &mut after)?,
            Home::Work | Home::Old => {}
        }
        let is_from_here = |w: &Workspace| tx.run("UPDATE checkpoints SET stamp = ?1 WHERE id = ?2", (desk.stamp as i64, w.checkpoint));
        if let Some(mut seen) = seen {
            work::remember(tx, &mut seen, "", false)?;
            is_from_here(&seen)?;
            after.checkpoint = seen.checkpoint;
        }
        work::store(tx, Some(&before), &mut after, "", false)?;
        is_from_here(&after)?;
        if is_here {
            work::is_on(tx, &after)?;
        }
        held.work = Some(after.id);
        if home == Home::Old {
            tell_new_owner(tx, who, &before, &after)?;
        }
    }
    if let Some(mut apart) = apart {
        work::open(tx, &mut apart)?;
    }
    if is_new {
        let brought = if held.is_news() { held.work } else { brought.or(desk.workspace) };
        tx.run("INSERT OR REPLACE INTO desks (agent, stamp, turn, tree, work, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", (who, desk.stamp as i64, desk.turn as i64, held.tree, brought, now()))?;
    }
    Ok(Some(held))
}

/// The state in which the hub last saw this directory, at which turn, and the work that its last edits went to.
fn last_heard(view: &View, who: &str, desk: &Desk) -> Result<(Hash, u64, Option<WorkspaceId>)> {
    let last: Option<(i64, Hash, Option<WorkspaceId>)> = view.row("SELECT turn, tree, work FROM desks WHERE agent = ?1 AND stamp = ?2", (who, desk.stamp as i64))?;
    match last {
        None => Ok((desk.tree, 0, None)),
        Some((turn, ..)) if turn as u64 > desk.turn => Err(err!("overtaken", "A later request from this directory was here first.").status(409)),
        Some((turn, tree, brought)) => Ok((tree, turn as u64, brought)),
    }
}

/// Whether `who` is a person, and the workspace id their agent row points to, in one lookup.
fn agent_info(view: &View, who: &str) -> Result<(bool, Option<WorkspaceId>)> {
    Ok(view.row("SELECT person, workspace FROM agents WHERE name = ?1", (who,))?.unwrap_or((false, None)))
}

/// Loads and caches the active workspace for `current_id` at most once per plan/write.
fn load_current<'a>(view: &View, current_id: Option<WorkspaceId>, slot: &'a mut Option<Option<Workspace>>) -> Result<&'a Option<Workspace>> {
    if slot.is_none() {
        let ws = match current_id {
            Some(id) => view.first("WHERE id = ?1 AND state = 'active'", (id,))?,
            None => None,
        };
        *slot = Some(ws);
    }
    Ok(slot.as_ref().expect("slot was just initialized"))
}

/// The hub has forgotten what this agent is on, but its directory says it.
fn is_here(
    view: &View,
    home: Home,
    is_person: bool,
    current_id: Option<WorkspaceId>,
    before: &Workspace,
    begins: Option<&(Change, Vec<i64>)>,
    current_ws: Option<&Option<Workspace>>,
) -> Result<bool> {
    if home != Home::Work {
        return Ok(false);
    }
    if begins.is_some() && !is_person {
        return Ok(true);
    }
    if let Some(current) = current_ws {
        return Ok(current.is_none());
    }
    let Some(id) = current_id else {
        return Ok(true);
    };
    if id == before.id && before.state == WorkState::Active {
        return Ok(false);
    }
    Ok(view.value::<i64>("SELECT 1 FROM workspaces WHERE id = ?1 AND state = 'active'", (id,))?.is_none())
}

/// What the hub says that this agent is on is from before the directory got something newer.
fn is_older_than(now: Option<&Workspace>, desk: &Desk) -> bool {
    let now = now.filter(|now| now.review.is_none());
    desk.workspace.is_none() && now.is_some_and(|now| desk.on.first().is_some_and(|on| on.0 > now.base))
}

/// What a directory was at whose snapshot the hub doesn't know, and that holds nothing but edits for it now.
fn begins_on(view: &View, desk: &Desk, since: Hash) -> Result<Option<(Change, Vec<i64>)>> {
    if since == *EMPTY_TREE { back::stands_on(view, &desk.on) } else { Ok(None) }
}

/// Nobody has deleted what a directory can't offer. So that is still what it was where the directory begins.
fn with_not_offered(view: &View, draft: &mut Draft, desk: &Desk, tree: Hash, since: Hash, begins: Option<&(Change, Vec<i64>)>) -> Result<Hash> {
    if desk.tree != *EMPTY_TREE || desk.not_offered.is_empty() {
        return Ok(tree);
    }
    let from = match begins {
        Some((on, taken)) => back::tree_with(view, on, taken)?,
        None => since,
    };
    let mut edits = Edits::new();
    for path in desk.not_offered.keys() {
        if !desk.edits.contains_key(path)
            && let Some(file) = find(view, from, path)?
        {
            edits.insert(path.clone(), Some(file));
        }
    }
    if edits.is_empty() {
        return Ok(tree);
    }
    Ok(draft.apply(tree, &edits)?.tree)
}

/// What a directory brings goes where it has `brought` something before, also if it hasn't heard of that yet:
/// whatever it takes back is only there. Once it has heard of something newer it has another stamp, and has
/// brought nothing with that.
#[allow(clippy::too_many_arguments)]
fn find_home(
    view: &View,
    who: &str,
    desk: &Desk,
    brought: Option<WorkspaceId>,
    since: Hash,
    is_person: bool,
    current_id: Option<WorkspaceId>,
    begins: Option<&(Change, Vec<i64>)>,
    current_ws: &mut Option<Option<Workspace>>,
) -> Result<(Home, Workspace)> {
    let (home, mut w) = home_of(view, who, desk, brought, since, is_person, current_id, current_ws)?;
    if home == Home::New && let Some((on, _)) = begins {
        (w.base, w.base_tree, w.tree) = (on.id, on.tree, on.tree);
    }
    Ok((home, w))
}

#[allow(clippy::too_many_arguments)]
fn home_of(
    view: &View,
    who: &str,
    desk: &Desk,
    brought: Option<WorkspaceId>,
    since: Hash,
    is_person: bool,
    current_id: Option<WorkspaceId>,
    current_ws: &mut Option<Option<Workspace>>,
) -> Result<(Home, Workspace)> {
    if is_person {
        return home_of_a_person(view, who, desk, since, current_id, current_ws);
    }
    if let Some(mut id) = brought.or(desk.workspace) {
        while let Some(on) = view.value("SELECT went_to FROM workspaces WHERE id = ?1 AND went_to IS NOT NULL", (id,))? {
            id = on;
        }
        let last: Option<Workspace> = view.first("WHERE id = ?1 AND agent = ?2", (id, who))?;
        if let Some(w) = last {
            match w.state {
                WorkState::Active => return Ok((Home::Work, w)),
                // A review of something that is decided is over.
                WorkState::Lost if w.review.map(|id| view.submission(id)).transpose()?.is_some_and(|s| s.state != Landing::Open) => {}
                WorkState::Lost => {
                    // Somebody may have had the task meanwhile and given it back, with edits of their own.
                    let gone: Option<i64> = view.value(
                        "SELECT 1 FROM tasks t WHERE id = ?1 AND (state <> 'open' OR EXISTS (SELECT 1 FROM workspaces WHERE task = t.id AND id > ?2))",
                        (w.task, w.id),
                    )?;
                    return Ok((if gone.is_some() { Home::Old } else { Home::Back }, w));
                }
                WorkState::Landed | WorkState::Closed => {}
            }
        }
    }
    // Edits that were made for something else must not land with what its agent is on now, and a
    // review is only about the one it looks at.
    let now = load_current(view, current_id, current_ws)?;
    let is_older = is_older_than(now.as_ref(), desk);
    match now.as_ref().filter(|now| !is_older && (now.is_loose() || (desk.workspace.is_none() && now.review.is_none()))) {
        Some(w) => Ok((Home::Work, w.clone())),
        None => Ok((Home::New, work::blank(view, who)?)),
    }
}

/// A person has one work for all of their folders, whichever they edit in. Only a review is something else:
/// what was edited before a folder got to see it is no part of that, and what was edited in it still is.
fn home_of_a_person(
    view: &View,
    who: &str,
    desk: &Desk,
    since: Hash,
    current_id: Option<WorkspaceId>,
    current_ws: &mut Option<Option<Workspace>>,
) -> Result<(Home, Workspace)> {
    if let Some(id) = desk.workspace
        && let Some(w) = view.first("WHERE id = ?1 AND agent = ?2 AND state = 'active'", (id, who))?
    {
        return Ok((Home::Work, w));
    }
    let home = match load_current(view, current_id, current_ws)? {
        Some(now) if now.review.is_some() => view.first("WHERE went_to = ?1 AND state = 'active'", (now.id,))?,
        now => now.clone(),
    };
    home.map_or_else(|| Ok((Home::New, on_top_of(view, who, since)?)), |home| Ok((Home::Work, home)))
}

/// New work of a person on what their folder has. All of that is on trunk, also if trunk was never exactly
/// like that.
fn on_top_of(view: &View, who: &str, tree: Hash) -> Result<Workspace> {
    let on = match view.first::<Change>("WHERE tree = ?1 ORDER BY id DESC LIMIT 1", (tree,))? {
        Some(change) => Some(change.id),
        None => view.value("SELECT base FROM checkpoints WHERE tree = ?1 AND workspace IN (SELECT id FROM workspaces WHERE agent = ?2) ORDER BY id DESC LIMIT 1", (tree, who))?,
    };
    Ok(Workspace { base: on.unwrap_or(ChangeId(1)), base_tree: tree, tree, ..work::blank(view, who)? })
}

/// A person's work, as it was when a folder of theirs got `tree`, if it may go back to that: nobody has edited
/// it in another folder since. A review that is over by now had something else, and of what is older not every
/// step is left.
fn as_seen(view: &View, now: &Workspace, tree: Hash, stamp: u64) -> Result<Option<Workspace>> {
    let Some(seen) = view.first::<Checkpoint>("WHERE workspace = ?1 AND tree = ?2 AND at > ?3 ORDER BY id DESC LIMIT 1", (now.id, tree, time::now() - CHECKPOINTS))? else { return Ok(None) };
    let sql = "WITH RECURSIVE up (id, parent, stamp) AS (SELECT id, parent, stamp FROM checkpoints WHERE id = ?1
         UNION SELECT k.id, k.parent, k.stamp FROM checkpoints k JOIN up ON k.id = up.parent WHERE k.id > ?2)
       SELECT 1 FROM up WHERE id > ?2 AND stamp <> ?3 LIMIT 1";
    let others: Option<i64> = view.value(sql, (now.checkpoint, seen.id, stamp as i64))?;
    Ok(others.is_none().then(|| Workspace { base: seen.base, base_tree: seen.base_tree, conflicts: seen.conflicts, ..now.clone() }))
}

/// An agent is on something, and another directory of it has edits that don't belong to that.
fn tell_of_strays(tx: &Tx, who: &str, desk: &Desk, kept_in: WorkspaceId) -> Result<()> {
    let from = desk.workspace.map_or_else(|| "a directory that was for nothing yet".into(), |w| format!("a directory for {w}, which is over"));
    talk::tell(tx, &[who], &format!("There were edits in {from}. They don't belong to what you are on, so they are kept in {kept_in}. You get them back with start when you are done here."), None)?;
    Ok(())
}

/// Somebody took over a task, and now there are more edits from the one who had it before.
fn tell_new_owner(tx: &Tx, who: &str, before: &Workspace, after: &Workspace) -> Result<()> {
    let Some(task) = after.task.map(|id| tx.task(id)).transpose()? else { return Ok(()) };
    let files = diff_trees(&**tx, before.tree, after.tree)?.into_iter().map(|d| d.path);
    let more = format!("{who} had more edits for {} than you took over: {}. See them with show {}.", task.id, some(files, 5), after.id);
    if let Some(agent) = task.agent.as_deref().filter(|_| task.state == TaskState::Taken) {
        talk::tell(tx, &[agent], &more, Some(task.id))?;
    }
    talk::tell(tx, &[who], &format!("Your last edits for {} are kept in {}.", task.id, after.id), Some(task.id))?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    static APPLY_BLOB_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn apply_blob(view: &View, hash: Hash) -> Result<Arc<[u8]>> {
    #[cfg(test)]
    APPLY_BLOB_READS.with(|c| c.set(c.get() + 1));
    view.blob(hash)
}

/// Minimum byte length for [`is_private_key`] to ever match (`"PRIVATE KEY-----"`).
const MIN_PRIVATE_KEY_LEN: u64 = b"PRIVATE KEY-----".len() as u64;

fn lookup_size(view: &View, cache: &mut HashMap<Hash, Option<u64>>, hash: Hash) -> Result<Option<u64>> {
    if let Some(&cached) = cache.get(&hash) {
        return Ok(cached);
    }
    let size: Option<i64> = view.value("SELECT size FROM objects WHERE hash = ?1 AND is_tree = 0", (hash,))?;
    let size = size.map(|s| s as u64);
    cache.insert(hash, size);
    Ok(size)
}

fn load_blob<'a>(view: &View, hash: Hash, sent: Option<&'a Arc<[u8]>>, slot: &'a mut Option<Arc<[u8]>>) -> Result<&'a [u8]> {
    if let Some(data) = sent {
        return Ok(data);
    }
    if slot.is_none() {
        *slot = Some(apply_blob(view, hash)?);
    }
    Ok(slot.as_deref().unwrap_or_default())
}

/// Puts the edits on top of the snapshot, except those that can't be stored.
fn apply(view: &View, draft: &mut Draft, desk: &Desk, blobs: &Blobs) -> Result<(Hash, BTreeMap<String, String>)> {
    let mut left_out = BTreeMap::new();
    if desk.edits.is_empty() {
        return Ok((desk.tree, left_out));
    }
    let mut missing_hashes = vec![];
    let mut store_sizes: HashMap<Hash, Option<u64>> = HashMap::new();
    let mut pending: Vec<(&String, Option<(FileRef, Option<&Arc<[u8]>>, u64)>)> = Vec::with_capacity(desk.edits.len());
    let mut has_deletes = false;

    // Pass 1: validate paths, sizes, and blob availability before loading blobs or walking trees.
    for (path, file) in &desk.edits {
        if file.is_none() {
            has_deletes = true;
        }
        if let Some(problem) = path_problem(path) {
            if missing_hashes.is_empty() {
                left_out.insert(path.clone(), format!("its name {problem}"));
            }
            continue;
        }
        let Some(file) = *file else {
            if missing_hashes.is_empty() {
                pending.push((path, None));
            }
            continue;
        };
        let sent = blobs.get(&file.hash);
        let size = match sent {
            Some(data) => data.len() as u64,
            None => match lookup_size(view, &mut store_sizes, file.hash)? {
                Some(size) => size,
                None => {
                    missing_hashes.push(file.hash);
                    continue;
                }
            },
        };
        if size > MAX_FILE {
            if missing_hashes.is_empty() {
                left_out.insert(path.clone(), format!("over the limit of {} MB", MAX_FILE >> 20));
            }
            continue;
        }
        if missing_hashes.is_empty() {
            pending.push((path, Some((file, sent, size))));
        }
    }
    if !missing_hashes.is_empty() {
        return Err(err!("missing_object", "The contents of {} files are missing.", missing_hashes.len()).status(409).with("missing", missing_hashes));
    }

    let mut edits = Edits::new();
    let mut gone: Option<HashSet<Hash>> = None;
    let mut head_tree: Option<Hash> = None;
    let mut private_keys: HashMap<(Hash, bool), bool> = HashMap::new();
    let empty_base = desk.tree == *EMPTY_TREE;

    for (path, entry) in pending {
        let Some((file, sent, size)) = entry else {
            edits.insert(path.clone(), None);
            continue;
        };
        let mut loaded: Option<Arc<[u8]>> = None;
        if file.kind == Kind::Link
            && let Some(problem) = link_problem(load_blob(view, file.hash, sent, &mut loaded)?)
        {
            left_out.insert(path.clone(), format!("a link that {problem}"));
            continue;
        }
        let was = if empty_base { None } else { find(view, desk.tree, path)? };
        let known = match was {
            Some(was) => Some(was),
            None => {
                let head = match head_tree {
                    Some(tree) => tree,
                    None => {
                        let tree: Hash = view.value("SELECT tree FROM changes ORDER BY id DESC LIMIT 1", ())?
                            .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))?;
                        head_tree = Some(tree);
                        tree
                    }
                };
                find(view, head, path)?
            }
        };
        // What has only moved could be read before, or couldn't. Built only when an edit needs it.
        let is_gone = |gone: &mut Option<HashSet<Hash>>, hash: Hash| -> Result<bool> {
            if !has_deletes || empty_base {
                return Ok(false);
            }
            let set = match gone {
                Some(set) => set,
                None => {
                    let mut set = HashSet::new();
                    for (del_path, del_file) in &desk.edits {
                        if del_file.is_none()
                            && let Some(prev) = find(view, desk.tree, del_path)?
                        {
                            set.insert(prev.hash);
                        }
                    }
                    gone.insert(set)
                }
            };
            Ok(set.contains(&hash))
        };
        let mut check_private_key = |hash: Hash, is_key_path: bool, loaded: &mut Option<Arc<[u8]>>| -> Result<bool> {
            if let Some(&cached) = private_keys.get(&(hash, is_key_path)) {
                return Ok(cached);
            }
            let hit = if hash == file.hash {
                is_private_key(path, load_blob(view, file.hash, sent, loaded)?)
            } else {
                is_private_key(path, &apply_blob(view, hash)?)
            };
            private_keys.insert((hash, is_key_path), hit);
            Ok(hit)
        };
        let can_be_read = match (file.kind, known) {
            (Kind::Sealed, None) if is_gone(&mut gone, file.hash)? => false,
            (Kind::Sealed, _) => match was {
                Some(was) if was.hash == file.hash => false,
                Some(was) => !is_sealed(load_blob(view, file.hash, sent, &mut loaded)?, &apply_blob(view, was.hash)?),
                None => !is_sealed(load_blob(view, file.hash, sent, &mut loaded)?, &[]),
            },
            (_, None) => {
                if is_gone(&mut gone, file.hash)? {
                    false
                } else if is_secret(path) {
                    true
                } else if size < MIN_PRIVATE_KEY_LEN {
                    false
                } else {
                    check_private_key(file.hash, can_hold_keys(path), &mut loaded)?
                }
            }
            (_, Some(known)) if known.kind == Kind::Sealed => true,
            // Somebody may fill what was empty, or put a key where a word was.
            (_, Some(known)) if is_secret(path) => {
                size > 0
                    && file.hash != known.hash
                    && lookup_size(view, &mut store_sizes, known.hash)?.ok_or_else(|| missing("File content", known.hash))? == 0
            }
            (_, Some(known)) => {
                if file.hash == known.hash || size < MIN_PRIVATE_KEY_LEN {
                    false
                } else {
                    let is_key_path = can_hold_keys(path);
                    check_private_key(file.hash, is_key_path, &mut loaded)? && !check_private_key(known.hash, is_key_path, &mut loaded)?
                }
            }
        };
        if can_be_read {
            left_out.insert(path.clone(), "has secrets in it, and the hub only takes them sealed. If this computer doesn't do that by itself, its Knujia is too old: ask the person to install the newest one".into());
            continue;
        }
        if let Some(data) = sent {
            draft.new.blobs.insert(file.hash, data.clone());
        }
        edits.insert(path.clone(), Some(file));
    }
    if edits.is_empty() {
        return Ok((desk.tree, left_out));
    }
    loop {
        let applied = draft.apply(desk.tree, &edits)?;
        if applied.collisions.is_empty() {
            return Ok((applied.tree, left_out));
        }
        for path in applied.collisions {
            edits.remove(&path);
            left_out.insert(path, "its name clashes with another file or directory (upper and lower case count as the same)".into());
        }
    }
}

/// What the directory of an agent should hold now: its work, or trunk if it has none. In the folder that the
/// project was made of, what isn't there of its beginning was deleted, until it has heard what that is.
pub fn place(view: &View, who: &str, held: &Held, desk: &Desk) -> Result<Move> {
    let (workspace, tree, on) = if desk.stays {
        (held.work, held.tree, None)
    } else if let Some((id, w_tree, base)) = view.row::<(WorkspaceId, Hash, ChangeId)>(
        "SELECT id, tree, base FROM workspaces WHERE id = (SELECT workspace FROM agents WHERE name = ?1) AND state = 'active'",
        (who,),
    )? {
        let hash: Hash = view.value("SELECT hash FROM changes WHERE id = ?1", (base,))?
            .ok_or_else(|| err!("not_found", "There is no {base} in this project.").status(404))?;
        (Some(id), w_tree, Some((base, hash)))
    } else {
        let (id, hash, head_tree): (ChangeId, Hash, Hash) = view.row("SELECT id, hash, tree FROM changes ORDER BY id DESC LIMIT 1", ())?
            .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))?;
        (None, head_tree, Some((id, hash)))
    };
    let mut files: Edits = if held.tree == tree {
        Edits::new()
    } else if held.left_out.is_empty() {
        diff_trees(view, held.tree, tree)?.into_iter().map(|d| (d.path, d.after)).collect()
    } else {
        diff_trees(view, held.tree, tree)?
            .into_iter()
            .filter(|d| !held.left_out.contains_key(&d.path))
            .map(|d| (d.path, d.after))
            .collect()
    };
    let mut left_out: Edits = if held.left_out.is_empty() {
        Edits::new()
    } else {
        held.left_out.keys().map(|path| Ok((path.clone(), find(view, tree, path)?))).collect::<Result<_>>()?
    };
    if desk.tree == *EMPTY_TREE && !desk.not_offered.is_empty() {
        for (path, has) in &desk.not_offered {
            match find(view, tree, path)? {
                // It has to hear that too.
                None if !files.contains_key(path) => _ = left_out.insert(path.clone(), None),
                Some(file) if file != *has => _ = files.insert(path.clone(), Some(file)),
                _ => {}
            }
        }
    }
    if !files.is_empty()
        && let Some(Json((stamp, begun))) = view.value::<Json<(u64, ChangeId)>>("SELECT value FROM settings WHERE key = 'made_of'", ())?
        && stamp == desk.stamp
    {
        let begun_tree: Hash = view.value("SELECT tree FROM changes WHERE id = ?1", (begun,))?
            .ok_or_else(|| err!("not_found", "There is no {begun} in this project.").status(404))?;
        if held.tree != begun_tree {
            for d in diff_trees(view, held.tree, begun_tree)? {
                if d.before.is_none() && files.get(&d.path) == Some(&d.after) {
                    left_out.extend(files.remove_entry(&d.path));
                }
            }
        }
    }
    Ok(Move { workspace, tree, on, files, left_out })
}

/// What travels with an answer. The client asks for the rest.
const SENT_ALONG: usize = 8 << 20;

pub fn contents(view: &View, to: &Move) -> Result<Vec<(Hash, Arc<[u8]>)>> {
    if to.files.is_empty() {
        return Ok(vec![]);
    }
    if to.files.len() == 1 {
        let Some(Some(file)) = to.files.values().next() else { return Ok(vec![]) };
        return if view.size(file.hash)? as usize <= SENT_ALONG {
            Ok(vec![(file.hash, view.blob(file.hash)?)])
        } else {
            Ok(vec![])
        };
    }
    let hashes: BTreeSet<Hash> = to.files.values().flatten().map(|f| f.hash).collect();
    let mut blobs: Vec<(Hash, Arc<[u8]>)> = Vec::with_capacity(hashes.len().min(64));
    let mut total = 0;
    for hash in hashes {
        total += view.size(hash)? as usize;
        if total > SENT_ALONG {
            break;
        }
        blobs.push((hash, view.blob(hash)?));
    }
    Ok(blobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Caller;
    use crate::project::Project;
    use knujia_core::commands::Start;
    use knujia_core::ids::TaskId;
    use knujia_core::objects::{FileRef, NewObjects};
    use knujia_core::sealed::Keys;
    use std::hint::black_box;
    use std::time::Instant;

    fn reset_blob_reads() {
        APPLY_BLOB_READS.with(|c| c.set(0));
    }

    fn take_blob_reads() -> usize {
        APPLY_BLOB_READS.with(|c| c.replace(0))
    }

    fn open_project() -> (tempfile::TempDir, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        (dir, project)
    }

    fn add_agent(tx: &Tx, name: &str, person: bool) -> Result<()> {
        tx.run(
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES (?1, ?2, '', 's', 1, 1, 1, ?3)",
            (name, person, if person { name } else { "" }),
        )?;
        Ok(())
    }

    fn store_blobs(tx: &Tx, items: &[&[u8]]) -> Result<Vec<Hash>> {
        let mut new = NewObjects::default();
        let mut hashes = Vec::with_capacity(items.len());
        for bytes in items {
            let data: Arc<[u8]> = (*bytes).into();
            let hash = Hash::of(&data);
            new.blobs.insert(hash, data);
            hashes.push(hash);
        }
        let packed = tx.pack(new)?;
        assert!(tx.put(&packed)?);
        Ok(hashes)
    }

    fn build_tree(tx: &Tx, base: Hash, entries: &[(&str, Kind, &[u8])]) -> Result<Hash> {
        let mut draft = Draft::new(&**tx);
        let mut edits = Edits::new();
        for (path, kind, bytes) in entries {
            let hash = draft.put_blob(*bytes);
            edits.insert((*path).to_string(), Some(FileRef { kind: *kind, hash }));
        }
        let tree = draft.apply(base, &edits)?.tree;
        let packed = tx.pack(draft.new)?;
        assert!(tx.put(&packed)?);
        Ok(tree)
    }

    fn rust_source(seed: usize, target_len: usize) -> Vec<u8> {
        let mut out = String::with_capacity(target_len + 256);
        let mut block = 0usize;
        while out.len() < target_len {
            out.push_str(&format!(
                "pub fn desk_item_{seed}_{block}(x: usize, y: usize) -> usize {{\n    let v = x.wrapping_mul({}).wrapping_add(y ^ {block});\n    v ^ (v >> 5)\n}}\n\n",
                seed.wrapping_mul(37).wrapping_add(13),
            ));
            block += 1;
        }
        out.truncate(target_len);
        out.into_bytes()
    }

    // --- Verbatim reference implementations of original desk.rs logic ---

    fn ref_apply(view: &View, draft: &mut Draft, desk: &Desk, blobs: &Blobs) -> Result<(Hash, BTreeMap<String, String>)> {
        let mut left_out = BTreeMap::new();
        let mut missing = vec![];
        let mut edits = Edits::new();
        let gone = desk.edits.iter().filter(|(_, file)| file.is_none()).filter_map(|(path, _)| find(view, desk.tree, path).transpose());
        let gone = gone.map(|file| Ok(file?.hash)).collect::<Result<HashSet<Hash>>>()?;
        for (path, file) in &desk.edits {
            if let Some(problem) = path_problem(path) {
                left_out.insert(path.clone(), format!("its name {problem}"));
                continue;
            }
            if let Some(file) = file {
                let sent = blobs.get(&file.hash);
                let size = match sent {
                    Some(data) => data.len() as u64,
                    None if view.has(file.hash, false)? => view.size(file.hash)?,
                    None => {
                        missing.push(file.hash);
                        continue;
                    }
                };
                if size > MAX_FILE {
                    left_out.insert(path.clone(), format!("over the limit of {} MB", MAX_FILE >> 20));
                    continue;
                }
                if file.kind == Kind::Link
                    && let Some(problem) = match sent {
                        Some(target) => link_problem(target),
                        None => link_problem(&view.blob(file.hash)?),
                    }
                {
                    left_out.insert(path.clone(), format!("a link that {problem}"));
                    continue;
                }
                let (data, was) = (sent.cloned().map_or_else(|| view.blob(file.hash), Ok)?, find(view, desk.tree, path)?);
                let known = was.map_or_else(|| find(view, view.head()?.tree, path), |was| Ok(Some(was)))?;
                let can_be_read = match (file.kind, known) {
                    (Kind::Sealed, None) if gone.contains(&file.hash) => false,
                    (Kind::Sealed, _) => !is_sealed(&data, &was.map(|was| view.blob(was.hash)).transpose()?.unwrap_or_default()),
                    (_, None) => !gone.contains(&file.hash) && (is_secret(path) || is_private_key(path, &data)),
                    (_, Some(known)) if known.kind == Kind::Sealed => true,
                    (_, Some(known)) if is_secret(path) => !data.is_empty() && view.size(known.hash)? == 0,
                    (_, Some(known)) => is_private_key(path, &data) && !is_private_key(path, &view.blob(known.hash)?),
                };
                if can_be_read {
                    left_out.insert(path.clone(), "has secrets in it, and the hub only takes them sealed. If this computer doesn't do that by itself, its Knujia is too old: ask the person to install the newest one".into());
                    continue;
                }
                draft.new.blobs.extend(sent.map(|data| (file.hash, data.clone())));
            }
            edits.insert(path.clone(), *file);
        }
        if !missing.is_empty() {
            return Err(err!("missing_object", "The contents of {} files are missing.", missing.len()).status(409).with("missing", missing));
        }
        loop {
            let applied = draft.apply(desk.tree, &edits)?;
            if applied.collisions.is_empty() {
                return Ok((applied.tree, left_out));
            }
            for path in applied.collisions {
                edits.remove(&path);
                left_out.insert(path, "its name clashes with another file or directory (upper and lower case count as the same)".into());
            }
        }
    }

    fn ref_begins_on(view: &View, desk: &Desk, since: Hash) -> Result<Option<(Change, Vec<i64>)>> {
        if since == *EMPTY_TREE { back::stands_on(view, &desk.on) } else { Ok(None) }
    }

    fn ref_with_not_offered(view: &View, draft: &mut Draft, desk: &Desk, tree: Hash, since: Hash, begins: Option<&(Change, Vec<i64>)>) -> Result<Hash> {
        let from = match begins {
            Some((on, taken)) => back::tree_with(view, on, taken)?,
            None => since,
        };
        let mut edits = Edits::new();
        for path in desk.not_offered.keys().filter(|_| desk.tree == *EMPTY_TREE) {
            if let Some(file) = find(view, from, path)?.filter(|_| !desk.edits.contains_key(path)) {
                edits.insert(path.clone(), Some(file));
            }
        }
        Ok(draft.apply(tree, &edits)?.tree)
    }

    fn ref_is_older(view: &View, who: &str, desk: &Desk) -> Result<bool> {
        let now = work::current(view, who)?.filter(|now| now.review.is_none());
        Ok(desk.workspace.is_none() && now.is_some_and(|now| desk.on.first().is_some_and(|on| on.0 > now.base)))
    }

    fn ref_is_here(view: &View, who: &str, desk: &Desk, since: Hash, home: Home) -> Result<bool> {
        Ok(home == Home::Work && (work::current(view, who)?.is_none() || ref_begins_on(view, desk, since)?.is_some() && !view.is_person(who)?))
    }

    fn ref_home_of_a_person(view: &View, who: &str, desk: &Desk, since: Hash) -> Result<(Home, Workspace)> {
        if let Some(w) = view.first("WHERE id = ?1 AND agent = ?2 AND state = 'active'", (desk.workspace, who))? {
            return Ok((Home::Work, w));
        }
        let home = match work::current(view, who)? {
            Some(now) if now.review.is_some() => view.first("WHERE went_to = ?1 AND state = 'active'", (now.id,))?,
            now => now,
        };
        home.map_or_else(|| Ok((Home::New, on_top_of(view, who, since)?)), |home| Ok((Home::Work, home)))
    }

    fn ref_home_of(view: &View, who: &str, desk: &Desk, brought: Option<WorkspaceId>, since: Hash) -> Result<(Home, Workspace)> {
        if view.is_person(who)? {
            return ref_home_of_a_person(view, who, desk, since);
        }
        let mut id = brought.or(desk.workspace);
        while let Some(on) = view.value("SELECT went_to FROM workspaces WHERE id = ?1 AND went_to IS NOT NULL", (id,))? {
            id = Some(on);
        }
        let last: Option<Workspace> = view.first("WHERE id = ?1 AND agent = ?2", (id, who))?;
        if let Some(w) = last {
            match w.state {
                WorkState::Active => return Ok((Home::Work, w)),
                WorkState::Lost if w.review.map(|id| view.submission(id)).transpose()?.is_some_and(|s| s.state != Landing::Open) => {}
                WorkState::Lost => {
                    let gone: Option<i64> = view.value(
                        "SELECT 1 FROM tasks t WHERE id = ?1 AND (state <> 'open' OR EXISTS (SELECT 1 FROM workspaces WHERE task = t.id AND id > ?2))",
                        (w.task, w.id),
                    )?;
                    return Ok((if gone.is_some() { Home::Old } else { Home::Back }, w));
                }
                WorkState::Landed | WorkState::Closed => {}
            }
        }
        let is_older = ref_is_older(view, who, desk)?;
        let now = work::current(view, who)?.filter(|now| !is_older && (now.is_loose() || (desk.workspace.is_none() && now.review.is_none())));
        match now {
            Some(w) => Ok((Home::Work, w)),
            None => Ok((Home::New, work::blank(view, who)?)),
        }
    }

    fn ref_find_home(view: &View, who: &str, desk: &Desk, brought: Option<WorkspaceId>, since: Hash) -> Result<(Home, Workspace)> {
        let (home, mut w) = ref_home_of(view, who, desk, brought, since)?;
        if home == Home::New && let Some((on, _)) = ref_begins_on(view, desk, since)? {
            (w.base, w.base_tree, w.tree) = (on.id, on.tree, on.tree);
        }
        Ok((home, w))
    }

    fn ref_plan(view: &View, who: &str, desk: &Desk, blobs: &Blobs) -> Result<Plan> {
        let (since, turn, brought) = last_heard(view, who, desk)?;
        if desk.tree != *EMPTY_TREE && !desk.on.first().map_or(Ok(true), |on| back::is_on_trunk(view, *on))? {
            return Err(unknown());
        }
        if !view.has(since, true)? || !view.has(desk.tree, true)? {
            return Err(unknown());
        }
        let mut draft = Draft::new(view);
        let (tree, left_out) = ref_apply(view, &mut draft, desk, blobs)?;
        let begins = ref_begins_on(view, desk, since)?;
        let tree = ref_with_not_offered(view, &mut draft, desk, tree, since, begins.as_ref())?;
        let (home, before) = ref_find_home(view, who, desk, brought, since)?;
        let held = Held { tree, work: (home != Home::New).then_some(before.id), left_out, since };
        let (tree, forgotten) = forget::without(view, &mut draft, since, tree, vec![])?;
        let mut after = before.clone();
        let (mut collided, mut seen, mut apart) = (vec![], None, None);
        let is_here = ref_is_here(view, who, desk, since, home)?;
        if let Some((on, taken)) = begins {
            let there = |tree: Hash, path: &str| find(&draft, tree, path);
            let mut missing = Edits::new();
            for d in diff_trees(&draft, before.base_tree, before.tree)? {
                let now = there(tree, &d.path)?;
                if now == d.before || now == there(on.tree, &d.path)? {
                    missing.insert(d.path, d.after);
                }
            }
            let edits = [before.base_tree, draft.apply(before.base_tree, &missing)?.tree];
            after = Workspace { base: on.id, base_tree: on.tree, tree: taken::add(&mut draft, tree, edits)?.0, ..after };
            after.taken.0.extend(taken.into_iter().filter(|id| !before.taken.contains(id)));
        } else if before.tree == since {
            after.tree = tree;
        } else if held.is_news() {
            let (tree, merged) = merging::merge(view, &mut draft, &before, since, tree, before.tree)?;
            after.tree = tree;
            collided = merged.conflicts;
            if view.is_person(who)? {
                let has = as_seen(view, &before, since, desk.stamp)?.map(|w| Workspace { tree: held.tree, ..w });
                if collided.is_empty() {
                    seen = has;
                } else if let Some(has) = has {
                    after = has;
                } else {
                    after.tree = taken::add(&mut draft, before.tree, [since, held.tree])?.0;
                    let tree = taken::add(&mut draft, held.tree, [after.tree, before.tree])?.0;
                    apart = Some(Workspace { tree, ..on_top_of(view, who, since)? });
                }
                collided.clear();
            }
        }
        after.conflicts.0 = merging::unsettled(&draft, after.tree, &before.conflicts, &collided)?;
        let is_back = home == Home::Back && (held.is_news() || !desk.stays);
        let arrival = (after.tree != before.tree || after.conflicts.0 != before.conflicts.0 || is_back || is_here).then_some((home, before, after));
        let mut packed = view.pack(draft.new)?;
        packed.relies_on(held.tree);
        Ok(Plan { is_new: desk.stamp != 0 && (held.is_news() || desk.turn > turn), held, forgotten, packed, arrival, seen, apart })
    }

    fn ref_place(view: &View, who: &str, held: &Held, desk: &Desk) -> Result<Move> {
        let (workspace, tree, on) = match work::current(view, who)? {
            _ if desk.stays => (held.work, held.tree, None),
            Some(w) => (Some(w.id), w.tree, Some(view.get_change(w.base)?)),
            None => (None, view.head()?.tree, Some(view.head()?)),
        };
        let deltas = diff_trees(view, held.tree, tree)?.into_iter().filter(|d| !held.left_out.contains_key(&d.path));
        let mut files: Edits = deltas.map(|d| (d.path, d.after)).collect();
        let mut left_out: Edits = held.left_out.keys().map(|path| Ok((path.clone(), find(view, tree, path)?))).collect::<Result<_>>()?;
        for (path, has) in desk.not_offered.iter().filter(|_| desk.tree == *EMPTY_TREE) {
            match find(view, tree, path)? {
                None if !files.contains_key(path) => _ = left_out.insert(path.clone(), None),
                Some(file) if file != *has => _ = files.insert(path.clone(), Some(file)),
                _ => {}
            }
        }
        if let Some(Json((stamp, begun))) = view.value::<Json<(u64, ChangeId)>>("SELECT value FROM settings WHERE key = 'made_of'", ())?
            && stamp == desk.stamp
        {
            let gone = diff_trees(view, held.tree, view.get_change(begun)?.tree)?.into_iter().filter(|d| d.before.is_none() && files.get(&d.path) == Some(&d.after));
            for d in gone.collect::<Vec<_>>() {
                left_out.extend(files.remove_entry(&d.path));
            }
        }
        Ok(Move { workspace, tree, on: on.map(|c| (c.id, c.hash)), files, left_out })
    }

    fn ref_contents(view: &View, to: &Move) -> Result<Vec<(Hash, Arc<[u8]>)>> {
        let mut blobs: Vec<(Hash, Arc<[u8]>)> = vec![];
        let mut total = 0;
        for hash in to.files.values().flatten().map(|f| f.hash).collect::<BTreeSet<_>>() {
            total += view.size(hash)? as usize;
            if total > SENT_ALONG {
                break;
            }
            blobs.push((hash, view.blob(hash)?));
        }
        Ok(blobs)
    }

    fn assert_apply_eq(view: &View, desk: &Desk, blobs: &Blobs, label: &str) {
        let mut d_got = Draft::new(view);
        let mut d_ref = Draft::new(view);
        let got = apply(view, &mut d_got, desk, blobs);
        let want = ref_apply(view, &mut d_ref, desk, blobs);
        match (got, want) {
            (Ok(g), Ok(w)) => {
                assert_eq!(g, w, "apply ok mismatch: {label}");
                let g_keys: BTreeSet<Hash> = d_got.new.blobs.keys().copied().collect();
                let w_keys: BTreeSet<Hash> = d_ref.new.blobs.keys().copied().collect();
                assert_eq!(g_keys, w_keys, "apply new.blobs mismatch: {label}");
            }
            (Err(ge), Err(we)) => {
                assert_eq!((&*ge, ge.status), (&*we, we.status), "apply err mismatch: {label}");
            }
            (g, w) => panic!("apply result kind mismatch ({label}): got={g:?} want={w:?}"),
        }
    }

    fn strip_ws_timestamps(w: &Workspace) -> Workspace {
        Workspace { at: 0, updated: 0, ..w.clone() }
    }

    fn assert_plan_eq(view: &View, who: &str, desk: &Desk, blobs: &Blobs, label: &str) {
        let got = plan(view, who, desk, blobs);
        let want = ref_plan(view, who, desk, blobs);
        match (got, want) {
            (Ok(g), Ok(w)) => {
                assert_eq!(g.is_new, w.is_new, "plan.is_new mismatch: {label}");
                assert_eq!((g.held.tree, g.held.work, &g.held.left_out, g.held.since), (w.held.tree, w.held.work, &w.held.left_out, w.held.since), "plan.held mismatch: {label}");
                assert_eq!(g.forgotten, w.forgotten, "plan.forgotten mismatch: {label}");
                assert_eq!(
                    g.arrival.as_ref().map(|(h, b, a)| (*h, strip_ws_timestamps(b), strip_ws_timestamps(a))),
                    w.arrival.as_ref().map(|(h, b, a)| (*h, strip_ws_timestamps(b), strip_ws_timestamps(a))),
                    "plan.arrival mismatch: {label}",
                );
                assert_eq!(g.seen.as_ref().map(strip_ws_timestamps), w.seen.as_ref().map(strip_ws_timestamps), "plan.seen mismatch: {label}");
                assert_eq!(g.apart.as_ref().map(strip_ws_timestamps), w.apart.as_ref().map(strip_ws_timestamps), "plan.apart mismatch: {label}");
            }
            (Err(ge), Err(we)) => {
                assert_eq!((&*ge, ge.status), (&*we, we.status), "plan err mismatch: {label}");
            }
            (Ok(_), Err(we)) => panic!("plan mismatch ({label}): got Ok, want Err({we:?})"),
            (Err(ge), Ok(_)) => panic!("plan mismatch ({label}): got Err({ge:?}), want Ok"),
        }
    }

    fn assert_place_and_contents_eq(view: &View, who: &str, held: &Held, desk: &Desk, label: &str) {
        let got = place(view, who, held, desk).unwrap();
        let want = ref_place(view, who, held, desk).unwrap();
        assert_eq!(
            (got.workspace, got.tree, got.on, &got.files, &got.left_out),
            (want.workspace, want.tree, want.on, &want.files, &want.left_out),
            "place mismatch: {label}",
        );
        let got_c = contents(view, &got).unwrap();
        let want_c = ref_contents(view, &want).unwrap();
        assert_eq!(got_c, want_c, "contents mismatch: {label}");
    }

    #[test]
    fn apply_matches_reference_across_missing_paths_limits_links_secrets_keys_sealed_renames_and_collisions() {
        let (_dir, project) = open_project();
        let keys = Keys::new(&[[7u8; 32]]);
        let sealed_env = keys.seal(true, b"PORT=3000\nAPI_KEY=super_secret_123\n", b"").unwrap();
        let sealed_env_with_open = keys.seal(true, b"# for all\nPORT=3000\nAPI_KEY=super_secret_456\n", b"# for all\nPORT=3000\n").unwrap();
        let open_env = b"# for all\nPORT=3000\n".to_vec();
        let pem_key = b"some header\n-----BEGIN PRIVATE KEY-----\nabcdef\n-----END PRIVATE KEY-----\n".to_vec();
        let pem_key_2 = b"other header\n-----BEGIN RSA PRIVATE KEY-----\n123456\n-----END RSA PRIVATE KEY-----\n".to_vec();
        let raw_key = b"-----BEGIN PRIVATE KEY-----\nabcdef\n-----END PRIVATE KEY-----\n".to_vec();
        let raw_key_2 = b"-----BEGIN EC PRIVATE KEY-----\n987654\n-----END EC PRIVATE KEY-----\n".to_vec();
        let not_key_line2 = b"hello\n-----BEGIN PRIVATE KEY-----\n".to_vec();
        let regular_a = b"plain file contents a\n".to_vec();
        let regular_b = b"plain file contents b\n".to_vec();
        let tiny_15 = b"PRIVATE KEY----".to_vec();
        let tiny_16 = b"PRIVATE KEY-----".to_vec();
        let link_ok = b"../target.txt".to_vec();
        let link_empty = b"".to_vec();
        let link_nul = b"bad\0target".to_vec();
        let link_long = vec![b'x'; 1001];
        let oversized_hash = Hash::of(b"oversized-placeholder");

        let (base_tree, head_tree) = project
            .write(|tx| {
                // Insert oversized metadata row (no need to allocate 65 MB).
                tx.run(
                    "INSERT INTO objects (hash, is_tree, size, data) VALUES (?1, 0, ?2, ?3)",
                    (oversized_hash, (MAX_FILE + 1) as i64, &b""[..]),
                )?;
                store_blobs(
                    tx,
                    &[
                        &sealed_env,
                        &sealed_env_with_open,
                        &open_env,
                        &pem_key,
                        &pem_key_2,
                        &raw_key,
                        &raw_key_2,
                        &not_key_line2,
                        &regular_a,
                        &regular_b,
                        &tiny_15,
                        &tiny_16,
                        &link_ok,
                        &link_empty,
                        &link_nul,
                        &link_long,
                        b"",
                    ],
                )?;

                let base = build_tree(
                    tx,
                    *EMPTY_TREE,
                    &[
                        ("src/existing.txt", Kind::File, &regular_a),
                        ("src/move_me.txt", Kind::File, &regular_b),
                        ("src/move_key.pem", Kind::File, &pem_key),
                        ("src/move_sealed.env", Kind::Sealed, &sealed_env),
                        ("src/move_secret.env", Kind::File, &open_env),
                        ("existing.env", Kind::File, &open_env),
                        ("empty.env", Kind::File, b""),
                        ("sealed.env", Kind::Sealed, &sealed_env),
                        ("open_to_sealed.env", Kind::File, &open_env),
                        ("already_key.txt", Kind::File, &raw_key),
                        ("already_key.pem", Kind::File, &pem_key),
                        ("not_key.txt", Kind::File, &regular_a),
                        ("case/File.txt", Kind::File, &regular_a),
                        ("dir/sub.txt", Kind::File, &regular_a),
                    ],
                )?;
                tx.add_change(Change { summary: "base".into(), ..Change::new(ChangeKind::Land, base) })?;
                // Head has extra files not in base_tree (tests was == None, known == Some(head_file)).
                let head = build_tree(
                    tx,
                    base,
                    &[
                        ("head_only.txt", Kind::File, &regular_a),
                        ("head_only_open.env", Kind::File, &open_env),
                        ("head_only_empty.env", Kind::File, b""),
                        ("head_only_sealed.env", Kind::Sealed, &sealed_env),
                        ("head_only_key.txt", Kind::File, &raw_key),
                    ],
                )?;
                tx.add_change(Change { summary: "head".into(), ..Change::new(ChangeKind::Land, head) })?;
                Ok((base, head))
            })
            .unwrap();
        let _ = head_tree;

        project
            .read(|view| {
                let f = |kind, bytes: &[u8]| Some(FileRef { kind, hash: Hash::of(bytes) });
                let empty_blobs = Blobs::new();

                // 1. Empty edits.
                assert_apply_eq(view, &Desk { tree: base_tree, ..Desk::default() }, &empty_blobs, "empty edits");
                assert_apply_eq(view, &Desk { tree: *EMPTY_TREE, ..Desk::default() }, &empty_blobs, "empty tree empty edits");

                // 2. Missing blobs mixed with path_problem, oversized, duplicates, deletions, and existing blobs.
                let miss1 = Hash::of(b"never-stored-1");
                let miss2 = Hash::of(b"never-stored-2");
                let mut edits = Edits::new();
                edits.insert("".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(b"ignored-bad-path") }));
                edits.insert(".git/config".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(b"ignored-git-path") }));
                edits.insert("a_miss1.txt".into(), Some(FileRef { kind: Kind::File, hash: miss1 }));
                edits.insert("b_ok.txt".into(), f(Kind::File, &regular_a));
                edits.insert("c_oversized.bin".into(), Some(FileRef { kind: Kind::File, hash: oversized_hash }));
                edits.insert("d_miss2.txt".into(), Some(FileRef { kind: Kind::File, hash: miss2 }));
                edits.insert("e_miss1_dup.txt".into(), Some(FileRef { kind: Kind::File, hash: miss1 }));
                edits.insert("src/existing.txt".into(), None);
                assert_apply_eq(view, &Desk { tree: base_tree, edits, ..Desk::default() }, &empty_blobs, "missing with mixed");

                // 3. Path problems, oversized, bad & valid links (both sent and from store).
                let mut edits = Edits::new();
                let mut blobs = Blobs::new();
                edits.insert("a/../b".into(), f(Kind::File, &regular_a));
                edits.insert("a//b".into(), f(Kind::File, &regular_a));
                edits.insert("big.bin".into(), Some(FileRef { kind: Kind::File, hash: oversized_hash }));
                edits.insert("link_empty_store".into(), f(Kind::Link, &link_empty));
                edits.insert("link_nul_store".into(), f(Kind::Link, &link_nul));
                edits.insert("link_long_store".into(), f(Kind::Link, &link_long));
                edits.insert("link_ok_store".into(), f(Kind::Link, &link_ok));
                let sent_link_bad: Arc<[u8]> = b"sent\0bad".as_slice().into();
                let sent_link_ok: Arc<[u8]> = b"sent/ok".as_slice().into();
                edits.insert("link_bad_sent".into(), Some(FileRef { kind: Kind::Link, hash: Hash::of(&sent_link_bad) }));
                edits.insert("link_ok_sent".into(), Some(FileRef { kind: Kind::Link, hash: Hash::of(&sent_link_ok) }));
                blobs.insert(Hash::of(&sent_link_bad), sent_link_bad);
                blobs.insert(Hash::of(&sent_link_ok), sent_link_ok);
                assert_apply_eq(view, &Desk { tree: base_tree, edits, ..Desk::default() }, &blobs, "paths limits links");

                // 4. All sealed, secret, private key, and rename (gone) arms.
                let mut edits = Edits::new();
                // Deletions to populate `gone`:
                edits.insert("src/move_me.txt".into(), None);
                edits.insert("src/move_key.pem".into(), None);
                edits.insert("src/move_sealed.env".into(), None);
                edits.insert("src/move_secret.env".into(), None);
                // Renames matching `gone`:
                edits.insert("dst/moved_me.txt".into(), f(Kind::File, &regular_b));
                edits.insert("dst/moved_key.pem".into(), f(Kind::File, &pem_key));
                edits.insert("dst/moved_sealed.env".into(), f(Kind::Sealed, &sealed_env));
                edits.insert("dst/moved_secret.env".into(), f(Kind::File, &open_env));
                // Sealed arms:
                edits.insert("new_sealed_ok.env".into(), f(Kind::Sealed, &sealed_env));
                edits.insert("new_sealed_bad.env".into(), f(Kind::Sealed, &open_env)); // unsealed plaintext!
                edits.insert("sealed.env".into(), f(Kind::Sealed, &sealed_env)); // unchanged sealed (was.hash == file.hash)
                edits.insert("open_to_sealed.env".into(), f(Kind::Sealed, &sealed_env_with_open)); // was open, keeps open lines
                edits.insert("head_only_open.env".into(), f(Kind::Sealed, &open_env)); // was == None, known == Some(head) with SAME hash!
                // Secret path arms:
                edits.insert("brand_new.env".into(), f(Kind::File, &open_env));
                edits.insert("brand_new_empty.env".into(), f(Kind::File, b""));
                edits.insert("existing.env".into(), f(Kind::File, &regular_b)); // already open & non-empty
                edits.insert("empty.env".into(), f(Kind::File, &regular_a)); // was empty -> filled -> rejected!
                edits.insert("head_only_empty.env".into(), f(Kind::File, b"")); // still empty -> ok!
                edits.insert("head_only_sealed.env".into(), f(Kind::File, &sealed_env)); // known.kind == Sealed, file.kind == File, SAME hash -> rejected!
                // Private key arms:
                edits.insert("new_key.pem".into(), f(Kind::File, &pem_key));
                edits.insert("new_clean.pem".into(), f(Kind::File, &regular_a));
                edits.insert("new_raw_key.txt".into(), f(Kind::File, &raw_key));
                edits.insert("new_line2_key.txt".into(), f(Kind::File, &not_key_line2));
                edits.insert("new_tiny15.pem".into(), f(Kind::File, &tiny_15));
                edits.insert("new_tiny16.pem".into(), f(Kind::File, &tiny_16));
                edits.insert("new_tiny16.txt".into(), f(Kind::File, &tiny_16));
                edits.insert("already_key.txt".into(), f(Kind::File, &raw_key_2)); // both keys -> allowed
                edits.insert("already_key.pem".into(), f(Kind::File, &pem_key)); // unchanged key -> allowed
                edits.insert("not_key.txt".into(), f(Kind::File, &raw_key)); // non-key -> key -> rejected!
                edits.insert("head_only.txt".into(), f(Kind::File, &regular_a)); // unchanged vs head -> allowed
                edits.insert("head_only_key.txt".into(), f(Kind::File, &raw_key_2)); // known on head is key -> allowed
                edits.insert("src/existing.txt".into(), f(Kind::File, &regular_a)); // unchanged vs desk.tree -> allowed
                // Shared hash across multiple paths (.txt and .pem):
                edits.insert("shared1.txt".into(), f(Kind::File, &not_key_line2));
                edits.insert("shared2.pem".into(), f(Kind::File, &not_key_line2));
                edits.insert("shared3.txt".into(), f(Kind::File, &not_key_line2));
                edits.insert("shared4.pem".into(), f(Kind::File, &not_key_line2));
                // Case collisions and file/dir collision:
                edits.insert("case/file.txt".into(), f(Kind::File, &regular_b));
                edits.insert("dir".into(), f(Kind::File, &regular_b));
                edits.insert("new_clash/Alpha.txt".into(), f(Kind::File, &regular_a));
                edits.insert("new_clash/alpha.txt".into(), f(Kind::File, &regular_b));
                assert_apply_eq(view, &Desk { tree: base_tree, edits, ..Desk::default() }, &empty_blobs, "all arms");

                // 5. Deletions-only edits (lazy gone should never even be needed).
                let mut edits = Edits::new();
                edits.insert("src/existing.txt".into(), None);
                edits.insert("src/move_me.txt".into(), None);
                assert_apply_eq(view, &Desk { tree: base_tree, edits, ..Desk::default() }, &empty_blobs, "deletions only");

                // 6. Empty base tree with new files & deletions.
                let mut edits = Edits::new();
                edits.insert("head_only.txt".into(), f(Kind::File, &regular_a));
                edits.insert("head_only_sealed.env".into(), f(Kind::File, &regular_a));
                edits.insert("brand_new.env".into(), f(Kind::File, &open_env));
                edits.insert("ghost.txt".into(), None);
                assert_apply_eq(view, &Desk { tree: *EMPTY_TREE, edits, ..Desk::default() }, &empty_blobs, "from empty tree");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn apply_random_edits_match_reference_without_losing_work() {
        const SEED: u64 = 0x50b0_de5c_2027_0102;
        let (_dir, project) = open_project();
        let keys = Keys::new(&[[9u8; 32]]);
        let pool: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"short".to_vec(),
            b"PRIVATE KEY----".to_vec(),
            b"PRIVATE KEY-----".to_vec(),
            b"-----BEGIN PRIVATE KEY-----\nabc\n".to_vec(),
            b"prefix\n-----BEGIN RSA PRIVATE KEY-----\nxyz\n".to_vec(),
            b"PORT=3000\n".to_vec(),
            keys.seal(true, b"SECRET=val1\nPORT=3000\n", b"").unwrap(),
            keys.seal(true, b"SECRET=val2\nPORT=3000\n", b"PORT=3000\n").unwrap(),
            b"../valid/link".to_vec(),
            b"bad\0link".to_vec(),
            rust_source(1, 512),
            rust_source(2, 512),
        ];
        let paths = [
            "a.txt", "A.txt", "b.pem", "c.key", ".env", "sub/.env.local", "open.env", "sealed.env",
            "d/e.txt", "d", "link1", ".git/bad", "empty.env", "head.txt", "miss.txt",
        ];

        let mut state = SEED;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };

        let (base_tree, _head_tree) = project
            .write(|tx| {
                let slices: Vec<&[u8]> = pool.iter().map(Vec::as_slice).collect();
                store_blobs(tx, &slices)?;
                let base = build_tree(
                    tx,
                    *EMPTY_TREE,
                    &[
                        ("a.txt", Kind::File, &pool[11]),
                        ("b.pem", Kind::File, &pool[5]),
                        ("open.env", Kind::File, &pool[6]),
                        ("empty.env", Kind::File, &pool[0]),
                        ("sealed.env", Kind::Sealed, &pool[7]),
                        ("d/e.txt", Kind::File, &pool[12]),
                    ],
                )?;
                tx.add_change(Change { summary: "base".into(), ..Change::new(ChangeKind::Land, base) })?;
                let head = build_tree(tx, base, &[("head.txt", Kind::File, &pool[4])])?;
                tx.add_change(Change { summary: "head".into(), ..Change::new(ChangeKind::Land, head) })?;
                Ok((base, head))
            })
            .unwrap();

        project
            .read(|view| {
                for round in 0..40usize {
                    let tree = if round % 5 == 0 { *EMPTY_TREE } else { base_tree };
                    let count = 1 + (next() % 10) as usize;
                    let mut edits = Edits::new();
                    let mut blobs = Blobs::new();
                    for _ in 0..count {
                        let path = paths[(next() as usize) % paths.len()].to_string();
                        if next() % 5 == 0 {
                            edits.insert(path, None);
                            continue;
                        }
                        let kind = match next() % 4 {
                            0 => Kind::File,
                            1 => Kind::Executable,
                            2 => Kind::Link,
                            _ => Kind::Sealed,
                        };
                        if next() % 17 == 0 {
                            let miss = Hash::of(&next().to_le_bytes());
                            edits.insert(path, Some(FileRef { kind, hash: miss }));
                        } else {
                            let data = &pool[(next() as usize) % pool.len()];
                            let hash = Hash::of(data);
                            if next() % 2 == 0 {
                                blobs.insert(hash, data.as_slice().into());
                            }
                            edits.insert(path, Some(FileRef { kind, hash }));
                        }
                    }
                    let desk = Desk { tree, edits, ..Desk::default() };
                    assert_apply_eq(view, &desk, &blobs, &format!("seed={SEED} round={round}"));
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn plan_place_and_contents_match_reference_across_agent_person_and_edge_cases() {
        let (_dir, project) = open_project();
        let file_a = b"line 1\nline 2\nline 3\n".to_vec();
        let file_a_ann = b"line 1 ann\nline 2\nline 3\n".to_vec();
        let file_a_pat = b"line 1 pat\nline 2\nline 3\n".to_vec();
        let file_b = b"beta content\n".to_vec();
        let file_c = b"gamma content\n".to_vec();
        let file_d = b"delta content\n".to_vec();

        let (c2, c3, w_ann, w_lost_open, w_lost_taken, w_went_from, w_pat, big_tree) = project
            .write(|tx| {
                add_agent(tx, "ann", false)?;
                add_agent(tx, "ben", false)?;
                add_agent(tx, "pat", true)?;

                let t2 = build_tree(tx, *EMPTY_TREE, &[("a.txt", Kind::File, &file_a), ("b.txt", Kind::File, &file_b)])?;
                let c2 = tx.add_change(Change { summary: "c2".into(), ..Change::new(ChangeKind::Land, t2) })?;
                let t3 = build_tree(tx, t2, &[("c.txt", Kind::File, &file_c)])?;
                let c3 = tx.add_change(Change { summary: "c3".into(), ..Change::new(ChangeKind::Land, t3) })?;

                // Active workspace for ann on c2 with an edit on a.txt.
                let ann_tree = build_tree(tx, t2, &[("a.txt", Kind::File, &file_a_ann)])?;
                let mut w_ann = Workspace { base: c2.id, base_tree: c2.tree, tree: ann_tree, ..work::blank(tx, "ann")? };
                work::open(tx, &mut w_ann)?;
                work::is_on(tx, &w_ann)?;

                // Lost workspace for ann on an open task (Home::Back).
                let t_open = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('open', '', 1, 'open', 'pat', '', 1, 1)", ())?);
                let mut w_lost_open = Workspace { task: Some(t_open), base: c2.id, base_tree: c2.tree, tree: c2.tree, ..work::blank(tx, "ann")? };
                work::open(tx, &mut w_lost_open)?;
                work::close(tx, &w_lost_open, WorkState::Lost)?;

                // Lost workspace for ann on a task taken by ben (Home::Old).
                let t_taken = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('taken', '', 1, 'taken', 'ben', 'pat', '', 1, 1)", ())?);
                let mut w_lost_taken = Workspace { task: Some(t_taken), base: c2.id, base_tree: c2.tree, tree: c2.tree, ..work::blank(tx, "ann")? };
                work::open(tx, &mut w_lost_taken)?;
                work::close(tx, &w_lost_taken, WorkState::Lost)?;

                // Closed workspace with went_to chain -> w_ann.
                let mut w_went_from = work::blank(tx, "ann")?;
                work::open(tx, &mut w_went_from)?;
                work::close(tx, &w_went_from, WorkState::Closed)?;
                tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (w_ann.id, w_went_from.id))?;

                // Desk history for overtaken check.
                tx.run("INSERT INTO desks (agent, stamp, turn, tree, work, at) VALUES ('ann', 77, 5, ?1, ?2, ?3)", (c2.tree, w_ann.id, now()))?;

                // Person workspace for pat on c2, with checkpoint stamp 88 for as_seen test.
                let pat_tree = build_tree(tx, t2, &[("a.txt", Kind::File, &file_a_pat)])?;
                let mut w_pat = Workspace { base: c2.id, base_tree: c2.tree, tree: c2.tree, ..work::blank(tx, "pat")? };
                work::open(tx, &mut w_pat)?;
                work::is_on(tx, &w_pat)?;
                let pat_before = w_pat.clone();
                w_pat.tree = pat_tree;
                work::store(tx, Some(&pat_before), &mut w_pat, "", false)?;
                tx.run("UPDATE checkpoints SET stamp = 88 WHERE id = ?1", (w_pat.checkpoint,))?;

                // Tree with 3 x 3 MiB files to test SENT_ALONG (8 MiB) cutoff in `contents`.
                let mut big_draft = Draft::new(&**tx);
                let mut big_edits = Edits::new();
                for i in 0..4u8 {
                    let data = vec![i.wrapping_add(1); 3 << 20];
                    let h = big_draft.put_blob(data);
                    big_edits.insert(format!("big_{i}.bin"), Some(FileRef { kind: Kind::File, hash: h }));
                }
                let big_tree = big_draft.apply(*EMPTY_TREE, &big_edits)?.tree;
                assert!(tx.put(&tx.pack(big_draft.new)?)?);

                // Also add a `made_of` setting for stamp 555 at c2.
                tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('made_of', ?1)", (Json((555u64, c2.id)),))?;

                Ok((c2, c3, w_ann, w_lost_open, w_lost_taken, w_went_from, w_pat, big_tree))
            })
            .unwrap();

        project
            .read(|view| {
                let mut blobs = Blobs::new();
                blobs.insert(Hash::of(&file_d), file_d.as_slice().into());
                let mut edit_d = Edits::new();
                edit_d.insert("d.txt".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&file_d) }));

                // Plan cases for agent ann & ben.
                assert_plan_eq(view, "ann", &Desk { workspace: Some(w_ann.id), tree: w_ann.tree, on: vec![(c2.id, c2.hash)], ..Desk::default() }, &Blobs::new(), "ann idle");
                assert_plan_eq(view, "ann", &Desk { workspace: Some(w_ann.id), tree: w_ann.tree, edits: edit_d.clone(), on: vec![(c2.id, c2.hash)], stamp: 10, turn: 1, ..Desk::default() }, &blobs, "ann edit");
                assert_plan_eq(view, "ann", &Desk { workspace: Some(w_went_from.id), tree: w_ann.tree, edits: edit_d.clone(), ..Desk::default() }, &blobs, "ann went_to");
                assert_plan_eq(view, "ann", &Desk { workspace: Some(w_lost_open.id), tree: c2.tree, edits: edit_d.clone(), ..Desk::default() }, &blobs, "ann Home::Back");
                assert_plan_eq(view, "ann", &Desk { workspace: Some(w_lost_taken.id), tree: c2.tree, edits: edit_d.clone(), ..Desk::default() }, &blobs, "ann Home::Old");
                assert_plan_eq(view, "ben", &Desk { tree: c3.tree, edits: edit_d.clone(), on: vec![(c3.id, c3.hash)], ..Desk::default() }, &blobs, "ben Home::New");
                assert_plan_eq(view, "ann", &Desk { tree: c3.tree, on: vec![(c3.id, c3.hash)], ..Desk::default() }, &Blobs::new(), "ann is_older -> Home::New");
                assert_plan_eq(view, "ann", &Desk { tree: c2.tree, stamp: 77, turn: 2, ..Desk::default() }, &Blobs::new(), "ann overtaken");
                assert_plan_eq(view, "ann", &Desk { tree: Hash::of(b"no-such-tree"), ..Desk::default() }, &Blobs::new(), "ann unknown tree");

                // begins_on + not_offered (EMPTY_TREE).
                let mut not_offered = BTreeMap::new();
                not_offered.insert("b.txt".into(), FileRef { kind: Kind::File, hash: Hash::of(&file_b) });
                assert_plan_eq(
                    view,
                    "ann",
                    &Desk { tree: *EMPTY_TREE, edits: edit_d.clone(), not_offered: not_offered.clone(), on: vec![(c2.id, c2.hash)], ..Desk::default() },
                    &blobs,
                    "ann begins_on + not_offered",
                );
                assert_plan_eq(
                    view,
                    "ben",
                    &Desk { tree: *EMPTY_TREE, edits: edit_d.clone(), not_offered: not_offered.clone(), on: vec![(c2.id, c2.hash)], ..Desk::default() },
                    &blobs,
                    "ben begins_on Home::New",
                );

                // Person pat: clean edit, colliding edit with as_seen (stamp 88), colliding edit creating apart (stamp 99).
                let mut pat_conflict = Edits::new();
                let conflict_bytes = b"line 1 other\nline 2\nline 3\n".to_vec();
                let mut pat_blobs = Blobs::new();
                pat_blobs.insert(Hash::of(&conflict_bytes), conflict_bytes.as_slice().into());
                pat_conflict.insert("a.txt".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&conflict_bytes) }));
                assert_plan_eq(view, "pat", &Desk { workspace: Some(w_pat.id), tree: c2.tree, edits: pat_conflict.clone(), stamp: 88, turn: 1, ..Desk::default() }, &pat_blobs, "pat conflict as_seen");
                assert_plan_eq(view, "pat", &Desk { workspace: Some(w_pat.id), tree: c2.tree, edits: pat_conflict, stamp: 99, turn: 1, ..Desk::default() }, &pat_blobs, "pat conflict apart");

                // Place & contents cases:
                let held_ann_idle = Held { tree: w_ann.tree, work: Some(w_ann.id), left_out: BTreeMap::new(), since: w_ann.tree };
                assert_place_and_contents_eq(view, "ann", &held_ann_idle, &Desk { tree: w_ann.tree, stays: false, ..Desk::default() }, "ann place idle");
                assert_place_and_contents_eq(view, "ann", &held_ann_idle, &Desk { tree: w_ann.tree, stays: true, ..Desk::default() }, "ann place stays");

                let held_ann_behind = Held { tree: c2.tree, work: Some(w_ann.id), left_out: BTreeMap::from([("x.env".into(), "secret".into())]), since: c2.tree };
                assert_place_and_contents_eq(view, "ann", &held_ann_behind, &Desk { tree: c2.tree, ..Desk::default() }, "ann place diff + left_out");

                let held_ben_trunk = Held { tree: c2.tree, work: None, left_out: BTreeMap::new(), since: c2.tree };
                assert_place_and_contents_eq(view, "ben", &held_ben_trunk, &Desk { tree: c2.tree, ..Desk::default() }, "ben place on trunk");

                // not_offered in place when desk.tree == EMPTY_TREE.
                let mut not_off = BTreeMap::new();
                not_off.insert("b.txt".into(), FileRef { kind: Kind::File, hash: Hash::of(&file_b) });
                not_off.insert("a.txt".into(), FileRef { kind: Kind::File, hash: Hash::of(&file_a) });
                not_off.insert("deleted_on_trunk.txt".into(), FileRef { kind: Kind::File, hash: Hash::of(&file_d) });
                assert_place_and_contents_eq(
                    view,
                    "ann",
                    &Held { tree: *EMPTY_TREE, work: Some(w_ann.id), left_out: BTreeMap::new(), since: *EMPTY_TREE },
                    &Desk { tree: *EMPTY_TREE, not_offered: not_off, ..Desk::default() },
                    "ann place not_offered",
                );

                // made_of matching stamp (555) with empty and non-empty files.
                assert_place_and_contents_eq(
                    view,
                    "ben",
                    &Held { tree: *EMPTY_TREE, work: None, left_out: BTreeMap::new(), since: *EMPTY_TREE },
                    &Desk { tree: *EMPTY_TREE, stamp: 555, ..Desk::default() },
                    "ben place made_of matching stamp",
                );
                assert_place_and_contents_eq(
                    view,
                    "ben",
                    &Held { tree: c3.tree, work: None, left_out: BTreeMap::new(), since: c3.tree },
                    &Desk { tree: c3.tree, stamp: 555, ..Desk::default() },
                    "ben place made_of empty files",
                );

                // contents SENT_ALONG cutoff & deduplication.
                let mut dup_files = Edits::new();
                for (name, file) in knujia_core::objects::files(view, big_tree)? {
                    dup_files.insert(name.clone(), Some(file));
                    dup_files.insert(format!("dup_{name}"), Some(file));
                }
                dup_files.insert("removed.txt".into(), None);
                let big_move = Move { workspace: None, tree: big_tree, on: None, files: dup_files, left_out: Edits::new() };
                assert_eq!(contents(view, &big_move)?, ref_contents(view, &big_move)?, "contents SENT_ALONG cutoff");
                assert_eq!(contents(view, &big_move)?.len(), 2, "only two 3 MiB blobs fit in 8 MiB SENT_ALONG");
                let empty_move = Move { workspace: None, tree: *EMPTY_TREE, on: None, files: Edits::new(), left_out: Edits::new() };
                assert!(contents(view, &empty_move)?.is_empty());
                let one_move = Move { workspace: None, tree: c2.tree, on: None, files: Edits::from([("a.txt".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&file_a) }))]), left_out: Edits::new() };
                assert_eq!(contents(view, &one_move)?, ref_contents(view, &one_move)?);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn apply_skips_blob_reads_on_missing_unchanged_moved_secret_and_sealed_edits() {
        let (_dir, project) = open_project();
        let keys = Keys::new(&[[5u8; 32]]);
        let sealed_env = keys.seal(true, b"PORT=3000\nAPI_KEY=secret\n", b"").unwrap();
        let open_env = b"PORT=3000\n".to_vec();
        let open_env2 = b"PORT=4000\n".to_vec();
        let big_a = rust_source(1, 8192);
        let big_b = rust_source(2, 8192);
        let big_c = rust_source(3, 8192);

        let base = project
            .write(|tx| {
                store_blobs(tx, &[&open_env2, &big_c])?;
                let base = build_tree(
                    tx,
                    *EMPTY_TREE,
                    &[
                        ("src/a.rs", Kind::File, &big_a),
                        ("src/b.rs", Kind::File, &big_b),
                        ("open.env", Kind::File, &open_env),
                        ("sealed.env", Kind::Sealed, &sealed_env),
                    ],
                )?;
                tx.add_change(Change { summary: "base".into(), ..Change::new(ChangeKind::Land, base) })?;
                Ok(base)
            })
            .unwrap();

        project
            .read(|view| {
                let empty = Blobs::new();
                // 1. Missing blob at the end must do ZERO blob reads for earlier stored blobs.
                let mut miss_edits = Edits::new();
                miss_edits.insert("new_c.rs".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&big_c) }));
                miss_edits.insert("zzz_missing.rs".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(b"missing") }));
                reset_blob_reads();
                let mut draft = Draft::new(view);
                assert!(apply(view, &mut draft, &Desk { tree: base, edits: miss_edits, ..Desk::default() }, &empty).unwrap_err().is("missing_object"));
                assert_eq!(take_blob_reads(), 0);

                // 2. Unchanged regular, moved regular, updated open .env, new secret .env, unchanged sealed, and sealed->plain overwrite all do ZERO blob reads.
                let mut zero_edits = Edits::new();
                zero_edits.insert("src/a.rs".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&big_a) }));
                zero_edits.insert("src/b.rs".into(), None);
                zero_edits.insert("dst/b_moved.rs".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&big_b) }));
                zero_edits.insert("open.env".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&open_env2) }));
                zero_edits.insert("brand_new.env".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(&open_env2) }));
                zero_edits.insert("sealed.env".into(), Some(FileRef { kind: Kind::Sealed, hash: Hash::of(&sealed_env) }));
                let desk = Desk { tree: base, edits: zero_edits, ..Desk::default() };
                reset_blob_reads();
                assert_apply_eq(view, &desk, &empty, "zero blob reads case");
                assert_eq!(take_blob_reads(), 0);

                // 3. Repeated new stored blob across 5 paths reads the blob only ONCE via private_keys cache.
                let mut dup_edits = Edits::new();
                for i in 0..5usize {
                    dup_edits.insert(format!("copy_{i}.rs"), Some(FileRef { kind: Kind::File, hash: Hash::of(&big_c) }));
                }
                let desk = Desk { tree: base, edits: dup_edits, ..Desk::default() };
                reset_blob_reads();
                assert_apply_eq(view, &desk, &empty, "deduped private key blob read");
                assert_eq!(take_blob_reads(), 1);
                Ok(())
            })
            .unwrap();
    }

    fn median_us_with_setup<T>(mut setup: impl FnMut() -> T, mut run: impl FnMut(T)) -> f64 {
        let warm = setup();
        run(warm);
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let input = setup();
            let start = Instant::now();
            run(input);
            samples.push(start.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(f64::total_cmp);
        samples[2]
    }

    /// Reproducible `--release` benchmark for `desk.rs` and `work.rs` hot paths (median of 5 runs):
    /// `cargo test -p knujia-hub --release --lib desk::tests::bench_desk_and_work_hot_paths -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_desk_and_work_hot_paths() {
        // --- 1 & 2: desk::apply benchmarks (200 x 64 KB compressed blobs already in store) ---
        let (_dir1, proj1) = open_project();
        let keys = Keys::new(&[[3u8; 32]]);
        let (base_tree, head_tree, missing_desk, existing_desk) = proj1
            .write(|tx| {
                let mut base_draft = Draft::new(&**tx);
                let mut base_edits = Edits::new();
                let mut existing_hashes = Vec::with_capacity(200);
                for i in 0..200usize {
                    let bytes = rust_source(i, 64 << 10);
                    let hash = base_draft.put_blob(bytes);
                    existing_hashes.push(hash);
                    if i < 160 {
                        base_edits.insert(format!("src/mod_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                    }
                }
                // 20 open .env files and 20 sealed .env files in base_tree.
                let mut env_hashes = Vec::with_capacity(20);
                let mut env_new_hashes = Vec::with_capacity(20);
                let mut sealed_hashes = Vec::with_capacity(20);
                for i in 0..20usize {
                    let env1 = format!("PORT={}\nAPP=app_{i}\n", 3000 + i).into_bytes();
                    let env2 = format!("PORT={}\nAPP=app_{i}_v2\n", 4000 + i).into_bytes();
                    let s1 = keys.seal(true, format!("PORT={}\nKEY=secret_{i}\n", 5000 + i).as_bytes(), b"").unwrap();
                    let h1 = base_draft.put_blob(env1);
                    let h2 = base_draft.put_blob(env2);
                    let hs = base_draft.put_blob(s1);
                    env_hashes.push(h1);
                    env_new_hashes.push(h2);
                    sealed_hashes.push(hs);
                    base_edits.insert(format!("cfg/s{i:02}/.env"), Some(FileRef { kind: Kind::File, hash: h1 }));
                    base_edits.insert(format!("sec/s{i:02}/.env"), Some(FileRef { kind: Kind::Sealed, hash: hs }));
                }
                let base_tree = base_draft.apply(*EMPTY_TREE, &base_edits)?.tree;
                assert!(tx.put(&tx.pack(base_draft.new)?)?);
                tx.add_change(Change { summary: "base".into(), ..Change::new(ChangeKind::Land, base_tree) })?;

                // Head adds 20 files that are not in base_tree (tests head_tree lookup + unchanged vs head).
                let mut head_draft = Draft::new(&**tx);
                let mut head_edits = Edits::new();
                for (i, &hash) in existing_hashes.iter().enumerate().take(180).skip(160) {
                    head_edits.insert(format!("src/head_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                }
                let head_tree = head_draft.apply(base_tree, &head_edits)?.tree;
                assert!(tx.put(&tx.pack(head_draft.new)?)?);
                tx.add_change(Change { summary: "head".into(), ..Change::new(ChangeKind::Land, head_tree) })?;

                // Desk A: 199 existing 64 KB blobs + 1 missing blob at the very end.
                let mut miss_edits = Edits::new();
                for (i, &hash) in existing_hashes.iter().enumerate().take(199) {
                    miss_edits.insert(format!("src/new_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                }
                miss_edits.insert("zzz_missing.rs".into(), Some(FileRef { kind: Kind::File, hash: Hash::of(b"missing-blob-sentinel") }));
                let missing_desk = Desk { tree: base_tree, edits: miss_edits, ..Desk::default() };

                // Desk B: 200 edits whose blobs already exist in store:
                // - 80 unchanged regular 64 KB files (mod_000..079)
                // - 40 moved 64 KB files (mod_080..119 deleted, moved_080..119 added)
                // - 20 existing secret .env files (10 unchanged, 10 updated non-empty)
                // - 20 unchanged sealed .env files
                // - 20 files matching head_tree (head_160..179)
                // - 20 modified regular 64 KB files (mod_120..139 -> existing_hashes[180..200])
                let mut ex_edits = Edits::new();
                for (i, &hash) in existing_hashes.iter().enumerate().take(80) {
                    ex_edits.insert(format!("src/mod_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                }
                for (i, &hash) in existing_hashes.iter().enumerate().take(120).skip(80) {
                    ex_edits.insert(format!("src/mod_{i:03}.rs"), None);
                    ex_edits.insert(format!("dst/moved_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                }
                for i in 0..20usize {
                    let h = if i < 10 { env_hashes[i] } else { env_new_hashes[i] };
                    ex_edits.insert(format!("cfg/s{i:02}/.env"), Some(FileRef { kind: Kind::File, hash: h }));
                    ex_edits.insert(format!("sec/s{i:02}/.env"), Some(FileRef { kind: Kind::Sealed, hash: sealed_hashes[i] }));
                }
                for (i, &hash) in existing_hashes.iter().enumerate().take(180).skip(160) {
                    ex_edits.insert(format!("src/head_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash }));
                }
                for i in 0..20usize {
                    ex_edits.insert(format!("src/mod_{:03}.rs", 120 + i), Some(FileRef { kind: Kind::File, hash: existing_hashes[180 + i] }));
                }
                let existing_desk = Desk { tree: base_tree, edits: ex_edits, ..Desk::default() };

                Ok((base_tree, head_tree, missing_desk, existing_desk))
            })
            .unwrap();
        let _ = (base_tree, head_tree);

        let empty_blobs = Blobs::new();
        let mut missing_blob_reads = 0usize;
        let missing_us = median_us_with_setup(
            || (),
            |()| {
                proj1
                    .read(|view| {
                        reset_blob_reads();
                        let mut draft = Draft::new(view);
                        let err = apply(view, &mut draft, &missing_desk, &empty_blobs).unwrap_err();
                        assert!(err.is("missing_object"));
                        missing_blob_reads = take_blob_reads();
                        black_box(err);
                        Ok(())
                    })
                    .unwrap();
            },
        );

        let mut existing_blob_reads = 0usize;
        let existing_us = median_us_with_setup(
            || (),
            |()| {
                proj1
                    .read(|view| {
                        reset_blob_reads();
                        let mut draft = Draft::new(view);
                        let res = apply(view, &mut draft, &existing_desk, &empty_blobs)?;
                        existing_blob_reads = take_blob_reads();
                        black_box(res);
                        Ok(())
                    })
                    .unwrap();
            },
        );

        // --- 3: desk::place on 2,000-file repo (idle + stays + 5-file delta) ---
        let (_dir2, proj2) = open_project();
        let (tree_2000, tree_2000_delta, w_2000, c2_on) = proj2
            .write(|tx| {
                add_agent(tx, "ann", false)?;
                add_agent(tx, "ben", false)?;
                let mut draft = Draft::new(&**tx);
                let mut edits = Edits::new();
                for i in 0..2_000usize {
                    let h = draft.put_blob(format!("file {i} body content\n").into_bytes());
                    edits.insert(format!("pkg_{:02}/sub_{:02}/f_{:04}.rs", i / 100, (i / 10) % 10, i), Some(FileRef { kind: Kind::File, hash: h }));
                }
                let t = draft.apply(*EMPTY_TREE, &edits)?.tree;
                assert!(tx.put(&tx.pack(draft.new)?)?);
                let c2 = tx.add_change(Change { summary: "2000 files".into(), ..Change::new(ChangeKind::Land, t) })?;

                let mut d2 = Draft::new(&**tx);
                let mut delta_edits = Edits::new();
                for i in 0..5usize {
                    let h = d2.put_blob(format!("updated file {i} body content\n").into_bytes());
                    delta_edits.insert(format!("pkg_00/sub_00/f_{i:04}.rs"), Some(FileRef { kind: Kind::File, hash: h }));
                }
                let t_delta = d2.apply(t, &delta_edits)?.tree;
                assert!(tx.put(&tx.pack(d2.new)?)?);

                let mut w = Workspace { base: c2.id, base_tree: t, tree: t_delta, ..work::blank(tx, "ann")? };
                work::open(tx, &mut w)?;
                work::is_on(tx, &w)?;
                Ok((t, t_delta, w, (c2.id, c2.hash)))
            })
            .unwrap();

        let held_idle_ws = Held { tree: tree_2000_delta, work: Some(w_2000.id), left_out: BTreeMap::new(), since: tree_2000_delta };
        let desk_idle_ws = Desk { workspace: Some(w_2000.id), tree: tree_2000_delta, on: vec![c2_on], ..Desk::default() };
        let desk_stays_ws = Desk { stays: true, ..desk_idle_ws.clone() };
        let held_idle_trunk = Held { tree: tree_2000, work: None, left_out: BTreeMap::new(), since: tree_2000 };
        let desk_idle_trunk = Desk { tree: tree_2000, on: vec![c2_on], ..Desk::default() };
        let held_delta = Held { tree: tree_2000, work: Some(w_2000.id), left_out: BTreeMap::new(), since: tree_2000 };
        let desk_delta = Desk { workspace: Some(w_2000.id), tree: tree_2000, on: vec![c2_on], ..Desk::default() };

        let place_idle_us = median_us_with_setup(
            || (),
            |()| {
                proj2
                    .read(|view| {
                        for _ in 0..200 {
                            let m1 = place(view, "ann", &held_idle_ws, &desk_idle_ws)?;
                            let b1 = contents(view, &m1)?;
                            let m2 = place(view, "ann", &held_idle_ws, &desk_stays_ws)?;
                            let m3 = place(view, "ben", &held_idle_trunk, &desk_idle_trunk)?;
                            black_box((m1, b1, m2, m3));
                        }
                        Ok(())
                    })
                    .unwrap();
            },
        );

        let place_delta_us = median_us_with_setup(
            || (),
            |()| {
                proj2
                    .read(|view| {
                        for _ in 0..200 {
                            let m = place(view, "ann", &held_delta, &desk_delta)?;
                            let b = contents(view, &m)?;
                            black_box((m, b));
                        }
                        Ok(())
                    })
                    .unwrap();
            },
        );

        let plan_idle_us = median_us_with_setup(
            || (),
            |()| {
                proj2
                    .read(|view| {
                        for _ in 0..200 {
                            let p = plan(view, "ann", &desk_idle_ws, &empty_blobs)?;
                            black_box(p.held.tree);
                        }
                        Ok(())
                    })
                    .unwrap();
            },
        );

        // --- 4: work::start with what=None when a person has active edits (behind trunk) ---
        let work_start_empty_what_us = median_us_with_setup(
            || {
                let dir = tempfile::tempdir().unwrap();
                let proj = Project::open("p", &dir.path().join("p.db")).unwrap();
                proj.write(|tx| {
                    add_agent(tx, "pat", true)?;
                    add_agent(tx, "ann", false)?;
                    let mut d1 = Draft::new(&**tx);
                    let mut e1 = Edits::new();
                    for i in 0..20usize {
                        let h = d1.put_blob(rust_source(i, 4096));
                        e1.insert(format!("src/m_{i:02}.rs"), Some(FileRef { kind: Kind::File, hash: h }));
                    }
                    let t1 = d1.apply(*EMPTY_TREE, &e1)?.tree;
                    assert!(tx.put(&tx.pack(d1.new)?)?);
                    let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, t1) })?;

                    // Trunk advances across all 20 files.
                    let mut d2 = Draft::new(&**tx);
                    let mut e2 = Edits::new();
                    for i in 0..20usize {
                        let mut body = rust_source(i, 4096);
                        body.extend_from_slice(b"\npub fn trunk_extra() -> usize { 1 }\n");
                        let h = d2.put_blob(body);
                        e2.insert(format!("src/m_{i:02}.rs"), Some(FileRef { kind: Kind::File, hash: h }));
                    }
                    let t2 = d2.apply(t1, &e2)?.tree;
                    assert!(tx.put(&tx.pack(d2.new)?)?);
                    tx.add_change(Change { summary: "advance".into(), ..Change::new(ChangeKind::Land, t2) })?;

                    // Person pat has active edits on top of c2 across all 20 files (triggers real 3-way merge & footprint in taken::left_for!).
                    let mut d3 = Draft::new(&**tx);
                    let mut e3 = Edits::new();
                    for i in 0..20usize {
                        let mut body = b"// person edit\n".to_vec();
                        body.extend_from_slice(&rust_source(i, 4096));
                        let h = d3.put_blob(body);
                        e3.insert(format!("src/m_{i:02}.rs"), Some(FileRef { kind: Kind::File, hash: h }));
                    }
                    let t3 = d3.apply(t1, &e3)?.tree;
                    assert!(tx.put(&tx.pack(d3.new)?)?);
                    let mut wp = Workspace { base: c2.id, base_tree: t1, tree: t3, ..work::blank(tx, "pat")? };
                    work::open(tx, &mut wp)?;
                    work::is_on(tx, &wp)?;

                    // Open task for ann to pick up with start(what = None).
                    tx.insert("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('Fix build', 'details', 1, 'open', 'pat', '', 1, 1)", ())?;
                    Ok(())
                })
                .unwrap();
                let ann = Caller::named("ann");
                proj.meet(&ann, true).unwrap();
                (dir, proj, ann)
            },
            |(_dir, proj, ann)| {
                let ctx = Ctx { project: &proj, who: &ann, id: "", late: false };
                let found = work::start(&ctx, &Start { what: None }).unwrap();
                black_box(found.reply);
            },
        );

        // --- 5: work::start fresh task claim (30 tasks claimed sequentially, no person edits) ---
        let work_start_claim_us = median_us_with_setup(
            || {
                let dir = tempfile::tempdir().unwrap();
                let proj = Project::open("p", &dir.path().join("p.db")).unwrap();
                proj.write(|tx| {
                    add_agent(tx, "ann", false)?;
                    let t1 = build_tree(tx, *EMPTY_TREE, &[("src/lib.rs", Kind::File, &rust_source(1, 2048))])?;
                    tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, t1) })?;
                    for i in 0..30usize {
                        tx.insert(
                            "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES (?1, '', 1, 'open', 'pat', '', 1, 1)",
                            (format!("Task {i}"),),
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
                let ann = Caller::named("ann");
                proj.meet(&ann, true).unwrap();
                (dir, proj, ann)
            },
            |(_dir, proj, ann)| {
                let ctx = Ctx { project: &proj, who: &ann, id: "", late: false };
                for i in 1..=30i64 {
                    let found = work::start(&ctx, &Start { what: Some(format!("T{i}")) }).unwrap();
                    black_box(found.reply);
                    // Close workspace so next claim is fresh.
                    proj.write(|tx| {
                        if let Some(w) = work::current(tx, "ann")? {
                            work::close(tx, &w, WorkState::Closed)?;
                        }
                        Ok(())
                    })
                    .unwrap();
                }
            },
        );

        // --- 6: work::store rebasing a workspace with 50 edited files onto a new trunk base ---
        let work_store_rebase_us = median_us_with_setup(
            || {
                let dir = tempfile::tempdir().unwrap();
                let proj = Project::open("p", &dir.path().join("p.db")).unwrap();
                let (w, base_trees, edit_trees) = proj
                    .write(|tx| {
                        add_agent(tx, "ann", false)?;
                        let mut d = Draft::new(&**tx);
                        let mut e0 = Edits::new();
                        for i in 0..100usize {
                            let h = d.put_blob(format!("orig {i}\n").into_bytes());
                            e0.insert(format!("src/f_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash: h }));
                        }
                        let t0 = d.apply(*EMPTY_TREE, &e0)?.tree;
                        assert!(tx.put(&tx.pack(d.new)?)?);
                        let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, t0) })?;

                        let mut base_trees = vec![t0];
                        let mut edit_trees = vec![];
                        for step in 0..15usize {
                            let mut db = Draft::new(&**tx);
                            let h = db.put_blob(format!("trunk step {step}\n").into_bytes());
                            let bt = db.apply(t0, &Edits::from([("src/f_099.rs".into(), Some(FileRef { kind: Kind::File, hash: h }))]))?.tree;
                            let mut ee = Edits::new();
                            for i in 0..50usize {
                                let he = db.put_blob(format!("agent edit {i} step {step}\n").into_bytes());
                                ee.insert(format!("src/f_{i:03}.rs"), Some(FileRef { kind: Kind::File, hash: he }));
                            }
                            let et = db.apply(bt, &ee)?.tree;
                            assert!(tx.put(&tx.pack(db.new)?)?);
                            base_trees.push(bt);
                            edit_trees.push(et);
                        }
                        let mut w = Workspace { base: c2.id, base_tree: t0, tree: edit_trees[0], ..work::blank(tx, "ann")? };
                        work::open(tx, &mut w)?;
                        Ok((w, base_trees, edit_trees))
                    })
                    .unwrap();
                (dir, proj, w, base_trees, edit_trees)
            },
            |(_dir, proj, mut w, base_trees, edit_trees)| {
                proj.write(|tx| {
                    for step in 0..15usize {
                        let before = w.clone();
                        w.base_tree = base_trees[step + 1];
                        w.tree = edit_trees[step];
                        work::store(tx, Some(&before), &mut w, "", false)?;
                    }
                    Ok(())
                })
                .unwrap();
                black_box(w.checkpoint);
            },
        );

        // --- 7: work::start idle poll (x50) with active workspaces ---
        let (_dir_idle, proj_idle) = open_project();
        proj_idle
            .write(|tx| {
                add_agent(tx, "ann", false)?;
                let t1 = build_tree(tx, *EMPTY_TREE, &[("src/lib.rs", Kind::File, b"fn f() {}\n")])?;
                let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, t1) })?;
                // Add 20 active empty loose workspaces and 5 active workspaces with open final submissions (no extra edits).
                for i in 0..20usize {
                    let mut w = Workspace { base: c2.id, base_tree: t1, tree: t1, ..work::blank(tx, "ann")? };
                    work::open(tx, &mut w)?;
                    if i == 0 {
                        work::is_on(tx, &w)?;
                    }
                }
                for i in 0..5usize {
                    let task = TaskId(tx.insert(
                        "INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES (?1, '', 1, 'taken', 'ann', 'pat', '', 1, 1)",
                        (format!("Submitted {i}"),),
                    )?);
                    let th = build_tree(tx, t1, &[("src/lib.rs", Kind::File, format!("fn f() {{ {i} }}\n").as_bytes())])?;
                    let mut w = Workspace { task: Some(task), base: c2.id, base_tree: t1, tree: th, ..work::blank(tx, "ann")? };
                    work::open(tx, &mut w)?;
                    tx.insert(
                        "INSERT INTO submissions (workspace, agent, model, task, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                         VALUES (?1, 'ann', '', ?2, ?3, ?4, ?5, ?3, 's', 'w', '', '[]', 0, 'open', '{}', 1, 1)",
                        (w.id, task, th, c2.id, t1),
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let ann_idle = Caller::named("ann");
        proj_idle.meet(&ann_idle, true).unwrap();
        let work_start_idle_us = median_us_with_setup(
            || (),
            |()| {
                let ctx = Ctx { project: &proj_idle, who: &ann_idle, id: "", late: false };
                for _ in 0..50 {
                    let found = work::start(&ctx, &Start { what: None }).unwrap();
                    assert!(found.reply.get("nothing").is_some());
                    black_box(found.reply);
                }
            },
        );

        println!("desk_apply_missing_blobs_200_edits: {missing_us:.1} us (blob_reads={missing_blob_reads})");
        println!("desk_apply_200_existing_store_edits: {existing_us:.1} us (blob_reads={existing_blob_reads})");
        println!("desk_place_idle_2000_files (x200x3): {place_idle_us:.1} us");
        println!("desk_place_small_diff_2000_files (x200): {place_delta_us:.1} us");
        println!("desk_plan_idle_2000_files (x200): {plan_idle_us:.1} us");
        println!("work_start_empty_what_with_taken_edits: {work_start_empty_what_us:.1} us");
        println!("work_start_fresh_task_claim (x30): {work_start_claim_us:.1} us");
        println!("work_store_rebase_50_edits (x15): {work_store_rebase_us:.1} us");
        println!("work_start_idle_poll_25_ws (x50): {work_start_idle_us:.1} us");
    }
}
