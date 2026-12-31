//! The project at a glance, agents, and everything that has an id.

use super::code::is_test;
use super::edits::{Edit, between, in_words};
use super::{Look, one_line, quoted};
use crate::project::View;
use crate::rows::*;
use crate::{near, reviews, tasks, work};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, render, short, some};
use knujia_core::time::ago;
use knujia_core::{Hash, Result, reply};

/// Agents, ids and ranges of changes. What looks like one but isn't there may be something else.
pub fn by_name(look: &Look, what: &str) -> Result<Option<Reply>> {
    if let Some((from, to)) = what.split_once("..") {
        let id = |text: &str| match parse_ref(text) { Some(Ref::Change(id)) => Some(id), _ => None };
        let end = if to.is_empty() || to == "trunk" { Some(look.view.head()?.id) } else { id(to) };
        if let (Some(from), Some(to)) = (id(from), end) {
            return range(look, from.min(to), from.max(to)).map(Some);
        }
    }
    if let Some(agent) = agent_named(look.view, what)? {
        return self::agent(look, &agent.name).map(Some);
    }
    let Some(id) = parse_ref(what) else { return Ok(None) };
    let found = match id {
        Ref::Task(id) => task(look, id),
        Ref::Workspace(id) => look.view.workspace(id).and_then(|w| workspace(look, &w)),
        Ref::Submission(id) => submission(look, id),
        Ref::Change(id) => change(look, id),
        Ref::Message(id) => message(look, id),
        Ref::Checkpoint(id) => checkpoint(look, id),
    };
    match found {
        // `t1` can be the name of a variable. If nothing has it, this is the answer.
        Err(e) if e.is("not_found") && look.index.find(super::Kind::File, &[super::words::defines(what)], 1)?.is_empty() => Err(e),
        Err(e) if e.is("not_found") => Ok(None),
        found => found.map(Some),
    }
}

pub fn agent_named(view: &View, name: &str) -> Result<Option<Agent>> {
    view.first("WHERE name = ?1 COLLATE NOCASE", (name.trim_start_matches('@'),))
}

/// The whole project: who does what, what is about to land, what waits.
pub fn glance(look: &Look) -> Result<Reply> {
    let view = look.view;
    let agents: Vec<Agent> = view.all("WHERE NOT person ORDER BY seen DESC LIMIT 200", ())?;
    let (mut team, mut free) = (vec![], vec![]);
    for a in agents.iter().filter(|a| view.project.is_here(&a.name)) {
        let Some(w) = work::current(view, &a.name)? else {
            free.push(&a.name);
            continue;
        };
        let edits = near::footprint(view, &w)?.in_words(3);
        team.push(format!("{}: {}{}", a.name, doing(view, &w)?, if edits.is_empty() { String::new() } else { format!(". Edits {}", one_line(&edits, 300)) }));
    }
    if !free.is_empty() {
        team.push(format!("free: {}", some(free, 10)));
    }
    let landing: Vec<Submission> = view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())?;
    let goals: Vec<Task> = view.all("WHERE wish <> '' AND state IN ('open', 'taken') ORDER BY id LIMIT 50", ())?;
    let open: Vec<Task> = view.all("WHERE state = 'open' ORDER BY priority DESC, id LIMIT 100", ())?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 5", ())?;
    let asked: Vec<Message> = view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())?;
    Ok(reply! {
        "team": look.fit(team, 20, ""),
        "landing": look.fit(landing.iter().map(|s| format!("{} by {}: {}", s.id, s.agent, one_line(&s.summary, 120))).collect(), 8, ""),
        "not_answered": look.fit(asked.iter().map(|m| said(m, |text| one_line(text, 160))).collect(), 6, ""),
        "wished_for": look.fit(goals.iter().map(|t| format!("{} {}", t.id, one_line(&t.title, 120))).collect(), 8, ""),
        "open": look.fit(open.iter().map(|t| tasks::line(view, t, false)).collect::<Result<_>>()?, 10, ""),
        "trunk": look.fit(last.iter().map(change_line).collect(), 5, "show C1.."),
    })
}

fn doing(view: &View, w: &Workspace) -> Result<String> {
    Ok(match (w.review, w.task) {
        (Some(s), _) => format!("reviews {s} {}", one_line(&view.submission(s)?.summary, 100)),
        (None, Some(t)) => format!("{t} {}", one_line(&view.task(t)?.title, 100)),
        (None, None) => "edits that belong to no task yet".into(),
    })
}

/// `C12 by ann, 3h ago: Search finds messages`
pub fn change_line(c: &Change) -> String {
    let by = if c.agent.is_empty() { String::new() } else { format!(" by {}", c.agent) };
    format!("{}{by}, {} ago: {}", c.id, ago(c.at), one_line(&c.summary, 160))
}

