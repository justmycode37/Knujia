//! Work: who is on what, with which edits, and the way back to an earlier state.

use crate::hub::{Caller, Ctx, Found};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::show::version;
use crate::store::Packed;
use crate::{Topic, crew, landing, merging, mind, names, near, reviews, talk, tasks};
use knujia_core::commands::{Save, Start, Undo};
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, diff_trees, find};
use knujia_core::paths::fold_name;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{ago, now};
use knujia_core::{Error, Result, err, fail, reply};
use std::collections::BTreeMap;

/// What somebody is on, in a few words: `T5 Faster saves`
pub fn doing(view: &View, w: &Workspace) -> Result<String> {
    Ok(match (w.review, w.task) {
        (Some(id), _) => format!("the review of {id} {}", short(&view.submission(id)?.summary, 80)),
        (None, Some(id)) => format!("{id} {}", short(&view.task(id)?.title, 80)),
        (None, None) => "edits without a task".into(),
    })
}

/// The active work that an agent's directory follows, if it is on anything.
pub fn current(view: &View, who: &str) -> Result<Option<Workspace>> {
    view.first("WHERE id = (SELECT workspace FROM agents WHERE name = ?1) AND state = 'active'", (who,))
}

/// Work that hasn't begun: the newest trunk, without edits. [`open`] makes it real.
pub fn blank(view: &View, who: &str) -> Result<Workspace> {
    let head = view.head()?;
    Ok(Workspace {
        id: WorkspaceId(0),
        agent: who.into(),
        task: None,
        review: None,
        undoes: None,
        state: WorkState::Active,
        base: head.id,
        base_tree: head.tree,
        tree: head.tree,
        checkpoint: None,
        note: String::new(),
        conflicts: Json::default(),
        at: now(),
        updated: now(),
    })
}

/// Begins work. The directory of its agent stays where it is until [`go_to`].
pub fn open(tx: &Tx, w: &mut Workspace) -> Result<()> {
    w.id = WorkspaceId(tx.insert(
        "INSERT INTO workspaces (agent, task, review, undoes, state, base, base_tree, tree, note, conflicts, at, updated)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        (&w.agent, w.task, w.review, w.undoes, w.base, w.base_tree, w.tree, &w.note, &w.conflicts, w.at),
    )?);
    store(tx, None, w, "", true)
}

/// From now on the directory of its agent follows this work. Edits that belong to nothing yet go
/// along if they fit. Otherwise they wait until this is done, and so they do during a review.
pub fn go_to(tx: &Tx, w: &mut Workspace) -> Result<()> {
    let left = current(tx, &w.agent)?.filter(|now| now.id != w.id && w.review.is_none());
    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
    let Some(loose) = left else { return Ok(()) };
    if !loose.is_loose() {
        return give_back_untouched(tx, &loose, w);
    }
    let (to, from) = (renew(tx, w)?, renew(tx, &loose)?);
    if !tx.put(&to.packed)? || !tx.put(&from.packed)? {
        return Err(err!("damaged", "Parts of {} are gone.", w.id).status(500));
    }
    let mut draft = Draft::new(&**tx);
    let (tree, merged) = merging::merge(tx, &mut draft, &loose, from.w.base_tree, from.w.tree, to.w.tree)?;
    if [&to.merged, &from.merged, &merged].iter().any(|m| !m.conflicts.is_empty()) {
        return Ok(());
    }
    tx.put(&tx.pack(draft.new)?)?;
    close(tx, &loose, WorkState::Closed)?;
    tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (w.id, loose.id))?;
    tx.run("UPDATE taken SET by = ?1 WHERE by = ?2", (w.id, loose.id))?;
    let before = std::mem::replace(w, to.w);
    w.tree = tree;
    w.conflicts.0.extend(from.w.conflicts.0);
    store(tx, Some(&before), w, "", false)
}

/// A task that its agent has only looked at, and leaves for something else, is free for the others.
/// Unless what comes now is a part of it. What was only this agent's idea is over: nobody else could
/// know what it was about.
fn give_back_untouched(tx: &Tx, left: &Workspace, next: &Workspace) -> Result<()> {
    let Some(task) = left.task.map(|id| tx.task(id)).transpose()? else { return Ok(()) };
    let was_handed_in = tx.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 LIMIT 1", (left.id,))?.is_some();
    let is_part = next.task.map(|id| tx.task(id)).transpose()?.is_some_and(|next| next.goal == Some(task.id));
    if left.has_edits() || !left.note.is_empty() || was_handed_in || is_part {
        return Ok(());
    }
    // Not lost: edits that another directory of this agent still brings are loose, and not somebody else's.
    close(tx, left, WorkState::Closed)?;
    if task.priority == 0 { tasks::cancel(tx, &left.agent, &task, "It was left before anything was done.").map(drop) } else { tasks::free(tx, task.id) }
}

/// Writes the new state of work, and a checkpoint to come back to. `by_hand` if somebody wanted it.
pub fn store(tx: &Tx, before: Option<&Workspace>, w: &mut Workspace, note: &str, by_hand: bool) -> Result<()> {
    w.updated = now();
    w.checkpoint = Some(CheckpointId(tx.insert(
        "INSERT INTO checkpoints (workspace, parent, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        (w.id, w.checkpoint, w.base, w.base_tree, w.tree, &w.conflicts, note, by_hand, w.updated),
    )?));
    set(tx, before, w)
}

/// Writes the new state of work, and which files it edits.
fn set(tx: &Tx, before: Option<&Workspace>, w: &Workspace) -> Result<()> {
    tx.run(
        "UPDATE workspaces SET base = ?2, base_tree = ?3, tree = ?4, checkpoint = ?5, note = ?6, conflicts = ?7, updated = ?8 WHERE id = ?1",
        (w.id, w.base, w.base_tree, w.tree, w.checkpoint, &w.note, &w.conflicts, w.updated),
    )?;
    if w.state != WorkState::Active {
        return Ok(());
    }
    let view: &View = tx;
    match before {
        // Usually a few files changed, so only those are looked at.
        Some(old) if old.base_tree == w.base_tree && old.state == WorkState::Active => {
            for d in diff_trees(view, old.tree, w.tree)? {
                let path = tx.path_id(&d.path)?;
                if find(view, w.base_tree, &d.path)? == d.after {
                    tx.run("DELETE FROM edits WHERE path = ?1 AND workspace = ?2", (path, w.id))?;
                } else {
                    tx.run("INSERT OR IGNORE INTO edits (path, workspace) VALUES (?1, ?2)", (path, w.id))?;
                }
            }
        }
        _ => {
            tx.run("DELETE FROM edits WHERE workspace = ?1", (w.id,))?;
            for d in diff_trees(view, w.base_tree, w.tree)? {
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (tx.path_id(&d.path)?, w.id))?;
            }
        }
    }
    Ok(())
}

