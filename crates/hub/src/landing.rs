//! The way to trunk. `land` takes the work at once. If there is nothing left to find out, it is on
//! trunk before the answer. Otherwise it waits in line, and a thread of the hub merges it with
//! what is before it, has it checked, and brings the longest line that passes onto trunk.
//!
//! Everything that counts is in the database, and each step is one transaction that first makes
//! sure of what it relies on. So the hub can stop at any moment and simply begins again.

use crate::checking::{self, Job, Trouble, Verdict};
use crate::hub::Ctx;
use crate::project::{NewChange, Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::{Topic, merging, near, proof, reviews, talk, tasks, work};
use knujia_checks::{Slots, Stop};
use knujia_core::commands::Land;
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::{Draft, files};
use knujia_core::policy::Check;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err, fail, reply};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

// --- Handing in ---

struct Handed {
    w: Workspace,
    head: Change,
    tree: Hash,
    merged: Merged,
    packed: Packed,
    /// What it calls that isn't on trunk any more as it was.
    outdated: Vec<String>,
    /// The checks know already that it is fine, and nobody is before it.
    ready: bool,
}

pub fn land(ctx: &Ctx, a: &Land) -> Result<Reply> {
    let people = ctx.project.read(|view| crate::names::for_people(view, a.people.as_deref().unwrap_or_default()))?;
    let work_out = |view: &View| {
        let nothing = || err!("nothing_to_land", "There are no edits to land.").status(409).next("If the task needs none, close it with task: state=done, and say why in note.");
        let w = work::current(view, &ctx.who.name)?.ok_or_else(nothing)?;
        if let Some(submission) = w.review {
            return Err(err!("in_review", "You are on the review of {submission}.").status(409).next("Give your verdict with review. What you repaired goes along with it."));
        }
        if !w.has_edits() {
            return Err(nothing());
        }
        merging::check_settled(view, &w)?;
        let head = view.head()?;
        let mut draft = Draft::new(view);
        let (tree, merged) = merging::merge(view, &mut draft, &w, w.base_tree, w.tree, head.tree)?;
        let ready = matches!(checking::judge(view, &draft, head.tree, tree)?, Verdict::Passed) && !somebody_waits(view, &w)?;
        let outdated = near::outdated_calls(view, &w, head.tree)?;
        Ok(Handed { w, tree, merged, outdated, ready, head, packed: view.pack(draft.new)? })
    };
    ctx.settle(work_out, |tx, plan| {
        let Handed { mut w, head, tree, merged, packed, outdated, ready } = plan;
        if work::current(tx, &ctx.who.name)?.as_ref() != Some(&w) || tx.head()?.id != head.id || !tx.put(&packed)? {
            return Ok(None);
        }
        if !merged.conflicts.is_empty() {
            let collides = work::bring_in(tx, &mut w)?;
            return Ok(Some(not_landed("Trunk and you changed the same places.", &w).and(reply! { "collides": collides })));
        }
        if w.conflicts.iter().any(|c| !c.told) {
            let reply = not_landed("These are not decided yet: trunk and you did different things with them, and your directory has one of the two.", &w);
            w.conflicts.iter_mut().for_each(|c| c.told = true);
            tx.run("UPDATE workspaces SET conflicts = ?1 WHERE id = ?2", (&w.conflicts, w.id))?;
            return Ok(Some(reply));
        }
        if !outdated.is_empty() {
            // With the newest trunk as its base, landing again goes through.
            work::bring_in(tx, &mut w)?;
            return Ok(Some(reply! {
                "not_landed": "It merges, but what you use has changed on trunk.",
                "you_use": outdated,
                "next": "Trunk is in your files now. Repair what doesn't fit any more, and land again. If it fits, land it as it is.",
            }));
        }
        if w.is_loose() {
            let task = tasks::found(tx, ctx.who, &short(&a.summary, 80))?;
            work::adopt(tx, &mut w, &task)?;
        }
        let words = Words {
            summary: a.summary.trim().into(),
            why: a.why.trim().into(),
            ruled_out: a.ruled_out.clone().unwrap_or_default(),
            people: people.clone(),
            proof: proof::read(tx, w.tree, &a.proof)?,
        };
        let s = hand_in(tx, &w, &ctx.who.model, words, a.more, Map::new())?;
        // With what a reviewer has repaired in it, it is no longer what was worked out here.
        if !ready || s.tree != w.tree || !reviews::approved(tx, &s)? {
            return waiting(tx, &s, head.tree, tree).map(Some);
        }
        let detail = checking::results(tx, head.tree, tree)?.and(reply! { "merged": &merged.merged });
        let change = put_on_trunk(tx, &s, tree, detail)?;
        let left = work::current(tx, &ctx.who.name)?.is_some_and(|w| w.has_edits());
        Ok(Some(reply! {
            "landed": change.id,
            "merged_with_others": merged.merged,
            "less_is_checked": s.detail.get(reviews::WEAKER),
            "next": if left || a.more { "" } else { "Call start for the next thing." },
        }))
    })
}

