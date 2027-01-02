//! The way to trunk. `land` takes the work at once. If there is nothing left to find out, it is on
//! trunk before the answer. Otherwise it waits in line, and a thread of the hub merges it with
//! others that wait, says what has to be checked, and brings whatever passes onto trunk.
//!
//! Everything that counts is in the database, and each step is one transaction that first makes
//! sure of what it relies on. So the hub can stop at any moment and simply begins again.

use crate::checking::{self, Failure, Standing, Tried, Verdict};
use crate::computers::{Author, FINDING, OWNER, Wanted};
use crate::hub::{Ctx, Found};
use crate::open::QUIET;
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::talk::rank;
use crate::{Topic, back, called, forget, merging, names, near, proof, reviews, taken, talk, tasks, work};
use knujia_core::commands::{Land, Save, Show};
use knujia_core::ids::*;
use knujia_core::merge::{FileMerge, Merged, Options, merge_file, merge_trees};
use knujia_core::objects::{Delta, Draft, Edits, FileRef, Kind, diff_trees, files};
use knujia_core::paths::Pattern;
use knujia_core::policy::{Check, Policy};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, now, span};
use knujia_core::{Hash, Result, err, fail, reply};
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// --- Handing in ---

struct Handed {
    w: Workspace,
    basis: Basis,
    tree: Hash,
    merged: Merged,
    packed: Packed,
    /// What it calls that isn't on trunk any more as it was.
    outdated: Vec<String>,
    /// The checks know already that it is fine, and nobody is before it.
    ready: bool,
}

pub fn land(ctx: &Ctx, a: &Land) -> Result<Found> {
    let work_out = |view: &View| {
        let rules = view.project.policy();
        let w = work::current(view, &ctx.who.name)?;
        let next = if w.as_ref().is_some_and(|w| w.task.is_some()) { "If it is done without edits: task --state done --note <why>." } else { "You are on no task: call start." };
        // Whoever has edited something and is told that there is nothing would do it twice, or call it done.
        let elsewhere = if ctx.who.person { vec![] } else { work::waiting_elsewhere(view, &ctx.who.name)? };
        let nothing = || match elsewhere.first() {
            None => err!("nothing_to_land", "No edits to land.").status(409).next(next),
            Some((w, _)) => {
                let says = elsewhere.iter().take(5).map(|(_, says)| format!("\n{says}")).collect::<String>();
                let error = err!("nothing_to_land", "No edits to land here. These wait elsewhere:{says}").status(409);
                match w.task { Some(task) => error.next(format!("start {task} brings the first of them back.")).next(next), None => error.next(next) }
            }
        };
        let w = w.ok_or_else(nothing)?;
        if let Some(submission) = w.review {
            return Err(err!("in_review", "You are reviewing {submission}.").status(409).next("Call review (your repairs go with it)."));
        }
        if !w.has_edits() {
            // A step may be to take out what the one before has brought.
            match last(view, w.id)?.filter(|last| last.state == Landing::Open) {
                None => return Err(nothing()),
                Some(last) if last.more => {}
                Some(last) => return Err(err!("nothing_to_land", "All that {} brings is taken out again here.", last.id).status(409).next(format!("undo {} takes it out of the line.", last.id))),
            }
        }
        merging::check_settled(view, &w, &format!("{} {}", a.summary, a.why))?;
        let head = view.head()?;
        let mut draft = Draft::new(view);
        let from = taken::basis(view, &mut draft, &w)?;
        let (tree, merged) = merging::merge(view, &mut draft, &w, from, w.tree, head.tree)?;
        let ready = matches!(checking::judge(view, &draft, head.tree, tree, "", &[], &[])?, Verdict::Passed) && !somebody_waits(view, &w)? && checking::fewer(view, &draft, head.tree, tree, false)?.is_empty();
        let outdated = near::outdated_calls(view, &w, head.tree)?;
        Ok(Handed { w, tree, merged, outdated, ready, basis: (head, rules), packed: view.pack(draft.new)? })
    };
    let reply = ctx.settle(work_out, |tx, plan| {
        let Handed { mut w, basis, tree, merged, packed, outdated, ready } = plan;
        if work::current(tx, &ctx.who.name)?.as_ref() != Some(&w) || !still_holds(tx, &basis)? || !tx.put(&packed)? {
            return Ok(None);
        }
        if let Some(why) = has_to_read(ctx, tx, &w)? {
            return Ok(Some(why));
        }
        // What isn't read yet doesn't count as told, or the next landing that was kept behind this one would go through
        // with the other's work overwritten. So trunk only comes into the files when the agent is there.
        let when_there = "Call save: it brings trunk into your files. Then settle it and land again, with all that you have handed in since.";
        if !merged.conflicts.is_empty() {
            if ctx.late {
                let collides = merging::describe(tx, &merged.conflicts, w.base)?;
                return Ok(Some(reply! { "not_landed": "Trunk and you changed the same places.", "collides": collides, "next": when_there }));
            }
            if ctx.who.person {
                let files = some(merged.conflicts.iter().map(|c| &c.path), 5);
                return Ok(Some(reply! { "not_landed": format!("Trunk and you changed the same places: {files}."), "next": settle(&w) }));
            }
            let collides = work::bring_in(tx, &mut w)?;
            return Ok(Some(not_landed("Trunk and you changed the same places.", &w).and(reply! { "collides": collides })));
        }
        if w.conflicts.iter().any(|c| !c.told) {
            let reply = not_landed("These are not decided (trunk and you diverged; one version is in your dir).", &w);
            w.conflicts.iter_mut().for_each(|c| (c.seen, c.told) = (true, true));
            tx.run("UPDATE workspaces SET conflicts = ?1 WHERE id = ?2", (&w.conflicts, w.id))?;
            return Ok(Some(reply));
        }
        if !outdated.is_empty() {
            if ctx.late {
                return Ok(Some(reply! { "not_landed": "Merges, but what you use changed on trunk.", "you_use": outdated, "next": when_there }));
            }
            // With the newest trunk as its base, landing again goes through.
            work::bring_in(tx, &mut w)?;
            return Ok(Some(reply! {
                "not_landed": "Merges, but what you use changed on trunk.",
                "you_use": outdated,
                "next": "Trunk is in your files; fix callers and land again (or land as-is if fine).",
            }));
        }
        if let Some(reply) = forget::look_first(tx, &w)? {
            return Ok(Some(reply));
        }
        if w.is_loose() {
            let task = tasks::found(tx, ctx.who, &short(&a.summary, 80))?;
            work::adopt(tx, &mut w, &task)?;
        }
        let words = Words {
            summary: a.summary.trim().into(),
            why: a.why.trim().into(),
            ruled_out: a.ruled_out.clone().unwrap_or_default(),
            proof: proof::read(tx, w.tree, &a.proof)?,
        };
        let s = hand_in(tx, &w, &ctx.who.model, words, a.more, Map::new())?;
        // With what a reviewer has repaired in it, it is no longer what was worked out here.
        if !ready || s.tree != w.tree || stands_on(tx, &s)?.is_some() || !reviews::approved(tx, &s)? {
            return waiting(tx, &s).map(Some);
        }
        let change = put_on_trunk(tx, &s, tree, checking::results(tx, &**tx, basis.0.tree, tree)?)?;
        Ok(Some(reply! { "landed": change.id, "next": but(tx)? }))
    })?;
    let mut found = outcome_of(ctx, reply)?;
    let is_done = found.until.is_empty() && ["handed_in", "landed"].iter().any(|key| found.reply.get(key).is_some());
    if is_done {
        found.reply.put("not_on_trunk", ctx.project.read(|view| crate::taken::not_on_trunk(view, true))?);
    }
    if is_done && a.more {
        // Whoever took "more" for more tasks hears here why start gives them the same one again.
        let task = ctx.project.read(|view| Ok(work::current(view, &ctx.who.name)?.and_then(|w| w.task)))?;
        found.reply.put("stays_yours", task.map(|id| format!("{id}, until you land without more")));
    } else if is_done && found.reply.get("held_up").is_none() {
        // The work is in, whatever becomes of this. Without it, the agent asks for the next thing itself.
        found.reply = found.reply.and(work::go_on(ctx).unwrap_or_default());
    }
    Ok(found)
}

/// What news are about that say what didn't work while the hub was away.
pub const LATE: &str = "late";

/// Something has come back, and its agent hasn't read yet why. Then nothing newer goes ahead of that: in the files may
/// be the other side of a collision by now, or only in the work here, and both look as if the agent had decided it.
fn has_to_read(ctx: &Ctx, view: &View, w: &Workspace) -> Result<Option<Reply>> {
    // Nothing comes into a person's folder before they have settled it.
    if ctx.who.person && !ctx.late {
        return Ok(None);
    }
    let is_back = |state| state == Landing::Collided || ctx.late && matches!(state, Landing::Failed | Landing::Changes);
    let last = last(view, w.id)?.filter(|last| is_back(last.state)).map_or_else(String::new, |last| last.id.to_string());
    let unread = "SELECT m.target FROM receipts r INDEXED BY receipts_unread JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.read IS NULL AND r.rank = ?2 AND m.target <> '' AND m.target IN (?3, ?4) LIMIT 1";
    let unread: Option<String> = view.value(unread, (&w.agent, rank::HUB, LATE, last))?;
    let what = |what: String| if what == LATE { "What you asked for while the hub was away".into() } else { what };
    Ok(unread.map(|about| reply! { "not_landed": format!("{} came back before it, and the news say why.", what(about)), "next": "Settle that and land again, with all that you have handed in since." }))
}

/// If it is known by now how it went, that is the answer. If it will be in a moment, it is worth
/// waiting for: the same call finds it then.
fn outcome_of(ctx: &Ctx, handed: Reply) -> Result<Found> {
    let Some(id) = handed.get("handed_in").and_then(Value::as_str).and_then(|id| id.parse().ok()) else { return Ok(handed.into()) };
    let (s, soon) = ctx.project.read(|view| {
        let s = view.submission(id)?;
        let soon = s.state == Landing::Open && soon(view, &s)?;
        Ok((s, soon))
    })?;
    let detail = Reply(s.detail.0.clone());
    let reply = match (s.state, s.change) {
        (Landing::Open, _) => handed,
        // Two wanted the same to be taken back, and only the first one gets news of it.
        (state, None) if s.agent != ctx.who.name => {
            return Ok(reply! { "not_landed": format!("{} of {} {}.", s.id, s.agent, what_happened(state, &detail)), "next": format!("If {} doesn't settle it, call undo again.", s.agent) }.into());
        }
        (Landing::Withdrawn, _) => handed,
        // It isn't in the directory of whoever wanted to take something out. The news say where it is.
        (_, None) if s.undoes.is_some() => return Ok(handed.into()),
        (_, Some(change)) => ctx.project.read(|view| Ok(reply! { "landed": change, "reviews": reviews::words(view, s.id)?, "next": but(view)? }))?,
        (state, None) => reply! { "not_landed": format!("It {}.", what_happened(state, &detail)) }.and(told(state, &detail)),
    };
    if s.state != Landing::Open {
        ctx.project.write(|tx| talk::answered(ctx, tx, id))?;
    }
    Ok(Found { until: if soon { vec![Topic::Landing] } else { vec![] }, ..reply.into() })
}

/// Whether the checks will have spoken in a moment, going by how long they took the last time.
fn soon(view: &View, s: &Submission) -> Result<bool> {
    let checks = checking::needed(view, view, s.base_tree, s.tree)?;
    if can_be_tried(view, &author(view, s)?.owner, &checks)? != When::Now || stands_on(view, s)?.is_some() || !reviews::approved(view, s)? || checking::red(view, view.head()?.tree)?.is_some() {
        return Ok(false);
    }
    let took = checks.iter().map(|check| checking::took(view, check)).collect::<Result<Option<Vec<_>>>>()?;
    Ok(took.is_some_and(|ms| ms.iter().sum::<i64>() <= A_MOMENT))
}

const A_MOMENT: Millis = 20_000;

/// What landing alone doesn't tell: that a check says nothing yet.
fn but(view: &View) -> Result<Option<String>> {
    let mut says = vec![];
    for check in &view.project.policy().checks {
        if checking::never_passed(view, check)? {
            says.push(format!("The check \"{}\" says nothing about it: it has never passed. It runs {}.", check.name, short(&check.run, 200)));
        }
    }
    Ok(Some(says.join("\n")).filter(|says| !says.is_empty()))
}

/// A person's folder never gets two versions of something.
fn settle(w: &Workspace) -> String {
    format!("Your files stay as they are. An agent settles that and lands it: undo . --at {}.", w.id)
}

fn not_landed(why: &str, w: &Workspace) -> Reply {
    let marked = w.conflicts.iter().any(|c| c.marked);
    let next = if marked { "Settle conflicts in your files and land again." } else { "Change what you want different and land again." };
    reply! { "not_landed": why, "to_settle": w.conflicts.iter().map(|c| &c.path).collect::<Vec<_>>(), "next": next }
}

