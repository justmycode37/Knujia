//! Tasks, and the wishes of people that they come from.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::*;
use crate::{Topic, answers, crew, names, near, talk, work};
use knujia_core::commands::{NewTask, Task as Args, TaskWord};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Error, Result, err, fail, reply};
use std::collections::HashMap;

pub fn task(ctx: &Ctx, a: &Args) -> Result<Reply> {
    ctx.commit(|tx| {
        // Whoever only says what state wants means the one they are on.
        let own = if a.task.is_none() && a.state.is_some() {
            let on = work::current(tx, &ctx.who.name)?.and_then(|w| w.task);
            Some(on.ok_or_else(|| err!("bad_input", "You are on no task, so say with task which one."))?)
        } else {
            None
        };
        match a.task.or(own) {
            None => add_new(tx, ctx.who, a),
            Some(id) => change(tx, ctx.who, &tx.task(id)?, a),
        }
    })
}

// --- Adding ---

/// Where new tasks come from.
#[derive(Default)]
struct Origin {
    /// A person asked for it: in the words of each task, or in these.
    wish: Option<String>,
    /// The goal they help to reach.
    goal: Option<TaskId>,
}

fn add_new(tx: &Tx, who: &Caller, a: &Args) -> Result<Reply> {
    let asked = a.asked_in.map(|id| tx.message(id)).transpose()?;
    if let Some(m) = &asked
        && !tx.agent(&m.sender)?.is_some_and(|agent| agent.person)
    {
        fail!("not_a_wish", "{} is not from a person.", m.id);
    }
    let mut list = if a.tasks.is_empty() {
        let title = a.title.clone().or_else(|| asked.as_ref().map(|m| short(m.text.lines().next().unwrap_or_default(), 80)));
        let title = title.ok_or_else(|| err!("bad_input", "Give it a title, or say with task which one to change."))?;
        vec![NewTask { key: None, title, spec: a.spec.clone(), priority: a.priority, needs: a.needs.clone().unwrap_or_default(), people: a.people.clone() }]
    } else {
        a.tasks.clone()
    };
    if let Some(m) = &asked {
        answers::close(tx, m.id)?;
        if !m.about.is_empty() {
            // Whoever takes it has to know what they were looking at.
            for new in &mut list {
                new.spec = Some(format!("{}\n{} was about {}.", new.spec.as_deref().unwrap_or_default(), m.id, m.about).trim().into());
            }
        }
    }
    let origin = match asked {
        Some(m) => Origin { wish: Some(m.text), goal: None },
        None if who.person => Origin { wish: Some(String::new()), goal: None },
        None => Origin { wish: None, goal: goal_of(tx, who)? },
    };
    let added = add(tx, who, &list, &origin)?;
    Ok(reply! { "tasks": added.iter().map(|(task, old)| line(tx, task, *old)).collect::<Result<Vec<_>>>()? })
}

/// What an agent adds while it works belongs to the same goal as its work.
fn goal_of(view: &View, who: &Caller) -> Result<Option<TaskId>> {
    let on = work::current(view, &who.name)?.and_then(|w| w.task).map(|id| view.task(id)).transpose()?;
    Ok(on.and_then(|task| task.goal()))
}

/// One task for something that somebody does right away.
pub fn add_one(tx: &Tx, who: &Caller, title: &str, spec: &str) -> Result<Task> {
    let new = NewTask { spec: Some(spec.into()), ..titled(title) };
    let mut added = add(tx, who, &[new], &Origin { wish: None, goal: goal_of(tx, who)? })?;
    Ok(added.remove(0).0)
}

/// What a person wants, in their words.
pub fn wish(tx: &Tx, who: &Caller, words: &str) -> Result<Task> {
    let title = short(words.trim().lines().next().unwrap_or_default(), 80);
    Ok(add(tx, who, &[titled(&title)], &Origin { wish: Some(words.trim().into()), goal: None })?.remove(0).0)
}

fn titled(title: &str) -> NewTask {
    NewTask { key: None, title: title.into(), spec: None, priority: None, needs: vec![], people: None }
}

