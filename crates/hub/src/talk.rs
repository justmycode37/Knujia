//! Messages between agents, and between agents and people. News rides along with every reply.
//! Who answers a person, and what happens if a person doesn't answer, is in `answers`.

use crate::hub::{Caller, Ctx, Found};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::{Topic, answers, names, work};
use knujia_core::commands::{Call, Say};
use knujia_core::ids::*;
use knujia_core::objects::{Source, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, ago, now};
use knujia_core::{Error, Result, err, fail, reply};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;

/// How much a message matters to one of its readers. If there are too many, the smallest come first.
pub mod rank {
    /// A person says it.
    pub const PERSON: i64 = 0;
    /// Somebody asks this agent, or answers it.
    pub const ANSWER: i64 = 1;
    /// Somebody says it to this agent.
    pub const DIRECT: i64 = 2;
    /// The hub: what became of a landing, what isn't true any more.
    pub const HUB: i64 = 3;
    /// To everyone who has to do with a task or a file.
    pub const GROUP: i64 = 4;
    pub const ALL: i64 = 5;
}

// --- Saying something ---

pub fn say(ctx: &Ctx, a: &Say) -> Result<Found> {
    let reply = send(ctx, a, "")?;
    // The answer comes as news, like everything else. Waiting only makes sense if there can be one.
    let sent = reply.get("sent").and_then(|id| id.as_str()).and_then(|id| id.parse::<MessageId>().ok());
    let waits = match sent.filter(|_| a.wait_s.is_some()) {
        Some(id) => ctx.project.read(|view| Ok(view.message(id)?.state == Talk::Open && reply.get("away").is_none()))?,
        None => false,
    };
    Ok(Found { until: if waits { vec![Topic::Inbox(ctx.who.name.clone())] } else { vec![] }, ..reply.into() })
}

const MOST_NAMES: usize = 20;

/// Who gets a message.
#[derive(Default)]
struct To {
    /// As others see it.
    target: Vec<String>,
    readers: BTreeMap<String, i64>,
    task: Option<TaskId>,
    /// Files and directories, where it stays for those who come later.
    places: Vec<String>,
    /// It has to be in plain words.
    person: bool,
}

impl To {
    fn add(&mut self, target: impl ToString, readers: impl IntoIterator<Item = String>, rank: i64) {
        let target = target.to_string();
        if !self.target.contains(&target) {
            self.target.push(target);
        }
        for name in readers {
            let known = self.readers.entry(name).or_insert(rank);
            *known = rank.min(*known);
        }
    }
}

