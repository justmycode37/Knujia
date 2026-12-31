//! Work: who is on what, with which edits, and the way back to an earlier state.

use crate::hub::{Caller, Ctx, Found};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::store::Packed;
use crate::{Topic, crew, landing, merging, mind, near, reviews, talk, tasks};
use knujia_core::commands::{Save, Start, Undo};
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::{Draft, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{ago, now};
use knujia_core::{Error, Result, err, fail, reply};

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
    let loose = current(tx, &w.agent)?.filter(|now| now.is_loose() && now.id != w.id && w.review.is_none());
    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
    let Some(loose) = loose else { return Ok(()) };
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
    let before = std::mem::replace(w, to.w);
    w.tree = tree;
    w.conflicts.0.extend(from.w.conflicts.0);
    store(tx, Some(&before), w, "", false)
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
        landing::withdraw(tx, w.id)?;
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
        talk::tell(tx, "", &[&w.agent], &text, None)?;
    }
    Ok(())
}

/// Work that somebody is on and hasn't handed in.
const UNFINISHED: &str = "state = 'active' AND (task IS NOT NULL OR review IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open')";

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
    if a.take.is_some() && a.title.is_some() {
        fail!("bad_input", "Use take for something that is there already, or title for something new, not both.");
    }
    let wanted = a.take.is_some() || a.title.is_some();
    if wanted || ctx.project.read(|view| next(view, ctx.who, &[]))?.is_some() {
        let begun = ctx.try_commit(|tx| {
            let next = match (&a.take, &a.title) {
                (Some(what), _) => Some(taken(tx, ctx.who, what)?),
                (None, Some(title)) => Some(Next::Task(tasks::add_one(tx, ctx.who, title, "")?)),
                (None, None) => next(tx, ctx.who, &[])?,
            };
            let (mut w, mine) = match next {
                None => return Ok(None),
                Some(Next::Mine(w)) => (w, true),
                Some(Next::Answer(message)) => return crate::answers::hand_over(tx, ctx.who, message).map(Some),
                Some(Next::Review(submission)) => (reviews::open(tx, ctx.who, submission)?, false),
                Some(Next::Task(task)) => claim(tx, ctx.who, &task)?,
            };
            go_to(tx, &mut w)?;
            let mut reply = describe(tx, &w, mine)?;
            reply.put("you_were_asked", crate::answers::forgotten(tx, &ctx.who.name)?);
            Ok(Some(you(ctx).and(reply)))
        })?;
        if let Some(reply) = begun {
            return Ok(reply.into());
        }
    }
    if ctx.project.read(|view| crew::is_member(view, &ctx.who.name))? {
        return Ok(reply! { "nothing": "There is nothing for you now.", "next": "End your turn. You will be woken as soon as there is something." }.into());
    }
    let mut reply = you(ctx).and(ctx.project.read(nothing)?);
    let all_done = reply.get("in_progress").or(reply.get("waiting")).is_none();
    let asked = ctx.project.read(|view| crate::answers::forgotten(view, &ctx.who.name))?;
    // Whoever has an answer to give doesn't wait for something else to do.
    let until = if asked.is_empty() { vec![Topic::Tasks, Topic::Landing, Topic::Inbox(ctx.who.name.clone())] } else { vec![] };
    reply.put("you_were_asked", asked);
    Ok(Found { reply, until, all_done })
}

/// Agents of one model take each other's names if nobody tells them their own.
fn you(ctx: &Ctx) -> Reply {
    reply! { "you": &ctx.who.name }
}

fn taken(view: &View, who: &Caller, what: &str) -> Result<Next> {
    match parse_ref(what) {
        Some(Ref::Task(id)) => Ok(Next::Task(view.task(id)?)),
        Some(Ref::Submission(id)) => Ok(Next::Review(id)),
        Some(Ref::Message(id)) => crate::answers::open(view, who, id).map(|()| Next::Answer(id)),
        _ => Err(err!("bad_id", "\"{}\" is neither a task such as T4 nor a submission such as S5.", short(what, 40))),
    }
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
    if let Some(task) = tasks::pick(view, who, taken)? {
        return Ok(Some(Next::Task(task)));
    }
    Ok(here.into_iter().next().map(Next::Mine))
}