/// The files that work changes.
pub fn edited(view: &View, w: &Workspace) -> Result<Vec<String>> {
    Ok(diff_trees(view, w.base_tree, w.tree)?.into_iter().map(|d| d.path).collect())
}

/// Ends work. Nothing that was saved in it is deleted.
pub fn close(tx: &Tx, w: &Workspace, state: WorkState) -> Result<()> {
    tx.run("UPDATE workspaces SET state = ?1, updated = ?2 WHERE id = ?3", (state, now(), w.id))?;
    tx.run("DELETE FROM edits WHERE workspace = ?1", (w.id,))?;
    tx.run("UPDATE agents SET workspace = NULL WHERE workspace = ?1", (w.id,))?;
    if state != WorkState::Landed {
        near::over(tx, w.id)?;
    }
    Ok(())
}

/// Gives work back to an agent that was thought to be gone.
pub fn revive(tx: &Tx, w: &mut Workspace) -> Result<()> {
    w.state = WorkState::Active;
    tx.run("UPDATE workspaces SET state = 'active' WHERE id = ?1", (w.id,))?;
    if let Some(task) = w.task {
        tasks::take(tx, task, &w.agent)?;
    }
    let now = current(tx, &w.agent)?;
    if now.as_ref().is_some_and(|now| !now.is_loose()) {
        return Ok(());
    }
    // Nobody chose this, so nothing is mixed: loose edits would land with work they don't belong to.
    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
    if let Some(loose) = now.filter(Workspace::has_edits) {
        let what = w.task.map_or(w.id.to_string(), |task| task.to_string());
        let text = format!("You are on {what} again. What you edited meanwhile ({}) doesn't belong to it, so it waits in {}. You get it back with start when you are done here.", some(edited(tx, &loose)?, 5), loose.id);
        talk::tell(tx, &[&w.agent], &text, None)?;
    }
    Ok(())
}

/// Work that somebody is on and hasn't handed in, or only the first steps of it.
const UNFINISHED: &str = "state = 'active' AND (task IS NOT NULL OR review IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open' AND NOT s.more)";

/// Agents that have gone silent lose their tasks to the others, who go on from their last edits.
pub fn sweep(project: &Project) -> Result<()> {
    let gone = |view: &View| -> Result<Vec<Workspace>> {
        let busy: Vec<Workspace> = view.all(&format!("WHERE {UNFINISHED}"), ())?;
        Ok(busy.into_iter().filter(|w| !view.project.is_here(&w.agent)).collect())
    };
    if project.read(gone)?.is_empty() {
        return Ok(());
    }
    project.write(|tx| {
        gone(tx)?.iter().try_for_each(|w| lose(tx, w))
    })
}

fn lose(tx: &Tx, w: &Workspace) -> Result<()> {
    close(tx, w, WorkState::Lost)?;
    if let Some(task) = w.task {
        tasks::free(tx, task)?;
        tx.event("lost", &w.agent, task, "")?;
    }
    Ok(())
}

/// An agent can't go on, so others get what it was on. What it has handed in goes its way.
pub fn leave(tx: &Tx, who: &str) -> Result<Vec<String>> {
    let all: Vec<Workspace> = tx.all(&format!("WHERE agent = ?1 AND {UNFINISHED}"), (who,))?;
    all.iter().map(|w| lose(tx, w).map(|()| w.task.map_or(w.id.to_string(), |task| task.to_string()))).collect()
}

// --- start ---

enum Next {
    Mine(Workspace),
    /// A person waits for an answer.
    Answer(MessageId),
    Review(SubmissionId),
    Task(Task),
}

pub fn start(ctx: &Ctx, a: &Start) -> Result<Found> {
    let (who, what) = (ctx.who, a.what.as_deref().unwrap_or_default());
    loop {
        // Whoever waits looks again and again, so looking writes nothing. Both in one look: what comes back
        // between two is in neither, and whoever is told to stop doesn't ask again.
        let idle = ctx.project.read(|view| if what.is_empty() && next(view, who, &[])?.is_none() { nothing(view, who, what).map(Some) } else { Ok(None) })?;
        if let Some(idle) = idle {
            return Ok(idle);
        }
        let begun = ctx.try_commit(|tx| {
            let next = match if what.is_empty() { None } else { wanted(tx, who, what)? } {
                // Somebody was quicker than the one whom the hub has started for it, who is here now.
                None if what.is_empty() || crew::is_member(tx, &who.name)? => next(tx, who, &[])?,
                found => found,
            };
            let (mut w, mine) = match next {
                None => return Ok(None),
                Some(Next::Mine(w)) => (w, true),
                Some(Next::Answer(message)) => return crate::answers::hand_over(tx, who, message).map(Some),
                Some(Next::Review(submission)) => (reviews::open(tx, who, submission)?, false),
                Some(Next::Task(task)) => claim(tx, who, &task)?,
            };
            let aside: Option<Workspace> = tx.first(&format!("WHERE {UNFINISHED} AND id = (SELECT workspace FROM agents WHERE name = ?1) AND id <> ?2"), (&who.name, w.id))?;
            let on_its_way: Option<SubmissionId> = tx.value("SELECT max(s.id) FROM submissions s JOIN agents a ON a.workspace = s.workspace WHERE a.name = ?1 AND s.workspace <> ?2 AND s.state = 'open' HAVING count(*) > 0", (&who.name, w.id))?;
            go_to(tx, &mut w)?;
            // Looking up where it was says nothing about how it came there.
            if !mine || !what.is_empty() {
                tx.run("UPDATE agents SET goes_on = ?1 WHERE name = ?2", (what.is_empty(), &who.name))?;
            }
            let mut reply = describe(tx, &w, mine)?;
            if !mine && (!what.is_empty() || w.task.map(|id| tx.task(id)).transpose()?.is_some_and(|task| task.goal().is_some())) {
                reply.put("not_on_trunk", not_on_trunk(tx, false)?);
            }
            // Its files are gone from the directory, and that looks like a loss: one agent did its work
            // twice, the second time in the middle of a review.
            if let Some(aside) = aside.filter(Workspace::has_edits) {
                reply.put("put_aside", format!("{}, with your edits. start restores it after this.", doing(tx, &aside)?));
            } else if let Some(id) = on_its_way {
                reply.put("on_its_way", format!("{id}, in line (not in these files yet; don't redo it)."));
            }
            // All of it is in `came_back`.
            for s in w.task.map_or(Ok(vec![]), |task| landing::came_back(tx, task))? {
                talk::settled(tx, &who.name, s.id)?;
            }
            reply.put("you_were_asked", crate::answers::forgotten(tx, &who.name)?);
            if talk::here(tx)?.iter().any(|name| name != &who.name) && tx.project.team_told.lock().insert(who.name.clone()) {
                reply.put("team_rules", TEAM_RULES);
            }
            Ok(Some(you(who).and(reply)))
        })?;
        match begun {
            Some(reply) => return Ok(reply.into()),
            // Somebody was quicker, so it looks again.
            None if what.is_empty() => {}
            None => return ctx.project.read(|view| nothing(view, who, what)),
        }
    }
}