/// `about` is what a person had in front of them, or what they pointed at, in a few words. An id or a
/// path in it decides who answers.
pub fn send(ctx: &Ctx, a: &Say, about: &str) -> Result<Reply> {
    let who = ctx.who;
    let text = a.text.trim();
    if text.is_empty() {
        fail!("bad_input", "\"text\" is missing.");
    }
    let asks = asks(text) || !a.options.is_empty() || a.wait_s.is_some();
    ctx.commit(|tx| {
        let mut original = a.reply_to.map(|id| tx.message(id)).transpose()?;
        let mut to = To::default();
        let mut replaces = None;
        match (&a.to, &original) {
            (Some(names), _) => {
                if names.split(',').count() > MOST_NAMES {
                    fail!("too_many", "More than {MOST_NAMES} readers. Say it to a task, a path or \"all\".");
                }
                names.split(',').map(str::trim).filter(|name| !name.is_empty()).try_for_each(|name| find_readers(tx, who, name, asks, &mut to))?;
            }
            (None, Some(m)) => replaces = readers_of_answer(tx, who, m, asks, &mut to)?,
            (None, None) if who.person => to.target.push("team".into()),
            (None, None) => {}
        }
        if original.is_none() && !asks && !who.person {
            original = answers::meant(tx, who, to.readers.keys())?;
        }
        if to.target == [&*who.name] {
            return Err(err!("yourself", "You are {}.", who.name).next("Say who else it is for."));
        }
        if to.target.is_empty() {
            return Err(err!("no_reader", "Who is it for?").next("Say it with to, or answer a message with reply_to."));
        }
        let asker = original.as_ref().map(|m| tx.agent(&m.sender)).transpose()?.flatten();
        // Asking back is no answer, except to a person: they see that somebody takes care of it, and
        // what they say next goes on from there.
        let is_answer = !asks || to.person && asker.is_some_and(|asker| asker.person);
        let answered = original.as_ref().filter(|m| m.sender != who.name && matches!(m.state, Talk::Open | Talk::Decided) && is_answer);
        if let Some(m) = answered {
            // Whoever asked gets the answer, whoever else it goes to.
            asker_of(tx, m, &mut to)?;
            answers::close(tx, m.id)?;
        }
        to.readers.remove(&who.name);
        if to.person && !who.person {
            names::for_people(tx, text)?;
            a.options.iter().try_for_each(|option| names::for_people(tx, option))?;
            if asks && a.options.is_empty() {
                return Err(err!("options_needed", "A person may be asleep, so a question to them needs options.").next("Give the answers to choose from in options, first the one you go on with. One is enough: what you will do if they say nothing."));
            }
        }
        // What a person says needs somebody who does something about it, also if whoever asked is gone.
        let wants_answer = if who.person { answered.is_none() || !to.readers.keys().any(|name| tx.project.is_here(name)) } else { asks };
        let m = Message {
            target: to.target.join(", "),
            text: text.into(),
            task: to.task.or(original.as_ref().and_then(|m| m.task)),
            reply_to: original.as_ref().map(|m| m.id),
            options: Json(a.options.clone()),
            about: about.trim().into(),
            state: if wants_answer { Talk::Open } else { Talk::Said },
            due: (to.person && asks && !who.person).then(|| now() + answers::HOUR),
            ..message(&who.name)
        };
        let readers: Vec<(&str, i64)> = to.readers.iter().map(|(name, rank)| (name.as_str(), if who.person { rank::PERSON } else { *rank })).collect();
        let id = deliver(tx, &m, &readers)?;
        for place in &to.places {
            tx.run("INSERT OR IGNORE INTO places (path, message) VALUES (?1, ?2)", (place, id))?;
        }
        if let Some(old) = replaces {
            tx.run("UPDATE messages SET state = 'replaced' WHERE id = ?1", (old,))?;
        }
        let mut reply = reply! { "sent": id, "replaces": replaces };
        if who.person && wants_answer {
            let mut first: Vec<String> = original.iter().flat_map(|m| [Some(m.sender.clone()), m.agent.clone()]).flatten().collect();
            if to.target != ["all"] {
                first.extend(to.readers.into_keys());
            }
            first.extend(answers::behind(tx, &format!("{about} {text}"))?);
            let agent = answers::assign(tx, id, &first)?;
            reply.put("to", agent.unwrap_or_else(|| "whoever is free first".into()));
            return Ok(reply);
        }
        tell_sender(tx, a, &to, asks, &mut reply)?;
        Ok(reply)
    })
}