/// The task for edits that were made without one. If somebody wanted just that and nobody has begun
/// with it, it is that one.
pub fn found(tx: &Tx, who: &Caller, title: &str) -> Result<Task> {
    let wanted: Option<Task> = tx.first(
        "WHERE state = 'open' AND lower(title) = lower(?1) AND NOT EXISTS (SELECT 1 FROM workspaces WHERE task = tasks.id)
         AND NOT EXISTS (SELECT 1 FROM task_needs WHERE task = tasks.id)",
        (title,),
    )?;
    match wanted {
        Some(task) => Ok(task),
        None => tx.task(insert(tx, who, &titled(title), &Origin { wish: None, goal: goal_of(tx, who)? })?),
    }
}

/// The person's own words, if somebody asked for it.
fn wish_of(new: &NewTask, origin: &Origin) -> String {
    match origin.wish.as_deref() {
        Some("") => [new.title.trim(), new.spec.as_deref().unwrap_or_default().trim()].join("\n").trim().into(),
        wish => wish.unwrap_or_default().into(),
    }
}

/// A person asks for something that is a task already. What they say must not disappear: from now on
/// it is their wish too, in their words, and whoever is on it hears that.
fn ask_again(tx: &Tx, who: &Caller, task: &Task, new: &NewTask, wish: &str) -> Result<()> {
    let and = |old: &str, new: &str| if old.contains(new.trim()) { old.to_string() } else { format!("{old}\n{}", new.trim()).trim().to_string() };
    let (wish, spec) = (and(&task.wish, wish), and(&task.spec, new.spec.as_deref().unwrap_or_default()));
    if (&wish, &spec) == (&task.wish, &task.spec) {
        return Ok(());
    }
    let priority = task.priority.max(new.priority.unwrap_or(1));
    tx.run("UPDATE tasks SET wish = ?2, spec = ?3, priority = ?4, updated = ?5 WHERE id = ?1", (task.id, &wish, spec, priority, now()))?;
    tx.event("task", &who.name, task.id, &task.title)?;
    work::tell_those_on(tx, task.id, &who.name, &format!("A person has asked for {} now, in these words: {wish}", task.id))
}

fn insert(tx: &Tx, who: &Caller, new: &NewTask, origin: &Origin) -> Result<TaskId> {
    let (title, spec) = (new.title.trim(), new.spec.as_deref().unwrap_or_default().trim());
    let wish = wish_of(new, origin);
    let id = TaskId(tx.insert(
        "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, at, updated) VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?7, '', ?8, ?8)",
        (title, spec, new.priority.unwrap_or(1), &who.name, wish, origin.goal, new.people.as_deref().unwrap_or_default(), now()),
    )?);
    tx.event("task", &who.name, id, title)?;
    Ok(id)
}

/// Somebody who hasn't built it tries what a person has wished for. The person has it by then.
fn second_look(tx: &Tx, goal: &Task) -> Result<()> {
    let spec = format!(
        "{}\n\nThat is what the person wished for, in their words, and it is on trunk. You haven't built it, so you see what the others don't see any more. \
         Start it and use it as the person would, from one end to the other, not only its parts. Repair what is wrong and land it. \
         If nothing is, close this task: state done, with a note that says what you have tried.",
        goal.wish
    );
    let title = format!("Try {} as the person would", goal.id);
    let id = TaskId(tx.insert(
        "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, fresh, at, updated) VALUES (?1, ?2, 1, 'open', '', '', ?3, 'Somebody else tries it out', '', 1, ?4, ?4)",
        (title, spec, goal.id, now()),
    )?);
    tx.ring(Topic::Tasks);
    tx.event("task", "", id, "")
}

/// Who has landed something for a wish.
pub fn builders(view: &View, goal: TaskId) -> Result<Vec<Agent>> {
    view.all("WHERE NOT person AND name IN (SELECT c.agent FROM changes c JOIN tasks t ON t.id = c.task WHERE t.id = ?1 OR t.goal = ?1)", (goal,))
}

