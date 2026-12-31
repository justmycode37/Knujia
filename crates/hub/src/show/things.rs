//! The project at a glance, agents, and everything that has an id.

use super::edits::{between, in_words};
use super::*;
use crate::checking;
use knujia_core::paths::leading;
use knujia_core::time::span;

/// Agents, ids and ranges of changes. What looks like one but isn't there may be something else.
pub fn by_name(look: &Look, what: &str) -> Result<Option<Reply>> {
    if let Some(agent) = agent_named(look.view, what)? {
        return self::agent(look, &agent.name).map(Some);
    }
    by_id(look, what)
}

pub fn by_id(look: &Look, what: &str) -> Result<Option<Reply>> {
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
    // What isn't shown is only counted, so nothing has to be worked out for it.
    const TEAM: usize = 20;
    const OPEN: usize = 10;
    let (mut working, mut free, mut overflow) = (vec![], vec![], 0);
    for a in agents.iter().filter(|a| view.project.is_here(&a.name)) {
        let name = if a.name == look.who.name { format!("{} (you)", a.name) } else { a.name.clone() };
        let Some(w) = work::current(view, &a.name)? else {
            free.push(name);
            continue;
        };
        if working.len() >= TEAM {
            overflow += 1;
            continue;
        }
        working.push((name, w));
    }
    let ws: Vec<&Workspace> = working.iter().map(|(_, w)| w).collect();
    let summaries = near::glance_edits(view, &ws, 3)?;
    let mut team: Vec<String> = working
        .iter()
        .zip(summaries)
        .map(|((name, w), edits)| {
            Ok(format!("{name}: {}{}", work::doing(view, w)?, if edits.is_empty() { String::new() } else { format!(". Edits {}", one_line(&edits, 300)) }))
        })
        .collect::<Result<_>>()?;
    team.extend(std::iter::repeat_n(String::new(), overflow));
    if !free.is_empty() {
        team.push(format!("free: {}", some(&free, 10)));
    }
    let landing: Vec<Submission> = view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())?;
    let open: Vec<Task> = view.all("WHERE state = 'open' ORDER BY priority DESC, id LIMIT 100", ())?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 5", ())?;
    Ok(reply! {
        "landing": look.fit(landing.iter().map(|s| format!("{} by {}: {}", s.id, s.agent, one_line(&s.summary, 120))), 8, ""),
        "open": look.fit(open.iter().enumerate().map(|(i, t)| if i < OPEN { tasks::line(view, t, false) } else { Ok(String::new()) }).collect::<Result<Vec<_>>>()?, OPEN, ""),
        "trunk": look.fit(last.iter().map(change_line), 5, &look.how("C1..")),
        "not_on_trunk": if look.who.person { vec![] } else { crate::taken::not_on_trunk(view, false)? },
        // The longest comes last, so that it takes no room from what waits for somebody.
        "team": look.fit(team, TEAM, ""),
    })
}

/// `C12 by ann, 3h ago: Search finds messages`
pub fn change_line(c: &Change) -> String {
    let by = if c.agent.is_empty() { String::new() } else { format!(" by {}", c.agent) };
    format!("{}{by}, {} ago: {}", c.id, ago(c.at), one_line(&c.summary, 100))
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
    reply.put("landed", look.fit(last.iter().filter(|_| !look.closely).map(change_line), 3, ""));
    Ok(reply)
}

/// What somebody is on, and their edits.
fn workspace(look: &Look, w: &Workspace) -> Result<Reply> {
    let state = if w.state == WorkState::Active { String::new() } else { format!(", {}", w.state) };
    let mut reply = reply! { "on": format!("{}: {}{state}", w.id, work::doing(look.view, w)?) };
    if !look.closely {
        reply.put("note", short(&w.note, 1200));
        let last = landing::last(look.view, w.id)?;
        if last.as_ref().is_some_and(|s| s.state == Landing::Open) {
            reply.put("held_up", checking::held_up(look.view, &w.agent)?);
        }
        reply.put("landing", last.and_then(|s| match s.state {
            Landing::Open => Some(format!("{} is in line", s.id)),
            Landing::Collided | Landing::Failed | Landing::Changes => Some(format!("{} came back ({}), start says why", s.id, s.state)),
            _ => None,
        }));
        reply.put("to_settle", w.conflicts.iter().map(|c| leading(&c.path)).collect::<Vec<_>>());
    }
    edits(look, [w.base_tree, w.tree], &w.id.to_string(), &format!("before:{}", w.id), &mut reply)?;
    Ok(reply)
}