fn not_landed(why: &str, w: &Workspace) -> Reply {
    let marked = w.conflicts.iter().any(|c| c.marked);
    let next = if marked { "Both versions are in your files now. Settle them and land again." } else { "Change what you want to be different, and land again." };
    reply! { "not_landed": why, "to_settle": w.conflicts.iter().map(|c| &c.path).collect::<Vec<_>>(), "next": next }
}

/// Whether other work is before this one. What still needs a review isn't: it may take long.
fn somebody_waits(view: &View, w: &Workspace) -> Result<bool> {
    let others: Vec<Submission> = view.all("WHERE state = 'open' AND workspace <> ?1", (w.id,))?;
    others.iter().try_fold(false, |found, s| Ok(found || reviews::approved(view, s)?))
}

struct Words {
    summary: String,
    why: String,
    ruled_out: String,
    people: String,
    proof: Vec<Value>,
}

/// From here on the work is on its way, whatever happens to its agent.
fn hand_in(tx: &Tx, w: &Workspace, model: &str, mut words: Words, more: bool, detail: Map<String, Value>) -> Result<Submission> {
    let last: Option<Submission> = tx.first("WHERE workspace = ?1 ORDER BY id DESC LIMIT 1", (w.id,))?;
    match last {
        // Landing the same again changes nothing but the words, and it keeps its place.
        Some(last) if last.state == Landing::Open && last.handed == w.tree => {
            tx.run(
                "UPDATE submissions SET summary = ?2, why = ?3, ruled_out = ?4, people = ?5, proof = ?6, more = ?7, updated = ?8 WHERE id = ?1",
                (last.id, words.summary, words.why, words.ruled_out, words.people, Json(words.proof), more, now()),
            )?;
            return tx.submission(last.id);
        }
        Some(last) if last.state == Landing::Open => {
            if last.more {
                // That was a step of its own, and it lands together with this one now.
                words.why += &format!("\n{}: {}", last.summary, last.why);
                for (new, old) in [(&mut words.ruled_out, last.ruled_out), (&mut words.people, last.people)] {
                    *new = [&**new, &*old].join("\n").trim().into();
                }
                words.proof.extend(last.proof.0);
            }
            withdraw(tx, w.id)?;
        }
        // It failed. If it comes again without a change, whoever says so gets another try.
        Some(last) if last.state == Landing::Failed => {
            if let Some(tested) = last.detail.get("tested").and_then(|t| serde_json::from_value(t.clone()).ok()) {
                checking::forget(tx, tested)?;
            }
        }
        _ => {}
    }
    // As it is now: what a reviewer has repaired in the one before is in it.
    let w = tx.workspace(w.id)?;
    let id = SubmissionId(tx.insert(
        "INSERT INTO submissions (workspace, agent, model, task, undoes, handed, base, base_tree, tree, summary, why, ruled_out, people, proof, more, state, detail, at, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?6, ?9, ?10, ?11, ?12, ?13, ?14, 'open', ?15, ?16, ?16)",
        rusqlite::params![w.id, w.agent, model, w.task, w.undoes, w.tree, w.base, w.base_tree, words.summary, words.why, words.ruled_out, words.people, Json(words.proof), more, Json(detail), now()],
    )?);
    let mut s = tx.submission(id)?;
    reviews::note_weaker(tx, &mut s)?;
    tx.event("handed_in", &s.agent, id, &s.summary)?;
    tx.ring(Topic::Landing);
    Ok(s)
}

/// Hands in a commit that somebody made with Git. `base` is the snapshot it was made from, and
/// what is known about the commit is in `detail`, as "origin".
pub fn import(tx: &Tx, author: &str, base: Hash, tree: Hash, summary: &str, why: &str, detail: Map<String, Value>) -> Result<SubmissionId> {
    let from: Option<Change> = tx.first("WHERE tree = ?1 ORDER BY id DESC LIMIT 1", (base,))?;
    let mut w = work::blank(tx, author)?;
    (w.base, w.base_tree, w.tree) = (from.map_or(w.base, |c| c.id), base, tree);
    work::open(tx, &mut w)?;
    let words = Words { summary: summary.into(), why: why.into(), ruled_out: String::new(), people: String::new(), proof: vec![] };
    Ok(hand_in(tx, &w, "", words, false, detail)?.id)
}

