//! An agent's directory follows its work, without a checkout, a stash or a branch. Whatever a
//! command is about, it begins with [`take`]: the edits in the directory find their home here. And
//! it ends with [`place`]: what the directory should hold from now on.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::care::CHECKPOINTS;
use crate::{crew, merging, taken, talk, work};
use knujia_core::ids::{ChangeId, WorkspaceId};
use knujia_core::objects::{Draft, Edits, FileRef, Kind, MAX_FILE, Source, diff_trees, find};
use knujia_core::paths::{is_private_key, is_secret, link_problem, path_problem, runs_by_itself};
use knujia_core::reply::some;
use knujia_core::time::{self, now};
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What is on an agent's disk, as far as the hub can keep it.
#[derive(Clone, Debug)]
pub struct Held {
    pub tree: Hash,
    /// The work that its edits belong to, if there is any.
    pub work: Option<WorkspaceId>,
    /// Files that can't be stored, and why. They stay where they are, and nothing touches them.
    pub left_out: BTreeMap<String, String>,
    /// Something was edited since the hub last heard from this directory.
    pub is_news: bool,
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
    /// The state that the edits come on top of.
    since: Hash,
    /// The request says something about its directory that the hub has to remember.
    is_new: bool,
    held: Held,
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
        let Plan { is_new, held, arrival, .. } = ctx.project.read(|view| plan(view, who, desk, blobs))?;
        if !is_new && arrival.is_none() {
            return Ok(held);
        }
    }
    ctx.project.change(|view| plan(view, who, desk, blobs), |tx, plan| write(tx, who, desk, plan))
}

fn unknown() -> Error {
    err!("unknown_snapshot", "The hub doesn't know the version this directory was made from.").status(409)
}

fn plan(view: &View, who: &str, desk: &Desk, blobs: &Blobs) -> Result<Plan> {
    let (since, turn) = last_heard(view, who, desk)?;
    if !view.has(since, true)? || !view.has(desk.tree, true)? {
        return Err(unknown());
    }
    let mut draft = Draft::new(view);
    let is_walled = crew::is_member(view, who)?;
    let (tree, left_out) = apply(view, &mut draft, desk, blobs, is_walled)?;
    if is_walled && desk.tree != since {
        // It can't change by naming another snapshot what it can't edit.
        for d in diff_trees(&draft, since, tree)? {
            if gets_out(view, &d.path, d.after)? {
                return Err(unknown());
            }
        }
    }
    let (home, before) = find_home(view, who, desk, since)?;
    let held = Held { tree, work: (home != Home::New).then_some(before.id), left_out, is_news: tree != since };
    let mut after = before.clone();
    let (mut collided, mut seen, mut apart) = (vec![], None, None);
    if before.tree == since {
        after.tree = tree;
    } else if held.is_news {
        let (tree, merged) = merging::merge(view, &mut draft, &before, since, tree, before.tree)?;
        after.tree = tree;
        collided = merged.conflicts;
        if view.is_person(who)? {
            let has = as_seen(view, &before, since, desk.stamp)?.map(|w| Workspace { tree: held.tree, ..w });
            if collided.is_empty() {
                seen = has;
            } else if let Some(has) = has {
                // They have never got what came into it since, so it goes back to what the folder has.
                after = has;
            } else {
                after.tree = taken::add(&mut draft, before.tree, [since, held.tree])?.0;
                apart = Some(Workspace { tree: held.tree, ..on_top_of(view, who, since)? });
            }
            collided.clear();
        }
    }
    after.conflicts.0 = merging::unsettled(&draft, after.tree, &before.conflicts, &collided)?;
    let is_back = home == Home::Back && (held.is_news || !desk.stays);
    let arrival = (after.tree != before.tree || after.conflicts.0 != before.conflicts.0 || is_back).then_some((home, before, after));
    // What was held has to be there too, or the next request can't be compared with it.
    let mut packed = view.pack(draft.new)?;
    packed.relies_on(tree);
    Ok(Plan { since, is_new: desk.stamp != 0 && (held.is_news || desk.turn > turn), held, packed, arrival, seen, apart })
}

