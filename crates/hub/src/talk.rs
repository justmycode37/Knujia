//! Messages between agents, and between agents and people. News rides along with every reply.
//! Who answers a person, and what happens if a person doesn't answer, is in `answers`.

use crate::hub::{Caller, Ctx};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::{Topic, answers, names, near, work};
use knujia_core::commands::{Call, Say};
use knujia_core::ids::*;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, ago, now};
use knujia_core::{Error, Result, err, fail, reply};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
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
        self.reach(readers, rank);
    }

    fn reach(&mut self, readers: impl IntoIterator<Item = String>, rank: i64) {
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
    let asks = asks(text) || !a.options.is_empty();
    ctx.commit(|tx| {
        let mut names: Vec<&str> = a.to.iter().flat_map(|to| to.split(',')).map(str::trim).filter(|name| !name.is_empty()).collect();
        if names.len() > MOST_NAMES {
            fail!("too_many", "More than {MOST_NAMES} readers. Say it to a task, a path or \"all\".");
        }
        let mut answers = names.extract_if(.., |name| matches!(parse_ref(name), Some(Ref::Message(_)))).collect::<Vec<_>>().into_iter();
        let mut original = answers.next().map(|id| tx.message(id.parse()?)).transpose()?;
        if answers.next().is_some() {
            fail!("too_many", "One answer is for one message.");
        }
        let mut to = To::default();
        let mut replaces = None;
        match &original {
            Some(m) if names.is_empty() => replaces = readers_of_answer(tx, who, m, asks, &mut to)?,
            None if names.is_empty() && who.person => to.target.push("team".into()),
            _ => names.iter().try_for_each(|name| add_readers(tx, who, name, asks, &mut to))?,
        }
        if original.is_none() && !asks && !who.person {
            original = answers::meant(tx, who, to.readers.keys())?;
        }
        if to.target == [&*who.name] {
            return Err(err!("bad_input", "You are {}.", who.name).next("Say who else it is for."));
        }
        if to.target.is_empty() {
            return Err(err!("bad_input", "Who is it for?").next("say --to <name>, or to answer a message: say --to <message>."));
        }
        let by_person = original.as_ref().map_or(Ok(false), |m| tx.is_person(&m.sender))?;
        // Asking back is no answer, except to a person: they see that somebody takes care of it, and
        // what they say next goes on from there.
        let is_answer = !asks || to.person && by_person;
        let answered = original.as_ref().filter(|m| m.sender != who.name && matches!(m.state, Talk::Open | Talk::Decided) && is_answer);
        if let Some(m) = answered {
            // Whoever asked gets the answer, whoever else it goes to.
            add_asker(tx, m, &mut to)?;
            answers::close(tx, m.id)?;
        }
        to.readers.remove(&who.name);
        let (mut text, mut options) = (text.to_string(), a.options.clone());
        if to.person && !who.person {
            // Whoever asks how to start it needs to hear what to type.
            text = names::for_people(tx, &if by_person { text.replace('`', "") } else { text })?;
            options = options.iter().map(|option| names::for_people(tx, option)).collect::<Result<_>>()?;
            if asks && a.options.is_empty() {
                return Err(err!("bad_input", "A person may be asleep, so a question to them needs options.").next("Give the answers to choose from in options, first the one you go on with. One is enough: what you will do if they say nothing."));
            }
        }
        // What a person says needs somebody who does something about it, also if whoever asked is gone.
        let wants_answer = if who.person { answered.is_none() || !to.readers.keys().any(|name| tx.project.is_here(name)) } else { asks };
        let m = Message {
            target: to.target.join(", "),
            text,
            task: to.task.or(original.as_ref().and_then(|m| m.task)),
            reply_to: original.as_ref().map(|m| m.id),
            options: Json(options),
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
            first.extend(answers::behind(tx, &format!("{about} {}", m.text))?);
            let agent = answers::assign(tx, id, &first)?;
            reply.put("to", agent.unwrap_or_else(|| "whoever is free first".into()));
            return Ok(reply);
        }
        tell_sender(tx, a, &to, asks, &mut reply)?;
        Ok(reply)
    })
}

/// Adds whom one part of `to` means.
fn add_readers(tx: &Tx, who: &Caller, wanted: &str, asks: bool, to: &mut To) -> Result<()> {
    let (target, readers, rank) = find_readers(tx, who, wanted, asks, to)?;
    to.add(target, readers, rank);
    Ok(())
}