/// Whom one part of `to` means.
fn find_readers(tx: &Tx, who: &Caller, wanted: &str, asks: bool, to: &mut To) -> Result<()> {
    let name = wanted.trim_start_matches('@');
    let name = name.strip_prefix("task:").unwrap_or(name).trim();
    let direct = if asks { rank::ANSWER } else { rank::DIRECT };
    match name.to_lowercase().as_str() {
        "team" if who.person => {
            to.target.push("team".into());
            return Ok(());
        }
        "all" | "everyone" | "team" | "agents" => {
            to.add("all", here(tx)?, rank::ALL);
            return Ok(());
        }
        "person" | "human" | "user" => {
            to.person = true;
            to.add("person", tx.column::<String>("SELECT name FROM agents WHERE person", ())?, rank::ANSWER);
            return Ok(());
        }
        _ => {}
    }
    if let Some(agent) = tx.first::<Agent>("WHERE lower(name) = lower(?1)", (name,))? {
        to.person |= agent.person;
        to.add(if agent.person { "person" } else { &agent.name }, [agent.name.clone()], direct);
        return Ok(());
    }
    match parse_ref(name) {
        Some(Ref::Task(id)) => {
            let task = tx.task(id)?;
            to.task = Some(task.id);
            let mut readers = those_in(tx, &task)?;
            if task.state == TaskState::Taken {
                readers.extend(work::free(tx)?);
            }
            to.add(id, readers, rank::GROUP);
            return Ok(());
        }
        Some(Ref::Workspace(id)) => {
            to.add(id, [tx.workspace(id)?.agent], direct);
            return Ok(());
        }
        Some(Ref::Submission(id)) => {
            to.add(id, [tx.submission(id)?.agent], direct);
            return Ok(());
        }
        Some(Ref::Change(id)) => {
            to.add(id, [tx.get_change(id)?.agent], direct);
            return Ok(());
        }
        Some(Ref::Message(id)) => return Err(err!("bad_reader", "{id} is a message.").next(format!("Answer it with reply_to={id}."))),
        Some(Ref::Checkpoint(_)) | None => {}
    }
    // Part of a name is enough if it can only be one: "mirror" is opus-mirror.
    let here = here(tx)?;
    let mut fits = here.iter().filter(|agent| agent.split(['-', '_', '.']).any(|part| part.eq_ignore_ascii_case(name)));
    if let (Some(agent), None) = (fits.next(), fits.next()) {
        to.add(agent, [agent.clone()], direct);
        return Ok(());
    }
    if let Some(path) = known_path(tx, name)? {
        let mut readers = if path == "." { here } else { workers(tx, &path)? };
        if asks && readers.iter().all(|reader| *reader == who.name) {
            // Nobody is at it now, but somebody knows it.
            readers.extend(tx.changes_of(&path, ChangeId(0), 1)?.pop().map(|c| c.agent).filter(|agent| tx.project.is_here(agent)));
        }
        to.add(&path, readers, rank::GROUP);
        to.places.push(path);
        return Ok(());
    }
    if let [function] = &names::functions(name)[..] {
        let at = definitions(tx, function)?;
        if !at.is_empty() {
            to.places.extend(at.iter().map(|(_, path)| path.clone()));
            to.add(name, at.into_iter().map(|(agent, _)| agent), rank::GROUP);
            return Ok(());
        }
    }
    Err(unknown_reader(tx, wanted, here)?)
}

fn unknown_reader(view: &View, wanted: &str, mut here: Vec<String>) -> Result<Error> {
    let wanted = short(wanted, 80);
    if wanted.contains(['/', '.']) {
        let file = wanted.trim_end_matches('/').rsplit('/').next().unwrap_or_default().replace(['%', '_'], "");
        let similar: Vec<String> = view.column("SELECT path FROM paths WHERE path LIKE '%' || ?1 ORDER BY length(path) LIMIT 3", (file,))?;
        let error = err!("no_such_path", "There is no {wanted} in this project.").status(404);
        return Ok(error.next(if similar.is_empty() { "Say it to the directory it will be in.".into() } else { format!("Perhaps you mean {}.", some(similar, 3)) }));
    }
    let like = wanted.to_lowercase();
    here.sort_by_cached_key(|name| distance(&name.to_lowercase(), &like));
    let doing = here.iter().take(6).map(|name| Ok(match work::current(view, name)? {
        Some(w) => format!("{name} ({})", work::doing(view, &w)?),
        None => name.clone(),
    }));
    let doing = doing.collect::<Result<Vec<_>>>()?;
    let error = err!("unknown_reader", "Nobody here is called \"{wanted}\".").status(404);
    Ok(error.next(if doing.is_empty() { "Nobody else is here now. Say it to a task or a path, and whoever comes gets it.".into() } else { format!("Here now: {}. Or say it to a task, a path, \"person\" or \"all\".", some(doing, 6)) }))
}

/// How many letters differ between two names.
pub fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.chars().count()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.chars().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (corner + usize::from(x != y)).min(above + 1).min(row[j] + 1);
            corner = above;
        }
    }
    row.pop().unwrap_or_default()
}

