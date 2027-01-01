//! The project at a glance, agents, and everything that has an id.

use super::edits::{between, in_words};
use super::*;
use crate::{called, checking};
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
    talk::named(view, name.trim_start_matches('@'))
}

/// Everybody who is here and works, those first who have just done something, and who is free.
fn working(look: &Look) -> Result<(Vec<(String, Workspace)>, Vec<String>)> {
    let view = look.view;
    let agents: Vec<Agent> = view.all("WHERE NOT person ORDER BY seen DESC LIMIT 200", ())?;
    let (mut working, mut free) = (vec![], vec![]);
    for a in agents.iter().filter(|a| view.project.is_here(&a.name)) {
        match work::current(view, &a.name)? {
            Some(w) => working.push((a.name.clone(), w)),
            None => free.push(a.name.clone()),
        }
    }
    Ok((working, free))
}

fn in_line(view: &View) -> Result<Vec<Submission>> {
    view.all("WHERE state = 'open' ORDER BY id LIMIT 50", ())
}

fn say_landing(view: &View, s: &Submission) -> Result<String> {
    Ok(format!("{} {}: {}", s.id, called::author(view, &s.agent, &s.detail)?, one_line(&s.summary, 120)))
}

/// The whole project: who does what, what is about to land, what waits.
pub fn team(look: &Look) -> Result<Reply> {
    let view = look.view;
    // What isn't shown is only counted, so nothing has to be worked out for it.
    const TEAM: usize = 20;
    const OPEN: usize = 10;
    let (working, free) = working(look)?;
    let name = |name: &String| Ok(if *name == look.who.name { format!("{name} (you)") } else { called::with_kind(view, name)? });
    let shown = &working[..working.len().min(TEAM)];
    let summaries = near::glance_edits(view, &shown.iter().map(|(_, w)| w).collect::<Vec<_>>(), 3)?;
    let mut team: Vec<String> = shown
        .iter()
        .zip(summaries)
        .map(|((who, w), edits)| {
            Ok(format!("{}: {}{}", name(who)?, work::doing(view, w)?, if edits.is_empty() { String::new() } else { format!(". Edits {}", one_line(&edits, 300)) }))
        })
        .collect::<Result<_>>()?;
    team.extend(std::iter::repeat_n(String::new(), working.len() - shown.len()));
    if !free.is_empty() {
        team.push(format!("free: {}", some(free.iter().map(name).collect::<Result<Vec<_>>>()?, 10)));
    }
    let open = tasks::untaken(view)?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 5", ())?;
    Ok(reply! {
        "landing": look.fit(first(&in_line(view)?, 8, |s| say_landing(view, s))?, 8, ""),
        "open": look.fit(first(&open, OPEN, |t| tasks::line(view, t, ""))?, OPEN, ""),
        "trunk": look.fit(change_lines(view, &last, 5)?, 5, &look.how("C1..")),
        "not_on_trunk": if look.who.person { vec![] } else { crate::taken::left_for(view, &look.who.name, "")? },
        // The longest comes last, so that it takes no room from what waits for somebody.
        "team": look.fit(team, TEAM, ""),
    })
}

/// How much a glance says, in characters without the names of the fields.
const GLANCE: usize = 1400;