/// Whether other work is before this one. What still needs a review isn't: it may take long.
fn somebody_waits(view: &View, w: &Workspace) -> Result<bool> {
    let others: Vec<Submission> = view.all("WHERE state = 'open' AND workspace <> ?1", (w.id,))?;
    if others.is_empty() {
        return Ok(false);
    }
    let mut review_ctx = reviews::ReviewContext::new(view);
    for s in &others {
        if review_ctx.approved(view, s)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct Words {
    pub summary: String,
    pub why: String,
    pub ruled_out: String,
    pub proof: Vec<Value>,
}

impl Words {
    /// What was said about the same work before still holds. Many say all of it again, a bit better.
    fn keep(&mut self, old: &Submission) {
        if !names::says(&self.why, &old.why) {
            self.why += &format!("\n{}: {}", old.summary, old.why);
        }
        if !names::says(&self.ruled_out, &old.ruled_out) {
            self.ruled_out = [&*self.ruled_out, &old.ruled_out].join("\n").trim().into();
        }
        for proof in old.proof.iter() {
            if !self.proof.contains(proof) {
                self.proof.push(proof.clone());
            }
        }
    }
}

/// The last thing that was handed in of some work, and wasn't taken back.
pub fn last(view: &View, w: WorkspaceId) -> Result<Option<Submission>> {
    view.first("WHERE workspace = ?1 AND state <> 'withdrawn' ORDER BY id DESC LIMIT 1", (w,))
}

/// The step before this one, if that is still on its way. Nothing lands without what it stands on.
pub fn stands_on(view: &View, s: &Submission) -> Result<Option<SubmissionId>> {
    view.value("SELECT id FROM submissions WHERE workspace = ?1 AND id < ?2 AND state = 'open' ORDER BY id DESC LIMIT 1", (s.workspace, s.id))
}

/// A snapshot with all steps on top that are on their way before `until`. `None` if one doesn't fit.
pub fn with_steps(view: &View, draft: &mut Draft, w: &Workspace, until: SubmissionId, onto: Hash, edits: fn(&Submission) -> [Hash; 2]) -> Result<Option<Hash>> {
    let mut tree = onto;
    for step in view.all::<Submission>("WHERE workspace = ?1 AND id < ?2 AND state = 'open' ORDER BY id", (w.id, until))? {
        let [from, to] = edits(&step);
        let from = taken::basis_of(view, draft, &step, from)?;
        let (next, merged) = merging::merge(view, draft, w, from, to, tree)?;
        if !merged.conflicts.is_empty() {
            return Ok(None);
        }
        tree = next;
    }
    Ok(Some(tree))
}

/// The last of a task, if it was handed in and hasn't landed yet.
pub fn last_step(view: &View, w: WorkspaceId) -> Result<Option<SubmissionId>> {
    view.value("SELECT id FROM submissions WHERE workspace = ?1 AND state = 'open' AND NOT more ORDER BY id DESC LIMIT 1", (w,))
}

/// Some work without what was edited since the last of it was handed in. `None` if that doesn't fit together.
pub fn handed(view: &View, draft: &mut Draft, w: &Workspace) -> Result<Option<Hash>> {
    let from = taken::basis(view, draft, w)?;
    with_steps(view, draft, w, SubmissionId(i64::MAX), from, Submission::as_handed)
}

/// The files with edits that aren't on their way to trunk.
pub fn not_handed_in(view: &View, w: &Workspace) -> Result<Vec<String>> {
    let mut draft = Draft::new(view);
    let from = taken::basis(view, &mut draft, w)?;
    let handed = with_steps(view, &mut draft, w, SubmissionId(i64::MAX), from, Submission::as_handed)?;
    Ok(diff_trees(&draft, handed.unwrap_or(from), w.tree)?.into_iter().map(|d| d.path).collect())
}

/// From here on the work is on its way, whatever happens to its agent. After a step it lines up
/// behind it, with only what is new since then. Anything else that is on its way is replaced, but
/// what was said about it stays: whoever lands again may only say what is new.
pub fn hand_in(tx: &Tx, w: &Workspace, model: &str, mut words: Words, more: bool, detail: Map<String, Value>) -> Result<Submission> {
    let mut draft = Draft::new(&**tx);
    let mut before = handed(tx, &mut draft, w)?;
    // As it is now, also if a reviewer's repair of the one before comes into it.
    let mut w = w.clone();
    let mut replaced = vec![];
    match last(tx, w.id)? {
        // Landing the same change again changes nothing but the words, and it keeps its place and its
        // reviews. The same files on a newer trunk may be another one.
        Some(same) if same.state == Landing::Open && before == Some(w.tree) => {
            words.keep(&same);
            tx.run(
                "UPDATE submissions SET summary = ?2, why = ?3, ruled_out = ?4, proof = ?5, more = ?6, updated = ?7 WHERE id = ?1",
                (same.id, words.summary, words.why, words.ruled_out, Json(words.proof), more, now()),
            )?;
            return tx.submission(same.id);
        }
        Some(last) if last.state == Landing::Open && !last.more => {
            replaced = withdraw(tx, w.id, last.id)?;
            w = tx.workspace(w.id)?;
            before = handed(tx, &mut draft, &w)?;
        }
        // It failed. If it comes again without a change, whoever says so gets another try.
        Some(last) if last.state == Landing::Failed => {
            if let Some(tested) = last.detail.get("tested").and_then(|t| serde_json::from_value(t.clone()).ok()) {
                checking::forget(tx, tested)?;
            }
        }
        _ => {}
    }
    if before.is_none() {
        // A step doesn't fit on the trunk that is in here, so it can't land by itself any more.
        replaced.splice(0..0, withdraw(tx, w.id, SubmissionId(0))?);
        w = tx.workspace(w.id)?;
        before = handed(tx, &mut draft, &w)?;
    }
    w.base_tree = before.unwrap_or(w.base_tree);
    tx.put(&tx.pack(draft.new)?)?;
    for old in replaced.iter().rev() {
        words.keep(old);
    }
    let id = SubmissionId(tx.insert(
        "INSERT INTO submissions (workspace, agent, model, task, undoes, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?6, ?9, ?10, ?11, ?12, ?13, ?14, 'open', ?15, ?16, ?16)",
        rusqlite::params![w.id, w.agent, model, w.task, w.undoes, w.tree, w.base, w.base_tree, words.summary, words.why, words.ruled_out, Json(words.proof), Json(taken::lands_with(tx, &w)?), more, Json(detail), now()],
    )?);
    let mut s = tx.submission(id)?;
    let edits = [s.base_tree, s.tree];
    reviews::note_writers(tx, &mut s, &w, edits)?;
    reviews::note_weaker(tx, &mut s)?;
    reviews::ask_host(tx, &s)?;
    tx.event("handed_in", &s.agent, id, &s.summary)?;
    tx.ring(Topic::Landing);
    Ok(s)
}

/// Hands in a commit that somebody made with Git. `base` is the snapshot it was made from, and
/// what is known about the commit is in `detail`, as "origin".
pub fn import(tx: &Tx, author: &str, base: Hash, tree: Hash, summary: &str, why: &str, detail: Map<String, Value>) -> Result<SubmissionId> {
    let w = from_git(tx, author, base, tree, None)?;
    let words = Words { summary: summary.into(), why: why.into(), ruled_out: String::new(), proof: vec![] };
    Ok(hand_in(tx, &w, "", words, false, detail)?.id)
}

/// Work that somebody has made with Git.
pub fn from_git(tx: &Tx, author: &str, base: Hash, tree: Hash, task: Option<TaskId>) -> Result<Workspace> {
    let from: Option<Change> = tx.first("WHERE tree = ?1 ORDER BY id DESC LIMIT 1", (base,))?;
    let mut w = work::blank(tx, author)?;
    (w.base, w.base_tree, w.tree, w.task) = (from.map_or(w.base, |c| c.id), base, tree, task);
    work::open(tx, &mut w)?;
    Ok(w)
}

/// What has to happen before something in line can land.
pub fn gates(view: &View, s: &Submission) -> Result<Vec<String>> {
    let mut gates: Vec<String> = stands_on(view, s)?.map(|before| format!("{before}, which it stands on")).into_iter().collect();
    for check in checking::needed(view, view, s.base_tree, s.tree)? {
        let took = checking::took(view, &check)?.map_or(String::new(), |ms| format!(", which took {} the last time", span(ms)));
        gates.push(format!("the check {}{took}", check.name));
    }
    gates.extend(reviews::gate(view, s)?);
    gates.extend(checking::held_up(view, &s.agent)?);
    Ok(gates)
}

/// Whoever looks at their own work in line once more, and it still waits for the same, hears it when
/// something happens. So a loop around it is a call or two.
pub fn asked_again(ctx: &Ctx, a: &Show) -> Result<Vec<Topic>> {
    let Show { what: Some(what), path: None, at: None } = a else { return Ok(vec![]) };
    let Ok(id) = what.trim().parse::<SubmissionId>() else { return Ok(vec![]) };
    let me = &ctx.who.name;
    let gates = ctx.project.read(|view| {
        let s = view.submission(id)?;
        (s.state == Landing::Open && s.agent == *me).then(|| gates(view, &s)).transpose()
    })?;
    let Some(gates) = gates else { return Ok(vec![]) };
    let before = ctx.project.memory.looked_at.lock().insert(id, gates.clone());
    // If nothing is left, it is about to land, and that is what they want to hear.
    let waits = before.is_some_and(|before| before == gates || gates.is_empty());
    Ok(if waits { vec![Topic::Landing, Topic::Inbox(me.clone())] } else { vec![] })
}

fn waiting(view: &View, s: &Submission) -> Result<Reply> {
    Ok(reply! { "handed_in": s.id, "stands_on": stands_on(view, s)?, "checked_differently": s.detail.get(reviews::WEAKER), "held_up": checking::held_up(view, &s.agent)? })
}

/// Nobody wants it any more, or there is something newer, so what was handed in of it doesn't count, from
/// `first` on.
pub fn withdraw(tx: &Tx, w: WorkspaceId, first: SubmissionId) -> Result<Vec<Submission>> {
    let open: Vec<Submission> = tx.all("WHERE workspace = ?1 AND id >= ?2 AND state = 'open' ORDER BY id", (w, first))?;
    for s in &open {
        tx.run("UPDATE submissions SET state = 'withdrawn', updated = ?1 WHERE id = ?2", (now(), s.id))?;
        reviews::over(tx, s, "was withdrawn")?;
        tell_the_others(tx, s, &format!("{} \"{}\" is out of the line again. If you still want it, call undo again.", s.id, short(&s.summary, 80)))?;
        tx.ring(Topic::Landing);
    }
    Ok(open)
}

// --- Taking back ---

pub(crate) const TAKES: &str = "Takes back ";
pub(crate) const BRINGS: &str = "Brings back ";
/// Who else has asked for the same to be taken back.
const ALSO_WANTED: &str = "also_wanted_by";

fn tell_the_others(tx: &Tx, s: &Submission, text: &str) -> Result<()> {
    let also: Vec<&str> = s.detail.get(ALSO_WANTED).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    talk::update(tx, &also, s.id, text, None)
}

/// Takes it out of the line, with all that stands on it. What was withdrawn, and the work that it was from.
pub fn leave_line(tx: &Tx, s: &Submission) -> Result<(Vec<Submission>, Workspace)> {
    let out = withdraw(tx, s.workspace, s.id)?;
    let mut w = tx.workspace(s.workspace)?;
    // Whoever pushed it with Git isn't here, and would lose it there too if nobody went on with it.
    let is_pushed = is_pushed(s);
    if is_pushed {
        name_task(tx, &mut w, s)?;
        work::close(tx, &w, WorkState::Lost)?;
    }
    match w.task {
        // It only was there to take something back.
        None => work::close(tx, &w, WorkState::Closed)?,
        Some(task) if is_pushed || w.state != WorkState::Active => tasks::free(tx, task)?,
        Some(_) => {}
    }
    Ok((out, w))
}

fn is_pushed(s: &Submission) -> bool {
    s.detail.contains_key("origin")
}

/// Takes something out of the line again, with all that stands on it. It stays what it was: edits of its
/// author, for a task that goes on.
pub fn out_of_line(ctx: &Ctx, id: SubmissionId, why: &str) -> Result<Reply> {
    ctx.commit(|tx| {
        let s = tx.submission(id)?;
        let (who, is_mine) = (&ctx.who.name, s.agent == ctx.who.name);
        if let Some(change) = s.change {
            return Err(err!("over", "{id} has landed as {change}.").status(409).next(format!("To take that back: undo {change} --why <why>.")));
        }
        if s.state != Landing::Open {
            return Err(err!("over", "{id} isn't in line any more: it is {}.", s.state).status(409));
        }
        if !is_mine && why.trim().is_empty() {
            fail!("bad_input", "Say in \"why\" what is wrong with {id}. {} gets to read it.", s.agent);
        }
        let (out, w) = leave_line(tx, &s)?;
        let back = some(out.iter().map(|s| s.id), 10);
        tx.event("withdrawn", who, id, why)?;
        if !is_mine {
            let text = format!("{who} has taken {back} \"{}\" out of the line: {}\nYour edits are as they were.", short(&s.summary, 80), why.trim());
            talk::update(tx, &[&s.agent], id, &text, s.task)?;
        }
        let is_here = work::current(tx, who)?.is_some_and(|now| now.id == w.id);
        let is_pushed = is_pushed(&s);
        let next = w.task.filter(|_| is_pushed || is_mine && w.state == WorkState::Active).map(|task| match is_here {
            _ if is_pushed => format!("It is {task} now, for whoever takes it. If nobody wants it: task {task} --state cancelled takes it back in Git, too."),
            true => format!("{task} goes on, with all edits. Land when it is right."),
            false => format!("{task} goes on. Its edits aren't in these files: start {task} brings them back."),
        });
        Ok(reply! { "taken_back": back, "next": next })
    })
}

/// Takes a change back out of trunk, and keeps what came after it. That is work like any other: it
/// is checked, and where later changes stand on it, whoever wants it undone settles that. Once it has
/// landed, it is gone from their files, too.
pub fn take_back(ctx: &Ctx, id: ChangeId, why: &str) -> Result<Found> {
    let mut found = outcome_of(ctx, out_of_trunk(ctx, id, why)?)?;
    let Some(change) = found.reply.get("landed").cloned().filter(|_| !ctx.who.person) else { return Ok(found) };
    let Some(w) = ctx.project.read(|view| work::current(view, &ctx.who.name))? else { return Ok(found) };
    let mut news = ctx.step("save", |ctx| work::save(ctx, &Save { note: None }))?;
    news.0.remove("saved");
    // The files of whoever reviews something stay as they are.
    let moved = news.0.remove("new_on_trunk").is_some();
    found.reply.put("your_files", moved.then(|| format!("without {id} now")));
    if let Some(task) = w.task.filter(|_| !w.has_edits()) {
        found.reply.put("next", format!("If that was all of {task}: task --state done --note {}.", change.as_str().unwrap_or_default()));
    }
    found.reply = found.reply.and(news);
    Ok(found)
}

const STOOD_ON: &str = "Newer work stands on it";

/// Why a change doesn't go by itself, and whom a person asks: whoever made it, if they are here.
fn needs_an_agent(view: &View, c: &Change, because: &str) -> Result<String> {
    let is_here = called::maker(view, &c.agent, &c.detail)?.is_some_and(|a| !a.person && view.project.is_here(&a.name));
    Ok(format!("{because}, so it doesn't go by itself. Ask {} in the chat to take back {}.", if is_here { &c.agent } else { "an agent" }, c.id))
}

/// What has become of taking a change back: `None` if nobody does, nothing if somebody is on it, and otherwise
/// a sentence for people on why it didn't go.
pub fn on_its_way_out(view: &View, c: &Change) -> Result<Option<String>> {
    if view.value::<i64>("SELECT 1 FROM workspaces WHERE undoes = ?1 AND state = 'active' AND agent NOT IN (SELECT name FROM agents WHERE person)", (c.id,))?.is_some() {
        return Ok(Some(String::new()));
    }
    let last: Option<Submission> = view.first("WHERE undoes = ?1 ORDER BY id DESC LIMIT 1", (c.id,))?;
    let because = match last.map(|s| s.state) {
        Some(Landing::Open) => return Ok(Some(String::new())),
        Some(Landing::Collided) => STOOD_ON,
        Some(Landing::Failed) => "Without it a check fails",
        Some(Landing::Changes) => "Somebody who looked at that wants it to stay",
        Some(Landing::Landed | Landing::Withdrawn) | None => return Ok(None),
    };
    needs_an_agent(view, c, because).map(Some)
}

fn out_of_trunk(ctx: &Ctx, id: ChangeId, why: &str) -> Result<Reply> {
    ctx.commit(|tx| {
        let c = tx.get_change(id)?;
        if c.kind == ChangeKind::Start {
            fail!("nothing_to_undo", "{id} is the beginning of the project.");
        }
        if why.trim().is_empty() {
            fail!("bad_input", "Say in \"why\" what is wrong with {id}. Whoever comes after gets to read it.");
        }
        if let Some(s) = tx.first::<Submission>("WHERE undoes = ?1 AND state = 'open'", (id,))? {
            let mut also: BTreeSet<String> = s.detail.get(ALSO_WANTED).and_then(|all| serde_json::from_value(all.clone()).ok()).unwrap_or_default();
            if s.agent != ctx.who.name && also.insert(ctx.who.name.clone()) {
                let detail = Reply(s.detail.0.clone()).and(reply! { "also_wanted_by": also });
                tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (Json(&detail), s.id))?;
            }
            return Ok(reply! { "handed_in": s.id, "next": format!("{} takes {id} back already.", s.agent) });
        }
        let before = tx.get_change(ChangeId(id.0 - 1))?;
        let mut w = Workspace { undoes: Some(id), base: before.id, base_tree: c.tree, tree: before.tree, note: why.into(), ..work::blank(tx, &ctx.who.name)? };
        work::open(tx, &mut w)?;
        let collides = work::bring_in(tx, &mut w)?;
        // What comes back is still whose it was.
        let first = if c.summary.starts_with(TAKES) { c.submission.map(|id| tx.submission(id)).transpose()?.and_then(|s| s.undoes) } else { None };
        if let Some(of) = first.map(|id| tx.get_change(id)).transpose()?.and_then(|c| c.submission) {
            let edits = diff_trees(&**tx, w.base_tree, w.tree)?.into_iter().map(|d| (d.path, d.after)).collect();
            taken::along(tx, w.id, tx.submission(of)?.workspace, w.base_tree, &edits)?;
        }
        if !w.has_edits() {
            return Err(err!("nothing_to_undo", "Nothing of {id} is on trunk any more.").status(409));
        }
        // Taken back again, it is about the first one.
        let summary = match (c.summary.strip_prefix(TAKES), c.summary.strip_prefix(BRINGS)) {
            (Some(first), _) if c.kind == ChangeKind::Undo => format!("{BRINGS}{first}"),
            (_, Some(first)) if c.kind == ChangeKind::Undo => format!("{TAKES}{first}"),
            _ => format!("{TAKES}{id}: {}", c.summary),
        };
        if !collides.is_empty() {
            if ctx.who.person {
                return Err(err!("collides", "{}", needs_an_agent(tx, &c, STOOD_ON)?).status(409).next(format!("An agent settles that: undo {id} --why <why>.")));
            }
            let task = tasks::found(tx, ctx.who, &short(&summary, 80))?;
            work::adopt(tx, &mut w, &task)?;
            let left = work::current(tx, &w.agent)?;
            tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
            let waits = left.map(|left| work::waits(tx, &left)).transpose()?.flatten();
            return Ok(not_landed(&format!("Later changes touch the same places as {id}."), &w).and(reply! { "task": format!("{} {}", task.id, task.title), "put_aside": waits, "collides": collides }));
        }
        let head = tx.head()?;
        let words = Words { summary, why: why.trim().into(), ruled_out: String::new(), proof: vec![] };
        let s = hand_in(tx, &w, &ctx.who.model, words, false, Map::new())?;
        // If it is known to be fine, it doesn't stand in line: trunk is broken until then.
        let ready = matches!(checking::judge(tx, &**tx, head.tree, s.tree, "", &[], &[])?, Verdict::Passed) && checking::fewer(tx, &**tx, head.tree, s.tree, false)?.is_empty();
        if !ready || !reviews::approved(tx, &s)? {
            return waiting(tx, &s);
        }
        let detail = checking::results(tx, &**tx, head.tree, s.tree)?;
        Ok(reply! { "landed": put_on_trunk(tx, &s, s.tree, detail)?.id })
    })
}

/// The task of a change that was taken out isn't done any more. If the change comes back, it is.
pub(crate) fn reopen(tx: &Tx, s: &Submission, by: &Change, undone: ChangeId) -> Result<()> {
    let c = tx.get_change(undone)?;
    if c.kind == ChangeKind::Undo {
        let first = c.submission.map(|id| tx.submission(id)).transpose()?.and_then(|s| s.undoes);
        let Some(first) = first.map(|id| tx.get_change(id)).transpose()? else { return Ok(()) };
        if let Some(task) = first.task.map(|id| tx.task(id)).transpose()?.filter(|t| matches!(t.state, TaskState::Open | TaskState::Cancelled)) {
            tasks::finish(tx, task.id, &first.agent, &format!("{}: {}", by.id, first.summary))?;
        }
        return Ok(());
    }
    let task = c.task.map(|id| tx.task(id)).transpose()?.filter(|t| t.state == TaskState::Done);
    if tx.is_person(&s.agent)? {
        // They don't want it, so nobody builds it once more. If more of the task is on trunk, that stays done.
        let more = tx.value::<i64>("SELECT 1 FROM changes WHERE task = ?1 AND kind = 'land' AND id <> ?2", (c.task, c.id))?;
        if let Some(task) = task.filter(|_| more.is_none()) {
            tasks::cancel(tx, &s.agent, &task, &format!("Taken back by {}: {}", s.agent, s.why))?;
        }
        return talk::tell(tx, &[&c.agent], &format!("{} has taken {undone} out of trunk again ({}): {}", s.agent, by.id, s.why), c.task);
    }
    let Some(task) = task else { return Ok(()) };
    tasks::open(tx, task.id)?;
    let text = format!(
        "{} has taken {undone} out of trunk again ({}): {}\n{id} is open again. If nobody wants it any more: task {id} --state cancelled --note <why>.",
        s.agent, by.id, s.why, id = task.id
    );
    talk::tell(tx, &BTreeSet::from([&c.agent, &s.agent]).into_iter().collect::<Vec<_>>(), &text, Some(task.id))
}

// --- How it ends ---

/// Every submission ends in here or in [`give_back`], once.
fn put_on_trunk(tx: &Tx, s: &Submission, tree: Hash, detail: Reply) -> Result<Change> {
    let s = &Submission { undoes: back::undoes(tx, s)?, ..s.clone() };
    let origin = origin(tx, s)?;
    let ended = tasks::ended_by(tx, s)?;
    let detail = detail.and(reply! { "reviews": reviews::given(tx, s)?, "proof": &*s.proof, "origin": &origin, "undoes": s.undoes, "weaker": s.detail.get(reviews::WEAKER), "changed_in_review": s.detail.get(reviews::ADDED) });
    let kind = if s.undoes.is_some() { ChangeKind::Undo } else if s.detail.contains_key("origin") { ChangeKind::Import } else { ChangeKind::Land };
    let change = tx.add_change(Change {
        agent: s.agent.clone(),
        model: s.model.clone(),
        task: s.task,
        submission: Some(s.id),
        summary: s.summary.clone(),
        why: s.why.clone(),
        ruled_out: s.ruled_out.clone(),
        detail: Json(detail.0),
        ..Change::new(kind, tree)
    })?;
    tx.run("UPDATE submissions SET state = 'landed', change = ?1, updated = ?2 WHERE id = ?3", (change.id, now(), s.id))?;
    // The task first, as long as its work still knows it: its questions end with it.
    match (ended, s.task.filter(|_| !s.more)) {
        (Some(task), _) => tasks::finish(tx, task.id, &s.agent, &format!("{}: {}", change.id, change.summary))?,
        // It comes back when its parts are done.
        (None, Some(task)) => tasks::free(tx, task)?,
        (None, None) => {}
    }
    work::landed(tx, s, &change)?;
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

/// What has come from Git, or takes something back, is for no task until somebody has to go on with it.
fn name_task(tx: &Tx, w: &mut Workspace, s: &Submission) -> Result<()> {
    if w.task.is_none() {
        let from = crate::Caller { name: s.agent.clone(), ..Default::default() };
        let task = tasks::found(tx, &from, &short(&s.summary, 80))?;
        work::adopt(tx, w, &task)?;
        tx.run("UPDATE submissions SET task = ?1 WHERE id = ?2", (task.id, s.id))?;
    }
    Ok(())
}

/// It can't land as it is, so it goes back to its author, with everything there is to know, and
/// with all that stands on it.
pub fn give_back(tx: &Tx, s: &Submission, state: Landing, detail: Reply) -> Result<()> {
    let after: Vec<String> = withdraw(tx, s.workspace, SubmissionId(s.id.0 + 1))?.iter().map(|s| s.id.to_string()).collect();
    let also = (!after.is_empty()).then(|| format!("{} stood on it (also in your dir; next land includes it).", after.join(" and ")));
    let detail = Reply(s.detail.0.clone()).and(detail).and(reply! { "also_back": also });
    tx.run("UPDATE submissions SET state = ?1, detail = ?2, updated = ?3 WHERE id = ?4", (state, Json(&detail), now(), s.id))?;
    reviews::over(tx, s, "goes back to its author")?;
    tx.event(state.word(), &s.agent, s.id, &s.summary)?;
    let mut w = tx.workspace(s.workspace)?;
    name_task(tx, &mut w, s)?;
    let mut collides = vec![];
    let stays = tx.is_person(&w.agent)?;
    if state == Landing::Collided && !stays && !w.conflicts.iter().any(|c| c.marked) {
        collides = work::bring_in(tx, &mut w)?;
        // Now it is part of what its author reads when it goes on.
        let detail = detail.clone().and(reply! { "collides": &collides });
        tx.run("UPDATE submissions SET detail = ?1 WHERE id = ?2", (Json(&detail), s.id))?;
    }
    tx.ring(Topic::Tasks);
    tx.ring(Topic::Landing);
    // Whoever pushed it with Git isn't here, even if somebody here has the same name. And somebody
    // else may be on the task by now.
    let author = called::maker(tx, &w.agent, &s.detail)?.filter(|a| !a.person || s.undoes.is_none());
    if author.is_none() {
        // There is no agent who could go on with it, so somebody else does.
        work::close(tx, &w, WorkState::Lost)?;
    }
    if let Some(task) = w.task.filter(|_| author.is_none() || w.state != WorkState::Active) {
        // Nobody is on it, so it waits for whoever takes the task.
        tasks::free(tx, task)?;
    }
    let over = w.task.map(|id| tx.task(id)).transpose()?.filter(|task| task.is_over() && w.state != WorkState::Active);
    let said = format!("{} \"{}\" didn't land. It {}.", s.id, short(&s.summary, 80), what_happened(state, &detail));
    tell_the_others(tx, s, &format!("{said} If {} doesn't settle it, call undo again.", s.agent))?;
    if author.is_none() {
        return Ok(());
    }
    let there = work::current(tx, &w.agent)?.is_some_and(|now| now.id == w.id);
    let rest = match (there, w.task) {
        _ if let Some(Task { id, state, .. }) = over => format!("{id} is {state}, so nobody goes on with it. If it is still wanted: task {id} --state open, then start {id}."),
        (true, _) if stays && state == Landing::Collided => settle(&w),
        (true, _) => knujia_core::reply::render(&told(state, &detail).and(reply! { "collides": collides }).into()),
        (false, Some(task)) if w.state != WorkState::Active => format!("Nobody is on it. Whoever takes it with start {task} goes on from there."),
        (false, Some(task)) => format!("Return with start {task} (or after your current task)."),
        (false, None) => String::new(),
    };
    talk::update(tx, &[&w.agent], s.id, &format!("{said}\n{rest}"), w.task)?;
    Ok(())
}

fn what_happened(state: Landing, detail: &Reply) -> String {
    match state {
        Landing::Collided => "collides with what landed meanwhile".into(),
        Landing::Failed => detail.get("check").and_then(Value::as_str).map_or("can't be read any more".into(), |check| format!("fails the check \"{check}\"")),
        Landing::Withdrawn => "was withdrawn".into(),
        _ => "needs something".into(),
    }
}

/// What the author has to know to go on.
fn told(state: Landing, detail: &Reply) -> Reply {
    let next = match state {
        Landing::Collided => "Settle conflicts in your files and land again.",
        Landing::Failed => "Repair it and land again (or land unchanged to retry a flaky check).",
        _ => "Reviewer's edits are in your files (undo to revert); land when ready.",
    };
    let hidden = [ALSO_WANTED, "tested", "origin", "checks", "numbers", "checked_on", MADE_ON, reviews::WEAKER, reviews::WRITERS];
    let detail = detail.0.iter().filter(|(key, _)| !hidden.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    Reply(detail).and(reply! { "next": next })
}

/// What came back of a task, until something newer of it is handed in. That an earlier step has
/// landed since then changes nothing about it.
pub fn came_back(view: &View, task: TaskId) -> Result<Vec<Submission>> {
    view.all(
        "WHERE workspace IN (SELECT id FROM workspaces WHERE task = ?1) AND task = ?1 AND state IN ('collided', 'failed', 'changes')
         AND NOT EXISTS (SELECT 1 FROM submissions n WHERE n.task = ?1 AND n.id > submissions.id AND n.at >= submissions.updated) ORDER BY id",
        (task,),
    )
}

/// How the landings went that came back. Whoever goes on with the task may be somebody else.
pub fn outcome(view: &View, w: &Workspace, task: TaskId) -> Result<Vec<Reply>> {
    // Trunk may have all of it by now. Whoever is told to land that again goes round and round.
    let is_over = !w.has_edits() && w.conflicts.is_empty();
    let tell = |s: Submission| {
        let mut reply = reply! { "submission": format!("{} {}", s.id, s.state) }.and(told(s.state, &Reply(s.detail.0)));
        if is_over {
            reply.put("next", "Nothing of it is left that trunk doesn't have. If the task needs no more, close it: task --state done --note <why>.");
        }
        reply
    };
    Ok(came_back(view, task)?.into_iter().map(tell).collect())
}

// --- The line ---

/// What every plan rests on: trunk, and the rules for what comes onto it.
type Basis = (Change, Arc<Policy>);

/// Whether both are as they were. New rules are always another `Arc`, also if they say the same.
fn still_holds(tx: &Tx, (head, rules): &Basis) -> Result<bool> {
    Ok(tx.head()?.id == head.id && Arc::ptr_eq(rules, &tx.project.policy()))
}

/// One submission merged onto trunk, or onto what is before it in line.
#[derive(Clone)]
struct Step {
    s: Submission,
    tree: Hash,
    by: Author,
}

/// What comes next.
enum Next {
    /// Something that is certain.
    Do(Act),
    /// What has to be found out first, most urgent first.
    Find(Vec<Wanted>),
}

enum Act {
    Land(Vec<Step>),
    GiveBack(Box<Submission>, Landing, Reply),
    /// It passes, and ran fewer tests.
    Fewer(Box<Submission>, Vec<String>),
    /// A run that passes, but something is worse with it. That counts like a failure, also once trunk has moved.
    IsWorse(i64),
    AskForRepair(Check, Box<CheckRun>),
    /// Whoever did it, nobody else has to any more.
    IsRepaired(TaskId),
}

/// Does everything that is certain by now, and returns what has to be found out next.
fn advance(project: &Project) -> Result<Vec<Wanted>> {
    // What only came from Git isn't all of the project yet.
    if project.read(|view| view.value::<i64>("SELECT 1 FROM submissions WHERE state = 'landed' LIMIT 1", ()))?.is_some() {
        checking::find(project)?;
    }
    let running = project.memory.computers.running();
    loop {
        let (basis, packed, next) = project.read(|view| {
            let (basis, mut draft) = ((view.head()?, project.policy()), Draft::new(view));
            let next = look(view, &mut draft, &basis.0, &running)?;
            let is_empty = draft.new.blobs.is_empty() && draft.new.trees.is_empty() && draft.new.in_git.is_empty();
            let packed = if matches!(next, Next::Find(_)) && is_empty { Packed::default() } else { view.pack(draft.new)? };
            Ok((basis, packed, next))
        })?;
        // Also if somebody was faster, the next look is at what is there then.
        match next {
            Next::Do(act) => _ = project.write(|tx| Ok(tx.put(&packed)? && perform(tx, &basis, act)?))?,
            Next::Find(jobs) if packed.is_empty() || project.write(|tx| tx.put(&packed))? => return Ok(jobs),
            Next::Find(_) => {}
        }
    }
}

const MERGE_OPTIONS: Options = Options { labels: None, syntax: Some(&knujia_code::Meaning) };

/// Cached outcome of `checking::judge` before attaching authors and work IDs.
#[derive(Clone)]
enum Judged {
    Passed,
    Open(Vec<Wanted>),
    Failed { run_id: i64, doubts: Vec<Wanted> },
}

/// Cached outcome of evaluating a stacked set together.
enum Together {
    Open(Vec<Wanted>),
    Failed { run_id: Option<i64>, doubts: Vec<Wanted> },
}

/// Per-`look()` memoization state avoiding repeated merges, `diff_trees`, `taken::share`,
/// `author`/`workspace` queries, and `checking::{can, never_passed, runs, judge}` within one tick.
struct LookCache {
    trunk: Hash,
    checks: Vec<(Check, Option<Vec<Pattern>>)>,
    authors: HashMap<SubmissionId, Author>,
    basis: HashMap<SubmissionId, Hash>,
    fit_cache: HashMap<(Hash, SubmissionId), Option<Step>>,
    diffs: HashMap<(Hash, Hash), Arc<[Delta]>>,
    taken_ids: HashMap<SubmissionId, BTreeSet<i64>>,
    needed_cache: HashMap<Hash, Vec<Check>>,
    computers: HashMap<String, Vec<(String, bool)>>,
    can_cache: HashMap<(String, String, String), Option<bool>>,
    never_passed_cache: HashMap<(String, String), bool>,
    has_runs: HashMap<Hash, bool>,
    judged_cache: HashMap<(Hash, String, Vec<SubmissionId>), Judged>,
    fewer_multi: HashMap<Hash, bool>,
    held_cache: HashMap<String, bool>,
    line_index: HashMap<SubmissionId, usize>,
    workspace_steps: HashMap<WorkspaceId, Vec<SubmissionId>>,
}

impl LookCache {
    fn new(view: &View, trunk: Hash, open: &[Submission]) -> Result<LookCache> {
        let policy = view.project.policy();
        let checks = policy
            .checks
            .iter()
            .map(|c| {
                let patterns = (!c.paths.is_empty()).then(|| c.paths.iter().filter_map(|p| Pattern::new(p).ok()).collect());
                (c.clone(), patterns)
            })
            .collect();
        let mut authors = HashMap::with_capacity(open.len());
        let mut has_runs = HashMap::with_capacity(open.len());
        if !open.is_empty() {
            let author_rows: Vec<(SubmissionId, String, String, String)> = view.rows(
                "SELECT s.id, a.name, a.owner, a.computer
                 FROM submissions s
                 JOIN agents a ON a.name = ifnull((SELECT agent FROM workspaces WHERE review = s.id AND joined ORDER BY id DESC LIMIT 1), s.agent)
                 WHERE s.state = 'open'",
                (),
            )?;
            for (id, name, owner, computer) in author_rows {
                authors.insert(id, Author { name, computer: format!("{owner} {computer}"), owner });
            }
            if open.iter().any(|s| s.base_tree == trunk) {
                for s in open.iter().filter(|s| s.base_tree == trunk) {
                    has_runs.insert(s.tree, false);
                }
                for tree in view.column::<Hash>(
                    "SELECT DISTINCT s.tree FROM submissions s WHERE s.state = 'open' AND s.base_tree = ?1
                     AND EXISTS (SELECT 1 FROM check_runs INDEXED BY check_runs_tree WHERE tree = s.tree AND NOT forgotten)",
                    (trunk,),
                )? {
                    has_runs.insert(tree, true);
                }
            }
        }
        Ok(LookCache {
            trunk,
            checks,
            authors,
            basis: HashMap::new(),
            fit_cache: HashMap::new(),
            diffs: HashMap::new(),
            taken_ids: HashMap::new(),
            needed_cache: HashMap::new(),
            computers: HashMap::new(),
            can_cache: HashMap::new(),
            never_passed_cache: HashMap::new(),
            has_runs,
            judged_cache: HashMap::new(),
            fewer_multi: HashMap::new(),
            held_cache: HashMap::new(),
            line_index: HashMap::new(),
            workspace_steps: HashMap::new(),
        })
    }

    fn author_of(&self, s: &Submission) -> Author {
        if s.detail.contains_key("origin") {
            OWNER
        } else {
            self.authors.get(&s.id).cloned().unwrap_or(OWNER)
        }
    }

    fn index_line(&mut self, line: &[Step]) {
        self.line_index.reserve(line.len());
        for (idx, step) in line.iter().enumerate() {
            self.line_index.insert(step.s.id, idx);
            self.workspace_steps.entry(step.s.workspace).or_default().push(step.s.id);
        }
    }

    fn basis_of(&mut self, view: &View, draft: &mut Draft, s: &Submission) -> Result<Hash> {
        if s.taken.is_empty() {
            return Ok(s.base_tree);
        }
        if let Some(&from) = self.basis.get(&s.id) {
            return Ok(from);
        }
        let from = taken::basis_of(view, draft, s, s.base_tree)?;
        self.basis.insert(s.id, from);
        Ok(from)
    }

    fn diff(&mut self, draft: &Draft, from: Hash, to: Hash) -> Result<Arc<[Delta]>> {
        if from == to {
            return Ok(Arc::from([]));
        }
        if let Some(deltas) = self.diffs.get(&(from, to)) {
            return Ok(deltas.clone());
        }
        let deltas: Arc<[Delta]> = diff_trees(draft, from, to)?.into();
        self.diffs.insert((from, to), deltas.clone());
        Ok(deltas)
    }

    /// Merges `yours` from `from` onto `onto` without conflict labels (since `fit` discards conflicts).
    /// When neither side deletes files or uses non-regular kinds, merges file-by-file via the
    /// content-addressed `view.versions.rebased` cache; otherwise falls back to full `merge_trees`.
    fn merge_clean(&mut self, view: &View, draft: &mut Draft, from: Hash, yours: Hash, onto: Hash) -> Result<Option<Hash>> {
        if yours == from || yours == onto {
            return Ok(Some(onto));
        }
        if onto == from {
            return Ok(Some(yours));
        }
        let mine = self.diff(draft, from, yours)?;
        let theirs = self.diff(draft, from, onto)?;
        let simple_file = |d: &Delta| d.after.is_some_and(|f| f.kind == Kind::File) && d.before.is_none_or(|f| f.kind == Kind::File);
        if mine.iter().all(simple_file) && theirs.iter().all(simple_file) {
            let mut edits = Edits::new();
            let mut new_blobs: Vec<(Hash, Arc<[u8]>)> = vec![];
            for delta in mine.iter() {
                let Some(y) = delta.after else { continue };
                match theirs.binary_search_by(|d| d.path.as_str().cmp(&delta.path)) {
                    Err(_) => {
                        edits.insert(delta.path.clone(), Some(y));
                    }
                    Ok(idx) => {
                        let Some(t) = theirs[idx].after else { continue };
                        if y == t {
                            continue;
                        }
                        let before = delta.before;
                        let file = if before.map(|b| b.hash) == Some(t.hash) {
                            y
                        } else if before.map(|b| b.hash) == Some(y.hash) {
                            t
                        } else {
                            // Trailing `None` keeps regular-file landing entries disjoint from `near::onto` (3 elements).
                            let key = [before.map(|b| b.hash), Some(y.hash), Some(t.hash), None];
                            let moved = view.versions.rebased.get(&delta.path, &key, || {
                                Ok(match merge_file(draft, &delta.path, before, y, t, &MERGE_OPTIONS)? {
                                    FileMerge::Same(file) => Some((file, None)),
                                    FileMerge::Text(kind, merged) if merged.regions.is_empty() => {
                                        Some((FileRef { kind, hash: Hash::of(&merged.text) }, Some(merged.text.into())))
                                    }
                                    _ => None,
                                })
                            })?;
                            let Some((file, text)) = moved else { return Ok(None) };
                            if let Some(text) = text {
                                new_blobs.push((file.hash, text));
                            }
                            file
                        };
                        edits.insert(delta.path.clone(), Some(file));
                    }
                }
            }
            if edits.is_empty() {
                return Ok(Some(onto));
            }
            let (tree, new) = {
                let mut scratch = Draft::new(draft);
                for (hash, text) in new_blobs {
                    scratch.new.blobs.insert(hash, text);
                }
                let applied = scratch.apply(onto, &edits)?;
                if !applied.collisions.is_empty() {
                    return Ok(None);
                }
                (applied.tree, scratch.new)
            };
            draft.new.blobs.extend(new.blobs);
            draft.new.trees.extend(new.trees);
            return Ok(Some(tree));
        }
        let (tree, new) = {
            let mut scratch = Draft::new(draft);
            let (tree, merged) = merge_trees(&mut scratch, from, yours, onto, &MERGE_OPTIONS)?;
            if !merged.conflicts.is_empty() {
                return Ok(None);
            }
            (tree, scratch.new)
        };
        draft.new.blobs.extend(new.blobs);
        draft.new.trees.extend(new.trees);
        Ok(Some(tree))
    }

    fn fit(&mut self, view: &View, draft: &mut Draft, s: &Submission, onto: Hash) -> Result<Option<Step>> {
        if let Some(cached) = self.fit_cache.get(&(onto, s.id)) {
            return Ok(cached.clone());
        }
        let from = self.basis_of(view, draft, s)?;
        let step = self.merge_clean(view, draft, from, s.tree, onto)?.map(|tree| Step { s: s.clone(), tree, by: self.author_of(s) });
        self.fit_cache.insert((onto, s.id), step.clone());
        Ok(step)
    }

    fn ensure_taken_ids(&mut self, view: &View, s: &Submission) -> Result<()> {
        if !s.taken.is_empty() && !self.taken_ids.contains_key(&s.id) {
            let ids: BTreeSet<i64> = taken::those(view, &s.taken)?.into_iter().map(|t| t.id).collect();
            self.taken_ids.insert(s.id, ids);
        }
        Ok(())
    }

    fn stack(&mut self, view: &View, draft: &mut Draft, line: &[Step], mut set: Vec<Step>, work: &[SubmissionId]) -> Result<Vec<Step>> {
        let mut in_set: HashSet<SubmissionId> = set.iter().map(|step| step.s.id).collect();
        let mut set_taken: Option<HashSet<i64>> = None;
        for id in work {
            let Some(&idx) = self.line_index.get(id) else { continue };
            let Step { s, by, .. } = &line[idx];
            let is_theirs = set.first().is_none_or(|first| first.by.owner == by.owner);
            if !is_theirs {
                continue;
            }
            let misses = self
                .workspace_steps
                .get(&s.workspace)
                .is_some_and(|steps| steps.iter().take_while(|&&before| before < s.id).any(|before| !in_set.contains(before)));
            if misses {
                continue;
            }
            if !s.taken.is_empty() {
                let has_taken_in_set = set_taken.is_some() || set.iter().any(|step| !step.s.taken.is_empty());
                if has_taken_in_set {
                    if set_taken.is_none() {
                        let mut union = HashSet::new();
                        for step in &set {
                            if !step.s.taken.is_empty() {
                                self.ensure_taken_ids(view, &step.s)?;
                                if let Some(ids) = self.taken_ids.get(&step.s.id) {
                                    union.extend(ids.iter().copied());
                                }
                            }
                        }
                        set_taken = Some(union);
                    }
                    self.ensure_taken_ids(view, s)?;
                    let shares = self
                        .taken_ids
                        .get(&s.id)
                        .zip(set_taken.as_ref())
                        .is_some_and(|(mine, used)| mine.iter().any(|id| used.contains(id)));
                    debug_assert_eq!(
                        shares,
                        set.iter().any(|step| taken::share(view, &step.s, s).unwrap_or(false)),
                        "cached taken_ids disagreed with taken::share"
                    );
                    if shares {
                        continue;
                    }
                }
            }
            let onto = set.last().map_or(self.trunk, |last| last.tree);
            if let Some(step) = self.fit(view, draft, s, onto)? {
                in_set.insert(step.s.id);
                if !step.s.taken.is_empty()
                    && let Some(union) = &mut set_taken
                {
                    self.ensure_taken_ids(view, &step.s)?;
                    if let Some(ids) = self.taken_ids.get(&step.s.id) {
                        union.extend(ids.iter().copied());
                    }
                }
                set.push(step);
            }
        }
        Ok(set)
    }

    fn needed(&mut self, draft: &Draft, tree: Hash) -> Result<Vec<Check>> {
        if self.checks.is_empty() || tree == self.trunk {
            return Ok(vec![]);
        }
        if let Some(cached) = self.needed_cache.get(&tree) {
            return Ok(cached.clone());
        }
        let deltas = self.diff(draft, self.trunk, tree)?;
        let checks: Vec<Check> = if deltas.is_empty() {
            vec![]
        } else {
            self.checks
                .iter()
                .filter(|(_, patterns)| patterns.as_ref().is_none_or(|ps| deltas.iter().any(|d| ps.iter().any(|p| p.covers(&d.path)))))
                .map(|(check, _)| check.clone())
                .collect()
        };
        self.needed_cache.insert(tree, checks.clone());
        Ok(checks)
    }

    fn can(&mut self, view: &View, check: &Check, computer: &str) -> Result<Option<bool>> {
        let key = (check.name.clone(), check.run.clone(), computer.to_string());
        if let Some(&cached) = self.can_cache.get(&key) {
            return Ok(cached);
        }
        let can = checking::can(view, check, computer)?;
        self.can_cache.insert(key, can);
        Ok(can)
    }

    fn never_passed(&mut self, view: &View, check: &Check) -> Result<bool> {
        let key = (check.name.clone(), check.run.clone());
        if let Some(&cached) = self.never_passed_cache.get(&key) {
            return Ok(cached);
        }
        let never = checking::never_passed(view, check)?;
        self.never_passed_cache.insert(key, never);
        Ok(never)
    }

    fn can_be_tried(&mut self, view: &View, person: &str, checks: &[Check]) -> Result<When> {
        if checks.is_empty() {
            return Ok(When::Now);
        }
        let there = match self.computers.get(person) {
            Some(there) => there.clone(),
            None => {
                let there = view.project.memory.computers.who_may_run(Some(person));
                self.computers.insert(person.to_string(), there.clone());
                there
            }
        };
        let mut all = When::Now;
        for check in checks {
            let mut first = When::Never;
            for (computer, is_well) in &there {
                let when = if *is_well { When::Now } else { When::Later };
                if when > first && self.can(view, check, computer)? != Some(false) {
                    first = when;
                }
            }
            if first < all && !self.never_passed(view, check)? {
                all = first;
            }
        }
        Ok(all)
    }

    fn is_held(&mut self, view: &View, fails: Option<&Check>, person: &str) -> Result<bool> {
        let Some(check) = fails else { return Ok(false) };
        if let Some(&held) = self.held_cache.get(person) {
            return Ok(held);
        }
        let held = !checking::passes_for(view, check, self.trunk, person)?;
        self.held_cache.insert(person.to_string(), held);
        Ok(held)
    }

    fn has_check_runs(&mut self, view: &View, tree: Hash) -> Result<bool> {
        if let Some(&has) = self.has_runs.get(&tree) {
            return Ok(has);
        }
        let has = view
            .value::<i64>("SELECT 1 FROM check_runs INDEXED BY check_runs_tree WHERE tree = ?1 AND NOT forgotten LIMIT 1", (tree,))?
            .is_some();
        self.has_runs.insert(tree, has);
        Ok(has)
    }

    fn judge_first(&mut self, view: &View, draft: &Draft, tree: Hash, person: &str, work: &[SubmissionId], tried: &[Tried]) -> Result<Verdict> {
        let needs = self.needed(draft, tree)?;
        if needs.is_empty() {
            self.judged_cache.insert((tree, person.to_string(), work.to_vec()), Judged::Passed);
            return Ok(Verdict::Passed);
        }
        if !self.has_check_runs(view, tree)? {
            let mut checks = Vec::with_capacity(needs.len());
            for check in needs {
                if !self.never_passed(view, &check)? {
                    checks.push(check);
                }
            }
            return Ok(if checks.is_empty() {
                self.judged_cache.insert((tree, person.to_string(), work.to_vec()), Judged::Passed);
                Verdict::Passed
            } else {
                let jobs = vec![Wanted::new(tree, checks)];
                self.judged_cache.insert((tree, person.to_string(), work.to_vec()), Judged::Open(jobs.clone()));
                Verdict::Open(jobs)
            });
        }
        let verdict = checking::judge(view, draft, self.trunk, tree, person, work, tried)?;
        let cached = match &verdict {
            Verdict::Passed => Judged::Passed,
            Verdict::Open(jobs) => Judged::Open(jobs.clone()),
            Verdict::Failed(failure) => Judged::Failed { run_id: failure.run.id, doubts: failure.doubts.clone() },
        };
        self.judged_cache.insert((tree, person.to_string(), work.to_vec()), cached);
        Ok(verdict)
    }

    fn has_fewer_multi(&mut self, view: &View, draft: &Draft, tree: Hash) -> Result<bool> {
        if let Some(&has) = self.fewer_multi.get(&tree) {
            return Ok(has);
        }
        let has = !checking::fewer(view, draft, self.trunk, tree, true)?.is_empty();
        self.fewer_multi.insert(tree, has);
        Ok(has)
    }

    fn together(&mut self, view: &View, draft: &Draft, set: &[Step], tried: &[Tried]) -> Result<Together> {
        let tree = set.last().map_or(self.trunk, |last| last.tree);
        let person = set.first().map_or("", |step| &step.by.owner);
        let key = (tree, person.to_string(), ids(set));
        let judged = match self.judged_cache.get(&key) {
            Some(cached) => cached.clone(),
            None => {
                let needs = self.needed(draft, tree)?;
                let judged = if needs.is_empty() {
                    Judged::Passed
                } else if !self.has_check_runs(view, tree)? {
                    let mut checks = Vec::with_capacity(needs.len());
                    for check in needs {
                        if !self.never_passed(view, &check)? {
                            checks.push(check);
                        }
                    }
                    if checks.is_empty() { Judged::Passed } else { Judged::Open(vec![Wanted::new(tree, checks)]) }
                } else {
                    match checking::judge(view, draft, self.trunk, tree, person, &key.2, tried)? {
                        Verdict::Passed => Judged::Passed,
                        Verdict::Open(jobs) => Judged::Open(jobs),
                        Verdict::Failed(failure) => Judged::Failed { run_id: failure.run.id, doubts: failure.doubts },
                    }
                };
                self.judged_cache.insert(key, judged.clone());
                judged
            }
        };
        Ok(match judged {
            Judged::Passed if set.len() > 1 && self.has_fewer_multi(view, draft, tree)? => Together::Failed { run_id: None, doubts: vec![] },
            Judged::Passed => Together::Open(vec![]),
            Judged::Open(jobs) => Together::Open(by(set, jobs)),
            Judged::Failed { run_id, doubts } => Together::Failed { run_id: Some(run_id), doubts },
        })
    }
}

/// First each one for itself: does it fit on trunk, and what do the checks say? Then whatever has
/// passed together lands, and all who are left get a plan that brings as much as possible to trunk.
fn look(view: &View, draft: &mut Draft, head: &Change, running: &[Wanted]) -> Result<Next> {
    let trunk = head.tree;
    let (mut repair, mut fails) = (None, None);
    if let Some((check, run)) = checking::red(view, trunk)? {
        match checking::repair(view, &check)? {
            None => return Ok(Next::Do(Act::AskForRepair(check, Box::new(run)))),
            Some((task, open)) => (repair, fails) = (open.then_some(TaskId(task)), open.then_some(check)),
        }
    } else if let Some(task) = checking::is_repaired(view, trunk)? {
        return Ok(Next::Do(Act::IsRepaired(TaskId(task))));
    }
    let tried = checking::tried(view)?;
    let open: Vec<Submission> = view.all("WHERE state = 'open' ORDER BY id", ())?;
    let mut cache = LookCache::new(view, trunk, &open)?;
    let mut review_ctx = reviews::ReviewContext::new(view);
    let mut line: Vec<Step> = vec![];
    let mut in_line: HashSet<SubmissionId> = HashSet::new();
    let (mut jobs, mut alone) = (vec![], vec![]);
    // Of each work all steps so far, and whether trunk passes with them. `None` if the last one has to
    // wait, and so do all after it.
    let mut steps: HashMap<WorkspaceId, Option<(Vec<Step>, bool)>> = HashMap::new();
    for s in open {
        let Some((mut own, passed)) = steps.entry(s.workspace).or_insert(Some((vec![], true))).clone() else { continue };
        let (before, onto) = own.last().map_or((None, trunk), |last| (Some(last.s.id), last.tree));
        // Nobody's directory has had the step of somebody else together with this.
        let person = cache.author_of(&s).owner;
        if own.iter().any(|step| step.by.owner != person) {
            steps.insert(s.workspace, None);
            continue;
        }
        let known = cache.fit(view, draft, &s, onto).and_then(|step| {
            own.extend(step.clone());
            step.map(|step| Ok((cache.judge_first(view, draft, step.tree, &person, &ids(&own), &tried)?, step))).transpose()
        });
        let (verdict, step) = match known {
            Ok(Some(known)) => known,
            Ok(None) if before.is_some() => {
                steps.insert(s.workspace, None);
                continue;
            }
            Ok(None) => return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Collided, Reply::default()))),
            // Whatever is wrong with one of them must not stop the others.
            Err(e) if (e.is("missing_object") || e.is("damaged")) && files(view, trunk).is_ok() => {
                return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Failed, reply! { "error": e.message.clone() })));
            }
            Err(e) => return Err(e),
        };
        if matches!(verdict, Verdict::Passed) {
            let fewer = checking::fewer(view, draft, onto, step.tree, false)?;
            if review_ctx.is_new(view, &s, &fewer)? {
                return Ok(Next::Do(Act::Fewer(Box::new(s), fewer)));
            }
        }
        let may_land = review_ctx.approved(view, &s)? && before.is_none_or(|id| in_line.contains(&id));
        steps.insert(s.workspace, Some((own.clone(), matches!(verdict, Verdict::Passed))));
        let held = cache.is_held(view, fails.as_ref(), &person)?;
        match verdict {
            // Maybe it is the fault of the step before.
            Verdict::Failed(_) if !passed => {}
            // Until trunk is repaired, only those who repair it can be told anything. The others
            // stay in line, and maybe it takes what several of them did.
            Verdict::Failed(failure) if !failure.red || repair.is_none() || s.task == repair => {
                if failure.doubts.is_empty() {
                    let detail = why_it_failed(view, draft, &step, trunk, &failure)?;
                    return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Failed, detail)));
                }
                // If trunk itself fails, nobody is to blame, so that comes first.
                let again = by(&own, failure.doubts);
                jobs.extend(again.iter().filter(|job| job.is_trunk).cloned());
                alone.splice(0..0, again);
            }
            Verdict::Passed if may_land && before.is_none() && (line.is_empty() || held) => return Ok(Next::Do(Act::Land(vec![step]))),
            // The newest first: what repairs trunk comes after what broke it.
            Verdict::Open(open) if !may_land || before.is_none() && held => _ = alone.splice(0..0, by(&own, open)),
            _ => {}
        }
        if may_land {
            in_line.insert(step.s.id);
            line.push(step);
        }
    }
    cache.index_line(&line);

    // Computers only run the work of their own person, and some can't run every check. So each one goes together with
    // the first of the same person whose work can be tried with theirs, and just as soon.
    let mut groups: Vec<(When, &str, Vec<Check>, Vec<SubmissionId>)> = vec![];
    'line: for step in &line {
        let needs = cache.needed(draft, step.tree)?;
        let when = cache.can_be_tried(view, &step.by.owner, &needs)?;
        for (.., checks, group) in groups.iter_mut().filter(|group| (group.0, group.1) == (when, &*step.by.owner)) {
            if needs.iter().all(|check| checks.contains(check)) {
                group.push(step.s.id);
                continue 'line;
            }
            let all: Vec<Check> = checks.iter().chain(needs.iter().filter(|check| !checks.contains(check))).cloned().collect();
            if cache.can_be_tried(view, &step.by.owner, &all)? == when {
                *checks = all;
                group.push(step.s.id);
                continue 'line;
            }
        }
        groups.push((when, &step.by.owner, needs, vec![step.s.id]));
    }
    // What no computer can say anything about now takes no place from the others.
    groups.sort_by_key(|(when, ..)| Reverse(*when));
    // Those who can't all be right. If trunk fails itself, maybe it takes all of them to repair it.
    let is_suspect = |run: &&Tried| !run.passed && repair.is_none() && run.left.iter().any(|id| in_line.contains(id));
    let mut failed: Vec<Vec<SubmissionId>> = vec![];
    let mut suspect_counts: HashMap<SubmissionId, i64> = HashMap::new();
    for run in tried.iter().filter(is_suspect) {
        failed.push(run.left.clone());
        let mut seen = HashSet::with_capacity(run.left.len());
        for &id in &run.left {
            if seen.insert(id) {
                *suspect_counts.entry(id).or_default() += 1;
            }
        }
    }
    // Whoever has waited longest decides who goes next. Each time that somebody was in something that
    // failed, that is as if five others had come before them.
    let times = |id: &SubmissionId| suspect_counts.get(id).copied().unwrap_or(0);
    failed.sort_by_key(Vec::len);
    for some in std::mem::take(&mut failed) {
        if !has_failed(&failed, &some) {
            failed.push(some);
        }
    }
    // A run of some of those who failed together only has to tell who of them is wrong. So it goes on also when trunk
    // moves, and nobody waits for it. Whoever is left of them has to be tested on trunk as it is now.
    let rules = view.project.policy();
    let is_asked = |run: &Wanted| run.checks.iter().all(|check| rules.checks.contains(check));
    let tells = |run: &&Wanted| is_asked(run) && !has_failed(&failed, &run.work) && failed.iter().any(|some| run.work.iter().all(|id| some.contains(id)));
    for run in running.iter().filter(tells) {
        let own: Vec<Step> = line.iter().filter(|step| run.work.contains(&step.s.id)).cloned().collect();
        jobs.extend(by(&own, vec![run.clone()]));
        groups.iter_mut().for_each(|(.., group)| group.retain(|id| !run.work.contains(id)));
    }
    // What runs goes on, unless a part of it has failed by now.
    let goes_on = |work: &Vec<SubmissionId>| work.len() == 1 || !has_failed(&failed, work);
    let running: Vec<Vec<SubmissionId>> = running.iter().map(|run| run.work.iter().filter(|id| in_line.contains(id)).copied().collect()).filter(goes_on).collect();
    // Whoever lands makes the others begin again, except those on top of them, so whatever takes longer than the rest
    // would never end. So nobody lands before the run of somebody is over who has waited longer, if it can say something.
    let can_say: HashSet<SubmissionId> = groups.iter().filter(|(when, ..)| *when == When::Now).flat_map(|(.., group)| group.iter().copied()).collect();
    let waits = |set: &[Step]| {
        let set = ids(set);
        running.iter().filter(|work| !work.starts_with(&set)).flatten().filter(|id| can_say.contains(id)).any(|id| set.iter().all(|other| id < other))
    };
    let there = view.project.memory.computers.who_may_run(None);
    let is_well = |on: &String| there.iter().any(|(computer, is_well)| computer == on && *is_well);
    let mut passed = vec![];
    for run in tried.iter().filter(|run| run.passed) {
        let set = cache.stack(view, draft, &line, vec![], &run.left)?;
        match cache.together(view, draft, &set, &tried)? {
            Together::Failed { run_id, .. } if run_id.is_none_or(|id| id == run.id) => return Ok(Next::Do(Act::IsWorse(run.id))),
            // On a computer that is new here, trunk has to pass as well. All wait for that, unless it has trouble.
            Together::Open(open) if !set.is_empty() && !waits(&set) && open.iter().all(|job| job.is_trunk && job.on.as_ref().is_some_and(is_well)) => {
                passed.push((ids(&set).into_iter().min(), open.is_empty(), set));
                jobs.extend(open);
            }
            _ => {}
        }
    }
    if let Some((_, true, set)) = passed.iter().min_by_key(|(oldest, ..)| *oldest) {
        return Ok(Next::Do(Act::Land(set.clone())));
    }

    for (_, person, _, mut free) in groups.iter().cloned() {
        free.sort_by_key(|id| id.0 + 5 * times(id));
        let mut runs: Vec<_> = running.iter().filter(|work| work.iter().any(|id| free.contains(id))).collect();
        runs.sort();
        let (mut set, mut runs) = (vec![], runs.into_iter());
        loop {
            let suspects = |id: &SubmissionId| failed.iter().find(|some| some.contains(id));
            let (onto, work): (Vec<Step>, Vec<SubmissionId>) = match (runs.next(), free.first().map(suspects)) {
                (Some(work), _) => (vec![], work.clone()),
                (None, None) => break,
                // Half of those who failed together tells the most.
                (None, Some(Some(some))) => (vec![], free.iter().filter(|id| some.contains(id)).take(some.len().div_ceil(2)).copied().collect()),
                // If work fails at the moment, more of these would only fail together.
                (None, Some(None)) => (set.clone(), free.iter().filter(|id| suspects(id).is_none()).take(if failed.is_empty() { usize::MAX } else { 3 }).copied().collect()),
            };
            let next = cache.stack(view, draft, &line, onto, &work)?;
            match cache.together(view, draft, &next, &tried)? {
                Together::Open(open) if open.is_empty() && !next.is_empty() && passed.is_empty() && !waits(&next) => return Ok(Next::Do(Act::Land(next))),
                Together::Open(open) => jobs.extend(open),
                Together::Failed { doubts, .. } => {
                    jobs.extend(by(&next, doubts));
                    if cache.is_held(view, fails.as_ref(), person)? {
                        break;
                    }
                    if next.len() > 1 {
                        failed.insert(0, ids(&next));
                        continue;
                    }
                }
            }
            free.retain(|id| !work.contains(id));
            // What comes next goes on top of what will most likely pass, and beside what won't.
            if ids(&next).starts_with(&ids(&set)) && next.iter().all(|step| suspects(&step.s.id).is_none()) {
                set = next;
            }
        }
    }
    jobs.extend(alone);
    if jobs.is_empty() {
        jobs.extend(checking::untested(view, trunk)?);
    }
    Ok(Next::Find(jobs))
}