/// Whether somebody has nothing to do with what was built for a wish, and is no copy of those who have.
pub fn is_fresh(view: &View, who: &Caller, goal: TaskId) -> Result<bool> {
    let mine = crew::program_of(view, who)?;
    for b in builders(view, goal)? {
        let theirs = crew::program_of(view, &Caller { name: b.name.clone(), ..Caller::default() })?;
        if b.name == who.name || mine.is_some() && mine == theirs || !who.model.is_empty() && who.model.eq_ignore_ascii_case(&b.model) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Adds tasks. Several agents often have the same idea, so one that is there already isn't added
/// again: it comes back with `true`. A person's words are never lost that way.
fn add(tx: &Tx, who: &Caller, list: &[NewTask], origin: &Origin) -> Result<Vec<(Task, bool)>> {
    let mut keys = HashMap::new();
    let mut added = vec![];
    for new in list {
        names::for_people(tx, new.people.as_deref().unwrap_or_default())?;
        let title = new.title.trim();
        if title.is_empty() {
            fail!("bad_input", "Every task needs a title.");
        }
        let twin: Option<Task> = tx.first("WHERE state IN ('open', 'taken') AND lower(title) = lower(?1)", (title,))?;
        let (id, old) = match twin {
            Some(task) => {
                let wish = wish_of(new, origin);
                if !wish.is_empty() {
                    ask_again(tx, who, &task, new, &wish)?;
                }
                (task.id, true)
            }
            None => (insert(tx, who, new, origin)?, false),
        };
        if let Some(key) = &new.key {
            keys.insert(key.as_str(), id);
        }
        added.push((id, old));
    }
    for (new, (id, old)) in list.iter().zip(&added) {
        if !old {
            let needs = new.needs.iter().map(|need| keys.get(need.as_str()).copied().map_or_else(|| need.parse(), Ok));
            set_needs(tx, *id, &needs.collect::<Result<Vec<_>>>()?)?;
        }
    }
    tx.ring(Topic::Tasks);
    added.into_iter().map(|(id, old)| Ok((tx.task(id)?, old))).collect()
}

fn set_needs(tx: &Tx, task: TaskId, needs: &[TaskId]) -> Result<()> {
    tx.run("DELETE FROM task_needs WHERE task = ?1", (task,))?;
    add_needs(tx, task, needs)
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
        fail!("task_loop", "{task} would end up waiting for itself.");
    }
    Ok(())
}

// --- Changing ---

fn change(tx: &Tx, who: &Caller, task: &Task, a: &Args) -> Result<Reply> {
    let note = a.note.as_deref().unwrap_or_default().trim();
    if !note.is_empty() && a.state.is_none() {
        return Err(err!("bad_input", "A note says why a task gets another state.").next(format!("To change what is to be done use \"spec\", to talk about it use say with to={}.", task.id)));
    }
    if let Some(needs) = &a.needs {
        set_needs(tx, task.id, &needs.iter().map(|need| need.parse()).collect::<Result<Vec<_>>>()?)?;
    }
    if a.title.is_some() || a.spec.is_some() || a.priority.is_some() || a.people.is_some() {
        names::for_people(tx, a.people.as_deref().unwrap_or_default())?;
        tx.run(
            "UPDATE tasks SET title = ?2, spec = ?3, priority = ?4, people = ?5, updated = ?6 WHERE id = ?1",
            (task.id, a.title.as_deref().unwrap_or(&task.title), a.spec.as_deref().unwrap_or(&task.spec), a.priority.unwrap_or(task.priority), a.people.as_deref().unwrap_or(&task.people), now()),
        )?;
        if a.title.is_some() || a.spec.is_some() {
            work::tell_those_on(tx, task.id, &who.name, &format!("{} is different now. Read it again: show {}.", task.id, task.id))?;
        }
    }
    let mut parts = vec![];
    if !a.tasks.is_empty() {
        parts = add(tx, who, &a.tasks, &Origin { wish: None, goal: task.goal() })?;
        add_needs(tx, task.id, &parts.iter().map(|(part, _)| part.id).collect::<Vec<_>>())?;
        // Whoever split it can take a part now. It comes back when all of them are done.
        if let Some(w) = work::current(tx, &who.name)?
            && w.task == Some(task.id)
            && !w.has_edits()
        {
            work::close(tx, &w, WorkState::Closed)?;
            free(tx, task.id)?;
        }
    }
    if let Some(state) = a.state {
        change_state(tx, who, task, state, note)?;
    }
    tx.ring(Topic::Tasks);
    let after = tx.task(task.id)?;
    Ok(reply! {
        "task": line(tx, &after, false)?,
        "parts": parts.iter().map(|(part, old)| line(tx, part, *old)).collect::<Result<Vec<_>>>()?,
    })
}

fn change_state(tx: &Tx, who: &Caller, task: &Task, state: TaskWord, note: &str) -> Result<()> {
    if state == TaskWord::Cancelled && task.is_goal() && !who.person {
        return Err(err!("not_yours", "{} is what a person wishes for, and only a person gives that up.", task.id).status(403).next("Tell them why with say, to=person, and what you would do instead in options."));
    }
    // What nobody is on belongs to everybody.
    if let Some(whose) = task.agent.as_ref().filter(|whose| !who.person && ![*whose, &task.made_by].contains(&&who.name)) {
        return Err(err!("not_yours", "Only {whose} can say that {} is {state}.", task.id).status(403).next(format!("Tell them: say with to={}.", task.id)));
    }
    if state == TaskWord::Done && note.is_empty() && task.state != TaskState::Done {
        return Err(note_needed(task));
    }
    for w in tx.all::<Workspace>("WHERE task = ?1 AND state = 'active'", (task.id,))? {
        if !note.is_empty() {
            tx.run("UPDATE workspaces SET note = ?1 WHERE id = ?2", (note, w.id))?;
        }
        work::close(tx, &w, WorkState::Closed)?;
        if w.agent != who.name {
            let what = if state == TaskWord::Open { "gave it back to the team".into() } else { format!("closed it as {state}") };
            let why = if note.is_empty() { String::new() } else { format!(": {note}") };
            let text = format!("{} \"{}\" isn't yours any more. {} {what}{why}. Your edits are kept in {}.", task.id, task.title, who.name, w.id);
            talk::tell(tx, "", &[&w.agent], &text, Some(task.id))?;
        }
    }
    match state {
        TaskWord::Open => {
            free(tx, task.id)?;
            tx.event("given_back", &who.name, task.id, note)
        }
        TaskWord::Done => finish(tx, task.id, &who.name, note),
        TaskWord::Cancelled => cancel(tx, &who.name, task, note),
    }
}

fn note_needed(task: &Task) -> Error {
    err!("note_needed", "Say in \"note\" what came out of {}.", task.id).next("A task that changes files closes by itself when its work lands.")
}

/// Somebody is on it now. That is nothing new about the task itself: whoever has given it back
/// isn't asked again because somebody else has it, or gives it back too.
pub fn take(tx: &Tx, task: TaskId, agent: &str) -> Result<()> {
    tx.run("UPDATE tasks SET state = 'taken', agent = ?1 WHERE id = ?2", (agent, task)).map(drop)
}

/// Puts a task back for others to take. One that was closed can go to anybody again.
pub fn free(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run("UPDATE tasks SET updated = CASE state WHEN 'taken' THEN updated ELSE ?2 END, state = 'open', agent = NULL WHERE id = ?1", (task, now()))?;
    tx.ring(Topic::Tasks);
    Ok(())
}

/// A task is done: its work has landed, or there was nothing to land.
pub fn finish(tx: &Tx, id: TaskId, agent: &str, result: &str) -> Result<()> {
    let task = tx.task(id)?;
    tx.run("UPDATE tasks SET state = 'done', agent = ?1, result = ?2, updated = ?3 WHERE id = ?4", (agent, result, now(), id))?;
    if task.is_goal() && crew::has_fresh_eyes(tx, id)? {
        second_look(tx, &task)?;
    }
    tx.event(if task.is_goal() { "reached" } else { "done" }, agent, id, result)?;
    // What the hub itself has added interests nobody any more.
    if task.made_by != agent && !task.made_by.is_empty() {
        talk::tell(tx, "", &[&task.made_by], &format!("{id} \"{}\" is done: {result}", task.title), Some(id))?;
    }
    tx.ring(Topic::Tasks);
    Ok(())
}

pub fn cancel(tx: &Tx, by: &str, task: &Task, why: &str) -> Result<()> {
    tx.run("UPDATE tasks SET state = 'cancelled', agent = NULL, result = ?1, updated = ?2 WHERE id = ?3", (why, now(), task.id))?;
    tx.event("cancelled", by, task.id, why)?;
    // What was only there for this goal goes with it, unless somebody is on it.
    for part in tx.all::<Task>("WHERE goal = ?1 AND state = 'open'", (task.id,))? {
        cancel(tx, by, &part, why)?;
    }
    let stuck: Vec<Task> = tx.all("JOIN task_needs n ON n.task = tasks.id WHERE n.needs = ?1 AND tasks.state = 'open'", (task.id,))?;
    for t in stuck {
        let text = format!("{} \"{}\" waits for {}, which was cancelled. Change its \"needs\" with task, or cancel it too.", t.id, t.title, task.id);
        talk::tell(tx, "", &[&t.made_by], &text, Some(t.id))?;
    }
    Ok(())
}

// --- Choosing ---

/// Tasks that must be done before this one can begin.
pub fn unmet(view: &View, task: TaskId) -> Result<Vec<Task>> {
    view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 AND tasks.state <> 'done' ORDER BY tasks.id", (task,))
}

/// This comes before everything else, also before what people wish for: others can't go on.
pub fn is_urgent(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run("UPDATE tasks SET priority = 100 WHERE id = ?1", (task,)).map(drop)
}

/// The best task to begin: what people wish for comes first, then what is urgent, then what is far
/// from everyone else's edits. Nothing of `taken`. One that this agent has given back only comes up again when
/// something has happened to it since, such as its parts being done.
pub fn pick(view: &View, who: &Caller, taken: &[&str]) -> Result<Option<Task>> {
    let mut ready: Vec<Task> = view.all(
        "LEFT JOIN tasks goal ON goal.id = tasks.goal
         WHERE tasks.state = 'open'
           AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.state <> 'done')
           AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
             AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
         ORDER BY tasks.priority >= 100 DESC, tasks.wish <> '' OR goal.id IS NOT NULL DESC, coalesce(goal.priority, tasks.priority) DESC, tasks.priority DESC, tasks.id LIMIT 30",
        (&who.name,),
    )?;
    let crowd = near::crowd(view, &who.name)?;
    ready.retain(|task| !taken.contains(&&*task.id.to_string()));
    let mut best = None;
    let mut choice: Option<(usize, Task)> = None;
    for task in ready {
        if !may_take(view, who, &task)? {
            continue;
        }
        let goal = task.goal().map(|id| view.task(id)).transpose()?;
        let rank = (goal.map(|g| g.priority), task.priority);
        if *best.get_or_insert(rank) != rank {
            break;
        }
        let there = near::who_is_at(&crowd, &names::paths(&format!("{} {}", task.title, task.spec))).len();
        if choice.as_ref().is_none_or(|(least, _)| there < *least) {
            choice = Some((there, task));
        }
    }
    Ok(choice.map(|(_, task)| task))
}