fn write(tx: &Tx, who: &str, desk: &Desk, plan: Plan) -> Result<Option<Held>> {
    let Plan { since, is_new, mut held, packed, arrival, seen, apart } = plan;
    let (heard, _) = last_heard(tx, who, desk)?;
    if heard != since || !tx.put(&packed)? {
        return Ok(None);
    }
    if let Some((home, before, mut after)) = arrival {
        let (home_now, now) = find_home(tx, who, desk, since)?;
        if (home_now, now.id, now.tree, now.base) != (home, before.id, before.tree, before.base) {
            return Ok(None);
        }
        match home {
            Home::New => {
                // It begins without the edits, so that there is something to go back to.
                let mut begun = before.clone();
                work::open(tx, &mut begun)?;
                match work::current(tx, who)? {
                    None => work::go_to(tx, &mut begun)?,
                    // They come back to it after the review.
                    Some(now) if tx.is_person(who)? => _ = tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (now.id, begun.id))?,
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
        held.work = Some(after.id);
        if home == Home::Old {
            tell_new_owner(tx, who, &before, &after)?;
        }
    }
    if let Some(mut apart) = apart {
        work::open(tx, &mut apart)?;
    }
    if is_new {
        tx.run("INSERT OR REPLACE INTO desks (agent, stamp, turn, tree, at) VALUES (?1, ?2, ?3, ?4, ?5)", (who, desk.stamp as i64, desk.turn as i64, held.tree, now()))?;
    }
    Ok(Some(held))
}

/// The state in which the hub last saw this directory, and at which turn.
fn last_heard(view: &View, who: &str, desk: &Desk) -> Result<(Hash, u64)> {
    let last: Option<(i64, Hash)> = view.row("SELECT turn, tree FROM desks WHERE agent = ?1 AND stamp = ?2", (who, desk.stamp as i64))?;
    match last {
        None => Ok((desk.tree, 0)),
        Some((turn, _)) if turn as u64 > desk.turn => Err(err!("overtaken", "A later request from this directory was here first.").status(409)),
        Some((turn, tree)) => Ok((tree, turn as u64)),
    }
}

fn find_home(view: &View, who: &str, desk: &Desk, since: Hash) -> Result<(Home, Workspace)> {
    if view.is_person(who)? {
        return home_of_a_person(view, who, desk, since);
    }
    let mut id = desk.workspace;
    while let Some(on) = view.value("SELECT went_to FROM workspaces WHERE id = ?1 AND went_to IS NOT NULL", (id,))? {
        id = Some(on);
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
    // Edits that were made for something else must not land with what its agent is on now, and a
    // review is only about the one it looks at.
    let now = work::current(view, who)?.filter(|now| now.is_loose() || (desk.workspace.is_none() && now.review.is_none()));
    match now {
        Some(w) => Ok((Home::Work, w)),
        None => Ok((Home::New, work::blank(view, who)?)),
    }
}

/// A person has one work for all of their folders, whichever they edit in. Only a review is something else:
/// what was edited before a folder got to see it is no part of that, and what was edited in it still is.
fn home_of_a_person(view: &View, who: &str, desk: &Desk, since: Hash) -> Result<(Home, Workspace)> {
    if let Some(w) = view.first("WHERE id = ?1 AND agent = ?2 AND state = 'active'", (desk.workspace, who))? {
        return Ok((Home::Work, w));
    }
    let home = match work::current(view, who)? {
        Some(now) if now.review.is_some() => view.first("WHERE went_to = ?1 AND state = 'active'", (now.id,))?,
        now => now,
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

/// Whether an edit from behind the walls would do something outside of them. Such a file becomes only
/// what it is on trunk. Undo and taking over still bring what somebody outside has written.
fn gets_out(view: &View, path: &str, file: Option<FileRef>) -> Result<bool> {
    let on_trunk = find(view, view.head()?.tree, path)?;
    // A link stands for a directory.
    let is_link = [file, on_trunk].iter().flatten().any(|file| file.kind == Kind::Link);
    Ok(file != on_trunk && (runs_by_itself(path) || is_link && runs_by_itself(&format!("{path}/"))))
}

/// Puts the edits on top of the snapshot, except those that can't be stored.
fn apply(view: &View, draft: &mut Draft, desk: &Desk, blobs: &Blobs, is_walled: bool) -> Result<(Hash, BTreeMap<String, String>)> {
    let mut left_out = BTreeMap::new();
    let mut missing = vec![];
    let mut edits = Edits::new();
    for (path, file) in &desk.edits {
        if let Some(problem) = path_problem(path) {
            left_out.insert(path.clone(), format!("its name {problem}"));
            continue;
        }
        if is_walled && gets_out(view, path, *file)? {
            left_out.insert(path.clone(), "programs outside of your walls may run this by themselves, so only an agent that the person talks to can change it. If it is needed, tell them in plain words what to ask that agent for: say --to person".into());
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
            let is_key = |data: &Arc<[u8]>| is_private_key(path, data);
            if (is_secret(path) || sent.map_or_else(|| view.blob(file.hash).map(|data| is_key(&data)), |data| Ok(is_key(data)))?) && find(view, desk.tree, path)?.is_none() && find(view, view.head()?.tree, path)?.is_none() {
                left_out.insert(path.clone(), "looks like a secret, and those never go to the hub. Whoever needs it has to get it from the person".into());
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

/// What the directory of an agent should hold now: its work, or trunk if it has none. In the folder that the
/// project was made of, what isn't there of its beginning was deleted, until it has heard what that is.
pub fn place(view: &View, who: &str, held: &Held, desk: &Desk) -> Result<Move> {
    let (workspace, tree) = match work::current(view, who)? {
        _ if desk.stays => (held.work, held.tree),
        Some(w) => (Some(w.id), w.tree),
        None => (None, view.head()?.tree),
    };
    let deltas = diff_trees(view, held.tree, tree)?.into_iter().filter(|d| !held.left_out.contains_key(&d.path));
    let mut files: Edits = deltas.map(|d| (d.path, d.after)).collect();
    let mut left_out: Edits = held.left_out.keys().map(|path| Ok((path.clone(), find(view, tree, path)?))).collect::<Result<_>>()?;
    if let Some(Json((stamp, begun))) = view.value::<Json<(u64, ChangeId)>>("SELECT value FROM settings WHERE key = 'made_of'", ())?
        && stamp == desk.stamp
    {
        let gone = diff_trees(view, held.tree, view.get_change(begun)?.tree)?.into_iter().filter(|d| d.before.is_none() && files.get(&d.path) == Some(&d.after));
        for d in gone.collect::<Vec<_>>() {
            left_out.extend(files.remove_entry(&d.path));
        }
    }
    Ok(Move { workspace, tree, files, left_out })
}

/// What travels with an answer. The client asks for the rest.
const SENT_ALONG: usize = 8 << 20;

pub fn contents(view: &View, to: &Move) -> Result<Vec<(Hash, Arc<[u8]>)>> {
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
