//! A person's own folder, and what agents take along of the edits in it.
//!
//! A person gives no commands, so their folder follows trunk by itself, with what they have edited on
//! top. What somebody takes along of that is a [`Taken`]: two snapshots that never change, whatever is
//! done with these edits afterwards. When it lands, it is over for everybody who has them, and [`basis`]
//! is the only place that knows what this means.

use crate::hub::Ctx;
use crate::project::{Tx, View};
use crate::rows::*;
use crate::{names, near, talk, tasks, work};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Options, merge_file, merge_trees, renames};
use knujia_core::objects::{Delta, Draft, Edits, FileRef, diff_trees, find};
use knujia_core::reply::{short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// What these are by now: of some, only the parts count.
pub fn those(view: &View, ids: &[i64]) -> Result<Vec<Taken>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    view.all(
        "WHERE id IN (WITH RECURSIVE a (id) AS (SELECT value FROM json_each(?1) UNION SELECT t.id FROM taken t JOIN a ON t.part_of = a.id) SELECT id FROM a)
           AND NOT EXISTS (SELECT 1 FROM taken part WHERE part.part_of = taken.id) ORDER BY ifnull(origin, id), id",
        (Json(ids),),
    )
}

/// All in some work that others have too, or had: what it has taken along, and what was taken along of it.
/// Whatever these edits go on in has the same ones, or somebody would bring them a second time.
fn all(view: &View, w: &Workspace) -> Result<Vec<Taken>> {
    let of_it: Vec<i64> = view.column("SELECT id FROM taken WHERE work = ?1", (w.id,))?;
    those(view, &[of_it, w.taken.0.clone()].concat())
}

/// That, for the work they go on in.
pub fn ids(view: &View, w: &Workspace) -> Result<Vec<i64>> {
    Ok(all(view, w)?.iter().map(|t| t.id).collect())
}

/// A snapshot with some edits on top. Where they don't fit it stays as it is, and those paths come back too.
pub fn add(draft: &mut Draft, onto: Hash, [from, to]: [Hash; 2]) -> Result<(Hash, BTreeSet<String>)> {
    let (tree, merged) = merge_trees(draft, from, onto, to, &Options { labels: None, syntax: Some(&knujia_code::Meaning) })?;
    // Of two files with one name, one has got this ending.
    let clash: BTreeSet<String> = merged.conflicts.iter().flat_map(|c| [&*c.path, c.path.trim_end_matches(".yours")]).map(String::from).collect();
    let as_before = clash.iter().map(|path| Ok((path.clone(), find(draft, onto, path)?))).collect::<Result<Edits>>()?;
    Ok((if clash.is_empty() { tree } else { draft.apply(tree, &as_before)?.tree }, clash))
}

/// What the edits of some work start from. What has landed since its base, and is in there, is an edit no
/// more: neither what it has handed in itself, nor what somebody has made out of a person's edits.
pub fn basis(view: &View, draft: &mut Draft, w: &Workspace) -> Result<Hash> {
    // Of a person who has edited nothing the edits may be in a stash, and nothing is taken back.
    if w.tree == w.base_tree && view.is_person(&w.agent)? {
        return Ok(w.base_tree);
    }
    basis_with(view, draft, w, &all(view, w)?)
}

fn basis_with(view: &View, draft: &mut Draft, w: &Workspace, taken: &[Taken]) -> Result<Hash> {
    let own: Vec<Submission> = view.all("WHERE workspace = ?1 AND state = 'landed' AND change > ?2", (w.id, w.base))?;
    let mut over = vec![];
    for s in &own {
        let [from, to] = s.as_handed();
        over.push((s.change, [basis_of(view, draft, s, from)?, to]));
    }
    // What went with its own change is in there as it was handed in.
    over.extend(taken.iter().filter(|t| t.landed > Some(w.base) && own.iter().all(|s| s.change != t.landed)).map(|t| (t.landed, [t.base_tree, t.tree])));
    over.sort_by_key(|(change, _)| *change);
    over.into_iter().try_fold(w.base_tree, |tree, (_, edits)| Ok(add(draft, tree, edits)?.0))
}

/// The same for something that was handed in, and whose edits go from this snapshot on: what others had
/// brought to trunk before it isn't an edit of it.
pub fn basis_of(view: &View, draft: &mut Draft, s: &Submission, from: Hash) -> Result<Hash> {
    let over = those(view, &s.taken)?.into_iter().filter(|t| t.landed > Some(s.base) && (s.change.is_none() || t.landed < s.change));
    over.into_iter().try_fold(from, |tree, t| Ok(add(draft, tree, [t.base_tree, t.tree])?.0))
}

/// What of the edits of people lands with some work, or goes along to its agent's next: what it has, or what
/// others have of its own. What went with an earlier step doesn't count.
pub fn lands_with(view: &View, w: &Workspace) -> Result<Vec<i64>> {
    let steps: Vec<Json<Vec<i64>>> = view.column("SELECT taken FROM submissions WHERE workspace = ?1 AND state = 'open'", (w.id,))?;
    let gone: BTreeSet<i64> = those(view, &steps.into_iter().flat_map(|ids| ids.0).collect::<Vec<_>>())?.iter().map(|t| t.id).collect();
    Ok(all(view, w)?.into_iter().filter(|t| t.landed.is_none() && !gone.contains(&t.id)).map(|t| t.id).collect())
}

/// Two that have the same edits of a person can't land together: the second has to see what the first has
/// made out of them.
pub fn share(view: &View, a: &Submission, b: &Submission) -> Result<bool> {
    if a.taken.is_empty() || b.taken.is_empty() {
        return Ok(false);
    }
    let ids = |s: &Submission| -> Result<BTreeSet<i64>> { Ok(those(view, &s.taken)?.into_iter().map(|t| t.id).collect()) };
    Ok(!ids(a)?.is_disjoint(&ids(b)?))
}

fn is_over(tx: &Tx, id: i64, since: ChangeId) -> Result<()> {
    tx.run("UPDATE taken SET landed = ?1 WHERE id = ?2 AND landed IS NULL", (since, id)).map(drop)
}

/// Whatever somebody has made out of it, trunk has that now.
pub fn landed(tx: &Tx, s: &Submission, change: ChangeId) -> Result<()> {
    those(tx, &s.taken)?.iter().try_for_each(|t| is_over(tx, t.id, change))?;
    decided(tx, s.workspace)
}

/// Somebody has finished. What they have ever taken along of something that was set apart, and nobody has any
/// more, isn't wanted. If that is all of it, it is over, or everybody after them would be asked again.
/// Whoever does want it still finds it there.
fn decided(tx: &Tx, by: WorkspaceId) -> Result<()> {
    let ids: Vec<Json<Vec<i64>>> = tx.column("SELECT taken FROM checkpoints WHERE workspace = ?1 AND taken <> '[]'", (by,))?;
    let had = those(tx, &ids.into_iter().flat_map(|ids| ids.0).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>())?;
    let held = if had.is_empty() { BTreeMap::new() } else { holders(tx, WorkspaceId(0))? };
    for id in had.iter().map(|t| t.work).collect::<BTreeSet<_>>() {
        let w = tx.workspace(id)?;
        if !is_apart(tx, &w)? {
            continue;
        }
        let mut draft = Draft::new(&**tx);
        let gone = had.iter().filter(|t| t.work == id && t.landed.is_none() && !held.contains_key(&t.id));
        let begun = basis(tx, &mut draft, &w)?;
        if gone.into_iter().try_fold(begun, |tree, t| Ok::<_, knujia_core::Error>(add(&mut draft, tree, [t.base_tree, t.tree])?.0))? == w.tree {
            work::close(tx, &w, WorkState::Closed)?;
        }
    }
    Ok(())
}

