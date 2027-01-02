//! Work: who is on what, with which edits, and the way back to an earlier state.

use crate::hub::{Caller, Ctx, Found};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::show::version;
use crate::store::Packed;
use crate::{Topic, chat, forget, landing, merging, mind, names, near, reviews, rules, taken, talk, tasks, whose};
use knujia_core::commands::{Save, Start, Undo};
use knujia_core::ids::*;
use knujia_core::merge::Merged;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, diff_trees, find};
use knujia_core::paths::fold_name;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{ago, now};
use knujia_core::{Error, Hash, Result, err, reply};
use std::collections::{BTreeMap, HashMap, HashSet};

fn head_id(view: &View) -> Result<ChangeId> {
    view.value("SELECT id FROM changes ORDER BY id DESC LIMIT 1", ())?
        .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
}

fn head_id_tree(view: &View) -> Result<(ChangeId, Hash)> {
    view.row("SELECT id, tree FROM changes ORDER BY id DESC LIMIT 1", ())?
        .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
}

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
    let (base, tree) = head_id_tree(view)?;
    Ok(Workspace {
        id: WorkspaceId(0),
        agent: who.into(),
        task: None,
        review: None,
        undoes: None,
        state: WorkState::Active,
        base,
        base_tree: tree,
        tree,
        checkpoint: None,
        note: String::new(),
        conflicts: Json::default(),
        taken: Json::default(),
        at: now(),
        updated: now(),
    })
}

/// Begins work. The directory of its agent stays where it is until [`go_to`].
pub fn open(tx: &Tx, w: &mut Workspace) -> Result<()> {
    w.id = WorkspaceId(tx.insert(
        "INSERT INTO workspaces (agent, task, review, undoes, state, base, base_tree, tree, note, conflicts, taken, at, updated)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
        (&w.agent, w.task, w.review, w.undoes, w.base, w.base_tree, w.tree, &w.note, &w.conflicts, &w.taken, w.at),
    )?);
    forget::clean(tx, w)?;
    remember(tx, w, "", true)?;
    set_inner(tx, None, w, true)
}

/// What it was put together from isn't there any more.
fn parts_gone(id: WorkspaceId) -> Error {
    err!("damaged", "Parts of {id} are gone.").status(500)
}

/// From now on the directory of its agent follows this work. Returns what waits elsewhere because of that.
pub fn go_to(tx: &Tx, w: &mut Workspace) -> Result<Option<String>> {
    let left = current(tx, &w.agent)?.filter(|now| now.id != w.id);
    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent))?;
    tx.run("UPDATE workspaces SET went_to = NULL WHERE id = ?1", (w.id,))?;
    let Some(left) = left else { return Ok(None) };
    bring_along(tx, &left, w)?;
    waits(tx, &tx.workspace(left.id)?)
}

/// Edits that belong to nothing yet, or that were made after the last of their task was handed in, go
/// along if they fit. Otherwise they wait, and so they do during a review.
fn bring_along(tx: &Tx, left: &Workspace, w: &mut Workspace) -> Result<()> {
    if w.review.is_some() {
        // A person doesn't call start to get back to it, so [`close`] does that. It is always their own
        // work that waits, also if they go from one review to the next.
        let own = if left.review.is_some() { "went_to = ?2 AND state = 'active'" } else { "id = ?2" };
        return if tx.is_person(&w.agent)? { tx.run(&format!("UPDATE workspaces SET went_to = ?1 WHERE {own}"), (w.id, left.id)).map(drop) } else { Ok(()) };
    }
    let in_line = landing::last_step(tx, left.id)?.is_some();
    if !left.is_loose() && !in_line {
        return give_back_untouched(tx, left, w);
    }
    let to = renew(tx, w)?;
    if !tx.put(&to.packed)? {
        return Err(parts_gone(w.id));
    }
    let mut draft = Draft::new(&**tx);
    let Some(handed) = landing::handed(tx, &mut draft, left)? else { return Ok(()) };
    let (tree, merged) = merging::merge(tx, &mut draft, left, handed, left.tree, to.w.tree)?;
    if !to.merged.conflicts.is_empty() || !merged.conflicts.is_empty() {
        return Ok(());
    }
    // Only if it comes to the same as if it had stayed. A trunk without what is in line can't say that
    // something was taken out of that again.
    let Some(landed) = landing::with_steps(tx, &mut draft, left, SubmissionId(i64::MAX), to.w.base_tree, |step| [step.base_tree, step.tree])? else { return Ok(()) };
    let (stays, collides) = merging::merge(tx, &mut draft, left, handed, left.tree, landed)?;
    if !collides.conflicts.is_empty() || merging::merge(tx, &mut draft, left, to.w.tree, tree, landed)?.0 != stays {
        return Ok(());
    }
    let conflicts = merging::unsettled(&draft, tree, &left.conflicts, &[])?;
    tx.put(&tx.pack(draft.new)?)?;
    // What is in line keeps its own.
    let along = taken::lands_with(tx, left)?;
    if in_line {
        if left.tree != handed {
            let taken = Json(left.taken.iter().filter(|id| !along.contains(id)).copied().collect());
            store(tx, Some(left), &mut Workspace { tree: handed, taken, conflicts: Json::default(), ..left.clone() }, "", false)?;
        }
    } else {
        close(tx, left, WorkState::Closed)?;
    }
    // What another directory still brings for it, or this one if the answer gets lost, goes along too.
    tx.run("UPDATE workspaces SET went_to = ?1 WHERE id = ?2", (w.id, left.id))?;
    let before = std::mem::replace(w, to.w);
    w.tree = tree;
    w.taken.extend(along);
    // And so does the knowledge of whose they were.
    tx.run("INSERT OR IGNORE INTO told (workspace, other, what) SELECT ?1, other, what FROM told WHERE workspace = ?2 AND what LIKE 'has %'", (w.id, left.id))?;
    w.conflicts.0.extend(conflicts);
    store(tx, Some(&before), w, "", false)
}

/// The edits in some work that only wait there while its agent is on something else, and how they come
/// back. What is in line comes by itself.
pub fn waits(view: &View, w: &Workspace) -> Result<Option<String>> {
    if w.state != WorkState::Active {
        return Ok(None);
    }
    Ok(match (landing::last_step(view, w.id)?, w.task) {
        (Some(step), Some(task)) => {
            let files = landing::not_handed_in(view, w)?;
            if files.is_empty() {
                None
            } else {
                let what = doing(view, w)?;
                Some(format!("{what}, with what you edited after {step} and what only fits on top of it: {}. start {task} brings it back.", some(files, 5)))
            }
        }
        // Whoever has taken out all that was handed in has no edits either, but that isn't on its way.
        _ if !w.has_edits() => None,
        (_, None) if w.is_loose() => {
            let what = doing(view, w)?;
            Some(format!("{what}: {}. start brings them back after this.", some(edited(view, w)?, 5)))
        }
        _ => {
            let what = doing(view, w)?;
            Some(format!("{what}, with your edits. start restores it after this."))
        }
    })
}

/// The same, if its agent is on something else.
pub fn waits_elsewhere(view: &View, w: &Workspace) -> Result<Option<String>> {
    if w.state != WorkState::Active {
        return Ok(None);
    }
    let now: Option<WorkspaceId> = view.value::<Option<WorkspaceId>>("SELECT workspace FROM agents WHERE name = ?1", (&w.agent,))?.flatten();
    if now == Some(w.id) { Ok(None) } else { waits(view, w) }
}