/// What has something in it that failed says nothing more.
fn has_failed(failed: &[Vec<SubmissionId>], set: &[SubmissionId]) -> bool {
    failed.iter().any(|some| some.iter().all(|id| set.contains(id)))
}

fn ids(set: &[Step]) -> Vec<SubmissionId> {
    set.iter().map(|step| step.s.id).collect()
}

/// The same with whose work is in it, or needs to know it about trunk.
fn by(set: &[Step], jobs: Vec<Wanted>) -> Vec<Wanted> {
    jobs.into_iter().map(|job| Wanted { authors: in_all(set), work: if job.is_trunk { vec![] } else { ids(set) }, ..job }).collect()
}

/// When a computer that is there can say what comes out.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum When {
    Never,
    /// Once nothing is wrong with it any more.
    Later,
    Now,
}

/// When somebody can say what these checks make of this person's work.
fn can_be_tried(view: &View, person: &str, checks: &[Check]) -> Result<When> {
    let (there, mut all) = (view.project.memory.computers.who_may_run(Some(person)), When::Now);
    for check in checks {
        let mut first = When::Never;
        for (computer, is_well) in &there {
            let when = if *is_well { When::Now } else { When::Later };
            if when > first && checking::can(view, check, computer)? != Some(false) {
                first = when;
            }
        }
        if first < all && !checking::never_passed(view, check)? {
            all = first;
        }
    }
    Ok(all)
}