/// What a person has edited and no folder of theirs shows: it didn't fit what else they have. A review that
/// they come back from only hides it for a while.
fn is_apart(view: &View, w: &Workspace) -> Result<bool> {
    if w.state != WorkState::Active || w.review.is_some() {
        return Ok(false);
    }
    let Some(agent) = view.agent(&w.agent)? else { return Ok(false) };
    if !agent.person {
        return Ok(false);
    }
    let shown = shown_workspace(view, &agent, Some(w.id))?;
    is_apart_from(view, w.id, shown)
}

fn shown_workspace(view: &View, agent: &Agent, known_active: Option<WorkspaceId>) -> Result<Option<WorkspaceId>> {
    match agent.workspace {
        Some(id) if known_active == Some(id) => Ok(Some(id)),
        Some(id) => view.value("SELECT id FROM workspaces WHERE id = ?1 AND state = 'active'", (id,)),
        None => Ok(None),
    }
}

fn is_apart_from(view: &View, id: WorkspaceId, shown: Option<WorkspaceId>) -> Result<bool> {
    if shown == Some(id) {
        return Ok(false);
    }
    match shown {
        Some(shown) => Ok(view.value::<i64>("SELECT 1 FROM workspaces WHERE id = ?1 AND went_to = ?2", (id, shown))?.is_none()),
        None => Ok(true),
    }
}

/// Somebody needed no edits. Where trunk and the person had different versions, they have seen both, and
/// left it at that of trunk. The rest is still the person's.
pub fn left_alone(tx: &Tx, w: &Workspace) -> Result<()> {
    let mut draft = Draft::new(&**tx);
    let mut over = vec![];
    for t in those(tx, &w.taken)?.into_iter().filter(|t| t.landed.is_none()) {
        let clash = add(&mut draft, w.base_tree, [t.base_tree, t.tree])?.1;
        over.extend(split(tx, &mut draft, w.base_tree, &t, &|path| clash.contains(path))?.0);
    }
    tx.put(&tx.pack(draft.new)?)?;
    over.into_iter().try_for_each(|id| is_over(tx, id, w.base))?;
    decided(tx, w.id)
}

pub fn new(tx: &Tx, work: WorkspaceId, [from, to]: [Hash; 2], part_of: Option<&Taken>) -> Result<i64> {
    tx.insert(
        "INSERT INTO taken (work, base_tree, tree, part_of, origin) VALUES (?1, ?2, ?3, ?4, ?5)",
        (work, from, to, part_of.map(|t| t.id), part_of.map(|t| t.origin.unwrap_or(t.id))),
    )
}

/// The part of it in some paths, as they are called in the snapshot `onto`, and the rest. It is divided where
/// it was made, as there nothing collides.
fn split(tx: &Tx, draft: &mut Draft, onto: Hash, t: &Taken, is_in: &dyn Fn(&str) -> bool) -> Result<(Option<i64>, Option<i64>)> {
    let since = diff_trees(draft, t.base_tree, onto)?;
    let now: BTreeMap<&str, &str> = renames(draft, &since)?.into_iter().map(|(from, to)| (&*from.path, &*to.path)).collect();
    let (inside, outside): (Vec<_>, Vec<_>) = diff_trees(draft, t.base_tree, t.tree)?.into_iter().partition(|d| is_in(now.get(&*d.path).unwrap_or(&&*d.path)));
    if inside.is_empty() || outside.is_empty() {
        return Ok(if inside.is_empty() { (None, Some(t.id)) } else { (Some(t.id), None) });
    }
    let without = draft.apply(t.base_tree, &outside.into_iter().map(|d| (d.path, d.after)).collect())?.tree;
    Ok((Some(new(tx, t.work, [without, t.tree], Some(t))?), Some(new(tx, t.work, [t.base_tree, without], Some(t))?)))
}

/// What some work has of the edits of people: in these paths, and in all others. What is over counts for
/// both, as long as their base is older.
pub fn parts(tx: &Tx, draft: &mut Draft, mut onto: Hash, ids: &[i64], is_in: &dyn Fn(&str) -> bool) -> Result<[Vec<i64>; 2]> {
    let [mut inside, mut outside] = [vec![], vec![]];
    for t in those(tx, ids)? {
        let (a, b) = if t.landed.is_some() { (Some(t.id), Some(t.id)) } else { split(tx, draft, onto, &t, is_in)? };
        inside.extend(a);
        outside.extend(b);
        onto = add(draft, onto, [t.base_tree, t.tree])?.0;
    }
    Ok([inside, outside])
}

// --- What there is to take ---

/// What somebody can take along of a person's edits.
pub struct Offer {
    /// The person's work without it.
    pub tree: Hash,
    /// Files with edits that somebody else brings to trunk already, and who: an agent, or a task that waits
    /// for one.
    pub others: BTreeMap<String, String>,
    /// What somebody had, and has no more.
    free: Vec<i64>,
}

pub fn offer(view: &View, draft: &mut Draft, person: &Workspace, me: Option<&Workspace>) -> Result<Offer> {
    let taken = all(view, person)?;
    let from = if person.tree == person.base_tree && view.is_person(&person.agent)? {
        person.base_tree
    } else {
        basis_with(view, draft, person, &taken)?
    };
    offer_from(view, draft, person, from, taken, me)
}

fn offer_from(view: &View, draft: &mut Draft, person: &Workspace, from: Hash, taken: Vec<Taken>, me: Option<&Workspace>) -> Result<Offer> {
    let mut offer = Offer { tree: from, others: BTreeMap::new(), free: vec![] };
    for s in view.all::<Submission>("WHERE workspace = ?1 AND state = 'open' ORDER BY id", (person.id,))? {
        let [from, to] = s.as_handed();
        let edits = [basis_of(view, draft, &s, from)?, to];
        offer.is_brought(draft, edits, Some(&person.agent))?;
    }
    let open: Vec<Taken> = taken.into_iter().filter(|t| t.landed.is_none()).collect();
    let holders = if open.is_empty() { BTreeMap::new() } else { holders(view, me.map_or(WorkspaceId(0), |me| me.id))? };
    let mine: BTreeSet<i64> = those(view, me.map_or(&[], |me| &me.taken))?.iter().map(|t| t.id).collect();
    for t in open {
        let who = holders.get(&t.id);
        if who.is_some() || mine.contains(&t.id) { offer.is_brought(draft, [t.base_tree, t.tree], who)? } else { offer.free.push(t.id) }
    }
    // Whatever the person calls such a file by now, the same edits are in it.
    if !offer.others.is_empty() {
        for (before, after) in renames(draft, &diff_trees(draft, offer.tree, person.tree)?)? {
            if let Some(who) = offer.others.get(&before.path).cloned() {
                offer.others.insert(after.path.clone(), who);
            }
        }
    }
    Ok(offer)
}

impl Offer {
    fn is_brought(&mut self, draft: &mut Draft, edits: [Hash; 2], by: Option<&String>) -> Result<()> {
        let before = self.tree;
        self.tree = add(draft, before, edits)?.0;
        if let Some(who) = by {
            self.others.extend(diff_trees(draft, before, self.tree)?.into_iter().map(|d| (d.path, who.clone())));
        }
        Ok(())
    }

    /// From now on somebody has all there is in these paths. Edits that somebody had before are the same
    /// ones again, as whoever goes back to an earlier save may still land them.
    pub fn take(&self, tx: &Tx, draft: &mut Draft, person: &Workspace, is_in: &dyn Fn(&str) -> bool) -> Result<Vec<i64>> {
        let [mut ids, _] = parts(tx, draft, self.tree, &self.free, is_in)?;
        let before = those(tx, &ids)?.iter().try_fold(self.tree, |tree, t| Ok::<_, knujia_core::Error>(add(draft, tree, [t.base_tree, t.tree])?.0))?;
        let edits = diff_trees(draft, before, person.tree)?.into_iter().filter(|d| is_in(&d.path)).map(|d| (d.path, d.after)).collect();
        let after = draft.apply(before, &edits)?.tree;
        if after != before {
            ids.push(new(tx, person.id, [before, after], None)?);
        }
        Ok(ids)
    }
}

