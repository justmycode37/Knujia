//! Tasks. Whoever made one, anybody may take it, change it or close it.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::change_line;
use crate::{Topic, called, chat, landing, names, taken, talk, work};
use knujia_core::commands::{NewTask, Task as Args, TaskWord};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Result, err, fail, reply};
use std::collections::HashMap;

pub fn task(ctx: &Ctx, a: &Args) -> Result<Reply> {
    let reply = ctx.commit(|tx| {
        let id = match a.task {
            Some(id) => id,
            None if a.state.is_none() => return add_new(tx, ctx.who, a, ctx.late),
            // Whoever only says what state wants means the one they are on.
            None => work::current(tx, &ctx.who.name)?.and_then(|w| w.task).ok_or_else(|| err!("bad_input", "You are on no task, so say which one: task <id>."))?,
        };
        change(tx, ctx.who, &tx.task(id)?, a)
    })?;
    // As after landing: whoever has done something asks for the next thing. If the answer got lost, they
    // are on that already.
    let is_free = |view: &View| Ok(work::current(view, &ctx.who.name)?.is_none() || ctx.step("next", |ctx| ctx.known(view))?.is_some());
    let goes_on = a.state == Some(TaskWord::Done) && ctx.project.read(is_free)?;
    Ok(if goes_on { reply.and(work::go_on(ctx).unwrap_or_default()) } else { reply })
}

// --- Adding ---

