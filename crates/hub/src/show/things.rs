//! The project at a glance, agents, and everything that has an id.

use super::edits::{between, in_words};
use super::*;
use knujia_core::time::span;

/// Agents, ids and ranges of changes. What looks like one but isn't there may be something else.
pub fn by_name(look: &Look, what: &str) -> Result<Option<Reply>> {
    if let Some(agent) = agent_named(look.view, what)? {
        return self::agent(look, &agent.name).map(Some);
    }
    if let Some((from, to)) = what.split_once("..")
        && let Some(Ref::Change(from)) = parse_ref(from)
        && let Some(Ref::Change(to)) = if to.is_empty() { Some(Ref::Change(look.view.head()?.id)) } else { parse_ref(to) }
    {
        return range(look, from.min(to), from.max(to)).map(Some);
    }
    let found = match parse_ref(what) {
        Some(Ref::Task(id)) => task(look, id),
        Some(Ref::Workspace(id)) => look.view.workspace(id).and_then(|w| workspace(look, &w)),
        Some(Ref::Submission(id)) => submission(look, id),
        Some(Ref::Change(id)) => change(look, id),
        Some(Ref::Message(id)) => message(look, id),
        Some(Ref::Checkpoint(id)) => checkpoint(look, id),
        None => return Ok(None),
    };
    // `t1` can be the name of a variable.
    found.map(Some).or_else(|e| if e.is("not_found") { Ok(None) } else { Err(e) })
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
        let name = if a.name == look.who.name { format!("{} (you)", a.name) } else { a.name.clone() };
        if a.workspace.is_none() {
            free.push(name);
            continue;
        }
        if team.len() >= 20 {
            team.push(String::new());
            continue;
        }
        let Some(w) = work::current(view, &a.name)? else {
            free.push(name);
            continue;
        };
        let edits = near::footprint(view, &w)?.in_words(3);
        team.push(format!("{name}: {}{}", work::doing(view, &w)?, if edits.is_empty() { String::new() } else { format!(". Edits {}", one_line(&edits, 300)) }));
    }
    if !free.is_empty() {
        team.push(format!("free: {}", some(&free, 10)));
    }
    let landing: Vec<Submission> = view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())?;
    let goals: Vec<Task> = view.all("WHERE wish <> '' AND state IN ('open', 'taken') ORDER BY id LIMIT 50", ())?;
    let open: Vec<Task> = view.all("WHERE state = 'open' ORDER BY priority DESC, id LIMIT 100", ())?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 5", ())?;
    let asked: Vec<Message> = view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())?;
    let open_lines: Vec<String> = open.iter().enumerate().map(|(i, t)| if i < 10 { tasks::line(view, t, false) } else { Ok(String::new()) }).collect::<Result<_>>()?;
    Ok(reply! {
        "landing": look.fit(landing.iter().map(|s| format!("{} by {}: {}", s.id, s.agent, one_line(&s.summary, 120))), 8, ""),
        "not_answered": look.fit(asked.iter().map(|m| said(m, |text| one_line(text, 160))), 6, ""),
        "wished_for": look.fit(goals.iter().map(|t| format!("{} {}", t.id, one_line(&t.title, 120))), 8, ""),
        "open": look.fit(open_lines, 10, ""),
        "trunk": look.fit(last.iter().map(change_line), 5, "show C1.."),
        // The longest comes last, so that it takes no room from what waits for somebody.
        "team": look.fit(team, 20, ""),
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
        reply.put("agent", format!("{name}{}", if view.project.is_here(name) { String::new() } else { format!(", silent for {}", span(silent)) }));
    }
    match work::current(view, name)? {
        Some(w) => reply = reply.and(workspace(look, &w)?),
        None => reply.put("on", "nothing"),
    }
    let last: Vec<Change> = view.all("WHERE agent = ?1 ORDER BY id DESC LIMIT 3", (name,))?;
    reply.put("landed", look.fit(last.iter().map(change_line), 3, ""));
    Ok(reply)
}

/// What somebody is on, and their edits.
fn workspace(look: &Look, w: &Workspace) -> Result<Reply> {
    let state = if w.state == WorkState::Active { String::new() } else { format!(", {}", w.state) };
    let mut reply = reply! { "on": format!("{}: {}{state}", w.id, work::doing(look.view, w)?), "note": short(&w.note, 1200) };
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
    let mut edits = between(look.view, from, to, |path| look.is_within(path))?;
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
    let list = in_words(look.view, &edits[..edits.len().min(40)])?.into_iter().chain(edits.iter().skip(40).map(|e| e.path.clone()));
    reply.put("edits", look.fit(list, 40, &format!("show {of} path={}", edits.last().map_or("", |e| &e.path))));
    Ok(())
}