/// What work that was handed in waits for.
fn waiting(view: &View, s: &Submission, trunk: Hash, tree: Hash) -> Result<Reply> {
    let mut gates: Vec<String> = checking::needed(view, view, trunk, tree)?.into_iter().map(|c| format!("the check {}", c.name)).collect();
    if !reviews::approved(view, s)? {
        gates.push("a review".into());
    }
    let weaker = s.detail.get(reviews::WEAKER);
    Ok(reply! { "handed_in": s.id, "waits_for": some(gates, 6), "less_is_checked": weaker, "held_up": view.project.trouble(), "next": "Don't wait for it: call start for the next thing. You will hear how it went." })
}

/// The work is over, or there is something newer, so what was handed in of it doesn't count.
pub fn withdraw(tx: &Tx, w: WorkspaceId) -> Result<()> {
    for s in tx.all::<Submission>("WHERE workspace = ?1 AND state = 'open'", (w,))? {
        tx.run("UPDATE submissions SET state = 'withdrawn', updated = ?1 WHERE id = ?2", (now(), s.id))?;
        reviews::over(tx, &s, "was withdrawn")?;
        tx.ring(Topic::Landing);
    }
    Ok(())
}

// --- Taking back ---

/// Takes a change back out of trunk, and keeps what came after it. That is work like any other: it
/// is checked, and where later changes stand on it, whoever wants it undone settles that.
pub fn take_back(ctx: &Ctx, id: ChangeId, why: &str) -> Result<Reply> {
    ctx.commit(|tx| {
        let c = tx.get_change(id)?;
        if c.kind == ChangeKind::Start {
            fail!("nothing_to_undo", "{id} is the beginning of the project.");
        }
        if why.trim().is_empty() {
            fail!("bad_input", "Say in \"why\" what is wrong with {id}. Whoever comes after gets to read it.");
        }
        if let Some(s) = tx.first::<Submission>("WHERE undoes = ?1 AND state = 'open'", (id,))? {
            return Ok(reply! { "handed_in": s.id, "next": format!("{} takes {id} back already. Call start for the next thing.", s.agent) });
        }
        let before = tx.get_change(ChangeId(id.0 - 1))?;
        let mut w = Workspace { undoes: Some(id), base: before.id, base_tree: c.tree, tree: before.tree, note: why.into(), ..work::blank(tx, &ctx.who.name)? };
        work::open(tx, &mut w)?;
        let collides = work::bring_in(tx, &mut w)?;
        if !w.has_edits() {
            return Err(err!("nothing_to_undo", "Nothing of {id} is on trunk any more.").status(409));
        }
        let summary = if c.kind == ChangeKind::Undo { format!("Brings back what {id} took out: {}", c.summary) } else { format!("Takes back {id}: {}", c.summary) };
        if !collides.is_empty() {
            let task = tasks::found(tx, ctx.who, &short(&summary, 80))?;
            work::adopt(tx, &mut w, &task)?;
            if ctx.who.person {
                // Whoever in the team is free settles it.
                work::close(tx, &w, WorkState::Lost)?;
                tasks::free(tx, task.id)?;
                tasks::is_urgent(tx, task.id)?;
                return Ok(reply! { "task": task.id, "next": format!("Later changes stand on it, so the team takes it out by hand: {}.", task.id) });
            }
            tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
            return Ok(not_landed(&format!("Later changes touch the same places as {id}."), &w).and(reply! { "task": format!("{} {}", task.id, task.title), "collides": collides }));
        }
        let head = tx.head()?;
        let words = Words { summary, why: why.trim().into(), ruled_out: String::new(), people: String::new(), proof: vec![] };
        let s = hand_in(tx, &w, &ctx.who.model, words, false, Map::new())?;
        let ready = matches!(checking::judge(tx, &**tx, head.tree, s.tree)?, Verdict::Passed) && !somebody_waits(tx, &w)?;
        if !ready || !reviews::approved(tx, &s)? {
            return waiting(tx, &s, head.tree, s.tree);
        }
        let detail = checking::results(tx, head.tree, s.tree)?;
        Ok(reply! { "landed": put_on_trunk(tx, &s, s.tree, detail)?.id })
    })
}