/// Gives a task to an agent. `true` if it had it already.
fn claim(tx: &Tx, caller: &Caller, task: &Task) -> Result<(Workspace, bool)> {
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
        (TaskState::Taken, agent) => {
            return Err(err!("task_taken", "{agent} is on {}.", task.id).status(409).next(format!("Call start for another one, or offer help with say to {}.", task.id)));
        }
        (state, _) => return Err(err!("task_closed", "{} is {state}.", task.id).status(409).next("Call start for the next one.")),
    }
    let waits_for = tasks::unmet(tx, task.id)?;
    if !waits_for.is_empty() {
        return Err(err!("task_waiting", "{} waits for {}.", task.id, some(waits_for.iter().map(|t| format!("{} {}", t.id, t.title)), 4))
            .status(409)
            .next("Call start for one that is ready. If it doesn't really have to wait, change its \"needs\" with task."));
    }
    let left = last.filter(|w| matches!(w.state, WorkState::Closed | WorkState::Lost) && w.has_edits());
    let loose = current(tx, who)?.filter(Workspace::is_loose);
    let mut w = match (&left, loose) {
        // Goes on where the last one stopped.
        (Some(left), _) => {
            let mut w = Workspace { id: WorkspaceId(0), agent: who.into(), state: WorkState::Active, checkpoint: None, at: now(), ..left.clone() };
            open(tx, &mut w)?;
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
        talk::tell(tx, "", &[left.agent], &text, Some(task.id))?;
    }
    Ok((w, false))
}