/// Whom an answer reaches. If it corrects something that was said to a file or directory, it takes
/// its place there, and the id of the old one comes back.
fn readers_of_answer(tx: &Tx, who: &Caller, m: &Message, asks: bool, to: &mut To) -> Result<Option<MessageId>> {
    let places: Vec<String> = tx.column("SELECT path FROM places WHERE message = ?1", (m.id,))?;
    let by_person = tx.agent(&m.sender)?.is_some_and(|agent| agent.person);
    // What a person said stays until a person says something else.
    let replaces = !places.is_empty() && !asks && !is_question(m) && (who.person || !by_person);
    if replaces || m.sender == who.name {
        for name in m.target.split(", ").filter(|name| !name.is_empty()) {
            find_readers(tx, who, name, asks, to)?;
        }
    }
    if m.sender.is_empty() && !replaces {
        return Err(err!("no_reader", "{} is from the hub, which reads no messages.", m.id).next("Say who it is for with to."));
    }
    if m.sender != who.name && !m.sender.is_empty() {
        let known = std::mem::take(&mut to.target);
        asker_of(tx, m, to)?;
        if replaces {
            to.target = known;
        }
    }
    to.places = if replaces { places } else { vec![] };
    Ok(replaces.then_some(m.id))
}

/// An answer reaches whoever asked, and whoever goes on with their work if they are gone.
fn asker_of(tx: &Tx, m: &Message, to: &mut To) -> Result<()> {
    let by_person = tx.agent(&m.sender)?.is_some_and(|agent| agent.person);
    let mut readers = vec![m.sender.clone()];
    if !by_person && !tx.project.is_here(&m.sender) {
        readers.extend(m.task.map(|id| tx.task(id)).transpose()?.and_then(|task| task.agent));
    }
    to.person |= by_person;
    let target = to.readers.contains_key(&m.sender).then(|| to.target.clone());
    to.add(if by_person { "person" } else { &m.sender }, readers, rank::ANSWER);
    // "all" had them in it already.
    to.target = target.unwrap_or(std::mem::take(&mut to.target));
    Ok(())
}

/// What the sender can't know: who gets it, who is gone, and who could answer instead.
fn tell_sender(tx: &Tx, a: &Say, to: &To, asks: bool, reply: &mut Reply) -> Result<()> {
    let readers: Vec<&String> = to.readers.keys().collect();
    let as_asked = readers.len() == 1 && (a.to.as_deref() == Some(readers[0]) || a.to.is_none());
    if !as_asked && !to.person {
        reply.put("to", some(&readers, 10));
    }
    let mut away = vec![];
    if !to.person {
        for name in readers.iter().copied().filter(|name| !tx.project.is_here(name)).take(3) {
            let seen = tx.agent(name)?.map_or(0, |agent| agent.seen);
            let task = tx.value::<TaskId>("SELECT task FROM workspaces WHERE agent = ?1 AND task IS NOT NULL ORDER BY id DESC LIMIT 1", (name,))?.map(|id| tx.task(id)).transpose()?;
            let next = task.and_then(|task| Some((task.id, task.agent.filter(|agent| agent != name && task.state == TaskState::Taken)?)));
            let instead = match next {
                Some((task, agent)) => format!("{agent} goes on with their {task}"),
                None => format!("Here now: {}", some(here(tx)?, 5)),
            };
            away.push(format!("{name} was last here {} ago. {instead}.", ago(seen)));
        }
    }
    reply.put("away", away);
    if readers.is_empty() && !to.person {
        reply.put("next", match (asks, to.task) {
            (_, Some(task)) => format!("Nobody is on {task}. Whoever takes it will read this."),
            (false, None) if !to.places.is_empty() => "Nobody is there now. Whoever works there later gets this.".into(),
            _ => "Nobody is there who could answer. Decide yourself, and go on.".to_string(),
        });
    }
    Ok(())
}

// --- Who has to do with what ---

/// All agents who are here.
pub fn here(view: &View) -> Result<Vec<String>> {
    let mut agents: Vec<String> = view.column("SELECT name FROM agents WHERE NOT person ORDER BY seen DESC", ())?;
    agents.retain(|name| view.project.is_here(name));
    Ok(agents)
}