/// The same for everything that an agent isn't on now.
pub fn waiting_elsewhere(view: &View, who: &str) -> Result<Vec<(Workspace, String)>> {
    let all: Vec<Workspace> = view.all(
        "WHERE agent = ?1 AND state = 'active' AND id IS NOT (SELECT workspace FROM agents WHERE name = ?1) ORDER BY id DESC",
        (who,),
    )?;
    let mut found = vec![];
    for w in all {
        if let Some(says) = waits(view, &w)? {
            found.push((w, says));
        }
    }
    Ok(found)
}

/// A task that its agent has only looked at, and leaves for something else, is free for the others.
/// Unless what comes now is a part of it. What was only this agent's idea is over: nobody else could
/// know what it was about.
fn give_back_untouched(tx: &Tx, left: &Workspace, next: &Workspace) -> Result<()> {
    let Some(task) = left.task.map(|id| tx.task(id)).transpose()? else { return Ok(()) };
    let was_handed_in = tx.value::<i64>("SELECT 1 FROM submissions WHERE workspace = ?1 LIMIT 1", (left.id,))?.is_some();
    let is_part = tasks::unmet(tx, task.id)?.iter().any(|part| Some(part.id) == next.task);
    if left.has_edits() || !left.note.is_empty() || was_handed_in || is_part {
        return Ok(());
    }
    // Not lost: edits that another directory of this agent still brings are loose, and not somebody else's.
    close(tx, left, WorkState::Closed)?;
    if task.priority == 0 { tasks::cancel(tx, &left.agent, &task, LEFT).map(drop) } else { tasks::free(tx, task.id) }
}

/// Whoever names such a task begins it after all.
const LEFT: &str = "It was left before anything was done.";

/// Writes the new state of work, and a checkpoint to come back to. `by_hand` if somebody wanted it.
pub fn store(tx: &Tx, before: Option<&Workspace>, w: &mut Workspace, note: &str, by_hand: bool) -> Result<()> {
    forget::clean(tx, w)?;
    remember(tx, w, note, by_hand)?;
    set(tx, before, w)
}

/// Only the checkpoint.
pub fn remember(tx: &Tx, w: &mut Workspace, note: &str, by_hand: bool) -> Result<()> {
    w.updated = now();
    w.checkpoint = Some(CheckpointId(tx.insert(
        "INSERT INTO checkpoints (workspace, parent, base, base_tree, tree, conflicts, taken, note, by_hand, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        (w.id, w.checkpoint, w.base, w.base_tree, w.tree, &w.conflicts, &w.taken, note, by_hand, w.updated),
    )?));
    Ok(())
}

/// Writes the new state of work, and which files it edits.
fn set(tx: &Tx, before: Option<&Workspace>, w: &Workspace) -> Result<()> {
    set_inner(tx, before, w, false)
}

fn set_inner(tx: &Tx, before: Option<&Workspace>, w: &Workspace, is_new: bool) -> Result<()> {
    tx.run(
        "UPDATE workspaces SET base = ?2, base_tree = ?3, tree = ?4, checkpoint = ?5, note = ?6, conflicts = ?7, taken = ?8, updated = ?9 WHERE id = ?1",
        (w.id, w.base, w.base_tree, w.tree, w.checkpoint, &w.note, &w.conflicts, &w.taken, w.updated),
    )?;
    if w.state != WorkState::Active {
        return Ok(());
    }
    let view: &View = tx;
    match before {
        // Usually a few files changed, so only those are looked at.
        Some(old) if old.base_tree == w.base_tree && old.state == WorkState::Active => {
            if old.tree == w.tree {
                return Ok(());
            }
            let was_clean = old.tree == old.base_tree;
            for d in diff_trees(view, old.tree, w.tree)? {
                let path = tx.path_id(&d.path)?;
                if !was_clean && find(view, w.base_tree, &d.path)? == d.after {
                    tx.run("DELETE FROM edits WHERE path = ?1 AND workspace = ?2", (path, w.id))?;
                } else {
                    tx.run("INSERT OR IGNORE INTO edits (path, workspace) VALUES (?1, ?2)", (path, w.id))?;
                }
            }
        }
        // Rebased active workspace: diff against existing `edits` rows so unchanged paths do no writes.
        Some(old) if old.state == WorkState::Active => {
            if !w.has_edits() {
                if old.has_edits() {
                    tx.run("DELETE FROM edits WHERE workspace = ?1", (w.id,))?;
                }
                return Ok(());
            }
            let mut existing: HashMap<String, i64> = view
                .rows::<(i64, String)>("SELECT e.path, p.path FROM edits e JOIN paths p ON p.id = e.path WHERE e.workspace = ?1", (w.id,))?
                .into_iter()
                .map(|(id, path)| (path, id))
                .collect();
            for d in diff_trees(view, w.base_tree, w.tree)? {
                if existing.remove(&d.path).is_none() {
                    tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (tx.path_id(&d.path)?, w.id))?;
                }
            }
            for path_id in existing.into_values() {
                tx.run("DELETE FROM edits WHERE path = ?1 AND workspace = ?2", (path_id, w.id))?;
            }
        }
        _ => {
            if !is_new {
                tx.run("DELETE FROM edits WHERE workspace = ?1", (w.id,))?;
            }
            if w.has_edits() {
                for d in diff_trees(view, w.base_tree, w.tree)? {
                    tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (tx.path_id(&d.path)?, w.id))?;
                }
            }
        }
    }
    Ok(())
}

/// The files that work changes.
pub fn edited(view: &View, w: &Workspace) -> Result<Vec<String>> {
    if !w.has_edits() {
        return Ok(vec![]);
    }
    Ok(diff_trees(view, w.base_tree, w.tree)?.into_iter().map(|d| d.path).collect())
}

/// Its agent is on it, whatever the hub has thought.
pub fn is_on(tx: &Tx, w: &Workspace) -> Result<()> {
    tx.run("UPDATE agents SET workspace = ?1 WHERE name = ?2", (w.id, &w.agent)).map(drop)
}

/// Ends work. Nothing that was saved in it is deleted.
pub fn close(tx: &Tx, w: &Workspace, state: WorkState) -> Result<()> {
    tx.run("UPDATE workspaces SET state = ?1, updated = ?2 WHERE id = ?3", (state, now(), w.id))?;
    tx.run("DELETE FROM edits WHERE workspace = ?1", (w.id,))?;
    // Back from a review. Whatever else went on to something has nothing to come back for.
    tx.run("UPDATE agents SET workspace = (SELECT id FROM workspaces WHERE went_to = ?1 AND state = 'active' AND ?2) WHERE workspace = ?1", (w.id, w.review.is_some()))?;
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
    let any_gone = project.read(|view| {
        let agents: Vec<String> = view.column(&format!("SELECT DISTINCT agent FROM workspaces WHERE {UNFINISHED}"), ())?;
        Ok(agents.into_iter().any(|agent| !view.project.is_here(&agent)))
    })?;
    if !any_gone {
        return Ok(());
    }
    project.write(|tx| {
        let busy: Vec<Workspace> = tx.all(&format!("WHERE {UNFINISHED}"), ())?;
        busy.iter().filter(|w| !tx.project.is_here(&w.agent)).try_for_each(|w| lose(tx, w))
    })
}

