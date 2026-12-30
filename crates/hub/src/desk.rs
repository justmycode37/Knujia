//! An agent's directory follows its work, without a checkout, a stash or a branch. Whatever a
//! command is about, it begins with [`take`]: the edits in the directory find their home here. And
//! it ends with [`place`]: what the directory should hold from now on.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::{merging, talk, work};
use knujia_core::objects::{Draft, Edits, Source, diff_trees, find};
use knujia_core::paths::path_problem;
use knujia_core::reply::some;
use knujia_core::time::now;
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Hash, Result, err};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What is on an agent's disk, as far as the hub can keep it.
#[derive(Clone, Debug)]
pub struct Held {
    pub tree: Hash,
    /// Files that can't be stored, and why. They stay where they are, and nothing touches them.
    pub left_out: BTreeMap<String, String>,
    /// Something was edited since the hub last heard from this directory.
    pub is_news: bool,
}

/// Where the edits in a directory belong.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Home {
    /// In the work the directory was used for, or if that is over in what its agent does now.
    Work,
    /// The same, but it had timed out. Nobody took the task meanwhile, so its agent gets it back.
    Back,
    /// It had timed out, and somebody else goes on with it. The edits stay where they were made.
    Old,
    /// There is none yet, so they are loose until its agent starts or lands something.
    New,
}

struct Plan {
    /// The state that the edits come on top of.
    since: Hash,
    held: Held,
    packed: Packed,
    /// Where they belong, and that work before and after they came in.
    arrival: Option<(Home, Workspace, Workspace)>,
}

/// Takes in what a directory holds. Whatever the hub has got meanwhile is merged with what is new,
/// so it doesn't matter if an answer gets lost, or if an agent has two directories.
pub fn take(ctx: &Ctx, desk: &Desk, blobs: &Blobs) -> Result<Held> {
    let who = &ctx.who.name;
    ctx.project.change(|view| plan(view, who, desk, blobs), |tx, plan| write(tx, who, desk, plan))
}

fn plan(view: &View, who: &str, desk: &Desk, blobs: &Blobs) -> Result<Plan> {
    let since = last_heard(view, desk)?;
    if !view.has(since, true)? || !view.has(desk.tree, true)? {
        return Err(err!("unknown_snapshot", "The hub doesn't know the version this directory was made from.").status(409).next("Send all files again."));
    }
    let mut draft = Draft::new(view);
    let (tree, left_out) = apply(view, &mut draft, desk, blobs)?;
    let held = Held { tree, left_out, is_news: tree != since };
    let (home, before) = find_home(view, who, desk)?;
    let mut after = before.clone();
    let mut collided = vec![];
    if before.tree == since {
        after.tree = tree;
    } else if held.is_news {
        let (tree, merged) = merging::merge(view, &mut draft, &before, since, tree, before.tree)?;
        after.tree = tree;
        collided = merged.conflicts;
    }
    after.conflicts.0 = merging::unsettled(&draft, after.tree, &before.conflicts, &collided)?;
    let arrival = (after.tree != before.tree || home == Home::Back).then_some((home, before, after));
    // What was held has to be there too, or the next request can't be compared with it.
    let packed = view.pack(draft.new)?;
    Ok(Plan { since, held, packed, arrival })
}

fn write(tx: &Tx, who: &str, desk: &Desk, plan: Plan) -> Result<Option<Held>> {
    let Plan { since, held, packed, arrival } = plan;
    if last_heard(tx, desk)? != since || !tx.put(&packed)? {
        return Ok(None);
    }
    if let Some((home, before, mut after)) = arrival {
        let (home_now, now) = find_home(tx, who, desk)?;
        if (home_now, now.id, now.tree, now.base) != (home, before.id, before.tree, before.base) {
            return Ok(None);
        }
        match home {
            Home::New => {
                work::open(tx, &mut after)?;
                work::go_to(tx, &mut after)?;
            }
            Home::Back => work::revive(tx, &mut after)?,
            Home::Work | Home::Old => {}
        }
        work::store(tx, Some(&before), &mut after, "", false)?;
        if home == Home::Old {
            tell_new_owner(tx, who, &before, &after)?;
        }
    }
    if held.is_news && desk.stamp != 0 {
        tx.run("INSERT OR REPLACE INTO desks (stamp, turn, tree, at) VALUES (?1, ?2, ?3, ?4)", (desk.stamp as i64, desk.turn as i64, held.tree, now()))?;
    }
    Ok(Some(held))
}