/// The task of a change that was taken out isn't done any more. If the change comes back, it is.
fn reopen(tx: &Tx, s: &Submission, by: &Change, undone: ChangeId) -> Result<()> {
    let c = tx.get_change(undone)?;
    if c.kind == ChangeKind::Undo {
        let first = c.submission.map(|id| tx.submission(id)).transpose()?.and_then(|s| s.undoes);
        let Some(first) = first.map(|id| tx.get_change(id)).transpose()? else { return Ok(()) };
        if let Some(task) = first.task.map(|id| tx.task(id)).transpose()?.filter(|t| matches!(t.state, TaskState::Open | TaskState::Cancelled)) {
            tasks::finish(tx, task.id, &first.agent, &format!("{}: {}", by.id, first.summary))?;
        }
        return Ok(());
    }
    let text = format!("{} has taken {undone} out of trunk again ({}): {}", s.agent, by.id, s.why);
    let task = c.task.map(|id| tx.task(id)).transpose()?.filter(|t| t.state == TaskState::Done);
    if tx.agent(&s.agent)?.is_some_and(|agent| agent.person) {
        // They don't want it, so nobody should build it once more.
        let more = tx.value::<i64>("SELECT 1 FROM changes WHERE task = ?1 AND kind = 'land' AND id <> ?2", (c.task, c.id))?;
        if let Some(task) = task.filter(|_| more.is_none()) {
            tasks::cancel(tx, &s.agent, &task, &s.why)?;
        }
        return talk::tell(tx, "", &[&c.agent], &text, c.task).map(drop);
    }
    let Some(task) = task else { return Ok(()) };
    tasks::free(tx, task.id)?;
    tx.run("UPDATE tasks SET updated = ?1 WHERE id = ?2", (now(), task.id))?;
    let text = format!("{text}\n{id} is open again. If nobody wants it any more, close it: task {id} with state cancelled and a note.", id = task.id);
    talk::tell(tx, "", &BTreeSet::from([&c.agent, &s.agent]).into_iter().collect::<Vec<_>>(), &text, Some(task.id))?;
    Ok(())
}

// --- How it ends ---

/// Every submission ends in here or in [`give_back`], once.
fn put_on_trunk(tx: &Tx, s: &Submission, tree: Hash, detail: Reply) -> Result<Change> {
    let origin = origin(tx, s)?;
    let detail = detail.and(reply! { "reviews": reviews::given(tx, s)?, "proof": &*s.proof, "origin": &origin, "undoes": s.undoes, "weaker": s.detail.get(reviews::WEAKER) });
    let change = tx.add_change(NewChange {
        kind: if s.undoes.is_some() { ChangeKind::Undo } else if s.detail.contains_key("origin") { ChangeKind::Import } else { ChangeKind::Land },
        tree,
        agent: s.agent.clone(),
        model: s.model.clone(),
        task: s.task,
        submission: Some(s.id),
        summary: s.summary.clone(),
        why: s.why.clone(),
        ruled_out: s.ruled_out.clone(),
        people: reviews::for_people(tx, s)?,
        detail: detail.0,
        at: None,
    })?;
    tx.run("UPDATE submissions SET state = 'landed', change = ?1, updated = ?2 WHERE id = ?3", (change.id, now(), s.id))?;
    work::landed(tx, s, &change)?;
    if let Some(task) = s.task.filter(|_| !s.more) {
        tasks::finish(tx, task, &s.agent, &format!("{}: {}", change.id, change.summary))?;
    }
    if let Some(undone) = s.undoes {
        reopen(tx, s, &change, undone)?;
    }
    reviews::over(tx, s, &format!("has landed as {}", change.id))?;
    tx.event("landed", &s.agent, change.id, &change.summary)?;
    tx.ring(Topic::Landing);
    Ok(change)
}

/// The commit that work came from, if it came from Git. It stays with the task until something of
/// it lands, whoever finishes it.
fn origin(view: &View, s: &Submission) -> Result<Option<Value>> {
    let known: Option<Json<Value>> = view.value(
        "SELECT json_extract(detail, '$.origin') FROM submissions WHERE (id = ?1 OR task = ?2) AND json_extract(detail, '$.origin') IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM changes WHERE changes.task = ?2 AND json_extract(changes.detail, '$.origin') IS NOT NULL) ORDER BY id DESC LIMIT 1",
        (s.id, s.task),
    )?;
    Ok(known.map(|json| json.0))
}