/// Everyone in a task: who is on it or on a part of it, who made it, who has talked about it, and
/// who reviews it.
fn those_in(view: &View, task: &Task) -> Result<Vec<String>> {
    view.column(
        "SELECT name FROM agents WHERE NOT person AND name IN (
           SELECT ?2 UNION SELECT ?3 UNION SELECT sender FROM messages WHERE task = ?1
           UNION SELECT agent FROM workspaces WHERE task = ?1 AND state = 'active'
           UNION SELECT t.agent FROM task_needs n JOIN tasks t ON t.id = n.needs WHERE n.task = ?1 AND t.state = 'taken'
           UNION SELECT r.agent FROM submissions s JOIN reviews r ON r.submission = s.id WHERE s.task = ?1 AND s.state = 'open')",
        (task.id, &task.agent, &task.made_by),
    )
}

/// A path that is there or was, as it is written in the database. "." is the whole project. Of a
/// pattern it is the directory that everything lies in: "src/**/*.rs" is src.
fn known_path(view: &View, text: &str) -> Result<Option<String>> {
    let parts = text.split(':').next().unwrap_or_default().split('/').filter(|part| !["", "."].contains(part));
    let path = parts.take_while(|part| !part.contains(['*', '?', '{'])).collect::<Vec<_>>().join("/");
    if path.is_empty() {
        return Ok(text.starts_with(['.', '/', '*']).then(|| ".".into()));
    }
    let (from, to) = below(&path);
    let known: Option<i64> = view.value("SELECT 1 FROM paths WHERE path = ?1 OR (path > ?2 AND path < ?3) LIMIT 1", (&path, from, to))?;
    Ok(known.map(|_| path))
}

/// Everything in a directory lies between these two, because "0" comes after "/".
fn below(path: &str) -> (String, String) {
    (format!("{path}/"), format!("{path}0"))
}

/// Who edits something there, or is on a task that names it.
fn workers(view: &View, path: &str) -> Result<Vec<String>> {
    let (from, to) = below(path);
    let mut agents: Vec<String> = view.column(
        "SELECT DISTINCT w.agent FROM paths p JOIN edits e ON e.path = p.id JOIN workspaces w ON w.id = e.workspace
         WHERE (p.path = ?1 OR (p.path > ?2 AND p.path < ?3)) AND w.state = 'active'",
        (path, from, to),
    )?;
    let within = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    for task in view.all::<Task>("WHERE state = 'taken'", ())? {
        if names::paths(&format!("{} {}", task.title, task.spec)).iter().any(|named| within(named, path) || within(path, named)) {
            agents.extend(task.agent);
        }
    }
    agents.sort_unstable();
    agents.dedup();
    Ok(agents)
}

/// Who edits a file that has this function or type, and which file that is.
fn definitions(view: &View, name: &str) -> Result<Vec<(String, String)>> {
    let last = name.rsplit("::").next().unwrap_or(name).as_bytes();
    let mut found = vec![];
    for w in view.all::<Workspace>("WHERE id IN (SELECT workspace FROM edits)", ())? {
        for path in view.column::<String>("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path WHERE e.workspace = ?1 ORDER BY p.path", (w.id,))? {
            let Some(file) = find(view, w.tree, &path)? else { continue };
            let text = view.blob(file.hash)?;
            let has_it = text.windows(last.len()).any(|part| part == last)
                && knujia_code::outline(&path, &text).iter().any(|s| s.name == name || s.name.strip_suffix(name).is_some_and(|rest| rest.ends_with("::")));
            if has_it {
                found.push((w.agent.clone(), path));
            }
        }
    }
    Ok(found)
}

// --- Delivering ---

/// A message that isn't delivered yet, with nothing in it.
pub fn message(from: &str) -> Message {
    Message {
        id: MessageId(0),
        sender: from.into(),
        target: String::new(),
        text: String::new(),
        task: None,
        reply_to: None,
        options: Json::default(),
        about: String::new(),
        state: Talk::Said,
        agent: None,
        due: None,
        at: now(),
    }
}