/// The difference between two snapshots: in words, or line by line if somebody looks closely, as far
/// as there is room. `of` is what has these edits, and `before` what it had been.
fn edits(look: &Look, [from, to]: [Hash; 2], of: &str, before: &str, reply: &mut Reply) -> Result<()> {
    let mut edits = between(look.view, from, to, |path| look.is_within(path))?;
    edits.sort_by_key(|e| is_test(&e.path, "") || e.path.ends_with(".lock"));
    let mut shown = 0;
    let mut diff = Reply::default();
    if look.closely {
        if edits.is_empty() {
            reply.put("edits", if look.within.is_empty() { "none".into() } else { format!("none in {}", look.within) });
        }
        // The others are at least named.
        let mut left = if edits.len() > 1 { look.room.get() * 3 / 4 } else { look.room.get() }.max(1500);
        let wanted = look.lines.clone().unwrap_or(1..=usize::MAX);
        for e in &edits {
            let (text, next) = e.lines(look.view, &wanted, left, if look.visit.is_some() { "" } else { before })?;
            left = left.saturating_sub(text.len());
            look.room.set(look.room.get().saturating_sub(text.len()));
            diff.put(&e.path, quoted(if text.is_empty() { "no changed lines" } else { &text }));
            shown += 1;
            if let Some(next) = next {
                let end = if *wanted.end() == usize::MAX { String::new() } else { wanted.end().to_string() };
                reply.put("more", look.how_in(of, &format!("{}:{next}-{end}", e.path)));
            }
            if next.is_some() || left < 500 {
                break;
            }
        }
    }
    reply.put("diff", diff);
    let edits = &edits[shown..];
    // Working it all out for a thousand files would only be thrown away.
    let list = in_words(look.view, &edits[..edits.len().min(40)])?.into_iter().chain(edits.iter().skip(40).map(|e| leading(&e.path)));
    reply.put("edits", look.fit(list, 40, &look.how_in(of, edits.last().map_or("", |e| &e.path))));
    Ok(())
}

/// The change that came from a commit. Its hash stands in old texts, and can be cut short as in Git.
pub fn from_commit(view: &View, hash: &str) -> Result<Option<Change>> {
    if !(7..=64).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    // In these words, so that the index finds it.
    view.first("WHERE json_extract(detail, '$.origin.commit') BETWEEN ?1 AND ?1 || 'g' ORDER BY id LIMIT 1", (hash.to_ascii_lowercase(),))
}

pub fn change(look: &Look, id: ChangeId) -> Result<Reply> {
    if id < look.since() {
        return Err(unknown(&id.to_string()));
    }
    let c = look.known(look.view.get_change(id)?);
    let before: Option<Hash> = if look.is_first(id) { None } else { look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))? };
    let kind = if c.kind == ChangeKind::Land { String::new() } else { format!(" ({})", c.kind) };
    let mut reply = reply! { "change": format!("{}{kind}", change_line(&c)) };
    if !look.closely && look.is_inside() {
        let reviews = c.submission.map(|s| reviews::words(look.view, s)).transpose()?.unwrap_or_default();
        reply.put("reviews", look.fit(reviews.iter().map(|r| short(r, 4000)), 10, ""));
        reply.put("said", said(look, &Ref::Change(id))?);
    }
    told(look, reply, c.task, [&c.why, &c.ruled_out], &c.detail, [before.unwrap_or(*EMPTY_TREE), c.tree], &id.to_string(), &ChangeId(id.0 - 1).to_string())
}

