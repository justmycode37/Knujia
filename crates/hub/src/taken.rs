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
    let own: Vec<Submission> = view.all("WHERE workspace = ?1 AND state = 'landed' AND change > ?2", (w.id, w.base))?;
    let mut over = vec![];
    for s in &own {
        let [from, to] = s.as_handed();
        over.push((s.change, [basis_of(view, draft, s, from)?, to]));
    }
    // What went with its own change is in there as it was handed in.
    over.extend(all(view, w)?.iter().filter(|t| t.landed > Some(w.base) && own.iter().all(|s| s.change != t.landed)).map(|t| (t.landed, [t.base_tree, t.tree])));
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
    let shown = work::current(view, &w.agent)?.map(|now| now.id);
    Ok(w.state == WorkState::Active && w.review.is_none() && view.is_person(&w.agent)? && shown != Some(w.id)
        && view.value::<i64>("SELECT 1 FROM workspaces WHERE id = ?1 AND went_to = ?2", (w.id, shown))?.is_none())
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
    let mut offer = Offer { tree: basis(view, draft, person)?, others: BTreeMap::new(), free: vec![] };
    for s in view.all::<Submission>("WHERE workspace = ?1 AND state = 'open' ORDER BY id", (person.id,))? {
        let [from, to] = s.as_handed();
        let edits = [basis_of(view, draft, &s, from)?, to];
        offer.is_brought(draft, edits, Some(&person.agent))?;
    }
    let open: Vec<Taken> = all(view, person)?.into_iter().filter(|t| t.landed.is_none()).collect();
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

/// `about`: of what agents have left, only what has to do with these files.
fn left(view: &View, stuck: bool, about: Option<&[String]>) -> Result<Vec<String>> {
    // What went unnoticed for long is hardly what somebody means.
    const LEFT: usize = 3;
    let all: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND review IS NULL AND tree <> base_tree AND (task IS NULL AND updated > ?1 OR agent IN (SELECT name FROM agents WHERE person)) ORDER BY id DESC",
        (now() - 24 * 3_600_000,),
    )?;
    let (mut lines, mut left, trunk) = (vec![], 0, view.head()?.tree);
    for w in &all {
        let (who, person, is_apart) = (&w.agent, view.is_person(&w.agent)?, is_apart(view, w)?);
        if (!person || is_apart) && (stuck && !person || left == LEFT || !is_left(view, w)?) {
            continue;
        }
        let news = work::renew(view, w)?;
        let collides = person && !is_apart && !news.merged.conflicts.is_empty();
        if !collides && (stuck && !is_apart || !news.w.has_edits()) {
            continue;
        }
        let mut draft = Draft::new(view);
        let offer = offer(view, &mut draft, w, None)?;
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

/// A person never brings in trunk. Their folder follows it by itself, with what they have edited on
/// top. Where the two don't merge it stays as it is, until an agent has settled that. What was set apart
/// goes the same way, so it is over as soon as it is on trunk.
pub fn follow(ctx: &Ctx) -> Result<()> {
    let who = &ctx.who.name;
    let work_out = |view: &View| {
        // What waits for the end of a review stays as it was left.
        let mine: Vec<Workspace> = view.all("WHERE agent = ?1 AND state = 'active' AND review IS NULL AND ifnull(went_to, 0) IS NOT (SELECT workspace FROM agents WHERE name = ?1)", (who,))?;
        for w in mine {
            let news = work::renew(view, &w)?;
            // Edits that are away for a moment have to come back to here, as long as somebody may land them.
            let is_out = all(view, &w)?.iter().any(|t| t.landed.is_none());
            let is_over = !news.w.has_edits() && !is_out && view.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 AND state = 'open'", (w.id,))?.is_none();
            if news.merged.conflicts.is_empty() && (is_over || news.w.base != w.base) {
                return Ok(Some((w, news, is_over)));
            }
        }
        Ok(None)
    };
    // Mostly there is nothing to do, and that has to wait for nobody.
    while ctx.project.read(work_out)?.is_some() {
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