/// What an agent needs to begin, or to go on after it has lost track.
pub fn describe(view: &View, w: &Workspace, mine: bool) -> Result<Reply> {
    if let Some(submission) = w.review {
        return reviews::describe(view, w, submission);
    }
    let Some(task) = w.task.map(|id| view.task(id)).transpose()? else {
        return Ok(reply! { "edits": edited(view, w)?, "next": "These edits belong to no task yet. Land them, or call start with a title." });
    };
    let edited = edited(view, w)?;
    let about = tasks::about(&task, &edited);
    let earlier: Option<Workspace> = view.first("WHERE task = ?1 AND id < ?2 ORDER BY id DESC LIMIT 1", (task.id, w.id))?;
    let mut reply = tasks::describe(view, &task)?;
    match earlier.filter(|_| !mine && !edited.is_empty()) {
        Some(last) => reply.put("goes_on_from", reply! { "agent": &last.agent, "note": &w.note, "edited": some(&edited, 20) }),
        None => reply.put("so_far", reply! { "note": &w.note, "edited": near::footprint(view, w)?.in_words(8) }),
    }
    reply.put("came_back", landing::outcome(view, task.id)?);
    reply = reply.and(mind::diary(view, w)?);
    reply.put("to_settle", w.conflicts.iter().map(Open::line).collect::<Vec<_>>());
    reply.put("known_here", talk::about(view, &about)?);
    reply.put("near", near::around(view, &w.agent, &about)?);
    if !task.wish.is_empty() && tasks::unmet(view, task.id)?.is_empty() && edited.is_empty() {
        let mut free = free(view)?;
        free.retain(|name| *name != w.agent);
        if !free.is_empty() {
            reply.put("free", format!("{}. If they can help, say who does what: task with tasks, each with its files and what the others call.", some(&free, 5)));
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

fn nothing(view: &View) -> Result<Reply> {
    let busy: Vec<Task> = view.all("WHERE state = 'taken' ORDER BY id LIMIT 20", ())?;
    let waiting: Vec<Task> = view.all("WHERE state = 'open' ORDER BY id LIMIT 20", ())?;
    let next = match busy.iter().find(|t| !t.wish.is_empty()) {
        // If all of them make plans for it, they first have to agree whose.
        Some(goal) => format!("{} says what others can do for {}. Call start with wait_s=50 to hear it, or offer something with say to {}.", goal.agent.as_deref().unwrap_or("Nobody"), goal.id, goal.id),
        None if busy.is_empty() && waiting.is_empty() => "Everything is done. Stop, or start something you think is worth it, with a title.".into(),
        None => "Call start with wait_s=50 to wait for something, or begin something of your own with a title.".into(),
    };
    Ok(reply! {
        "nothing": "No task is ready for you.",
        "in_progress": busy.iter().map(|t| format!("{} {} ({})", t.id, t.title, t.agent.as_deref().unwrap_or("nobody"))).collect::<Vec<_>>(),
        "waiting": waiting.iter().map(|t| format!("{} {}", t.id, t.title)).collect::<Vec<_>>(),
        "next": next,
    })
}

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
    let conflicts = merging::unsettled(&draft, head.tree, tree, &w.conflicts, &merged.conflicts)?;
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

fn nothing_begun() -> Error {
    err!("nothing_begun", "You are on no task, and have no edits.").status(409).next("Call start.")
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
                    collides = merging::describe(tx, &news.merged.conflicts, w.base)?;
                    if collides.is_empty() || a.merge {
                        if news.w.base != tx.head()?.id || !tx.put(&news.packed)? {
                            return Ok(None);
                        }
                        let landed: Vec<Change> = tx.all("WHERE id > ?1 AND agent <> ?2 ORDER BY id DESC LIMIT 12", (w.base, who))?;
                        reply.put("new_on_trunk", landed.iter().map(|c| format!("{} by {}: {}", c.id, c.agent, c.summary)).collect::<Vec<_>>());
                        reply.put("merged_by_lines", some(&news.merged.merged, 20));
                        reply.put("resolved", some(news.merged.resolved.iter().map(|(path, how)| format!("{path}: {how}")), 20));
                        let before = std::mem::replace(&mut w, news.w);
                        store(tx, Some(&before), &mut w, "", true)?;
                    }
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
        if !collides.is_empty() && !a.merge {
            reply.put("next", "Trunk and you changed the same places. Your files are as they were. Call save with merge=true to get both versions into them, then settle it.");
        }
        reply.put("collides", collides);
        reply.put("to_settle", w.conflicts.iter().map(Open::line).collect::<Vec<_>>());
        if let Some(note) = &a.note {
            tx.event("saved", who, w.id, note)?;
        }
        Ok(Some(reply))
    })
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
    let before = tx.workspace(submission.workspace)?;
    if before.state != WorkState::Active {
        return Ok(());
    }
    let (tree, conflicts) = if before.tree == submission.handed && before.conflicts.is_empty() {
        (change.tree, vec![])
    } else {
        let mut draft = Draft::new(&**tx);
        let (tree, merged) = merging::merge(tx, &mut draft, &before, submission.handed, before.tree, change.tree)?;
        let conflicts = merging::unsettled(&draft, change.tree, tree, &before.conflicts, &merged.conflicts)?;
        tx.put(&tx.pack(draft.new)?)?;
        (tree, conflicts)
    };
    let mut w = Workspace { base: change.id, base_tree: change.tree, tree, conflicts: Json(conflicts), ..before.clone() };
    if submission.more {
        return store(tx, Some(&before), &mut w, &format!("landed as {}", change.id), true);
    }
    let was_there = current(tx, &w.agent)?.is_some_and(|c| c.id == w.id);
    close(tx, &before, WorkState::Landed)?;
    if w.has_edits() {
        w = Workspace { task: None, review: None, undoes: None, checkpoint: None, note: String::new(), ..w };
        open(tx, &mut w)?;
        if was_there {
            go_to(tx, &mut w)?;
        }
    }
    Ok(())
}

// --- undo ---

pub fn undo(ctx: &Ctx, a: &Undo) -> Result<Reply> {
    let why = a.why.as_deref().unwrap_or_default();
    let to = match a.what.as_deref().map(|what| (what, parse_ref(what))) {
        None => None,
        Some((_, Some(Ref::Checkpoint(id)))) => Some(id),
        Some((_, Some(Ref::Change(id)))) => return landing::take_back(ctx, id, why),
        Some((what, _)) => fail!("bad_id", "\"{}\" can't be undone. It takes a save such as K12, or a change such as C12.", short(what, 40)),
    };
    ctx.commit(|tx| {
        let before = current(tx, &ctx.who.name)?.ok_or_else(nothing_begun)?;
        let target = match to {
            Some(id) => tx.checkpoint(id)?,
            None => last_save(tx, &before)?.ok_or_else(|| err!("nothing_to_undo", "You are at the beginning of this work.").status(409))?,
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