/// What an agent may have to do with: whoever is near it, the newest of the rest, and how to see everything.
pub fn glance(look: &Look) -> Result<Reply> {
    let view = look.view;
    if look.who.person {
        return team(look);
    }
    // Of a small team everybody is said, near or not.
    const NEAR: usize = 6;
    const FEW: usize = 3;
    let (mut working, mut free) = working(look)?;
    working.retain(|(name, _)| *name != look.who.name);
    free.retain(|name| *name != look.who.name);
    let mine = work::current(view, &look.who.name)?;
    let mut ties = near::ties(view, &look.who.name, mine.as_ref(), &working)?;
    // Whoever has just done something comes first among those who are as near.
    let mut order: Vec<usize> = (0..working.len()).collect();
    order.sort_by(|a, b| ties[*b].0.total_cmp(&ties[*a].0));
    let shown = order.iter().filter(|i| ties[**i].0 > 0.0).count().clamp(FEW, NEAR).min(order.len());
    let mut team = vec![];
    for i in &order[..shown] {
        let (name, w) = &working[*i];
        team.push([format!("{}: {}", called::with_kind(view, name)?, one_line(&work::doing(view, w)?, 60)), std::mem::take(&mut ties[*i].1)].concat());
    }
    // The rest only by name: of those that agents write to, more than half are not near them.
    let more: Vec<&String> = order[shown..].iter().map(|i| &working[*i].0).collect();
    let rest = [(more.len(), format!("{} more at work ({})", more.len(), some(&more, 20))), (free.len(), format!("{} free", free.len()))].into_iter().filter(|(n, _)| *n > 0).map(|(_, text)| text).collect::<Vec<_>>();
    // An empty answer would look like one that went wrong.
    let rest = if !rest.is_empty() { Some(format!("{}: show team", rest.join(", "))) } else if shown == 0 { Some("nobody else".into()) } else { None };
    // For whoever has just lost its context.
    let you = mine.as_ref().map(|w| work::doing(view, w)).transpose()?.map(|on| format!("on {}: show me", one_line(&on, 40)));
    look.room.set(GLANCE - [&rest, &you].into_iter().flatten().map(String::len).sum::<usize>().min(GLANCE));
    let mut landing = in_line(view)?;
    let near: Vec<&str> = order[..shown].iter().map(|i| working[*i].0.as_str()).collect();
    landing.sort_by_key(|s| if s.agent == look.who.name { 0 } else if near.contains(&s.agent.as_str()) { 1 } else { 2 });
    let open = tasks::untaken(view)?;
    let last: Vec<Change> = view.all("ORDER BY id DESC LIMIT 3", ())?;
    // In the order of what matters most, as there may be no room for the rest. What waits would be lost,
    // and everybody at work is in `show team` anyway.
    let left = look.fit(crate::taken::left_for(view, &look.who.name, "")?, 2, "show team");
    let mut team = look.fit(team, NEAR, "");
    team.extend(rest);
    let (trunk, _) = look.portion(change_lines(view, &last, 3)?.iter().map(|line| one_line(line, 90)), 3);
    let landing = look.fit(landing.iter().map(|s| Ok(one_line(&say_landing(view, s)?, 90))).collect::<Result<Vec<_>>>()?, 3, "show team");
    let open = look.fit(open.iter().enumerate().map(|(i, t)| if i < FEW { Ok(one_line(&tasks::line(view, t, "")?, 110)) } else { Ok(String::new()) }).collect::<Result<Vec<_>>>()?, FEW, "show team");
    Ok(reply! { "you": you, "landing": landing, "open": open, "trunk": trunk, "not_on_trunk": left, "team": team })
}

/// `C12 by ann, 3h ago: Search finds messages`
pub fn change_line(view: &View, c: &Change) -> Result<String> {
    let by = if c.agent.is_empty() { String::new() } else { format!(" {}", called::author(view, &c.agent, &c.detail)?) };
    // When a project became public is nobody's business.
    let when = if c.at == 0 { String::new() } else { format!(", {} ago", ago(c.at)) };
    Ok(format!("{}{by}{when}: {}", c.id, one_line(&c.summary, 100)))
}

pub fn change_lines(view: &View, changes: &[Change], most: usize) -> Result<Vec<String>> {
    first(changes, most, |c| change_line(view, c))
}

/// The same for whoever looks, who may be from outside.
pub(super) fn known_lines(look: &Look, changes: &[Change], most: usize) -> Result<Vec<String>> {
    first(changes, most, |c| change_line(look.view, &look.known(c.clone())?))
}

/// The rest is only counted, so nothing has to be worked out for it.
fn first<T>(all: &[T], most: usize, line: impl Fn(&T) -> Result<String>) -> Result<Vec<String>> {
    all.iter().enumerate().map(|(i, one)| if i < most { line(one) } else { Ok(String::new()) }).collect()
}

pub fn agent(look: &Look, name: &str) -> Result<Reply> {
    let view = look.view;
    let silent = view.project.silence(name).as_millis() as i64;
    let mut reply = Reply::default();
    if name != look.who.name {
        reply.put("agent", format!("{}{}", called::with_kind(view, name)?, if view.project.is_here(name) { String::new() } else { format!(", silent for {}", span(silent)) }));
    }
    match work::current(view, name)? {
        Some(w) => reply = reply.and(workspace(look, &w)?),
        None => reply.put("on", "nothing"),
    }
    let last: Vec<Change> = view.all("WHERE agent = ?1 ORDER BY id DESC LIMIT 3", (name,))?;
    reply.put("landed", look.fit(if look.closely { vec![] } else { change_lines(view, &last, 3)? }, 3, ""));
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
    let c = look.known(look.view.get_change(id)?)?;
    let before: Option<Hash> = if look.is_first(id) { None } else { look.view.value("SELECT tree FROM changes WHERE id = ?1", (id.0 - 1,))? };
    let kind = if c.kind == ChangeKind::Land { String::new() } else { format!(" ({})", c.kind) };
    let mut reply = reply! { "change": format!("{}{kind}", change_line(look.view, &c)?) };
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
        "submission": format!("{id} {}, {} ago: {}", called::author(look.view, &s.agent, &s.detail)?, ago(s.at), one_line(&s.summary, 100)),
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
            reply.put("for", task.map(|t| look.view.task(t)).transpose()?.map(|t| format!("{} {}", t.id, one_line(&t.title, 120))));
        }
        reply.put("why", short(why, 800));
        reply.put("ruled_out", short(ruled_out, 400));
        // Passing checks and proof are noise on a landed change; failures keep their output.
        let mut detail = if look.is_inside() { detail.clone() } else { Default::default() };
        ["run", "reviews", MADE_ON, reviews::WRITERS].iter().for_each(|key| _ = detail.shift_remove(*key));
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
    let mut reply = reply! { "changes": look.fit(known_lines(look, &all, 20)?, 20, &look.how(&format!("{from}..{}", ChangeId(to.0 - 20).max(from)))) };
    edits(look, [a, b], &format!("{from}..{to}"), &from.to_string(), &mut reply)?;
    Ok(reply)
}