/// It can't land as it is, so it goes back to its author, with everything there is to know.
pub fn give_back(tx: &Tx, s: &Submission, state: Landing, detail: Reply) -> Result<()> {
    let detail = Reply(s.detail.0.clone()).and(detail);
    tx.run("UPDATE submissions SET state = ?1, detail = ?2, updated = ?3 WHERE id = ?4", (state, Json(&detail), now(), s.id))?;
    reviews::over(tx, s, "goes back to its author")?;
    tx.event(state.word(), &s.agent, s.id, &s.summary)?;
    let mut w = tx.workspace(s.workspace)?;
    if w.task.is_none() {
        let from = crate::Caller { name: s.agent.clone(), ..Default::default() };
        let task = tasks::found(tx, &from, &short(&s.summary, 80))?;
        work::adopt(tx, &mut w, &task)?;
        tx.run("UPDATE submissions SET task = ?1 WHERE id = ?2", (task.id, s.id))?;
    }
    let mut collides = vec![];
    if state == Landing::Collided && !w.conflicts.iter().any(|c| c.marked) {
        collides = work::bring_in(tx, &mut w)?;
        // Now it is part of what its author reads when it goes on.
        let detail = detail.clone().and(reply! { "collides": &collides });
        tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (Json(&detail), s.id))?;
    }
    tx.ring(Topic::Tasks);
    // Whoever pushed it with Git isn't here, even if somebody here has the same name.
    let author = tx.agent(&s.agent)?.filter(|a| (!a.person || s.undoes.is_none()) && !s.detail.contains_key("origin"));
    if author.is_none() {
        // There is no agent who could go on with it, so somebody else does.
        work::close(tx, &w, WorkState::Lost)?;
        return w.task.map_or(Ok(()), |task| tasks::free(tx, task));
    }
    let what = match state {
        Landing::Collided => format!("collides with what landed meanwhile: {}", some(w.conflicts.iter().map(|c| &c.path), 5)),
        Landing::Failed => detail.get("check").and_then(Value::as_str).map_or("can't be read any more".into(), |check| format!("fails the check \"{check}\"")),
        _ => format!("needs something: {}", detail.get("text").and_then(Value::as_str).unwrap_or_default()),
    };
    let there = work::current(tx, &s.agent)?.is_some_and(|now| now.id == w.id);
    let rest = match (there, w.task) {
        (true, _) => knujia_core::reply::render(&told(state, &detail).and(reply! { "collides": collides }).into()),
        (false, Some(task)) => format!("Go back to it with start {task}, or it comes up when you are done with what you do now."),
        (false, None) => String::new(),
    };
    talk::update(tx, &[&s.agent], s.id, &format!("{} \"{}\" didn't land. It {what}\n{rest}", s.id, short(&s.summary, 80)), w.task)?;
    Ok(())
}