/// Whoever has put its files together: who handed it in, or the last reviewer whose repair became a part of it.
/// Their directory has had all of it, so nothing runs on a computer that wasn't there already, with fewer walls.
/// Anybody can write any name into a commit, so what came by Git is the owner's.
fn author(view: &View, s: &Submission) -> Result<Author> {
    if s.detail.contains_key("origin") {
        return Ok(OWNER);
    }
    let sql = "SELECT name, owner, computer FROM agents WHERE name = ifnull((SELECT agent FROM workspaces WHERE review = ?1 AND joined ORDER BY id DESC LIMIT 1), ?2)";
    let who = view.row::<(String, String, String)>(sql, (s.id, &s.agent))?;
    Ok(who.map_or(OWNER, |(name, owner, computer)| Author { name, computer: format!("{owner} {computer}"), owner }))
}

fn in_all(line: &[Step]) -> Vec<Author> {
    line.iter().map(|step| step.by.clone()).collect::<BTreeSet<_>>().into_iter().collect()
}

/// `None` if it collides. Used by tests to cross-check `LookCache::fit`.
#[cfg(test)]
fn fit(view: &View, draft: &mut Draft, s: &Submission, onto: Hash) -> Result<Option<Step>> {
    let from = taken::basis_of(view, draft, s, s.base_tree)?;
    let (tree, merged) = merging::merge(view, draft, &view.workspace(s.workspace)?, from, s.tree, onto)?;
    merged.conflicts.is_empty().then(|| Ok(Step { s: s.clone(), tree, by: author(view, s)? })).transpose()
}