pub fn deliver(tx: &Tx, m: &Message, readers: &[(&str, i64)]) -> Result<MessageId> {
    let id = MessageId(tx.insert(
        "INSERT INTO messages (sender, target, text, task, reply_to, options, about, state, agent, due, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        (&m.sender, &m.target, &m.text, m.task, m.reply_to, &m.options, &m.about, m.state, &m.agent, m.due, m.at),
    )?);
    readers.iter().try_for_each(|(name, rank)| give(tx, id, name, *rank))?;
    if !m.sender.is_empty() {
        tx.event("said", &m.sender, id, &short(&m.text, 200))?;
    }
    Ok(id)
}

/// Puts a message into somebody's inbox, once more if they had it already.
pub fn give(tx: &Tx, id: MessageId, name: &str, rank: i64) -> Result<()> {
    tx.run("INSERT OR REPLACE INTO receipts (agent, message, rank) VALUES (?1, ?2, ?3)", (name, id, rank))?;
    tx.ring(Topic::Inbox(name.into()));
    Ok(())
}

/// Tells some agents something. `from` is empty if the hub itself says it.
pub fn tell(tx: &Tx, from: &str, to: &[impl AsRef<str>], text: &str, task: Option<TaskId>) -> Result<Option<MessageId>> {
    if to.is_empty() {
        return Ok(None);
    }
    let target = if from.is_empty() { String::new() } else { to.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(", ") };
    let rank = if from.is_empty() { rank::HUB } else { rank::GROUP };
    let readers: Vec<_> = to.iter().map(|name| (name.as_ref(), rank)).collect();
    deliver(tx, &Message { target, text: text.into(), task, ..message(from) }, &readers).map(Some)
}

/// Tells how things stand with something, such as S5. What the readers haven't heard about it yet
/// is worthless now, so they never will.
pub fn update(tx: &Tx, to: &[impl AsRef<str>], thing: impl Display, text: &str, task: Option<TaskId>) -> Result<()> {
    let target = thing.to_string();
    for name in to {
        tx.run(
            "UPDATE receipts SET read = ?1 WHERE agent = ?2 AND read IS NULL
             AND message IN (SELECT m.id FROM receipts r INDEXED BY receipts_unread JOIN messages m ON m.id = r.message WHERE r.agent = ?2 AND r.read IS NULL AND r.rank = ?3 AND m.target = ?4)",
            (now(), name.as_ref(), rank::HUB, &target),
        )?;
    }
    let readers: Vec<_> = to.iter().map(|name| (name.as_ref(), rank::HUB)).collect();
    deliver(tx, &Message { target, text: text.into(), task, ..message("") }, &readers)?;
    Ok(())
}

// --- News ---

/// An answer that wasn't confirmed for this long is lost, and what was in it comes again. Until then
/// it may still be on its way, while the same agent makes another call.
const ON_ITS_WAY: Millis = 10_000;

/// As much as anybody wants to read next to an answer. The rest comes with the next one.
const MOST: usize = 8;
const MOST_TEXT: usize = 6_000;

impl Project {
    /// The answers to these calls have arrived, and so has the news in them.
    pub fn heard(&self, who: &str, calls: &[&str]) -> Result<()> {
        if calls.is_empty() {
            return Ok(());
        }
        let news = self.read(|view| {
            let mut news = vec![];
            for call in calls {
                if view.value::<i64>("SELECT 1 FROM receipts INDEXED BY receipts_given WHERE agent = ?1 AND given = ?2 AND read IS NULL LIMIT 1", (who, call))?.is_some() {
                    news.push(*call);
                }
            }
            Ok(news)
        })?;
        if news.is_empty() {
            return Ok(());
        }
        self.write(|tx| news.iter().try_for_each(|call| tx.run("UPDATE receipts INDEXED BY receipts_given SET read = ?1 WHERE agent = ?2 AND given = ?3 AND read IS NULL", (now(), who, call)).map(drop)))
    }
}