/// Delivered once on `start` when at least one colleague is active, so solo agents pay zero tokens for it.
const TEAM_RULES: &str = "Team active: save with a note before long/shared edits so others see them; trust news over memory; show instead of asking; land shared interfaces early (land --more); extra work via task; traps to paths via say; editing helpers call start/land themselves.";

/// What follows a landing for an agent that works through open tasks.
pub enum NextWork {
    Work(Reply),
    /// Nothing is left and nobody is working on more; stop without calling `start`.
    Done,
    None,
}

/// What an agent has next, when its work is on the way: the reply of `start`, which it would call
/// anyway. Only if it takes whatever is best: who was told what to do has a person who comes next.
/// It is a step of its own, so whoever disappears before it has taken nothing from the others.
pub fn go_on(ctx: &Ctx) -> Result<NextWork> {
    let who = &ctx.who.name;
    let takes_all = ctx.project.read(|view| view.value::<bool>("SELECT goes_on FROM agents WHERE name = ?1", (who,)))?;
    if takes_all != Some(true) {
        return Ok(NextWork::None);
    }
    let id = if ctx.id.is_empty() { String::new() } else { format!("{}, next", ctx.id) };
    let mut next = start(&Ctx { id: &id, ..*ctx }, &Start { what: None })?.reply;
    // Whoever calls start itself may wait for something.
    let nothing = next.0.remove("nothing");
    next.0.remove("you");
    if let Some(why) = nothing {
        let done = why.as_str() == Some("Nothing is left for you.") && next.get("you_were_asked").is_none();
        return Ok(if done { NextWork::Done } else { NextWork::None });
    }
    if next.get("wish").and_then(serde_json::Value::as_str) == Some("person's own words") {
        next.0.remove("wish");
    }
    if next.get("next").is_none() {
        next.put("next", "Already started; edit directly without calling start.");
    }
    Ok(NextWork::Work(next))
}

/// Agents of one model take each other's names if nobody tells them their own.
fn you(who: &Caller) -> Reply {
    reply! { "you": &who.name }
}

/// What somebody names, or a part of it if it isn't free itself. What nobody knows yet is new.
fn wanted(tx: &Tx, who: &Caller, what: &str) -> Result<Option<Next>> {
    let task = match parse_ref(what) {
        Some(Ref::Submission(id)) => return Ok(Some(Next::Review(id))),
        Some(Ref::Message(id)) => return crate::answers::open(tx, who, id).map(|()| Some(Next::Answer(id))),
        Some(Ref::Task(id)) => tx.task(id)?,
        _ => match tasks::named(tx, what)? {
            Some(task) => task,
            None => tasks::begin(tx, who, what)?,
        },
    };
    let is_free = match task.state {
        TaskState::Open => tasks::unmet(tx, task.id)?.is_empty(),
        TaskState::Taken => task.agent.as_ref() == Some(&who.name),
        // It is over, and [`claim`] says how it went.
        _ => true,
    };
    if is_free { Ok(Some(Next::Task(task))) } else { Ok(tasks::pick(tx, who, &[], Some(task.id))?.map(Next::Task)) }
}

/// What `start` would give an agent.
#[derive(Debug, Default, PartialEq)]
pub struct Waiting {
    /// The task, the submission or the message.
    pub what: String,
    /// It is on it already.
    pub mine: bool,
    /// A person asked for it.
    pub wished: bool,
}

/// Whether there is something for an agent, apart from what others are about to take.
pub fn waiting(view: &View, who: &Caller, taken: &[&str]) -> Result<Option<Waiting>> {
    let Some(next) = next(view, who, taken)? else { return Ok(None) };
    Ok(Some(match next {
        // Whoever was asked still knows what it is about.
        Next::Answer(id) => Waiting { what: id.to_string(), mine: view.message(id)?.agent.as_ref() == Some(&who.name), wished: true },
        Next::Mine(w) => Waiting { what: w.task.map(|id| id.to_string()).unwrap_or_default(), mine: true, wished: false },
        Next::Review(id) => Waiting { what: id.to_string(), ..Waiting::default() },
        Next::Task(task) => Waiting { what: task.id.to_string(), mine: false, wished: task.goal().is_some() },
    }))
}