fn lose(tx: &Tx, w: &Workspace) -> Result<()> {
    if w.review.is_none() && tx.is_person(&w.agent)? {
        // Others get the task, and are told of the edits. Those stay what the person has in their folder.
        tx.run("UPDATE workspaces SET task = NULL WHERE id = ?1", (w.id,))?;
    } else {
        close(tx, w, WorkState::Lost)?;
    }
    if let Some(task) = w.task {
        tasks::free(tx, task)?;
        tx.event("lost", &w.agent, task, "")?;
    }
    Ok(())
}

// --- start ---

enum Next {
    Mine(Workspace),
    Review(SubmissionId),
    Task(Task),
}

enum StartPrep {
    Idle(Found),
    Ready { not_on_trunk: Vec<String>, newest: ChangeId, new_rules: Option<String> },
}

pub fn start(ctx: &Ctx, a: &Start) -> Result<Found> {
    let (who, what) = (ctx.who, a.what.as_deref().unwrap_or_default());
    if who.person && !matches!(parse_ref(what), Some(Ref::Submission(_))) {
        return Err(err!("for_agents", "A person needs no start: this folder follows trunk by itself, with your edits on top.")
            .status(409)
            .next("To bring your edits to trunk: land <summary> <why>.")
            .next("An agent says who it is with --as <name>, in a directory of its own."));
    }
    loop {
        // Whoever waits looks again and again, so looking writes nothing. Both in one look: what comes back
        // between two is in neither, and whoever is told to stop doesn't ask again.
        // Also compute `not_on_trunk` (only used when starting something named) and `new_rules` in one read.
        let prep = ctx.project.read(|view| {
            if what.is_empty() && next(view, who)?.is_none() {
                return nothing(view, who, what).map(StartPrep::Idle);
            }
            let not_on_trunk = if what.is_empty() { vec![] } else { taken::left_for(view, &who.name, what)? };
            let (newest, new_rules) = whose::new_rules(view, who)?;
            Ok(StartPrep::Ready { not_on_trunk, newest, new_rules })
        })?;
        let (not_on_trunk, newest, new_rules) = match prep {
            StartPrep::Idle(idle) => return Ok(idle),
            StartPrep::Ready { not_on_trunk, newest, new_rules } => (not_on_trunk, newest, new_rules),
        };
        let begun = ctx.try_commit(|tx| {
            let next = match if what.is_empty() { None } else { wanted(tx, who, what)? } {
                None if what.is_empty() => next(tx, who)?,
                found => found,
            };
            let (mut w, mine) = match next {
                None => return Ok(None),
                Some(Next::Mine(w)) => (w, true),
                Some(Next::Review(submission)) => (reviews::open(tx, who, submission)?, false),
                Some(Next::Task(task)) => claim(tx, who, &task)?,
            };
            let on_its_way: Option<SubmissionId> = tx.value("SELECT max(s.id) FROM submissions s JOIN agents a ON a.workspace = s.workspace WHERE a.name = ?1 AND s.workspace <> ?2 AND s.state = 'open' HAVING count(*) > 0", (&who.name, w.id))?;
            let waits = go_to(tx, &mut w)?;
            // Looking up where it was says nothing about how it came there.
            if !mine || !what.is_empty() {
                tx.run("UPDATE agents SET goes_on = ?1, begun = ?2 WHERE name = ?3", (what.is_empty(), newest, &who.name))?;
            } else {
                tx.run("UPDATE agents SET begun = ?1 WHERE name = ?2", (newest, &who.name))?;
            }
            // What collides in it counts as unseen: nobody knows whether this answer arrives, and `start` never comes again.
            let mut reply = describe(tx, &w, mine)?;
            reply.put("rules", rules::told(tx, who)?);
            reply.put("not_from_your_person", new_rules.clone());
            if !mine && !what.is_empty() {
                reply.put("not_on_trunk", not_on_trunk);
            }
            // Its files are gone from the directory, and that looks like a loss: one agent did its work
            // twice, the second time in the middle of a review.
            reply.put("put_aside", waits);
            if let Some(id) = on_its_way {
                reply.put("on_its_way", format!("{id}, in line (not in these files yet; don't redo it)."));
            }
            // All of it is in `came_back`.
            for s in w.task.map_or(Ok(vec![]), |task| landing::came_back(tx, task))? {
                talk::settled(tx, &who.name, s.id)?;
            }
            reply.put("you_were_asked", talk::forgotten(tx, &who.name)?);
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

/// For everybody once, as soon as somebody else is here. Who is alone pays nothing for it.
pub const TEAM_RULES: &str = "Team active: save with a note before long/shared edits so others see them; trust news over memory; show instead of asking; land shared interfaces early (land --more); extra work via task; traps to paths via say; editing helpers call start/land themselves.";

/// What an agent has next, when its work is over or on the way: the reply of `start`, which it would
/// call anyway. Only if it takes whatever is best: who was told what to do has a person who comes next.
/// It is a step of its own, so whoever disappears before it has taken nothing from the others.
pub fn go_on(ctx: &Ctx) -> Result<Reply> {
    // Whoever asked may be long gone.
    if ctx.late {
        return Ok(Reply::default());
    }
    let who = &ctx.who.name;
    let takes_all = ctx.project.read(|view| view.value::<bool>("SELECT goes_on FROM agents WHERE name = ?1", (who,)))?;
    if takes_all != Some(true) {
        return Ok(Reply::default());
    }
    let mut next = ctx.step("next", |ctx| start(ctx, &Start { what: None }))?.reply;
    // Whoever calls start itself may wait for something.
    let nothing = next.0.remove("nothing");
    next.0.remove("you");
    if let Some(why) = nothing {
        let is_all = why.as_str() == Some("Nothing is left for you.") && next.get("you_were_asked").is_none();
        return Ok(reply! { "nothing": is_all.then_some("Nothing is left for you. Stop.") });
    }
    if next.get("next").is_none() {
        next.put("next", "Already started; edit directly without calling start.");
    }
    Ok(reply! { "yours_now": next })
}

/// Agents of one model take each other's names if nobody tells them their own.
fn you(who: &Caller) -> Reply {
    reply! { "you": &who.name }
}

/// What somebody names, or a part of it if it isn't free itself. What nobody knows yet is new.
fn wanted(tx: &Tx, who: &Caller, what: &str) -> Result<Option<Next>> {
    let task = match parse_ref(what) {
        Some(Ref::Submission(id)) => return Ok(Some(Next::Review(id))),
        Some(Ref::Message(id)) => return Err(err!("bad_input", "{id} is something that was said, and needs no start.").next(format!("Answer it: say --to {id}. All of it: show {id}."))),
        Some(Ref::Task(id)) => tx.task(id)?,
        _ => match tasks::named(tx, what)? {
            Some(task) => {
                // The first line has found it.
                tasks::say_more(tx, who, &task, &what.trim().lines().skip(1).collect::<Vec<_>>().join("\n"))?;
                task
            }
            None => tasks::begin(tx, who, what)?,
        },
    };
    let is_free = match task.state {
        TaskState::Open => tasks::unmet(tx, task.id)?.is_empty(),
        TaskState::Taken => task.agent.as_ref() == Some(&who.name),
        // It is over, and [`claim`] says how it went.
        _ => true,
    };
    if is_free { Ok(Some(Next::Task(task))) } else { Ok(tasks::pick(tx, who, Some(task.id))?.map(Next::Task)) }
}

/// The best next thing for an agent, if there is anything.
fn next(view: &View, who: &Caller) -> Result<Option<Next>> {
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
    let loose: Vec<Workspace> = view.all(
        "WHERE agent = ?1 AND state = 'active' AND task IS NULL AND review IS NULL AND tree <> base_tree
         AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open')",
        (&who.name,),
    )?;
    let here = if loose.is_empty() {
        None
    } else {
        let now: Option<WorkspaceId> = view.value::<Option<WorkspaceId>>("SELECT workspace FROM agents WHERE name = ?1", (&who.name,))?.flatten();
        let mut here = None;
        for w in loose {
            if Some(w.id) == now {
                here = here.or(Some(w));
            } else {
                return Ok(Some(Next::Mine(w)));
            }
        }
        here
    };
    if let Some(submission) = reviews::next(view, who)? {
        return Ok(Some(Next::Review(submission)));
    }
    if let Some(task) = tasks::pick(view, who, None)? {
        return Ok(Some(Next::Task(task)));
    }
    if let Some(w) = here {
        return Ok(Some(Next::Mine(w)));
    }
    // What was edited after the last of a task was handed in, here or where it waits for that.
    let handed: Vec<Workspace> = view.all(
        "WHERE agent = ?1 AND state = 'active'
         AND EXISTS (SELECT 1 FROM submissions s WHERE s.workspace = workspaces.id AND s.state = 'open' AND NOT s.more)
         ORDER BY id DESC",
        (&who.name,),
    )?;
    for w in handed {
        if !landing::not_handed_in(view, &w)?.is_empty() {
            return Ok(Some(Next::Mine(w)));
        }
    }
    Ok(None)
}

/// Gives a task to an agent. `true` if it had it already.
pub(crate) fn claim(tx: &Tx, caller: &Caller, task: &Task) -> Result<(Workspace, bool)> {
    let who = caller.name.as_str();
    let last: Option<Workspace> = tx.first("WHERE task = ?1 ORDER BY id DESC LIMIT 1", (task.id,))?;
    match (task.state, task.agent.as_deref().unwrap_or_default()) {
        (TaskState::Open, _) => {}
        (TaskState::Taken, agent) if agent == who => {
            let own: Option<Workspace> = tx.first("WHERE task = ?1 AND agent = ?2 AND state = 'active' ORDER BY id DESC LIMIT 1", (task.id, who))?;
            return Ok((own.ok_or_else(|| err!("damaged", "{} is taken, but nobody works on it.", task.id).status(500))?, true));
        }
        (TaskState::Cancelled, _) if task.result == LEFT => tasks::open(tx, task.id)?,
        (state, _) => {
            let again = format!("If it is wanted after all: task {0} --state open --note <why>. Then start {0}.", task.id);
            return Err(err!("over", "{} is {state}: {}", task.id, task.result).status(409).next("Call start for the next one.").next(again));
        }
    }
    // Also without edits, if steps of it are on their way: they come back to whoever is on the task.
    let last = last.filter(|w| matches!(w.state, WorkState::Closed | WorkState::Lost));
    let steps = last.as_ref().map(|w| tx.first::<Submission>("WHERE workspace = ?1 AND state = 'open'", (w.id,))).transpose()?.flatten();
    let left = last.filter(|w| w.has_edits() || steps.is_some());
    let loose = current(tx, who)?.filter(Workspace::is_loose);
    let mut w = match (&left, loose) {
        // Goes on where the last one stopped.
        (Some(left), _) => {
            let mut w = Workspace { id: WorkspaceId(0), agent: who.into(), state: WorkState::Active, checkpoint: None, taken: Json(taken::ids(tx, left)?), at: now(), ..left.clone() };
            open(tx, &mut w)?;
            tx.run("UPDATE workspaces SET began_with = ?1 WHERE id = ?2", (left.id, w.id))?;
            // With the steps of it that are on their way: what is new comes on top of them.
            tx.run("UPDATE submissions SET workspace = ?1 WHERE workspace = ?2 AND state = 'open'", (w.id, left.id))?;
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
    if head_id(tx)? != w.base {
        let news = renew(tx, &w)?;
        if news.merged.conflicts.is_empty() && tx.put(&news.packed)? {
            let before = std::mem::replace(&mut w, news.w);
            store(tx, Some(&before), &mut w, "", true)?;
        }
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
    let earlier = if mine {
        None
    } else {
        view.row::<(String, String, WorkState)>("SELECT agent, note, state FROM workspaces WHERE task = ?1 AND id < ?2 ORDER BY id DESC LIMIT 1", (task.id, w.id))?
            .filter(|(_, note, state)| matches!(state, WorkState::Closed | WorkState::Lost) && !(edited.is_empty() && note.is_empty()))
    };
    let mut reply = tasks::describe(view, &task, &w.agent)?;
    match earlier {
        Some((agent, note, _)) => reply.put("goes_on_from", reply! { "agent": agent, "note": note, "edited": some(&edited, 20) }),
        None => {
            let words = if edited.is_empty() { String::new() } else { near::footprint(view, w)?.in_words(8) };
            reply.put("so_far", reply! { "note": &w.note, "edited": words });
        }
    }
    if landing::last_step(view, w.id)?.is_some() {
        reply.put("not_handed_in", some(landing::not_handed_in(view, w)?, 5));
    }
    reply.put("came_back", landing::outcome(view, w, task.id)?);
    reply = reply.and(mind::diary(view, w)?);
    reply.put("to_settle", w.conflicts.iter().map(Open::line).collect::<Vec<_>>());
    reply.put("known_here", chat::about_paths(view, &about, &w.agent)?);
    reply.put("near", near::around(view, &w.agent, &about)?);
    Ok(reply)
}

/// Agents who are here and have nothing to do.
pub fn free(view: &View) -> Result<Vec<String>> {
    let mut agents = talk::here(view)?;
    if agents.is_empty() {
        return Ok(agents);
    }
    let busy: HashSet<String> = view.column::<String>(&format!("SELECT agent FROM workspaces WHERE {UNFINISHED}"), ())?.into_iter().collect();
    agents.retain(|name| !busy.contains(name));
    Ok(agents)
}

/// Why there is nothing for somebody, and what may bring something.
fn nothing(view: &View, who: &Caller, what: &str) -> Result<Found> {
    let asked = talk::forgotten(view, &who.name)?;
    let (why, next) = match tasks::named(view, what)? {
        // Whoever names something wants to know at once that it isn't free.
        Some(task) => (tasks::line(view, &task, "")?, "Call start without anything for what is ready."),
        None if tasks::more_may_come(view, who)? => ("Nothing is ready yet.".into(), WAIT),
        None => ("Nothing is left for you.".into(), DONE),
    };
    // Whoever has an answer to give doesn't wait for something else to do.
    let until = if asked.is_empty() && next == WAIT { vec![Topic::Tasks, Topic::Landing, Topic::Inbox(who.name.clone())] } else { vec![] };
    let theirs = if next == DONE { taken::left_for(view, &who.name, "")? } else { vec![] };
    Ok(Found { reply: you(who).and(reply! { "nothing": why, "next": next, "not_on_trunk": theirs, "you_were_asked": asked }), until })
}

const WAIT: &str = "Call start again to wait.";
/// Whoever has a person often asks for what is open first, and then has to do what they said.
const DONE: &str = "If your person has just asked for something, do it in your directory and land it. Else stop.";

// --- save ---

/// Work on top of the newest trunk.
pub struct Renewed {
    pub w: Workspace,
    pub merged: Merged,
    pub packed: Packed,
}

pub fn renew(view: &View, w: &Workspace) -> Result<Renewed> {
    let (base, base_tree) = head_id_tree(view)?;
    let mut draft = Draft::new(view);
    let from = taken::basis(view, &mut draft, w)?;
    let (tree, merged) = merging::merge(view, &mut draft, w, from, w.tree, base_tree)?;
    let conflicts = merging::unsettled(&draft, tree, &w.conflicts, &merged.conflicts)?;
    let packed = view.pack(draft.new)?;
    Ok(Renewed { w: Workspace { base, base_tree, tree, conflicts: Json(conflicts), ..w.clone() }, merged, packed })
}

/// Brings the newest trunk into work, also where it collides, and says where that is.
pub fn bring_in(tx: &Tx, w: &mut Workspace) -> Result<Vec<Reply>> {
    let news = renew(tx, w)?;
    tx.put(&news.packed)?;
    let collides = merging::describe(tx, &news.merged.conflicts, w.base)?;
    let before = std::mem::replace(w, news.w);
    // Whoever gets to read `collides` knows about the ones without markers too.
    w.conflicts.iter_mut().for_each(|c| (c.seen, c.told) = (true, true));
    store(tx, Some(&before), w, "", true)?;
    Ok(collides)
}

/// What a reviewer has repaired in something that has landed is work of its own now.
pub fn loosen(tx: &Tx, w: &Workspace) -> Result<()> {
    tx.run("UPDATE workspaces SET review = NULL WHERE id = ?1", (w.id,))?;
    if tx.is_person(&w.agent)? {
        // They are back on what they had before, if anything, and get no two versions of anything.
        return tx.run("UPDATE agents SET workspace = ifnull((SELECT id FROM workspaces WHERE went_to = ?1 AND state = 'active'), ?1) WHERE workspace = ?1", (w.id,)).map(drop);
    }
    bring_in(tx, &mut tx.workspace(w.id)?).map(drop)
}

pub fn save(ctx: &Ctx, a: &Save) -> Result<Reply> {
    let who = &ctx.who.name;
    let work_out = |view: &View| {
        let Some(w) = current(view, who)? else { return Ok(None) };
        // A review looks at one certain state, and that shouldn't move. One conflict inside another is
        // more than anybody can settle. And a person's folder never gets any.
        // Nor does anything come into work whose agent isn't here to read it: what they have edited since would look as if
        // they had decided.
        let behind = !ctx.late && !ctx.who.person && w.review.is_none() && !w.conflicts.iter().any(|c| c.marked) && head_id(view)? != w.base;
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
                    if news.w.base != head_id(tx)? || !tx.put(&news.packed)? {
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
        reply.put("to_settle", to_settle(ctx, tx, &mut w)?);
        if let Some(note) = &a.note {
            tx.event("saved", who, w.id, note)?;
        }
        Ok(Some(reply))
    })
}

/// What is left to settle, for an answer that somebody reads.
fn to_settle(ctx: &Ctx, tx: &Tx, w: &mut Workspace) -> Result<Vec<String>> {
    if !ctx.late && w.conflicts.iter().any(|c| !c.seen) {
        w.conflicts.iter_mut().for_each(|c| c.seen = true);
        tx.run("UPDATE workspaces SET conflicts = ?1 WHERE id = ?2", (&w.conflicts, w.id))?;
    }
    Ok(w.conflicts.iter().map(Open::line).collect())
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
    taken::landed(tx, submission, change.id)?;
    let before = tx.workspace(submission.workspace)?;
    let news = renew(tx, &before)?;
    tx.put(&news.packed)?;
    // A person's folder stays as it is until somebody has settled that.
    let is_stuck = !news.merged.conflicts.is_empty() && tx.is_person(&before.agent)?;
    let mut w = if is_stuck { before.clone() } else { news.w };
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
    store(tx, Some(&before), &mut w, "", true)?;
    // Its agent was told that it comes back with the task, which is over now.
    if !tx.is_person(&w.agent)? && let Some(waits) = waits_elsewhere(tx, &w)? {
        talk::tell(tx, &[&w.agent], &waits, None)?;
    }
    Ok(())
}

// --- undo ---

pub fn undo(ctx: &Ctx, a: &Undo) -> Result<Found> {
    let why = a.why.as_deref().unwrap_or_default();
    let to = match (a.what.as_deref().map(|what| (what, parse_ref(what))), a.at.as_deref()) {
        (None, None) => None,
        (None, Some(at)) => return Err(err!("bad_input", "Say in \"what\" which path it is about.").next(format!("All of them: undo . --at {at}"))),
        (Some((_, Some(Ref::Checkpoint(id)))), None) => Some(id),
        (Some((_, Some(Ref::Change(id)))), None) => return landing::take_back(ctx, id, why),
        (Some((_, Some(Ref::Submission(id)))), None) => return landing::out_of_line(ctx, id, why).map(Found::from),
        (Some((path, _)), at) => return undo_path(ctx, path, at).map(Found::from),
    };
    let reply = ctx.commit(|tx| {
        // Mostly somebody wants to take back what was done before, by others too.
        let landed: Option<ChangeId> = tx.value::<Option<ChangeId>>("SELECT max(id) FROM changes WHERE agent = ?1", (&ctx.who.name,))?.flatten();
        let landed = landed.map_or("<change>".into(), |id| id.to_string());
        let nothing = || err!("nothing_to_undo", "You have no edits to undo.").status(409).next(format!("What has landed goes by its change, such as your last one: undo {landed} --why <what is wrong with it>."));
        let before = current(tx, &ctx.who.name)?.ok_or_else(nothing)?;
        let target = match to {
            Some(id) => tx.checkpoint(id)?,
            None => last_save(tx, &before)?.ok_or_else(nothing)?,
        };
        if target.workspace != before.id {
            return Err(err!("not_yours", "{} belongs to other work, {}.", target.id, target.workspace).status(409).next(format!("A file as it was then: undo <path> --at {}.", target.id)));
        }
        let mut w = Workspace {
            base: target.base,
            base_tree: target.base_tree,
            tree: target.tree,
            conflicts: target.conflicts.clone(),
            taken: target.taken.clone(),
            checkpoint: Some(target.id),
            updated: now(),
            ..before.clone()
        };
        taken::nobody_else_has(tx, &before, &w)?;
        if forget::clean(tx, &mut w)?.is_some() {
            remember(tx, &mut w, "", false)?;
        }
        set(tx, Some(&before), &w)?;
        tx.event("undone", &w.agent, target.id, why)?;
        let saves: Vec<Checkpoint> = tx.all("WHERE workspace = ?1 AND by_hand AND id <> ?2 ORDER BY id DESC LIMIT 5", (w.id, target.id))?;
        let name = |k: &Checkpoint| format!("{} {} ago{}{}", k.id, ago(k.at), if k.note.is_empty() { "" } else { ": " }, short(&k.note, 80));
        Ok(reply! {
            "now_at": name(&target),
            "to_go_forward_again": before.checkpoint.filter(|_| before.tree != w.tree).map(|k| format!("undo {k}")),
            "other_saves": saves.iter().map(name).collect::<Vec<_>>(),
        })
    })?;
    Ok(reply.into())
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
        let mut draft = Draft::new(&**tx);
        let begun = taken::basis(tx, &mut draft, &w)?;
        // What is somebody's work brings their edits. Anything else is a state that the path goes to.
        let (mut base, mut target) = match &from {
            Some(from) => (from.since.unwrap_or(w.tree), from.tree),
            None => (w.tree, begun),
        };
        // What nobody else brings to trunk has to get there, and by one alone, or it would be there twice.
        let from_work = from.as_ref().and_then(|from| from.work).map(|work| tx.workspace(work)).transpose()?;
        let person = from_work.as_ref().filter(|person| person.id != w.id && taken::is_left(tx, person).unwrap_or_default()).cloned();
        let offer = person.map(|person| Ok::<_, Error>((taken::offer(tx, &mut draft, &person, Some(&w))?, person))).transpose()?;
        let theirs = from_work.filter(|theirs| theirs.agent != *who);
        if let Some((offer, person)) = &offer {
            (base, target) = (offer.tree, person.tree);
        } else if let Some(theirs) = theirs.as_ref().filter(|_| !at.is_some_and(|at| matches!(parse_ref(at.trim()), Some(Ref::Submission(_))))) {
            // What of it has landed isn't theirs any more, and may be somewhere else by now.
            base = taken::basis(tx, &mut draft, theirs)?;
        }
        let folded_path = fold_name(path);
        let here = |file: &str| is_at_folded(&folded_path, file);
        let taken: Vec<_> = offer.iter().flat_map(|(offer, _)| &offer.others).filter(|(file, _)| here(file)).collect();
        let (edits, rest): (Vec<_>, Vec<_>) = diff_trees(&draft, base, target)?.into_iter().partition(|d| here(&d.path));
        // Whoever is on it settles it. What nobody is on goes along as it is, but not into a person's folder.
        if let Some(theirs) = theirs.filter(|_| offer.is_none() || ctx.who.person) {
            for d in &edits {
                if merging::has_both(&draft, d.after.map(|f| f.hash))? && !merging::has_both(&draft, d.before.map(|f| f.hash))? {
                    return Err(err!("unsettled", "{} hasn't settled {} yet: there are still two versions of something in it.", theirs.agent, d.path)
                        .status(409)
                        .next(format!("When they have, it works. If you need it before, ask: say --to {}.", theirs.agent))
                        .next(format!("Other files come alone: undo <path> --at {}.", theirs.id)));
                }
            }
        }
        let edits: Edits = edits.into_iter().filter(|d| taken.iter().all(|(path, _)| **path != d.path)).map(|d| (d.path, d.after)).collect();
        if edits.is_empty() {
            if let Some((_, who)) = taken.first() {
                let files = some(taken.iter().map(|(path, _)| path), 5);
                return Err(match parse_ref(who) {
                    Some(Ref::Task(_)) => err!("taken", "{files}: that is a part of {who} already, and nobody is on it.").next(format!("start {who} goes on with it.")),
                    _ => err!("taken", "{who} is bringing that to trunk already: {files}.").next(format!("If you need it for what you do, wait for it, or ask: say --to {who}.")),
                }
                .status(409));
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
        if ctx.who.person && !merged.conflicts.is_empty() {
            return Err(err!("collides", "That and your own edits are at the same places: {}. Nothing has changed.", some(merged.conflicts.iter().map(|c| &c.path), 5)).status(409).next("Take back your own edits there first, or let an agent settle it."));
        }
        w.tree = tree;
        w.conflicts.0 = merging::unsettled(&draft, tree, &before.conflicts, &merged.conflicts)?;
        // Edits of people come along with whatever they are a part of, and what was here before is nobody's
        // again if the path goes to another state.
        let [more, _] = match (&offer, &from) {
            (Some((offer, person)), _) => [offer.take(tx, &mut draft, person, &|path| here(path) && !offer.others.contains_key(path))?, vec![]],
            (None, Some(from)) => taken::parts(tx, &mut draft, from.since.unwrap_or(begun), &from.taken, &here)?,
            _ => Default::default(),
        };
        if from.as_ref().is_none_or(|from| from.since.is_none()) {
            [_, w.taken.0] = taken::parts(tx, &mut draft, begun, &w.taken, &here)?;
            w.taken.extend(more);
            taken::nobody_else_has(tx, &before, &w)?;
        } else {
            w.taken.extend(more);
        }
        w.conflicts.iter_mut().for_each(|c| (c.seen, c.told) = (true, true));
        if !tx.put(&tx.pack(draft.new)?)? {
            return Err(parts_gone(w.id));
        }
        store(tx, Some(&before), &mut w, "", false)?;
        if let (None, Some(from)) = (&offer, &from) {
            let mut made_in: BTreeMap<WorkspaceId, Edits> = BTreeMap::new();
            for (path, after) in &edits {
                // A version of trunk was made by whoever had changed the file last.
                let last = "SELECT s.workspace FROM change_paths cp JOIN paths p ON p.id = cp.path JOIN changes c ON c.id = cp.change LEFT JOIN submissions s ON s.id = c.submission
                            WHERE p.path = ?1 AND cp.change <= ?2 ORDER BY cp.change DESC LIMIT 1";
                let of = from.made_in.map_or_else(|| Ok(tx.value::<Option<WorkspaceId>>(last, (path, from.upto))?.flatten()), |of| Ok::<_, Error>(Some(of)))?;
                if let Some(of) = of.filter(|of| *of != w.id) {
                    made_in.entry(of).or_default().insert(path.clone(), *after);
                }
            }
            made_in.iter().try_for_each(|(of, edits)| taken::along(tx, w.id, *of, base, edits))?;
        }
        Ok(reply! {
            "changed": some(edits.keys(), 10),
            "to_settle": w.conflicts.iter().map(Open::line).collect::<Vec<_>>(),
            "to_go_back": before.checkpoint.map(|k| format!("undo {k}")),
            "next": offer.map(|(_, w)| format!("Edit it as you like: with your landing, the folder of {} has it your way.", w.agent)),
        })
    })
}

/// Whether a file is what `folded_path` names, or lies below it. Names that differ only by case are the
/// same: whoever undoes `Foo` has renamed it to `foo`.
fn is_at_folded(folded_path: &str, file: &str) -> bool {
    folded_path.is_empty() || fold_name(file).strip_prefix(folded_path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Why `undo` of a path has nothing to do.
fn no_edits(view: &View, w: &Workspace, path: &str, at: Option<&str>, is_work: bool) -> Result<Error> {
    let name = if path.is_empty() { "the project" } else { path };
    let is_known = path.is_empty() || !view.changes_of(path, ChangeId(0), 1)?.is_empty() || find(view, w.tree, path)?.is_some();
    Ok(match at {
        Some(at) if is_work => err!("nothing_to_undo", "{} has changed nothing in {name}.", short(at, 40)),
        Some(at) => err!("nothing_to_undo", "There is no difference in {name} between yours and {}.", short(at, 40)),
        None if is_known => err!("nothing_to_undo", "You have no edits in {name}.").next(format!("To get an older version of it: undo {0} --at <change>. show {0} says which changes there were.", if path.is_empty() { "." } else { path })),
        None => err!("not_found", "There is no {} here. It takes a path, a save such as K12 or a change such as C12.", short(name, 60)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::{FileRef, Kind, Source};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn open_project() -> (tempfile::TempDir, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        (dir, project)
    }

    fn add_agent(tx: &Tx, name: &str, person: bool) -> Result<()> {
        tx.run(
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES (?1, ?2, '', 's', 1, 1, 1, ?3)",
            (name, person, if person { name } else { "" }),
        )?;
        Ok(())
    }

    fn build_tree(tx: &Tx, base: Hash, files: &[(&str, Option<&[u8]>)]) -> Result<Hash> {
        let mut draft = Draft::new(&**tx);
        let mut edits = Edits::new();
        for (path, data) in files {
            let file = data.map(|bytes| FileRef { kind: Kind::File, hash: draft.put_blob(bytes) });
            edits.insert((*path).to_string(), file);
        }
        let tree = draft.apply(base, &edits)?.tree;
        assert!(tx.put(&tx.pack(draft.new)?)?);
        Ok(tree)
    }

    fn db_edit_paths(view: &View, w: WorkspaceId) -> BTreeSet<String> {
        view.column::<String>("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path WHERE e.workspace = ?1", (w,))
            .unwrap()
            .into_iter()
            .collect()
    }

    #[test]
    fn start_matches_expected_behavior_across_empty_what_named_what_loose_review_and_taken_edits() {
        let (_dir, proj) = open_project();
        let (t1, t2, t3, sub_id) = proj
            .write(|tx| {
                add_agent(tx, "pat", true)?;
                add_agent(tx, "ann", false)?;
                add_agent(tx, "ben", false)?;
                add_agent(tx, "cid", false)?;

                let base = build_tree(tx, *EMPTY_TREE, &[("a.rs", Some(b"fn a() {}\n")), ("b.rs", Some(b"fn b() {}\n"))])?;
                let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, base) })?;

                // Person pat has active edits in a.rs (so taken::left_for is non-empty!).
                let pat_tree = build_tree(tx, base, &[("a.rs", Some(b"fn a() { 1 }\n"))])?;
                let mut wp = Workspace { base: c2.id, base_tree: base, tree: pat_tree, ..blank(tx, "pat")? };
                open(tx, &mut wp)?;
                is_on(tx, &wp)?;

                let t1 = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('Fix a.rs', 'touch a.rs', 3, 'open', 'pat', '', 1, 1)", ())?);
                let t2 = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('Fix b.rs', 'touch b.rs', 2, 'open', 'pat', '', 1, 1)", ())?);
                let t3 = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('Fix c.rs', 'touch c.rs', 1, 'open', 'pat', '', 1, 1)", ())?);

                // Open submission by ben for review.
                let ben_tree = build_tree(tx, base, &[("b.rs", Some(b"fn b() { 2 }\n"))])?;
                let mut wb = Workspace { task: None, base: c2.id, base_tree: base, tree: ben_tree, ..blank(tx, "ben")? };
                open(tx, &mut wb)?;
                let sub_id = SubmissionId(tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                     VALUES (?1, 'ben', '', ?2, ?3, ?4, ?2, 'Improve b', 'Better', '', '[]', 0, 'open', '{}', 1, 1)",
                    (wb.id, ben_tree, c2.id, base),
                )?);

                // Loose edits for cid (waiting, not current).
                let cid_tree = build_tree(tx, base, &[("c.rs", Some(b"fn c() {}\n"))])?;
                let mut wc = Workspace { base: c2.id, base_tree: base, tree: cid_tree, ..blank(tx, "cid")? };
                open(tx, &mut wc)?;
                Ok((t1, t2, t3, sub_id))
            })
            .unwrap();

        let ann = Caller::named("ann");
        let cid = Caller::named("cid");
        let pat = Caller::person("pat");
        proj.meet(&ann, true).unwrap();
        proj.meet(&cid, true).unwrap();
        proj.meet(&pat, true).unwrap();

        // 1. Person calling start with non-submission fails with for_agents.
        let pat_ctx = Ctx { project: &proj, who: &pat, id: "", late: false };
        assert!(start(&pat_ctx, &Start { what: None }).err().is_some_and(|e| e.is("for_agents")));

        // 2. ann calls start(what = None): picks highest-priority task T1; `not_on_trunk` MUST NOT be present!
        let ann_ctx = Ctx { project: &proj, who: &ann, id: "", late: false };
        let res_empty = start(&ann_ctx, &Start { what: None }).unwrap();
        assert_eq!(res_empty.reply.get("task").and_then(|v| v.as_str()), Some("T1 Fix a.rs"));
        assert!(res_empty.reply.get("not_on_trunk").is_none(), "what=None must omit not_on_trunk: {:?}", res_empty.reply);
        assert_eq!(proj.read(|v| v.value::<bool>("SELECT goes_on FROM agents WHERE name = 'ann'", ())).unwrap(), Some(true));
        let _ = t1;

        // 3. ann calls start(what = Some(T2)): `!mine && !what.is_empty()` -> `not_on_trunk` MUST be present!
        let res_named = start(&ann_ctx, &Start { what: Some(t2.to_string()) }).unwrap();
        assert!(res_named.reply.get("not_on_trunk").is_some(), "what=Some(T2) must include not_on_trunk: {:?}", res_named.reply);
        assert_eq!(proj.read(|v| v.value::<bool>("SELECT goes_on FROM agents WHERE name = 'ann'", ())).unwrap(), Some(false));

        // 4. ann calls start(what = Some(T2)) again -> `mine == true` -> `not_on_trunk` omitted!
        let res_again = start(&ann_ctx, &Start { what: Some(t2.to_string()) }).unwrap();
        assert!(res_again.reply.get("not_on_trunk").is_none(), "mine=true must omit not_on_trunk: {:?}", res_again.reply);

        // 5. ann calls start(what = Some(S1)) -> review, `!mine && !what.is_empty()` -> `not_on_trunk` present!
        let res_rev = start(&ann_ctx, &Start { what: Some(sub_id.to_string()) }).unwrap();
        assert!(res_rev.reply.get("not_on_trunk").is_some(), "named review must include not_on_trunk: {:?}", res_rev.reply);

        // 6. cid calls start(what = None): picks waiting loose edits (`mine == true`).
        let cid_ctx = Ctx { project: &proj, who: &cid, id: "", late: false };
        let res_loose = start(&cid_ctx, &Start { what: None }).unwrap();
        assert!(res_loose.reply.get("edits").is_some(), "cid should resume loose edits: {:?}", res_loose.reply);
        assert!(res_loose.reply.get("not_on_trunk").is_none());

        // 7. cid claims T3 and verifies describe produces expected results for mine=false vs mine=true.
        let res_t3 = start(&cid_ctx, &Start { what: Some(t3.to_string()) }).unwrap();
        assert!(res_t3.reply.get("not_on_trunk").is_some());
        let cid_w = proj.read(|v| current(v, "cid")).unwrap().unwrap();
        let desc_mine = proj.read(|v| describe(v, &cid_w, true)).unwrap();
        let desc_fresh = proj.read(|v| describe(v, &cid_w, false)).unwrap();
        assert!(desc_mine.get("goes_on_from").is_none());
        assert!(desc_fresh.get("goes_on_from").is_none());
    }

    #[test]
    fn store_and_set_keep_edits_table_exact_across_random_edits_reverts_and_rebases() {
        const SEED: u64 = 0x50b0_a04c_2027_0102;
        let (_dir, proj) = open_project();
        let mut state = SEED;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };

        let paths: Vec<String> = (0..16).map(|i| format!("src/f_{i:02}.rs")).collect();
        proj.write(|tx| {
            add_agent(tx, "ann", false)?;
            let mut init: Vec<(&str, Option<&[u8]>)> = paths.iter().take(12).map(|p| (p.as_str(), Some(&b"base\n"[..]))).collect();
            let t0 = build_tree(tx, *EMPTY_TREE, &init)?;
            let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, t0) })?;
            let mut w = Workspace { base: c2.id, base_tree: t0, tree: t0, ..blank(tx, "ann")? };
            open(tx, &mut w)?;
            assert!(db_edit_paths(tx, w.id).is_empty(), "seed={SEED} fresh open must have empty edits");

            for step in 0..40usize {
                let before = w.clone();
                // Occasionally rebase base_tree onto a modified trunk tree.
                if next() % 3 == 0 {
                    let mut base_changes = vec![];
                    for p in &paths {
                        if next() % 4 == 0 {
                            let val: Option<&[u8]> = if next() % 2 == 0 { Some(b"trunk_v2\n") } else { None };
                            base_changes.push((p.as_str(), val));
                        }
                    }
                    w.base_tree = build_tree(tx, w.base_tree, &base_changes)?;
                    if next() % 5 == 0 {
                        // Clean rebase (no edits left).
                        w.tree = w.base_tree;
                    }
                }
                // Apply random edits to w.tree (including reverting some files to base_tree).
                if next() % 6 != 0 {
                    let mut changes: Vec<(&str, Option<Vec<u8>>)> = vec![];
                    for p in &paths {
                        match next() % 5 {
                            0 => {
                                let base_file = find(&**tx, w.base_tree, p)?;
                                let base_bytes = base_file.map(|f| tx.blob(f.hash)).transpose()?.map(|b| b.to_vec());
                                changes.push((p.as_str(), base_bytes));
                            }
                            1 => changes.push((p.as_str(), Some(format!("edit_{step}_{p}\n").into_bytes()))),
                            2 => changes.push((p.as_str(), None)),
                            _ => {}
                        }
                    }
                    let borrowed: Vec<(&str, Option<&[u8]>)> = changes.iter().map(|(p, b)| (*p, b.as_deref())).collect();
                    w.tree = build_tree(tx, w.tree, &borrowed)?;
                }
                store(tx, Some(&before), &mut w, "", false)?;
                let expected: BTreeSet<String> = edited(tx, &w)?.into_iter().collect();
                let actual = db_edit_paths(tx, w.id);
                assert_eq!(actual, expected, "seed={SEED} step={step} edits table drifted");
            }
            // Test store(tx, None, ...) full rebuild too.
            store(tx, None, &mut w, "", false)?;
            let expected: BTreeSet<String> = edited(tx, &w)?.into_iter().collect();
            assert_eq!(db_edit_paths(tx, w.id), expected, "seed={SEED} store(None) drifted");

            // Test closed workspace leaves edits empty.
            close(tx, &w, WorkState::Closed)?;
            assert!(db_edit_paths(tx, w.id).is_empty());
            init.clear();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn next_waiting_elsewhere_waits_free_and_sweep_match_all_states() {
        let (_dir, proj) = open_project();
        let (w_loose_wait, w_handed, t_open) = proj
            .write(|tx| {
                add_agent(tx, "ann", false)?;
                add_agent(tx, "ben", false)?;
                let base = build_tree(tx, *EMPTY_TREE, &[("a.txt", Some(b"a\n"))])?;
                let c2 = tx.add_change(Change { summary: "seed".into(), ..Change::new(ChangeKind::Land, base) })?;

                // ann has a loose workspace with edits (not current).
                let t_loose = build_tree(tx, base, &[("loose.txt", Some(b"l\n"))])?;
                let mut w_loose_wait = Workspace { base: c2.id, base_tree: base, tree: t_loose, ..blank(tx, "ann")? };
                open(tx, &mut w_loose_wait)?;

                // ann has an active task workspace whose final submission is open, with extra unhanded edits.
                let t_done_soon = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('Handed', '', 1, 'taken', 'ann', 'pat', '', 1, 1)", ())?);
                let t_handed = build_tree(tx, base, &[("a.txt", Some(b"handed\n"))])?;
                let t_after = build_tree(tx, t_handed, &[("extra.txt", Some(b"after\n"))])?;
                let mut w_handed = Workspace { task: Some(t_done_soon), base: c2.id, base_tree: base, tree: t_after, ..blank(tx, "ann")? };
                open(tx, &mut w_handed)?;
                tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, task, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                     VALUES (?1, 'ann', '', ?2, ?3, ?4, ?5, ?3, 's', 'w', '', '[]', 0, 'open', '{}', 1, 1)",
                    (w_handed.id, t_done_soon, t_handed, c2.id, base),
                )?;

                // ben has an active task workspace without edits (will be swept when ben is offline).
                let t_open = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('Ben task', '', 1, 'taken', 'ben', 'pat', '', 1, 1)", ())?);
                let mut w_ben = Workspace { task: Some(t_open), base: c2.id, base_tree: base, tree: base, ..blank(tx, "ben")? };
                open(tx, &mut w_ben)?;
                is_on(tx, &w_ben)?;

                Ok((w_loose_wait, w_handed, t_open))
            })
            .unwrap();

        let ann = Caller::named("ann");
        let ben = Caller::named("ben");
        proj.meet(&ann, true).unwrap();
        proj.meet(&ben, true).unwrap();

        proj.read(|view| {
            // `free`: ann has no unfinished (w_handed has open final submission, w_loose_wait is loose), ben is busy.
            assert_eq!(free(view)?, vec!["ann".to_string()]);
            // `waiting_elsewhere` for ann lists both w_handed (unhanded edits) and w_loose_wait.
            let waiting = waiting_elsewhere(view, "ann")?;
            assert_eq!(waiting.len(), 2, "{waiting:?}");
            // `next` for ann picks waiting loose workspace first.
            match next(view, &ann)? {
                Some(Next::Mine(w)) => assert_eq!(w.id, w_loose_wait.id),
                _ => panic!("expected waiting loose workspace"),
            }
            // `waits` on untouched ben workspace is None.
            let w_ben = current(view, "ben")?.unwrap();
            assert!(waits(view, &w_ben)?.is_none());
            assert!(waits_elsewhere(view, &w_ben)?.is_none());
            assert!(waits_elsewhere(view, &w_loose_wait)?.is_some());
            Ok(())
        })
        .unwrap();

        // Close loose workspace -> next for ann should find w_handed (unhanded edits after last_step).
        proj.write(|tx| close(tx, &w_loose_wait, WorkState::Closed)).unwrap();
        proj.read(|view| {
            match next(view, &ann)? {
                Some(Next::Mine(w)) => assert_eq!(w.id, w_handed.id),
                _ => panic!("expected workspace with unhanded edits after last_step"),
            }
            Ok(())
        })
        .unwrap();

        // Sweep does nothing while ben is present, then loses ben's task once ben is gone.
        sweep(&proj).unwrap();
        assert_eq!(proj.read(|v| v.task(t_open)).unwrap().state, TaskState::Taken);
        proj.let_pass(crate::team::PATIENCE);
        proj.meet(&ann, true).unwrap();
        sweep(&proj).unwrap();
        assert_eq!(proj.read(|v| v.task(t_open)).unwrap().state, TaskState::Open);
    }
}