fn submission(look: &Look, id: SubmissionId) -> Result<Reply> {
    let s = look.view.submission(id)?;
    let reply = reply! {
        "submission": format!("{id} by {}, {} ago: {}", s.agent, ago(s.at), one_line(&s.summary, 100)),
        "state": s.change.map_or_else(|| s.state.to_string(), |c| format!("{} as {c}", s.state)),
        "waits_for": if s.state == Landing::Open { landing::gates(look.view, &s)? } else { vec![] },
        "reviews": if look.closely { vec![] } else { look.fit(reviews::visible(look.view, look.who, &s)?.iter().map(|r| short(r, 4000)), 10, "") },
        "said": if look.closely { vec![] } else { said(look, &Ref::Submission(id))? },
    };
    told(look, reply, s.task, [&s.why, &s.ruled_out], &s.detail, [s.base_tree, s.tree], &id.to_string(), &format!("before:{id}"))
}

/// What somebody landed or wants to land: for what, why, how it went, and the edits.
fn told(look: &Look, mut reply: Reply, task: Option<TaskId>, [why, ruled_out]: [&str; 2], detail: &serde_json::Map<String, serde_json::Value>, trees: [Hash; 2], id: &str, before: &str) -> Result<Reply> {
    if !look.closely {
        if look.is_inside() {
            // A wish says itself what it is.
            reply.put("for", task.map(|t| look.view.task(t)).transpose()?.filter(|t| !t.is_goal()).map(|t| format!("{} {}", t.id, one_line(&t.title, 120))));
            reply.put("wished_for", wish(look.view, task)?);
        }
        reply.put("why", short(why, 800));
        reply.put("ruled_out", short(ruled_out, 400));
        // Passing checks and proof are noise on a landed change; failures keep their output.
        let mut detail = if look.is_inside() { detail.clone() } else { Default::default() };
        ["run", "reviews", MADE_ON].iter().for_each(|key| _ = detail.shift_remove(*key));
        if !detail.contains_key("output") {
            ["checks", "proof", "numbers"].iter().for_each(|key| _ = detail.shift_remove(*key));
        }
        let most = if detail.contains_key("output") { 2400 } else { 500 };
        reply.put("how_it_went", short(&render(&serde_json::Value::Object(detail)), most));
    }
    look.room.set(look.room.get().saturating_sub(render(&reply.clone().into()).len()));
    edits(look, trees, id, before, &mut reply)?;
    Ok(reply)
}

/// The words of the person who wanted what a task is for.
pub fn wish(view: &View, task: Option<TaskId>) -> Result<Option<String>> {
    let Some(goal) = task.map(|t| view.task(t)).transpose()?.and_then(|t| t.goal()) else { return Ok(None) };
    Ok(Some(format!("{goal} {}", one_line(&view.task(goal)?.wish, 200))))
}

/// The last changes to a file or a directory, after one and up to another.
pub fn changes_in(view: &View, path: &str, after: ChangeId, upto: ChangeId, most: usize) -> Result<Vec<Change>> {
    const IN: &str = "(p.path = ?1 OR p.path > ?1 || '/' AND p.path < ?1 || '0')";
    // In a large directory something happens all the time, so it is found soon by going back. In a
    // small one that could take all of history, but its paths are few.
    let is_large = view.value::<i64>(&format!("SELECT 1 FROM paths p WHERE {IN} LIMIT 1 OFFSET 10000"), (path,))?.is_some();
    let touched = if is_large {
        format!("EXISTS (SELECT 1 FROM change_paths c CROSS JOIN paths p ON p.id = c.path WHERE c.change = changes.id AND {IN})")
    } else {
        format!("id IN (SELECT c.change FROM paths p CROSS JOIN change_paths c ON c.path = p.id WHERE {IN})")
    };
    view.all(&format!("WHERE {touched} AND id > ?2 AND id <= ?3 ORDER BY id DESC LIMIT ?4"), (path, after, upto, most as i64))
}