/// What the author has to know to go on.
fn told(state: Landing, detail: &Reply) -> Reply {
    let next = match state {
        Landing::Collided => "Both versions are in your files. Settle them and land again.",
        Landing::Failed => "Repair it and land again. If you are sure that it wasn't your work, land it as it is: then the check gets another try.",
        _ => "What the reviewer would change is in your files, with undo you get rid of it. Land again when you agree.",
    };
    let hidden = ["tested", "origin", "checks", "numbers", reviews::WEAKER];
    let detail = detail.0.iter().filter(|(key, _)| !hidden.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    Reply(detail).and(reply! { "next": next })
}

/// How the last landing of a task went, if it didn't land. Whoever goes on with it may be somebody
/// else.
pub fn outcome(view: &View, task: TaskId) -> Result<Option<Reply>> {
    let last: Option<Submission> = view.first("WHERE workspace IN (SELECT id FROM workspaces WHERE task = ?1) AND task = ?1 ORDER BY id DESC LIMIT 1", (task,))?;
    let back = last.filter(|s| matches!(s.state, Landing::Collided | Landing::Failed | Landing::Changes));
    Ok(back.map(|s| reply! { "submission": format!("{} {}", s.id, s.state) }.and(told(s.state, &Reply(s.detail.0)))))
}

// --- The line ---

/// What is in line, merged with trunk and everything before it.
#[derive(Clone)]
struct Step {
    s: Submission,
    tree: Hash,
    collides: bool,
    /// Files that others changed too.
    merged: Vec<String>,
}

/// Something that is certain, and can be done.
enum Act {
    Land(Vec<Step>),
    GiveBack(Box<Step>, Landing, Reply),
    AskForRepair(Check, Box<CheckRun>),
}

struct Plan {
    head: Change,
    packed: Packed,
    act: Option<Act>,
    /// What has to be found out, most urgent first.
    jobs: Vec<Job>,
}

/// What the thread that brings work onto trunk remembers. All of it can be worked out again.
#[derive(Default)]
struct Line {
    /// By submission, its snapshot, and what it was merged onto.
    merges: HashMap<(SubmissionId, Hash, Hash), Step>,
    /// How often objects had been deleted then.
    sweeps: i64,
}

impl Line {
    /// Does everything that can be done now, and returns what has to be found out next.
    fn advance(&mut self, project: &Project, running: &HashSet<Hash>) -> Result<Vec<Job>> {
        loop {
            let done = project.read(|view| self.plan(view, running)).and_then(|plan| {
                let Plan { head, packed, act, jobs } = plan;
                if act.is_none() && packed.is_empty() {
                    return Ok((jobs, true, true));
                }
                project.write(|tx| {
                    if !tx.put(&packed)? {
                        return Ok((vec![], false, false));
                    }
                    // If it couldn't be done, something has changed, and that has rung the bell.
                    // To plan again right here could go on for ever.
                    let done = act.map_or(Ok(false), |act| perform(tx, &head, act))?;
                    Ok((jobs, !done, true))
                })
            });
            // What was merged isn't stored if something went wrong.
            if !matches!(done, Ok((_, _, true))) || self.merges.len() > 2000 {
                self.merges.clear();
            }
            let (jobs, last, _) = done?;
            if last {
                return Ok(jobs);
            }
        }
    }

    fn merge(&mut self, view: &View, draft: &mut Draft, s: &Submission, onto: Hash) -> Result<Step> {
        let key = (s.id, s.tree, onto);
        if let Some(known) = self.merges.get(&key) {
            return Ok(Step { s: s.clone(), ..known.clone() });
        }
        let (tree, merged) = merging::merge(view, draft, &view.workspace(s.workspace)?, s.base_tree, s.tree, onto)?;
        let step = Step { s: s.clone(), tree, collides: !merged.conflicts.is_empty(), merged: merged.merged };
        self.merges.insert(key, step.clone());
        Ok(step)
    }

    /// How it fits on trunk, and what the checks say about that.
    fn judge(&mut self, view: &View, draft: &mut Draft, s: &Submission, trunk: Hash) -> Result<(Step, Verdict)> {
        let mut look = |line: &mut Line| {
            let step = line.merge(view, draft, s, trunk)?;
            let verdict = if step.collides { Verdict::Passed } else { checking::judge(view, draft, trunk, step.tree)? };
            Ok((step, verdict))
        };
        look(self).or_else(|_: knujia_core::Error| {
            // Maybe what was merged before is only gone from the store by now.
            self.merges.clear();
            look(self)
        })
    }

    fn plan(&mut self, view: &View, running: &HashSet<Hash>) -> Result<Plan> {
        let (head, sweeps) = (view.head()?, view.sweeps()?);
        if self.sweeps != sweeps {
            // No table says what was merged here, so it may be gone. Now it is stored again.
            *self = Line { sweeps, ..Line::default() };
        }
        let mut draft = Draft::new(view);
        let (act, jobs) = self.look(view, &mut draft, &head, running)?;
        Ok(Plan { head, packed: view.pack(draft.new)?, act, jobs })
    }

    fn look(&mut self, view: &View, draft: &mut Draft, head: &Change, running: &HashSet<Hash>) -> Result<(Option<Act>, Vec<Job>)> {
        let trunk = head.tree;
        let mut repair = None;
        if let Some((check, run)) = checking::red(view, trunk)? {
            match checking::repair(view, &check)? {
                None => return Ok((Some(Act::AskForRepair(check, Box::new(run))), vec![])),
                Some((task, open)) => repair = open.then_some(TaskId(task)),
            }
        }
        // First each one for itself: does it fit, and is it known to fail?
        let mut line: Vec<Step> = vec![];
        let (mut doubts, mut later) = (vec![], vec![]);
        for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
            let (step, verdict) = match self.judge(view, draft, &s, trunk) {
                Ok(judged) => judged,
                // Whatever is wrong with one of them must not stop the others.
                Err(e) if (e.is("missing_object") || e.is("damaged")) && files(view, trunk).is_ok() => {
                    let step = Step { tree: s.tree, s, collides: false, merged: vec![] };
                    return Ok((Some(Act::GiveBack(Box::new(step), Landing::Failed, reply! { "error": e.message.clone() })), vec![]));
                }
                Err(e) => return Err(e),
            };
            if step.collides {
                return Ok((Some(Act::GiveBack(Box::new(step), Landing::Collided, Reply::default())), vec![]));
            }
            let approved = reviews::approved(view, &s)?;
            if let Verdict::Open(jobs) = &verdict && (!approved || repair.is_some()) {
                // The newest first: what repairs trunk comes after what broke it.
                later.splice(0..0, jobs.iter().cloned());
            }
            match verdict {
                // Until trunk is repaired, only those who repair it can be told anything. The others
                // stay, and maybe it takes what several of them did.
                Verdict::Failed(failure) if !failure.red || repair.is_none() || s.task == repair => {
                    if !failure.doubts.is_empty() {
                        doubts.extend(failure.doubts);
                        continue;
                    }
                    let others: Vec<Change> = if step.tree == s.tree { vec![] } else { view.all("WHERE id > ?1 ORDER BY id DESC LIMIT 5", (s.base,))? };
                    let merged_with = others.iter().map(|c| format!("{} by {}: {}", c.id, c.agent, c.summary)).collect::<Vec<_>>();
                    let detail = checking::explain(&failure).and(checking::results(view, trunk, step.tree)?).and(reply! { "merged_with": merged_with, "tested": step.tree });
                    return Ok((Some(Act::GiveBack(Box::new(step), Landing::Failed, detail)), vec![]));
                }
                Verdict::Passed if approved && (line.is_empty() || repair.is_some()) => return Ok((Some(Act::Land(vec![step])), vec![])),
                // If it collides with something before it that may not make it, it has to wait.
                _ if approved => {
                    let step = match line.last() {
                        None => step,
                        Some(last) => {
                            let onto = last.tree;
                            self.merge(view, draft, &s, onto)?
                        }
                    };
                    if !step.collides {
                        line.push(step);
                    }
                }
                _ => {}
            }
        }
        // Then the longest beginning of the line that passes.
        let verdicts = line.iter().map(|step| checking::judge(view, draft, trunk, step.tree)).collect::<Result<Vec<_>>>()?;
        if let Some(last) = verdicts.iter().rposition(|v| matches!(v, Verdict::Passed)) {
            line.truncate(last + 1);
            return Ok((Some(Act::Land(line)), vec![]));
        }
        let mut jobs = doubts;
        let mut open = |at: usize| {
            if let Some(Verdict::Open(more)) = verdicts.get(at) {
                jobs.extend(more.iter().cloned());
            }
        };
        match verdicts.iter().position(|v| matches!(v, Verdict::Failed(_))) {
            // Somebody in there is to blame, or it was only the check. Half of them tell where to
            // go on looking. If trunk fails, they only tell that they don't repair it.
            Some(bad) if repair.is_none() => open(bad.div_ceil(2) - 1),
            _ => {
                // What runs already goes on: otherwise nobody would ever land while others arrive.
                (0..line.len()).filter(|at| running.contains(&line[*at].tree)).for_each(&mut open);
                open(line.len().wrapping_sub(1));
            }
        }
        jobs.extend(later);
        if jobs.is_empty() {
            jobs.extend(checking::untested(view, trunk)?);
        }
        Ok((None, jobs))
    }
}