/// The state in which the hub last saw this directory.
fn last_heard(view: &View, desk: &Desk) -> Result<Hash> {
    let last: Option<(i64, Hash)> = view.row("SELECT turn, tree FROM desks WHERE stamp = ?1", (desk.stamp as i64,))?;
    match last {
        None => Ok(desk.tree),
        Some((turn, _)) if turn as u64 > desk.turn => Err(err!("overtaken", "A later request from this directory was here first.").status(409).next("Try again.")),
        Some((_, tree)) => Ok(tree),
    }
}

fn find_home(view: &View, who: &str, desk: &Desk) -> Result<(Home, Workspace)> {
    let last: Option<Workspace> = view.first("WHERE id = ?1 AND agent = ?2", (desk.workspace, who))?;
    if let Some(w) = last {
        match w.state {
            WorkState::Active => return Ok((Home::Work, w)),
            WorkState::Lost => {
                let taken = w.task.map(|id| view.task(id)).transpose()?.is_some_and(|t| t.state != TaskState::Open);
                return Ok((if taken { Home::Old } else { Home::Back }, w));
            }
            WorkState::Landed | WorkState::Closed => {}
        }
    }
    match work::current(view, who)? {
        Some(w) => Ok((Home::Work, w)),
        None => Ok((Home::New, work::blank(view, who)?)),
    }
}

/// Somebody took over a task, and now there are more edits from the one who had it before.
fn tell_new_owner(tx: &Tx, who: &str, before: &Workspace, after: &Workspace) -> Result<()> {
    let Some(task) = after.task.map(|id| tx.task(id)).transpose()? else { return Ok(()) };
    let files = diff_trees(&**tx, before.tree, after.tree)?.into_iter().map(|d| d.path);
    let more = format!("{who} had more edits for {} than you took over: {}. See them with show {}.", task.id, some(files, 5), after.id);
    if let Some(agent) = task.agent.as_deref().filter(|_| task.state == TaskState::Taken) {
        talk::tell(tx, "", &[agent], &more, Some(task.id))?;
    }
    talk::tell(tx, "", &[who], &format!("Your last edits for {} are kept in {}.", task.id, after.id), Some(task.id))?;
    Ok(())
}

/// Puts the edits on top of the snapshot, except those that can't be stored.
fn apply(view: &View, draft: &mut Draft, desk: &Desk, blobs: &Blobs) -> Result<(Hash, BTreeMap<String, String>)> {
    let mb = view.project.policy().max_file_mb;
    let mut left_out = BTreeMap::new();
    let mut missing = vec![];
    let mut edits = Edits::new();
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
            if size > u64::from(mb) << 20 {
                left_out.insert(path.clone(), format!("over the limit of {mb} MB"));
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

/// What the directory of an agent should hold now: its work, or trunk if it has none.
pub fn place(view: &View, who: &str, held: &Held) -> Result<Move> {
    let current = work::current(view, who)?;
    let tree = match &current {
        Some(w) => w.tree,
        None => view.head()?.tree,
    };
    let deltas = diff_trees(view, held.tree, tree)?.into_iter().filter(|d| !held.left_out.contains_key(&d.path));
    let left_out = held.left_out.keys().map(|path| Ok((path.clone(), find(view, tree, path)?))).collect::<Result<_>>()?;
    Ok(Move { workspace: current.map(|w| w.id), tree, files: deltas.map(|d| (d.path, d.after)).collect(), left_out })
}

/// What travels with an answer. The client asks for the rest.
const SENT_ALONG: usize = 8 << 20;

pub fn contents(view: &View, to: &Move) -> Result<Vec<(Hash, Arc<[u8]>)>> {
    let mut blobs: Vec<(Hash, Arc<[u8]>)> = vec![];
    let mut total = 0;
    let mut hashes: Vec<Hash> = to.files.values().flatten().map(|f| f.hash).collect();
    hashes.sort_unstable();
    hashes.dedup();
    for hash in hashes {
        total += view.size(hash)? as usize;
        if total > SENT_ALONG {
            break;
        }
        blobs.push((hash, view.blob(hash)?));
    }
    Ok(blobs)
}