/// Whoever goes back to an earlier state may have had edits of a person there that somebody else has by now.
pub fn nobody_else_has(view: &View, before: &Workspace, w: &Workspace) -> Result<()> {
    let holders = if w.taken.is_empty() { BTreeMap::new() } else { holders(view, w.id)? };
    let has: BTreeSet<i64> = those(view, &before.taken)?.iter().map(|t| t.id).collect();
    match those(view, &w.taken)?.iter().filter(|t| t.landed.is_none() && !has.contains(&t.id)).find_map(|t| holders.get(&t.id)) {
        Some(who) => Err(err!("taken", "There are edits of a person in it that {who} is bringing to trunk by now.").status(409).next("When that has landed, it works.").next(format!("If you need it before, ask: say --to {who}."))),
        None => Ok(()),
    }
}

/// Who else is going to land edits of a person: whoever works on them or has handed them in, and tasks with
/// work that the next one goes on with. Somebody who has disappeared without a task doesn't count.
fn holders(view: &View, me: WorkspaceId) -> Result<BTreeMap<i64, String>> {
    let all: Vec<(Json<Vec<i64>>, WorkspaceId, String, Option<TaskId>, bool)> = view.rows(
        "SELECT taken, id, agent, task, state = 'active' FROM workspaces w WHERE taken <> '[]' AND id <> ?1 AND (state = 'active' AND (task IS NOT NULL OR tree <> base_tree)
           OR state IN ('closed', 'lost') AND tree <> base_tree AND id = (SELECT max(id) FROM workspaces WHERE task = w.task) AND EXISTS (SELECT 1 FROM tasks WHERE id = w.task AND state = 'open'))
         UNION ALL SELECT taken, workspace, agent, task, 1 FROM submissions WHERE taken <> '[]' AND state = 'open' AND workspace <> ?1",
        (me,),
    )?;
    let mut holders = BTreeMap::new();
    for (ids, work, agent, task, is_on_it) in all {
        let who = match task {
            Some(task) if !is_on_it => task.to_string(),
            None if !view.project.is_here(&agent) => continue,
            _ => agent,
        };
        // What a person has handed in themselves is what they have, and not what they have taken.
        holders.extend(those(view, &ids)?.into_iter().filter(|t| t.work != work).map(|t| (t.id, who.clone())));
    }
    Ok(holders)
}

/// Whether nobody will bring the edits in this work to trunk unless somebody takes them along: a person's
/// in their own folder, and what an agent left that went without landing it and was on no task, which
/// others would get.
pub fn is_left(view: &View, w: &Workspace) -> Result<bool> {
    let is_gone = || view.project.seems_gone(&w.agent) || !view.project.is_here(&w.agent);
    Ok(w.state == WorkState::Active && w.review.is_none() && (view.is_person(&w.agent)? || w.is_loose() && is_gone()))
}

/// Whether what somebody has left in these files is worth a word to an agent: if its task or its own edits
/// are about them. Whoever is alone here gets all of it, as their person may mean what the last one has begun.
fn touches(paths: &BTreeSet<String>, about: Option<&[String]>) -> bool {
    let is_about = |path: &String, a: &String| near::is_in(path, a) || path.strip_suffix(a.as_str()).is_some_and(|above| above.ends_with('/'));
    about.is_none_or(|about| paths.iter().any(|path| about.iter().any(|a| is_about(path, a))))
}

/// Whether trunk still has a place for a file. What was edited in something that is gone since is of no use.
fn has_place(view: &View, trunk: Hash, w: &Workspace, path: &str) -> Result<bool> {
    if find(view, trunk, path)?.is_some() {
        return Ok(true);
    }
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    Ok(find(view, w.base_tree, path)?.is_none() && (view.has_dir(trunk, dir) || !view.has_dir(w.base_tree, dir)))
}

/// What `who` hears of that before they do what they were asked for.
pub fn left_for(view: &View, who: &str, asked: &str) -> Result<Vec<String>> {
    if talk::here(view)?.iter().all(|name| name == who) {
        return not_on_trunk(view, false);
    }
    let named = parse_ref(asked).and_then(|id| if let Ref::Task(id) = id { view.task(id).ok() } else { None });
    let now = if asked.is_empty() { work::current(view, who)? } else { None };
    let task = named.or(now.as_ref().and_then(|w| w.task).map(|id| view.task(id)).transpose()?);
    let edited = now.map(|w| diff_trees(view, w.base_tree, w.tree)).transpose()?.into_iter().flatten().map(|d| d.path).collect::<Vec<_>>();
    let about = task.map_or_else(|| [names::paths(asked), edited.clone()].concat(), |task| tasks::about(&task, &edited));
    left(view, false, Some(&about))
}

/// What there is of that. A person's own edits are for everybody who works here, because their person may be
/// talking about them. `stuck`: only what keeps a person's folder from getting what lands.
pub fn not_on_trunk(view: &View, stuck: bool) -> Result<Vec<String>> {
    left(view, stuck, None)
}

const MERGE_OPTIONS: Options = Options { labels: None, syntax: Some(&knujia_code::Meaning) };

/// Whether merging `yours` from `from` onto `trunk` collides and whether any edits remain on top of
/// `trunk`, without computing unsettled markers or packing new objects.
fn merge_status(view: &View, draft: &Draft, from: Hash, yours: Hash, trunk: Hash) -> Result<(bool, bool)> {
    if from == trunk {
        return Ok((false, yours != trunk));
    }
    if from == yours || yours == trunk {
        return Ok((false, false));
    }
    let status = view.versions.merges.get("", &[Some(from), Some(yours), Some(trunk)], || {
        let mut scratch = Draft::new(draft);
        let (tree, merged) = merge_trees(&mut scratch, from, yours, trunk, &MERGE_OPTIONS)?;
        Ok((!merged.conflicts.is_empty(), tree != trunk))
    })?;
    Ok(*status)
}

// Force `workspaces_active` so `ORDER BY id DESC` never falls back to scanning closed workspaces.
const LEFT_ALL_SQL: &str = "INDEXED BY workspaces_active
    WHERE state = 'active' AND review IS NULL AND tree <> base_tree
      AND (task IS NULL AND updated > ?1 OR agent IN (SELECT name FROM agents WHERE person))
    ORDER BY id DESC";
const LEFT_STUCK_SQL: &str = "INDEXED BY workspaces_active
    WHERE state = 'active' AND review IS NULL AND tree <> base_tree
      AND agent IN (SELECT name FROM agents WHERE person)
    ORDER BY id DESC";