/// Some tasks are only for fresh eyes.
pub fn may_take(view: &View, who: &Caller, task: &Task) -> Result<bool> {
    Ok(!task.fresh || task.goal.map_or(Ok(true), |goal| is_fresh(view, who, goal))?)
}

// --- Telling ---

/// A task in one line.
pub fn line(view: &View, task: &Task, was_there: bool) -> Result<String> {
    let state = match task.state {
        TaskState::Open => match unmet(view, task.id)? {
            waits_for if waits_for.is_empty() => "ready".into(),
            waits_for => format!("waits for {}", some(waits_for.iter().map(|t| t.id), 5)),
        },
        TaskState::Taken => format!("{} is on it", task.agent.as_deref().unwrap_or("somebody")),
        state => state.to_string(),
    };
    Ok(format!("{} {} ({state}{})", task.id, task.title, if was_there { ", was there already" } else { "" }))
}

/// Everything about a task, for someone who is about to work on it.
pub fn describe(view: &View, task: &Task) -> Result<Reply> {
    let goal = task.goal.map(|id| view.task(id)).transpose()?;
    let wish = goal.as_ref().map_or_else(|| task.wish.clone(), |goal| format!("{} {}", goal.id, goal.wish));
    let builds_on: Vec<Change> = view.all("JOIN task_needs n ON n.needs = changes.task WHERE n.task = ?1 ORDER BY changes.id DESC LIMIT 10", (task.id,))?;
    Ok(reply! {
        "task": format!("{} {}", task.id, task.title),
        "spec": &task.spec,
        "wish": wish,
        "result": &task.result,
        "builds_on": builds_on.iter().map(|c| format!("{} by {}: {}. {}", c.id, c.agent, c.summary, short(&c.why, 300))).collect::<Vec<_>>(),
        "messages": talk::thread(view, task.id)?,
    })
}

/// The files a task is about: what it names, and what was edited for it.
pub fn about(task: &Task, edited: &[String]) -> Vec<String> {
    let mut paths = names::paths(&format!("{} {}", task.title, task.spec));
    paths.extend(edited.iter().filter(|path| !paths.contains(path)).cloned().collect::<Vec<_>>());
    paths
}