/// Does what a plan says. `false` if something it relied on is different by now: then nothing.
fn perform(tx: &Tx, head: &Change, act: Act) -> Result<bool> {
    let holds = |step: &Step| -> Result<bool> {
        let now = tx.submission(step.s.id)?;
        Ok(now.state == Landing::Open && now.tree == step.s.tree)
    };
    if tx.head()?.id != head.id {
        return Ok(false);
    }
    match act {
        Act::AskForRepair(check, run) => checking::ask_for_repair(tx, &check, &run)?,
        Act::GiveBack(step, state, detail) => {
            if !holds(&step)? {
                return Ok(false);
            }
            give_back(tx, &tx.submission(step.s.id)?, state, detail)?;
        }
        Act::Land(steps) => {
            for step in &steps {
                if !holds(step)? || !reviews::approved(tx, &step.s)? {
                    return Ok(false);
                }
            }
            let Some(last) = steps.last() else { return Ok(false) };
            let results = checking::results(tx, head.tree, last.tree)?;
            for step in &steps {
                let mut detail = results.clone().and(reply! { "merged": &step.merged });
                if step.s.id != last.s.id {
                    // Only the last snapshot was measured.
                    detail.0.shift_remove("numbers");
                }
                let s = tx.submission(step.s.id)?;
                let change = put_on_trunk(tx, &s, step.tree, detail)?;
                let merged = if step.merged.is_empty() { String::new() } else { format!(" Others had changed {} too, both are in it.", some(&step.merged, 5)) };
                let reviews: String = reviews::words(tx, &s)?;
                talk::update(tx, &[&s.agent], s.id, &format!("{} landed as {}: {}.{merged}{reviews}", s.id, change.id, short(&s.summary, 80).trim_end_matches('.')), s.task)?;
            }
        }
    }
    Ok(true)
}

// --- The thread ---

/// Checks that run right now, by their snapshot.
#[derive(Default)]
struct Runs(Mutex<HashMap<Hash, Run>>);

struct Run {
    stop: Stop,
    checks: Vec<Check>,
}

impl Runs {
    /// Ends what nobody needs any more, and returns what can begin now.
    fn choose(&self, jobs: Vec<Job>, limit: usize) -> Vec<(Job, Stop)> {
        let mut runs = self.0.lock();
        runs.iter().filter(|(tree, _)| !jobs.iter().any(|job| job.tree == **tree)).for_each(|(_, run)| run.stop.stop());
        let mut chosen = vec![];
        for job in jobs {
            if let Some(run) = runs.get(&job.tree) {
                // The rules have changed since it began. When it has ended, the right ones begin.
                if job.checks.iter().any(|check| !run.checks.contains(check)) {
                    run.stop.stop();
                }
            } else if runs.len() < limit {
                let stop = Stop::default();
                runs.insert(job.tree, Run { stop: stop.clone(), checks: job.checks.clone() });
                chosen.push((job, stop));
            }
        }
        chosen
    }
}

/// Whatever happens to a run, its place is free afterwards, and the line goes on.
struct Place<'a> {
    project: &'a Project,
    runs: &'a Runs,
    tree: Hash,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.runs.0.lock().remove(&self.tree);
        self.project.bell.ring([Topic::Landing]);
    }
}