fn why_it_failed(view: &View, draft: &Draft, step: &Step, trunk: Hash, failure: &Failure) -> Result<Reply> {
    let others: Vec<Change> = if step.tree == step.s.tree { vec![] } else { view.all("WHERE id > ?1 ORDER BY id DESC LIMIT 5", (step.s.base,))? };
    let merged_with = others.iter().map(|c| Ok(format!("{} {}: {}", c.id, called::author(view, &c.agent, &c.detail)?, c.summary))).collect::<Result<Vec<_>>>()?;
    Ok(checking::explain(view, failure, &step.s.agent)?.and(checking::results(view, draft, trunk, step.tree)?).and(reply! { "merged_with": merged_with, "tested": step.tree }))
}

/// Does what a plan says. `false` if something it relied on is different by now: then nothing.
fn perform(tx: &Tx, basis: &Basis, act: Act) -> Result<bool> {
    let head = &basis.0;
    let holds = |s: &Submission| -> Result<bool> {
        let now = tx.submission(s.id)?;
        Ok(now.state == Landing::Open && (now.tree, now.workspace) == (s.tree, s.workspace))
    };
    if !still_holds(tx, basis)? {
        return Ok(false);
    }
    match act {
        Act::AskForRepair(check, run) => checking::ask_for_repair(tx, &check, &run)?,
        Act::IsWorse(run) => _ = tx.run("UPDATE check_runs SET worse = 1 WHERE id = ?1", (run,))?,
        Act::IsRepaired(task) => {
            let text = format!("Trunk passes the check again, so {task} is done. What you have edited for it is still yours to land.");
            work::tell_those_on(tx, task, "", &text)?;
            tasks::finish(tx, task, "", &format!("Trunk passes the check since {}.", head.id))?;
        }
        Act::GiveBack(s, state, detail) => {
            if !holds(&s)? {
                return Ok(false);
            }
            give_back(tx, &s, state, detail)?;
        }
        Act::Fewer(mut s, fewer) => {
            if !holds(&s)? {
                return Ok(false);
            }
            if reviews::is_repaired(tx, &s)? {
                let text = format!("{}. A reviewer has repaired something in it, and nobody says yes to tests that they may have turned off themselves.", some(&fewer, 3));
                give_back(tx, &s, Landing::Changes, reply! { "text": text })?;
            } else {
                reviews::note_fewer(tx, &mut s, &fewer)?;
            }
        }
        Act::Land(steps) => {
            let mut review_ctx = reviews::ReviewContext::new(tx);
            for step in &steps {
                if !holds(&step.s)? || !review_ctx.approved(tx, &step.s)? {
                    return Ok(false);
                }
            }
            let Some(last) = steps.last() else { return Ok(false) };
            let results = checking::results(tx, &**tx, head.tree, last.tree)?;
            for step in &steps {
                let mut detail = results.clone();
                if step.s.id != last.s.id {
                    // Only the last snapshot was measured.
                    detail.0.shift_remove("numbers");
                }
                let s = tx.submission(step.s.id)?;
                let change = put_on_trunk(tx, &s, step.tree, detail)?;
                // Its numbers and its copy elsewhere come right after it, so it isn't closed before that.
                tx.project.memory.is_asked();
                let landed = format!("{} landed as {}: {}.", s.id, change.id, short(&s.summary, 80).trim_end_matches('.'));
                let lines: Vec<String> = [landed].into_iter().chain(reviews::words(tx, s.id)?).chain(but(tx)?).collect();
                talk::update(tx, &[&s.agent], s.id, &lines.join("\n"), s.task)?;
            }
        }
    }
    Ok(true)
}

// --- The thread ---

/// Before a disk that was full is tried again.
const FULL: Duration = Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 5_000 });
const LANDING: &str = "landing";

/// As long as it is there, something may be on its way onto trunk. It goes also when a merge panics, or the hub would never
/// sleep again.
struct Lands<'a>(&'a AtomicBool);

impl Lands<'_> {
    fn begin(lands: &AtomicBool) -> Lands<'_> {
        lands.store(true, Ordering::Relaxed);
        Lands(lands)
    }
}

impl Drop for Lands<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Project {
    /// Brings work onto trunk until `stop` says so, and whoever makes it do that should ring
    /// [`Topic::Landing`] too, or until there is nothing to do and nobody has asked for the project for a while.
    /// It needs a thread of its own. If it fails, start it again: everything that counts is in the database.
    pub fn run_line(&self, stop: &dyn Fn() -> bool) -> Result<()> {
        let clock = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        loop {
            // Before it looks whether to stop, or it would miss that ring and wait for a minute.
            let since = self.memory.bell.now();
            if stop() {
                return Ok(());
            }
            let shared = {
                let _lands = Lands::begin(&self.memory.lands);
                self.share_out()
            };
            let wait = match shared {
                // Nothing can be written, so nothing can land, and nobody can be told.
                Err(error) if error.is("disk_full") => {
                    self.went(LANDING, &Err(error));
                    FULL
                }
                wait => {
                    self.went(LANDING, &Ok(()));
                    if !self.memory.computers.is_busy() {
                        self.went(FINDING, &Ok(()));
                    }
                    wait?
                }
            };
            if self.memory.computers.is_idle() && self.memory.is_quiet(QUIET) {
                // What is still in line may wait for somebody who will be gone by then.
                let waits = self.read(|view| view.value::<i64>("SELECT 1 FROM submissions WHERE state = 'open' LIMIT 1", ()))?.is_some();
                *self.memory.look_again.lock() = self.memory.presence.next_leaves().filter(|_| waits).map(|left| Instant::now() + left + Duration::from_secs(1));
                return Ok(());
            }
            clock.block_on(self.memory.bell.wait(&[Topic::Landing], since, (Instant::now() + wait).into()));
        }
    }

    /// One step of it: what is certain is done, and the rest is for the computers to find out. Says when
    /// to look again.
    fn share_out(&self) -> Result<Duration> {
        let wanted = advance(self)?;
        let there = self.memory.computers.there();
        let (trunk, standing) = self.read(|view| Ok((view.head()?.id, Standing::new(view, &wanted, &there)?)))?;
        let wait = self.memory.computers.share(trunk, &wanted, &standing);
        self.memory.bell.ring([Topic::Checks]);
        Ok(wait)
    }

    /// Whether the hub itself has no room to write anything down.
    pub fn is_full(&self) -> bool {
        [LANDING, FINDING].iter().any(|what| self.memory.failing.lock().get(what).is_some_and(|(_, why)| why.is("disk_full")))
    }
}

