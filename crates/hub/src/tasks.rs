//! Tasks, and the wishes of people that they come from.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::*;
use crate::show::change_line;
use crate::{Topic, answers, crew, landing, models, names, near, taken, talk, work};
use knujia_core::commands::{NewTask, Task as Args, TaskWord};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::now;
use knujia_core::{Result, err, fail, reply};

pub fn task(ctx: &Ctx, a: &Args) -> Result<Reply> {
    let reply = ctx.commit(|tx| {
        let id = match a.task {
            Some(id) => id,
            None if a.state.is_none() => return add_new(tx, ctx.who, a),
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

/// Where new tasks come from.
#[derive(Default)]
struct Origin {
    /// What a person has asked for, in their words.
    wish: String,
    /// The goal they help to reach.
    goal: Option<TaskId>,
}

impl Origin {
    /// What an agent adds while it works belongs to the same goal as its work.
    fn of(view: &View, who: &Caller) -> Result<Origin> {
        let on = work::current(view, &who.name)?.and_then(|w| w.task).map(|id| view.task(id)).transpose()?;
        Ok(Origin { goal: on.and_then(|task| task.goal()), ..Origin::default() })
    }
}

fn add_new(tx: &Tx, who: &Caller, a: &Args) -> Result<Reply> {
    let asked = a.asked_in.map(|id| tx.message(id)).transpose()?;
    let mut spec = [a.spec.as_deref(), a.note.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n");
    if let Some(m) = &asked {
        if !tx.is_person(&m.sender)? {
            fail!("bad_input", "{} is not from a person, so leave asked_in out.", m.id);
        }
        answers::close(tx, m.id)?;
        if !m.about.is_empty() {
            // Whoever takes it has to know what they were looking at.
            spec = format!("{spec}\n{} was about {}.", m.id, m.about).trim().into();
        }
    }
    let title = a.title.clone().or_else(|| asked.as_ref().map(|m| title_of(&m.text)));
    let origin = match asked {
        Some(m) => Origin { wish: m.text, goal: None },
        None => Origin::of(tx, who)?,
    };
    let Some(title) = title else {
        if a.tasks.is_empty() {
            return Err(err!("bad_input", "Give it a title, or say which one to change: task <id>."));
        }
        // Several at once from whoever is on a wish are its parts, and it isn't true before they are done.
        if let Some(goal) = work::current(tx, &who.name)?.and_then(|w| w.task).map(|id| tx.task(id)).transpose()?.filter(Task::is_goal) {
            let parts = split(tx, who, &goal, &a.tasks)?;
            return Ok(reply! { "task": line(tx, &tx.task(goal.id)?, false)?, "parts": parts });
        }
        return Ok(reply! { "tasks": lines(tx, &add(tx, who, &a.tasks, &origin)?)? });
    };
    let new = NewTask { title, spec: Some(spec), first: a.first, needs: a.needs.clone().unwrap_or_default(), people: a.people.clone() };
    let (task, was_there) = add(tx, who, &[new], &origin)?.remove(0);
    let parts = split(tx, who, &task, &a.tasks)?;
    // An agent without a task that makes exactly one means its own next work. Several are a plan.
    let mut started = false;
    if !who.person
        && !was_there
        && parts.is_empty()
        && task.state == TaskState::Open
        && unmet(tx, task.id)?.is_empty()
        && work::current(tx, &who.name)?.is_none_or(|w| w.is_loose())
    {
        let (mut w, _) = work::claim(tx, who, &task)?;
        work::go_to(tx, &mut w)?;
        started = true;
    }
    Ok(reply! {
        "task": line(tx, &tx.task(task.id)?, was_there)?,
        "parts": parts,
        "next": started.then_some("Started; edit and land directly. If it is for others: state open."),
    })
}

/// Makes tasks the parts of another one, which waits for them from now on.
fn split(tx: &Tx, who: &Caller, task: &Task, parts: &[NewTask]) -> Result<Vec<String>> {
    if parts.is_empty() {
        return Ok(vec![]);
    }
    let parts = add(tx, who, parts, &Origin { goal: task.goal(), ..Origin::default() })?;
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
    Ok(add(tx, who, &[new], &Origin::of(tx, who)?)?.remove(0).0)
}

/// Something new that somebody begins, in their words. Nobody has planned it, so its priority is 0.
pub fn begin(tx: &Tx, who: &Caller, words: &str) -> Result<Task> {
    let title = title_of(words);
    let spec = if title == words.trim() { "" } else { words.trim() };
    let task = tx.task(insert(tx, who, &NewTask { spec: Some(spec.into()), ..titled(&title) }, &Origin::of(tx, who)?)?)?;
    tx.run("UPDATE tasks SET priority = 0 WHERE id = ?1", (task.id,))?;
    Ok(task)
}

/// What a person wants, in their words.
pub fn wish(tx: &Tx, who: &Caller, words: &str) -> Result<Task> {
    Ok(add(tx, who, &[titled(&title_of(words))], &Origin { wish: words.trim().into(), goal: None })?.remove(0).0)
}

fn title_of(words: &str) -> String {
    short(words.trim().lines().next().unwrap_or_default(), 80)
}

fn titled(title: &str) -> NewTask {
    NewTask { title: title.into(), spec: None, first: false, needs: vec![], people: None }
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
/// with it, it is that one. What a person has done themselves is no wish.
pub fn found(tx: &Tx, who: &Caller, title: &str) -> Result<Task> {
    if let Some(task) = named(tx, title)?.filter(|task| task.state == TaskState::Open)
        && may_take(tx, who, &task)?
        && unmet(tx, task.id)?.is_empty()
        && tx.value::<i64>("SELECT 1 FROM workspaces WHERE task = ?1 LIMIT 1", (task.id,))?.is_none()
    {
        return Ok(task);
    }
    tx.task(insert(tx, &Caller { person: false, ..who.clone() }, &titled(title), &Origin::of(tx, who)?)?)
}

/// The person's own words, if somebody asked for it.
fn wish_of(who: &Caller, new: &NewTask, origin: &Origin) -> String {
    if who.person && origin.wish.is_empty() && origin.goal.is_none() {
        return format!("{}\n{}", new.title.trim(), new.spec.as_deref().unwrap_or_default().trim()).trim().into();
    }
    origin.wish.clone()
}

/// A person asks for something that is a task already. What they say must not disappear: from now on
/// it is their wish too, in their words, and whoever is on it hears that.
fn ask_again(tx: &Tx, who: &Caller, task: &Task, new: &NewTask, wish: &str) -> Result<()> {
    let and = |old: &str, new: &str| if old.contains(new.trim()) { old.to_string() } else { format!("{old}\n{}", new.trim()).trim().to_string() };
    let (wish, spec) = (and(&task.wish, wish), and(&task.spec, new.spec.as_deref().unwrap_or_default()));
    if (&wish, &spec) == (&task.wish, &task.spec) {
        return Ok(());
    }
    tx.run("UPDATE tasks SET wish = ?2, spec = ?3, updated = ?4 WHERE id = ?1", (task.id, &wish, spec, now()))?;
    tx.event("task", &who.name, task.id, &task.title)?;
    work::tell_those_on(tx, task.id, &who.name, &format!("A person has asked for {} now, in these words: {wish}", task.id))
}

fn priority(first: bool) -> u32 {
    if first { 2 } else { 1 }
}

fn insert(tx: &Tx, who: &Caller, new: &NewTask, origin: &Origin) -> Result<TaskId> {
    let (title, spec) = (new.title.trim(), new.spec.as_deref().unwrap_or_default().trim());
    let wish = wish_of(who, new, origin);
    let id = TaskId(tx.insert(
        "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, at, updated) VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?7, '', ?8, ?8)",
        (title, spec, priority(new.first), &who.name, wish, origin.goal, new.people.as_deref().unwrap_or_default(), now()),
    )?);
    tx.event("task", &who.name, id, title)?;
    Ok(id)
}

/// Somebody who hasn't built most of it tries what a person has wished for. The person has it by then.
fn second_look(tx: &Tx, goal: &Task) -> Result<()> {
    let spec = format!(
        "{}\n\nThat is what the person wished for, in their words, and it is on trunk. Others have built most of it, so you see what they don't see any more. \
         Start it and use it as the person would, from one end to the other, not only its parts. Repair what is wrong and land it. \
         If nothing is, close this task: state done, with a note that says what you have tried.",
        goal.wish
    );
    let new = NewTask { spec: Some(spec), people: Some("Somebody else tries it out".into()), ..titled(&format!("Try {} as the person would", goal.id)) };
    let id = insert(tx, &Caller::default(), &new, &Origin { goal: Some(goal.id), ..Origin::default() })?;
    tx.run("UPDATE tasks SET fresh = 1 WHERE id = ?1", (id,)).map(drop)
}

/// Who has landed something for a wish.
pub fn builders(view: &View, goal: TaskId) -> Result<Vec<Agent>> {
    view.all("WHERE NOT person AND name IN (SELECT c.agent FROM changes c JOIN tasks t ON t.id = c.task WHERE t.id = ?1 OR t.goal = ?1)", (goal,))
}

/// Whether most of what was built for a wish is by others, who are no copies of somebody. In a team of
/// two models both have built some of it.
pub fn is_fresh(view: &View, who: &Caller, goal: TaskId) -> Result<bool> {
    let began = view.task(goal)?.at;
    let mine = models::since(view, who, began)?;
    let (mut own, mut all) = (0, 0);
    for b in builders(view, goal)? {
        let theirs = models::since(view, &Caller::named(&b.name), began)?;
        let landed = view.value::<i64>("SELECT count(*) FROM changes c JOIN tasks t ON t.id = c.task WHERE (t.id = ?1 OR t.goal = ?1) AND c.agent = ?2", (goal, &b.name))?.unwrap_or(0);
        if b.name == who.name || mine.differs(&theirs) == Some(false) {
            own += landed;
        }
        all += landed;
    }
    Ok(own * 2 <= all)
}

/// Adds tasks. Several agents often have the same idea, so one that is there already isn't added
/// again: it comes back with `true`. A person's words are never lost that way.
fn add(tx: &Tx, who: &Caller, list: &[NewTask], origin: &Origin) -> Result<Vec<(Task, bool)>> {
    let mut added = vec![];
    for new in list {
        let title = new.title.trim();
        let people = names::for_people(tx, new.people.as_deref().unwrap_or_default())?;
        let new = &NewTask { people: Some(people), ..new.clone() };
        let twin: Option<Task> = tx.first("WHERE state IN ('open', 'taken') AND lower(title) = lower(?1)", (title,))?;
        added.push(match twin {
            Some(task) => {
                tx.run("UPDATE tasks SET priority = max(priority, ?2) WHERE id = ?1", (task.id, priority(new.first)))?;
                let wish = wish_of(who, new, origin);
                if !wish.is_empty() {
                    ask_again(tx, who, &task, new, &wish)?;
                }
                (task.id, true)
            }
            None => (insert(tx, who, new, origin)?, false),
        });
    }
    // Only now, because they can wait for each other.
    for (new, (id, _)) in list.iter().zip(&added).filter(|(_, (_, was_there))| !was_there) {
        set_needs(tx, *id, &new.needs)?;
    }
    tx.ring(Topic::Tasks);
    added.into_iter().map(|(id, was_there)| Ok((tx.task(id)?, was_there))).collect()
}

fn lines(view: &View, tasks: &[(Task, bool)]) -> Result<Vec<String>> {
    tasks.iter().map(|(task, was_there)| line(view, task, *was_there)).collect()
}

fn set_needs(tx: &Tx, task: TaskId, needs: &[String]) -> Result<()> {
    let unknown = |need: &str| err!("not_found", "There is no open task \"{}\" to wait for.", short(need, 80)).status(404).next("Name it by its id, or by its title if it is from the same call.");
    let needs: Vec<TaskId> = needs.iter().map(|need| Ok(named(tx, need)?.ok_or_else(|| unknown(need))?.id)).collect::<Result<_>>()?;
    tx.run("DELETE FROM task_needs WHERE task = ?1", (task,))?;
    add_needs(tx, task, &needs)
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
        set_needs(tx, task.id, needs)?;
    }
    if a.title.is_some() || a.spec.is_some() || a.first || a.people.is_some() {
        let people = names::for_people(tx, a.people.as_deref().unwrap_or(&task.people))?;
        tx.run(
            "UPDATE tasks SET title = ?2, spec = ?3, priority = ?4, people = ?5, updated = ?6 WHERE id = ?1",
            (task.id, a.title.as_deref().unwrap_or(&task.title), a.spec.as_deref().unwrap_or(&task.spec), task.priority.max(priority(a.first)), people, now()),
        )?;
        if a.title.is_some() || a.spec.is_some() {
            work::tell_those_on(tx, task.id, &who.name, &format!("{} is different now. Read it again: show {}.", task.id, task.id))?;
        }
    }
    let parts = split(tx, who, task, &a.tasks)?;
    let steps = a.state.map(|state| change_state(tx, who, task, state, note)).transpose()?.unwrap_or_default();
    tx.ring(Topic::Tasks);
    Ok(reply! { "task": line(tx, &tx.task(task.id)?, false)?, "parts": parts }.and(steps))
}

/// What of it is on its way to trunk still lands, unless nobody wants it any more. The reply says so.
fn change_state(tx: &Tx, who: &Caller, task: &Task, state: TaskWord, note: &str) -> Result<Reply> {
    if state == TaskWord::Cancelled && task.is_goal() && !who.person && !is_their_word(tx, task, note)? {
        return Err(err!("not_yours", "{} is what a person wishes for, and only a person gives that up. As long as they say nothing, it counts.", task.id).status(403)
            .next(format!("Tell them why, and what you would do instead: say --to person,{} --options <what you would do>.", task.id))
            .next(format!("If they have said so since, name the task or the message where they did: task {} --state cancelled --note <T11, or M7>.", task.id)));
    }
    // What nobody is on belongs to everybody.
    if let Some(whose) = task.agent.as_ref().filter(|whose| !who.person && ![*whose, &task.made_by].contains(&&who.name)) {
        return Err(err!("not_yours", "{whose} is on {}, so only they, whoever made it or a person can say that it is {state}.", task.id).status(403)
            .next(format!("Tell them: say --to {}.", task.id))
            .next(format!("If {whose} has stopped: after half an hour of silence {0} is free by itself, and start {0} goes on from their last save.", task.id)));
    }
    if state == TaskWord::Done && note.is_empty() && task.state != TaskState::Done {
        return Err(err!("bad_input", "Say in \"note\" what came out of {}.", task.id).next("A task that changes files closes by itself when its work lands."));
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
    if state == TaskWord::Done && who.person {
        // They don't want any more for it, so what has nobody on it and nothing on its way goes.
        for part in tx.all::<Task>("WHERE goal = ?1 AND state = 'open' AND NOT EXISTS (SELECT 1 FROM submissions s WHERE s.task = tasks.id AND s.state = 'open')", (task.id,))? {
            cancel(tx, &who.name, &part, note)?;
        }
    }
    let kept: Vec<WorkspaceId> = at_work.iter().filter(|w| w.has_edits()).map(|w| w.id).collect();
    // Whoever says that it is done has handed in the last of it, so it ends when that has landed. Only the
    // word of a person counts at once, or somebody could still give it back and others would go on.
    let last = steps.last().filter(|last| state == TaskWord::Done && !who.person && at_work.iter().any(|w| w.id == last.workspace));
    tx.run("UPDATE submissions SET more = id IS NOT ?2 WHERE task = ?1 AND state = 'open'", (task.id, last.map(|s| s.id)))?;
    let ends = last.map(|last| format!("The task is done when {} has landed.", last.id));
    for w in at_work {
        if !note.is_empty() {
            tx.run("UPDATE workspaces SET note = ?1 WHERE id = ?2", (note, w.id))?;
        }
        let goes_on = last.is_some_and(|last| last.workspace == w.id);
        if !goes_on {
            work::close(tx, &w, WorkState::Closed)?;
            if state == TaskWord::Done && !w.has_edits() {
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
            return Ok(reply! { "taken_back": some(&back, 10), "edits_kept_in": some(&kept, 10) });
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
    Ok(reply! { "on_the_way": some(&ids, 10), "next": ends })
}

/// Whether this names something that a person has said since they wished for the task: another wish, but not
/// one that somebody has made of older words, a message, or a question that they have answered. What it
/// means, only the reader can tell.
pub fn is_their_word(view: &View, task: &Task, text: &str) -> Result<bool> {
    for id in names::refs(text) {
        let found: Option<i64> = match id {
            Ref::Task(id) => view.value(
                "SELECT 1 FROM tasks WHERE id = ?1 AND id > ?2 AND wish <> ''
                   AND NOT EXISTS (SELECT 1 FROM messages m JOIN agents ON name = m.sender AND person WHERE m.text = wish AND m.at <= ?3)",
                (id, task.id, task.at),
            )?,
            Ref::Message(id) => view.value("SELECT 1 FROM messages m JOIN agents ON name = m.sender AND person WHERE (m.id = ?1 OR m.reply_to = ?1) AND m.at > ?2 LIMIT 1", (id, task.at))?,
            _ => None,
        };
        if found.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn because(note: &str) -> String {
    if note.is_empty() { String::new() } else { format!(": {note}") }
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
    tx.run("UPDATE tasks SET done = CASE state WHEN 'done' THEN done ELSE ?3 END, state = 'done', agent = ?1, result = ?2, updated = ?3 WHERE id = ?4", (agent, result, now(), id))?;
    answers::over(tx, id)?;
    // What a person has ended, nobody goes on with.
    if task.is_goal() && !tx.is_person(agent)? && crew::has_fresh_eyes(tx, id)? {
        second_look(tx, &task)?;
    }
    tx.event(if task.is_goal() { "reached" } else { "done" }, agent, id, result)?;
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
    answers::over(tx, task.id)?;
    tx.event("cancelled", by, task.id, why)?;
    let mut back = vec![];
    for w in tx.column("SELECT DISTINCT workspace FROM submissions WHERE task = ?1 AND state = 'open'", (task.id,))? {
        back.extend(landing::withdraw(tx, w, SubmissionId(0))?.iter().map(|s| s.id));
    }
    // What was only there for this goal goes with it, unless somebody is on it.
    for part in tx.all::<Task>("WHERE goal = ?1 AND state = 'open'", (task.id,))? {
        back.extend(cancel(tx, by, &part, why)?);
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

/// This comes before everything else, also before what people wish for: others can't go on.
pub fn is_urgent(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run("UPDATE tasks SET priority = 100 WHERE id = ?1", (task,)).map(drop)
}

/// How many tasks that matter equally are compared.
const CHOICE: usize = 30;

/// The best task to begin: what people wish for comes first, then what is urgent, then what is far
/// from everyone else's edits. Nothing of `taken`, and only what belongs to `below` if that is given.
/// One that this agent has given back only comes up again when something has happened to it since,
/// such as its parts being done. And if whoever gave it back has asked a person about it, nobody is
/// sent there before there is an answer.
pub fn pick(view: &View, who: &Caller, taken: &[&str], below: Option<TaskId>) -> Result<Option<Task>> {
    let ready: Vec<TaskId> = view.column(
        &format!("SELECT tasks.id FROM tasks LEFT JOIN tasks goal ON goal.id = tasks.goal
         WHERE tasks.state = 'open'
           AND NOT EXISTS (SELECT 1 FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id AND t.{TO_DO})
           AND NOT EXISTS (SELECT 1 FROM workspaces w WHERE w.task = tasks.id AND w.agent = ?1 AND w.state = 'closed' AND w.updated >= tasks.updated
             AND w.updated >= coalesce((SELECT max(t.updated) FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = tasks.id), 0))
           AND tasks.id NOT IN (SELECT w.task FROM messages m JOIN workspaces w ON w.id = m.workspace
             WHERE m.due IS NOT NULL AND m.state = 'open' AND w.state = 'closed' AND w.task IS NOT NULL)
           AND (?2 IS NULL OR tasks.id IN (
             WITH RECURSIVE below(id) AS (SELECT needs FROM task_needs WHERE task = ?2 UNION SELECT n.needs FROM task_needs n JOIN below ON n.task = below.id) SELECT id FROM below))
         ORDER BY tasks.priority >= 100 DESC, tasks.wish <> '' OR goal.id IS NOT NULL DESC, coalesce(goal.priority, tasks.priority) DESC, tasks.priority DESC, tasks.id"),
        (&who.name, below),
    )?;
    let mut best = vec![];
    for id in ready {
        let task = view.task(id)?;
        if taken.contains(&&*id.to_string()) || !may_take(view, who, &task)? {
            continue;
        }
        let rank = (task.goal().map(|id| view.task(id)).transpose()?.map(|goal| goal.priority), task.priority);
        if best.first().is_some_and(|(first, _)| *first != rank) || best.len() == CHOICE {
            break;
        }
        best.push((rank, task));
    }
    if best.len() < 2 {
        return Ok(best.pop().map(|(_, task)| task));
    }
    let mut free = vec![];
    for (_, task) in best {
        let paths = names::paths(&format!("{} {}", task.title, task.spec));
        free.push((near::others(view, &who.name, Some(&paths))?.len(), task));
    }
    Ok(free.into_iter().min_by_key(|(others, _)| *others).map(|(_, task)| task))
}

/// Whether something may come up for an agent that has nothing to do: a task waits for others who are
/// at it, somebody may still split a goal, what it has handed in, or others will, needs it, or whoever
/// is on a task seems to be gone and leaves it to the others in a moment.
pub fn more_may_come(view: &View, who: &Caller) -> Result<bool> {
    let found: bool = view.value(
        "SELECT EXISTS (SELECT 1 FROM tasks t JOIN task_needs n ON n.task = t.id JOIN tasks needed ON needed.id = n.needs WHERE t.state = 'open' AND needed.state IN ('open', 'taken'))
             OR EXISTS (SELECT 1 FROM tasks t WHERE t.state = 'taken' AND t.wish <> '' AND NOT EXISTS (SELECT 1 FROM tasks part WHERE part.goal = t.id))
             OR EXISTS (SELECT 1 FROM submissions WHERE state = 'open' AND agent = ?1)
             OR ?2 AND EXISTS (SELECT 1 FROM tasks WHERE state = 'taken')",
        (&who.name, view.project.policy().approvals > 0),
    )?.unwrap_or_default();
    let busy: Vec<String> = view.column("SELECT agent FROM tasks WHERE state = 'taken' AND agent IS NOT NULL", ())?;
    Ok(found || busy.iter().any(|agent| view.project.seems_gone(agent)))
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

/// What a person wants from it, in their words.
pub fn wished(view: &View, task: &Task) -> Result<String> {
    Ok(match task.goal.map(|id| view.task(id)).transpose()? {
        Some(goal) => format!("{} {}", goal.id, goal.wish),
        // Nobody has to read the same twice.
        None if task.is_goal() && task.wish.trim() == format!("{}\n{}", task.title, task.spec).trim() => "person's own words".into(),
        None => task.wish.clone(),
    })
}

/// Everything about a task, for someone who is about to work on it.
pub fn describe(view: &View, task: &Task) -> Result<Reply> {
    let builds_on: Vec<Change> = view.all("JOIN task_needs n ON n.needs = changes.task WHERE n.task = ?1 ORDER BY changes.id DESC LIMIT 10", (task.id,))?;
    Ok(reply! {
        "task": format!("{} {}", task.id, task.title),
        "spec": &task.spec,
        "wish": wished(view, task)?,
        "result": &task.result,
        // Of many, what they did is enough. Why is in each.
        "builds_on": builds_on.iter().map(|c| if builds_on.len() > 3 { change_line(c) } else { format!("{}. {}", change_line(c), short(&c.why, 300)) }).collect::<Vec<_>>(),
        "messages": talk::thread(view, task.id)?,
    })
}

/// The files a task is about: what it names, and what was edited for it.
pub fn about(task: &Task, edited: &[String]) -> Vec<String> {
    let named = names::paths(&format!("{} {}", task.title, task.spec));
    let more = edited.iter().filter(|path| !named.contains(path)).cloned().collect();
    [named, more].concat()
}