/// How others see them, who they are, and how much it matters to them.
fn find_readers(tx: &Tx, who: &Caller, wanted: &str, asks: bool, to: &mut To) -> Result<(String, Vec<String>, i64)> {
    let name = wanted.trim_start_matches('@');
    let name = name.strip_prefix("task:").unwrap_or(name).trim();
    let direct = if asks { rank::ANSWER } else { rank::DIRECT };
    match name.to_lowercase().as_str() {
        "team" if who.person => return Ok(("team".into(), vec![], direct)),
        "all" | "everyone" | "team" | "agents" => return Ok(("all".into(), here(tx)?, rank::ALL)),
        "person" | "human" | "user" => {
            to.person = true;
            return Ok(("person".into(), tx.column("SELECT name FROM agents WHERE person", ())?, rank::ANSWER));
        }
        _ => {}
    }
    if let Some(agent) = tx.first::<Agent>("WHERE lower(name) = lower(?1)", (name,))? {
        to.person |= agent.person;
        return Ok((if agent.person { "person".into() } else { agent.name.clone() }, vec![agent.name], direct));
    }
    match parse_ref(name) {
        Some(Ref::Task(id)) => {
            let task = tx.task(id)?;
            to.task = Some(task.id);
            let mut readers = those_in(tx, &task)?;
            if task.state == TaskState::Taken {
                readers.extend(work::free(tx)?);
            }
            return Ok((id.to_string(), readers, rank::GROUP));
        }
        Some(id) => {
            if let Ref::Change(id) = id {
                to.places.push(place_of(tx.get_change(id)?.id));
            }
            if let Some(agent) = whose(tx, &id)? {
                return Ok((name.into(), vec![agent], direct));
            }
        }
        None => {}
    }
    // Part of a name is enough if it can only be one: "mirror" is opus-mirror.
    let here = here(tx)?;
    let mut fits = here.iter().filter(|agent| agent.split(['-', '_', '.']).any(|part| part.eq_ignore_ascii_case(name)));
    if let (Some(agent), None) = (fits.next(), fits.next()) {
        return Ok((agent.clone(), vec![agent.clone()], direct));
    }
    let Some(path) = known_path(tx, who, name)? else { return Err(unknown_reader(tx, who, wanted, here)?) };
    let mut readers = if path == "." { here } else { workers(tx, &path)? };
    if asks && readers.iter().all(|reader| *reader == who.name) {
        // Nobody is at it now, but somebody knows it.
        readers.extend(tx.changes_of(&path, ChangeId(0), 1)?.pop().map(|c| c.agent).filter(|agent| tx.project.is_here(agent)));
    }
    to.places.push(path.clone());
    Ok((path, readers, rank::GROUP))
}

/// Who has made something, or is on it.
pub fn whose(view: &View, id: &Ref) -> Result<Option<String>> {
    let agent: Option<Option<String>> = match id {
        Ref::Task(id) => view.value("SELECT coalesce(agent, (SELECT agent FROM workspaces WHERE task = ?1 ORDER BY id DESC LIMIT 1)) FROM tasks WHERE id = ?1", (id,))?,
        Ref::Change(id) => view.value("SELECT agent FROM changes WHERE id = ?1", (id,))?,
        Ref::Submission(id) => view.value("SELECT agent FROM submissions WHERE id = ?1", (id,))?,
        Ref::Workspace(id) => view.value("SELECT agent FROM workspaces WHERE id = ?1", (id,))?,
        Ref::Message(id) => view.value("SELECT sender FROM messages WHERE id = ?1", (id,))?,
        Ref::Checkpoint(_) => None,
    };
    Ok(agent.flatten())
}