pub fn agent(look: &Look, name: &str) -> Result<Reply> {
    let view = look.view;
    let silent = view.project.silence(name).as_millis() as i64;
    let mut reply = Reply::default();
    if name != look.who.name {
        reply.put("agent", format!("{name}{}", if view.project.is_here(name) { String::new() } else { format!(", silent for {}", knujia_core::time::span(silent)) }));
    }
    match work::current(view, name)? {
        Some(w) => reply = reply.and(workspace(look, &w)?),
        None => reply.put("on", "nothing"),
    }
    let last: Vec<Change> = view.all("WHERE agent = ?1 ORDER BY id DESC LIMIT 3", (name,))?;
    reply.put("landed", look.fit(last.iter().map(change_line).collect(), 3, ""));
    Ok(reply)
}

/// What somebody is on, and their edits.
fn workspace(look: &Look, w: &Workspace) -> Result<Reply> {
    let state = if w.state == WorkState::Active { String::new() } else { format!(", {}", w.state) };
    let mut reply = reply! { "on": format!("{}: {}{state}", w.id, doing(look.view, w)?), "saved": format!("{} ago", ago(w.updated)), "note": short(&w.note, 1200) };
    let last: Option<Submission> = look.view.first("WHERE workspace = ?1 ORDER BY id DESC LIMIT 1", (w.id,))?;
    reply.put("landing", last.and_then(|s| match s.state {
        Landing::Open => Some(format!("{} is in line", s.id)),
        Landing::Collided | Landing::Failed | Landing::Changes => Some(format!("{} came back ({}), start says why", s.id, s.state)),
        _ => None,
    }));
    reply.put("to_settle", w.conflicts.iter().map(|c| &c.path).collect::<Vec<_>>());
    edits(look, w.base_tree, w.tree, &w.id.to_string(), &mut reply)?;
    Ok(reply)
}

/// The difference between two snapshots: in words, or line by line if it is about certain files.
fn edits(look: &Look, from: Hash, to: Hash, of: &str, reply: &mut Reply) -> Result<()> {
    let mut edits: Vec<Edit> = between(look.view, from, to, |path| look.is_within(path))?;
    if !look.within.is_empty() && edits.len() <= 3 {
        for e in &edits {
            let lines = e.lines(look.view, look.room.get().max(1500) / edits.len())?;
            reply.put(&e.path, quoted(&lines));
        }
        if edits.is_empty() {
            reply.put("edits", format!("none in {}", look.within));
        }
        return Ok(());
    }
    // Working it all out for a thousand files would only be thrown away.
    edits.sort_by_key(|e| is_test(&e.path, "") || e.path.ends_with(".lock"));
    let mut list = in_words(look.view, &edits[..edits.len().min(40)])?;
    list.extend(edits.iter().skip(40).map(|e| e.path.clone()));
    let example = edits.last().map_or("", |e| &e.path);
    reply.put("edits", look.fit(list, 40, &format!("show {of} path={example}")));
    Ok(())
}

fn change(look: &Look, id: ChangeId) -> Result<Reply> {
    let c = look.view.get_change(id)?;
    let mut reply = reply! {
        "change": format!("{}{}", change_line(&c), if c.kind == ChangeKind::Land { String::new() } else { format!(" ({})", c.kind) }),
        "for": c.task.map(|t| look.view.task(t)).transpose()?.map(|t| format!("{} {}", t.id, one_line(&t.title, 160))),
        "wished_for": wish(look.view, c.task)?,
        "why": short(&c.why, 1500),
        "ruled_out": short(&c.ruled_out, 1000),
        "how_it_went": detail(&c.detail),
    };
    look.room.set(look.room.get().saturating_sub(render(&reply.clone().into()).len()));
    let before: Option<Hash> = look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?;
    edits(look, before.unwrap_or(*knujia_core::objects::EMPTY_TREE), c.tree, &id.to_string(), &mut reply)?;
    Ok(reply)
}

/// What the hub remembers about how something went.
fn detail(detail: &Json<serde_json::Map<String, serde_json::Value>>) -> String {
    short(&render(&serde_json::Value::Object(detail.0.clone())), 600)
}

/// The words of the person who wanted what a task is for.
fn wish(view: &View, task: Option<TaskId>) -> Result<Option<String>> {
    let Some(goal) = task.map(|t| view.task(t)).transpose()?.and_then(|t| t.goal()) else { return Ok(None) };
    Ok(Some(format!("{goal} {}", short(&view.task(goal)?.wish, 600))))
}