/// `about`: of what agents have left, only what has to do with these files.
fn left(view: &View, stuck: bool, about: Option<&[String]>) -> Result<Vec<String>> {
    // What went unnoticed for long is hardly what somebody means.
    const LEFT: usize = 3;
    let workspaces: Vec<Workspace> = if stuck {
        view.all(LEFT_STUCK_SQL, ())?
    } else {
        view.all(LEFT_ALL_SQL, (now() - 24 * 3_600_000,))?
    };
    if workspaces.is_empty() {
        return Ok(vec![]);
    }
    let (mut lines, mut left, trunk) = (vec![], 0, view.head()?.tree);
    let mut agents: HashMap<&str, (bool, Option<WorkspaceId>)> = HashMap::new();
    for w in &workspaces {
        let who = &w.agent;
        let (person, shown) = match agents.get(who.as_str()) {
            Some(&info) => info,
            None => {
                let info = match view.agent(who)? {
                    Some(agent) if agent.person => (true, shown_workspace(view, &agent, Some(w.id))?),
                    _ => (false, None),
                };
                agents.insert(who, info);
                info
            }
        };
        let is_apart = person && is_apart_from(view, w.id, shown)?;
        let is_gone = || view.project.seems_gone(who) || !view.project.is_here(who);
        if (!person || is_apart) && (stuck && !person || left == LEFT || (!person && !(w.is_loose() && is_gone()))) {
            continue;
        }
        let mut draft = Draft::new(view);
        let taken = all(view, w)?;
        let from = basis_with(view, &mut draft, w, &taken)?;
        let (has_conflicts, has_edits) = merge_status(view, &draft, from, w.tree, trunk)?;
        let collides = person && !is_apart && has_conflicts;
        if !collides && (stuck && !is_apart || !has_edits) {
            continue;
        }
        let offer = offer_from(view, &mut draft, w, from, taken, None)?;
        let mut free: BTreeSet<String> = diff_trees(&draft, offer.tree, w.tree)?.into_iter().map(|d| d.path).filter(|path| !offer.others.contains_key(path)).collect();
        if !person {
            let gone = free.iter().filter(|path| !has_place(view, trunk, w, path).unwrap_or(true)).cloned().collect::<Vec<_>>();
            gone.iter().for_each(|path| _ = free.remove(path));
        }
        if free.is_empty() || !person && !touches(&free, about) {
            continue;
        }
        left += usize::from(!person || is_apart);
        let mut edits = near::footprint(view, w)?.in_words_of(5, |path| free.contains(path));
        if edits.is_empty() {
            // They have taken something back that has landed since.
            edits = some(free, 5);
        }
        let what = if person { "has edited this in the project's own folder" } else { "stopped before landing this" };
        let then = if is_apart { "It didn't fit what else they have, so it is in no folder any more. If your person means it, take it along before you edit" } else if collides { "It collides with trunk, so nothing new gets there. Settle that too" } else { "If your person means that, take it along before you edit" };
        // What to do about it stands at the end, and is never cut.
        lines.push(format!("{who} {what}: {}. {then}: undo . --at {}", short(&edits, 160), w.id));
    }
    Ok(lines)
}

// --- What agents take along of each other ---

/// A file of other work that somebody has taken along: its path there, and how it was before and after
/// those edits. It stands in `told`, as `has ["a.txt",["f","…"],["f","…"]]`.
type Along = (String, Option<FileRef>, Option<FileRef>);

fn read_along(what: &str) -> Option<Along> {
    serde_json::from_str(what.strip_prefix("has ")?).ok()
}

/// What some work has like that, and of which.
pub fn along_in(view: &View, w: WorkspaceId) -> Result<Vec<(WorkspaceId, Delta)>> {
    let all: Vec<(WorkspaceId, String)> = view.rows("SELECT other, what FROM told WHERE workspace = ?1 AND what LIKE 'has %'", (w,))?;
    Ok(all.into_iter().filter_map(|(other, what)| read_along(&what).map(|(path, before, after)| (other, Delta { path, before, after }))).collect())
}

/// Work `w` has these edits of `other` from now on, and what it had of the same files before is old.
/// They were made on top of `base`.
pub fn along(tx: &Tx, w: WorkspaceId, other: WorkspaceId, base: Hash, edits: &Edits) -> Result<()> {
    for what in tx.column::<String>("SELECT what FROM told WHERE workspace = ?1 AND other = ?2 AND what LIKE 'has %'", (w, other))? {
        if read_along(&what).is_none_or(|(path, ..)| edits.contains_key(&path)) {
            tx.run("DELETE FROM told WHERE workspace = ?1 AND other = ?2 AND what = ?3", (w, other, what))?;
        }
    }
    for (path, after) in edits {
        let along: Along = (path.clone(), find(&**tx, base, path)?, *after);
        near::first_time(tx, w, other, &format!("has {}", serde_json::to_string(&along)?))?;
    }
    Ok(())
}

/// The edits in some work that aren't its agent's own, by path, and whose they are. Theirs they are as long
/// as they bring them to trunk, in the work that they are at or in a landing that nobody has taken back. Then they hear of everything
/// that is in the way. If they have dropped an edit or are gone, it belongs to whoever has it: somebody
/// has to hear.
pub fn of_others(view: &View, w: &Workspace) -> Result<HashMap<String, Vec<(String, Edited)>>> {
    let all: Vec<(String, WorkspaceId, String, bool, Hash)> = view.rows(
        "SELECT t.what, w.id, w.agent, w.state = 'active', w.tree FROM told t JOIN workspaces w ON w.id = t.other WHERE t.workspace = ?1 AND t.what LIKE 'has %' AND w.agent <> ?2",
        (w.id, &w.agent),
    )?;
    let mut found: HashMap<String, Vec<(String, Edited)>> = HashMap::new();
    let mut brought: HashMap<WorkspaceId, Vec<Hash>> = HashMap::new();
    for (what, work, agent, is_active, tree) in all {
        let Some((path, before, after)) = read_along(&what) else { continue };
        let trees = match brought.entry(work) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let mut trees: Vec<Hash> = view.column(
                    "SELECT tree FROM submissions s WHERE workspace = ?1 AND state IN ('open', 'landed')
                       AND NOT EXISTS (SELECT 1 FROM submissions u WHERE u.undoes = s.change AND u.state = 'landed') ORDER BY id DESC",
                    (work,),
                )?;
                if is_active && view.project.is_here(&agent) {
                    trees.insert(0, tree);
                }
                new.insert(trees)
            }
        };
        for tree in &*trees {
            if still_has(view, &path, [before, after], find(view, *tree, &path)?)? {
                found.entry(path).or_default().push((agent, [before, after]));
                break;
            }
        }
    }
    Ok(found)
}

/// Whether a version of a file has an edit, also if it went on since. It hasn't if the edit could simply be
/// added once more.
fn still_has(view: &View, path: &str, [before, after]: Edited, now: Option<FileRef>) -> Result<bool> {
    let (Some(old), Some(new), Some(this)) = (before, after, now) else { return Ok(now == after || now.is_some() && before.is_none()) };
    if this == new || this == old {
        return Ok(this == new);
    }
    let still = view.versions.still.get(path, &[old, new, this].map(|file| Some(file.hash)), || {
        let options = Options { labels: None, syntax: Some(&knujia_code::Meaning) };
        Ok(match merge_file(view, path, before, this, new, &options)? {
            FileMerge::Same(file) => file == this,
            FileMerge::Text(_, merged) => !merged.regions.is_empty() || Hash::of(&merged.text) == this.hash,
            FileMerge::Binary => true,
        })
    })?;
    Ok(*still)
}

/// A file before and after some edits.
pub type Edited = [Option<FileRef>; 2];

/// That somebody has this file of other work, as it is there.
pub fn has(path: &str, file: Option<FileRef>) -> String {
    format!("{path} {}", file.map_or("deleted".into(), |file| file.hash.to_string()))
}

/// The files of some work whose edits somebody has taken along, as they were then. They are in both by
/// now, and that is in nobody's way.
pub fn had(view: &View, from: &Workspace, by: &str) -> Result<HashSet<String>> {
    // Of an agent who may still land them itself, only this is known.
    let told: Vec<String> = view.column("SELECT what FROM told WHERE other = ?2 AND what LIKE 'has %' AND workspace IN (SELECT id FROM workspaces WHERE state = 'active' AND agent = ?1)", (by, from.id))?;
    let ids: Vec<Json<Vec<i64>>> = view.column("SELECT taken FROM workspaces WHERE state = 'active' AND agent = ?1 AND taken <> '[]'", (by,))?;
    let mut had: HashSet<String> = told.iter().filter_map(|what| read_along(what)).map(|(path, _, after)| has(&path, after)).collect();
    for t in those(view, &ids.into_iter().flat_map(|ids| ids.0).collect::<Vec<_>>())?.iter().filter(|t| t.work == from.id) {
        had.extend(diff_trees(view, t.base_tree, t.tree)?.into_iter().map(|d| has(&d.path, d.after)));
    }
    Ok(had)
}

// --- The folder ---

const FOLLOW_MINE_SQL: &str = "WHERE agent = ?1 AND state = 'active' AND review IS NULL AND ifnull(went_to, 0) IS NOT (SELECT workspace FROM agents WHERE name = ?1)";