impl Project {
    /// Brings work onto trunk until `stop`, which should ring [`Topic::Landing`] too. It needs a
    /// thread of its own. If it fails, start it again: everything that counts is in the database.
    pub fn run_line(&self, slots: &Slots, stop: &Stop) -> Result<()> {
        let clock = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        let runs = Runs::default();
        std::thread::scope(|threads| {
            // Also if this ends in an error or a panic, nobody waits for a check of an hour.
            let end = Ending(&runs);
            let mut line = Line::default();
            while !stop.stopped() {
                let since = self.bell.now();
                let running = runs.0.lock().keys().copied().collect();
                let trying_again = self.paused().is_some_and(|wait| wait.is_zero());
                if trying_again {
                    // Maybe something was gone from the store. This puts it back.
                    line.merges.clear();
                }
                let jobs = match line.advance(self, &running) {
                    // Nothing can be written, so nothing can land, and nobody can be told.
                    Err(error) if Trouble::of(&error) == Trouble::Disk => {
                        self.pause_for(Trouble::Disk);
                        vec![]
                    }
                    jobs => jobs?,
                };
                let chosen = match self.paused() {
                    // One is enough to see if it works again. If nobody waits, nothing is held up.
                    Some(wait) if wait.is_zero() => {
                        if jobs.is_empty() {
                            self.pause.lock().take();
                        }
                        runs.choose(jobs, 1)
                    }
                    Some(_) => vec![],
                    None => runs.choose(jobs, slots.count()),
                };
                for (job, stop) in chosen {
                    let place = Place { project: self, runs: &runs, tree: job.tree };
                    threads.spawn(move || {
                        let _place = place;
                        if let Err(why) = checking::work_off(self, slots, &job, &stop) {
                            self.pause_for(why);
                        }
                    });
                }
                let wait = self.paused().filter(|wait| !wait.is_zero()).unwrap_or(Duration::from_secs(60));
                clock.block_on(self.bell.wait(&[Topic::Landing], since, (Instant::now() + wait).into()));
            }
            drop(end);
            Ok(())
        })
    }
}

struct Ending<'a>(&'a Runs);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.0.0.lock().values().for_each(|run| run.stop.stop());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::EMPTY_TREE;

    /// Between looking and doing others go on, for a millisecond or so. No storm meets that often
    /// enough to rely on it.
    #[test]
    fn a_plan_that_no_longer_holds_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db"), None).unwrap();
        let head = project.read(|view| view.head()).unwrap();
        let other = Hash::of(b"other");
        let begin = |tx: &Tx| {
            let id = import(tx, "ann", *EMPTY_TREE, *EMPTY_TREE, "One", "-", Map::new())?;
            Ok::<_, knujia_core::Error>(Step { s: tx.submission(id)?, tree: *EMPTY_TREE, collides: false, merged: vec![] })
        };
        let set = |sql: &'static str| move |tx: &Tx, step: &Step| tx.run(sql, (step.s.id,)).map(drop);
        let taken_back = set("UPDATE submissions SET state = 'withdrawn' WHERE id = ?1");
        let repaired = move |tx: &Tx, step: &Step| tx.run("UPDATE submissions SET tree = ?2 WHERE id = ?1", (step.s.id, other)).map(drop);
        let faster = |tx: &Tx, _: &Step| tx.add_change(NewChange { summary: "Faster".into(), tree: *EMPTY_TREE, ..NewChange::default() }).map(drop);
        let nothing = |_: &Tx, _: &Step| Ok(());
        let changes: [(&str, bool, &dyn Fn(&Tx, &Step) -> Result<()>); 4] = [("nothing", true, &nothing), ("taken back", false, &taken_back), ("repaired", false, &repaired), ("trunk", false, &faster)];
        for (what, holds, change) in changes {
            for land in [true, false] {
                let undone: Result<()> = project.write(|tx| {
                    let step = begin(tx)?;
                    change(tx, &step)?;
                    let act = if land { Act::Land(vec![step]) } else { Act::GiveBack(Box::new(step), Landing::Failed, Reply::default()) };
                    assert_eq!(perform(tx, &head, act)?, holds, "{what}, {land}");
                    Err(err!("undone", "The next one begins where this one did."))
                });
                assert!(undone.unwrap_err().is("undone"), "{what}, {land}");
            }
        }
        project.set_policy(project.policy().with(serde_json::json!({ "approvals": 1 }).as_object().unwrap()).unwrap()).unwrap();
        let done = project.write(|tx| { let step = begin(tx)?; perform(tx, &head, Act::Land(vec![step])) }).unwrap();
        assert!(!done);
    }
}
