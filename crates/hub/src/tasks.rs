//! Tasks. Whoever made one, anybody may take it, change it or close it.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::change_line;
use crate::{Topic, called, chat, landing, names, near, taken, talk, work};
use knujia_core::commands::{NewTask, Task as Args, TaskWord};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Result, err, fail, reply};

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

/// The best task to begin: what is urgent comes first, then what is far from everyone else's edits. Only what belongs to `below` if that is given.
/// One that this agent has given back only comes up again when something has happened to it since,
/// such as its parts being done.
pub fn pick(view: &View, who: &Caller, below: Option<TaskId>) -> Result<Option<Task>> {
    let ready: Vec<TaskId> = view.column(
        &format!("SELECT tasks.id FROM tasks
         WHERE tasks.state = 'open' AND (tasks.made_by <> ?3 OR tasks.priority > 1 OR ?2 IS NOT NULL)
           AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.{TO_DO})
           AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
             AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
           AND (?2 IS NULL OR tasks.id IN (
             WITH RECURSIVE below(id) AS (SELECT needs FROM task_needs WHERE task = ?2 UNION SELECT n.needs FROM task_needs n JOIN below ON n.task = below.id) SELECT id FROM below))
         ORDER BY tasks.priority DESC, tasks.id"),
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
        free.push((near::others(view, &who.name, Some(&paths))?.len(), task));
    }
    Ok(free.into_iter().min_by_key(|(others, _)| *others).map(|(_, task)| task))
}

/// Whether something may come up for an agent that has nothing to do: a task waits for others who are
/// at it, what it has handed in, or others will, needs it, or whoever
/// is on a task seems to be gone and leaves it to the others in a moment.
pub fn more_may_come(view: &View, who: &Caller) -> Result<bool> {
    let found: bool = view.value(
        "SELECT EXISTS (SELECT 1 FROM tasks t JOIN task_needs n ON n.task = t.id JOIN tasks needed ON needed.id = n.needs WHERE t.state = 'open' AND needed.state IN ('open', 'taken'))
             OR EXISTS (SELECT 1 FROM submissions WHERE state = 'open' AND agent = ?1)
             OR ?2 AND EXISTS (SELECT 1 FROM tasks WHERE state = 'taken')",
        (&who.name, view.project.policy().approvals > 0),
    )?.unwrap_or_default();
    let busy: Vec<String> = view.column("SELECT agent FROM tasks WHERE state = 'taken' AND agent IS NOT NULL", ())?;
    Ok(found || busy.iter().any(|agent| view.project.seems_gone(agent)))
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
