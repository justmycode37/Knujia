//! The way to trunk. `land` takes the work at once. If there is nothing left to find out, it is on
//! trunk before the answer. Otherwise it waits in line, and a thread of the hub merges it with
//! what is before it, has it checked, and brings the longest line that passes onto trunk.
//!
//! Everything that counts is in the database, and each step is one transaction that first makes
//! sure of what it relies on. So the hub can stop at any moment and simply begins again.

use crate::checking::{self, Job, Verdict};
use crate::hub::Ctx;
use crate::project::{NewChange, Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::{Topic, merging, near, proof, reviews, talk, tasks, work};
use knujia_checks::{Slots, Stop};
use knujia_core::commands::Land;
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::Draft;
use knujia_core::policy::Check;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Hash, Result, err, fail, reply};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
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
        let ready = merged.conflicts.is_empty() && matches!(checking::judge(view, &draft, head.tree, tree)?, Verdict::Passed) && !somebody_waits(view, &w)?;
        let outdated = near::outdated_calls(view, &w, head.tree)?;
        Ok(Handed { w, tree, merged, outdated, ready, head, packed: view.pack(draft.new)? })
    };
    ctx.settle(work_out, |tx, plan| {
        let Handed { mut w, head, tree, merged, packed, outdated, ready } = plan;
        let now_on = work::current(tx, &ctx.who.name)?;
        if now_on.is_none_or(|now| (now.id, now.tree, now.base) != (w.id, w.tree, w.base)) || tx.head()?.id != head.id || !tx.put(&packed)? {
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
        if w.is_loose() && w.undoes.is_none() {
            let task = tasks::found(tx, ctx.who, &short(&a.summary, 80))?;
            work::adopt(tx, &mut w, &task)?;
        }
        let words = Words {
            summary: a.summary.trim().into(),
            why: a.why.trim().into(),
            ruled_out: a.ruled_out.clone().unwrap_or_default(),
            people: a.people.clone().unwrap_or_default(),
            proof: proof::read(tx, w.tree, &a.proof)?,
        };
        let s = hand_in(tx, &w, &ctx.who.model, words, a.more, Map::new())?;
        if !ready || !reviews::approved(tx, &s)? {
            return waiting(tx, &s, head.tree, tree).map(Some);
        }
        let detail = checking::results(tx, head.tree, tree)?.and(reply! { "merged": &merged.merged });
        let change = put_on_trunk(tx, &s, tree, detail)?;
        let left = work::current(tx, &ctx.who.name)?.is_some_and(|w| w.has_edits());
        Ok(Some(reply! {
            "landed": change.id,
            "merged_with_others": merged.merged,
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
        // It failed, and comes again without a change: whoever says so gets another try.
        Some(last) if last.state == Landing::Failed && last.handed == w.tree => {
            if let Some(tested) = last.detail.get("tested").and_then(|t| serde_json::from_value(t.clone()).ok()) {
                checking::forget(tx, tested)?;
            }
        }
        _ => {}
    }
    let id = SubmissionId(tx.insert(
        "INSERT INTO submissions (workspace, agent, model, task, undoes, handed, base, base_tree, tree, summary, why, ruled_out, people, proof, more, state, detail, at, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?6, ?9, ?10, ?11, ?12, ?13, ?14, 'open', ?15, ?16, ?16)",
        rusqlite::params![w.id, w.agent, model, w.task, w.undoes, w.tree, w.base, w.base_tree, words.summary, words.why, words.ruled_out, words.people, Json(words.proof), more, Json(detail), now()],
    )?);
    let s = tx.submission(id)?;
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
    Ok(reply! { "handed_in": s.id, "waits_for": some(gates, 6), "next": "Don't wait for it: call start for the next thing. You will hear how it went." })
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
        if let Some(task) = first.task.map(|id| tx.task(id)).transpose()?.filter(|t| t.state == TaskState::Open) {
            tasks::finish(tx, task.id, &first.agent, &format!("{}: {}", by.id, first.summary))?;
        }
        return Ok(());
    }
    let Some(task) = c.task.map(|id| tx.task(id)).transpose()?.filter(|t| t.state == TaskState::Done) else { return Ok(()) };
    tasks::free(tx, task.id)?;
    tx.run("UPDATE tasks SET updated = ?1 WHERE id = ?2", (now(), task.id))?;
    let text = format!("{undone} is out of trunk again ({}), so {} is open again. {}", by.id, task.id, s.why);
    talk::tell(tx, &s.agent, &[&c.agent], &text, Some(task.id))?;
    Ok(())
}

// --- How it ends ---

/// Every submission ends in here or in [`give_back`], once.
fn put_on_trunk(tx: &Tx, s: &Submission, tree: Hash, detail: Reply) -> Result<Change> {
    let origin = origin(tx, s)?;
    let detail = detail.and(reply! { "reviews": reviews::given(tx, s)?, "proof": &*s.proof, "origin": &origin, "undoes": s.undoes });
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
        people: s.people.clone(),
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
    if w.state != WorkState::Active {
        return Ok(());
    }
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
    let author = tx.agent(&s.agent)?.filter(|a| !a.person || s.undoes.is_none());
    if author.is_none() {
        // There is no agent who could go on with it, so somebody else does.
        work::close(tx, &w, WorkState::Lost)?;
        return w.task.map_or(Ok(()), |task| tasks::free(tx, task));
    }
    let what = match state {
        Landing::Collided => format!("collides with what landed meanwhile: {}", some(w.conflicts.iter().map(|c| &c.path), 5)),
        Landing::Failed => format!("fails the check \"{}\"", detail.get("check").and_then(Value::as_str).unwrap_or_default()),
        _ => format!("needs something: {}", detail.get("text").and_then(Value::as_str).unwrap_or_default()),
    };
    let there = work::current(tx, &s.agent)?.is_some_and(|now| now.id == w.id);
    let rest = match (there, w.task) {
        (true, _) => knujia_core::reply::render(&told(state, &detail).and(reply! { "collides": collides }).into()),
        (false, Some(task)) => format!("Go back to it with start take={task}, or it comes up when you are done with what you do now."),
        (false, None) => String::new(),
    };
    talk::tell(tx, "", &[&s.agent], &format!("{} \"{}\" didn't land. It {what}\n{rest}", s.id, short(&s.summary, 80)), w.task)?;
    Ok(())
}

/// What the author has to know to go on.
fn told(state: Landing, detail: &Reply) -> Reply {
    let next = match state {
        Landing::Collided => "Both versions are in your files. Settle them and land again.",
        Landing::Failed => "Repair it and land again. If you are sure that it wasn't your work, land it as it is: then the check gets another try.",
        _ => "What the reviewer would change is in your files, with undo you get rid of it. Land again when you agree.",
    };
    let hidden = ["tested", "origin", "checks", "numbers"];
    let detail = detail.0.iter().filter(|(key, _)| !hidden.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    Reply(detail).and(reply! { "next": next })
}

/// How the last landing of some work went, if it didn't land.
pub fn outcome(view: &View, w: WorkspaceId) -> Result<Option<Reply>> {
    let last: Option<Submission> = view.first("WHERE workspace = ?1 ORDER BY id DESC LIMIT 1", (w,))?;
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
    /// Work that isn't handed in yet: its snapshot, trunk, and both together if they fit.
    early: HashMap<WorkspaceId, (Hash, Hash, Option<Hash>)>,
    /// Which checks an agent knows that its work fails.
    told: HashSet<(WorkspaceId, String)>,
}

/// When an agent hasn't edited anything for this long, its work may be worth a look.
const QUIET: i64 = 10_000;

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
                    let last = act.is_none();
                    if let Some(act) = act {
                        perform(tx, &head, act)?;
                    }
                    Ok((jobs, last, true))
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

    fn plan(&mut self, view: &View, running: &HashSet<Hash>) -> Result<Plan> {
        let head = view.head()?;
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
            let step = self.merge(view, draft, &s, trunk)?;
            if step.collides {
                return Ok((Some(Act::GiveBack(Box::new(step), Landing::Collided, Reply::default())), vec![]));
            }
            let approved = reviews::approved(view, &s)?;
            match checking::judge(view, draft, trunk, step.tree)? {
                Verdict::Failed(failure) => {
                    // Until trunk is repaired, only those who repair it can be told anything.
                    if failure.red && repair.is_some() && s.task != repair {
                        continue;
                    }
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
                Verdict::Open(jobs) if !approved || repair.is_some() => later.extend(jobs),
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
            // Somebody in there is to blame. Half of them tell where to go on looking, and the
            // same once more tells if it was only the check.
            Some(bad) => {
                open(bad.div_ceil(2) - 1);
                if let Verdict::Failed(failure) = &verdicts[bad] {
                    jobs.extend(failure.doubts.iter().cloned());
                }
            }
            None => {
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

impl Line {
    /// What agents are still writing is checked too, if there is room: then a failure reaches them
    /// while they know what they did, and when they land, the answer is there.
    fn look_ahead(&mut self, project: &Project) -> Result<Option<Job>> {
        let work: Vec<Workspace> = project.read(|view| {
            if view.project.policy().checks.is_empty() {
                return Ok(vec![]);
            }
            view.all(
                "JOIN checkpoints k ON k.id = workspaces.checkpoint
                 WHERE workspaces.state = 'active' AND workspaces.review IS NULL AND workspaces.tree <> workspaces.base_tree AND (k.by_hand OR k.at < ?1)
                 AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open') ORDER BY workspaces.updated DESC",
                (now() - QUIET,),
            )
        })?;
        self.early.retain(|id, _| work.iter().any(|w| w.id == *id));
        self.told.retain(|(id, _)| work.iter().any(|w| w.id == *id));
        for w in work.iter().filter(|w| project.is_here(&w.agent) && !w.conflicts.iter().any(|c| c.marked)) {
            let (packed, verdict, trunk) = project.read(|view| {
                let trunk = view.head()?.tree;
                let mut draft = Draft::new(view);
                let known = self.early.get(&w.id).filter(|(tree, onto, _)| (*tree, *onto) == (w.tree, trunk)).map(|(_, _, both)| *both);
                let both = match known {
                    Some(both) => both,
                    None => {
                        let (both, merged) = merging::merge(view, &mut draft, w, w.base_tree, w.tree, trunk)?;
                        merged.conflicts.is_empty().then_some(both)
                    }
                };
                self.early.insert(w.id, (w.tree, trunk, both));
                let verdict = both.map(|both| checking::judge(view, &draft, trunk, both)).transpose()?;
                Ok((view.pack(draft.new)?, verdict, trunk))
            })?;
            let job = match verdict {
                None => None,
                Some(Verdict::Passed) => {
                    self.told.retain(|(id, _)| *id != w.id);
                    None
                }
                Some(Verdict::Open(jobs)) => jobs.into_iter().next(),
                Some(Verdict::Failed(failure)) => {
                    let on_trunk = failure.doubts.iter().find(|job| job.tree == trunk).cloned();
                    if on_trunk.is_none() && !failure.red && self.told.insert((w.id, failure.check.name.clone())) {
                        let why = knujia_core::reply::render(&checking::explain(&failure).into());
                        let text = format!("What you have edited so far fails a check, together with the newest trunk. If you are in the middle of it, never mind.\n{why}");
                        project.write(|tx| talk::tell(tx, "", &[&w.agent], &text, w.task).map(drop))?;
                    }
                    on_trunk
                }
            };
            if job.is_some() {
                if project.write(|tx| tx.put(&packed))? {
                    return Ok(job);
                }
                self.early.remove(&w.id);
            }
        }
        Ok(None)
    }
}

/// Does what a plan says, unless something it relied on is different by now.
fn perform(tx: &Tx, head: &Change, act: Act) -> Result<()> {
    let holds = |step: &Step| -> Result<bool> {
        let now = tx.submission(step.s.id)?;
        Ok(now.state == Landing::Open && now.tree == step.s.tree)
    };
    if tx.head()?.id != head.id {
        return Ok(());
    }
    match act {
        Act::AskForRepair(check, run) => checking::ask_for_repair(tx, &check, &run),
        Act::GiveBack(step, state, detail) => if holds(&step)? { give_back(tx, &tx.submission(step.s.id)?, state, detail) } else { Ok(()) },
        Act::Land(steps) => {
            for step in &steps {
                if !holds(step)? || !reviews::approved(tx, &step.s)? {
                    return Ok(());
                }
            }
            let Some(last) = steps.last() else { return Ok(()) };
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
                talk::tell(tx, "", &[&s.agent], &format!("{} landed as {}: {}.{merged}{reviews}", s.id, change.id, short(&s.summary, 80).trim_end_matches('.')), s.task)?;
            }
            Ok(())
        }
    }
}

// --- The thread ---

/// Checks that run right now, by their snapshot.
#[derive(Default)]
struct Runs(Mutex<HashMap<Hash, Run>>);

struct Run {
    stop: Stop,
    /// Nobody waits for it, so it makes room if there is something that somebody waits for.
    early: bool,
}

impl Runs {
    /// Ends what nobody needs any more, and returns what can begin now.
    fn choose(&self, jobs: Vec<Job>, limit: usize) -> Vec<(Job, Stop)> {
        let mut runs = self.0.lock();
        for (tree, run) in runs.iter().filter(|(_, run)| !run.early) {
            if !jobs.iter().any(|job| job.tree == *tree) {
                run.stop.stop();
            }
        }
        let mut chosen = vec![];
        for job in jobs {
            if let Some(run) = runs.get_mut(&job.tree) {
                run.early = false;
                continue;
            }
            if runs.values().filter(|run| !run.early).count() >= limit {
                break;
            }
            if runs.len() >= limit
                && let Some(run) = runs.values().find(|run| run.early && !run.stop.stopped())
            {
                run.stop.stop();
            }
            let stop = Stop::default();
            runs.insert(job.tree, Run { stop: stop.clone(), early: false });
            chosen.push((job, stop));
        }
        chosen
    }

    /// The same for something that nobody waits for.
    fn begin_early(&self, job: &Job) -> Option<Stop> {
        let stop = Stop::default();
        let mut runs = self.0.lock();
        (!runs.contains_key(&job.tree)).then(|| runs.insert(job.tree, Run { stop: stop.clone(), early: true })).map(|_| stop)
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
                let jobs = line.advance(self, &running)?;
                let limit = self.policy().parallel_checks as usize;
                let mut chosen = runs.choose(jobs, limit);
                if runs.0.lock().len() < limit
                    && slots.spare()
                    && let Some(job) = line.look_ahead(self)?
                    && let Some(stop) = runs.begin_early(&job)
                {
                    chosen.push((job, stop));
                }
                for (job, stop) in chosen {
                    let place = Place { project: self, runs: &runs, tree: job.tree };
                    threads.spawn(move || {
                        let _place = place;
                        if let Err(error) = checking::work_off(self, slots, &job, &stop) {
                            // Something of it is gone from the store. The next round puts it back.
                            eprintln!("{}: a check could not run: {error}", self.name);
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    });
                }
                clock.block_on(self.bell.wait(&[Topic::Landing, Topic::Edits], since, (Instant::now() + Duration::from_millis(QUIET as u64)).into()));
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
