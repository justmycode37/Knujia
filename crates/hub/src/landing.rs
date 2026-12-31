//! The way to trunk. `land` takes the work at once. If there is nothing left to find out, it is on
//! trunk before the answer. Otherwise it waits in line, and a thread of the hub merges it with
//! what is before it, has it checked, and brings the longest line that passes onto trunk.
//!
//! Everything that counts is in the database, and each step is one transaction that first makes
//! sure of what it relies on. So the hub can stop at any moment and simply begins again.

use crate::checking::{self, Failure, Job, Trouble, Verdict};
use crate::hub::{Ctx, Found};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::{Topic, merging, names, near, proof, reviews, taken, talk, tasks, work};
use knujia_checks::{Slots, Stop};
use knujia_core::commands::{Land, Save, Show};
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::{Draft, diff_trees, files};
use knujia_core::policy::{Check, Policy};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, now, span};
use knujia_core::{Hash, Result, err, fail, reply};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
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
        merging::check_settled(view, &w)?;
        let head = view.head()?;
        let mut draft = Draft::new(view);
        let from = taken::basis(view, &mut draft, &w)?;
        let (tree, merged) = merging::merge(view, &mut draft, &w, from, w.tree, head.tree)?;
        let ready = matches!(checking::judge(view, &draft, head.tree, tree)?, Verdict::Passed) && !somebody_waits(view, &w)? && checking::fewer(view, &draft, head.tree, tree, false)?.is_empty();
        let outdated = near::outdated_calls(view, &w, head.tree)?;
        Ok(Handed { w, tree, merged, outdated, ready, basis: (head, rules), packed: view.pack(draft.new)? })
    };
    let reply = ctx.settle(work_out, |tx, plan| {
        let Handed { mut w, basis, tree, merged, packed, outdated, ready } = plan;
        if work::current(tx, &ctx.who.name)?.as_ref() != Some(&w) || !still_holds(tx, &basis)? || !tx.put(&packed)? {
            return Ok(None);
        }
        if !merged.conflicts.is_empty() {
            if ctx.who.person {
                let files = some(merged.conflicts.iter().map(|c| &c.path), 5);
                return Ok(Some(reply! { "not_landed": format!("Trunk and you changed the same places: {files}."), "next": settle(&w) }));
            }
            let collides = work::bring_in(tx, &mut w)?;
            return Ok(Some(not_landed("Trunk and you changed the same places.", &w).and(reply! { "collides": collides })));
        }
        if w.conflicts.iter().any(|c| !c.told) {
            let reply = not_landed("These are not decided (trunk and you diverged; one version is in your dir).", &w);
            w.conflicts.iter_mut().for_each(|c| c.told = true);
            tx.run("UPDATE workspaces SET conflicts = ?1 WHERE id = ?2", (&w.conflicts, w.id))?;
            return Ok(Some(reply));
        }
        if !outdated.is_empty() {
            // With the newest trunk as its base, landing again goes through.
            work::bring_in(tx, &mut w)?;
            return Ok(Some(reply! {
                "not_landed": "Merges, but what you use changed on trunk.",
                "you_use": outdated,
                "next": "Trunk is in your files; fix callers and land again (or land as-is if fine).",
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
            proof: proof::read(tx, w.tree, &a.proof)?,
        };
        let s = hand_in(tx, &w, &ctx.who.model, words, a.more, Map::new())?;
        // With what a reviewer has repaired in it, it is no longer what was worked out here.
        if !ready || s.tree != w.tree || stands_on(tx, &s)?.is_some() || !reviews::approved(tx, &s)? {
            return waiting(tx, &s).map(Some);
        }
        let change = put_on_trunk(tx, &s, tree, checking::results(tx, basis.0.tree, tree)?)?;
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
        ctx.project.write(|tx| talk::settled(tx, &ctx.who.name, id))?;
    }
    Ok(Found { until: if soon { vec![Topic::Landing] } else { vec![] }, ..reply.into() })
}

/// Whether the checks will have spoken in a moment, going by how long they took the last time.
fn soon(view: &View, s: &Submission) -> Result<bool> {
    if view.project.paused().is_some() || stands_on(view, s)?.is_some() || !reviews::approved(view, s)? || checking::red(view, view.head()?.tree)?.is_some() {
        return Ok(false);
    }
    let took = checking::needed(view, view, s.base_tree, s.tree)?.iter().map(|check| checking::took(view, check)).collect::<Result<Option<Vec<_>>>>()?;
    Ok(took.is_some_and(|ms| ms.iter().sum::<i64>() <= A_MOMENT))
}

const A_MOMENT: Millis = 20_000;

/// What landing alone doesn't tell: that a check says nothing yet.
fn but(view: &View) -> Result<Option<String>> {
    let mut says = vec![];
    for check in &view.project.policy().checks {
        if checking::never_passed(view, check)? {
            says.push(format!("The check \"{}\" says nothing about it: it has never passed on this computer. It runs {}.", check.name, short(&check.run, 200)));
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
    others.iter().try_fold(false, |found, s| Ok(found || reviews::approved(view, s)?))
}

struct Words {
    summary: String,
    why: String,
    ruled_out: String,
    proof: Vec<Value>,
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
fn hand_in(tx: &Tx, w: &Workspace, model: &str, mut words: Words, more: bool, detail: Map<String, Value>) -> Result<Submission> {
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
    let words = Words { summary: summary.into(), why: why.into(), ruled_out: String::new(), proof: vec![] };
    Ok(hand_in(tx, &w, "", words, false, detail)?.id)
}

/// What has to happen before something in line can land.
pub fn gates(view: &View, s: &Submission) -> Result<Vec<String>> {
    let mut gates: Vec<String> = stands_on(view, s)?.map(|before| format!("{before}, which it stands on")).into_iter().collect();
    for check in checking::needed(view, view, s.base_tree, s.tree)? {
        let took = checking::took(view, &check)?.map_or(String::new(), |ms| format!(", which took {} the last time", span(ms)));
        gates.push(format!("the check {}{took}", check.name));
    }
    if !reviews::approved(view, s)? {
        gates.push("a review".into());
    }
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
    let before = ctx.project.looked_at.lock().insert(id, gates.clone());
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

const TAKES: &str = "Takes back ";
const BRINGS: &str = "Brings back ";
/// Who else has asked for the same to be taken back.
const ALSO_WANTED: &str = "also_wanted_by";

fn tell_the_others(tx: &Tx, s: &Submission, text: &str) -> Result<()> {
    let also: Vec<&str> = s.detail.get(ALSO_WANTED).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    talk::update(tx, &also, s.id, text, None)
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
        let back = some(withdraw(tx, s.workspace, id)?.iter().map(|s| s.id), 10);
        tx.event("withdrawn", who, id, why)?;
        let mut w = tx.workspace(s.workspace)?;
        // Whoever pushed it with Git isn't here, and would lose it there too if nobody went on with it.
        let is_pushed = s.detail.contains_key("origin");
        if is_pushed {
            name_task(tx, &mut w, &s)?;
            work::close(tx, &w, WorkState::Lost)?;
        }
        match w.task {
            // It only was there to take something back.
            None => work::close(tx, &w, WorkState::Closed)?,
            Some(task) if is_pushed || w.state != WorkState::Active => tasks::free(tx, task)?,
            Some(_) => {}
        }
        if !is_mine {
            let text = format!("{who} has taken {back} \"{}\" out of the line: {}\nYour edits are as they were.", short(&s.summary, 80), why.trim());
            talk::update(tx, &[&s.agent], id, &text, s.task)?;
        }
        let is_here = work::current(tx, who)?.is_some_and(|now| now.id == w.id);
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
    let is_here = view.project.is_here(&c.agent) && !view.is_person(&c.agent)?;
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
        let ready = matches!(checking::judge(tx, &**tx, head.tree, s.tree)?, Verdict::Passed) && checking::fewer(tx, &**tx, head.tree, s.tree, false)?.is_empty();
        if !ready || !reviews::approved(tx, &s)? {
            return waiting(tx, &s);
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
    let author = tx.agent(&w.agent)?.filter(|a| (!a.person || s.undoes.is_none()) && !s.detail.contains_key("origin"));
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
    let hidden = [ALSO_WANTED, "tested", "origin", "checks", "numbers", MADE_ON, reviews::WEAKER];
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
struct Step {
    s: Submission,
    tree: Hash,
}

/// What comes next.
enum Next {
    /// Something that is certain.
    Do(Act),
    /// What has to be found out first, most urgent first.
    Find(Vec<Job>),
}

enum Act {
    Land(Vec<Step>),
    GiveBack(Box<Submission>, Landing, Reply),
    /// It passes, and ran fewer tests.
    Fewer(Box<Submission>, Vec<String>),
    AskForRepair(Check, Box<CheckRun>),
    /// Whoever did it, nobody else has to any more.
    IsRepaired(TaskId),
}

/// Does everything that is certain by now, and returns what has to be found out next.
fn advance(project: &Project, running: &HashSet<Hash>) -> Result<Vec<Job>> {
    // What only came from Git isn't all of the project yet.
    if project.read(|view| view.value::<i64>("SELECT 1 FROM submissions WHERE state = 'landed' LIMIT 1", ()))?.is_some() {
        checking::find(project)?;
    }
    loop {
        let (basis, packed, next) = project.read(|view| {
            let (basis, mut draft) = ((view.head()?, project.policy()), Draft::new(view));
            let next = look(view, &mut draft, &basis.0, running)?;
            Ok((basis, view.pack(draft.new)?, next))
        })?;
        // Also if somebody was faster, the next look is at what is there then.
        match next {
            Next::Do(act) => _ = project.write(|tx| Ok(tx.put(&packed)? && perform(tx, &basis, act)?))?,
            Next::Find(jobs) if project.write(|tx| tx.put(&packed))? => return Ok(jobs),
            Next::Find(_) => {}
        }
    }
}

/// First each one for itself: does it fit on trunk, and what do the checks say? Then all that fit,
/// one on top of the other.
fn look(view: &View, draft: &mut Draft, head: &Change, running: &HashSet<Hash>) -> Result<Next> {
    let trunk = head.tree;
    let mut repair = None;
    if let Some((check, run)) = checking::red(view, trunk)? {
        match checking::repair(view, &check)? {
            None => return Ok(Next::Do(Act::AskForRepair(check, Box::new(run)))),
            Some((task, open)) => repair = open.then_some(TaskId(task)),
        }
    } else if let Some(task) = checking::is_repaired(view, trunk)? {
        return Ok(Next::Do(Act::IsRepaired(TaskId(task))));
    }
    let mut line: Vec<Step> = vec![];
    let (mut doubts, mut alone) = (vec![], vec![]);
    // Of each work the last step: what it makes of trunk, and whether that passes. `None` if it has to
    // wait, and so do all after it.
    let mut steps: HashMap<WorkspaceId, Option<(SubmissionId, Hash, bool)>> = HashMap::new();
    for s in view.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        let before = match steps.get(&s.workspace) {
            Some(None) => continue,
            before => before.copied().flatten(),
        };
        let (step, verdict) = match on_trunk(view, draft, &s, before.map_or(trunk, |b| b.1), trunk) {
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
            let fewer = checking::fewer(view, draft, before.map_or(trunk, |b| b.1), step.tree, false)?;
            if reviews::is_new(view, &s, &fewer)? {
                return Ok(Next::Do(Act::Fewer(Box::new(s), fewer)));
            }
        }
        let may_land = reviews::approved(view, &s)? && before.is_none_or(|b| line.iter().any(|step| step.s.id == b.0));
        steps.insert(s.workspace, Some((s.id, step.tree, matches!(verdict, Verdict::Passed))));
        match verdict {
            // Maybe it is the fault of the step before.
            Verdict::Failed(_) if before.is_some_and(|b| !b.2) => {}
            // Until trunk is repaired, only those who repair it can be told anything. The others
            // stay in line, and maybe it takes what several of them did.
            Verdict::Failed(failure) if !failure.red || repair.is_none() || s.task == repair => {
                if failure.doubts.is_empty() {
                    let detail = why_it_failed(view, &step, trunk, &failure)?;
                    return Ok(Next::Do(Act::GiveBack(Box::new(s), Landing::Failed, detail)));
                }
                // Mostly it was only the check, so the others go on as if it passes the next time.
                doubts.extend(failure.doubts);
            }
            Verdict::Passed if may_land && before.is_none() && (line.is_empty() || repair.is_some()) => return Ok(Next::Do(Act::Land(vec![step]))),
            // The newest first: what repairs trunk comes after what broke it.
            Verdict::Open(jobs) if !may_land || before.is_none() && repair.is_some() => _ = alone.splice(0..0, jobs),
            _ => {}
        }
        if may_land {
            // If it collides with something before it that may not make it, it has to wait.
            line.extend(match line.last() {
                None => Some(step),
                Some(_) if line.iter().map(|before| taken::share(view, &before.s, &s)).collect::<Result<Vec<_>>>()?.contains(&true) => None,
                Some(last) => fit(view, draft, &s, last.tree)?,
            });
        }
    }
    let verdicts = line.iter().map(|step| checking::judge(view, draft, trunk, step.tree)).collect::<Result<Vec<_>>>()?;
    for last in (0..line.len()).rev().filter(|at| matches!(verdicts[*at], Verdict::Passed)) {
        // Together they may run fewer tests. Only of the first one it is clear that it isn't new, so
        // the others wait until it has landed, also if it is one that may do so.
        if last == 0 || checking::fewer(view, draft, trunk, line[last].tree, true)?.is_empty() {
            line.truncate(last + 1);
            return Ok(Next::Do(Act::Land(line)));
        }
    }
    let mut jobs = doubts;
    jobs.extend(in_line(&line, verdicts, repair.is_some(), running));
    jobs.extend(alone);
    if jobs.is_empty() {
        jobs.extend(checking::untested(view, trunk)?);
    }
    Ok(Next::Find(jobs))
}

/// `None` if it collides.
fn fit(view: &View, draft: &mut Draft, s: &Submission, onto: Hash) -> Result<Option<Step>> {
    let from = taken::basis_of(view, draft, s, s.base_tree)?;
    let (tree, merged) = merging::merge(view, draft, &view.workspace(s.workspace)?, from, s.tree, onto)?;
    Ok(merged.conflicts.is_empty().then(|| Step { s: s.clone(), tree }))
}

/// The same with what the checks say about it.
fn on_trunk(view: &View, draft: &mut Draft, s: &Submission, onto: Hash, trunk: Hash) -> Result<Option<(Step, Verdict)>> {
    let Some(step) = fit(view, draft, s, onto)? else { return Ok(None) };
    let verdict = checking::judge(view, draft, trunk, step.tree)?;
    Ok(Some((step, verdict)))
}

fn why_it_failed(view: &View, step: &Step, trunk: Hash, failure: &Failure) -> Result<Reply> {
    let others: Vec<Change> = if step.tree == step.s.tree { vec![] } else { view.all("WHERE id > ?1 ORDER BY id DESC LIMIT 5", (step.s.base,))? };
    let merged_with = others.iter().map(|c| format!("{} by {}: {}", c.id, c.agent, c.summary)).collect::<Vec<_>>();
    Ok(checking::explain(view, failure, &step.s.agent)?.and(checking::results(view, trunk, step.tree)?).and(reply! { "merged_with": merged_with, "tested": step.tree }))
}

/// What to find out about the line, of which no part has passed yet.
fn in_line(line: &[Step], verdicts: Vec<Verdict>, red: bool, running: &HashSet<Hash>) -> Vec<Job> {
    // The whole line, as that is all of the work at once. But what runs already goes on: otherwise
    // nobody would ever land while others arrive.
    let mut wanted: Vec<usize> = (0..line.len()).filter(|at| running.contains(&line[*at].tree)).chain(line.len().checked_sub(1)).collect();
    if let Some(bad) = verdicts.iter().position(|v| !matches!(v, Verdict::Open(_))).filter(|_| !red) {
        // Somebody in there is to blame. Half of them tell where to go on looking. If trunk itself fails,
        // they would only tell that they don't repair it. Or it was only the check: then all of them
        // land with whatever has them in it and passes.
        wanted.retain(|at| *at > bad || *at + 1 == line.len());
        wanted.insert(0, bad.saturating_sub(1) / 2);
    }
    let jobs = |at: usize| match &verdicts[at] {
        Verdict::Open(jobs) => jobs.clone(),
        Verdict::Failed(failure) => failure.doubts.clone(),
        Verdict::Passed => vec![],
    };
    wanted.into_iter().flat_map(jobs).collect()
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
            for step in &steps {
                if !holds(&step.s)? || !reviews::approved(tx, &step.s)? {
                    return Ok(false);
                }
            }
            let Some(last) = steps.last() else { return Ok(false) };
            let results = checking::results(tx, head.tree, last.tree)?;
            for step in &steps {
                let mut detail = results.clone();
                if step.s.id != last.s.id {
                    // Only the last snapshot was measured.
                    detail.0.shift_remove("numbers");
                }
                let s = tx.submission(step.s.id)?;
                let change = put_on_trunk(tx, &s, step.tree, detail)?;
                let landed = format!("{} landed as {}: {}.", s.id, change.id, short(&s.summary, 80).trim_end_matches('.'));
                let lines: Vec<String> = [landed].into_iter().chain(reviews::words(tx, s.id)?).chain(but(tx)?).collect();
                talk::update(tx, &[&s.agent], s.id, &lines.join("\n"), s.task)?;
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
        // What else somebody wants to know about the same snapshot has its turn afterwards.
        let is_wanted = |tree: &Hash, run: &Run| jobs.iter().any(|job| job.tree == *tree && job.checks.iter().any(|check| run.checks.contains(check)));
        runs.iter().filter(|(tree, run)| !is_wanted(tree, run)).for_each(|(_, run)| run.stop.stop());
        let mut chosen = vec![];
        for job in jobs {
            if !runs.contains_key(&job.tree) && runs.len() < limit {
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
    /// Without slots it runs no checks, and what needs one waits.
    pub fn run_line<'a>(&self, slots: impl Into<Option<&'a Slots>>, stop: &Stop) -> Result<()> {
        let slots = slots.into();
        let clock = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        let runs = Runs::default();
        std::thread::scope(|threads| {
            // Also if this ends in an error or a panic, nobody waits for a check of an hour.
            let end = Ending(&runs);
            let mut settled = None;
            loop {
                // Before it looks whether to stop, or it would miss that ring and wait for a minute.
                let since = self.bell.now();
                if stop.stopped() {
                    break;
                }
                let running = runs.0.lock().keys().copied().collect();
                let jobs = match advance(self, &running) {
                    // Nothing can be written, so nothing can land, and nobody can be told.
                    Err(error) if Trouble::of(&error) == Trouble::Disk => {
                        self.pause_for(Trouble::Disk);
                        vec![]
                    }
                    jobs => jobs?,
                };
                let head = self.read(|view| view.head())?.id;
                if settled.replace(head) != Some(head) {
                    slots.map(|slots| threads.spawn(|| slots.settle(|tree| self.read(|view| Ok(view.was_trunk(tree))).unwrap_or(false))));
                }
                if slots.is_none() && !jobs.is_empty() {
                    self.pause_for(Trouble::Others);
                }
                let pause = self.paused().filter(|wait| !wait.is_zero());
                if pause.is_none() && jobs.is_empty() {
                    // Nobody waits, so nothing is held up.
                    self.pause.lock().take();
                }
                for (job, stop) in runs.choose(jobs, if pause.is_some() { 0 } else { slots.map_or(0, Slots::count) }) {
                    let Some(slots) = slots else { break };
                    let place = Place { project: self, runs: &runs, tree: job.tree };
                    threads.spawn(move || {
                        let _place = place;
                        if let Err(why) = checking::work_off(self, slots, &job, &stop) {
                            self.pause_for(why);
                        }
                    });
                }
                let wait = pause.unwrap_or(Duration::from_secs(60));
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
mod replay;

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::EMPTY_TREE;

    #[test]
    fn the_most_urgent_begins_and_what_nobody_needs_ends() {
        let job = |n: u8| Job { tree: Hash::of(&[n]), checks: vec![Check::new("test", "true")] };
        let runs = Runs::default();
        let begins = |jobs: &[u8], limit| runs.choose(jobs.iter().map(|n| job(*n)).collect(), limit).into_iter().map(|(job, _)| job).collect::<Vec<_>>();
        let stopped = |n| runs.0.lock()[&job(n).tree].stop.stopped();
        assert_eq!(begins(&[1, 2, 3], 2), [job(1), job(2)]);
        assert_eq!(begins(&[3, 2], 2), []);
        assert!(stopped(1) && !stopped(2));
        assert_eq!(begins(&[4, 2], 0), []);
        assert!(!stopped(2));
    }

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
            Ok::<_, knujia_core::Error>(Step { s: tx.submission(id)?, tree: *EMPTY_TREE })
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
}