/// What happened in between.
fn range(look: &Look, from: ChangeId, to: ChangeId) -> Result<Reply> {
    if from < look.since() {
        return Err(unknown(&from.to_string()));
    }
    let (a, b) = (look.view.get_change(from)?.tree, look.view.get_change(to)?.tree);
    let all = if look.within.is_empty() { look.view.all("WHERE id > ?1 AND id <= ?2 ORDER BY id DESC LIMIT 500", (from, to))? } else { changes_in(look.view, &look.within, from, to, 500)? };
    // What is different in the end needs room, too.
    let mut reply = reply! { "changes": look.fit(all.iter().map(change_line), 20, &look.how(&format!("{from}..{}", ChangeId(to.0 - 20).max(from)))) };
    edits(look, [a, b], &format!("{from}..{to}"), &from.to_string(), &mut reply)?;
    Ok(reply)
}

fn task(look: &Look, id: TaskId) -> Result<Reply> {
    let view = look.view;
    let t = view.task(id)?;
    let mut reply = tasks::describe(view, &t, &look.who.name)?;
    reply.put("task", format!("{}, {} ago", tasks::line(view, &t, false)?, ago(t.at)));
    reply.put("spec", short(&t.spec, 3000));
    let needs: Vec<Task> = view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 ORDER BY tasks.id LIMIT 50", (id,))?;
    reply.put("needs", look.fit(needs.iter().map(|t| tasks::line(view, t, false)).collect::<Result<Vec<_>>>()?, 12, ""));
    let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 20", (id,))?;
    reply.put("landed", look.fit(landed.iter().map(change_line), 8, ""));
    Ok(reply)
}

/// What was said about something, as far as there is room, the newest first to come.
fn said(look: &Look, thing: &Ref) -> Result<Vec<String>> {
    lines(look, &chat::about_thing(look.view, thing)?, 10, &format!("show {thing}"))
}

/// The whole chat, or what was said before a message.
pub fn chat(look: &Look, before: Option<MessageId>) -> Result<Reply> {
    const PAGE: usize = 20;
    let messages = chat::messages(look.view, before, PAGE + 1)?;
    if let Some(last) = messages.last() {
        // One more than are shown says that there are more.
        look.heard.set(Some((messages[messages.len().saturating_sub(PAGE)].id, last.id)));
    }
    let older = messages.first().map(|first| format!("show chat:{}", MessageId(first.id.0 + 1))).unwrap_or_default();
    Ok(reply! { "chat": lines(look, &messages, PAGE, &older)? })
}

/// A message with what it answers and what was answered.
fn message(look: &Look, id: MessageId) -> Result<Reply> {
    let m = look.view.message(id)?;
    look.heard.set(Some((id, id)));
    let line = |m: &Message, most| talk::line(look.view, m, &look.who.name, most);
    let replies: Vec<Message> = look.view.all("WHERE reply_to = ?1 ORDER BY id LIMIT 50", (id,))?;
    Ok(reply! {
        "answers": m.reply_to.map(|id| look.view.message(id)).transpose()?.map(|m| line(&m, 600)).transpose()?,
        "message": line(&m, 4000)?,
        "replies": look.fit(replies.iter().map(|m| line(m, 600)).collect::<Result<Vec<_>>>()?, 20, ""),
    })
}

/// The newest of these messages that there is room for, in the order in which they were said.
fn lines(look: &Look, messages: &[Message], most: usize, more: &str) -> Result<Vec<String>> {
    let lines = messages.iter().rev().take(most + 1).map(|m| talk::line(look.view, m, &look.who.name, talk::MOST_OF_OLD)).collect::<Result<Vec<_>>>()?;
    let mut lines = look.fit(lines, most, more);
    lines.reverse();
    Ok(lines)
}

/// An earlier state of some work, and what is different now.
fn checkpoint(look: &Look, id: CheckpointId) -> Result<Reply> {
    let k = look.view.checkpoint(id)?;
    let w = look.view.workspace(k.workspace)?;
    let mut reply = reply! { "save": format!("{id} of {} ({}), {} ago. Edits since then:", w.agent, w.id, ago(k.at)), "note": short(&k.note, 800) };
    edits(look, [k.tree, w.tree], &id.to_string(), &id.to_string(), &mut reply)?;
    Ok(reply)
}