/// What happened in between.
fn range(look: &Look, from: ChangeId, to: ChangeId) -> Result<Reply> {
    let (a, b) = (look.view.get_change(from)?, look.view.get_change(to)?);
    let mut all: Vec<Change> = look.view.all("WHERE id > ?1 AND id <= ?2 ORDER BY id DESC LIMIT 500", (from, to))?;
    if !look.within.is_empty() {
        let end = format!("{}0", look.within);
        let ids: Vec<ChangeId> = look.view.column(
            "SELECT DISTINCT c.change FROM paths p CROSS JOIN change_paths c ON c.path = p.id WHERE c.change > ?1 AND c.change <= ?2 AND (p.path = ?3 OR p.path > ?3 || '/' AND p.path < ?4)",
            (from, to, &look.within, end),
        )?;
        all.retain(|c| ids.contains(&c.id));
    }
    // Half of the room is for what is different in the end.
    look.room.set(look.room.get() / 2);
    let mut reply = reply! { "changes": look.fit(all.iter().map(change_line).collect(), 40, &format!("show {from}..{}", ChangeId(to.0 - 20).max(from))) };
    look.room.set(look.room.get() + super::ROOM / 2);
    edits(look, a.tree, b.tree, &format!("{from}..{to}"), &mut reply)?;
    Ok(reply)
}

fn submission(look: &Look, id: SubmissionId) -> Result<Reply> {
    let view = look.view;
    let s = view.submission(id)?;
    let mut reply = reply! {
        "submission": format!("{id} by {}, {} ago: {}", s.agent, ago(s.at), one_line(&s.summary, 160)),
        "state": s.change.map_or_else(|| s.state.to_string(), |c| format!("{} as {c}", s.state)),
        "for": s.task.map(|t| view.task(t)).transpose()?.map(|t| format!("{} {}", t.id, one_line(&t.title, 160))),
        "wished_for": wish(view, s.task)?,
        "why": short(&s.why, 1500),
        "ruled_out": short(&s.ruled_out, 1000),
        "how_it_goes": detail(&s.detail),
        "reviews": reviews::visible(view, look.who, &s)?.iter().map(|r| short(r, 600)).collect::<Vec<_>>(),
    };
    look.room.set(look.room.get().saturating_sub(render(&reply.clone().into()).len()));
    edits(look, s.base_tree, s.tree, &id.to_string(), &mut reply)?;
    Ok(reply)
}

fn task(look: &Look, id: TaskId) -> Result<Reply> {
    let view = look.view;
    let t = view.task(id)?;
    let mut reply = tasks::describe(view, &t)?;
    reply.put("task", format!("{}, {} ago", tasks::line(view, &t, false)?, ago(t.at)));
    if let Some(spec) = reply.get("spec").and_then(|s| s.as_str()).map(|s| short(s, 3000)) {
        reply.put("spec", spec);
    }
    let parts: Vec<Task> = view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 ORDER BY tasks.id LIMIT 50", (id,))?;
    reply.put("needs", look.fit(parts.iter().map(|t| tasks::line(view, t, false)).collect::<Result<_>>()?, 12, ""));
    let work: Vec<Workspace> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 5", (id,))?;
    let line = |w: &Workspace| Ok(format!("{} by {}, {}, {} ago{}", w.id, w.agent, w.state, ago(w.updated), if w.note.is_empty() { String::new() } else { format!(": {}", one_line(&w.note, 200)) }));
    reply.put("work", look.fit(work.iter().map(line).collect::<Result<_>>()?, 5, ""));
    let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 20", (id,))?;
    reply.put("landed", look.fit(landed.iter().map(change_line).collect(), 8, ""));
    Ok(reply)
}

/// `M7 ann to ben, 3m ago: Does next() wait?`
fn said(m: &Message, text: impl Fn(&str) -> String) -> String {
    format!("{} {} to {}, {} ago: {}", m.id, if m.sender.is_empty() { "the hub" } else { &m.sender }, one_line(&m.target, 100), ago(m.at), text(&m.text))
}

/// A message with what it answers and what was answered.
fn message(look: &Look, id: MessageId) -> Result<Reply> {
    let m = look.view.message(id)?;
    let line = |m: &Message, most| said(m, |text| short(text, most));
    let replies: Vec<Message> = look.view.all("WHERE reply_to = ?1 ORDER BY id LIMIT 50", (id,))?;
    Ok(reply! {
        "answers": m.reply_to.map(|id| look.view.message(id)).transpose()?.map(|m| line(&m, 600)),
        "message": line(&m, 4000),
        "options": &m.options.0,
        "about": m.task,
        "replies": look.fit(replies.iter().map(|m| line(m, 600)).collect(), 20, ""),
    })
}

/// An earlier state of some work, and what is different now.
fn checkpoint(look: &Look, id: CheckpointId) -> Result<Reply> {
    let k = look.view.checkpoint(id)?;
    let w = look.view.workspace(k.workspace)?;
    let mut reply = reply! { "save": format!("{id} of {} ({}), {} ago", w.agent, w.id, ago(k.at)), "note": short(&k.note, 1200), "go_back": (w.agent == look.who.name).then(|| format!("undo {id}")) };
    let mut since = Reply::default();
    edits(look, k.tree, w.tree, &id.to_string(), &mut since)?;
    reply.put("since_then", since);
    Ok(reply)
}
