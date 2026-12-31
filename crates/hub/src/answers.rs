//! Nobody waits for an answer forever. A person gets one from the team: one agent at a time has to
//! give it, and if that one falls silent, the next. And if no person answers the team, the first
//! option counts.

use crate::hub::Caller;
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::{Topic, crew, names, talk, work};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short};
use knujia_core::time::{Millis, now};
use knujia_core::{Result, err, reply};
use std::time::Duration;

const MINUTE: Millis = 60_000;
/// A question to a person waits for this long, then its first option counts.
pub const HOUR: Millis = 60 * MINUTE;
/// Whoever has heard a person's message, and hasn't answered it by then, is busy with something else.
const PATIENCE: Millis = 10 * MINUTE;
/// Whoever says nothing for this long can't answer right now.
const SILENT: Duration = Duration::from_secs(180);

/// Messages of people that nobody has answered.
const UNANSWERED: &str = "state = 'open' AND due IS NOT NULL AND sender IN (SELECT name FROM agents WHERE person)";

/// A person's message that this agent should answer before it does anything else, apart from those
/// that others are about to take.
pub fn next(view: &View, who: &Caller, taken: &[&str]) -> Result<Option<Message>> {
    if who.person {
        return Ok(None);
    }
    let all: Vec<Message> = view.all(
        &format!("WHERE agent = ?1 AND state = 'open' OR agent IS NULL AND {UNANSWERED} ORDER BY agent IS NULL, id LIMIT 20"),
        (&who.name,),
    )?;
    Ok(all.into_iter().find(|m| m.agent.is_some() || !taken.contains(&&*m.id.to_string())))
}

/// Whether this agent may take a message to answer it.
pub fn open(view: &View, who: &Caller, id: MessageId) -> Result<()> {
    let Some(m) = view.first::<Message>(&format!("WHERE id = ?1 AND {UNANSWERED}"), (id,))? else {
        let m = view.message(id)?;
        return Err(if m.state == Talk::Open && m.sender != who.name {
            err!("over", "{id} is a question of {}, and needs no start.", m.sender).status(409).next(format!("Answer it: say --to {id}."))
        } else {
            err!("over", "{id} doesn't wait for an answer.").status(409).next("Call start for the next thing.")
        });
    };
    match m.agent.filter(|agent| *agent != who.name && is_awake(view.project, agent)) {
        Some(agent) => Err(err!("taken", "{agent} answers {id}.").status(409).next(format!("Call start for the next thing. If you know something about it, say it to {agent}."))),
        None => Ok(()),
    }
}

/// Makes a message somebody's to answer. Whoever had it, and may still be at it, hears that.
fn hand_to(tx: &Tx, id: MessageId, agent: Option<&str>) -> Result<()> {
    let before = tx.message(id)?.agent;
    tx.run("UPDATE messages SET agent = ?1, due = ?2 WHERE id = ?3", (agent, now() + MINUTE, id))?;
    match before.filter(|before| agent.is_some_and(|agent| agent != before)) {
        Some(before) => talk::give(tx, id, &before, talk::rank::PERSON),
        None => Ok(()),
    }
}

/// The agent has the message in front of it now, so it doesn't come as news too.
pub fn hand_over(tx: &Tx, who: &Caller, id: MessageId) -> Result<Reply> {
    hand_to(tx, id, Some(&who.name))?;
    tx.run("INSERT OR REPLACE INTO receipts (agent, message, rank, at, read) VALUES (?1, ?2, ?3, ?4, ?4)", (&who.name, id, talk::rank::PERSON, now()))?;
    Ok(reply! { "answer_first": talk::line(tx, &tx.message(id)?, &who.name, 4_000)?, "next": "Then call start again." })
}

/// Gives a person's message to the first of these who can answer now. If there is none, it goes to
/// whoever calls start first.
pub fn assign(tx: &Tx, id: MessageId, wanted: &[String]) -> Result<Option<String>> {
    let mut agent = None;
    for name in wanted {
        if (is_awake(tx.project, name) || crew::can_wake(tx, name)?) && !tx.is_person(name)? {
            agent = Some(name.clone());
            break;
        }
    }
    hand_to(tx, id, agent.as_deref())?;
    match &agent {
        Some(name) => talk::give(tx, id, name, talk::rank::PERSON)?,
        None => tx.ring(Topic::Tasks),
    }
    Ok(agent)
}

fn is_awake(project: &Project, name: &str) -> bool {
    project.is_here(name) && project.silence(name) < SILENT
}

/// Who knows most about what a person is talking about: the agents they name, then whoever made the
/// tasks, changes and files in the text.
pub fn behind(view: &View, text: &str) -> Result<Vec<String>> {
    let words: Vec<String> = text.split(|c: char| !c.is_alphanumeric() && !"-_.".contains(c)).take(200).map(|word| word.trim_end_matches('.').to_lowercase()).collect();
    let mut found: Vec<String> = view.column("SELECT name FROM agents WHERE NOT person", ())?;
    found.retain(|name| words.contains(&name.to_lowercase()));
    for id in names::refs(text) {
        found.extend(talk::whose(view, &id)?);
    }
    for path in names::paths(text).iter().take(20) {
        found.extend(view.changes_of(path, ChangeId(0), 1)?.pop().map(|c| c.agent));
    }
    Ok(found)
}