fn add_new(tx: &Tx, who: &Caller, a: &Args, late: bool) -> Result<Reply> {
    let Some(title) = a.title.clone() else {
        if a.tasks.is_empty() {
            return Err(err!("bad_input", "Give it a title, or say which one to change: task <id>."));
        }
        // Several at once from whoever is on a task are its parts, and it isn't done before they are.
        if let Some(id) = work::current(tx, &who.name)?.and_then(|w| w.task) {
            let parts = split(tx, who, &tx.task(id)?, &a.tasks)?;
            return Ok(reply! { "task": line(tx, &tx.task(id)?, "")?, "parts": parts });
        }
        return Ok(reply! { "tasks": lines(tx, &add(tx, who, &a.tasks)?)? });
    };
    let spec = [a.spec.as_deref(), a.note.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n");
    let new = NewTask { title, spec: Some(spec), first: a.first, needs: a.needs.clone().unwrap_or_default() };
    let (task, was_there) = add(tx, who, &[new])?.remove(0);
    let parts = split(tx, who, &task, &a.tasks)?;
    // An agent without a task that makes exactly one means its own next work. Several are a plan.
    let (mut started, mut waits) = (false, None);
    if !who.person
        && was_there.is_empty()
        && parts.is_empty()
        && task.state == TaskState::Open
        && unmet(tx, task.id)?.is_empty()
        && work::current(tx, &who.name)?.is_none_or(|w| w.is_loose())
    {
        let (mut w, _) = work::claim(tx, who, &task)?;
        waits = work::go_to(tx, &mut w)?;
        started = true;
        if late {
            // The directory it comes from can't hear that, and what it still brings for what is over is for this.
            let from = "SELECT work FROM desks WHERE agent = ?2 ORDER BY at DESC LIMIT 1";
            tx.run(&format!("UPDATE workspaces SET went_to = ?1 WHERE id = ({from}) AND state IN ('landed', 'closed')"), (w.id, &who.name))?;
        }
    }
    Ok(reply! {
        "task": line(tx, &tx.task(task.id)?, was_there)?,
        "parts": parts,
        "put_aside": waits,
        "next": started.then_some("Started; edit and land directly. If it is for others: state open."),
    })
}

/// Makes tasks the parts of another one, which waits for them from now on.
fn split(tx: &Tx, who: &Caller, task: &Task, parts: &[NewTask]) -> Result<Vec<String>> {
    if parts.is_empty() {
        return Ok(vec![]);
    }
    let parts = add(tx, who, parts)?;
    add_needs(tx, task.id, &parts.iter().map(|(part, _)| part.id).collect::<Vec<_>>())?;
    // Whoever split it can take a part now. It comes back when all of them are done.
    if let Some(w) = work::current(tx, &who.name)?.filter(|w| w.task == Some(task.id) && !w.has_edits()) {
        work::close(tx, &w, WorkState::Closed)?;
        free(tx, task.id)?;
    }
    lines(tx, &parts)
}

/// One task for something that somebody does right away.
pub fn add_one(tx: &Tx, who: &Caller, title: &str, spec: &str) -> Result<Task> {
    let new = NewTask { spec: Some(spec.into()), ..titled(title) };
    Ok(add(tx, who, &[new])?.remove(0).0)
}

/// Something new that somebody begins, in their words. Nobody has planned it, so its priority is 0.
pub fn begin(tx: &Tx, who: &Caller, words: &str) -> Result<Task> {
    let title = title_of(words);
    let spec = if title == words.trim() { "" } else { words.trim() };
    let task = tx.task(insert(tx, who, &NewTask { spec: Some(spec.into()), ..titled(&title) })?)?;
    tx.run("UPDATE tasks SET priority = 0 WHERE id = ?1", (task.id,))?;
    Ok(task)
}

/// No name of anybody has a space in it.
const FROM_ELSEWHERE: &str = "from GitHub";

/// What somebody wrote where the project came from. Anybody can write there, so no agent begins it by itself: somebody
/// here names it, or says that it comes first.
pub fn add_from_elsewhere(tx: &Tx, who: &Caller, title: &str, spec: &str) -> Result<TaskId> {
    let id = insert(tx, who, &NewTask { spec: Some(spec.into()), ..titled(title) })?;
    tx.run("UPDATE tasks SET made_by = ?2 WHERE id = ?1", (id, FROM_ELSEWHERE))?;
    Ok(id)
}

fn title_of(words: &str) -> String {
    short(words.trim().lines().next().unwrap_or_default(), 80)
}

fn titled(title: &str) -> NewTask {
    NewTask { title: title.into(), spec: None, first: false, needs: vec![] }
}

/// The task that somebody means: by its id, perhaps with the title behind it, or by its title.
pub fn named(view: &View, text: &str) -> Result<Option<Task>> {
    let first = text.split_whitespace().next().unwrap_or_default().trim_end_matches([':', ',']);
    match parse_ref(first) {
        Some(Ref::Task(id)) => view.first("WHERE id = ?1", (id,)),
        _ => view.first("WHERE state IN ('open', 'taken') AND lower(title) IN (lower(?1), lower(?2))", (text.trim(), title_of(text))),
    }
}

/// The task for edits that were made without one. If somebody wanted just that and nobody has begun
/// with it, it is that one.
pub fn found(tx: &Tx, who: &Caller, title: &str) -> Result<Task> {
    if let Some(task) = named(tx, title)?.filter(|task| task.state == TaskState::Open)
        && unmet(tx, task.id)?.is_empty()
        && tx.value::<i64>("SELECT 1 FROM workspaces WHERE task = ?1 LIMIT 1", (task.id,))?.is_none()
    {
        return Ok(task);
    }
    tx.task(insert(tx, who, &titled(title))?)
}

fn priority(first: bool) -> u32 {
    if first { 2 } else { 1 }
}

fn insert(tx: &Tx, who: &Caller, new: &NewTask) -> Result<TaskId> {
    let (title, spec) = (new.title.trim(), new.spec.as_deref().unwrap_or_default().trim());
    let id = TaskId(tx.insert(
        "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES (?1, ?2, ?3, 'open', ?4, '', ?5, ?5)",
        (title, spec, priority(new.first), &who.name, now()),
    )?);
    tx.event("task", &who.name, id, title)?;
    Ok(id)
}

/// What somebody says about a task that is there already goes along with it. `false` if that is nothing new.
pub fn say_more(tx: &Tx, who: &Caller, task: &Task, words: &str) -> Result<bool> {
    let words = words.trim();
    let is_known = task.title.contains(words) || task.spec.contains(words) || tx.value::<i64>("SELECT 1 FROM messages WHERE task = ?1 AND text = ?2 LIMIT 1", (task.id, words))?.is_some();
    if !is_known {
        talk::note(tx, who, task, words)?;
    }
    Ok(!is_known)
}

/// Adds tasks. Several agents often have the same idea, so one that is there already isn't added
/// again: it comes back with a word about that.
fn add(tx: &Tx, who: &Caller, list: &[NewTask]) -> Result<Vec<(Task, &'static str)>> {
    let mut added = vec![];
    for new in list {
        let twin: Option<Task> = tx.first("WHERE state IN ('open', 'taken') AND lower(title) = lower(?1)", (new.title.trim(),))?;
        added.push(match twin {
            Some(task) => {
                tx.run("UPDATE tasks SET priority = max(priority, ?2) WHERE id = ?1", (task.id, priority(new.first)))?;
                let is_more = say_more(tx, who, &task, new.spec.as_deref().unwrap_or_default())?;
                (task.id, if is_more { ", was there already, and has your words as a note now" } else { ", was there already" })
            }
            None => (insert(tx, who, new)?, ""),
        });
    }
    // Only now, because they can wait for each other.
    for (new, (id, _)) in list.iter().zip(&added) {
        add_needs(tx, *id, &ids_of(tx, &new.needs)?)?;
    }
    tx.ring(Topic::Tasks);
    added.into_iter().map(|(id, was_there)| Ok((tx.task(id)?, was_there))).collect()
}

fn lines(view: &View, tasks: &[(Task, &str)]) -> Result<Vec<String>> {
    tasks.iter().map(|(task, was_there)| line(view, task, was_there)).collect()
}

fn ids_of(tx: &Tx, needs: &[String]) -> Result<Vec<TaskId>> {
    let unknown = |need: &str| err!("not_found", "There is no open task \"{}\" to wait for.", short(need, 80)).status(404).next("Name it by its id, or by its title if it is from the same call.");
    needs.iter().map(|need| Ok(named(tx, need)?.ok_or_else(|| unknown(need))?.id)).collect()
}

fn add_needs(tx: &Tx, task: TaskId, needs: &[TaskId]) -> Result<()> {
    for need in needs {
        tx.task(*need)?;
        tx.run("INSERT OR IGNORE INTO task_needs (task, needs) VALUES (?1, ?2)", (task, need))?;
    }
    let waits_for_itself: Option<i64> = tx.value(
        "WITH RECURSIVE up(id) AS (SELECT needs FROM task_needs WHERE task = ?1 UNION SELECT n.needs FROM task_needs n JOIN up ON n.task = up.id)
         SELECT 1 FROM up WHERE id = ?1",
        (task,),
    )?;
    if waits_for_itself.is_some() {
        fail!("bad_input", "{task} would end up waiting for itself.");
    }
    Ok(())
}

// --- Changing ---

fn change(tx: &Tx, who: &Caller, task: &Task, a: &Args) -> Result<Reply> {
    let note = a.note.as_deref().unwrap_or_default().trim();
    if !note.is_empty() && a.state.is_none() {
        talk::note(tx, who, task, note)?;
    }
    if let Some(needs) = &a.needs {
        let needs = ids_of(tx, needs)?;
        tx.run("DELETE FROM task_needs WHERE task = ?1", (task.id,))?;
        add_needs(tx, task.id, &needs)?;
    }
    if a.title.is_some() || a.spec.is_some() || a.first {
        tx.run(
            "UPDATE tasks SET title = ?2, spec = ?3, priority = ?4, updated = ?5 WHERE id = ?1",
            (task.id, a.title.as_deref().unwrap_or(&task.title), a.spec.as_deref().unwrap_or(&task.spec), task.priority.max(priority(a.first)), now()),
        )?;
        if a.title.is_some() || a.spec.is_some() {
            work::tell_those_on(tx, task.id, &who.name, &format!("{} is different now. Read it again: show {}.", task.id, task.id))?;
        }
    }
    let parts = split(tx, who, task, &a.tasks)?;
    let steps = a.state.map(|state| change_state(tx, who, task, state, note)).transpose()?.unwrap_or_default();
    tx.ring(Topic::Tasks);
    Ok(reply! { "task": line(tx, &tx.task(task.id)?, "")?, "parts": parts }.and(steps))
}

/// What of it is on its way to trunk still lands, unless nobody wants it any more. The reply says so.
fn change_state(tx: &Tx, who: &Caller, task: &Task, state: TaskWord, note: &str) -> Result<Reply> {
    let wants = match state {
        TaskWord::Done => Some("what came out of it"),
        TaskWord::Cancelled => Some("why nobody needs it any more"),
        // Whoever only gives back what they are on themselves owes nobody a reason.
        TaskWord::Open => task.agent.as_ref().filter(|agent| **agent != who.name).map(|_| "why it goes back to the team"),
    };
    if let Some(wants) = wants.filter(|_| note.is_empty() && task.state.word() != state.word()) {
        return Err(err!("bad_input", "Say in \"note\" {wants}.").next(format!("task {} --state {state} --note <{wants}>. A task that changes files closes by itself when its work lands.", task.id)));
    }
    let steps: Vec<Submission> = tx.all("WHERE task = ?1 AND state = 'open' ORDER BY id", (task.id,))?;
    let at_work: Vec<Workspace> = tx.all("WHERE task = ?1 AND state = 'active'", (task.id,))?;
    if state == TaskWord::Done {
        // Nobody would ever look for them again.
        for w in at_work.iter().filter(|w| w.agent == who.name) {
            let files = landing::not_handed_in(tx, w)?;
            if !files.is_empty() {
                let first = if work::current(tx, &who.name)?.is_some_and(|now| now.id == w.id) { String::new() } else { format!("They aren't in your directory now: start {} brings them back. ", task.id) };
                return Err(err!("not_landed", "{} has edits of yours that aren't on their way to trunk: {}.", task.id, some(&files, 10)).status(409).next(format!("{first}Land them, which closes the task too. Or take back what nobody needs: undo <path>.")));
            }
        }
    }
    let kept: Vec<WorkspaceId> = at_work.iter().filter(|w| w.has_edits()).map(|w| w.id).collect();
    // Whoever says that it is done has handed in the last of it, so it ends when that has landed.
    let last = steps.last().filter(|last| state == TaskWord::Done && at_work.iter().any(|w| w.id == last.workspace));
    tx.run("UPDATE submissions SET more = id IS NOT ?2 WHERE task = ?1 AND state = 'open'", (task.id, last.map(|s| s.id)))?;
    let ends = last.map(|last| format!("The task is done when {} has landed.", last.id));
    for w in at_work {
        if !note.is_empty() {
            tx.run("UPDATE workspaces SET note = ?1 WHERE id = ?2", (note, w.id))?;
        }
        let goes_on = last.is_some_and(|last| last.workspace == w.id);
        if !goes_on {
            work::close(tx, &w, WorkState::Closed)?;
            if state != TaskWord::Open && !w.has_edits() {
                taken::left_alone(tx, &w)?;
            }
        }
        if w.agent != who.name {
            let what = if state == TaskWord::Open { "gave it back to the team".into() } else { format!("closed it as {state}") };
            let text = match &ends {
                Some(ends) if goes_on => format!("{} \"{}\" needs nothing more. {} {what}{}. {ends}", task.id, task.title, who.name, because(note)),
                _ => format!("{} \"{}\" isn't yours any more. {} {what}{}. Your edits are kept in {}.", task.id, task.title, who.name, because(note), w.id),
            };
            talk::tell(tx, &[&w.agent], &text, Some(task.id))?;
        }
    }
    match state {
        TaskWord::Cancelled => {
            let back = cancel(tx, &who.name, task, note)?;
            return Ok(reply! { "taken_back": some(&back, 10), "edits_kept_in": some(&kept, 10), "still_open": left_over(tx, task)? });
        }
        TaskWord::Open => {
            open(tx, task.id)?;
            tx.event("given_back", &who.name, task.id, note)?;
        }
        // A second time it is nothing new.
        TaskWord::Done if task.state == TaskState::Done => {}
        TaskWord::Done if ends.is_none() => finish(tx, task.id, &who.name, note)?,
        TaskWord::Done => _ = tx.run("UPDATE tasks SET result = ?1 WHERE id = ?2", (note, task.id))?,
    }
    let ids: Vec<SubmissionId> = steps.iter().map(|s| s.id).collect();
    let left = if state == TaskWord::Done { left_over(tx, task)? } else { None };
    Ok(reply! { "on_the_way": some(&ids, 10), "still_open": left, "next": ends })
}

/// What only this one has waited for. Whether somebody still wants that, only the reader can tell.
fn left_over(view: &View, task: &Task) -> Result<Option<String>> {
    let left: Vec<Task> = view.all(
        &format!("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 AND tasks.state = 'open'
           AND NOT EXISTS (SELECT 1 FROM task_needs o JOIN tasks t ON t.id = o.task WHERE o.needs = tasks.id AND o.task <> ?1 AND t.{TO_DO}) ORDER BY tasks.id"),
        (task.id,),
    )?;
    Ok((!left.is_empty()).then(|| format!("{}. Nothing else waits for that, so cancel what nobody needs any more.", some(left.iter().map(|t| format!("{} {}", t.id, short(&t.title, 60))), 10))))
}

fn because(note: &str) -> String {
    if note.is_empty() { String::new() } else { format!(": {}", note.trim_end_matches('.')) }
}

/// Somebody is on it now. That is nothing new about the task itself: whoever has given it back
/// isn't asked again because somebody else has it, or gives it back too.
pub fn take(tx: &Tx, task: TaskId, agent: &str) -> Result<()> {
    tx.run("UPDATE tasks SET state = 'taken', agent = ?1 WHERE id = ?2", (agent, task)).map(drop)
}

/// Puts a task back for others to take. What is over stays over, whatever still happens to its work.
pub fn free(tx: &Tx, task: TaskId) -> Result<()> {
    if tx.task(task)?.is_over() { Ok(()) } else { open(tx, task) }
}

/// Somebody has said that it isn't over, so anybody can take it again.
pub fn open(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run("UPDATE tasks SET updated = CASE state WHEN 'taken' THEN updated ELSE ?2 END, state = 'open', agent = NULL, result = '' WHERE id = ?1", (task, now()))?;
    tx.ring(Topic::Tasks);
    Ok(())
}

/// A task is done: its work has landed, or there was nothing to land.
pub fn finish(tx: &Tx, id: TaskId, agent: &str, result: &str) -> Result<()> {
    let task = tx.task(id)?;
    tx.run("UPDATE tasks SET state = 'done', agent = ?1, result = ?2, updated = ?3 WHERE id = ?4", (agent, result, now(), id))?;
    talk::over(tx, id)?;
    tx.event("done", agent, id, result)?;
    // What the hub itself has added interests nobody any more.
    if task.made_by != agent && !task.made_by.is_empty() {
        talk::tell(tx, &[&task.made_by], &format!("{id} \"{}\" is done: {result}", task.title), Some(id))?;
    }
    tx.ring(Topic::Tasks);
    Ok(())
}

/// Nobody wants it any more, nor what of it is on its way: that is taken back, and returned.
pub fn cancel(tx: &Tx, by: &str, task: &Task, why: &str) -> Result<Vec<SubmissionId>> {
    tx.run("UPDATE tasks SET state = 'cancelled', agent = NULL, result = ?1, updated = ?2 WHERE id = ?3", (why, now(), task.id))?;
    talk::over(tx, task.id)?;
    tx.event("cancelled", by, task.id, why)?;
    let mut back = vec![];
    for w in tx.column("SELECT DISTINCT workspace FROM submissions WHERE task = ?1 AND state = 'open'", (task.id,))? {
        back.extend(landing::withdraw(tx, w, SubmissionId(0))?.iter().map(|s| s.id));
    }
    for t in tx.all::<Task>(&format!("JOIN task_needs n ON n.task = tasks.id WHERE n.needs = ?1 AND tasks.{TO_DO}"), (task.id,))? {
        let mut to: Vec<&str> = [Some(&t.made_by), t.agent.as_ref()].into_iter().flatten().map(String::as_str).filter(|name| *name != by).collect();
        to.dedup();
        to.retain(|name| tx.agent(name).is_ok_and(|agent| agent.is_some_and(|agent| !agent.person)));
        let text = format!("{0} \"{1}\" doesn't wait for {2} any more, which was cancelled{3}. If it needs something else now: task {0} --needs <ids>.", t.id, t.title, task.id, because(why));
        talk::tell(tx, &to, &text, Some(t.id))?;
    }
    Ok(back)
}

// --- Choosing ---

/// Something still comes of it. Nobody waits for what was cancelled.
const TO_DO: &str = "state IN ('open', 'taken')";

/// Tasks that must be done before this one can begin.
pub fn unmet(view: &View, task: TaskId) -> Result<Vec<Task>> {
    view.all(&format!("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 AND tasks.{TO_DO} ORDER BY tasks.id"), (task,))
}

/// The task that is over when this lands. A step doesn't end it, nor does what its author has done
/// for it while others are still on its parts, unless somebody has said that it is done.
pub fn ended_by(view: &View, s: &Submission) -> Result<Option<Task>> {
    let Some(task) = s.task.filter(|_| !s.more).map(|id| view.task(id)).transpose()? else { return Ok(None) };
    Ok(if !task.result.is_empty() || unmet(view, task.id)?.is_empty() { Some(task) } else { None })
}

/// This comes before everything else: others can't go on.
pub fn is_urgent(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run("UPDATE tasks SET priority = 100 WHERE id = ?1", (task,)).map(drop)
}

/// How many tasks that matter equally are compared.
const CHOICE: usize = 30;

// Explicit index hint keeps SQLite walking `tasks_open` in priority order and stopping at LIMIT.
const PICK_OPEN_REST: &str = "INDEXED BY tasks_open
 WHERE tasks.state = 'open' AND (tasks.made_by <> ?2 OR tasks.priority > 1)
   AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.state IN ('open', 'taken'))
   AND NOT EXISTS (SELECT 1 FROM workspaces w INDEXED BY workspaces_task WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
     AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
 ORDER BY tasks.priority DESC, tasks.id
 LIMIT ?3";

const PICK_BELOW_REST: &str = "WHERE tasks.state = 'open'
   AND tasks.id IN (
     WITH RECURSIVE below(id) AS (SELECT needs FROM task_needs WHERE task = ?2 UNION SELECT n.needs FROM task_needs n JOIN below ON n.task = below.id)
     SELECT id FROM below)
   AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.state IN ('open', 'taken'))
   AND NOT EXISTS (SELECT 1 FROM workspaces w INDEXED BY workspaces_task WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
     AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
 ORDER BY tasks.priority DESC, tasks.id
 LIMIT ?3";

// Explicit index hint and join order keep SQLite on active workspaces -> edits_workspace -> paths PK.
const ACTIVE_EDITS_SQL: &str = "SELECT w.id, w.agent, p.path
 FROM workspaces w INDEXED BY workspaces_active
 CROSS JOIN edits e ON e.workspace = w.id
 CROSS JOIN paths p ON p.id = e.path
 WHERE w.state = 'active' AND w.review IS NULL AND w.agent <> ?1";

/// Path-segment trie over active edited paths matching SQL's
/// `p = named OR (p > named || '/' AND p < named || '0')` in linear time.
struct ActivePaths<'a> {
    children: HashMap<(usize, &'a str), usize>,
    /// Strictly increasing workspace indices matching each node's exact path or a file beneath it.
    workspaces: Vec<Vec<usize>>,
}

impl<'a> ActivePaths<'a> {
    fn build(by_workspace: &'a [Vec<String>]) -> Self {
        let total: usize = by_workspace.iter().map(Vec::len).sum();
        let mut children = HashMap::with_capacity(total);
        let mut workspaces = Vec::with_capacity(total + 1);
        workspaces.push(vec![]);
        for (ws_idx, paths) in by_workspace.iter().enumerate() {
            for path in paths {
                let mut node = 0;
                let mut parts = path.split('/').peekable();
                let mut rest = path.len();
                while let Some(part) = parts.next() {
                    rest -= part.len();
                    let next = *children.entry((node, part)).or_insert_with(|| {
                        let id = workspaces.len();
                        workspaces.push(vec![]);
                        id
                    });
                    // Exact match or strict child (at least one byte after the '/').
                    if parts.peek().is_none() || rest > 1 {
                        let list = &mut workspaces[next];
                        if list.last() != Some(&ws_idx) {
                            list.push(ws_idx);
                        }
                    }
                    rest = rest.saturating_sub(1);
                    node = next;
                }
            }
        }
        Self { children, workspaces }
    }

    fn lookup(&self, named: &str) -> Option<&[usize]> {
        let mut node = 0;
        for part in named.split('/') {
            node = *self.children.get(&(node, part))?;
        }
        Some(&self.workspaces[node])
    }
}

/// The best task to begin: what is urgent comes first, then what is far from everyone else's edits. Only what belongs to `below` if that is given.
/// One that this agent has given back only comes up again when something has happened to it since,
/// such as its parts being done.
pub fn pick(view: &View, who: &Caller, below: Option<TaskId>) -> Result<Option<Task>> {
    let mut best: Vec<Task> = match below {
        None => view.all(PICK_OPEN_REST, (&who.name, FROM_ELSEWHERE, CHOICE as i64))?,
        Some(goal) => view.all(PICK_BELOW_REST, (&who.name, goal, CHOICE as i64))?,
    };
    if let Some(top) = best.first().map(|task| task.priority) {
        best.retain(|task| task.priority == top);
    }
    if best.len() < 2 {
        return Ok(best.pop());
    }
    let active_edits: Vec<(WorkspaceId, String, String)> = view.rows(ACTIVE_EDITS_SQL, (&who.name,))?;
    let mut here: HashMap<String, bool> = HashMap::new();
    let mut ws_map: HashMap<WorkspaceId, usize> = HashMap::new();
    let mut by_workspace: Vec<Vec<String>> = vec![];
    for (ws, agent, path) in active_edits {
        let present = match here.get(&agent) {
            Some(&present) => present,
            None => {
                let present = view.project.is_here(&agent);
                here.insert(agent, present);
                present
            }
        };
        if !present {
            continue;
        }
        let idx = *ws_map.entry(ws).or_insert_with(|| {
            let idx = by_workspace.len();
            by_workspace.push(vec![]);
            idx
        });
        by_workspace[idx].push(path);
    }
    if by_workspace.is_empty() {
        return Ok(best.into_iter().next());
    }
    let active = ActivePaths::build(&by_workspace);
    let mut seen = vec![0u32; by_workspace.len()];
    let mut stamp = 0u32;
    let mut picked: Option<(usize, Task)> = None;
    for task in best {
        let paths = names::paths(&format!("{} {}", task.title, task.spec));
        if paths.is_empty() {
            return Ok(Some(task));
        }
        stamp += 1;
        let best_count = picked.as_ref().map_or(usize::MAX, |(count, _)| *count);
        let stop = best_count.min(by_workspace.len());
        let mut overlap = 0usize;
        'paths: for named in &paths {
            if let Some(ws_list) = active.lookup(named) {
                for &ws_idx in ws_list {
                    if seen[ws_idx] != stamp {
                        seen[ws_idx] = stamp;
                        overlap += 1;
                        if overlap >= stop {
                            break 'paths;
                        }
                    }
                }
            }
        }
        if overlap == 0 {
            return Ok(Some(task));
        }
        if overlap < best_count {
            picked = Some((overlap, task));
        }
    }
    Ok(picked.map(|(_, task)| task))
}

const MORE_MAY_COME_SQL: &str = "SELECT EXISTS (SELECT 1 FROM tasks t INDEXED BY tasks_open JOIN task_needs n ON n.task = t.id JOIN tasks needed ON needed.id = n.needs WHERE t.state = 'open' AND needed.state IN ('open', 'taken'))
     OR EXISTS (SELECT 1 FROM submissions INDEXED BY submissions_open WHERE state = 'open' AND agent = ?1)
     OR ?2 AND EXISTS (SELECT 1 FROM tasks INDEXED BY tasks_taken WHERE state = 'taken')";
const TAKEN_AGENTS_SQL: &str = "SELECT agent FROM tasks INDEXED BY tasks_taken WHERE state = 'taken' AND agent IS NOT NULL";

/// Whether something may come up for an agent that has nothing to do: a task waits for others who are
/// at it, what it has handed in, or others will, needs it, or whoever
/// is on a task seems to be gone and leaves it to the others in a moment.
pub fn more_may_come(view: &View, who: &Caller) -> Result<bool> {
    let found: bool = view.value(MORE_MAY_COME_SQL, (&who.name, view.project.policy().approvals > 0))?.unwrap_or_default();
    if found {
        return Ok(true);
    }
    let busy: Vec<String> = view.column(TAKEN_AGENTS_SQL, ())?;
    Ok(busy.iter().any(|agent| view.project.seems_gone(agent)))
}

// --- Telling ---

/// What nobody is on, the most urgent first.
pub fn untaken(view: &View) -> Result<Vec<Task>> {
    view.all("WHERE state = 'open' ORDER BY priority DESC, id LIMIT 100", ())
}

/// A task in one line.
pub fn line(view: &View, task: &Task, was_there: &str) -> Result<String> {
    let state = match task.state {
        TaskState::Open => match unmet(view, task.id)? {
            waits_for if waits_for.is_empty() && task.made_by == FROM_ELSEWHERE && task.priority < 2 => format!("{FROM_ELSEWHERE}, only if your person wants it"),
            waits_for if waits_for.is_empty() => "ready".into(),
            waits_for => format!("waits for {}", some(waits_for.iter().map(|t| t.id), 5)),
        },
        TaskState::Taken => format!("{} is on it", task.agent.as_ref().map_or_else(|| Ok("somebody".into()), |agent| called::by(view, agent))?),
        state => state.to_string(),
    };
    Ok(format!("{} {} ({state}{})", task.id, task.title, was_there))
}

/// Everything about a task, for someone who is about to work on it.
pub fn describe(view: &View, task: &Task, reader: &str) -> Result<Reply> {
    let builds_on: Vec<Change> = view.all("JOIN task_needs n ON n.needs = changes.task WHERE n.task = ?1 ORDER BY changes.id DESC LIMIT 10", (task.id,))?;
    Ok(reply! {
        "task": format!("{} {}", task.id, task.title),
        "spec": &task.spec,
        "result": &task.result,
        // Of many, what they did is enough. Why is in each.
        "builds_on": builds_on.iter().map(|c| Ok(if builds_on.len() > 3 { change_line(view, c)? } else { format!("{}. {}", change_line(view, c)?, short(&c.why, 300)) })).collect::<Result<Vec<_>>>()?,
        "messages": chat::about_task(view, task.id, reader)?,
    })
}

/// The files a task is about: what it names, and what was edited for it.
pub fn about(task: &Task, edited: &[String]) -> Vec<String> {
    let named = names::paths(&format!("{} {}", task.title, task.spec));
    let more = edited.iter().filter(|path| !named.contains(path)).cloned().collect();
    [named, more].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use crate::team::{Newcomer, PATIENCE};
    use knujia_core::objects::EMPTY_TREE;
    use std::time::{Duration, Instant};

    /// Verbatim copy of original `tasks::pick` used as an oracle for differential tests.
    fn pick_original(view: &View, who: &Caller, below: Option<TaskId>) -> Result<Option<Task>> {
        let ready: Vec<TaskId> = view.column(
            &format!(
                "SELECT tasks.id FROM tasks
                 WHERE tasks.state = 'open' AND (tasks.made_by <> ?3 OR tasks.priority > 1 OR ?2 IS NOT NULL)
                   AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.{TO_DO})
                   AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
                     AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
                   AND (?2 IS NULL OR tasks.id IN (
                     WITH RECURSIVE below(id) AS (SELECT needs FROM task_needs WHERE task = ?2 UNION SELECT n.needs FROM task_needs n JOIN below ON n.task = below.id) SELECT id FROM below))
                 ORDER BY tasks.priority DESC, tasks.id"
            ),
            (&who.name, below, FROM_ELSEWHERE),
        )?;
        let mut best = vec![];
        for id in ready {
            let task = view.task(id)?;
            if best.first().is_some_and(|first: &Task| first.priority != task.priority) || best.len() == CHOICE {
                break;
            }
            best.push(task);
        }
        if best.len() < 2 {
            return Ok(best.pop());
        }
        let mut free = vec![];
        for task in best {
            let paths = names::paths(&format!("{} {}", task.title, task.spec));
            free.push((crate::near::others(view, &who.name, Some(&paths))?.len(), task));
        }
        Ok(free.into_iter().min_by_key(|(others, _)| *others).map(|(_, task)| task))
    }

    fn insert_task(tx: &Tx, title: &str, spec: &str, priority: u32, state: &str, made_by: &str, updated: i64) -> Result<TaskId> {
        Ok(TaskId(tx.insert(
            "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, ?6)",
            (title, spec, priority, state, made_by, updated),
        )?))
    }

    fn insert_workspace(tx: &Tx, agent: &str, task: Option<TaskId>, review: Option<SubmissionId>, state: &str, updated: i64) -> Result<WorkspaceId> {
        Ok(WorkspaceId(tx.insert(
            "INSERT INTO workspaces (agent, task, review, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5, '', '[]', ?6, ?6)",
            (agent, task, review, state, *EMPTY_TREE, updated),
        )?))
    }

    fn add_edit(tx: &Tx, ws: WorkspaceId, path: &str) -> Result<()> {
        let pid = tx.path_id(path)?;
        tx.run("INSERT OR IGNORE INTO edits (path, workspace) VALUES (?1, ?2)", (pid, ws))?;
        Ok(())
    }

    fn insert_submission(tx: &Tx, ws: WorkspaceId, agent: &str) -> Result<SubmissionId> {
        Ok(SubmissionId(tx.insert(
            "INSERT INTO submissions (workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
             VALUES (?1, ?2, '', ?3, 1, ?3, ?3, 's', 'w', '', '[]', 0, 'open', '{}', 1, 1)",
            (ws, agent, *EMPTY_TREE),
        )?))
    }

    fn assert_same(project: &Project, who: &Caller, below: Option<TaskId>, label: &str) {
        project
            .read(|view| {
                let got = pick(view, who, below)?;
                let want = pick_original(view, who, below)?;
                assert_eq!(got, want, "mismatch for {label} (who={}, below={below:?})", who.name);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn pick_matches_original_across_priorities_needs_closed_retries_and_below_trees() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("eq", &dir.path().join("eq.db")).unwrap();
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let ann = join("ann");
        let bob = join("bob");
        let cid = join("cid");

        let (goal_deep, goal_empty, goal_elsewhere, goal_big) = project
            .write(|tx| {
                // Active workspace for cid touching src/busy.rs so tie-breaking prefers non-overlapping tasks.
                let w_cid = insert_workspace(tx, "cid", None, None, "active", 100)?;
                add_edit(tx, w_cid, "src/busy.rs")?;

                // Priority 2 task blocked by an open need.
                let open_need = insert_task(tx, "Open need", "src/busy.rs", 1, "open", "ann", 10)?;
                let blocked_open = insert_task(tx, "Blocked by open", "src/a.rs", 2, "open", "ann", 10)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (blocked_open, open_need))?;

                // Priority 2 task blocked by a taken need.
                let taken_need = insert_task(tx, "Taken need", "src/busy.rs", 1, "taken", "ann", 10)?;
                let blocked_taken = insert_task(tx, "Blocked by taken", "src/b.rs", 2, "open", "ann", 10)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (blocked_taken, taken_need))?;

                // Priority 2 task whose needs are done/cancelled (ready!), but ann closed it at t=50 >= task.updated(40) and need.updated(30).
                let done_need = insert_task(tx, "Done need", "", 1, "done", "ann", 30)?;
                let cancelled_need = insert_task(tx, "Cancelled need", "", 1, "cancelled", "ann", 25)?;
                let closed_for_ann = insert_task(tx, "Closed for ann", "src/c.rs", 2, "open", "ann", 40)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2), (?1, ?3)", (closed_for_ann, done_need, cancelled_need))?;
                insert_workspace(tx, "ann", Some(closed_for_ann), None, "closed", 50)?;

                // Priority 2 task ann closed at t=50, but task.updated = 60 -> ready again for ann!
                let updated_after_close = insert_task(tx, "Updated after close", "src/busy.rs", 2, "open", "ann", 60)?;
                insert_workspace(tx, "ann", Some(updated_after_close), None, "closed", 50)?;

                // Priority 2 task ann closed at t=50, task.updated = 40, but done need updated at t=70 -> ready again for ann!
                let fresh_need = insert_task(tx, "Fresh done need", "", 1, "done", "bob", 70)?;
                let need_updated = insert_task(tx, "Need updated after close", "src/free.rs", 2, "open", "ann", 40)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (need_updated, fresh_need))?;
                insert_workspace(tx, "ann", Some(need_updated), None, "closed", 50)?;

                // Priority 2 task with a `lost` workspace by ann -> still ready for ann!
                let lost_by_ann = insert_task(tx, "Lost by ann", "src/lost.rs", 2, "open", "ann", 40)?;
                insert_workspace(tx, "ann", Some(lost_by_ann), None, "lost", 999)?;

                // FROM_ELSEWHERE tasks: priority 1 (skipped without below) vs priority 2 (eligible).
                let gh_low = insert_task(tx, "GitHub low", "src/gh.rs", 1, "open", FROM_ELSEWHERE, 10)?;
                let _gh_high = insert_task(tx, "GitHub high", "src/busy.rs", 2, "open", FROM_ELSEWHERE, 10)?;

                // Multi-level diamond goal tree (including intermediate done/taken nodes).
                let goal_deep = insert_task(tx, "Deep goal", "", 1, "taken", "ann", 10)?;
                let mid_a = insert_task(tx, "Mid A", "", 1, "open", "ann", 10)?;
                let mid_b = insert_task(tx, "Mid B", "", 1, "done", "ann", 10)?;
                let leaf_shared = insert_task(tx, "Shared leaf", "src/busy.rs", 1, "open", "ann", 10)?;
                let leaf_free = insert_task(tx, "Free leaf", "src/quiet.rs", 1, "open", "ann", 10)?;
                tx.run(
                    "INSERT INTO task_needs (task, needs) VALUES (?1, ?2), (?1, ?3), (?2, ?4), (?3, ?4), (?3, ?5)",
                    (goal_deep, mid_a, mid_b, leaf_shared, leaf_free),
                )?;

                // Goal with no needs at all.
                let goal_empty = insert_task(tx, "Empty goal", "", 1, "taken", "ann", 10)?;

                // Goal whose only child is FROM_ELSEWHERE priority 1.
                let goal_elsewhere = insert_task(tx, "Elsewhere goal", "", 1, "taken", "ann", 10)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (goal_elsewhere, gh_low))?;

                // Goal with > CHOICE (40) equal-priority descendants where #31..#40 have 0 overlap and #1..#30 overlap cid.
                let goal_big = insert_task(tx, "Big goal", "", 1, "taken", "ann", 10)?;
                for i in 0..40 {
                    let spec = if i < 30 { "src/busy.rs" } else { "src/uncontended.rs" };
                    let child = insert_task(tx, &format!("Big child {i}"), spec, 1, "open", "ann", 10)?;
                    tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (goal_big, child))?;
                }

                Ok((goal_deep, goal_empty, goal_elsewhere, goal_big))
            })
            .unwrap();

        for who in [&ann, &bob, &cid] {
            assert_same(&project, who, None, "no below");
            assert_same(&project, who, Some(goal_deep), "deep diamond goal");
            assert_same(&project, who, Some(goal_empty), "empty goal");
            assert_same(&project, who, Some(goal_elsewhere), "elsewhere goal");
            assert_same(&project, who, Some(goal_big), "goal exceeding CHOICE");
            assert_same(&project, who, Some(TaskId(999_999)), "missing goal");
        }

        // Single-candidate priority 100 fast path.
        project
            .write(|tx| {
                insert_task(tx, "Urgent solo", "src/busy.rs", 100, "open", "ann", 100)?;
                Ok(())
            })
            .unwrap();
        assert_same(&project, &ann, None, "single top priority");
        assert_same(&project, &bob, None, "single top priority bob");
    }

    #[test]
    fn pick_matches_original_across_overlap_boundaries_presence_reviews_and_multi_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("ov", &dir.path().join("ov.db")).unwrap();
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let ann = join("ann");
        let bob = join("bob");
        let cid = join("cid");
        let dan = join("dan");
        let away_ended = join("away_ended");
        let away_silent = join("away_silent");

        // Make away_silent time out via PATIENCE, then refresh everyone else; then end away_ended.
        project.let_pass(PATIENCE + Duration::from_secs(5));
        for who in [&ann, &bob, &cid, &dan, &away_ended] {
            project.meet(who, true).unwrap();
        }
        project.memory.presence.has_ended(&away_ended);
        project.let_pass(Duration::from_secs(15));
        assert!(!project.is_here(&away_silent.name));
        assert!(!project.is_here(&away_ended.name));
        assert!(project.is_here(&bob.name) && project.is_here(&cid.name) && project.is_here(&dan.name));

        project
            .write(|tx| {
                // Caller's own workspace (must be ignored for ann, counted for bob).
                let w_ann = insert_workspace(tx, "ann", None, None, "active", 10)?;
                add_edit(tx, w_ann, "src/own.rs")?;

                // Two separate active workspaces for bob (must count as 2 workspaces!).
                let w_bob1 = insert_workspace(tx, "bob", None, None, "active", 10)?;
                let w_bob2 = insert_workspace(tx, "bob", None, None, "active", 10)?;
                // Multiple edits in w_bob1 under `src` (must still count only ONCE for w_bob1!).
                for p in ["src/a.rs", "src/sub/b.rs", "src/sub/c.rs", "src/ä/ö.rs", "src/", "/leading", "/", "", "a//b"] {
                    add_edit(tx, w_bob1, p)?;
                }
                add_edit(tx, w_bob2, "src/a.rs")?;

                // Active workspace for cid editing sibling `src2/x.rs`, `src-old/x.rs`, `src.rs`, `only_slash/`, `dbl_slash//file`.
                let w_cid = insert_workspace(tx, "cid", None, None, "active", 10)?;
                for p in ["src2/x.rs", "src-old/x.rs", "src.rs", "only_slash/", "dbl_slash//file"] {
                    add_edit(tx, w_cid, p)?;
                }

                // Active review workspace for dan (must be ignored!).
                let w_sub = insert_workspace(tx, "bob", None, None, "closed", 10)?;
                let sub = insert_submission(tx, w_sub, "bob")?;
                let w_dan_rev = insert_workspace(tx, "dan", None, Some(sub), "active", 10)?;
                add_edit(tx, w_dan_rev, "only_review/file.rs")?;

                // Away agents editing `away/file.rs` (must be ignored!).
                let w_away1 = insert_workspace(tx, "away_ended", None, None, "active", 10)?;
                let w_away2 = insert_workspace(tx, "away_silent", None, None, "active", 10)?;
                add_edit(tx, w_away1, "away/file.rs")?;
                add_edit(tx, w_away2, "away/file.rs")?;

                // Candidates exercising every path boundary & tie-breaking rule.
                let specs = [
                    ("Overlap two bob ws", "Edit src/a.rs and src/sub/b.rs"),
                    ("Overlap dir src", "Touch src/"),
                    ("Overlap unicode", "Fix src/ä"),
                    ("Overlap slash root", "Check /"),
                    ("Overlap double slash", "Fix a//b and dbl_slash/"),
                    ("Non-matching trailing slash dir", "Check only_slash/"),
                    ("Non-matching sibling", "Check src2/"),
                    ("Overlap only review", "Fix only_review/file.rs"),
                    ("Overlap only away", "Fix away/file.rs"),
                    ("Overlap own", "Fix src/own.rs"),
                    ("No paths at all", "Plain prose without any path"),
                    ("Second no paths", "Also plain prose"),
                ];
                for (title, spec) in specs {
                    insert_task(tx, title, spec, 2, "open", "ann", 10)?;
                }
                Ok(())
            })
            .unwrap();

        // Check with all candidates, then remove zero-overlap winners one by one so higher overlap tie-breaks are exercised too.
        for step in 0..13 {
            for who in [&ann, &bob, &cid, &dan] {
                assert_same(&project, who, None, &format!("overlap step {step}"));
            }
            let picked = project.read(|view| pick_original(view, &ann, None)).unwrap();
            let Some(task) = picked else { break };
            project.write(|tx| tx.run("UPDATE tasks SET state = 'done' WHERE id = ?1", (task.id,))).unwrap();
        }
    }

    #[test]
    fn pick_matches_original_when_no_other_active_workspaces_exist() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("zero", &dir.path().join("zero.db")).unwrap();
        let ann = project.join(&Newcomer { name: Some("ann".into()), ..Newcomer::default() }).unwrap();
        project
            .write(|tx| {
                for i in 0..5 {
                    insert_task(tx, &format!("T{i}"), &format!("crates/hub/src/f{i}.rs"), 2, "open", "ann", 10)?;
                }
                Ok(())
            })
            .unwrap();
        assert_same(&project, &ann, None, "0 active workspaces");
    }

    #[test]
    fn pick_queries_use_indexes_without_full_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("eqp", &dir.path().join("eqp.db")).unwrap();

        let explain = |sql: &str, params: (&str, &str, i64)| -> Vec<String> {
            project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap()
        };

        let check = |stage: &str| {
            let open_sql = crate::project::select::<Task>(PICK_OPEN_REST);
            let open_eqp = explain(&open_sql, ("ann", FROM_ELSEWHERE, CHOICE as i64));
            let open_joined = open_eqp.join("\n");
            println!("=== EQP PICK_OPEN ({stage}) ===\n{open_joined}");
            assert!(open_joined.contains("USING INDEX tasks_open"), "{open_joined}");
            assert!(!open_joined.contains("USE TEMP B-TREE FOR ORDER BY"), "{open_joined}");
            assert!(open_joined.contains("SEARCH w USING INDEX workspaces_task"), "{open_joined}");
            for line in &open_eqp {
                if line.starts_with("SCAN tasks") {
                    assert!(line.contains("USING INDEX tasks_open"), "unexpected full scan on tasks: {line}\n{open_joined}");
                }
                assert!(!line.starts_with("SCAN w") && !line.starts_with("SCAN workspaces"), "unexpected full scan on workspaces: {line}\n{open_joined}");
            }

            let below_sql = crate::project::select::<Task>(PICK_BELOW_REST);
            let below_eqp: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {below_sql}"), ("ann", TaskId(1), CHOICE as i64))?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            let below_joined = below_eqp.join("\n");
            println!("=== EQP PICK_BELOW ({stage}) ===\n{below_joined}");
            assert!(
                below_joined.contains("SEARCH tasks USING INTEGER PRIMARY KEY") || below_joined.contains("USING INDEX tasks_open"),
                "{below_joined}"
            );
            assert!(below_joined.contains("SEARCH w USING INDEX workspaces_task"), "{below_joined}");
            for line in &below_eqp {
                assert!(!line.starts_with("SCAN tasks") || line.contains("USING INDEX tasks_open"), "unexpected full scan on tasks: {line}\n{below_joined}");
                assert!(!line.starts_with("SCAN w") && !line.starts_with("SCAN workspaces"), "unexpected full scan on workspaces: {line}\n{below_joined}");
            }

            let edits_eqp: Vec<String> = project
                .read(|view| {
                    let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {ACTIVE_EDITS_SQL}"), ("ann",))?;
                    Ok(rows.into_iter().map(|(_, _, _, detail)| detail).collect())
                })
                .unwrap();
            let edits_joined = edits_eqp.join("\n");
            println!("=== EQP ACTIVE_EDITS ({stage}) ===\n{edits_joined}");
            assert!(edits_joined.contains("USING INDEX workspaces_active"), "{edits_joined}");
            assert!(
                edits_joined.contains("SEARCH e USING COVERING INDEX edits_workspace") || edits_joined.contains("SEARCH e USING INDEX edits_workspace"),
                "{edits_joined}"
            );
            assert!(edits_joined.contains("SEARCH p USING INTEGER PRIMARY KEY"), "{edits_joined}");
            for line in &edits_eqp {
                if line.starts_with("SCAN w") || line.starts_with("SCAN workspaces") {
                    assert!(line.contains("workspaces_active"), "unexpected full scan on workspaces: {line}\n{edits_joined}");
                }
                assert!(!line.starts_with("SCAN p") && !line.starts_with("SCAN paths"), "unexpected full scan on paths: {line}\n{edits_joined}");
                assert!(!line.starts_with("SCAN e") && !line.starts_with("SCAN edits"), "unexpected full scan on edits: {line}\n{edits_joined}");
            }
        };

        // Verify both before and after populating data + running ANALYZE.
        check("empty");
        project
            .write(|tx| {
                let goal = insert_task(tx, "Goal", "", 1, "taken", "ann", 1)?;
                for i in 0..300 {
                    let state = if i % 2 == 0 { "open" } else { "done" };
                    let id = insert_task(tx, &format!("T{i}"), "src/a.rs", (i % 3) as u32, state, "ann", 1)?;
                    if i < 20 {
                        tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (goal, id))?;
                    }
                    insert_workspace(tx, "ann", Some(id), None, "closed", 1)?;
                }
                for i in 0..500 {
                    tx.path_id(&format!("src/sub_{}/file_{i}.rs", i % 10))?;
                }
                let active_ws = insert_workspace(tx, "bob", None, None, "active", 1)?;
                add_edit(tx, active_ws, "src/sub_0/file_0.rs")?;
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check("populated+ANALYZE");
    }

    #[test]
    fn pick_handles_hostile_specs_and_deep_paths_in_linear_time() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("hostile", &dir.path().join("hostile.db")).unwrap();
        let ann = project.join(&Newcomer { name: Some("ann".into()), ..Newcomer::default() }).unwrap();
        let bob = project.join(&Newcomer { name: Some("bob".into()), ..Newcomer::default() }).unwrap();

        let deep_path: String = (0..2_000).map(|_| "a").collect::<Vec<_>>().join("/");
        let huge_spec: String = (0..5_000).map(|i| format!("src/f{i}.rs ")).collect();

        project
            .write(|tx| {
                let w_bob = insert_workspace(tx, &bob.name, None, None, "active", 10)?;
                add_edit(tx, w_bob, &deep_path)?;
                add_edit(tx, w_bob, "src/f0.rs")?;
                add_edit(tx, w_bob, "\0/weird/\u{0}")?;

                insert_task(tx, "Huge spec", &huge_spec, 2, "open", "ann", 10)?;
                insert_task(tx, "Deep prefix", "Touch a/a/a and \0/weird", 2, "open", "ann", 10)?;
                insert_task(tx, "Weird chars", "/// ::: () Ⅻ::ß", 2, "open", "ann", 10)?;
                Ok(())
            })
            .unwrap();

        let before = knujia_core::time::worked();
        assert_same(&project, &ann, None, "hostile inputs");
        assert!((knujia_core::time::worked() - before).as_secs() < 5, "{:?}", knujia_core::time::worked() - before);
    }

    #[test]
    fn pick_matches_original_on_random_scenarios() {
        const SEED: u64 = 0x5EED_7A5C_2027_0001;
        let mut rng = SEED;
        let mut next_u64 = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let path_pool = [
            "src",
            "src/a.rs",
            "src/b.rs",
            "src/sub/c.rs",
            "src2/a.rs",
            "src-old/a.rs",
            "src.rs",
            "src/",
            "crates/hub",
            "crates/hub/src",
            "crates/hub/src/tasks.rs",
            "crates/core/src/lib.rs",
            "docs/guide.md",
            "a//b",
            "/",
            "/root.rs",
            "src/ä/ö.rs",
        ];

        for trial in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("rand", &dir.path().join("rand.db")).unwrap();
            let agent_names = ["ann", "bob", "cid", "dan", "eva"];
            let mut callers = vec![];
            for name in agent_names {
                callers.push(project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap());
            }
            // Randomly mark 1-2 agents as away.
            for c in &callers {
                if next_u64() % 4 == 0 {
                    project.memory.presence.has_ended(c);
                }
            }
            project.let_pass(Duration::from_secs(15));

            let (task_ids, goals) = project
                .write(|tx| {
                    let n_tasks = 20 + (next_u64() % 50) as usize;
                    let mut ids = Vec::with_capacity(n_tasks);
                    for i in 0..n_tasks {
                        let prio = match next_u64() % 10 {
                            0 => 100,
                            1..=3 => 2,
                            4..=8 => 1,
                            _ => 0,
                        };
                        let state = match next_u64() % 10 {
                            0..=6 => "open",
                            7 => "taken",
                            8 => "done",
                            _ => "cancelled",
                        };
                        let made_by = if next_u64() % 5 == 0 { FROM_ELSEWHERE } else { agent_names[(next_u64() as usize) % agent_names.len()] };
                        let updated = (10 + (next_u64() % 90)) as i64;
                        let n_paths = (next_u64() % 4) as usize;
                        let mut spec = String::new();
                        for _ in 0..n_paths {
                            spec.push_str(path_pool[(next_u64() as usize) % path_pool.len()]);
                            spec.push(' ');
                        }
                        let id = insert_task(tx, &format!("Task {i}"), &spec, prio, state, made_by, updated)?;
                        ids.push(id);
                    }
                    // Add random DAG edges (strictly from higher index to lower index -> acyclic).
                    for i in 1..ids.len() {
                        let deg = (next_u64() % 3) as usize;
                        for _ in 0..deg {
                            let dep = ids[(next_u64() as usize) % i];
                            tx.run("INSERT OR IGNORE INTO task_needs (task, needs) VALUES (?1, ?2)", (ids[i], dep))?;
                        }
                    }
                    // Add random active, closed, lost, and review workspaces + edits.
                    let sub_ws = insert_workspace(tx, "ann", None, None, "closed", 5)?;
                    let sub = insert_submission(tx, sub_ws, "ann")?;
                    let n_ws = 5 + (next_u64() % 20) as usize;
                    for _ in 0..n_ws {
                        let agent = agent_names[(next_u64() as usize) % agent_names.len()];
                        let state = match next_u64() % 4 {
                            0 | 1 => "active",
                            2 => "closed",
                            _ => "lost",
                        };
                        let task = (next_u64() % 2 == 0).then(|| ids[(next_u64() as usize) % ids.len()]);
                        let review = (state == "active" && next_u64() % 5 == 0).then_some(sub);
                        let updated = (10 + (next_u64() % 100)) as i64;
                        let ws = insert_workspace(tx, agent, task, review, state, updated)?;
                        if state == "active" {
                            let n_edits = (next_u64() % 5) as usize;
                            for _ in 0..n_edits {
                                add_edit(tx, ws, path_pool[(next_u64() as usize) % path_pool.len()])?;
                            }
                        }
                    }
                    let goals = vec![ids[ids.len() - 1], ids[ids.len() / 2], ids[0]];
                    Ok((ids, goals))
                })
                .unwrap();
            let _ = task_ids;

            for who in &callers {
                assert_same(&project, who, None, &format!("seed={SEED} trial={trial} below=None"));
                for &goal in &goals {
                    assert_same(&project, who, Some(goal), &format!("seed={SEED} trial={trial} below={goal}"));
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_tasks_pick() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("bench_pick", &dir.path().join("bench.db")).unwrap();
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let caller = join("picker");
        let mut active_agents = Vec::with_capacity(10);
        for i in 0..10 {
            active_agents.push(join(&format!("worker_{i}")));
        }
        let away = join("away_worker");
        project.memory.presence.has_ended(&away);
        project.let_pass(Duration::from_secs(15));

        let dirs = [
            "src",
            "src/net",
            "src/api",
            "crates/hub/src",
            "crates/hub/src/show",
            "crates/core/src",
            "crates/code/src",
            "crates/folder/src",
            "crates/git/src",
            "docs",
        ];

        let (goal_id, active_ws_ids) = project
            .write(|tx| {
                // 5,000 paths distributed across realistic directories.
                let mut all_paths = Vec::with_capacity(5_000);
                for i in 0..5_000usize {
                    let d = dirs[i % dirs.len()];
                    let sub = i % 20;
                    let path = format!("{d}/mod_{sub}/file_{i}.rs");
                    tx.path_id(&path)?;
                    all_paths.push(path);
                }

                // 2,000 closed historical workspaces.
                for i in 0..2_000usize {
                    insert_workspace(tx, &format!("worker_{}", i % 10), None, None, "closed", 50)?;
                }

                // 10 active present agents each editing 10 files across dirs (plus 1 away agent and 1 review ws).
                let mut active_ws_ids = Vec::with_capacity(10);
                for (a, agent) in active_agents.iter().enumerate() {
                    let ws = insert_workspace(tx, &agent.name, None, None, "active", 200)?;
                    active_ws_ids.push(ws);
                    for k in 0..10usize {
                        let idx = (a + k * 10) % all_paths.len();
                        add_edit(tx, ws, &all_paths[idx])?;
                    }
                }
                let away_ws = insert_workspace(tx, &away.name, None, None, "active", 200)?;
                add_edit(tx, away_ws, &all_paths[0])?;
                let sub_ws = insert_workspace(tx, "worker_0", None, None, "closed", 100)?;
                let sub = insert_submission(tx, sub_ws, "worker_0")?;
                let rev_ws = insert_workspace(tx, "worker_0", None, Some(sub), "active", 200)?;
                add_edit(tx, rev_ws, &all_paths[1])?;

                // 1,000 open tasks:
                // - 10 blocked by unmet open needs
                // - 10 previously closed by caller (updated >= task.updated)
                // - 50 ready at priority 2 mentioning directory paths (first 25 overlap 2-3 dirs, last 25 overlap 1 dir so all CHOICE=30 candidates are scored!)
                // - remaining open tasks at priority 1 (some FROM_ELSEWHERE)
                let blocker = insert_task(tx, "Blocker", "docs/readme.md", 1, "taken", "worker_0", 100)?;
                let mention = |d: &str| if d.contains('/') { d.to_string() } else { format!("{d}/") };
                let mut goal_children = vec![];
                for i in 0..1_000usize {
                    let d1 = mention(dirs[i % dirs.len()]);
                    let d2 = mention(dirs[(i + 1) % dirs.len()]);
                    let d3 = mention(dirs[(i + 2) % dirs.len()]);
                    let (prio, spec, made_by) = if i < 10 {
                        (2, format!("Blocked task in {d1} and {d2}"), "worker_0")
                    } else if i < 20 {
                        (2, format!("Retried task in {d1}"), "worker_0")
                    } else if i < 45 {
                        (2, format!("High prio task {i} touching {d1}, {d2}, and {d3}"), "worker_0")
                    } else if i < 70 {
                        (2, format!("High prio narrow task {i} touching {d1}"), "worker_0")
                    } else if i % 15 == 0 {
                        (1, format!("External task {i} in {d1}"), FROM_ELSEWHERE)
                    } else {
                        (1, format!("Backlog task {i} touching {d1} and {d2}"), "worker_0")
                    };
                    let id = insert_task(tx, &format!("Task {i}"), &spec, prio, "open", made_by, 100)?;
                    if i < 10 {
                        tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (id, blocker))?;
                    } else if i < 20 {
                        insert_workspace(tx, &caller.name, Some(id), None, "closed", 150)?;
                    }
                    if (500..540).contains(&i) {
                        goal_children.push(id);
                    }
                }

                // Multi-level goal tree covering 40 open tasks deep in the backlog.
                let goal = insert_task(tx, "Root goal", "", 1, "taken", "worker_0", 100)?;
                let mid1 = insert_task(tx, "Goal branch 1", "", 1, "open", "worker_0", 100)?;
                let mid2 = insert_task(tx, "Goal branch 2", "", 1, "open", "worker_0", 100)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2), (?1, ?3)", (goal, mid1, mid2))?;
                for (idx, child) in goal_children.into_iter().enumerate() {
                    let parent = if idx % 2 == 0 { mid1 } else { mid2 };
                    tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (parent, child))?;
                }

                tx.run("ANALYZE", ())?;
                Ok((goal, active_ws_ids))
            })
            .unwrap();

        let measure = |label: &str, below: Option<TaskId>| {
            // Warm up prepared statements once.
            let sample = project.read(|view| pick(view, &caller, below)).unwrap();
            assert!(sample.is_some(), "{label} picked nothing");
            let single_start = Instant::now();
            project.read(|view| pick(view, &caller, below)).unwrap();
            let single = single_start.elapsed();
            let iters: usize = if single > Duration::from_millis(20) {
                3
            } else if single > Duration::from_millis(2) {
                10
            } else {
                200
            };
            const RUNS: usize = 5;
            let mut runs_us = Vec::with_capacity(RUNS);
            for _ in 0..RUNS {
                let start = Instant::now();
                for _ in 0..iters {
                    let got = project.read(|view| pick(view, &caller, below)).unwrap();
                    std::hint::black_box(got);
                }
                runs_us.push(start.elapsed().as_secs_f64() * 1e6 / iters as f64);
            }
            let mut sorted = runs_us.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let median = sorted[sorted.len() / 2];
            eprintln!("BENCH {label:<36} iters={iters:<3} runs_us={runs_us:.1?} median_us={median:.1}");
        };

        measure("pick_no_below_1000_open_10_active", None);
        measure("pick_with_below_goal_1000_open", Some(goal_id));

        // Close active workspaces (keep historical closed workspaces and 5,000 paths) for 0-active benchmark.
        project
            .write(|tx| {
                for ws in &active_ws_ids {
                    tx.run("UPDATE workspaces SET state = 'closed' WHERE id = ?1", (*ws,))?;
                    tx.run("DELETE FROM edits WHERE workspace = ?1", (*ws,))?;
                }
                Ok(())
            })
            .unwrap();
        measure("pick_no_below_1000_open_0_active", None);
    }

    /// Verbatim copy of original `tasks::more_may_come` for differential equivalence tests.
    fn more_may_come_original(view: &View, who: &Caller) -> Result<bool> {
        let found: bool = view.value(
            "SELECT EXISTS (SELECT 1 FROM tasks t JOIN task_needs n ON n.task = t.id JOIN tasks needed ON needed.id = n.needs WHERE t.state = 'open' AND needed.state IN ('open', 'taken'))
                 OR EXISTS (SELECT 1 FROM submissions WHERE state = 'open' AND agent = ?1)
                 OR ?2 AND EXISTS (SELECT 1 FROM tasks WHERE state = 'taken')",
            (&who.name, view.project.policy().approvals > 0),
        )?.unwrap_or_default();
        let busy: Vec<String> = view.column("SELECT agent FROM tasks WHERE state = 'taken' AND agent IS NOT NULL", ())?;
        Ok(found || busy.iter().any(|agent| view.project.seems_gone(agent)))
    }

    #[test]
    fn more_may_come_matches_original_across_all_branches() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("mmc", &dir.path().join("mmc.db")).unwrap();
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let ann = join("ann");
        let bob = join("bob");

        let check = |label: &str| {
            for approvals in [0u32, 1] {
                project.set_policy(knujia_core::policy::Policy { approvals, ..Default::default() }).unwrap();
                project
                    .read(|view| {
                        for who in [&ann, &bob] {
                            assert_eq!(more_may_come(view, who)?, more_may_come_original(view, who)?, "{label} approvals={approvals} who={}", who.name);
                        }
                        Ok(())
                    })
                    .unwrap();
            }
        };

        // 0. Empty project -> false.
        check("empty");

        // 1. Only done/cancelled tasks -> false.
        project
            .write(|tx| {
                insert_task(tx, "Done", "", 1, "done", "ann", 1)?;
                insert_task(tx, "Cancelled", "", 1, "cancelled", "ann", 1)?;
                Ok(())
            })
            .unwrap();
        check("only done/cancelled");

        // 2. Open task with done need -> false.
        let t_open = project
            .write(|tx| {
                let done = insert_task(tx, "Done2", "", 1, "done", "ann", 1)?;
                let open = insert_task(tx, "Open1", "", 1, "open", "ann", 1)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (open, done))?;
                Ok(open)
            })
            .unwrap();
        check("open with done need");

        // 3. Taken task by online bob -> true iff approvals > 0.
        let t_taken = project
            .write(|tx| {
                let id = insert_task(tx, "Taken1", "", 1, "taken", "ann", 1)?;
                tx.run("UPDATE tasks SET agent = 'bob' WHERE id = ?1", (id,))?;
                Ok(id)
            })
            .unwrap();
        check("taken by online bob");
        project.set_policy(knujia_core::policy::Policy { approvals: 0, ..Default::default() }).unwrap();
        assert!(!project.read(|view| more_may_come(view, &ann)).unwrap());
        project.set_policy(knujia_core::policy::Policy { approvals: 1, ..Default::default() }).unwrap();
        assert!(project.read(|view| more_may_come(view, &ann)).unwrap());

        // 4. Taken task by bob who seems_gone -> true even when approvals == 0.
        project.memory.presence.has_ended(&bob);
        check("taken by seems_gone bob");
        project.set_policy(knujia_core::policy::Policy { approvals: 0, ..Default::default() }).unwrap();
        assert!(project.read(|view| more_may_come(view, &ann)).unwrap());

        // Bring bob back online and clear taken task; add open submission by ann.
        project.meet(&bob, true).unwrap();
        let sub_id = project
            .write(|tx| {
                tx.run("UPDATE tasks SET state = 'done', agent = NULL WHERE id = ?1", (t_taken,))?;
                let ws = insert_workspace(tx, "ann", None, None, "closed", 1)?;
                insert_submission(tx, ws, "ann")
            })
            .unwrap();
        check("open submission by ann");
        project.set_policy(knujia_core::policy::Policy { approvals: 0, ..Default::default() }).unwrap();
        assert!(project.read(|view| more_may_come(view, &ann)).unwrap());
        assert!(!project.read(|view| more_may_come(view, &bob)).unwrap());

        // 5. Close submission; add open task waiting on another open task -> true for everyone.
        project
            .write(|tx| {
                tx.run("UPDATE submissions SET state = 'landed' WHERE id = ?1", (sub_id,))?;
                let dep = insert_task(tx, "Dep", "", 1, "open", "ann", 1)?;
                tx.run("INSERT INTO task_needs (task, needs) VALUES (?1, ?2)", (t_open, dep))?;
                Ok(())
            })
            .unwrap();
        check("open waiting on open");
        project.set_policy(knujia_core::policy::Policy { approvals: 0, ..Default::default() }).unwrap();
        assert!(project.read(|view| more_may_come(view, &bob)).unwrap());

        // 6. Taken task with NULL agent.
        project
            .write(|tx| {
                tx.run("DELETE FROM task_needs", ())?;
                tx.run("UPDATE tasks SET state = 'taken', agent = NULL WHERE id = ?1", (t_open,))?;
                Ok(())
            })
            .unwrap();
        check("taken with null agent");
    }

    #[test]
    fn more_may_come_queries_use_partial_indexes_without_full_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("mmc_eqp", &dir.path().join("mmc_eqp.db")).unwrap();

        let check = |stage: &str| {
            let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
                project
                    .read(|view| {
                        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                        Ok(rows.into_iter().map(|(_, _, _, d)| d).collect::<Vec<_>>().join("\n"))
                    })
                    .unwrap()
            };

            let p_exists = eqp(MORE_MAY_COME_SQL, &[&"ann", &true]);
            assert!(p_exists.contains("USING COVERING INDEX tasks_open") || p_exists.contains("USING INDEX tasks_open"), "{stage}: {p_exists}");
            assert!(p_exists.contains("USING INDEX submissions_open") || p_exists.contains("USING COVERING INDEX submissions_open"), "{stage}: {p_exists}");
            assert!(p_exists.contains("USING COVERING INDEX tasks_taken") || p_exists.contains("USING INDEX tasks_taken"), "{stage}: {p_exists}");

            let p_busy = eqp(TAKEN_AGENTS_SQL, &[]);
            assert!(p_busy.contains("USING INDEX tasks_taken"), "{stage}: {p_busy}");
            assert!(!p_busy.lines().any(|l| l == "SCAN tasks"), "{stage}: {p_busy}");
        };

        check("empty");
        project
            .write(|tx| {
                for i in 0..300 {
                    insert_task(tx, &format!("D{i}"), "", 1, "done", "ann", i)?;
                }
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check("populated+ANALYZE");
    }
}