fn task(look: &Look, id: TaskId) -> Result<Reply> {
    let view = look.view;
    let t = view.task(id)?;
    let mut reply = tasks::describe(view, &t, &look.who.name)?;
    reply.put("task", format!("{}, {} ago", tasks::line(view, &t, "")?, ago(t.at)));
    reply.put("spec", short(&t.spec, 3000));
    let needs: Vec<Task> = view.all("JOIN task_needs n ON n.needs = tasks.id WHERE n.task = ?1 ORDER BY tasks.id LIMIT 50", (id,))?;
    reply.put("needs", look.fit(needs.iter().map(|t| tasks::line(view, t, "")).collect::<Result<Vec<_>>>()?, 12, ""));
    let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT 20", (id,))?;
    reply.put("landed", look.fit(change_lines(view, &landed, 8)?, 8, ""));
    Ok(reply)
}

/// What was said about something, as far as there is room, the newest first to come.
fn said(look: &Look, thing: &Ref) -> Result<Vec<String>> {
    lines(look, &chat::about_thing(look.view, thing)?, 10, &look.how(&thing.to_string()))
}

/// The whole chat, or what was said before a message.
pub fn chat(look: &Look, before: Option<MessageId>) -> Result<Reply> {
    const PAGE: usize = 20;
    // One more than are shown says that there are more.
    let mut messages = chat::messages(look.view, before, PAGE + 1)?;
    messages.reverse();
    let (mut shown, left) = look.portion(old_lines(look, &messages)?, PAGE);
    if let Some(oldest) = shown.len().checked_sub(1).map(|last| messages[last].id) {
        // Whatever there was no room for is still news.
        *look.heard.borrow_mut() = messages[..shown.len()].iter().map(|m| m.id).collect();
        if left > 0 {
            shown.push(format!("older: {}", look.how(&format!("chat:{oldest}"))));
        }
    }
    shown.reverse();
    Ok(reply! { "chat": shown })
}

/// A message with what it answers and what was answered.
fn message(look: &Look, id: MessageId) -> Result<Reply> {
    let m = look.view.message(id)?;
    look.heard.borrow_mut().push(id);
    let line = |m: &Message, most| talk::line(look.view, m, &look.who.name, most);
    let replies: Vec<Message> = look.view.all("WHERE reply_to = ?1 ORDER BY id LIMIT 50", (id,))?;
    Ok(reply! {
        "answers": m.reply_to.map(|id| look.view.message(id)).transpose()?.map(|m| line(&m, 600)).transpose()?,
        "message": line(&m, talk::MOST_LETTERS)?,
        "points_at": points::with(look.view, &m, &look.who.name, 4 * ROOM)?.trim_start(),
        "files": points::files(look.view, id)?,
        "replies": look.fit(replies.iter().map(|m| line(m, 600)).collect::<Result<Vec<_>>>()?, 20, ""),
    })
}

/// The newest of these messages that there is room for, in the order in which they were said.
fn lines(look: &Look, messages: &[Message], most: usize, more: &str) -> Result<Vec<String>> {
    let mut lines = look.fit(old_lines(look, messages.iter().rev().take(most + 1))?, most, more);
    lines.reverse();
    Ok(lines)
}

fn old_lines<'m>(look: &Look, messages: impl IntoIterator<Item = &'m Message>) -> Result<Vec<String>> {
    messages.into_iter().map(|m| talk::line(look.view, m, &look.who.name, talk::MOST_OF_OLD)).collect()
}

/// An earlier state of some work, and what is different now.
fn checkpoint(look: &Look, id: CheckpointId) -> Result<Reply> {
    let k = look.view.checkpoint(id)?;
    let w = look.view.workspace(k.workspace)?;
    let mut reply = reply! { "save": format!("{id} of {} ({}), {} ago. Edits since then:", w.agent, w.id, ago(k.at)), "note": short(&k.note, 800) };
    edits(look, [k.tree, w.tree], &id.to_string(), &id.to_string(), &mut reply)?;
    Ok(reply)
}