fn next_to_follow(view: &View, who: &str) -> Result<Option<(Workspace, bool)>> {
    // What waits for the end of a review stays as it was left.
    let mine: Vec<Workspace> = view.all(FOLLOW_MINE_SQL, (who,))?;
    if mine.is_empty() {
        return Ok(None);
    }
    let head = view.head()?;
    for w in mine {
        let mut draft = Draft::new(view);
        let from = basis(view, &mut draft, &w)?;
        let (has_conflicts, has_edits) = merge_status(view, &draft, from, w.tree, head.tree)?;
        if has_conflicts {
            continue;
        }
        // Edits that are away for a moment have to come back to here, as long as somebody may land them.
        let is_over = !has_edits
            && !all(view, &w)?.iter().any(|t| t.landed.is_none())
            && view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open'", (w.id,))?.is_none();
        if is_over || head.id != w.base {
            return Ok(Some((w, is_over)));
        }
    }
    Ok(None)
}

/// A person never brings in trunk. Their folder follows it by itself, with what they have edited on
/// top. Where the two don't merge it stays as it is, until an agent has settled that. What was set apart
/// goes the same way, so it is over as soon as it is on trunk.
pub fn follow(ctx: &Ctx) -> Result<()> {
    let who = &ctx.who.name;
    let work_out = |view: &View| {
        let Some((w, is_over)) = next_to_follow(view, who)? else { return Ok(None) };
        let news = work::renew(view, &w)?;
        Ok(news.merged.conflicts.is_empty().then_some((w, news, is_over)))
    };
    // Mostly there is nothing to do, and that has to wait for nobody.
    while ctx.project.read(|view| Ok(next_to_follow(view, who)?.is_some()))? {
        ctx.project.change(work_out, |tx, plan| {
            let Some((before, news, is_over)) = plan else { return Ok(Some(())) };
            if tx.workspace(before.id)? != before || news.w.base != tx.head()?.id || !tx.put(&news.packed)? {
                return Ok(None);
            }
            if !is_over {
                return work::store(tx, Some(&before), &mut { news.w }, "", false).map(Some);
            }
            work::close(tx, &before, WorkState::Closed)?;
            // It came back from landing, and somebody else has settled it.
            before.task.map(|task| tasks::finish(tx, task, who, "Nothing of it is left to land.")).transpose()?;
            Ok(Some(()))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Caller;
    use crate::project::Project;
    use knujia_core::objects::{EMPTY_TREE, Kind};
    use std::sync::Arc;
    use std::time::Instant;

    /// Builds a realistic Rust module with 12 functions so tree-sitter semantic merge and zstd do real work.
    fn rust_module(mod_idx: usize, tweaks: &[(usize, &str)]) -> Vec<u8> {
        let mut s = format!("//! Module {mod_idx}: realistic workload for taken benchmarks.\n\n");
        s.push_str(&format!("pub struct State{mod_idx} {{\n    pub count: usize,\n    pub label: String,\n}}\n\n"));
        for f in 0..12 {
            let body = tweaks
                .iter()
                .find(|(idx, _)| *idx == f)
                .map_or("let acc = x.wrapping_mul(31).wrapping_add(y);\n    acc ^ (acc >> 3)", |(_, b)| *b);
            s.push_str(&format!(
                "pub fn compute_{mod_idx}_{f}(x: usize, y: usize) -> usize {{\n    {body}\n}}\n\n"
            ));
        }
        s.into_bytes()
    }

    fn put_tree(tx: &Tx, base: Hash, files: &[(&str, Vec<u8>)]) -> Result<Hash> {
        let mut draft = Draft::new(&**tx);
        let mut edits = Edits::new();
        for (path, bytes) in files {
            let data: Arc<[u8]> = bytes.clone().into();
            let hash = Hash::of(&data);
            draft.new.blobs.insert(hash, data);
            edits.insert((*path).to_string(), Some(FileRef { kind: Kind::File, hash }));
        }
        let tree = draft.apply(base, &edits)?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        Ok(tree)
    }

    fn add_agent(tx: &Tx, name: &str, person: bool) -> Result<()> {
        tx.run(
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES (?1, ?2, '', 's', 1, 1, 1, ?3)",
            (name, person, if person { name } else { "" }),
        )?;
        Ok(())
    }

    fn add_workspace(tx: &Tx, agent: &str, task: Option<TaskId>, review: Option<SubmissionId>, state: &str, base: ChangeId, base_tree: Hash, tree: Hash, updated: i64) -> Result<WorkspaceId> {
        tx.insert(
            "INSERT INTO workspaces (agent, task, review, state, base, base_tree, tree, note, conflicts, taken, at, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '[]', '[]', ?8, ?8)",
            (agent, task, review, state, base, base_tree, tree, updated),
        )
        .map(WorkspaceId)
    }

    #[test]
    fn left_distinguishes_colliding_clean_apart_stuck_and_loose_agents() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let (c1_tree, c2_tree) = project
            .write(|tx| {
                let c1 = put_tree(
                    tx,
                    *EMPTY_TREE,
                    &[
                        ("src/a.rs", rust_module(0, &[])),
                        ("src/b.rs", rust_module(1, &[])),
                        ("src/c.rs", rust_module(2, &[])),
                        ("src/d.rs", rust_module(3, &[])),
                        ("src/e.rs", rust_module(4, &[])),
                    ],
                )?;
                let c1_row = tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, c1) })?;
                assert_eq!(c1_row.id, ChangeId(2));
                // Trunk advances: modifies compute_0_0 in a.rs and compute_3_0 in d.rs.
                let c2 = put_tree(
                    tx,
                    c1,
                    &[
                        ("src/a.rs", rust_module(0, &[(0, "x.wrapping_add(y).wrapping_add(100)")])),
                        ("src/d.rs", rust_module(3, &[(0, "x.wrapping_add(42)")])),
                    ],
                )?;
                let c2_row = tx.add_change(Change { summary: "Advance".into(), ..Change::new(ChangeKind::Land, c2) })?;
                assert_eq!(c2_row.id, ChangeId(3));

                // Agents: persons eva (colliding), pat (clean), sam (apart + current at head), ria (hidden by review),
                // dan (edits already identical to trunk); non-person loose bots: gone_bot (offline), live_bot (online).
                for name in ["eva", "pat", "sam", "ria", "dan"] {
                    add_agent(tx, name, true)?;
                }
                for name in ["gone_bot", "live_bot"] {
                    add_agent(tx, name, false)?;
                }
                let t = now();

                // 1. eva: collides with C3 on src/a.rs compute_0_0.
                let eva_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(0, "x.wrapping_sub(y).wrapping_add(999)")]))])?;
                let w_eva = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, eva_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'eva'", (w_eva,))?;

                // 2. pat: clean merge with C3 (edits compute_0_11 in src/a.rs + src/b.rs).
                let pat_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(11, "x + y + 7")])), ("src/b.rs", rust_module(1, &[(2, "x * 2")]))])?;
                let w_pat = add_workspace(tx, "pat", None, None, "active", ChangeId(2), c1, pat_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'pat'", (w_pat,))?;

                // 3. sam: has an apart workspace (w_sam_apart) AND a current workspace at head with edits (w_sam_now, fast-path from == head).
                let sam_apart_tree = put_tree(tx, c1, &[("src/c.rs", rust_module(2, &[(1, "x + 5")]))])?;
                let _w_sam_apart = add_workspace(tx, "sam", None, None, "active", ChangeId(2), c1, sam_apart_tree, t)?;
                let sam_now_tree = put_tree(tx, c2, &[("src/e.rs", rust_module(4, &[(1, "x + 8")]))])?;
                let w_sam_now = add_workspace(tx, "sam", None, None, "active", ChangeId(3), c2, sam_now_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'sam'", (w_sam_now,))?;

                // 4. ria: active edit workspace temporarily hidden by an active review (went_to = w_ria_rev), so NOT apart.
                let ria_tree = put_tree(tx, c2, &[("src/b.rs", rust_module(1, &[(4, "x + 9")]))])?;
                let w_ria_own = add_workspace(tx, "ria", None, None, "active", ChangeId(3), c2, ria_tree, t)?;
                let sub = tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                     VALUES (?1, 'pat', '', ?2, 3, ?2, ?2, 's', 'w', '', '[]', 0, 'open', '{}', ?3, ?3)",
                    (w_pat, c2, t),
                )?;
                let w_ria_rev = add_workspace(tx, "ria", None, Some(SubmissionId(sub)), "active", ChangeId(3), c2, c2, t)?;
                tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (w_ria_rev, w_ria_own))?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'ria'", (w_ria_rev,))?;

                // 5. dan: edited src/d.rs identically to what landed in C3 -> after merge has_edits == false!
                let dan_tree = put_tree(tx, c1, &[("src/d.rs", rust_module(3, &[(0, "x.wrapping_add(42)")]))])?;
                let w_dan = add_workspace(tx, "dan", None, None, "active", ChangeId(2), c1, dan_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'dan'", (w_dan,))?;

                // 6. gone_bot: loose workspace, offline (not in presence).
                let gone_tree = put_tree(tx, c1, &[("src/c.rs", rust_module(2, &[(5, "x + 123")]))])?;
                let w_gone = add_workspace(tx, "gone_bot", None, None, "active", ChangeId(2), c1, gone_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'gone_bot'", (w_gone,))?;

                // 7. live_bot: loose workspace, online (present!).
                let live_tree = put_tree(tx, c1, &[("src/e.rs", rust_module(4, &[(5, "x + 456")]))])?;
                let w_live = add_workspace(tx, "live_bot", None, None, "active", ChangeId(2), c1, live_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'live_bot'", (w_live,))?;

                Ok((c1, c2))
            })
            .unwrap();
        let _ = (c1_tree, c2_tree);

        // Advance hub clock past PATIENCE so gone_bot is offline, then mark live_bot as online.
        project.let_pass(crate::team::PATIENCE);
        project.meet(&Caller::named("live_bot"), true).unwrap();

        let all = project.read(|view| not_on_trunk(view, false)).unwrap();
        let joined = all.join("\n");
        assert!(all.iter().any(|l| l.starts_with("eva ") && l.contains("It collides with trunk")), "{joined}");
        assert!(all.iter().any(|l| l.starts_with("pat ") && !l.contains("collides")), "{joined}");
        assert!(all.iter().any(|l| l.starts_with("sam ") && l.contains("It didn't fit what else they have")), "{joined}");
        assert!(all.iter().any(|l| l.starts_with("sam ") && l.contains("src/e.rs") && !l.contains("collides")), "{joined}");
        assert!(all.iter().any(|l| l.starts_with("ria ") && !l.contains("It didn't fit")), "{joined}");
        assert!(!all.iter().any(|l| l.starts_with("dan ")), "identical-to-trunk edits must not be listed: {joined}");
        assert!(all.iter().any(|l| l.starts_with("gone_bot stopped before landing this")), "{joined}");
        assert!(!all.iter().any(|l| l.starts_with("live_bot ")), "online loose agent must not be listed: {joined}");

        let stuck = project.read(|view| not_on_trunk(view, true)).unwrap();
        let stuck_joined = stuck.join("\n");
        assert_eq!(stuck.len(), 2, "only eva (colliding) and sam (apart) should be stuck: {stuck_joined}");
        assert!(stuck.iter().any(|l| l.starts_with("eva ") && l.contains("It collides with trunk")), "{stuck_joined}");
        assert!(stuck.iter().any(|l| l.starts_with("sam ") && l.contains("It didn't fit")), "{stuck_joined}");

        // Check about-filtering via left_for when another agent is present.
        let filtered_miss = project.read(|view| left_for(view, "checker", "touch src/e.rs")).unwrap();
        assert!(!filtered_miss.iter().any(|l| l.starts_with("gone_bot ")), "gone_bot only touched src/c.rs: {filtered_miss:?}");
        assert!(filtered_miss.iter().any(|l| l.starts_with("eva ")), "person edits always shown: {filtered_miss:?}");
        let filtered_hit = project.read(|view| left_for(view, "checker", "touch src/c.rs")).unwrap();
        assert!(filtered_hit.iter().any(|l| l.starts_with("gone_bot ")), "gone_bot touched src/c.rs: {filtered_hit:?}");
    }

    #[test]
    fn follow_skips_colliding_workspace_and_advances_once_trunk_resolves_it() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();

        let (c1, w_eva) = project
            .write(|tx| {
                add_agent(tx, "eva", true)?;
                let c1 = put_tree(tx, *EMPTY_TREE, &[("src/a.rs", rust_module(0, &[])), ("src/b.rs", rust_module(1, &[]))])?;
                tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, c1) })?;
                // Trunk C3 edits compute_0_0 in src/a.rs.
                let c2 = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(0, "x + 111")]))])?;
                tx.add_change(Change { summary: "Conflicting".into(), ..Change::new(ChangeKind::Land, c2) })?;
                // eva edits the same function compute_0_0 in src/a.rs + a clean edit in src/b.rs.
                let eva_tree = put_tree(
                    tx,
                    c1,
                    &[
                        ("src/a.rs", rust_module(0, &[(0, "x + 222")])),
                        ("src/b.rs", rust_module(1, &[(3, "x * 9")])),
                    ],
                )?;
                let w_eva = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, eva_tree, now())?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'eva'", (w_eva,))?;
                Ok((c1, w_eva))
            })
            .unwrap();

        let eva = Caller::person("eva");
        let ctx = Ctx { project: &project, who: &eva, id: "", late: false };

        // Collides -> follow must leave workspace untouched at C2 across repeated polls.
        follow(&ctx).unwrap();
        follow(&ctx).unwrap();
        let ws = project.read(|view| view.workspace(w_eva)).unwrap();
        assert_eq!(ws.base, ChangeId(2));
        assert_eq!(ws.state, WorkState::Active);

        // Trunk advances to C4 which reverts src/a.rs to match eva's change and adds a clean edit elsewhere.
        project
            .write(|tx| {
                let c4 = put_tree(
                    tx,
                    c1,
                    &[
                        ("src/a.rs", rust_module(0, &[(0, "x + 222")])),
                        ("src/b.rs", rust_module(1, &[(0, "x + 333")])),
                    ],
                )?;
                tx.add_change(Change { summary: "Resolve".into(), ..Change::new(ChangeKind::Land, c4) })?;
                Ok(())
            })
            .unwrap();

        // Now follow must advance eva's workspace cleanly to C4, keeping her edit to src/b.rs compute_1_3.
        follow(&ctx).unwrap();
        let ws = project.read(|view| view.workspace(w_eva)).unwrap();
        assert_eq!(ws.base, ChangeId(4));
        assert_eq!(ws.state, WorkState::Active);
        let b_text = project.read(|view| Ok(view.text(ws.tree, "src/b.rs").unwrap())).unwrap();
        assert!(b_text.contains("x * 9") && b_text.contains("x + 333"), "{b_text}");

        // Subsequent follow at HEAD is a no-op and keeps workspace active.
        follow(&ctx).unwrap();
        assert_eq!(project.read(|view| view.workspace(w_eva)).unwrap().base, ChangeId(4));
    }

    #[test]
    #[ignore]
    fn bench_taken_left_and_follow() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench", &dir.path().join("bench.db")).unwrap();

        let (w_eva, _w_pat, _w_bot) = project
            .write(|tx| {
                // Seed 16 non-trivial Rust modules on C2.
                let base_files: Vec<(String, Vec<u8>)> = (0..16).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, &[]))).collect();
                let base_refs: Vec<(&str, Vec<u8>)> = base_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let c1 = put_tree(tx, *EMPTY_TREE, &base_refs)?;
                tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, c1) })?;

                // Trunk advances to C3 modifying 8 modules (function 0 in each).
                let c2_files: Vec<(String, Vec<u8>)> = (0..8).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, &[(0, "x.wrapping_add(y).wrapping_add(77)")]))).collect();
                let c2_refs: Vec<(&str, Vec<u8>)> = c2_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let c2 = put_tree(tx, c1, &c2_refs)?;
                tx.add_change(Change { summary: "Trunk work".into(), ..Change::new(ChangeKind::Land, c2) })?;

                add_agent(tx, "eva", true)?;
                add_agent(tx, "pat", true)?;
                add_agent(tx, "old_bot", false)?;
                for i in 0..17 {
                    add_agent(tx, &format!("worker_{i}"), false)?;
                }

                // 30,000 closed workspaces.
                for i in 0..30_000 {
                    add_workspace(tx, &format!("worker_{}", i % 17), None, None, "closed", ChangeId(2), c1, c1, 1)?;
                }

                let t = now();
                // 17 other active workspaces (with tasks, no edits).
                for i in 0..17 {
                    let tid = tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('t', '', 1, 'taken', ?1, 'eva', '', 1, 1)", (format!("worker_{i}"),))?;
                    let wid = add_workspace(tx, &format!("worker_{i}"), Some(TaskId(tid)), None, "active", ChangeId(3), c2, c2, t)?;
                    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (wid, format!("worker_{i}")))?;
                }

                // 1. Colliding person eva: edits 8 modules (mod_00 collides on fn 0; mod_01..07 edit fn 11 cleanly).
                let mut eva_files: Vec<(String, Vec<u8>)> = vec![("src/mod_00.rs".into(), rust_module(0, &[(0, "x.wrapping_sub(y).wrapping_add(999)")]))];
                for i in 1..8 {
                    eva_files.push((format!("src/mod_{i:02}.rs"), rust_module(i, &[(11, "x.wrapping_mul(17).wrapping_add(y)")])));
                }
                let eva_refs: Vec<(&str, Vec<u8>)> = eva_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let eva_tree = put_tree(tx, c1, &eva_refs)?;
                let w_eva = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, eva_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'eva'", (w_eva,))?;

                // 2. Clean person pat: edits 8 modules (mod_00..07 fn 10, cleanly merging with C3 fn 0).
                let pat_files: Vec<(String, Vec<u8>)> = (0..8).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, &[(10, "x.wrapping_mul(23).wrapping_add(y)")]))).collect();
                let pat_refs: Vec<(&str, Vec<u8>)> = pat_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let pat_tree = put_tree(tx, c1, &pat_refs)?;
                let w_pat = add_workspace(tx, "pat", None, None, "active", ChangeId(2), c1, pat_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'pat'", (w_pat,))?;

                // 3. Gone loose agent old_bot: edits 6 modules (mod_02..07 fn 9, cleanly merging with C3).
                let bot_files: Vec<(String, Vec<u8>)> = (2..8).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, &[(9, "x.wrapping_mul(29).wrapping_add(y)")]))).collect();
                let bot_refs: Vec<(&str, Vec<u8>)> = bot_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let bot_tree = put_tree(tx, c1, &bot_refs)?;
                let w_bot = add_workspace(tx, "old_bot", None, None, "active", ChangeId(2), c1, bot_tree, t)?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'old_bot'", (w_bot,))?;

                Ok((w_eva, w_pat, w_bot))
            })
            .unwrap();

        // Advance hub clock past PATIENCE so old_bot counts as gone.
        project.let_pass(crate::team::PATIENCE);

        let eva = Caller::person("eva");
        let ctx = Ctx { project: &project, who: &eva, id: "", late: false };

        // Sanity checks before timing.
        let res_false = project.read(|view| not_on_trunk(view, false)).unwrap();
        let res_true = project.read(|view| not_on_trunk(view, true)).unwrap();
        assert_eq!(res_false.len(), 3, "{res_false:?}");
        assert_eq!(res_true.len(), 1, "{res_true:?}");
        follow(&ctx).unwrap();
        assert_eq!(project.read(|view| view.workspace(w_eva)).unwrap().base, ChangeId(2));

        const RUNS: usize = 5;
        const WARM_ITERS: usize = 5;

        let median = |vals: &[f64]| {
            let mut sorted = vals.to_vec();
            sorted.sort_by(|a, b| a.total_cmp(b));
            sorted[sorted.len() / 2]
        };

        let mut cold_false = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            project.forget_versions();
            let t0 = Instant::now();
            let out = project.read(|view| not_on_trunk(view, false)).unwrap();
            assert_eq!(out.len(), 3);
            cold_false.push(t0.elapsed().as_secs_f64() * 1e6);
        }

        let mut warm_false = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let t0 = Instant::now();
            for _ in 0..WARM_ITERS {
                let out = project.read(|view| not_on_trunk(view, false)).unwrap();
                assert_eq!(out.len(), 3);
            }
            warm_false.push(t0.elapsed().as_secs_f64() * 1e6 / WARM_ITERS as f64);
        }

        let mut cold_true = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            project.forget_versions();
            let t0 = Instant::now();
            let out = project.read(|view| not_on_trunk(view, true)).unwrap();
            assert_eq!(out.len(), 1);
            cold_true.push(t0.elapsed().as_secs_f64() * 1e6);
        }

        let mut warm_true = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let t0 = Instant::now();
            for _ in 0..WARM_ITERS {
                let out = project.read(|view| not_on_trunk(view, true)).unwrap();
                assert_eq!(out.len(), 1);
            }
            warm_true.push(t0.elapsed().as_secs_f64() * 1e6 / WARM_ITERS as f64);
        }

        let mut cold_follow = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            project.forget_versions();
            let t0 = Instant::now();
            follow(&ctx).unwrap();
            cold_follow.push(t0.elapsed().as_secs_f64() * 1e6);
        }

        let mut warm_follow = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let t0 = Instant::now();
            for _ in 0..WARM_ITERS {
                follow(&ctx).unwrap();
            }
            warm_follow.push(t0.elapsed().as_secs_f64() * 1e6 / WARM_ITERS as f64);
        }

        eprintln!("BENCH not_on_trunk(false) cold runs_us={cold_false:?} median_us={:.1}", median(&cold_false));
        eprintln!("BENCH not_on_trunk(false) warm runs_us={warm_false:?} median_us={:.1}", median(&warm_false));
        eprintln!("BENCH not_on_trunk(true)  cold runs_us={cold_true:?} median_us={:.1}", median(&cold_true));
        eprintln!("BENCH not_on_trunk(true)  warm runs_us={warm_true:?} median_us={:.1}", median(&warm_true));
        eprintln!("BENCH taken::follow       cold runs_us={cold_follow:?} median_us={:.1}", median(&cold_follow));
        eprintln!("BENCH taken::follow       warm runs_us={warm_follow:?} median_us={:.1}", median(&warm_follow));
    }

    #[test]
    fn left_and_follow_queries_use_workspaces_active_without_scanning_closed_rows() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("eqp", &dir.path().join("eqp.db")).unwrap();

        let check = || {
            let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Vec<String> {
                project
                    .read(|view| {
                        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                        Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                    })
                    .unwrap()
            };

            let all_sql = crate::project::select::<Workspace>(LEFT_ALL_SQL);
            let all_plan = eqp(&all_sql, &[&1i64]);
            let all_joined = all_plan.join("\n");
            assert!(all_joined.contains("USING INDEX workspaces_active") || all_joined.contains("USING COVERING INDEX workspaces_active"), "{all_joined}");
            for line in &all_plan {
                if line.starts_with("SCAN workspaces") {
                    assert!(line.contains("workspaces_active"), "full scan on workspaces: {line}\n{all_joined}");
                }
            }

            let stuck_sql = crate::project::select::<Workspace>(LEFT_STUCK_SQL);
            let stuck_plan = eqp(&stuck_sql, &[]);
            let stuck_joined = stuck_plan.join("\n");
            assert!(stuck_joined.contains("SEARCH workspaces USING INDEX workspaces_active (agent=?)"), "{stuck_joined}");
            for line in &stuck_plan {
                assert!(!line.starts_with("SCAN workspaces"), "unexpected scan on workspaces: {line}\n{stuck_joined}");
            }

            let follow_sql = crate::project::select::<Workspace>(FOLLOW_MINE_SQL);
            let follow_plan = eqp(&follow_sql, &[&"eva"]);
            let follow_joined = follow_plan.join("\n");
            assert!(follow_joined.contains("SEARCH workspaces USING INDEX workspaces_active (agent=?)"), "{follow_joined}");
            for line in &follow_plan {
                assert!(!line.starts_with("SCAN workspaces"), "unexpected scan on workspaces: {line}\n{follow_joined}");
            }
        };

        // Check both before and after populating closed/active workspaces + running ANALYZE.
        check();
        project
            .write(|tx| {
                add_agent(tx, "eva", true)?;
                add_agent(tx, "bot", false)?;
                for _ in 0..500 {
                    add_workspace(tx, "bot", None, None, "closed", ChangeId(1), *EMPTY_TREE, *EMPTY_TREE, 1)?;
                }
                add_workspace(tx, "eva", None, None, "active", ChangeId(1), *EMPTY_TREE, *EMPTY_TREE, now())?;
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check();
    }

    #[test]
    fn merge_status_cache_matches_work_renew_across_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("cache", &dir.path().join("cache.db")).unwrap();

        let (c1, c2, workspaces) = project
            .write(|tx| {
                add_agent(tx, "eva", true)?;
                add_agent(tx, "bot", false)?;
                let c1 = put_tree(
                    tx,
                    *EMPTY_TREE,
                    &[
                        ("src/a.rs", rust_module(0, &[])),
                        ("src/b.rs", rust_module(1, &[])),
                    ],
                )?;
                tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, c1) })?;
                let c2 = put_tree(
                    tx,
                    c1,
                    &[
                        ("src/a.rs", rust_module(0, &[(0, "x + 10")])),
                        ("src/b.rs", rust_module(1, &[(0, "x + 20")])),
                    ],
                )?;
                tx.add_change(Change { summary: "Trunk".into(), ..Change::new(ChangeKind::Land, c2) })?;

                let t = now();
                // 1. Fast-path: from == head (at C3, with edit)
                let head_edit = put_tree(tx, c2, &[("src/b.rs", rust_module(1, &[(5, "x + 5")]))])?;
                let w_head = add_workspace(tx, "eva", None, None, "active", ChangeId(3), c2, head_edit, t)?;
                // 2. Fast-path: from == yours (at C2, no edits)
                let w_empty = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, c1, t)?;
                // 3. Fast-path: yours == head (at C2, tree == c2)
                let w_same_head = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, c2, t)?;
                // 4. Colliding edit (at C2, edits same fn as C3)
                let collide_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(0, "x + 99")]))])?;
                let w_collide = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, collide_tree, t)?;
                // 5. Clean 3-way merge (at C2, edits different fn)
                let clean_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(11, "x + 88")]))])?;
                let w_clean = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, clean_tree, t)?;
                // 6. Edits identical to one file of C3 -> after merge, tree == c2 (has_edits == false)
                let ident_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(0, "x + 10")]))])?;
                let w_ident = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, ident_tree, t)?;
                // 7. YouDeleted conflict: workspace deletes src/b.rs while C3 modified src/b.rs -> collides=true, has_edits=false!
                let mut draft = Draft::new(&**tx);
                let del_tree = draft.apply(c1, &Edits::from([("src/b.rs".into(), None)]))?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                let w_del = add_workspace(tx, "bot", None, None, "active", ChangeId(2), c1, del_tree, t)?;
                // 8. Non-trivial basis: landed taken row shifts `from` away from `base_tree`.
                let taken_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(1, "x + 1")]))])?;
                let both_tree = put_tree(tx, taken_tree, &[("src/a.rs", rust_module(0, &[(1, "x + 1"), (10, "x + 10")]))])?;
                let w_taken = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, both_tree, t)?;
                let tid = new(tx, w_taken, [c1, taken_tree], None)?;
                tx.run("UPDATE taken SET landed = 3 WHERE id = ?1", (tid,))?;

                Ok((c1, c2, vec![w_head, w_empty, w_same_head, w_collide, w_clean, w_ident, w_del, w_taken]))
            })
            .unwrap();

        project
            .read(|view| {
                for &wid in &workspaces {
                    let w = view.workspace(wid)?;
                    let news = work::renew(view, &w)?;
                    let expected = (!news.merged.conflicts.is_empty(), news.w.has_edits());

                    // Cold check
                    let mut draft = Draft::new(view);
                    let from = basis(view, &mut draft, &w)?;
                    let cold = merge_status(view, &draft, from, w.tree, c2)?;
                    assert_eq!(cold, expected, "cold mismatch for {wid}");

                    // Warm check (hits cache for non-trivial merges, fast-path for trivial ones)
                    let warm = merge_status(view, &draft, from, w.tree, c2)?;
                    assert_eq!(warm, expected, "warm mismatch for {wid}");
                }
                // Verify specific semantics and cache population.
                let w_del = view.workspace(workspaces[6])?;
                assert_eq!(view.versions.merges.peek("", &[Some(c1), Some(w_del.tree), Some(c2)]).as_deref(), Some(&(true, false)));
                let w_head = view.workspace(workspaces[0])?;
                assert!(view.versions.merges.peek("", &[Some(c2), Some(w_head.tree), Some(c2)]).is_none(), "from == trunk fast-path should bypass cache");
                Ok(())
            })
            .unwrap();

        // forget_versions() must clear the merges cache.
        project.forget_versions();
        project
            .read(|view| {
                let w_del = view.workspace(workspaces[6])?;
                assert!(view.versions.merges.peek("", &[Some(c1), Some(w_del.tree), Some(c2)]).is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn follow_closes_workspace_when_edits_land_and_respects_taken_out() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("follow", &dir.path().join("follow.db")).unwrap();

        let (c1, w_eva, taken_id) = project
            .write(|tx| {
                add_agent(tx, "eva", true)?;
                let c1 = put_tree(tx, *EMPTY_TREE, &[("src/a.rs", rust_module(0, &[]))])?;
                tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, c1) })?;
                let eva_tree = put_tree(tx, c1, &[("src/a.rs", rust_module(0, &[(4, "x + 44")]))])?;
                let w_eva = add_workspace(tx, "eva", None, None, "active", ChangeId(2), c1, eva_tree, now())?;
                tx.run("UPDATE agents SET workspace = ?1 WHERE name = 'eva'", (w_eva,))?;
                // Someone took eva's edit along, unlanded.
                let tid = new(tx, w_eva, [c1, eva_tree], None)?;
                // Trunk lands the exact same edit.
                tx.add_change(Change { summary: "Landed same".into(), ..Change::new(ChangeKind::Land, eva_tree) })?;
                Ok((c1, w_eva, tid))
            })
            .unwrap();
        let _ = c1;

        let eva = Caller::person("eva");
        let ctx = Ctx { project: &project, who: &eva, id: "", late: false };

        // While taken row is still unlanded (is_out == true), follow advances base to C3 but does NOT close w_eva.
        follow(&ctx).unwrap();
        let ws = project.read(|view| view.workspace(w_eva)).unwrap();
        assert_eq!(ws.base, ChangeId(3));
        assert_eq!(ws.state, WorkState::Active);

        // Once the taken row lands, is_out becomes false -> follow closes w_eva cleanly.
        project.write(|tx| tx.run("UPDATE taken SET landed = 3 WHERE id = ?1", (taken_id,))).unwrap();
        follow(&ctx).unwrap();
        let ws = project.read(|view| view.workspace(w_eva)).unwrap();
        assert_eq!(ws.state, WorkState::Closed);
    }
}