/// What an agent hasn't heard yet: messages, outcomes of its landings, what is no longer true. A
/// call that waits (`waiting`) only gets it if there is something it should stop waiting for.
pub fn news(ctx: &Ctx, waiting: Option<&Call>) -> Result<Vec<String>> {
    let me = &ctx.who.name;
    let wakes = match waiting {
        // It waits for a certain answer, and not for gossip.
        Some(Call::Say(_)) => rank::DIRECT,
        _ => i64::MAX,
    };
    const NEW: &str = "r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2)";
    let first = |view: &View| view.value::<i64>(&format!("SELECT r.rank FROM receipts r WHERE {NEW} ORDER BY r.rank, r.message LIMIT 1"), (me, now() - ON_ITS_WAY));
    // The same call once more, because its answer got lost: exactly the same news, so that both of
    // us know what it has heard.
    let again = |view: &View| view.all::<Message>("JOIN receipts r INDEXED BY receipts_given ON r.message = messages.id WHERE r.agent = ?1 AND r.given = ?2 AND r.read IS NULL ORDER BY r.rank, r.message", (me, ctx.id));
    let (is_new, given) = ctx.project.read(|view| Ok((first(view)?.is_some_and(|rank| rank <= wakes), if ctx.id.is_empty() { vec![] } else { again(view)? })))?;
    if !given.is_empty() {
        return ctx.project.read(|view| given.iter().map(|m| line(view, m, me, MOST_OF_ONE)).collect());
    }
    if !is_new {
        return Ok(vec![]);
    }
    ctx.project.write(|tx| {
        let since = now() - ON_ITS_WAY;
        let next: Vec<Message> = tx.all(&format!("JOIN receipts r ON r.message = messages.id WHERE {NEW} ORDER BY r.rank, r.message LIMIT ?3"), (me, since, MOST as i64))?;
        let mut lines: Vec<String> = vec![];
        for m in &next {
            let line = line(tx, m, me, MOST_OF_ONE)?;
            if !lines.is_empty() && lines.iter().map(String::len).sum::<usize>() + line.len() > MOST_TEXT {
                break;
            }
            // Without an id there is no way to know whether it arrives.
            let read = ctx.id.is_empty().then(now);
            tx.run("UPDATE receipts SET given = ?1, at = ?2, read = ?3 WHERE agent = ?4 AND message = ?5", (ctx.id, now(), read, me, m.id))?;
            lines.push(line);
        }
        let more = tx.value::<i64>(&format!("SELECT count(*) FROM (SELECT 1 FROM receipts r WHERE {NEW} LIMIT 100)"), (me, since))?.unwrap_or_default();
        if more > 0 {
            lines.push(format!("{} more with your next call.", if more < 100 { more.to_string() } else { "Over 99".into() }));
        }
        Ok(lines)
    })
}

const MOST_OF_ONE: usize = 2_000;
/// Of something that isn't new.
pub const MOST_OF_OLD: usize = 500;

/// A message as its reader needs it: from whom, what about, and what to do about it. Only the first
/// line of what somebody wrote stands without a mark, so nobody can speak in another one's name.
pub fn line(view: &View, m: &Message, reader: &str, most: usize) -> Result<String> {
    if m.sender.is_empty() {
        return Ok(m.text.clone());
    }
    let person = view.agent(&m.sender)?.is_some_and(|agent| agent.person);
    let mut line = format!("{} from {}{}", m.id, m.sender, if person { " (a person)" } else { "" });
    // What isn't true any more is better forgotten than quoted.
    match m.reply_to.map(|id| view.message(id)).transpose()?.filter(|original| !original.sender.is_empty() && original.state != Talk::Replaced) {
        Some(original) => {
            let whose = if original.sender == reader { "your".into() } else { format!("{}'s", original.sender) };
            line += &format!(" to {whose} {} \"{}\"", original.id, crate::show::one_line(&original.text, 60));
            // The team went on without them, with the first option.
            if person && view.value::<i64>("SELECT 1 FROM messages WHERE reply_to = ?1 AND sender = ''", (original.id,))?.is_some() {
                line += ", which had gone on without an answer. This one counts";
            }
        }
        None if m.target != reader && m.target != "team" => line += &format!(" to {}", m.target),
        None => {}
    }
    if now() - m.at > 120_000 {
        line += &format!(", {} ago", ago(m.at));
    }
    if !m.about.is_empty() {
        line += &format!(", about {}", crate::show::one_line(&m.about, 500));
    }
    line += &format!(": {}", short(&m.text, most).replace('\n', "\n> "));
    if m.text.chars().nth(most).is_some() {
        line += &format!(" (all of it: show {})", m.id);
    }
    if !m.options.is_empty() {
        line += &format!("\nTo choose from: {}", crate::show::one_line(&m.options.join(" | "), 1_000));
    }
    if person && m.state == Talk::Open && let Some(agent) = &m.agent {
        line += &if agent != reader { format!("\n{agent} answers them.") } else { format!("\nYou answer them: say with reply_to={0}, in plain words. If there is something to build, make it a goal: task with asked_in={0}.", m.id) };
    }
    Ok(line)
}