fn unknown_reader(view: &View, who: &Caller, wanted: &str, mut here: Vec<String>) -> Result<Error> {
    let wanted = short(wanted, 80);
    if wanted.contains(['/', '.']) {
        let file = wanted.trim_end_matches('/').rsplit('/').next().unwrap_or_default().replace(['%', '_'], "");
        let similar: Vec<String> = view.column("SELECT path FROM paths WHERE path LIKE '%' || ?1 ORDER BY length(path) LIMIT 3", (file,))?;
        let error = err!("not_found", "There is no {wanted} in this project.").status(404);
        // It will be there, but what is said has to lie somewhere now.
        let mut there = wanted.trim_end_matches('/');
        while there != "." {
            there = there.rsplit_once('/').map_or(".", |(above, _)| above);
            if known_path(view, who, there)?.is_some() {
                break;
            }
        }
        return Ok(error.next(if similar.is_empty() { format!("If it is still to come, say it to what it will be in: say --to \"{there}\".") } else { format!("Perhaps you mean {}.", some(similar, 3)) }));
    }
    let like = wanted.to_lowercase();
    here.sort_by_cached_key(|name| distance(&name.to_lowercase(), &like));
    let doing = here.iter().take(6).map(|name| Ok(match work::current(view, name)? {
        Some(w) => format!("{name} ({})", work::doing(view, &w)?),
        None => name.clone(),
    }));
    let doing = doing.collect::<Result<Vec<_>>>()?;
    let error = err!("not_found", "Nobody here is called \"{wanted}\".").status(404);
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
    let is_at_place = tx.value::<i64>("SELECT 1 FROM places WHERE message = ?1 LIMIT 1", (m.id,))?.is_some();
    // What a person said stays until a person says something else.
    let replaces = is_at_place && !asks && !is_question(m) && (who.person || !tx.is_person(&m.sender)?);
    let is_own = m.sender == who.name;
    if replaces || is_own {
        m.target.split(", ").filter(|name| !name.is_empty()).try_for_each(|name| add_readers(tx, who, name, asks, to))?;
    } else if m.sender.is_empty() {
        return Err(err!("bad_input", "{} is from the hub, which reads no messages.", m.id).next("Say who it is for: say --to <name>."));
    }
    if replaces {
        to.reach([m.sender.clone()], rank::ANSWER);
    } else {
        to.places.clear();
        if !is_own {
            add_asker(tx, m, to)?;
        }
    }
    Ok(replaces.then_some(m.id))
}

fn add_asker(tx: &Tx, m: &Message, to: &mut To) -> Result<()> {
    let by_person = tx.is_person(&m.sender)?;
    to.person |= by_person;
    // "all" had them in it already.
    if !to.readers.contains_key(&m.sender) {
        to.target.push(if by_person { "person".into() } else { m.sender.clone() });
    }
    to.reach(asker(tx, m)?, rank::ANSWER);
    Ok(())
}

/// Whoever wants to know, and whoever goes on with their work if they are gone.
pub fn asker(tx: &Tx, m: &Message) -> Result<Vec<String>> {
    let mut readers = vec![m.sender.clone()];
    if !tx.project.is_here(&m.sender) && !tx.is_person(&m.sender)? {
        readers.extend(m.task.map(|id| tx.task(id)).transpose()?.and_then(|task| task.agent));
    }
    Ok(readers)
}