#[cfg(test)]
mod replay;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{Caller, Hub};
    use knujia_core::computer::Here;
    use knujia_core::objects::EMPTY_TREE;

    /// Between looking and doing others go on, for a millisecond or so. No storm meets that often
    /// enough to rely on it.
    #[test]
    fn a_plan_that_no_longer_holds_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        let basis = (project.read(|view| view.head()).unwrap(), project.policy());
        let other = Hash::of(b"other");
        let begin = |tx: &Tx| {
            let id = import(tx, "ann", *EMPTY_TREE, *EMPTY_TREE, "One", "-", Map::new())?;
            Ok::<_, knujia_core::Error>(Step { s: tx.submission(id)?, tree: *EMPTY_TREE, by: OWNER })
        };
        let set = |sql: &'static str| move |tx: &Tx, step: &Step| tx.run(sql, (step.s.id,)).map(drop);
        let taken_back = set("UPDATE submissions SET state = 'withdrawn' WHERE id = ?1");
        let repaired = move |tx: &Tx, step: &Step| tx.run("UPDATE submissions SET tree = ?2 WHERE id = ?1", (step.s.id, other)).map(drop);
        let faster = |tx: &Tx, _: &Step| tx.add_change(Change { summary: "Faster".into(), ..Change::new(ChangeKind::Land, *EMPTY_TREE) }).map(drop);
        // Whoever takes a task takes its steps along.
        let taken_over = |tx: &Tx, step: &Step| {
            let mut w = work::blank(tx, "ben")?;
            work::open(tx, &mut w)?;
            tx.run("UPDATE submissions SET workspace = ?2 WHERE id = ?1", (step.s.id, w.id)).map(drop)
        };
        let nothing = |_: &Tx, _: &Step| Ok(());
        let changes: [(&str, bool, &dyn Fn(&Tx, &Step) -> Result<()>); 5] = [("nothing", true, &nothing), ("taken back", false, &taken_back), ("taken over", false, &taken_over), ("repaired", false, &repaired), ("trunk", false, &faster)];
        for (what, holds, change) in changes {
            for land in [true, false] {
                let undone: Result<()> = project.write(|tx| {
                    let step = begin(tx)?;
                    change(tx, &step)?;
                    let act = if land { Act::Land(vec![step]) } else { Act::GiveBack(Box::new(step.s), Landing::Failed, Reply::default()) };
                    assert_eq!(perform(tx, &basis, act)?, holds, "{what}, {land}");
                    Err(err!("undone", "The next one begins where this one did."))
                });
                assert!(undone.unwrap_err().is("undone"), "{what}, {land}");
            }
        }
        // New rules came, whatever they say. By those of now, it still lacks a review.
        for (rules, wanted) in [(serde_json::json!({ "checks": [{ "name": "new", "run": "true" }] }), 0), (serde_json::json!({ "checks": [], "approvals": 1 }), 1)] {
            project.set_policy(project.policy().with(rules.as_object().unwrap()).unwrap()).unwrap();
            let now = (basis.0.clone(), project.policy());
            for basis in [&basis, &now].into_iter().take(1 + wanted) {
                assert!(!project.write(|tx| { let step = begin(tx)?; perform(tx, basis, Act::Land(vec![step])) }).unwrap(), "{rules}");
            }
        }
    }

    #[test]
    fn a_merge_that_panics_keeps_no_hub_awake() {
        let lands = AtomicBool::new(false);
        let merge = std::panic::catch_unwind(|| {
            let _lands = Lands::begin(&lands);
            assert!(!lands.load(Ordering::Relaxed), "it breaks here, because it has begun");
        });
        assert!(merge.is_err() && !lands.load(Ordering::Relaxed));
    }

    /// Generates a multi-function Rust module so 3-way merges exercise real line and syntax merging.
    fn rust_module(mod_idx: usize, funcs: usize, tweaks: &[(usize, &str)]) -> Vec<u8> {
        let mut s = format!("//! Module {mod_idx}: realistic Rust workload for landing queue tests.\n\n");
        s.push_str(&format!("pub struct State{mod_idx} {{\n    pub count: usize,\n    pub tag: &'static str,\n}}\n\n"));
        for f in 0..funcs {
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
            let hash = draft.put_blob(bytes.as_slice());
            edits.insert((*path).to_string(), Some(FileRef { kind: Kind::File, hash }));
        }
        let tree = draft.apply(base, &edits)?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        Ok(tree)
    }

    fn listed_hub_project() -> (tempfile::TempDir, Hub, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::open(dir.path()).unwrap();
        hub.people.home("pat").unwrap();
        let project = hub.begin("pat", "busy").unwrap();
        let place = hub.people.projects_of("pat").unwrap().pop().unwrap();
        hub.people
            .write(|db| {
                db.execute("INSERT INTO people (name, at) VALUES ('eva', 1)", ())?;
                db.execute("INSERT INTO members (project, person, at) VALUES (?1, 'eva', 2)", (place.id,))?;
                Ok(())
            })
            .unwrap();
        (dir, hub, project)
    }

    fn insert_run(tx: &Tx, tree: Hash, check: &Check, computer: &str, passed: bool, work: &[SubmissionId], at: i64) {
        let ids: Vec<i64> = work.iter().map(|id| id.0).collect();
        tx.run(
            "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, ran, computer, work)
             VALUES (?1, ?2, ?3, ?4, '', 500, 0, ?5, 42, ?6, ?7)",
            (tree, &check.name, &check.run, passed, at, computer, Json(ids)),
        )
        .unwrap();
    }

    struct BusyQueue {
        _dir: tempfile::TempDir,
        _hub: Hub,
        project: Arc<Project>,
        _asking: Vec<crate::computers::Asking>,
        head: Change,
        running: Vec<Wanted>,
        open_ids: Vec<SubmissionId>,
        shared_taken_pair: (SubmissionId, SubmissionId),
        multi_step_pair: (SubmissionId, SubmissionId),
    }

    /// Builds a realistic busy team project: 20 open submissions touching multi-function Rust files
    /// on an older base (forcing 3-way merges), 50 online agents, 2 computers, 3 checks, mixed
    /// passing/failing/bisecting group check runs, reviews + approvals, and shared/disjoint `taken`.
    fn build_busy_queue() -> BusyQueue {
        let (dir, hub, project) = listed_hub_project();
        let checks = vec![
            Check::new("test", "cargo test"),
            Check { paths: vec!["src".into()], ..Check::new("lint", "cargo clippy") },
            Check { paths: vec!["docs".into()], ..Check::new("docs", "mdbook test") },
        ];
        project.set_policy(Policy { checks: checks.clone(), approvals: 1, mirror: None }).unwrap();

        // 50 online agents across 2 people and 2 models.
        for i in 0..40 {
            let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
            let comp = if i % 2 == 0 { "mac" } else { "linux" };
            let c = Caller { name: format!("bot_{i:02}"), owner: "pat".into(), model: model.into(), computer: comp.into(), session: format!("sess_p_{i}"), person: false };
            project.meet(&c, true).unwrap();
        }
        for i in 0..10 {
            let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
            let c = Caller { name: format!("guest_{i:02}"), owner: "eva".into(), model: model.into(), computer: "box".into(), session: format!("sess_e_{i}"), person: false };
            project.meet(&c, true).unwrap();
        }

        // Two online computers belonging to pat ("pat mac" and "pat linux").
        let ask = |computer: &str| {
            let p = project.clone();
            let here = Here { computer: computer.into(), system: "Mac".into(), places: 4, jobs: vec![], ..Here::default() };
            project.memory.asks_for_work("pat", here, Box::new(move || Ok(p.clone()))).unwrap()
        };
        let asking = vec![ask("mac"), ask("linux")];

        let (head, open_ids, shared_taken_pair, multi_step_pair) = project
            .write(|tx| {
                // C2: initial codebase with 20 Rust modules + shared.rs + docs/.
                let mut base_files: Vec<(String, Vec<u8>)> = (0..20).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, 16, &[]))).collect();
                base_files.push(("src/shared.rs".into(), rust_module(99, 32, &[])));
                base_files.push(("docs/guide.md".into(), b"# Guide\n\nInitial docs.\n".to_vec()));
                let refs: Vec<(&str, Vec<u8>)> = base_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let c2_tree = put_tree(tx, *EMPTY_TREE, &refs)?;
                let c2 = tx.add_change(Change { summary: "Seed codebase".into(), ..Change::new(ChangeKind::Land, c2_tree) })?;

                // C3 (trunk): edits function 0 in every module and in src/shared.rs, forcing 3-way merges.
                let mut trunk_edits: Vec<(String, Vec<u8>)> = (0..20)
                    .map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, 16, &[(0, "x.wrapping_add(y).wrapping_add(1000)")])))
                    .collect();
                trunk_edits.push(("src/shared.rs".into(), rust_module(99, 32, &[(0, "x.wrapping_add(999)")])));
                let refs: Vec<(&str, Vec<u8>)> = trunk_edits.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let c3_tree = put_tree(tx, c2_tree, &refs)?;
                let head = tx.add_change(Change { summary: "Trunk refactor".into(), ..Change::new(ChangeKind::Land, c3_tree) })?;

                // All 3 checks have passed on trunk on both computers.
                for check in &checks {
                    insert_run(tx, head.tree, check, "pat mac", true, &[], head.at);
                    insert_run(tx, head.tree, check, "pat linux", true, &[], head.at);
                }

                // Create taken rows (including a split parent -> two leaves) to exercise taken::share.
                let mut pw = work::blank(tx, "pat")?;
                work::open(tx, &mut pw)?;
                let t_root = taken::new(tx, pw.id, [c2_tree, c2_tree], None)?;
                let t_parent = Taken { id: t_root, work: pw.id, base_tree: c2_tree, tree: c2_tree, landed: None, part_of: None, origin: None };
                let t_leaf_a = taken::new(tx, pw.id, [c2_tree, c2_tree], Some(&t_parent))?;
                let t_leaf_b = taken::new(tx, pw.id, [c2_tree, c2_tree], Some(&t_parent))?;
                let t_other_1 = taken::new(tx, pw.id, [c2_tree, c2_tree], None)?;
                let t_other_2 = taken::new(tx, pw.id, [c2_tree, c2_tree], None)?;

                let mut open_ids = Vec::with_capacity(20);
                let mut multi_ws: Option<(WorkspaceId, Hash)> = None;

                // 18 approved pat submissions (0..18), 1 unapproved guest submission (18), 1 unapproved weaker pat submission (19).
                for i in 0..20usize {
                    let is_guest = i == 18;
                    let is_weaker = i == 19;
                    let is_second_step = i == 17;
                    let agent = if is_guest { "guest_00".to_string() } else if is_second_step { "bot_16".to_string() } else { format!("bot_{i:02}") };
                    let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
                    let path = format!("src/mod_{i:02}.rs");
                    let edit_body = format!("x.wrapping_mul({}).wrapping_add(y)", i + 3);
                    let shared_fn = 2 + 2 * i;
                    let shared_body = format!("x.wrapping_add(y).wrapping_add({})", i + 10);
                    let doc_path = format!("docs/section_{i}.md");

                    let (ws_id, base_tree, tree) = if let Some((w_id, prev_tree)) = multi_ws.filter(|_| is_second_step) {
                        let next_tree = put_tree(tx, prev_tree, &[(&path, rust_module(i, 16, &[(4, &edit_body)]))])?;
                        tx.run("UPDATE workspaces SET tree = ?2 WHERE id = ?1", (w_id, next_tree))?;
                        (w_id, prev_tree, next_tree)
                    } else {
                        let mut files_to_put = vec![(path.as_str(), rust_module(i, 16, &[(4, &edit_body)]))];
                        if i < 12 {
                            files_to_put.push(("src/shared.rs", rust_module(99, 32, &[(shared_fn, &shared_body)])));
                        }
                        if i == 14 || i == 15 {
                            files_to_put.push((doc_path.as_str(), format!("# Section {i}\n\nDetails.\n").into_bytes()));
                        }
                        let tree = put_tree(tx, c2_tree, &files_to_put)?;
                        let mut w = Workspace { base: c2.id, base_tree: c2_tree, tree, ..work::blank(tx, &agent)? };
                        work::open(tx, &mut w)?;
                        if i == 16 {
                            multi_ws = Some((w.id, tree));
                        }
                        (w.id, c2_tree, tree)
                    };

                    // Taken entries: i==4 has t_root (expands to t_leaf_a & t_leaf_b), i==5 has t_leaf_a (shares with i==4!),
                    // i==6 has t_other_1, i==7 has t_other_2 (disjoint!).
                    let taken_list = match i {
                        4 => vec![t_root],
                        5 => vec![t_leaf_a],
                        6 => vec![t_other_1],
                        7 => vec![t_other_2],
                        13 => vec![t_leaf_b],
                        _ => vec![],
                    };
                    let mut detail = Map::new();
                    if is_weaker {
                        detail.insert(reviews::WEAKER.into(), serde_json::json!(["removed a test"]));
                    }
                    if i == 2 {
                        detail.insert(reviews::WRITERS.into(), serde_json::json!(["bot_39"]));
                    }
                    if i == 3 {
                        detail.insert(reviews::ADDED.into(), serde_json::json!([{ "by": "bot_38", "edits": ["src/mod_03.rs"] }]));
                    }
                    let more = i == 16;
                    let sid = SubmissionId(tx.insert(
                        "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?4, ?7, 'because', '', '[]', ?8, ?9, 'open', ?10, ?11, ?11)",
                        rusqlite::params![ws_id, agent, model, tree, c2.id, base_tree, format!("Work {i}"), Json(taken_list), more, Json(detail), head.at + 1 + i as i64],
                    )?);
                    if !is_guest && !is_weaker {
                        let reviewer = if i % 2 == 0 { "bot_37" } else { "bot_36" };
                        let r_model = if i % 2 == 0 { "gpt-6.3-astra" } else { "claude-opus-5-6" };
                        tx.run(
                            "INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, ?2, ?3, 'approve', 'lgtm', '[]', ?4)",
                            (sid, reviewer, r_model, head.at + 100),
                        )?;
                    }
                    open_ids.push(sid);
                }

                // Stack helper to materialize realistic group snapshots in check_runs.
                let stack_ids = |tx: &Tx, subset: &[SubmissionId]| -> Result<Hash> {
                    let mut draft = Draft::new(&**tx);
                    let mut tree = head.tree;
                    for &id in subset {
                        let s = tx.submission(id)?;
                        let step = fit(tx, &mut draft, &s, tree)?.expect("bench submissions merge cleanly");
                        tree = step.tree;
                    }
                    tx.put(&tx.pack(draft.new)?)?;
                    Ok(tree)
                };

                // Failing combined runs forcing multi-level bisection:
                // big = [0..12 without 5], mid = [2..8 without 5], small = [2, 3, 4].
                // Note: open_ids[4] and open_ids[5] share a taken leaf, so stack skips open_ids[5] when open_ids[4] is present.
                let big: Vec<SubmissionId> = (0..12).filter(|&i| i != 5).map(|i| open_ids[i]).collect();
                let mid: Vec<SubmissionId> = (2..8).filter(|&i| i != 5).map(|i| open_ids[i]).collect();
                let small: Vec<SubmissionId> = (2..5).map(|i| open_ids[i]).collect();
                let passed_group: Vec<SubmissionId> = vec![open_ids[14], open_ids[15], open_ids[16]];

                let big_tree = stack_ids(tx, &big)?;
                let mid_tree = stack_ids(tx, &mid)?;
                let small_tree = stack_ids(tx, &small)?;
                let passed_tree = stack_ids(tx, &passed_group)?;

                insert_run(tx, big_tree, &checks[0], "pat mac", false, &big, head.at + 200);
                insert_run(tx, mid_tree, &checks[0], "pat mac", false, &mid, head.at + 210);
                insert_run(tx, small_tree, &checks[0], "pat mac", false, &small, head.at + 220);

                // Passed tried run on [14, 15, 16]: Loop 3 evaluates it, but waits because older [5, 12] is running.
                for check in &checks {
                    insert_run(tx, passed_tree, check, "pat mac", true, &passed_group, head.at + 230);
                }

                let shared_pair = (open_ids[4], open_ids[5]);
                let multi_pair = (open_ids[16], open_ids[17]);
                Ok((head, open_ids, shared_pair, multi_pair))
            })
            .unwrap();

        // Mark two jobs as currently running:
        // 1. [open_ids[0], open_ids[1]] — subset of `big` (exercises `tells` bisection continuation).
        // 2. [open_ids[5], open_ids[12]] — older non-suspect run so Loop 3 `waits` holds for [14, 15, 16]
        //    and Loop 4 runs full bisection + stacking.
        let run_bisect = vec![open_ids[0], open_ids[1]];
        let run_older = vec![open_ids[5], open_ids[12]];
        let (run_bisect_tree, run_older_tree) = project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                let mut build = |work: &[SubmissionId]| -> Result<Hash> {
                    let mut tree = head.tree;
                    for &id in work {
                        let s = tx.submission(id)?;
                        tree = fit(tx, &mut draft, &s, tree)?.unwrap().tree;
                    }
                    Ok(tree)
                };
                let t1 = build(&run_bisect)?;
                let t2 = build(&run_older)?;
                tx.put(&tx.pack(draft.new)?)?;
                Ok((t1, t2))
            })
            .unwrap();
        let running = vec![
            Wanted {
                tree: run_bisect_tree,
                checks: vec![checks[0].clone(), checks[1].clone()],
                on: Some("pat mac".into()),
                authors: vec![Author { name: "bot_00".into(), owner: "pat".into(), computer: "pat mac".into() }],
                work: run_bisect,
                is_trunk: false,
            },
            Wanted {
                tree: run_older_tree,
                checks: vec![checks[0].clone(), checks[1].clone()],
                on: Some("pat linux".into()),
                authors: vec![Author { name: "bot_05".into(), owner: "pat".into(), computer: "pat linux".into() }],
                work: run_older,
                is_trunk: false,
            },
        ];

        BusyQueue { _dir: dir, _hub: hub, project, _asking: asking, head, running, open_ids, shared_taken_pair, multi_step_pair }
    }

    #[test]
    fn look_handles_bisection_taken_sharing_multi_step_and_mixed_computers() {
        let q = build_busy_queue();
        let (jobs, packed_empty) = q
            .project
            .read(|view| {
                let mut draft = Draft::new(view);
                let next = look(view, &mut draft, &q.head, &q.running)?;
                let Next::Find(jobs) = next else { panic!("expected Next::Find during active bisection") };
                let packed = view.pack(draft.new)?;
                Ok((jobs, packed.is_empty()))
            })
            .unwrap();

        assert!(!packed_empty, "bisection merges produce new trees");
        assert!(!jobs.is_empty());
        // No job may ever stack two submissions that share a taken leaf.
        let (a, b) = q.shared_taken_pair;
        assert!(
            jobs.iter().all(|j| !(j.work.contains(&a) && j.work.contains(&b))),
            "shared taken pair ({a}, {b}) must never stack together: {jobs:?}"
        );
        // Second step of a multi-step workspace never appears without its first step.
        let (step1, step2) = q.multi_step_pair;
        assert!(
            jobs.iter().all(|j| !j.work.contains(&step2) || j.work.contains(&step1)),
            "second step {step2} cannot stack without {step1}: {jobs:?}"
        );
        // Running bisection half [open_ids[0], open_ids[1]] is kept first (tells who failed in quarter).
        assert_eq!(jobs[0].work, vec![q.open_ids[0], q.open_ids[1]]);
        // Unapproved guest (18) and weaker (19) submissions are never stacked with approved work.
        let unapproved = [q.open_ids[18], q.open_ids[19]];
        assert!(jobs.iter().all(|j| j.work.len() == 1 || unapproved.iter().all(|id| !j.work.contains(id))));
        // Non-suspect work (e.g. open_ids[12]) gets stacked in a batch job.
        assert!(jobs.iter().any(|j| j.work.contains(&q.open_ids[12])), "non-suspect work must be scheduled: {jobs:?}");
        // Determinism: a second look() produces the exact same Wanted list bit-for-bit.
        let jobs2 = q
            .project
            .read(|view| {
                let mut draft = Draft::new(view);
                let Next::Find(jobs) = look(view, &mut draft, &q.head, &q.running)? else { panic!("expected Find") };
                Ok(jobs)
            })
            .unwrap();
        assert_eq!(jobs, jobs2);
    }

    /// Comparable summary of `Next` for differential equivalence assertions.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        Land(Vec<(SubmissionId, Hash, Author)>),
        GiveBack(SubmissionId, Landing, Reply),
        Fewer(SubmissionId, Vec<String>),
        IsWorse(i64),
        AskForRepair(Check, i64),
        IsRepaired(TaskId),
        Find(Vec<Wanted>),
    }

    impl Outcome {
        fn of(next: Next) -> Outcome {
            match next {
                Next::Find(jobs) => Outcome::Find(jobs),
                Next::Do(Act::Land(steps)) => Outcome::Land(steps.into_iter().map(|s| (s.s.id, s.tree, s.by)).collect()),
                Next::Do(Act::GiveBack(s, state, detail)) => Outcome::GiveBack(s.id, state, detail),
                Next::Do(Act::Fewer(s, fewer)) => Outcome::Fewer(s.id, fewer),
                Next::Do(Act::IsWorse(id)) => Outcome::IsWorse(id),
                Next::Do(Act::AskForRepair(check, run)) => Outcome::AskForRepair(check, run.id),
                Next::Do(Act::IsRepaired(task)) => Outcome::IsRepaired(task),
            }
        }
    }

    /// Independent uncached reference implementation of the original `look()` / `stack()` / `together()`.
    fn reference_stack(view: &View, draft: &mut Draft, line: &[Step], mut set: Vec<Step>, work: &[SubmissionId], trunk: Hash) -> Result<Vec<Step>> {
        for Step { s, by, .. } in work.iter().filter_map(|id| line.iter().find(|step| step.s.id == *id)) {
            let misses = |before: &Step| before.s.workspace == s.workspace && before.s.id < s.id && !set.iter().any(|step| step.s.id == before.s.id);
            let is_theirs = set.first().is_none_or(|first| first.by.owner == by.owner);
            if is_theirs && !line.iter().any(misses) && !set.iter().map(|step| taken::share(view, &step.s, s)).collect::<Result<Vec<_>>>()?.contains(&true) {
                set.extend(fit(view, draft, s, set.last().map_or(trunk, |last| last.tree))?);
            }
        }
        Ok(set)
    }

    fn reference_together(view: &View, draft: &mut Draft, trunk: Hash, set: &[Step], tried: &[Tried]) -> Result<Result<Vec<Wanted>, Option<Box<Failure>>>> {
        let tree = set.last().map_or(trunk, |last| last.tree);
        let person = set.first().map_or("", |step| &step.by.owner);
        Ok(match checking::judge(view, draft, trunk, tree, person, &ids(set), tried)? {
            Verdict::Passed if set.len() > 1 && !checking::fewer(view, draft, trunk, tree, true)?.is_empty() => Err(None),
            Verdict::Passed => Ok(vec![]),
            Verdict::Open(jobs) => Ok(by(set, jobs)),
            Verdict::Failed(failure) => Err(Some(failure)),
        })
    }

    fn reference_look(view: &View, draft: &mut Draft, head: &Change, running: &[Wanted]) -> Result<Next> {
        let trunk = head.tree;
        let (mut repair, mut fails) = (None, None);
        if let Some((check, run)) = checking::red(view, trunk)? {
            match checking::repair(view, &check)? {
                None => return Ok(Next::Do(Act::AskForRepair(check, Box::new(run)))),
                Some((task, open)) => (repair, fails) = (open.then_some(TaskId(task)), open.then_some(check)),
            }
        } else if let Some(task) = checking::is_repaired(view, trunk)? {
            return Ok(Next::Do(Act::IsRepaired(TaskId(task))));
        }
        let is_held = |person: &str| fails.as_ref().map_or(Ok(false), |check| Ok::<_, knujia_core::Error>(!checking::passes_for(view, check, trunk, person)?));
        let tried = checking::tried(view)?;
        let mut line: Vec<Step> = vec![];
        let (mut jobs, mut alone) = (vec![], vec![]);
        let mut steps: HashMap<WorkspaceId, Option<(Vec<Step>, bool)>> = HashMap::new();
        for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
            let Some((mut own, passed)) = steps.entry(s.workspace).or_insert(Some((vec![], true))).clone() else { continue };
            let (before, onto) = own.last().map_or((None, trunk), |last| (Some(last.s.id), last.tree));
            let person = author(view, &s)?.owner;
            if own.iter().any(|step| step.by.owner != person) {
                steps.insert(s.workspace, None);
                continue;
            }
            let known = fit(view, draft, &s, onto).and_then(|step| {
                own.extend(step.clone());
                step.map(|step| Ok((checking::judge(view, draft, trunk, step.tree, &person, &ids(&own), &tried)?, step))).transpose()
            });
            let (verdict, step) = match known {
                Ok(Some(known)) => known,
                Ok(None) if before.is_some() => {
                    steps.insert(s.workspace, None);
                    continue;
                }
                Ok(None) => return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Collided, Reply::default()))),
                Err(e) if (e.is("missing_object") || e.is("damaged")) && files(view, trunk).is_ok() => {
                    return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Failed, reply! { "error": e.message.clone() })));
                }
                Err(e) => return Err(e),
            };
            if matches!(verdict, Verdict::Passed) {
                let fewer = checking::fewer(view, draft, onto, step.tree, false)?;
                if reviews::ReviewContext::new(view).is_new(view, &s, &fewer)? {
                    return Ok(Next::Do(Act::Fewer(Box::new(s), fewer)));
                }
            }
            let may_land = reviews::approved(view, &s)? && before.is_none_or(|id| line.iter().any(|step| step.s.id == id));
            steps.insert(s.workspace, Some((own.clone(), matches!(verdict, Verdict::Passed))));
            let held = is_held(&person)?;
            match verdict {
                Verdict::Failed(_) if !passed => {}
                Verdict::Failed(failure) if !failure.red || repair.is_none() || s.task == repair => {
                    if failure.doubts.is_empty() {
                        let detail = why_it_failed(view, draft, &step, trunk, &failure)?;
                        return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Failed, detail)));
                    }
                    let again = by(&own, failure.doubts);
                    jobs.extend(again.iter().filter(|job| job.is_trunk).cloned());
                    alone.splice(0..0, again);
                }
                Verdict::Passed if may_land && before.is_none() && (line.is_empty() || held) => return Ok(Next::Do(Act::Land(vec![step]))),
                Verdict::Open(open) if !may_land || before.is_none() && held => _ = alone.splice(0..0, by(&own, open)),
                _ => {}
            }
            if may_land {
                line.push(step);
            }
        }
        let mut groups: Vec<(When, &str, Vec<Check>, Vec<SubmissionId>)> = vec![];
        'line: for step in &line {
            let needs = checking::needed(view, draft, trunk, step.tree)?;
            let when = can_be_tried(view, &step.by.owner, &needs)?;
            for (.., checks, group) in groups.iter_mut().filter(|group| (group.0, group.1) == (when, &*step.by.owner)) {
                let all: Vec<Check> = checks.iter().chain(needs.iter().filter(|check| !checks.contains(check))).cloned().collect();
                if can_be_tried(view, &step.by.owner, &all)? == when {
                    *checks = all;
                    group.push(step.s.id);
                    continue 'line;
                }
            }
            groups.push((when, &step.by.owner, needs, vec![step.s.id]));
        }
        groups.sort_by_key(|(when, ..)| Reverse(*when));
        let free = ids(&line);
        let is_suspect = |run: &&Tried| !run.passed && repair.is_none() && run.left.iter().any(|id| free.contains(id));
        let mut failed: Vec<Vec<SubmissionId>> = tried.iter().filter(is_suspect).map(|run| run.left.clone()).collect();
        let times = |id: &SubmissionId| tried.iter().filter(is_suspect).filter(|run| run.left.contains(id)).count() as i64;
        failed.sort_by_key(Vec::len);
        for some in std::mem::take(&mut failed) {
            if !has_failed(&failed, &some) {
                failed.push(some);
            }
        }
        let rules = view.project.policy();
        let is_asked = |run: &Wanted| run.checks.iter().all(|check| rules.checks.contains(check));
        let tells = |run: &&Wanted| is_asked(run) && !has_failed(&failed, &run.work) && failed.iter().any(|some| run.work.iter().all(|id| some.contains(id)));
        for run in running.iter().filter(tells) {
            let own: Vec<Step> = line.iter().filter(|step| run.work.contains(&step.s.id)).cloned().collect();
            jobs.extend(by(&own, vec![run.clone()]));
            groups.iter_mut().for_each(|(.., group)| group.retain(|id| !run.work.contains(id)));
        }
        let goes_on = |work: &Vec<SubmissionId>| work.len() == 1 || !has_failed(&failed, work);
        let running: Vec<Vec<SubmissionId>> = running.iter().map(|run| run.work.iter().filter(|id| free.contains(id)).copied().collect()).filter(goes_on).collect();
        let waits = |set: &[Step]| {
            let set = ids(set);
            let can_say = |id: &&SubmissionId| groups.iter().any(|(when, .., group)| *when == When::Now && group.contains(id));
            running.iter().filter(|work| !work.starts_with(&set)).flatten().filter(can_say).any(|id| set.iter().all(|other| id < other))
        };
        let there = view.project.memory.computers.who_may_run(None);
        let is_well = |on: &String| there.iter().any(|(computer, is_well)| computer == on && *is_well);
        let mut passed = vec![];
        for run in tried.iter().filter(|run| run.passed) {
            let set = reference_stack(view, draft, &line, vec![], &run.left, trunk)?;
            match reference_together(view, draft, trunk, &set, &tried)? {
                Err(why) if why.as_ref().is_none_or(|failure| failure.run.id == run.id) => return Ok(Next::Do(Act::IsWorse(run.id))),
                Ok(open) if !set.is_empty() && !waits(&set) && open.iter().all(|job| job.is_trunk && job.on.as_ref().is_some_and(is_well)) => {
                    passed.push((ids(&set).into_iter().min(), open.is_empty(), set));
                    jobs.extend(open);
                }
                _ => {}
            }
        }
        if let Some((_, true, set)) = passed.iter().min_by_key(|(oldest, ..)| *oldest) {
            return Ok(Next::Do(Act::Land(set.clone())));
        }
        for (_, person, _, mut free) in groups.iter().cloned() {
            free.sort_by_key(|id| id.0 + 5 * times(id));
            let mut runs: Vec<_> = running.iter().filter(|work| work.iter().any(|id| free.contains(id))).collect();
            runs.sort();
            let (mut set, mut runs) = (vec![], runs.into_iter());
            loop {
                let suspects = |id: &SubmissionId| failed.iter().find(|some| some.contains(id));
                let (onto, work): (Vec<Step>, Vec<SubmissionId>) = match (runs.next(), free.first().map(suspects)) {
                    (Some(work), _) => (vec![], work.clone()),
                    (None, None) => break,
                    (None, Some(Some(some))) => (vec![], free.iter().filter(|id| some.contains(id)).take(some.len().div_ceil(2)).copied().collect()),
                    (None, Some(None)) => (set.clone(), free.iter().filter(|id| suspects(id).is_none()).take(if failed.is_empty() { usize::MAX } else { 3 }).copied().collect()),
                };
                let next = reference_stack(view, draft, &line, onto, &work, trunk)?;
                match reference_together(view, draft, trunk, &next, &tried)? {
                    Ok(open) if open.is_empty() && !next.is_empty() && passed.is_empty() && !waits(&next) => return Ok(Next::Do(Act::Land(next))),
                    Ok(open) => jobs.extend(open),
                    Err(why) => {
                        jobs.extend(by(&next, why.map_or(vec![], |failure| failure.doubts)));
                        if is_held(person)? {
                            break;
                        }
                        if next.len() > 1 {
                            failed.insert(0, ids(&next));
                            continue;
                        }
                    }
                }
                free.retain(|id| !work.contains(id));
                if ids(&next).starts_with(&ids(&set)) && next.iter().all(|step| suspects(&step.s.id).is_none()) {
                    set = next;
                }
            }
        }
        jobs.extend(alone);
        if jobs.is_empty() {
            jobs.extend(checking::untested(view, trunk)?);
        }
        Ok(Next::Find(jobs))
    }

    #[test]
    fn memoized_look_matches_uncached_reference_on_busy_queue_and_random_scenarios() {
        // 1. Exact equivalence on the full 20-submission busy bisecting queue (with and without `running`).
        let q = build_busy_queue();
        for run_slice in [&q.running[..], &q.running[..1], &[]] {
            let (opt, ref_out) = q
                .project
                .read(|view| {
                    let mut d1 = Draft::new(view);
                    let mut d2 = Draft::new(view);
                    let o1 = Outcome::of(look(view, &mut d1, &q.head, run_slice)?);
                    let o2 = Outcome::of(reference_look(view, &mut d2, &q.head, run_slice)?);
                    // Every tree referenced by `o1` must be readable from `d1`.
                    if let Outcome::Find(jobs) = &o1 {
                        for job in jobs {
                            assert!(files(&d1, job.tree).is_ok(), "job tree {} missing from draft", job.tree.short());
                        }
                    }
                    Ok((o1, o2))
                })
                .unwrap();
            assert_eq!(opt, ref_out, "busy queue mismatch with {} running jobs", run_slice.len());
        }

        // 2. Randomized queue scenarios including deletions, executables, links, conflicts, shared taken,
        //    multi-step submissions, failing runs, and mixed check paths.
        for seed in 1u64..=12 {
            let mut rng = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let mut next_u = |n: usize| -> usize {
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                ((rng >> 33) as usize) % n
            };
            let (_dir, _hub, project) = listed_hub_project();
            let checks = vec![
                Check::new("test", "cargo test"),
                Check { paths: vec!["src".into()], ..Check::new("lint", "cargo clippy") },
            ];
            project.set_policy(Policy { checks: checks.clone(), approvals: (seed % 2) as u32, mirror: None }).unwrap();
            for i in 0..8 {
                let owner = if i < 6 { "pat" } else { "eva" };
                let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
                project.meet(&Caller { name: format!("a{i}"), owner: owner.into(), model: model.into(), computer: "c1".into(), session: format!("s{i}"), person: false }, true).unwrap();
            }
            let p = project.clone();
            let _asking = project.memory.asks_for_work("pat", Here { computer: "c1".into(), system: "Mac".into(), places: 2, ..Here::default() }, Box::new(move || Ok(p.clone()))).unwrap();

            let head = project
                .write(|tx| {
                    let base = put_tree(
                        tx,
                        *EMPTY_TREE,
                        &[
                            ("src/a.rs", rust_module(0, 12, &[])),
                            ("src/b.rs", rust_module(1, 12, &[])),
                            ("src/drop.rs", b"pub fn gone() {}\n".to_vec()),
                            ("README.md", b"# Hello\n\nBody.\n".to_vec()),
                        ],
                    )?;
                    let c2 = tx.add_change(Change { summary: "base".into(), ..Change::new(ChangeKind::Land, base) })?;
                    let c3_tree = put_tree(tx, base, &[("src/a.rs", rust_module(0, 12, &[(0, "x + 50")]))])?;
                    let head = tx.add_change(Change { summary: "trunk".into(), ..Change::new(ChangeKind::Land, c3_tree) })?;
                    insert_run(tx, head.tree, &checks[0], "pat c1", true, &[], head.at);
                    if seed % 3 != 0 {
                        insert_run(tx, head.tree, &checks[1], "pat c1", true, &[], head.at);
                    }
                    let mut pw = work::blank(tx, "pat")?;
                    work::open(tx, &mut pw)?;
                    let t1 = taken::new(tx, pw.id, [base, base], None)?;
                    let t2 = taken::new(tx, pw.id, [base, base], None)?;

                    let mut sub_ids = vec![];
                    for i in 0..7usize {
                        let agent = format!("a{}", i % 6);
                        let mode = next_u(6);
                        let tree = match mode {
                            // Clean edit on src/a.rs or src/b.rs
                            0 | 1 => {
                                let func = 2 + 2 * (i % 5);
                                let path = if mode == 0 { "src/a.rs" } else { "src/b.rs" };
                                let m = if mode == 0 { 0 } else { 1 };
                                put_tree(tx, base, &[(path, rust_module(m, 12, &[(func, &format!("x + {i} + {seed}"))]))])?
                            }
                            // Delete src/drop.rs (exercises merge_trees fallback!)
                            2 => {
                                let mut d = Draft::new(&**tx);
                                let t = d.apply(base, &Edits::from([("src/drop.rs".into(), None)]))?.tree;
                                tx.put(&tx.pack(d.new)?)?;
                                t
                            }
                            // Executable file (exercises Kind::Executable fallback!)
                            3 => {
                                let mut d = Draft::new(&**tx);
                                let h = d.put_blob(format!("#!/bin/sh\necho {i}\n").as_bytes());
                                let t = d.apply(base, &Edits::from([(format!("scripts/run_{i}.sh"), Some(FileRef { kind: Kind::Executable, hash: h }))]))?.tree;
                                tx.put(&tx.pack(d.new)?)?;
                                t
                            }
                            // Conflict with another submission on func 2 of src/b.rs
                            4 => put_tree(tx, base, &[("src/b.rs", rust_module(1, 12, &[(2, &format!("y * {}", i + 9))]))])?,
                            // Non-src file (only triggers `test`, not `lint`)
                            _ => put_tree(tx, base, &[(&format!("notes_{i}.txt"), format!("note {i}\n").into_bytes())])?,
                        };
                        let mut w = Workspace { base: c2.id, base_tree: base, tree, ..work::blank(tx, &agent)? };
                        work::open(tx, &mut w)?;
                        let taken_vec = match next_u(4) { 0 => vec![t1], 1 => vec![t2], _ => vec![] };
                        let sid = SubmissionId(tx.insert(
                            "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                             VALUES (?1, ?2, 'claude-opus-5-6', ?3, ?4, ?5, ?3, 's', 'w', '', '[]', ?6, 0, 'open', '{}', ?7, ?7)",
                            (w.id, agent, tree, c2.id, base, Json(taken_vec), head.at + 1 + i as i64),
                        )?);
                        if next_u(4) != 0 {
                            tx.run("INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'a5', 'gpt-6.3-astra', 'approve', 'ok', '[]', ?2)", (sid, head.at + 50))?;
                        }
                        sub_ids.push(sid);
                    }
                    // Optionally record a failed combined run to trigger bisection.
                    if seed % 2 == 0 && sub_ids.len() >= 4 {
                        let subset = &sub_ids[..4];
                        let mut d = Draft::new(&**tx);
                        let mut t = head.tree;
                        let mut ok_ids = vec![];
                        for &id in subset {
                            let s = tx.submission(id)?;
                            if let Some(step) = fit(tx, &mut d, &s, t)? {
                                t = step.tree;
                                ok_ids.push(id);
                            }
                        }
                        if ok_ids.len() > 1 {
                            tx.put(&tx.pack(d.new)?)?;
                            insert_run(tx, t, &checks[0], "pat c1", false, &ok_ids, head.at + 90);
                        }
                    }
                    Ok(head)
                })
                .unwrap();

            // Run both cold and warm versions to verify `rebased` cache never diverges from `reference_look`.
            for pass in ["cold", "warm"] {
                if pass == "cold" {
                    project.forget_versions();
                }
                let (opt, ref_out) = project
                    .read(|view| {
                        let mut d1 = Draft::new(view);
                        let mut d2 = Draft::new(view);
                        Ok((Outcome::of(look(view, &mut d1, &head, &[])?), Outcome::of(reference_look(view, &mut d2, &head, &[])?)))
                    })
                    .unwrap();
                assert_eq!(opt, ref_out, "seed {seed} ({pass}) diverged from uncached reference_look");
            }
        }
    }

    #[test]
    fn advance_idle_steady_state_returns_same_jobs_when_packed_is_empty() {
        let (_dir, _hub, project) = listed_hub_project();
        let check = Check::new("test", "cargo test");
        project.set_policy(Policy { checks: vec![check.clone()], approvals: 1, mirror: None }).unwrap();
        for i in 0..20 {
            let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
            let c = Caller { name: format!("bot_{i:02}"), owner: "pat".into(), model: model.into(), computer: "mac".into(), session: format!("s{i}"), person: false };
            project.meet(&c, true).unwrap();
        }
        let p = project.clone();
        let _asking = project.memory.asks_for_work("pat", Here { computer: "mac".into(), system: "Mac".into(), places: 2, ..Here::default() }, Box::new(move || Ok(p.clone()))).unwrap();

        let (head, sub_tree, sub_id) = project
            .write(|tx| {
                let base_tree = put_tree(tx, *EMPTY_TREE, &[("src/a.rs", rust_module(0, 16, &[]))])?;
                let head = tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, base_tree) })?;
                insert_run(tx, head.tree, &check, "pat mac", true, &[], head.at);
                // Submission based directly on current trunk (from == trunk -> merge produces zero new objects).
                let tree = put_tree(tx, head.tree, &[("src/a.rs", rust_module(0, 16, &[(4, "x + y + 1")]))])?;
                let mut w = Workspace { base: head.id, base_tree: head.tree, tree, ..work::blank(tx, "bot_00")? };
                work::open(tx, &mut w)?;
                let sid = SubmissionId(tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                     VALUES (?1, 'bot_00', 'claude-opus-5-6', ?2, ?3, ?4, ?2, 'Edit', 'why', '', '[]', '[]', 0, 'open', '{}', ?5, ?5)",
                    (w.id, tree, head.id, head.tree, head.at + 1),
                )?);
                tx.run("INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'bot_01', 'gpt-6.3-astra', 'approve', 'ok', '[]', ?2)", (sid, head.at + 2))?;
                // Also add 5 unapproved open submissions based on current trunk.
                for i in 2..7 {
                    let t = put_tree(tx, head.tree, &[("src/a.rs", rust_module(0, 16, &[(i, "x + 2")]))])?;
                    let mut uw = Workspace { base: head.id, base_tree: head.tree, tree: t, ..work::blank(tx, &format!("bot_{i:02}"))? };
                    work::open(tx, &mut uw)?;
                    tx.insert(
                        "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                         VALUES (?1, ?2, 'claude-opus-5-6', ?3, ?4, ?5, ?3, 'Unapproved', 'why', '', '[]', '[]', 0, 'open', '{}', ?6, ?6)",
                        (uw.id, format!("bot_{i:02}"), t, head.id, head.tree, head.at + 10 + i as i64),
                    )?;
                }
                Ok((head, tree, sid))
            })
            .unwrap();

        let (expected_jobs, is_packed_empty) = project
            .read(|view| {
                let mut draft = Draft::new(view);
                let Next::Find(jobs) = look(view, &mut draft, &head, &[])? else { panic!("expected Find") };
                Ok((jobs, view.pack(draft.new)?.is_empty()))
            })
            .unwrap();
        assert!(is_packed_empty, "steady state with trunk-based submissions must produce an empty Packed");
        assert_eq!(expected_jobs[0].tree, sub_tree);
        assert_eq!(expected_jobs[0].work, vec![sub_id]);

        let before_objects: i64 = project.read(|view| Ok(view.value("SELECT count(*) FROM objects", ())?.unwrap_or(0))).unwrap();
        let actual_jobs = advance(&project).unwrap();
        let after_objects: i64 = project.read(|view| Ok(view.value("SELECT count(*) FROM objects", ())?.unwrap_or(0))).unwrap();
        assert_eq!(actual_jobs, expected_jobs);
        assert_eq!(before_objects, after_objects);
    }

    #[test]
    fn somebody_waits_distinguishes_approved_unapproved_and_own_workspace() {
        let (_dir, _hub, project) = listed_hub_project();
        project.set_policy(Policy { checks: vec![], approvals: 1, mirror: None }).unwrap();
        let a1 = Caller { name: "a1".into(), owner: "pat".into(), model: "claude-opus-5-6".into(), computer: "mac".into(), session: "s1".into(), person: false };
        let a2 = Caller { name: "a2".into(), owner: "pat".into(), model: "gpt-6.3-astra".into(), computer: "mac".into(), session: "s2".into(), person: false };
        project.meet(&a1, true).unwrap();
        project.meet(&a2, true).unwrap();

        let (w1, s2) = project
            .write(|tx| {
                let mut w1 = work::blank(tx, "a1")?;
                work::open(tx, &mut w1)?;
                let mut w2 = work::blank(tx, "a2")?;
                work::open(tx, &mut w2)?;
                let insert = |w: &Workspace, agent: &str| -> Result<SubmissionId> {
                    Ok(SubmissionId(tx.insert(
                        "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                         VALUES (?1, ?2, 'claude-opus-5-6', ?3, 1, ?3, ?3, 's', 'w', '', '[]', '[]', 0, 'open', '{}', 1, 1)",
                        (w.id, agent, *EMPTY_TREE),
                    )?))
                };
                let s1 = insert(&w1, "a1")?;
                let s2 = insert(&w2, "a2")?;
                // Approve s1 (own workspace) only.
                tx.run("INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'a2', 'gpt-6.3-astra', 'approve', 'ok', '[]', 1)", (s1,))?;
                Ok((w1, s2))
            })
            .unwrap();

        assert!(!project.read(|view| somebody_waits(view, &w1)).unwrap(), "unapproved other submission does not make w1 wait");
        project
            .write(|tx| tx.run("INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'a1', 'claude-opus-5-6', 'approve', 'ok', '[]', 1)", (s2,)).map(drop))
            .unwrap();
        assert!(project.read(|view| somebody_waits(view, &w1)).unwrap(), "approved other submission makes w1 wait");
    }

    #[test]
    #[ignore = "Release benchmark: cargo test --release -p knujia-hub --lib bench_landing_look_queue -- --ignored --nocapture"]
    fn bench_landing_look_queue() {
        fn median(mut times: Vec<Duration>) -> Duration {
            times.sort();
            times[times.len() / 2]
        }
        fn time_5(mut f: impl FnMut()) -> (Duration, Vec<Duration>) {
            f(); // warmup
            let mut runs = Vec::with_capacity(5);
            for _ in 0..5 {
                let start = Instant::now();
                f();
                runs.push(start.elapsed());
            }
            (median(runs.clone()), runs)
        }

        // 1. Full landing::look with 20 open submissions, 50 agents, 2 computers, 3 checks, bisecting + stacking.
        let q = build_busy_queue();
        let (look_med, look_runs) = time_5(|| {
            let jobs = q
                .project
                .read(|view| {
                    let mut draft = Draft::new(view);
                    let Next::Find(jobs) = look(view, &mut draft, &q.head, &q.running)? else { panic!("expected Find") };
                    Ok(jobs)
                })
                .unwrap();
            assert!(!jobs.is_empty());
        });
        let (look_cold_med, look_cold_runs) = time_5(|| {
            q.project.forget_versions();
            let jobs = q
                .project
                .read(|view| {
                    let mut draft = Draft::new(view);
                    let Next::Find(jobs) = look(view, &mut draft, &q.head, &q.running)? else { panic!("expected Find") };
                    Ok(jobs)
                })
                .unwrap();
            assert!(!jobs.is_empty());
        });

        // 2. Steady-state landing::advance with packed.is_empty() and jobs already running.
        let (_dir2, _hub2, project2) = listed_hub_project();
        let checks2 = vec![
            Check::new("test", "cargo test"),
            Check { paths: vec!["src".into()], ..Check::new("lint", "cargo clippy") },
            Check { paths: vec!["docs".into()], ..Check::new("docs", "mdbook test") },
        ];
        project2.set_policy(Policy { checks: checks2.clone(), approvals: 1, mirror: None }).unwrap();
        for i in 0..50 {
            let model = if i % 2 == 0 { "claude-opus-5-6" } else { "gpt-6.3-astra" };
            let c = Caller { name: format!("idle_bot_{i:02}"), owner: "pat".into(), model: model.into(), computer: "mac".into(), session: format!("is_{i}"), person: false };
            project2.meet(&c, true).unwrap();
        }
        let p2 = project2.clone();
        let _asking2 = project2.memory.asks_for_work("pat", Here { computer: "mac".into(), system: "Mac".into(), places: 4, ..Here::default() }, Box::new(move || Ok(p2.clone()))).unwrap();
        project2
            .write(|tx| {
                let mut base_files: Vec<(String, Vec<u8>)> = (0..10).map(|i| (format!("src/mod_{i:02}.rs"), rust_module(i, 16, &[]))).collect();
                base_files.push(("docs/guide.md".into(), b"# Guide\n".to_vec()));
                let refs: Vec<(&str, Vec<u8>)> = base_files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
                let base_tree = put_tree(tx, *EMPTY_TREE, &refs)?;
                let head = tx.add_change(Change { summary: "Seed".into(), ..Change::new(ChangeKind::Land, base_tree) })?;
                for check in &checks2 {
                    insert_run(tx, head.tree, check, "pat mac", true, &[], head.at);
                }
                // 1 approved + 19 unapproved submissions all based on current trunk -> packed.is_empty() == true!
                for i in 0..20usize {
                    let path = format!("src/mod_{:02}.rs", i % 10);
                    let tree = put_tree(tx, head.tree, &[(&path, rust_module(i % 10, 16, &[(1 + i % 14, "x + y + 7")]))])?;
                    let agent = format!("idle_bot_{i:02}");
                    let mut w = Workspace { base: head.id, base_tree: head.tree, tree, ..work::blank(tx, &agent)? };
                    work::open(tx, &mut w)?;
                    let sid = SubmissionId(tx.insert(
                        "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, taken, more, state, detail, at, updated)
                         VALUES (?1, ?2, 'claude-opus-5-6', ?3, ?4, ?5, ?3, 'Work', 'why', '', '[]', '[]', 0, 'open', '{}', ?6, ?6)",
                        (w.id, agent, tree, head.id, head.tree, head.at + 1 + i as i64),
                    )?);
                    if i == 0 {
                        tx.run("INSERT INTO reviews (submission, agent, model, verdict, text, repaired, at) VALUES (?1, 'idle_bot_49', 'gpt-6.3-astra', 'approve', 'ok', '[]', ?2)", (sid, head.at + 50))?;
                    }
                }
                Ok(())
            })
            .unwrap();
        // Verify packed is indeed empty before timing.
        let idle_empty = project2
            .read(|view| {
                let head = view.head()?;
                let mut draft = Draft::new(view);
                let _ = look(view, &mut draft, &head, &[])?;
                Ok(view.pack(draft.new)?.is_empty())
            })
            .unwrap();
        assert!(idle_empty, "advance_idle_steady_state must have packed.is_empty()");
        let (adv_med, adv_runs) = time_5(|| {
            let jobs = advance(&project2).unwrap();
            assert!(!jobs.is_empty());
        });

        // 3. reviews::approved vs ReviewContext::approved across 20 open submissions with 50 online agents.
        let open_subs: Vec<Submission> = q.project.read(|view| view.all("WHERE state = 'open' ORDER BY id", ())).unwrap();
        assert_eq!(open_subs.len(), 20);
        let (rev_single_med, rev_single_runs) = time_5(|| {
            q.project
                .read(|view| {
                    let mut count = 0usize;
                    for s in &open_subs {
                        if reviews::approved(view, s)? {
                            count += 1;
                        }
                    }
                    assert_eq!(count, 18);
                    Ok(())
                })
                .unwrap();
        });
        let (rev_ctx_med, rev_ctx_runs) = time_5(|| {
            q.project
                .read(|view| {
                    let mut ctx = reviews::ReviewContext::new(view);
                    let mut count = 0usize;
                    for s in &open_subs {
                        if ctx.approved(view, s)? {
                            count += 1;
                        }
                    }
                    assert_eq!(count, 18);
                    Ok(())
                })
                .unwrap();
        });

        // Also benchmark with approvals=0 and all 20 submissions marked WEAKER (forces team/people lookup).
        let weaker_subs: Vec<Submission> = open_subs
            .iter()
            .cloned()
            .map(|mut s| {
                s.detail.insert(reviews::WEAKER.into(), serde_json::json!(["removed a test"]));
                s
            })
            .collect();
        q.project.set_policy(Policy { checks: q.project.policy().checks.clone(), approvals: 0, mirror: None }).unwrap();
        let (rev_weaker_single_med, rev_weaker_single_runs) = time_5(|| {
            q.project
                .read(|view| {
                    let mut count = 0usize;
                    for s in &weaker_subs {
                        if reviews::approved(view, s)? {
                            count += 1;
                        }
                    }
                    assert_eq!(count, 18);
                    Ok(())
                })
                .unwrap();
        });
        let (rev_weaker_ctx_med, rev_weaker_ctx_runs) = time_5(|| {
            q.project
                .read(|view| {
                    let mut ctx = reviews::ReviewContext::new(view);
                    let mut count = 0usize;
                    for s in &weaker_subs {
                        if ctx.approved(view, s)? {
                            count += 1;
                        }
                    }
                    assert_eq!(count, 18);
                    Ok(())
                })
                .unwrap();
        });

        println!("=== bench_landing_look_queue (median of 5) ===");
        println!("look_20_open_submissions_bisecting (warm):  {:>8.3} ms  (runs: {:?})", look_med.as_secs_f64() * 1000.0, look_runs);
        println!("look_20_open_submissions_bisecting (cold):  {:>8.3} ms  (runs: {:?})", look_cold_med.as_secs_f64() * 1000.0, look_cold_runs);
        println!("advance_idle_steady_state:                  {:>8.3} ms  (runs: {:?})", adv_med.as_secs_f64() * 1000.0, adv_runs);
        println!("reviews_approved_20_submissions (single):   {:>8.3} ms  (runs: {:?})", rev_single_med.as_secs_f64() * 1000.0, rev_single_runs);
        println!("reviews_approved_20_submissions (ctx):      {:>8.3} ms  (runs: {:?})", rev_ctx_med.as_secs_f64() * 1000.0, rev_ctx_runs);
        println!("reviews_approved_20_weaker (single):        {:>8.3} ms  (runs: {:?})", rev_weaker_single_med.as_secs_f64() * 1000.0, rev_weaker_single_runs);
        println!("reviews_approved_20_weaker (ctx):           {:>8.3} ms  (runs: {:?})", rev_weaker_ctx_med.as_secs_f64() * 1000.0, rev_weaker_ctx_runs);
    }
}