// --- What was said before ---

/// What was said about a task, oldest first. What whoever is on it will hear as news isn't in it.
pub fn thread(view: &View, task: TaskId) -> Result<Vec<String>> {
    let mut messages: Vec<Message> = view.all(
        "WHERE task = ?1 AND sender <> '' AND NOT EXISTS (
           SELECT 1 FROM receipts r WHERE r.message = messages.id AND r.read IS NULL AND r.agent = (SELECT agent FROM tasks WHERE id = ?1))
         ORDER BY id DESC LIMIT 10",
        (task,),
    )?;
    messages.reverse();
    messages.iter().map(|m| line(view, m, &m.target, MOST_OF_OLD)).collect()
}

/// What whoever works on these files should know: what was said to them, and to the directories they
/// are in. The most fitting first.
pub fn about(view: &View, paths: &[String]) -> Result<Vec<String>> {
    // How far away from one of the files something was said.
    let mut near: HashMap<MessageId, usize> = HashMap::new();
    let mut looked_at: HashMap<&str, usize> = HashMap::new();
    for path in paths.iter().take(200) {
        let (from, to) = below(path);
        for id in view.column("SELECT message FROM places WHERE path > ?1 AND path < ?2 LIMIT 20", (from, to))? {
            near.insert(id, 0);
        }
        let above = std::iter::successors(Some(path.as_str()), |path| path.rsplit_once('/').map(|(above, _)| above));
        for (steps, path) in above.enumerate() {
            let known = looked_at.entry(path).or_insert(steps);
            *known = steps.min(*known);
        }
    }
    looked_at.insert(".", usize::MAX);
    for (path, steps) in looked_at {
        for id in view.column("SELECT message FROM places WHERE path = ?1 ORDER BY message DESC LIMIT 20", (path,))? {
            let known = near.entry(id).or_insert(steps);
            *known = steps.min(*known);
        }
    }
    let mut found = vec![];
    for (id, steps) in near {
        let m = view.message(id)?;
        if m.state != Talk::Replaced && !is_question(&m) {
            let person = view.agent(&m.sender)?.is_some_and(|agent| agent.person);
            found.push((!person, steps, std::cmp::Reverse(id), m));
        }
    }
    found.sort_by_key(|(person, steps, id, _)| (*person, *steps, *id));
    found.iter().take(5).map(|(.., m)| line(view, m, "", MOST_OF_OLD)).collect()
}

/// Somebody wants to know something. Questions are no use to those who come later.
fn is_question(m: &Message) -> bool {
    asks(&m.text) || !m.options.is_empty()
}

/// Whether a text has a question in it, and not just a question mark, as in `read()?;` or `a?.b`.
pub fn asks(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_end_matches(|c: char| "\"'”’»)*_".contains(c));
        word.strip_suffix(['?', '？', '؟']).is_some_and(|before| before.ends_with(|c: char| c.is_alphanumeric() || "\"”»)`".contains(c)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_told_from_code() {
        for text in ["Which port?", "Is it \"a\"? I think so.", "(Really?)", "Should I call land()?", "本当に？"] {
            assert!(asks(text), "{text}");
        }
        for text in ["let x = read()?;", "a?.b", "Take x ? y : z", "https://a.b/?c=d", "Done.", "?", ""] {
            assert!(!asks(text), "{text}");
        }
    }

    #[test]
    fn names_that_are_close_are_near() {
        assert_eq!(["ann", "anne", "ben", ""].map(|name| distance(name, "ann")), [0, 1, 2, 3]);
    }
}