/// A question has its answer. Whoever hasn't heard it yet needn't any more, unless a person has said
/// it to all: one "Got it" doesn't tell the others.
pub fn close(tx: &Tx, id: MessageId) -> Result<()> {
    settle(tx, id, Talk::Answered)?;
    let to_all = talk::FROM_PERSON_TO_ALL;
    tx.run(
        &format!("UPDATE receipts SET read = ?1 WHERE message = ?2 AND read IS NULL AND agent IN (SELECT name FROM agents) AND NOT EXISTS (SELECT 1 FROM messages WHERE id = ?2 AND {to_all})"),
        (now(), id),
    )?;
    Ok(())
}

/// It waits for nobody any more. Whoever has given a task back until then can go on with it.
fn settle(tx: &Tx, id: MessageId, state: Talk) -> Result<()> {
    tx.run("UPDATE messages SET state = ?2, due = NULL WHERE id = ?1", (id, state))?;
    tx.run("UPDATE tasks SET updated = ?2 WHERE state = 'open' AND id = (SELECT w.task FROM messages m JOIN workspaces w ON w.id = m.workspace WHERE m.id = ?1)", (id, now()))?;
    tx.ring(Topic::Tasks);
    Ok(())
}

/// A task has ended, so nobody waits any more for what an agent has asked about it or while it was
/// on it. What a person was asked, or has asked, still counts.
pub fn over(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run(
        "UPDATE messages SET state = 'said' WHERE state = 'open' AND due IS NULL AND sender IN (SELECT name FROM agents WHERE NOT person)
           AND ?1 IN (task, (SELECT w.task FROM workspaces w WHERE w.id = messages.workspace))",
        (task,),
    )
    .map(drop)
}

/// Questions of other agents that this one has read and not answered. Once everything is done,
/// nobody waits for an answer to what was asked before that.
pub fn forgotten(view: &View, who: &str) -> Result<Vec<String>> {
    let open: Vec<Message> = view.all(
        "CROSS JOIN receipts r ON r.message = messages.id AND r.agent = ?1 WHERE messages.state = 'open' AND r.read IS NOT NULL AND r.rank = ?2
           AND (EXISTS (SELECT 1 FROM tasks WHERE state IN ('open', 'taken')) OR messages.at >= (SELECT coalesce(max(updated), 0) FROM tasks))
         ORDER BY messages.id DESC",
        (who, talk::rank::ANSWER),
    )?;
    open.iter().filter(|m| view.project.is_here(&m.sender)).take(3).map(|m| talk::line(view, m, who, talk::MOST_OF_OLD)).collect()
}

/// What somebody answers who says something to these without naming a message: the question that one
/// of them has asked, and that they have read. If there are more, nobody can tell which.
pub fn meant<'a>(view: &View, who: &Caller, mut readers: impl Iterator<Item = &'a String>) -> Result<Option<Message>> {
    let mut open: Vec<Message> = view.all(
        "CROSS JOIN receipts r ON r.message = messages.id AND r.agent = ?1 WHERE messages.state = 'open' AND r.at IS NOT NULL AND r.rank = ?2",
        (&who.name, talk::rank::ANSWER),
    )?;
    Ok(open.pop().filter(|m| open.is_empty() && readers.any(|name| *name == m.sender)))
}

/// Looks after what is due. Costs nothing if nothing is.
pub fn tick(project: &Project) -> Result<()> {
    const DUE: &str = "WHERE due <= ?1 ORDER BY due LIMIT 100";
    if project.read(|view| view.first::<Message>(DUE, (now(),)))?.is_none() {
        return Ok(());
    }
    project.write(|tx| {
        for m in tx.all::<Message>(DUE, (now(),))? {
            if m.state != Talk::Open {
                tx.run("UPDATE messages SET due = NULL WHERE id = ?1", (m.id,))?;
            } else if tx.is_person(&m.sender)? {
                pass_on(tx, &m)?;
            } else {
                decide(tx, &m)?;
            }
        }
        Ok(())
    })
}

/// Whoever has a person's message keeps it as long as they are there and may still answer.
fn pass_on(tx: &Tx, m: &Message) -> Result<()> {
    let told = |name: &str| tx.row::<(Option<Millis>,)>("SELECT at FROM receipts WHERE agent = ?1 AND message = ?2", (name, m.id));
    if let Some(agent) = &m.agent
        && is_awake(tx.project, agent)
        && told(agent)?.is_some_and(|(at,)| at.is_none_or(|at| now() - at < PATIENCE))
    {
        tx.run("UPDATE messages SET due = ?1 WHERE id = ?2", (now() + MINUTE, m.id))?;
        return Ok(());
    }
    // Whoever didn't have it yet and has nothing to do comes first, whoever has just failed last.
    let mut others = vec![];
    for name in talk::here(tx)? {
        let rank = (m.agent.as_ref() == Some(&name), told(&name)?.is_some(), work::current(tx, &name)?.is_some());
        others.push((rank, name));
    }
    others.sort();
    assign(tx, m.id, &others.into_iter().map(|(_, name)| name).collect::<Vec<_>>())?;
    Ok(())
}

/// No person has answered, and the team goes on.
fn decide(tx: &Tx, m: &Message) -> Result<()> {
    let choice = m.options.first().cloned().unwrap_or_default();
    settle(tx, m.id, Talk::Decided)?;
    let asker = talk::asker(tx, m)?;
    let readers: Vec<_> = asker.iter().map(|name| (name.as_str(), talk::rank::ANSWER)).collect();
    let text = format!("Nobody answered {} \"{}\", so your first option counts: \"{choice}\". Go on with it. If a person decides otherwise later, you will hear.", m.id, short(&m.text, 100));
    talk::deliver(tx, &Message { text, task: m.task, reply_to: Some(m.id), ..talk::message("") }, &readers)?;
    tx.event("decided", &m.sender, m.id, &choice)
}