/// The best next thing for an agent, if there is anything besides `taken`.
fn next(view: &View, who: &Caller, taken: &[&str]) -> Result<Option<Next>> {
    // What it is on now, then what came back from landing, then whatever else it has begun.
    let mine: Option<Workspace> = view.first(
        &format!("WHERE agent = ?1 AND {UNFINISHED}
         ORDER BY id = (SELECT workspace FROM agents WHERE name = ?1) DESC,
           EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state IN ('collided', 'failed', 'changes')) DESC,
           updated DESC LIMIT 1"),
        (&who.name,),
    )?;
    if let Some(w) = mine {
        return Ok(Some(Next::Mine(w)));
    }
    // Edits that belong to nothing. What waits since it went to a review or to its next task comes
    // first, and what is in its directory now if there is nothing else: nobody else would land it.
    let loose = view.all::<Workspace>("WHERE agent = ?1 AND state = 'active'
         AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open')", (&who.name,))?;
    let now = current(view, &who.name)?.map(|now| now.id);
    let (here, waits): (Vec<_>, Vec<_>) = loose.into_iter().filter(|w| w.is_loose() && w.has_edits()).partition(|w| Some(w.id) == now);
    if let Some(w) = waits.into_iter().next() {
        return Ok(Some(Next::Mine(w)));
    }
    if let Some(message) = crate::answers::next(view, who, taken)? {
        return Ok(Some(Next::Answer(message.id)));
    }
    if let Some(submission) = reviews::next(view, who)?.filter(|id| !taken.contains(&&*id.to_string())) {
        return Ok(Some(Next::Review(submission)));
    }
    if let Some(task) = tasks::pick(view, who, taken, None)? {
        return Ok(Some(Next::Task(task)));
    }
    Ok(here.into_iter().next().map(Next::Mine))
}

/// Gives a task to an agent. `true` if it had it already.
pub(crate) fn claim(tx: &Tx, caller: &Caller, task: &Task) -> Result<(Workspace, bool)> {
    if !tasks::may_take(tx, caller, task)? {
        return Err(err!("not_for_you", "{} is for somebody who hasn't built it: another agent, on another model.", task.id).status(403).next("Call start for the next thing."));
    }
    let who = caller.name.as_str();
    let last: Option<Workspace> = tx.first("WHERE task = ?1 ORDER BY id DESC LIMIT 1", (task.id,))?;
    match (task.state, task.agent.as_deref().unwrap_or_default()) {
        (TaskState::Open, _) => {}
        (TaskState::Taken, agent) if agent == who => {
            let own: Option<Workspace> = tx.first("WHERE task = ?1 AND agent = ?2 AND state = 'active' ORDER BY id DESC LIMIT 1", (task.id, who))?;
            return Ok((own.ok_or_else(|| err!("damaged", "{} is taken, but nobody works on it.", task.id).status(500))?, true));
        }
        (state, _) => return Err(err!("task_closed", "{} is {state}: {}", task.id, task.result).status(409).next("Call start for the next one.")),
    }
    // Also without edits, if steps of it are on their way: they come back to whoever is on the task.
    let last = last.filter(|w| matches!(w.state, WorkState::Closed | WorkState::Lost));
    let steps = last.as_ref().map(|w| tx.first::<Submission>("WHERE workspace = ?1 AND state = 'open'", (w.id,))).transpose()?.flatten();
    let left = last.filter(|w| w.has_edits() || steps.is_some());
    let loose = current(tx, who)?.filter(Workspace::is_loose);
    let mut w = match (&left, loose) {
        // Goes on where the last one stopped.
        (Some(left), _) => {
            let mut w = Workspace { id: WorkspaceId(0), agent: who.into(), state: WorkState::Active, checkpoint: None, at: now(), ..left.clone() };
            open(tx, &mut w)?;
            // With the steps of it that are on their way: what is new comes on top of them.
            tx.run("UPDATE submissions SET workspace = ?1 WHERE workspace = ?2 AND state = 'open'", (w.id, left.id))?;
            tx.run("UPDATE taken SET by = ?1 WHERE by = ?2", (w.id, left.id))?;
            w
        }
        // What it has edited already was the beginning of this.
        (None, Some(loose)) => loose,
        (None, None) => {
            let mut w = blank(tx, who)?;
            open(tx, &mut w)?;
            w
        }
    };
    adopt(tx, &mut w, task)?;
    let news = renew(tx, &w)?;
    if news.w.base != w.base && news.merged.conflicts.is_empty() && tx.put(&news.packed)? {
        let before = std::mem::replace(&mut w, news.w);
        store(tx, Some(&before), &mut w, "", true)?;
    }
    if let Some(left) = left.filter(|left| left.state == WorkState::Lost && left.agent != who) {
        let text = format!("You were silent for a long time, so {} \"{}\" went back to the team, and {who} goes on from your last save, {}.", task.id, task.title, left.id);
        talk::tell(tx, &[left.agent], &text, Some(task.id))?;
    }
    Ok((w, false))
}

/// What an agent needs to begin, or to go on after it has lost track.
pub fn describe(view: &View, w: &Workspace, mine: bool) -> Result<Reply> {
    if let Some(submission) = w.review {
        return reviews::describe(view, w, submission);
    }
    let Some(task) = w.task.map(|id| view.task(id)).transpose()? else {
        return Ok(reply! { "edits": edited(view, w)?, "next": "These edits belong to no task yet. Land them, or call start and say what they are for." });
    };
    let edited = edited(view, w)?;
    let about = tasks::about(&task, &edited);
    let earlier: Option<Workspace> = view.first("WHERE task = ?1 AND id < ?2 ORDER BY id DESC LIMIT 1", (task.id, w.id))?;
    let mut reply = tasks::describe(view, &task)?;
    match earlier.filter(|_| !mine && !edited.is_empty()) {
        Some(last) => reply.put("goes_on_from", reply! { "agent": &last.agent, "note": &w.note, "edited": some(&edited, 20) }),
        None => reply.put("so_far", reply! { "note": &w.note, "edited": near::footprint(view, w)?.in_words(8) }),
    }
    reply.put("came_back", landing::outcome(view, w, task.id)?);
    reply = reply.and(mind::diary(view, w)?);
    reply.put("to_settle", w.conflicts.iter().map(Open::line).collect::<Vec<_>>());
    reply.put("known_here", talk::about(view, &about)?);
    reply.put("near", near::around(view, &w.agent, &about)?);
    if !task.wish.is_empty() && tasks::unmet(view, task.id)?.is_empty() && edited.is_empty() {
        let mut free = free(view)?;
        free.retain(|name| *name != w.agent);
        if !free.is_empty() {
            reply.put("free", format!("{} (split work: task --tasks <parts>, with files and interfaces).", some(&free, 5)));
        }
    }
    Ok(reply)
}

/// Agents who are here and have nothing to do.
pub fn free(view: &View) -> Result<Vec<String>> {
    let mut agents = talk::here(view)?;
    let busy: Vec<String> = view.column(&format!("SELECT agent FROM workspaces WHERE {UNFINISHED}"), ())?;
    agents.retain(|name| !busy.contains(name));
    Ok(agents)
}

/// Why there is nothing for somebody, and what may bring something.
fn nothing(view: &View, who: &Caller, what: &str) -> Result<Found> {
    if crew::is_member(view, &who.name)? {
        return Ok(reply! { "nothing": "There is nothing for you now.", "next": "End your turn. You will be woken as soon as there is something." }.into());
    }
    let asked = crate::answers::forgotten(view, &who.name)?;
    let (why, next) = match tasks::named(view, what)? {
        // Whoever names something wants to know at once that it isn't free.
        Some(task) => (tasks::line(view, &task, false)?, "Call start without anything for what is ready."),
        None if tasks::more_may_come(view, who)? => ("Nothing is ready yet.".into(), WAIT),
        None => ("Nothing is left for you.".into(), DONE),
    };
    // Whoever has an answer to give doesn't wait for something else to do.
    let until = if asked.is_empty() && next == WAIT { vec![Topic::Tasks, Topic::Landing, Topic::Inbox(who.name.clone())] } else { vec![] };
    let theirs = if next == DONE { not_on_trunk(view, false)? } else { vec![] };
    Ok(Found { reply: you(who).and(reply! { "nothing": why, "next": next, "not_on_trunk": theirs, "you_were_asked": asked }), until })
}

const WAIT: &str = "Call start again to wait.";
/// Whoever has a person often asks for what is open first, and then has to do what they said.
const DONE: &str = "If your person has just asked for something, do it in your directory and land it. Else stop.";

// --- save ---

/// Work on top of the newest trunk.
struct Renewed {
    w: Workspace,
    merged: Merged,
    packed: Packed,
}

fn renew(view: &View, w: &Workspace) -> Result<Renewed> {
    let head = view.head()?;
    let mut draft = Draft::new(view);
    let (tree, merged) = merging::merge(view, &mut draft, w, w.base_tree, w.tree, head.tree)?;
    let conflicts = merging::unsettled(&draft, tree, &w.conflicts, &merged.conflicts)?;
    let packed = view.pack(draft.new)?;
    Ok(Renewed { w: Workspace { base: head.id, base_tree: head.tree, tree, conflicts: Json(conflicts), ..w.clone() }, merged, packed })
}

/// Brings the newest trunk into work, also where it collides, and says where that is.
pub fn bring_in(tx: &Tx, w: &mut Workspace) -> Result<Vec<Reply>> {
    let news = renew(tx, w)?;
    tx.put(&news.packed)?;
    let collides = merging::describe(tx, &news.merged.conflicts, w.base)?;
    let before = std::mem::replace(w, news.w);
    // Whoever gets to read `collides` knows about the ones without markers too.
    w.conflicts.iter_mut().for_each(|c| c.told = true);
    store(tx, Some(&before), w, "", true)?;
    Ok(collides)
}

/// What a reviewer has repaired in something that has landed is work of its own now.
pub fn loosen(tx: &Tx, w: &Workspace) -> Result<()> {
    tx.run("UPDATE workspaces SET review = NULL WHERE id = ?1", (w.id,))?;
    bring_in(tx, &mut tx.workspace(w.id)?).map(drop)
}

pub fn save(ctx: &Ctx, a: &Save) -> Result<Reply> {
    let who = &ctx.who.name;
    let work_out = |view: &View| {
        let Some(w) = current(view, who)? else { return Ok(None) };
        // A review looks at one certain state, and that shouldn't move. And one conflict inside
        // another is more than anybody can settle.
        let behind = w.review.is_none() && !w.conflicts.iter().any(|c| c.marked) && view.head()?.id != w.base;
        let news = behind.then(|| renew(view, &w)).transpose()?;
        Ok(Some((w, news)))
    };
    ctx.settle(work_out, |tx, plan| {
        let mut reply = Reply::default();
        let mut collides = vec![];
        if current(tx, who)?.as_ref() != plan.as_ref().map(|(w, _)| w) {
            return Ok(None);
        }
        let mut w = match plan {
            None if a.note.is_none() => return Ok(Some(reply! { "next": "You have no edits, and are on no task. Call start." })),
            None => {
                let mut w = blank(tx, who)?;
                open(tx, &mut w)?;
                go_to(tx, &mut w)?;
                w
            }
            Some((mut w, news)) => {
                if let Some(news) = news {
                    if news.w.base != tx.head()?.id || !tx.put(&news.packed)? {
                        return Ok(None);
                    }
                    collides = merging::describe(tx, &news.merged.conflicts, w.base)?;
                    let first = ChangeId(w.base.0 + 1);
                    reply.put("new_on_trunk", if first == news.w.base { first.to_string() } else { format!("{first}..{}", news.w.base) });
                    let before = std::mem::replace(&mut w, news.w);
                    store(tx, Some(&before), &mut w, "", true)?;
                }
                w
            }
        };
        if let Some(note) = &a.note {
            if w.is_loose() {
                // Now it is known what this is, so others can see it.
                let task = tasks::found(tx, ctx.who, &short(note.trim().lines().next().unwrap_or_default(), 80))?;
                adopt(tx, &mut w, &task)?;
                reply.put("task", format!("{} {}", task.id, task.title));
            }
            tx.run("UPDATE workspaces SET note = ?1 WHERE id = ?2", (note, w.id))?;
        }
        // The state is there already. This says that somebody may want to come back to it.
        tx.run("UPDATE checkpoints SET by_hand = 1, note = coalesce(?1, note) WHERE id = ?2", (&a.note, w.checkpoint))?;
        reply.put("saved", w.checkpoint);
        reply.put("collides", collides);
        reply.put("to_settle", w.conflicts.iter().map(Open::line).collect::<Vec<_>>());
        if let Some(note) = &a.note {
            tx.event("saved", who, w.id, note)?;
        }
        Ok(Some(reply))
    })
}

// --- a person's own folder ---

/// A person never brings in trunk. Their folder follows it by itself, with what they have edited on
/// top. Where the two don't merge it stays as it is, until an agent has settled that.
pub fn follow(ctx: &Ctx) -> Result<()> {
    let who = &ctx.who.name;
    let work_out = |view: &View| {
        let Some(w) = current(view, who)?.filter(|w| w.review.is_none() && w.conflicts.is_empty()) else { return Ok(None) };
        if view.head()?.id == w.base {
            return Ok(None);
        }
        let news = renew(view, &w)?;
        Ok(news.merged.conflicts.is_empty().then_some((w, news)))
    };
    // Mostly there is nothing to do, and that has to wait for nobody.
    if ctx.project.read(work_out)?.is_none() {
        return Ok(());
    }
    ctx.project.change(work_out, |tx, plan| {
        let Some((before, news)) = plan else { return Ok(Some(())) };
        if current(tx, who)?.as_ref() != Some(&before) || news.w.base != tx.head()?.id || !tx.put(&news.packed)? {
            return Ok(None);
        }
        let mut w = news.w;
        if w.is_loose() && !w.has_edits() { close(tx, &w, WorkState::Closed)? } else { store(tx, Some(&before), &mut w, "", false)? }
        for path in tx.column::<i64>("SELECT path FROM taken WHERE work = ?1", (w.id,))? {
            tx.run("UPDATE OR REPLACE taken SET path = ?3 WHERE work = ?1 AND path = ?2", (w.id, path, called(tx, path, before.base)?))?;
        }
        Ok(Some(()))
    })
}

/// Edits that nobody brings to trunk: people's in their own folders, and what an agent left that went
/// without landing it and was on no task, which others would get. Whoever works here has to know,
/// because their person may be talking about it. `stuck`: only what keeps a person's folder from
/// getting what lands.
pub fn not_on_trunk(view: &View, stuck: bool) -> Result<Vec<String>> {
    // What went unnoticed for long is hardly what somebody means.
    const LEFT: usize = 3;
    let all: Vec<Workspace> = view.all("WHERE state = 'active' AND task IS NULL AND review IS NULL AND tree <> base_tree ORDER BY id DESC", ())?;
    let (mut lines, mut left) = (vec![], 0);
    for w in &all {
        let (who, person) = (&w.agent, view.is_person(&w.agent)?);
        if !person {
            if stuck || left == LEFT || !is_left(view, w)? {
                continue;
            }
            left += 1;
        }
        let taken = taken_along(view, w.id, WorkspaceId(0))?;
        let edits = near::footprint(view, w)?.in_words_of(5, |path| !taken.contains_key(path));
        let news = renew(view, w)?;
        let collides = person && !news.merged.conflicts.is_empty();
        if edits.is_empty() || !collides && (stuck || !news.w.has_edits()) {
            continue;
        }
        let what = if person { "has edited this in the project's own folder" } else { "stopped before landing this" };
        let then = if collides { "It collides with trunk, so nothing new gets there. Settle that too" } else { "If your person means that, take it along before you edit" };
        lines.push(format!("{who} {what}: {edits}. {then}: undo . --at {who}"));
    }
    Ok(lines)
}

/// Whether nobody will bring these edits to trunk unless somebody takes them along.
fn is_left(view: &View, w: &Workspace) -> Result<bool> {
    Ok(w.is_loose() && (view.is_person(&w.agent)? || view.project.seems_gone(&w.agent) || !view.project.is_here(&w.agent)))
}

/// What others than `me` are bringing to trunk of a person's edits, and who.
fn taken_along(view: &View, work: WorkspaceId, me: WorkspaceId) -> Result<BTreeMap<String, String>> {
    let rows = view.rows(
        "SELECT p.path, b.agent FROM taken t JOIN paths p ON p.id = t.path JOIN workspaces b ON b.id = t.by
         WHERE t.work = ?1 AND t.by <> ?2 AND b.state = 'active'",
        (work, me),
    )?;
    Ok(rows.into_iter().collect())
}

/// Somebody has landed what they had taken along of a person's edits, or decided for what is on trunk
/// when they had both. From now on the person's folder comes from what the person had then. What they
/// took along and left alone is still the person's edit.
pub fn brought(tx: &Tx, by: WorkspaceId, landed: Option<(&Submission, ChangeId)>) -> Result<()> {
    // What was handed in before can't have it.
    let handed = landed.map_or(i64::MAX, |(s, _)| s.id.0);
    let rows: Vec<(WorkspaceId, i64, String, Json<Option<FileRef>>, bool)> =
        tx.rows("SELECT work, p.id, p.path, file, both FROM taken JOIN paths p ON p.id = taken.path WHERE by = ?1 AND handed < ?2 ORDER BY work", (by, handed))?;
    for rows in rows.chunk_by(|a, b| a.0 == b.0) {
        let before = tx.workspace(rows[0].0)?;
        let mut had = Edits::new();
        for (work, id, path, file, both) in rows {
            let touched = |change| tx.value::<i64>("SELECT 1 FROM change_paths WHERE path = ?1 AND change = ?2", (called(tx, *id, before.base)?, change));
            if *both || landed.map(|(_, change)| touched(change)).transpose()?.flatten().is_some() {
                tx.run("DELETE FROM taken WHERE work = ?1 AND path = ?2", (*work, *id))?;
                had.insert(path.clone(), file.0);
            }
        }
        let mut draft = Draft::new(&**tx);
        let base = draft.apply(before.base_tree, &had)?;
        if before.state == WorkState::Active && base.collisions.is_empty() && tx.put(&tx.pack(draft.new)?)? {
            store(tx, Some(&before), &mut Workspace { base_tree: base.tree, ..before.clone() }, "", false)?;
        }
    }
    if landed.is_none_or(|(s, _)| !s.more) {
        tx.run("DELETE FROM taken WHERE by = ?1 AND handed < ?2", (by, handed))?;
    }
    Ok(())
}

/// What a file is called by now, that had the name `path` on the trunk of `since`.
fn called(view: &View, path: i64, since: ChangeId) -> Result<i64> {
    let mut at = (path, since);
    while let Some(moved) = view.row("SELECT path, change FROM change_paths WHERE moved_from = ?1 AND change > ?2 ORDER BY change LIMIT 1", at)? {
        at = moved;
    }
    Ok(at.0)
}

/// A person's folder has never got what their work is now, so it goes back `to` what the folder has.
/// Whoever has taken along something of it meanwhile has got what the folder has, with more of trunk.
pub fn go_back(tx: &Tx, to: &Workspace) -> Result<()> {
    let now = tx.workspace(to.id)?;
    let rows: Vec<(i64, String, Json<Option<FileRef>>)> = tx.rows("SELECT p.id, p.path, file FROM taken t JOIN paths p ON p.id = t.path WHERE work = ?1", (to.id,))?;
    for (id, path, file) in rows {
        if find(&**tx, now.tree, &path)? == file.0 {
            tx.run("UPDATE taken SET file = ?3 WHERE work = ?1 AND path = ?2", (to.id, id, Json(find(&**tx, to.tree, &path)?)))?;
        }
    }
    Ok(())
}

/// From now on this is the work on a task.
pub fn adopt(tx: &Tx, w: &mut Workspace, task: &Task) -> Result<()> {
    w.task = Some(task.id);
    tx.run("UPDATE workspaces SET task = ?1 WHERE id = ?2", (task.id, w.id))?;
    tasks::take(tx, task.id, &w.agent)?;
    tx.event("started", &w.agent, task.id, &task.title)
}

// --- landing ---

/// Work has landed: its workspace is on top of trunk now. What its agent edited after handing it in
/// stays, in the same workspace if the task goes on, and otherwise as loose edits.
pub fn landed(tx: &Tx, submission: &Submission, change: &Change) -> Result<()> {
    mind::wrote(tx, submission, change.id)?;
    near::over(tx, submission.workspace)?;
    brought(tx, submission.workspace, Some((submission, change.id)))?;
    let before = tx.workspace(submission.workspace)?;
    let mut draft = Draft::new(&**tx);
    // Whoever saved meanwhile has a newer trunk than what they handed in. Without it there too, the work
    // of others would count as theirs, and collide with what landed on top of it.
    let [from, to] = submission.as_handed();
    let (handed, _) = merging::merge(tx, &mut draft, &before, from, to, before.base_tree)?;
    let (tree, merged) = merging::merge(tx, &mut draft, &before, handed, before.tree, change.tree)?;
    let conflicts = merging::unsettled(&draft, tree, &before.conflicts, &merged.conflicts)?;
    tx.put(&tx.pack(draft.new)?)?;
    let mut w = Workspace { base: change.id, base_tree: change.tree, tree, conflicts: Json(conflicts), ..before.clone() };
    // Also if nobody is on it any more. For whoever goes on with it, this would be an edit of their own, and
    // come back when others have changed it since.
    if submission.more || before.state != WorkState::Active {
        return store(tx, Some(&before), &mut w, &format!("landed as {}", change.id), true);
    }
    if !w.has_edits() {
        return close(tx, &before, WorkState::Landed);
    }
    // It stays the same work, only without a task: another directory of its agent may hold edits for it.
    // In new work, what both have would be there twice.
    w = Workspace { task: None, review: None, undoes: None, checkpoint: None, note: String::new(), ..w };
    tx.run("UPDATE workspaces SET task = NULL, review = NULL, undoes = NULL WHERE id = ?1", (w.id,))?;
    near::begin_anew(tx, w.id)?;
    store(tx, Some(&before), &mut w, "", true)
}

// --- undo ---

pub fn undo(ctx: &Ctx, a: &Undo) -> Result<Reply> {
    let why = a.why.as_deref().unwrap_or_default();
    let to = match (a.what.as_deref().map(|what| (what, parse_ref(what))), a.at.as_deref()) {
        (None, None) => None,
        (None, Some(_)) => fail!("bad_input", "Say in \"what\" which path it is about. A dot is all of them."),
        (Some((_, Some(Ref::Checkpoint(id)))), None) => Some(id),
        (Some((_, Some(Ref::Change(id)))), None) => return landing::take_back(ctx, id, why),
        (Some((path, _)), at) => return undo_path(ctx, path, at),
    };
    ctx.commit(|tx| {
        // Mostly somebody wants to take back what was done before, by others too.
        let nothing = || err!("nothing_to_undo", "You have no edits to undo.").status(409).next("What has landed goes by its change: undo <change>. show <name> says which change brought it.");
        let before = current(tx, &ctx.who.name)?.ok_or_else(nothing)?;
        let target = match to {
            Some(id) => tx.checkpoint(id)?,
            None => last_save(tx, &before)?.ok_or_else(nothing)?,
        };
        if target.workspace != before.id {
            return Err(err!("not_yours", "{} belongs to other work, {}.", target.id, target.workspace).status(409).next(format!("See it with show {}.", target.workspace)));
        }
        let w = Workspace {
            base: target.base,
            base_tree: target.base_tree,
            tree: target.tree,
            conflicts: target.conflicts.clone(),
            checkpoint: Some(target.id),
            updated: now(),
            ..before.clone()
        };
        set(tx, Some(&before), &w)?;
        // What they had taken along of a person's edits may be gone with it, and then others bring that.
        tx.run("DELETE FROM taken WHERE by = ?1 AND path NOT IN (SELECT path FROM edits WHERE workspace = ?1)", (w.id,))?;
        tx.event("undone", &w.agent, target.id, why)?;
        let saves: Vec<Checkpoint> = tx.all("WHERE workspace = ?1 AND by_hand AND id <> ?2 ORDER BY id DESC LIMIT 5", (w.id, target.id))?;
        let name = |k: &Checkpoint| format!("{} {} ago{}{}", k.id, ago(k.at), if k.note.is_empty() { "" } else { ": " }, short(&k.note, 80));
        Ok(reply! {
            "now_at": name(&target),
            "to_go_forward_again": before.checkpoint.filter(|_| before.tree != w.tree).map(|k| format!("undo {k}")),
            "other_saves": saves.iter().map(name).collect::<Vec<_>>(),
        })
    })
}

/// One file or directory, without touching the rest: as it was before the agent's edits, as it was in
/// some version, or with what somebody else has done to it.
fn undo_path(ctx: &Ctx, path: &str, at: Option<&str>) -> Result<Reply> {
    let who = &ctx.who.name;
    let path = names::in_project(who, path);
    ctx.commit(|tx| {
        let mut w = match current(tx, who)? {
            Some(w) => w,
            None => {
                let mut w = blank(tx, who)?;
                open(tx, &mut w)?;
                go_to(tx, &mut w)?;
                w
            }
        };
        let before = w.clone();
        let from = at.map(|at| version(tx, at)).transpose()?;
        // What is somebody's work brings their edits. Anything else is a state that the path goes to.
        let (mut base, target) = match &from {
            Some(from) => (from.since.unwrap_or(w.tree), from.tree),
            None => (w.tree, w.base_tree),
        };
        let mut draft = Draft::new(&**tx);
        // What nobody else brings to trunk has to get there, and by one alone, or it would be there twice.
        let person = from.as_ref().and_then(|from| from.work).map(|work| tx.workspace(work)).transpose()?;
        let person = person.filter(|w| is_left(tx, w).unwrap_or_default());
        let mut others = BTreeMap::new();
        if let Some(person) = &person {
            others = taken_along(tx, person.id, w.id)?;
            let got: Vec<(String, Json<Option<FileRef>>)> = tx.rows("SELECT p.path, file FROM taken t JOIN paths p ON p.id = t.path WHERE work = ?1 AND by = ?2", (person.id, w.id))?;
            base = draft.apply(base, &got.into_iter().map(|(path, file)| (path, file.0)).collect())?.tree;
        }
        let (edits, rest): (Vec<_>, Vec<_>) = diff_trees(&draft, base, target)?.into_iter().partition(|d| is_at(path, &d.path));
        let (taken, edits): (Vec<_>, Vec<_>) = edits.into_iter().partition(|d| others.contains_key(&d.path));
        let edits: Edits = edits.into_iter().map(|d| (d.path, d.after)).collect();
        if edits.is_empty() {
            if let Some(first) = taken.first() {
                let who = &others[&first.path];
                return Err(err!("taken", "{who} is bringing that to trunk already: {}.", some(taken.iter().map(|d| &d.path), 5)).status(409).next(format!("If you need it for what you do, wait for it, or ask: say --to {who}.")));
            }
            return Err(no_edits(tx, &w, path, at, from.is_some_and(|from| from.since.is_some()))?);
        }
        let theirs = draft.apply(base, &edits)?;
        if let Some(path) = theirs.collisions.first() {
            let alone = draft.apply(*EMPTY_TREE, &Edits::from([(path.clone(), edits[path])]))?.tree;
            let others = rest.into_iter().filter(|d| d.after.is_none()).map(|d| (d.path, d.before)).collect();
            if let Some(other) = draft.apply(alone, &others)?.collisions.first() {
                // As far as both go the same way, and one further.
                let same = path.split('/').zip(other.split('/')).take_while(|(a, b)| a == b).count();
                let both = path.split('/').take(other.split('/').count().min(same + 1)).collect::<Vec<_>>().join("/");
                let at = at.map_or(String::new(), |at| format!(" --at {at}"));
                return Err(err!("in_the_way", "{path} can't come back alone: {other} is in the way.").status(409).next(format!("Undo both: undo {both}{at}.")));
            }
        }
        let (tree, merged) = merging::merge_of(tx, &mut draft, &w, base, w.tree, theirs.tree, at)?;
        w.tree = tree;
        w.conflicts.0 = merging::unsettled(&draft, tree, &before.conflicts, &merged.conflicts)?;
        w.conflicts.iter_mut().for_each(|c| c.told = true);
        if !tx.put(&tx.pack(draft.new)?)? {
            return Err(err!("damaged", "Parts of {} are gone.", w.id).status(500));
        }
        store(tx, Some(&before), &mut w, "", false)?;
        let handed: Option<i64> = tx.value("SELECT max(id) FROM submissions", ())?;
        for (path, file) in &edits {
            let id = tx.path_id(path)?;
            if let Some(person) = &person {
                let now: Option<String> = tx.value("SELECT path FROM paths WHERE id = ?1", (called(tx, id, person.base)?,))?;
                let both = merged.conflicts.iter().map(|c| c.path.trim_end_matches(".yours")).any(|c| c == path || Some(c) == now.as_deref());
                tx.run("INSERT OR REPLACE INTO taken (work, path, by, file, handed, both) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", (person.id, id, w.id, Json(file), handed.unwrap_or(0), both))?;
            } else {
                tx.run("DELETE FROM taken WHERE by = ?1 AND path = ?2", (w.id, id))?;
            }
        }
        Ok(reply! {
            "changed": some(edits.keys(), 10),
            "to_settle": w.conflicts.iter().map(Open::line).collect::<Vec<_>>(),
            "to_go_back": before.checkpoint.map(|k| format!("undo {k}")),
            "next": person.map(|w| format!("Edit it as you like: with your landing, the folder of {} has it your way.", w.agent)),
        })
    })
}

/// Whether a file is what `path` names, or lies below it. Names that differ only by case are the
/// same: whoever undoes `Foo` has renamed it to `foo`.
fn is_at(path: &str, file: &str) -> bool {
    path.is_empty() || fold_name(file).strip_prefix(&*fold_name(path)).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Why `undo` of a path has nothing to do.
fn no_edits(view: &View, w: &Workspace, path: &str, at: Option<&str>, is_work: bool) -> Result<Error> {
    let name = if path.is_empty() { "the project" } else { path };
    let is_known = path.is_empty() || !view.changes_of(path, ChangeId(0), 1)?.is_empty() || find(view, w.tree, path)?.is_some();
    Ok(match at {
        Some(at) if is_work => err!("nothing_to_undo", "{} has changed nothing in {name}.", short(at, 40)),
        Some(at) => err!("nothing_to_undo", "There is no difference in {name} between yours and {}.", short(at, 40)),
        None if is_known => err!("nothing_to_undo", "You have no edits in {name}.").next(format!("To get an older version of it: undo {0} --at <change>. show {0} says which changes there were.", if path.is_empty() { "." } else { path })),
        None => err!("not_found", "\"{}\" can't be undone. It takes a save such as K12, a change such as C12, or a path.", short(name, 60)),
    }
    .status(409))
}

/// The last state that somebody saved on purpose and that is different from now.
fn last_save(view: &View, w: &Workspace) -> Result<Option<Checkpoint>> {
    let mut at = w.checkpoint;
    while let Some(id) = at {
        let k = view.checkpoint(id)?;
        if k.by_hand && k.tree != w.tree {
            return Ok(Some(k));
        }
        at = k.parent;
    }
    Ok(None)
}

/// Tells everyone who is on a task, or was.
pub fn tell_those_on(tx: &Tx, task: TaskId, from: &str, text: &str) -> Result<()> {
    let agents: Vec<String> = tx.column("SELECT DISTINCT agent FROM workspaces WHERE task = ?1 AND state = 'active' AND agent <> ?2", (task, from))?;
    talk::update(tx, &agents, task, text, Some(task))
}