fn change(look: &Look, id: ChangeId) -> Result<Reply> {
    let c = look.view.get_change(id)?;
    let before: Option<Hash> = look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))?;
    let kind = if c.kind == ChangeKind::Land { String::new() } else { format!(" ({})", c.kind) };
    let reply = reply! { "change": format!("{}{kind}", change_line(&c)) };
    told(look, reply, c.task, [&c.why, &c.ruled_out], &c.detail, [before.unwrap_or(*EMPTY_TREE), c.tree], &id.to_string())
}

fn submission(look: &Look, id: SubmissionId) -> Result<Reply> {
    let s = look.view.submission(id)?;
    let reply = reply! {
        "submission": format!("{id} by {}, {} ago: {}", s.agent, ago(s.at), one_line(&s.summary, 160)),
        "state": s.change.map_or_else(|| s.state.to_string(), |c| format!("{} as {c}", s.state)),
        "reviews": reviews::visible(look.view, look.who, &s)?.iter().map(|r| short(r, 600)).collect::<Vec<_>>(),
    };
    told(look, reply, s.task, [&s.why, &s.ruled_out], &s.detail, [s.base_tree, s.tree], &id.to_string())
}

/// What somebody landed or wants to land: for what, why, how it went, and the edits.
fn told(look: &Look, mut reply: Reply, task: Option<TaskId>, [why, ruled_out]: [&str; 2], detail: &serde_json::Map<String, serde_json::Value>, [from, to]: [Hash; 2], id: &str) -> Result<Reply> {
    reply.put("for", task.map(|t| look.view.task(t)).transpose()?.map(|t| format!("{} {}", t.id, one_line(&t.title, 160))));
    reply.put("wished_for", wish(look.view, task)?);
    reply.put("why", short(why, 1500));
    reply.put("ruled_out", short(ruled_out, 1000));
    reply.put("how_it_went", short(&render(&serde_json::Value::Object(detail.clone())), 600));
    look.room.set(look.room.get().saturating_sub(render(&reply.clone().into()).len()));
    edits(look, from, to, id, &mut reply)?;
    Ok(reply)
}

/// The words of the person who wanted what a task is for.
pub fn wish(view: &View, task: Option<TaskId>) -> Result<Option<String>> {
    let Some(goal) = task.map(|t| view.task(t)).transpose()?.and_then(|t| t.goal()) else { return Ok(None) };
    Ok(Some(format!("{goal} {}", one_line(&view.task(goal)?.wish, 600))))
}

/// The last changes to a file or a directory, after one and up to another.
pub fn changes_in(view: &View, path: &str, after: ChangeId, upto: ChangeId, most: usize) -> Result<Vec<Change>> {
    view.all(
        "WHERE id IN (SELECT c.change FROM paths p CROSS JOIN change_paths c ON c.path = p.id WHERE p.path = ?1 OR p.path > ?1 || '/' AND p.path < ?1 || '0')
         AND id > ?2 AND id <= ?3 ORDER BY id DESC LIMIT ?4",
        (path, after, upto, most as i64),
    )
}

/// What happened in between.
fn range(look: &Look, from: ChangeId, to: ChangeId) -> Result<Reply> {
    let (a, b) = (look.view.get_change(from)?.tree, look.view.get_change(to)?.tree);
    let all = if look.within.is_empty() { look.view.all("WHERE id > ?1 AND id <= ?2 ORDER BY id DESC LIMIT 500", (from, to))? } else { changes_in(look.view, &look.within, from, to, 500)? };
    // What is different in the end needs room, too.
    let mut reply = reply! { "changes": look.fit(all.iter().map(change_line), 20, &format!("show {from}..{}", ChangeId(to.0 - 20).max(from))) };
    edits(look, a, b, &format!("{from}..{to}"), &mut reply)?;
    Ok(reply)
}

fn task(look: &Look, id: TaskId) -> Result<Reply> {
    let view = look.view;
    let t = view.task(id)?;
    let mut reply = tasks::describe(view, &t)?;
    reply.put("task", format!("{}, {} ago", tasks::line(view, &t, false)?, ago(t.at)));
    reply.put("spec", short(&t.spec, 3000));
    let needs: Vec<Task> = view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 ORDER BY tasks.id LIMIT 50", (id,))?;
    reply.put("needs", look.fit(needs.iter().map(|t| tasks::line(view, t, false)).collect::<Result<Vec<_>>>()?, 12, ""));
    let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 20", (id,))?;
    reply.put("landed", look.fit(landed.iter().map(change_line), 8, ""));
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
        "replies": look.fit(replies.iter().map(|m| line(m, 600)), 20, ""),
    })
}

/// An earlier state of some work, and what is different now.
fn checkpoint(look: &Look, id: CheckpointId) -> Result<Reply> {
    let k = look.view.checkpoint(id)?;
    let w = look.view.workspace(k.workspace)?;
    let mut reply = reply! { "save": format!("{id} of {} ({}), {} ago. The edits are those since then.", w.agent, w.id, ago(k.at)), "note": short(&k.note, 1200) };
    edits(look, k.tree, w.tree, &id.to_string(), &mut reply)?;
    Ok(reply)
}