/// What the sender can't know: who gets it, who is gone, and who could answer instead.
fn tell_sender(tx: &Tx, a: &Say, to: &To, asks: bool, reply: &mut Reply) -> Result<()> {
    if to.person {
        return Ok(());
    }
    let readers: Vec<&String> = to.readers.keys().collect();
    if readers.len() != 1 || a.to.as_ref().is_some_and(|to| to != readers[0]) {
        reply.put("to", some(&readers, 10));
    }
    let mut away = vec![];
    for name in readers.iter().copied().filter(|name| !tx.project.is_here(name)).take(3) {
        let last = tx.agent(name)?.map_or(0, |agent| agent.seen);
        let next: Option<(TaskId, String)> = tx.row("SELECT t.id, t.agent FROM workspaces w JOIN tasks t ON t.id = w.task WHERE w.agent = ?1 AND t.state = 'taken' AND t.agent <> ?1 ORDER BY w.id DESC LIMIT 1", (name,))?;
        let instead = match next {
            Some((task, agent)) => format!("{agent} goes on with their {task}"),
            None => format!("Here now: {}", some(here(tx)?, 5)),
        };
        away.push(format!("{name} (last here {} ago; {instead}).", ago(last)));
    }
    reply.put("away", away);
    if readers.is_empty() {
        reply.put("next", match to.task {
            Some(task) => format!("Nobody is on {task}. Whoever takes it reads this."),
            None if !asks && !to.places.is_empty() => "Nobody is there now; whoever comes to it later reads this.".into(),
            None => "Nobody can answer now. Decide yourself and go on.".into(),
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
fn known_path(view: &View, who: &Caller, text: &str) -> Result<Option<String>> {
    let parts = names::in_project(&who.name, text).split(':').next().unwrap_or_default().split('/').filter(|part| !["", "."].contains(part));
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
    for task in view.all::<Task>("WHERE state = 'taken'", ())? {
        if names::paths(&format!("{} {}", task.title, task.spec)).iter().any(|named| near::is_in(named, path) || near::is_in(path, named)) {
            agents.extend(task.agent);
        }
    }
    agents.sort_unstable();
    agents.dedup();
    Ok(agents)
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
        "INSERT INTO messages (sender, target, text, task, reply_to, options, about, state, agent, due, at, workspace)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, (SELECT workspace FROM agents WHERE name = ?1))",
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

pub const FROM_PERSON_TO_ALL: &str = "target = 'all' AND sender IN (SELECT name FROM agents WHERE person)";

/// Agents come and go with every conversation, so what a person has said to all today is for whoever
/// joins after it too, once. What agents say to all is for those who are there. A question that has
/// its answer is over, and what has become a task comes with that task.
pub fn catch_up(tx: &Tx, name: &str) -> Result<()> {
    let today: Vec<Message> = tx.all(
        &format!(
            "WHERE {FROM_PERSON_TO_ALL} AND at > ?1 AND state <> 'replaced'
             AND NOT EXISTS (SELECT 1 FROM tasks WHERE instr(char(10) || wish || char(10), char(10) || messages.text || char(10)))"
        ),
        (now() - 24 * answers::HOUR,),
    )?;
    for m in today.iter().filter(|m| m.state == Talk::Open || !is_question(m)) {
        tx.run("INSERT OR IGNORE INTO receipts (agent, message, rank) VALUES (?1, ?2, ?3)", (name, m.id, rank::PERSON))?;
    }
    Ok(())
}

/// Something to know about a task: for those in it now, and for whoever takes it later.
pub fn note(tx: &Tx, who: &Caller, task: &Task, text: &str) -> Result<()> {
    let readers = those_in(tx, task)?;
    let readers: Vec<_> = readers.iter().filter(|name| **name != who.name).map(|name| (name.as_str(), rank::DIRECT)).collect();
    deliver(tx, &Message { target: task.id.to_string(), text: text.into(), task: Some(task.id), ..message(&who.name) }, &readers).map(drop)
}

/// Tells some agents something, from the hub itself.
pub fn tell(tx: &Tx, to: &[impl AsRef<str>], text: &str, task: Option<TaskId>) -> Result<()> {
    tell_about(tx, to, String::new(), text, task)
}

/// `target` says what it is about, for whoever looks for it later. Nobody reads that.
pub fn tell_about(tx: &Tx, to: &[impl AsRef<str>], target: String, text: &str, task: Option<TaskId>) -> Result<()> {
    let readers: Vec<_> = to.iter().map(|name| (name.as_ref(), rank::HUB)).collect();
    if !readers.is_empty() {
        deliver(tx, &Message { target, text: text.into(), task, ..message("") }, &readers)?;
    }
    Ok(())
}

/// Tells how things stand with something, such as S5. What the readers haven't heard about it yet
/// is worthless now, so they never will.
pub fn update(tx: &Tx, to: &[impl AsRef<str>], thing: impl Display, text: &str, task: Option<TaskId>) -> Result<()> {
    let target = thing.to_string();
    to.iter().try_for_each(|name| settled(tx, name.as_ref(), &target))?;
    tell_about(tx, to, target, text, task)
}

/// They know how things stand with it, so no news about it comes any more.
pub fn settled(tx: &Tx, name: &str, thing: impl Display) -> Result<()> {
    tx.run(
        "UPDATE receipts SET read = ?1 WHERE agent = ?2 AND read IS NULL
         AND message IN (SELECT m.id FROM receipts r INDEXED BY receipts_unread JOIN messages m ON m.id = r.message WHERE r.agent = ?2 AND r.read IS NULL AND r.rank = ?3 AND m.target = ?4)",
        (now(), name, rank::HUB, thing.to_string()),
    )
    .map(drop)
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
        const GIVEN: &str = "receipts INDEXED BY receipts_given";
        const IN_IT: &str = "WHERE agent = ?1 AND given = ?2 AND read IS NULL";
        // Nearly always there was nothing in them, and reading is free.
        let has_news = |call: &str| self.read(|view| Ok(view.value::<i64>(&format!("SELECT 1 FROM {GIVEN} {IN_IT} LIMIT 1"), (who, call))?.is_some())).unwrap_or(true);
        if !calls.iter().any(|call| has_news(call)) {
            return Ok(());
        }
        self.write(|tx| calls.iter().try_for_each(|call| tx.run(&format!("UPDATE {GIVEN} SET read = ?3 {IN_IT}"), (who, call, now())).map(drop)))
    }
}

/// What an agent hasn't heard yet: messages, outcomes of its landings, what is no longer true. A
/// call that waits (`waiting`) only gets it if there is something it should stop waiting for: in a moment
/// it is known how a landing went, and then the rest comes with that.
pub fn news(ctx: &Ctx, waiting: Option<&Call>) -> Result<Vec<String>> {
    let me = &ctx.who.name;
    let wakes = match waiting {
        Some(Call::Land(_) | Call::Undo(_)) => return Ok(vec![]),
        // It waits for how it went, and not for gossip.
        Some(Call::Show(_)) => rank::DIRECT,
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
        let next: Vec<Message> = tx.all(&format!("JOIN receipts r ON r.message = messages.id WHERE {NEW} ORDER BY r.rank, r.message LIMIT ?3"), (me, now() - ON_ITS_WAY, MOST as i64 + 1))?;
        let mut lines: Vec<String> = vec![];
        for m in &next {
            let line = line(tx, m, me, MOST_OF_ONE)?;
            if lines.len() == MOST || !lines.is_empty() && lines.iter().map(String::len).sum::<usize>() + line.len() > MOST_TEXT {
                lines.push("There is more with your next call.".into());
                break;
            }
            // Without an id there is no way to know whether it arrives.
            let read = ctx.id.is_empty().then(now);
            tx.run("UPDATE receipts SET given = ?1, at = ?2, read = ?3 WHERE agent = ?4 AND message = ?5", (ctx.id, now(), read, me, m.id))?;
            lines.push(line);
        }
        Ok(lines)
    })
}

const MOST_OF_ONE: usize = 2_000;
/// Of something that isn't new.
pub const MOST_OF_OLD: usize = 500;

/// A message as its reader needs it: from whom, what about, and what to do about it.
pub fn line(view: &View, m: &Message, reader: &str, most: usize) -> Result<String> {
    if m.sender.is_empty() {
        return Ok(m.text.clone());
    }
    let person = view.is_person(&m.sender)?;
    // An agent that talks with its person in a chat takes "a person" for somebody else, and asks
    // whether it should do what they say.
    let is_only_one = || Ok::<_, Error>(view.value::<i64>("SELECT count(*) FROM agents WHERE person", ())? == Some(1));
    let whose = if !person { "" } else if is_only_one()? { " (your person)" } else { " (a person)" };
    let mut line = format!("{} from {}{whose}", m.id, m.sender);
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
    line += &format!(": {}", short(&m.text, most));
    if m.text.chars().nth(most).is_some() {
        line += &format!(" (all of it: show {})", m.id);
    }
    if !m.options.is_empty() {
        line += &format!("\nTo choose from: {}", crate::show::one_line(&m.options.join(" | "), 1_000));
    }
    if person && m.state == Talk::Open && let Some(agent) = &m.agent {
        line += &if agent != reader { format!("\n{agent} answers them.") } else { format!("\nYou answer them: say --to {0} (plain words), or build: task --asked_in {0}.", m.id) };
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
/// are in. What people said first, and then what was said to the longest path, which fits best.
pub fn about(view: &View, paths: &[String]) -> Result<Vec<String>> {
    let paths = || paths.iter().take(200).map(String::as_str);
    let above = paths().flat_map(|path| std::iter::successors(Some(path), |path| path.rsplit_once('/').map(|(above, _)| above)));
    let mut said: Vec<(MessageId, usize)> = vec![];
    for path in above.chain(["."]).collect::<BTreeSet<_>>() {
        said.extend(view.column("SELECT message FROM places WHERE path = ?1 ORDER BY message DESC LIMIT 20", (path,))?.into_iter().map(|id| (id, path.len())));
    }
    for path in paths() {
        let (from, to) = below(path);
        said.extend(view.column("SELECT message FROM places WHERE path > ?1 AND path < ?2 LIMIT 20", (from, to))?.into_iter().map(|id| (id, usize::MAX)));
    }
    lasting(view, said)
}

/// What was said about a change, such as the name that people have for this version.
pub fn about_change(view: &View, id: ChangeId) -> Result<Vec<String>> {
    let said: Vec<MessageId> = view.column("SELECT message FROM places WHERE path = ?1 ORDER BY message DESC LIMIT 20", (place_of(id),))?;
    lasting(view, said.into_iter().map(|id| (id, 0)).collect())
}

/// Where the words about a change are kept. No path of a project begins like this.
fn place_of(id: ChangeId) -> String {
    format!("/{id}")
}

/// What still holds, with the longest path first.
fn lasting(view: &View, said: Vec<(MessageId, usize)>) -> Result<Vec<String>> {
    let mut found = BTreeMap::new();
    for (id, length) in said {
        let m = view.message(id)?;
        if m.state != Talk::Replaced && !is_question(&m) {
            found.insert((!view.is_person(&m.sender)?, Reverse(length), Reverse(id)), m);
        }
    }
    let mut told = BTreeSet::new();
    found.values().filter(|m| told.insert(m.id)).take(5).map(|m| line(view, m, "", MOST_OF_OLD)).collect()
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
