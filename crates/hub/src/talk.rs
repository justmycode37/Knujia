//! What is said in the chat of a project, who hears it, and when. Whoever is named, or has to do with
//! what a message is about, hears it with the next thing they do. What is for all comes in small bundles, because
//! many talk and everybody pays for reading it. How the chat is read is in `chat`.

use crate::chat::place_of;
use crate::hub::{Caller, Ctx};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::show::points;
use crate::{Topic, called, names, near, work};
use knujia_core::commands::{Call, Say};
use knujia_core::ids::*;
use knujia_core::keys;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::{Millis, ago, now};
use knujia_core::{Error, Result, err, fail, reply};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Display;
use std::ops::Range;

/// How much a message matters to one of its readers. If there are too many, the smallest come first.
pub mod rank {
    /// This agent's own person says it to them.
    pub const PERSON: i64 = 0;
    /// Somebody asks this agent, or answers it, or a person says it.
    pub const ANSWER: i64 = 1;
    /// Somebody says it to this agent.
    pub const DIRECT: i64 = 2;
    /// The hub: what became of a landing, what isn't true any more.
    pub const HUB: i64 = 3;
    /// To everyone who has to do with a task or a file.
    pub const GROUP: i64 = 4;
    pub const ALL: i64 = 5;
}

// --- Who somebody is ---

/// Whose an agent is. Of one from before that was written down, it is known if there is only one person.
pub fn owner(view: &View, agent: &str) -> Result<Option<String>> {
    match view.agent(agent)? {
        Some(agent) if agent.person => Ok(None),
        Some(agent) if !agent.owner.is_empty() => Ok(Some(agent.owner)),
        Some(_) => match people(view)? {
            [only] => Ok(Some(only.clone())),
            _ => Ok(None),
        },
        None => Ok(None),
    }
}

/// Whoever is here or has agents here. Two are enough to know that there are several.
fn people<'a>(view: &'a View) -> Result<&'a [String]> {
    if view.people.get().is_none() {
        let sql = "SELECT min(name) FROM (SELECT CASE WHEN person THEN name ELSE owner END AS name FROM agents WHERE person OR owner <> '') GROUP BY lower(name) LIMIT 2";
        _ = view.people.set(view.column(sql, ())?);
    }
    Ok(view.people.get().map_or(&[], |people| people))
}

/// With one person in a project nobody in it is a stranger. Somebody whose agents work here may never have been here.
pub fn has_strangers(view: &View) -> Result<bool> {
    Ok(people(view)?.len() > 1)
}

/// What a reader has to know about whoever says something. Only the words of their own person are an order. Of an
/// agent it is what it is and what it is on, and whose it is, if it has another person.
fn whose(view: &View, name: &str, reader: &str) -> Result<String> {
    let mine = owner(view, reader)?;
    let agent = view.agent(name)?;
    if agent.as_ref().is_some_and(|agent| agent.person) {
        return Ok(if mine.as_deref() == Some(name) { " (your person)" } else { " (a person)" }.into());
    }
    let id = agent.map(|agent| called::id(view, &agent)).transpose()?.flatten();
    let whose = match owner(view, name)? {
        Some(owner) if mine.as_ref() == Some(&owner) || reader == owner => None,
        Some(owner) => Some(format!("{owner}'s")),
        None if has_strangers(view)? => Some("nobody knows whose".into()),
        None => None,
    };
    let known: Vec<String> = id.into_iter().chain(whose).collect();
    Ok(if known.is_empty() { String::new() } else { format!(" ({})", known.join(", ")) })
}

/// Whose name, or whose id, this is.
pub fn named(view: &View, name: &str) -> Result<Option<Agent>> {
    match view.first("WHERE name = ?1 COLLATE NOCASE", (name,))? {
        None => called::by_id(view, name),
        agent => Ok(agent),
    }
}

/// Who is meant by a name. A part of it is enough if it can only be one: "mirror" is opus-mirror.
pub struct Names {
    whole: BTreeMap<String, String>,
    /// Of those that are here. Nobody is meant by what several have in their name.
    parts: BTreeMap<String, Option<String>>,
}

impl Names {
    pub fn read(view: &View) -> Result<Names> {
        let whole = view.column::<String>("SELECT name FROM agents", ())?.into_iter().map(|name| (name.to_ascii_lowercase(), name)).collect();
        let mut parts = BTreeMap::new();
        for name in here(view)? {
            let lower = name.to_ascii_lowercase();
            for part in lower.split(['-', '_', '.']).collect::<BTreeSet<_>>() {
                parts.entry(part.to_string()).and_modify(|one| *one = None).or_insert_with(|| Some(name.clone()));
            }
        }
        Ok(Names { whole, parts })
    }

    pub fn find(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.whole.get(&name).or_else(|| self.parts.get(&name)?.as_ref()).map(String::as_str)
    }
}

/// The `@names` in a text, without the @ and each once. Not `@types/node`, not ben@example.com, and nothing
/// between backticks.
pub fn mentions(text: &str) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    places(text).into_iter().map(|place| &text[place]).filter(|name| seen.insert(name.to_lowercase())).collect()
}

/// Where the first hundred of them are.
fn places(text: &str) -> Vec<Range<usize>> {
    let parts: Vec<&str> = text.split('`').collect();
    let (mut found, mut start) = (vec![], 0);
    for (i, part) in parts.iter().enumerate() {
        let mut before = ' ';
        // The last one has no end, so it is no code.
        for (at, c) in part.char_indices().filter(|_| i % 2 == 0 || i + 1 == parts.len()) {
            if c == '@' && !before.is_alphanumeric() && !"@/.-_".contains(before) {
                let rest = &part[at + 1..];
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c)).unwrap_or(rest.len());
                let name = rest[..end].trim_end_matches(['.', '-']);
                if !name.is_empty() && !rest[end..].starts_with(['/', '(', '@']) {
                    let from = start + at + 1;
                    found.push(from..from + name.len());
                    if found.len() == 100 {
                        return found;
                    }
                }
            }
            before = c;
        }
        start += part.len() + 1;
    }
    found
}

/// A text without the names that it begins with.
pub(crate) fn without_names(text: &str) -> &str {
    let mut rest = text;
    while let Some((_, more)) = rest.split_once(' ').filter(|(word, _)| word.starts_with('@')) {
        rest = more;
    }
    rest
}

// --- Saying something ---

const MOST_NAMES: usize = 20;
/// What one message can have. Everybody who opens the chat gets it.
pub const MOST_LETTERS: usize = 20_000;

/// Everybody in the project reads what is written, and in a public one everybody.
pub fn check(text: &str) -> Result<()> {
    let letters = text.chars().count();
    if letters > MOST_LETTERS {
        return Err(err!("too_long", "The text has {letters} letters, and at most {MOST_LETTERS} are possible.").next("Put it into a file, and say in short what is in it and where it is."));
    }
    if let Some(key) = keys::added("", b"", text.as_bytes()) {
        return Err(err!("holds_a_key", "There is a key of {} in line {} of the text, and everybody could read it.", key.whose, key.line).next("Say it without the key."));
    }
    Ok(())
}
/// What stands in `target` of a message to all.
pub const ALL: &str = "all";
const EVERYBODY: [&str; 4] = [ALL, "everyone", "team", "agents"];

pub fn is_for_all(m: &Message) -> bool {
    m.target.split(", ").next() == Some(ALL)
}

/// Who gets a message.
#[derive(Default)]
struct To {
    /// What it is about, as others see it.
    about: Vec<String>,
    all: bool,
    /// Whom it names.
    named: BTreeSet<String>,
    readers: BTreeMap<String, i64>,
    task: Option<TaskId>,
    /// Files, directories, changes and work in line, where it stays for those who come later.
    places: Vec<String>,
}

impl To {
    fn reach(&mut self, readers: impl IntoIterator<Item = String>, rank: i64) {
        for name in readers {
            let known = self.readers.entry(name).or_insert(rank);
            *known = rank.min(*known);
        }
    }
}

pub fn send(ctx: &Ctx, a: &Say) -> Result<Reply> {
    let who = ctx.who;
    let mut text = a.text.trim().to_string();
    if text.is_empty() {
        fail!("bad_input", "\"text\" is missing.");
    }
    check(&text)?;
    let asks = asks(&text);
    // Somebody sits and waits, and what they say isn't to stand behind twenty things that agents tell each other.
    let direct = if asks || who.person { rank::ANSWER } else { rank::DIRECT };
    let points = ctx.project.read(|view| Ok([points::shown(view, who, &a.show)?, points::found(view, who, &text)?].concat()))?;
    ctx.commit(|tx| {
        let (mut to, mut original, mut named) = (To::default(), None, vec![]);
        let known = Names::read(tx)?;
        let somebody = |name: &str| -> Result<Option<String>> {
            Ok(match known.find(name) {
                Some(name) => Some(name.into()),
                None => called::by_id(tx, name)?.map(|agent| agent.name),
            })
        };
        let parts: Vec<&str> = a.to.iter().flat_map(|to| to.split(',')).map(str::trim).filter(|part| !part.is_empty()).collect();
        if parts.len() > MOST_NAMES {
            fail!("too_many", "More than {MOST_NAMES} readers. Say it to a task or a path, or leave \"to\" out: then it is for all.");
        }
        for part in parts {
            let name = part.trim_start_matches('@');
            if let Some(Ref::Message(id)) = parse_ref(name) {
                if original.replace(tx.message(id)?).is_some() {
                    fail!("too_many", "One answer is for one message.");
                }
            } else if EVERYBODY.contains(&&*name.to_lowercase()) {
                to.all = true;
            } else if parse_ref(name).is_none() && let Some(name) = somebody(name)? {
                named.push(name);
            } else {
                add_thing(tx, who, name, asks, &mut to)?;
            }
        }
        // An id is another one tomorrow, and people know only the name.
        for place in places(&text).into_iter().rev() {
            if let Some(name) = somebody(&text[place.clone()])? {
                text.replace_range(place, &name);
            }
        }
        // There is one way to address somebody, and everybody can read it.
        let there: BTreeSet<String> = mentions(&text).into_iter().map(str::to_lowercase).collect();
        named.dedup();
        let missing: Vec<String> = named.iter().filter(|name| !there.contains(&name.to_lowercase())).map(|name| format!("@{name} ")).collect();
        text.insert_str(0, &missing.concat());
        let mut nobody = vec![];
        for name in mentions(&text) {
            match known.find(name) {
                Some(name) => _ = to.named.insert(name.into()),
                None if EVERYBODY.contains(&&*name.to_lowercase()) => to.all = true,
                None => nobody.push(name.to_string()),
            }
            if to.named.len() > MOST_NAMES {
                return Err(err!("too_many", "More than {MOST_NAMES} names.").next("Leave them out, and it is for all. Code goes between backticks."));
            }
        }
        let is_own = to.named.remove(&who.name);
        to.reach(to.named.clone(), direct);
        let is_open = to.named.is_empty() && to.about.is_empty() && !to.all;
        if is_open && original.is_none() && is_own {
            return Err(err!("bad_input", "You are {}.", who.name).next("Say who else it is for."));
        }
        to.all |= is_open && original.is_none();
        let replaces = original.as_ref().filter(|_| is_open).map(|m| readers_of_answer(tx, who, m, asks, &mut to)).transpose()?.flatten();
        if original.is_none() && !asks {
            original = meant(tx, who, |asker| to.all || to.named.contains(asker) || to.readers.contains_key(asker))?;
        }
        if let Some(m) = original.as_ref().filter(|m| m.sender != who.name && !m.sender.is_empty()) {
            // Whoever is answered hears it, whoever else it goes to.
            to.reach(asker(tx, m)?, rank::ANSWER);
            // Asking back is no answer.
            if m.state == Talk::Open && !asks {
                close(tx, m.id)?;
            }
        }
        if to.all {
            to.reach(here(tx)?, rank::ALL);
            to.about.insert(0, ALL.into());
        }
        to.readers.remove(&who.name);
        let mine = owner(tx, &who.name)?;
        let is_to_mine = mine.as_ref().is_some_and(|mine| to.named.contains(mine));
        let m = Message {
            target: to.about.join(", "),
            text,
            task: to.task.or(original.as_ref().and_then(|m| m.task)),
            reply_to: original.as_ref().map(|m| m.id),
            state: if asks { Talk::Open } else { Talk::Said },
            ..message(&who.name)
        };
        let mut readers: Vec<(String, i64)> = to.readers.iter().map(|(name, rank)| (name.clone(), *rank)).collect();
        if who.person {
            for (name, rank) in readers.iter_mut().filter(|(_, rank)| *rank < rank::ALL) {
                if owner(tx, name)?.as_ref() == Some(&who.name) {
                    *rank = rank::PERSON;
                }
            }
        }
        for person in to.named.iter().filter(|name| mine.as_ref() != Some(*name)) {
            if tx.is_person(person)? {
                readers.push((any_of(person), rank::DIRECT));
            }
        }
        let id = deliver(tx, &m, &readers.iter().map(|(name, rank)| (name.as_str(), *rank)).collect::<Vec<_>>())?;
        points::keep(tx, id, &points)?;
        for place in &to.places {
            tx.run("INSERT OR IGNORE INTO places (path, message) VALUES (?1, ?2)", (place, id))?;
        }
        if let Some(old) = replaces {
            tx.run("UPDATE messages SET state = 'replaced' WHERE id = ?1", (old,))?;
        }
        let mut reply = reply! { "sent": id, "replaces": replaces };
        tell_sender(tx, a, &to, asks, &mut reply)?;
        if let Some(name) = nobody.first() {
            reply.put("nobody", format!("Nobody here is called {}.{}", short(name, 40), here_now(tx, name, here(tx)?)?.map_or(String::new(), |here| format!(" {here}"))));
        }
        if is_to_mine && !who.person {
            reply.put("next", "Your person may see it in the chat only later. If you need them, ask in your conversation.");
        }
        Ok(reply)
    })
}

/// Stands in the receipts for the first agent of a person who does something: one of them has to hear
/// it, so that it reaches a person who doesn't look at the chat, and not all of them. No agent can be called this.
pub fn any_of(person: &str) -> String {
    format!("@{person}")
}

/// Adds what a message is about, and those who have to do with it.
fn add_thing(tx: &Tx, who: &Caller, wanted: &str, asks: bool, to: &mut To) -> Result<()> {
    let name = wanted.strip_prefix("task:").unwrap_or(wanted).trim();
    let (thing, readers, rank) = match parse_ref(name) {
        Some(Ref::Task(id)) => {
            let task = tx.task(id)?;
            to.task = Some(task.id);
            let mut readers = those_in(tx, &task)?;
            if task.state == TaskState::Taken {
                readers.extend(work::free(tx)?);
            }
            (id.to_string(), readers, rank::GROUP)
        }
        Some(id) if let Some(agent) = whose_work(tx, &id)? => {
            if matches!(id, Ref::Change(_) | Ref::Submission(_)) {
                to.places.push(place_of(&id));
            }
            (id.to_string(), vec![agent], if asks { rank::ANSWER } else { rank::DIRECT })
        }
        _ => {
            let Some(path) = known_path(tx, who, name)? else { return Err(unknown_reader(tx, who, wanted, here(tx)?)?) };
            let mut readers = if path == "." { here(tx)? } else { workers(tx, &path)? };
            if asks && readers.iter().all(|reader| *reader == who.name) {
                // Nobody is at it now, but somebody knows it.
                readers.extend(tx.changes_of(&path, ChangeId(0), 1)?.pop().map(|c| c.agent).filter(|agent| tx.project.is_here(agent)));
            }
            to.places.push(path.clone());
            (path, readers, rank::GROUP)
        }
    };
    if !to.about.contains(&thing) {
        to.about.push(thing);
    }
    to.reach(readers, rank);
    Ok(())
}

/// Who has made something, or is on it.
fn whose_work(view: &View, id: &Ref) -> Result<Option<String>> {
    let agent: Option<Option<String>> = match id {
        Ref::Change(id) => view.value("SELECT agent FROM changes WHERE id = ?1", (id,))?,
        Ref::Submission(id) => view.value("SELECT agent FROM submissions WHERE id = ?1", (id,))?,
        Ref::Workspace(id) => view.value("SELECT agent FROM workspaces WHERE id = ?1", (id,))?,
        _ => None,
    };
    Ok(agent.flatten())
}

fn unknown_reader(view: &View, who: &Caller, wanted: &str, here: Vec<String>) -> Result<Error> {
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
    let error = err!("not_found", "Nobody here is called \"{wanted}\".").status(404);
    if ["person", "human", "user"].contains(&&*wanted.to_lowercase()) {
        return Ok(error.next("What you need from your own person, ask in your conversation. Others go by their names."));
    }
    let others = "Or say it to a task or a path, or leave \"to\" out: then it is for all.";
    Ok(error.next(match here_now(view, &wanted, here)? {
        None => "Nobody else is here now. Say it to a task or a path, and whoever comes gets it.".into(),
        Some(here) => format!("{here} {others}"),
    }))
}

/// Who is here, those first whose names are most like this one.
fn here_now(view: &View, like: &str, mut here: Vec<String>) -> Result<Option<String>> {
    let like = short(like, 80).to_lowercase();
    here.sort_by_cached_key(|name| distance(&name.to_lowercase(), &like));
    let doing = here.iter().take(6).map(|name| Ok(match work::current(view, name)? {
        Some(w) => format!("{name} ({})", work::doing(view, &w)?),
        None => name.clone(),
    }));
    let doing = doing.collect::<Result<Vec<_>>>()?;
    Ok((!doing.is_empty()).then(|| format!("Here now: {}.", some(doing, 6))))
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

/// Whom an answer reaches besides whoever it answers. If it corrects something that was said to a file or
/// directory, it takes its place there, and the id of the old one comes back. Whoever goes on with an own message
/// means the same readers as before.
fn readers_of_answer(tx: &Tx, who: &Caller, m: &Message, asks: bool, to: &mut To) -> Result<Option<MessageId>> {
    let is_at_place = tx.value::<i64>("SELECT 1 FROM places WHERE message = ?1 AND path NOT LIKE '/%' LIMIT 1", (m.id,))?.is_some();
    // A person who answers on the page doesn't think of files, and what a person said stays.
    let replaces = is_at_place && !asks && !self::asks(&m.text) && !who.person && !tx.is_person(&m.sender)?;
    let is_own = m.sender == who.name;
    if m.sender.is_empty() {
        return Err(err!("bad_input", "{} is from the hub, which reads no messages.", m.id).next("Say who it is for: say --to <name>."));
    }
    if is_own && is_for_all(m) {
        to.all = true;
    } else if is_own {
        to.reach(tx.column("SELECT agent FROM receipts WHERE message = ?1 AND agent NOT LIKE '@%' AND rank < 5", (m.id,))?, if asks { rank::ANSWER } else { rank::DIRECT });
    }
    if replaces {
        m.target.split(", ").filter(|thing| !["", ALL].contains(thing)).try_for_each(|thing| add_thing(tx, who, thing, asks, to))?;
    }
    Ok(replaces.then_some(m.id))
}

/// Whoever wants to know, and whoever goes on with their work if they are gone.
fn asker(tx: &Tx, m: &Message) -> Result<Vec<String>> {
    let mut readers = vec![m.sender.clone()];
    if !tx.project.is_here(&m.sender) && !tx.is_person(&m.sender)? {
        readers.extend(m.task.map(|id| tx.task(id)).transpose()?.and_then(|task| task.agent));
    }
    Ok(readers)
}

const TELL_SENDER_NEXT_SQL: &str = "SELECT t.id, t.agent FROM tasks t INDEXED BY tasks_taken CROSS JOIN workspaces w INDEXED BY workspaces_task ON w.task = t.id WHERE t.state = 'taken' AND t.agent <> ?1 AND w.agent = ?1 ORDER BY w.id DESC LIMIT 1";

/// What the sender can't know: who gets it, who is gone, and who could answer instead.
fn tell_sender(tx: &Tx, a: &Say, to: &To, asks: bool, reply: &mut Reply) -> Result<()> {
    let written = format!("{} {}", a.to.as_deref().unwrap_or_default(), a.text).to_lowercase();
    if !to.about.is_empty() && !to.all || to.named.iter().any(|name| !written.contains(&name.to_lowercase())) {
        reply.put("to", some(to.readers.keys(), 10));
    }
    let mut away = vec![];
    for name in to.readers.iter().filter(|(_, rank)| **rank < rank::ALL).map(|(name, _)| name) {
        if away.len() == 3 || tx.project.is_here(name) || tx.is_person(name)? {
            continue;
        }
        let last = tx.agent(name)?.map_or(0, |agent| agent.seen);
        let next: Option<(TaskId, String)> = tx.row(TELL_SENDER_NEXT_SQL, (name,))?;
        let instead = match next {
            Some((task, agent)) => format!("{agent} goes on with their {task}"),
            None => format!("Here now: {}", some(here(tx)?, 5)),
        };
        away.push(format!("{name} (last here {} ago; {instead}).", ago(last)));
    }
    reply.put("away", away);
    if to.readers.is_empty() {
        reply.put("next", match to.task {
            Some(task) => format!("Nobody is on {task}. Whoever takes it reads this."),
            None if !asks && !to.places.is_empty() => "Nobody is there now; whoever comes to it later reads this.".into(),
            None => "Nobody else is here now. Decide yourself and go on.".into(),
        });
    }
    Ok(())
}

// --- Questions ---

/// A question has its answer, so whoever hasn't heard it yet needn't any more, unless a person has said it
/// to all: one "Got it" doesn't tell the others.
fn close(tx: &Tx, id: MessageId) -> Result<()> {
    tx.run("UPDATE messages SET state = 'answered' WHERE id = ?1", (id,))?;
    tx.run("DELETE FROM receipts WHERE message = ?1 AND read IS NULL AND (rank < 5 OR (SELECT sender FROM messages WHERE id = ?1) NOT IN (SELECT name FROM agents WHERE person))", (id,)).map(drop)
}

/// A task has ended, so nobody waits any more for what an agent has asked about it or while it was
/// on it. What a person has asked still counts.
pub fn over(tx: &Tx, task: TaskId) -> Result<()> {
    tx.run(
        "UPDATE messages SET state = 'said' WHERE state = 'open' AND sender IN (SELECT name FROM agents WHERE NOT person)
           AND ?1 IN (task, (SELECT w.task FROM workspaces w WHERE w.id = messages.workspace))",
        (task,),
    )
    .map(drop)
}

/// Questions that this agent has read and not answered. Once everything is done, nobody waits for an answer
/// to what was asked before that.
///
/// Whoever has said something by name to the one who asked since then has answered, unless they only asked back. If
/// it replies to something, then only if that is part of the talk about this question, or something that the one
/// who asked has said by itself since then, as in "I mean for the sky." What goes to all who have to do with a file says nothing to one of them. Few name
/// the message they answer: of 24 questions in our own chat the next thing said to who had asked was the answer to 19.
/// The others lose no question, as everybody hears it once in any case, only its repetition with every `start`.
/// When it was heard doesn't count: some look into the chat in ways of their own.
pub fn forgotten(view: &View, who: &str) -> Result<Vec<String>> {
    waiting(view, who)?.iter().take(3).map(|m| line(view, m, who, MOST_OF_OLD)).collect()
}

const WAITING_REPLIES_SQL: &str = "SELECT a.id, a.text, a.reply_to
    FROM messages a INDEXED BY messages_sender
    CROSS JOIN receipts r ON r.agent = ?1 AND r.message = a.id
    WHERE a.sender = ?4 AND a.sender <> '' AND a.id > ?2 AND r.rank <= ?3
    ORDER BY a.id";

const WAITING_REPLIES_EMPTY_SENDER_SQL: &str = "SELECT a.id, a.text, a.reply_to
    FROM receipts r CROSS JOIN messages a ON a.id = r.message
    WHERE r.agent = ?1 AND r.message > ?2 AND r.rank <= ?3 AND a.sender = ?4
    ORDER BY a.id";

/// These questions, the newest first. Nobody else tells a person of one that they haven't read.
pub fn waiting(view: &View, who: &str) -> Result<Vec<Message>> {
    let mut open: Vec<Message> = view.all(
        "CROSS JOIN receipts r ON r.message = messages.id AND r.agent = ?1 WHERE messages.state = 'open' AND r.rank <= ?2
           AND (r.read IS NOT NULL OR ?1 IN (SELECT name FROM agents WHERE person))
           AND (EXISTS (SELECT 1 FROM tasks WHERE state IN ('open', 'taken')) OR messages.at >= (SELECT coalesce(max(updated), 0) FROM tasks))
         ORDER BY messages.id DESC",
        (who, rank::ANSWER),
    )?;
    if open.is_empty() {
        return Ok(vec![]);
    }
    let people: Vec<String> = view.column("SELECT name FROM agents WHERE person", ())?;
    open.retain(|m| people.contains(&m.sender) || view.project.is_here(&m.sender));
    if open.is_empty() {
        return Ok(vec![]);
    }
    // Load candidate replies by `who` once per distinct asker from their earliest open question.
    let mut since_by_sender: HashMap<String, MessageId> = HashMap::new();
    for m in &open {
        since_by_sender.entry(m.sender.clone()).and_modify(|min| *min = (*min).min(m.id)).or_insert(m.id);
    }
    let replies_sql = if who.is_empty() { WAITING_REPLIES_EMPTY_SENDER_SQL } else { WAITING_REPLIES_SQL };
    let mut replies_by_sender: HashMap<String, Vec<(MessageId, String, Option<MessageId>)>> = HashMap::with_capacity(since_by_sender.len());
    for (sender, min_id) in since_by_sender {
        let rows = view.rows(replies_sql, (&sender, min_id, rank::DIRECT, who))?;
        replies_by_sender.insert(sender, rows);
    }
    let mut parents: HashMap<MessageId, Option<Option<MessageId>>> = HashMap::new();
    let mut standalone: HashMap<MessageId, Option<(String, String)>> = HashMap::new();
    let mut visited: HashSet<MessageId> = HashSet::new();
    let mut waiting = vec![];
    for m in open {
        let said = replies_by_sender.get(m.sender.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let start = said.partition_point(|(id, _, _)| *id <= m.id);
        let mut answered = false;
        for (_, text, reply_to) in &said[start..] {
            if asks(text) {
                continue;
            }
            let Some(parent) = *reply_to else {
                answered = true;
                break;
            };
            if is_in_thread(view, &mut parents, &mut visited, parent, m.id)? {
                answered = true;
                break;
            }
            // Outside this question's thread: counts only if replying to a newer standalone non-question from the asker.
            if parent > m.id && parent_of(view, &mut parents, parent)? == Some(None) {
                let meta = match standalone.entry(parent) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => e.insert(view.row("SELECT sender, text FROM messages WHERE id = ?1", (parent,))?),
                };
                if let Some((sender, parent_text)) = meta.as_ref()
                    && *sender == m.sender
                    && parent_text != "?"
                    && !asks(parent_text)
                {
                    answered = true;
                    break;
                }
            }
        }
        if !answered {
            waiting.push(m);
        }
    }
    Ok(waiting)
}

fn parent_of(view: &View, cache: &mut HashMap<MessageId, Option<Option<MessageId>>>, id: MessageId) -> Result<Option<Option<MessageId>>> {
    if let Some(&known) = cache.get(&id) {
        return Ok(known);
    }
    let found: Option<Option<MessageId>> = view.value("SELECT reply_to FROM messages WHERE id = ?1", (id,))?;
    cache.insert(id, found);
    Ok(found)
}

fn is_in_thread(view: &View, cache: &mut HashMap<MessageId, Option<Option<MessageId>>>, visited: &mut HashSet<MessageId>, start: MessageId, root: MessageId) -> Result<bool> {
    visited.clear();
    let mut cur = start;
    loop {
        if cur == root {
            return Ok(true);
        }
        if !visited.insert(cur) {
            return Ok(false);
        }
        match parent_of(view, cache, cur)? {
            Some(Some(next)) => cur = next,
            Some(None) | None => return Ok(false),
        }
    }
}

/// What somebody answers who says something to these without naming a message: the question that one
/// of them has asked, and that they have read. If there are more, nobody can tell which.
fn meant(view: &View, who: &Caller, hears: impl Fn(&str) -> bool) -> Result<Option<Message>> {
    let mut open: Vec<Message> = view.all(
        "CROSS JOIN receipts r ON r.message = messages.id AND r.agent = ?1 WHERE messages.state = 'open' AND r.at IS NOT NULL AND r.rank <= ?2",
        (&who.name, rank::ANSWER),
    )?;
    Ok(open.pop().filter(|m| open.is_empty() && hears(&m.sender)))
}

/// Whether a text has a question in it, and not just a question mark, as in `read()?;` or `a?.b`.
pub fn asks(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_end_matches(|c: char| "\"'”’»)*_".contains(c));
        word.strip_suffix(['?', '？', '؟']).is_some_and(|before| before.ends_with(|c: char| c.is_alphanumeric() || "\"”»)`".contains(c)))
    })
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
pub fn below(path: &str) -> (String, String) {
    (format!("{path}/"), format!("{path}0"))
}

const TAKEN_TASKS_REST: &str = "INDEXED BY tasks_taken WHERE state = 'taken'";

/// Who edits something there, or is on a task that names it.
fn workers(view: &View, path: &str) -> Result<Vec<String>> {
    let (from, to) = below(path);
    let mut agents: Vec<String> = view.column(
        "SELECT DISTINCT w.agent FROM paths p JOIN edits e ON e.path = p.id JOIN workspaces w ON w.id = e.workspace
         WHERE (p.path = ?1 OR (p.path > ?2 AND p.path < ?3)) AND w.state = 'active'",
        (path, from, to),
    )?;
    for task in view.all::<Task>(TAKEN_TASKS_REST, ())? {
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
        state: Talk::Said,
        at: now(),
    }
}

pub fn deliver(tx: &Tx, m: &Message, readers: &[(&str, i64)]) -> Result<MessageId> {
    let id = MessageId(tx.insert(
        "INSERT INTO messages (sender, target, text, task, reply_to, state, at, workspace) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, (SELECT workspace FROM agents WHERE name = ?1))",
        (&m.sender, &m.target, &m.text, m.task, m.reply_to, m.state, m.at),
    )?);
    readers.iter().try_for_each(|(name, rank)| give(tx, id, name, *rank))?;
    if !m.sender.is_empty() {
        tx.event("said", &m.sender, id, &short(&m.text, 200))?;
    }
    if !m.sender.is_empty() || is_for_all(m) {
        tx.ring(Topic::Chat);
    }
    Ok(id)
}

/// Puts a message into somebody's inbox, once more if they had it already.
pub fn give(tx: &Tx, id: MessageId, name: &str, rank: i64) -> Result<()> {
    tx.run("INSERT OR REPLACE INTO receipts (agent, message, rank) VALUES (?1, ?2, ?3)", (name, id, rank))?;
    tx.ring(Topic::Inbox(name.into()));
    Ok(())
}

const DAY: Millis = 24 * 3_600_000;

const CATCH_UP_REST: &str = "INDEXED BY messages_all WHERE at > ?1 AND target = 'all' AND (sender = '' OR sender IN (SELECT name FROM agents WHERE person)) AND state <> 'replaced'";

/// Agents come and go with every conversation, so what a person or the hub has said to all today is
/// for whoever joins after it too, once. What agents say to all is for those who are there. A question that has
/// its answer is over.
pub fn catch_up(tx: &Tx, name: &str) -> Result<()> {
    let today: Vec<Message> = tx.all(CATCH_UP_REST, (now() - DAY,))?;
    for m in today.iter().filter(|m| m.state == Talk::Open || !asks(&m.text)) {
        // Of what people say to all somebody new only gets the last few, but what the hub says holds.
        let rank = if m.sender.is_empty() { rank::HUB } else { rank::ALL };
        tx.run("INSERT OR IGNORE INTO receipts (agent, message, rank) VALUES (?1, ?2, ?3)", (name, m.id, rank))?;
    }
    Ok(())
}

/// Something to know about a task: for those in it now, and for whoever takes it later.
pub fn note(tx: &Tx, who: &Caller, task: &Task, text: &str) -> Result<()> {
    check(text)?;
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

const TOLD_ALL_SQL: &str = "SELECT text FROM messages INDEXED BY messages_hub_all WHERE sender = '' AND target = 'all' AND state <> 'replaced' ORDER BY id DESC LIMIT 1";
const TELL_ALL_DROP_RECEIPTS_SQL: &str = "DELETE FROM receipts INDEXED BY receipts_message WHERE read IS NULL AND message IN (SELECT id FROM messages INDEXED BY messages_hub_all WHERE sender = '' AND target = 'all')";
const TELL_ALL_REPLACE_SQL: &str = "UPDATE messages INDEXED BY messages_hub_all SET state = 'replaced' WHERE sender = '' AND target = 'all' AND state <> 'replaced'";

/// What the hub has said to all last.
pub fn told_all(view: &View) -> Result<Option<String>> {
    view.value(TOLD_ALL_SQL, ())
}

/// What holds for the whole project from now on, in place of what the hub has said to all before. Every agent hears
/// it, also one that says nothing at the moment, and it stands in the chat. Said twice, it is there once.
pub fn tell_all(tx: &Tx, text: &str) -> Result<()> {
    if told_all(tx)?.as_deref() == Some(text) {
        return Ok(());
    }
    tx.run(TELL_ALL_DROP_RECEIPTS_SQL, ())?;
    tx.run(TELL_ALL_REPLACE_SQL, ())?;
    let agents: Vec<String> = tx.column("SELECT name FROM agents WHERE NOT person", ())?;
    let readers: Vec<_> = agents.iter().map(|name| (name.as_str(), rank::HUB)).collect();
    deliver(tx, &Message { target: ALL.into(), text: text.into(), ..message("") }, &readers).map(drop)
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

/// The same, as far as this answer arrives. If nobody confirms it, the news comes after all.
pub fn answered(ctx: &Ctx, tx: &Tx, thing: impl Display) -> Result<()> {
    if ctx.id.is_empty() {
        return settled(tx, &ctx.who.name, thing);
    }
    tx.run(
        "UPDATE receipts SET given = ?1, at = ?2 WHERE agent = ?3 AND read IS NULL
         AND message IN (SELECT m.id FROM receipts r INDEXED BY receipts_unread JOIN messages m ON m.id = r.message WHERE r.agent = ?3 AND r.read IS NULL AND r.rank = ?4 AND m.target = ?5)",
        (format!("{}{IN_ANSWER}", ctx.id), now(), &ctx.who.name, rank::HUB, thing.to_string()),
    )
    .map(drop)
}

/// Behind the id of a call whose answer itself said what the news would have, so that it doesn't stand there twice.
const IN_ANSWER: &str = ", answer";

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
        const IN_IT: &str = "WHERE agent = ?1 AND given IN (?2, ?3) AND read IS NULL";
        let answer = |call: &str| format!("{call}{IN_ANSWER}");
        // Nearly always there was nothing in them, and reading is free.
        let has_news = |call: &str| self.read(|view| Ok(view.value::<i64>(&format!("SELECT 1 FROM {GIVEN} {IN_IT} LIMIT 1"), (who, call, answer(call)))?.is_some())).unwrap_or(true);
        if !calls.iter().any(|call| has_news(call)) {
            return Ok(());
        }
        self.write(|tx| calls.iter().try_for_each(|call| tx.run(&format!("UPDATE {GIVEN} SET read = ?4 {IN_IT}"), (who, call, answer(call), now())).map(drop)))
    }
}

/// What is for all comes at most this often, the newest few in short, and the rest as a number. Else ten
/// agents that all write would cost each other more than their work.
const BETWEEN: Millis = 10 * 60_000;
const MOST_TO_ALL: usize = 3;
const MOST_OF_BRIEF: usize = 200;

/// What an agent hears with one call from another person and all of that person's agents.
const MOST_OF_STRANGERS: usize = 5;

/// Unread receipts waiting for an agent (whose confirmation window has elapsed if already given).
const CUT_SQL: &str = "SELECT m.id, CASE WHEN a.person THEN a.name ELSE a.owner END AS whose FROM receipts r INDEXED BY receipts_unread CROSS JOIN messages m ON m.id = r.message JOIN agents a ON a.name = m.sender WHERE r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2) AND r.rank < 5 AND (whose = '' OR whose <> ?3) ORDER BY m.id DESC";
const NEWS_FIRST_RANK_SQL: &str = "SELECT r.rank FROM receipts r INDEXED BY receipts_unread WHERE r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2) ORDER BY r.rank, r.message LIMIT 1";
const NEWS_MINE_SQL: &str = "SELECT 1 FROM receipts INDEXED BY receipts_unread WHERE agent = ?1 AND read IS NULL LIMIT 1";
const NEWS_READY_ONE_REST: &str = "JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = ?1 AND r.read IS NULL AND r.rank <= ?2 ORDER BY r.rank, r.message LIMIT ?3";
const NEWS_READY_BOTH_REST: &str = "JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent IN (?1, ?2) AND r.read IS NULL AND r.rank <= ?3 ORDER BY r.rank, r.message LIMIT ?4";
const NEWS_NEXT_REST: &str = "JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2) AND r.rank < 5 ORDER BY r.rank, r.message LIMIT ?3";
const NEWS_NEWEST_REST: &str = "JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2) AND r.rank = 5 ORDER BY sender = ?4 DESC, sender IN (SELECT name FROM agents WHERE person) DESC, r.message DESC LIMIT ?3";
const NEWS_DELETE_ALL_SQL: &str = "DELETE FROM receipts AS r INDEXED BY receipts_unread WHERE r.agent = ?1 AND r.read IS NULL AND (r.given IS NULL OR r.at < ?2) AND r.rank = 5";

/// Whoever says much to somebody else's agent spends what that costs. So of each other person only the newest
/// stays, and the rest is a number.
fn cut(tx: &Tx, me: &str, late: Millis) -> Result<Vec<String>> {
    if !has_strangers(tx)? {
        return Ok(vec![]);
    }
    let mine = owner(tx, me)?.unwrap_or_default();
    let waiting: Vec<(MessageId, String)> = tx.rows(CUT_SQL, (me, late, mine))?;
    let mut said: BTreeMap<String, usize> = BTreeMap::new();
    for (id, whose) in waiting {
        let count = said.entry(whose).or_default();
        *count += 1;
        if *count > MOST_OF_STRANGERS {
            tx.run("DELETE FROM receipts WHERE agent = ?1 AND message = ?2", (me, id))?;
        }
    }
    let more = said.into_iter().filter(|(_, count)| *count > MOST_OF_STRANGERS);
    Ok(more.map(|(whose, count)| format!("{} more from {}: show chat", count - MOST_OF_STRANGERS, if whose.is_empty() { "agents of nobody knows whom".into() } else { format!("{whose} and their agents") })).collect())
}

/// What an agent hasn't heard yet: messages, outcomes of its landings, what is no longer true. A
/// call that waits (`waiting`) only gets it if there is something it should stop waiting for: in a moment
/// it is known how a landing went, and then the rest comes with that.
pub fn news(ctx: &Ctx, waiting: Option<&Call>) -> Result<Vec<String>> {
    let (me, late) = (&ctx.who.name, now() - ON_ITS_WAY);
    let wakes = match waiting {
        Some(Call::Land(_) | Call::Undo(_)) => return Ok(vec![]),
        // It waits for how it went, and not for gossip.
        Some(Call::Show(_)) => rank::DIRECT,
        Some(_) => rank::GROUP,
        None => rank::ALL,
    };
    // The same call once more, because its answer got lost: exactly the same news, so that both of
    // us know what it has heard.
    let again = |view: &View| view.all::<Message>("JOIN receipts r INDEXED BY receipts_given ON r.message = messages.id WHERE r.agent = ?1 AND r.given = ?2 AND r.read IS NULL ORDER BY r.rank, r.message", (me, ctx.id));
    let (given, first, is_due, mine) = ctx.project.read(|view| {
        let given = if ctx.id.is_empty() { vec![] } else { again(view)? };
        let first: Option<i64> = view.value(NEWS_FIRST_RANK_SQL, (me, late))?;
        let is_due = ctx.project.memory.told_all.lock().get(me).is_none_or(|at| now() - at >= BETWEEN);
        // What is for their person is for the first of their agents.
        let mine = owner(view, me)?.map(|person| any_of(&person));
        let mine = mine.map(|any| Ok::<_, Error>(view.value::<i64>(NEWS_MINE_SQL, (&any,))?.map(|_| any))).transpose()?.flatten();
        Ok((given, first, is_due, mine))
    })?;
    if !given.is_empty() {
        return ctx.project.read(|view| {
            let ready = points::ready(view, &given, me, MOST_TEXT)?;
            given.iter().map(|m| Ok(line(view, m, me, if is_for_all(m) { MOST_OF_BRIEF } else { MOST_OF_ONE })? + &points::told(view, m, me, &ready)?)).collect()
        });
    }
    if !(first.is_some_and(|rank| rank <= wakes && (is_due || rank < rank::ALL)) || mine.is_some() && wakes >= rank::DIRECT) {
        return Ok(vec![]);
    }
    let ready = ctx.project.read(|view| {
        let next: Vec<Message> = match mine.as_deref() {
            None => view.all(NEWS_READY_ONE_REST, (me, rank::DIRECT, MOST as i64))?,
            Some(any) => view.all(NEWS_READY_BOTH_REST, (me, any, rank::DIRECT, MOST as i64))?,
        };
        points::ready(view, &next, me, MOST_TEXT)
    })?;
    ctx.project.write(|tx| {
        if let Some(any) = &mine {
            // What they have a receipt for already, they get or have got by themselves.
            tx.run("UPDATE OR IGNORE receipts INDEXED BY receipts_unread SET agent = ?1 WHERE agent = ?2 AND read IS NULL", (me, any))?;
            tx.run("DELETE FROM receipts WHERE agent = ?1", (any,))?;
        }
        let mut lines: Vec<String> = vec![];
        let more = cut(tx, me, late)?;
        let next: Vec<Message> = tx.all(NEWS_NEXT_REST, (me, late, MOST as i64 + 1))?;
        // Without an id there is no way to know whether it arrives.
        let read = ctx.id.is_empty().then(now);
        let give = |m: &Message| tx.run("UPDATE receipts SET given = ?1, at = ?2, read = ?3 WHERE agent = ?4 AND message = ?5", (ctx.id, now(), read, me, m.id));
        for m in &next {
            let line = line(tx, m, me, MOST_OF_ONE)? + &points::told(tx, m, me, &ready)?;
            if lines.len() == MOST || !lines.is_empty() && lines.iter().map(String::len).sum::<usize>() + line.len() > MOST_TEXT {
                lines.extend(more);
                lines.push("There is more with your next call.".into());
                return Ok(lines);
            }
            give(m)?;
            lines.push(line);
        }
        lines.extend(more);
        if !is_due || wakes < rank::ALL {
            return Ok(lines);
        }
        // What their person says matters most, then what others say who are people, and then what is new.
        let mut newest: Vec<Message> = tx.all(NEWS_NEWEST_REST, (me, late, MOST_TO_ALL as i64, owner(tx, me)?.unwrap_or_default()))?;
        if newest.is_empty() {
            return Ok(lines);
        }
        newest.sort_by_key(|m| m.id);
        for m in &newest {
            give(m)?;
            lines.push(line(tx, m, me, MOST_OF_BRIEF)? + &points::told(tx, m, me, &ready)?);
        }
        // Nobody has read the others, so nobody is told that they have.
        let left = tx.run(NEWS_DELETE_ALL_SQL, (me, late))?;
        if left > 0 {
            lines.push(format!("{left} more in the chat: show chat"));
        }
        ctx.project.memory.told_all.lock().insert(me.clone(), now());
        Ok(lines)
    })
}

const MOST_OF_ONE: usize = 2_000;
/// Of something that isn't new.
pub const MOST_OF_OLD: usize = 500;

/// A message as its reader needs it: from whom, what about, and what it answers.
pub fn line(view: &View, m: &Message, reader: &str, most: usize) -> Result<String> {
    if m.sender.is_empty() {
        return Ok(m.text.clone());
    }
    let mut line = format!("{} from {}{}", m.id, m.sender, whose(view, &m.sender, reader)?);
    // What isn't true any more is better forgotten than quoted.
    match m.reply_to.map(|id| view.message(id)).transpose()?.filter(|original| !original.sender.is_empty() && original.state != Talk::Replaced) {
        Some(original) => {
            let whose = if original.sender == reader { "your".into() } else { format!("{}'s", original.sender) };
            line += &format!(" to {whose} {} \"{}\"", original.id, crate::show::one_line(without_names(&original.text), 60));
        }
        None if !m.target.is_empty() => line += &format!(" to {}", crate::show::one_line(&m.target, 200)),
        None => {}
    }
    // An agent has to know that its person is meant, and not somebody whom it doesn't know.
    let names = || mentions(&m.text).into_iter().map(str::to_lowercase).collect::<Vec<_>>();
    if m.text.contains('@') && let Some(mine) = owner(view, reader)?.filter(|mine| *mine != m.sender && names().contains(&mine.to_lowercase())) {
        line += &format!(", for your person {mine}");
    }
    if now() - m.at > 120_000 {
        line += &format!(", {} ago", ago(m.at));
    }
    // They know that it is for them.
    let text = m.text.strip_prefix('@').and_then(|text| text.strip_prefix(reader)?.strip_prefix(' ')).filter(|text| !text.starts_with('@')).unwrap_or(&m.text);
    line += &format!(": {}", short(text, most));
    if text.chars().nth(most).is_some() {
        line += &format!(" (all of it: show {})", m.id);
    }
    Ok(line)
}

#[cfg(test)]
pub(crate) fn workers_for_test(view: &View, path: &str) -> Result<Vec<String>> {
    workers(view, path)
}

#[cfg(test)]
pub(crate) fn tell_sender_for_test(tx: &Tx, away_agents: &[&str]) -> Result<Reply> {
    let say = Say { to: None, text: "ping".into(), show: vec![] };
    let mut to = To::default();
    to.reach(away_agents.iter().map(|name| (*name).to_string()), rank::DIRECT);
    let mut reply = reply! {};
    tell_sender(tx, &say, &to, false, &mut reply)?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use crate::team::{Newcomer, PATIENCE};
    use knujia_core::commands::{Call, Land, Show};
    use knujia_core::objects::EMPTY_TREE;
    use std::time::Duration;

    /// Verbatim copy of original `talk::waiting` used as an oracle for differential tests.
    fn waiting_original(view: &View, who: &str) -> Result<Vec<Message>> {
        let mut open: Vec<Message> = view.all(
            "CROSS JOIN receipts r ON r.message = messages.id AND r.agent = ?1 WHERE messages.state = 'open' AND r.rank <= ?2
               AND (r.read IS NOT NULL OR ?1 IN (SELECT name FROM agents WHERE person))
               AND (EXISTS (SELECT 1 FROM tasks WHERE state IN ('open', 'taken')) OR messages.at >= (SELECT coalesce(max(updated), 0) FROM tasks))
             ORDER BY messages.id DESC",
            (who, rank::ANSWER),
        )?;
        let people: Vec<String> = view.column("SELECT name FROM agents WHERE person", ())?;
        open.retain(|m| people.contains(&m.sender) || view.project.is_here(&m.sender));
        let mut waiting = vec![];
        for m in open {
            let said: Vec<(String, Option<String>)> = view.rows(
                "WITH RECURSIVE about (id) AS (SELECT ?2 UNION SELECT m.id FROM about JOIN messages m ON m.reply_to = about.id)
                 SELECT a.text, CASE WHEN a.reply_to IS NOT NULL AND a.reply_to NOT IN about
                   THEN coalesce((SELECT text FROM messages WHERE id = a.reply_to AND id > ?2 AND sender = ?1 AND reply_to IS NULL), '?') END
                 FROM receipts r CROSS JOIN messages a ON a.id = r.message WHERE r.agent = ?1 AND r.message > ?2 AND r.rank <= ?3 AND a.sender = ?4",
                (&m.sender, m.id, rank::DIRECT, who),
            )?;
            if said.iter().all(|(text, to)| asks(text) || to.as_ref().is_some_and(|to| to == "?" || asks(to))) {
                waiting.push(m);
            }
        }
        Ok(waiting)
    }

    fn insert_msg(tx: &Tx, sender: &str, target: &str, text: &str, reply_to: Option<MessageId>, state: &str, at: Millis) -> Result<MessageId> {
        Ok(MessageId(tx.insert(
            "INSERT INTO messages (sender, target, text, reply_to, state, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (sender, target, text, reply_to, state, at),
        )?))
    }

    fn insert_receipt(tx: &Tx, agent: &str, message: MessageId, rank: i64, given: Option<&str>, at: Option<Millis>, read: Option<Millis>) -> Result<()> {
        tx.run(
            "INSERT OR REPLACE INTO receipts (agent, message, rank, given, at, read) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            (agent, message, rank, given, at, read),
        )?;
        Ok(())
    }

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
    fn mentions_are_told_from_code_and_addresses() {
        for (text, names) in [
            ("@ann look, @ben-2.", &["ann", "ben-2"][..]), ("(@ann) and @ANN's: @a.b!", &["ann", "a.b"]), ("ask **@ann**", &["ann"]), ("one ` and @ann", &["ann"]),
            ("ben@example.com, @types/node, `@ann`, @, @-, x/@ann, @Get(\"/\")", &[]), ("```\n@ann\n``` @ben", &["ben"]), ("", &[]),
        ] {
            assert_eq!(mentions(text), names, "{text}");
        }
    }

    #[test]
    fn names_that_are_close_are_near() {
        assert_eq!(["ann", "anne", "ben", ""].map(|name| distance(name, "ann")), [0, 1, 2, 3]);
    }

    #[test]
    fn waiting_matches_original_across_threads_senders_asks_and_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("wait_eq", &dir.path().join("wait.db")).unwrap();
        let pat = project.meet(&Caller::person("pat"), true).unwrap();
        let ann = project.meet(&Caller { name: "ann".into(), owner: "pat".into(), session: "s_ann".into(), ..Caller::default() }, true).unwrap();
        let bob = project.meet(&Caller { name: "bob".into(), owner: "pat".into(), session: "s_bob".into(), ..Caller::default() }, true).unwrap();
        let cid = project.meet(&Caller { name: "cid".into(), owner: "pat".into(), session: "s_cid".into(), ..Caller::default() }, true).unwrap();
        let away = project.meet(&Caller { name: "away".into(), owner: "pat".into(), session: "s_away".into(), ..Caller::default() }, true).unwrap();
        let _ = (&pat, &ann, &bob, &cid);

        // Make `away` offline and keep everyone else online.
        project.let_pass(PATIENCE + Duration::from_secs(5));
        for c in [&ann, &bob, &cid] {
            project.meet(c, true).unwrap();
        }
        assert!(!project.is_here(&away.name));
        // `pat` is offline as well, but is a person, so pat's questions must still count.
        assert!(!project.is_here(&pat.name));

        // Empty DB case.
        project
            .read(|view| {
                for who in ["ann", "bob", "pat", ""] {
                    assert_eq!(waiting(view, who)?, waiting_original(view, who)?);
                }
                Ok(())
            })
            .unwrap();

        let base_t = now();
        project
            .write(|tx| {
                // One open task so all questions pass the task-freshness gate initially.
                tx.run(
                    "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('Open', '', 1, 'open', 'pat', '', ?1, ?1)",
                    (base_t,),
                )?;

                // Earlier unrelated message before any question.
                let old_msg = insert_msg(tx, "bob", "", "Old note.", None, "said", base_t - 10_000)?;

                // Q1: bob asks ann; ann only replies with a question back and a broadcast (rank ALL) -> STILL WAITING.
                let q1 = insert_msg(tx, "bob", "", "@ann Which port?", None, "open", base_t - 500)?;
                insert_receipt(tx, "ann", q1, rank::ANSWER, None, Some(base_t), Some(base_t))?;
                let a1_q = insert_msg(tx, "ann", "", "@bob HTTP or HTTPS?", Some(q1), "open", base_t - 490)?;
                insert_receipt(tx, "bob", a1_q, rank::ANSWER, None, Some(base_t), Some(base_t))?;
                let a1_all = insert_msg(tx, "ann", "all", "Using 8080.", None, "said", base_t - 480)?;
                insert_receipt(tx, "bob", a1_all, rank::ALL, None, Some(base_t), Some(base_t))?;

                // Q2: cid asks ann; nested 3-hop chain q2 -> r1 -> r2 -> a2 (non-question) -> ANSWERED.
                let q2 = insert_msg(tx, "cid", "", "@ann Red or blue?", None, "open", base_t - 450)?;
                insert_receipt(tx, "ann", q2, rank::ANSWER, None, Some(base_t), Some(base_t))?;
                let r1 = insert_msg(tx, "ann", "", "@cid For the banner?", Some(q2), "open", base_t - 440)?;
                insert_receipt(tx, "cid", r1, rank::ANSWER, None, Some(base_t), Some(base_t))?;
                let r2 = insert_msg(tx, "cid", "", "@ann Yes, for the banner.", Some(r1), "said", base_t - 430)?;
                insert_receipt(tx, "ann", r2, rank::DIRECT, None, Some(base_t), Some(base_t))?;
                let a2 = insert_msg(tx, "ann", "", "@cid Blue.", Some(r2), "said", base_t - 420)?;
                insert_receipt(tx, "cid", a2, rank::DIRECT, None, Some(base_t), Some(base_t))?;

                // Q3: pat (offline person) asks ann; ann replies to old_msg (< q3), to a cid msg, to a '?' standalone,
                // to a pat question, and to a pat reply-to-something -> STILL WAITING.
                let q3 = insert_msg(tx, "pat", "", "@ann Keep the cache?", None, "open", base_t - 400)?;
                insert_receipt(tx, "ann", q3, rank::PERSON, None, Some(base_t), Some(base_t))?;
                let a3_old = insert_msg(tx, "ann", "", "@pat Replying to old.", Some(old_msg), "said", base_t - 390)?;
                insert_receipt(tx, "pat", a3_old, rank::DIRECT, None, Some(base_t), Some(base_t))?;
                let pat_q_follow = insert_msg(tx, "pat", "", "Did you mean disk cache?", None, "open", base_t - 380)?;
                let a3_qf = insert_msg(tx, "ann", "", "@pat Yes disk.", Some(pat_q_follow), "said", base_t - 375)?;
                insert_receipt(tx, "pat", a3_qf, rank::DIRECT, None, Some(base_t), Some(base_t))?;
                let pat_qmark = insert_msg(tx, "pat", "", "?", None, "said", base_t - 370)?;
                let a3_qm = insert_msg(tx, "ann", "", "@pat Clear.", Some(pat_qmark), "said", base_t - 365)?;
                insert_receipt(tx, "pat", a3_qm, rank::DIRECT, None, Some(base_t), Some(base_t))?;
                let pat_nested = insert_msg(tx, "pat", "", "Another thread.", Some(old_msg), "said", base_t - 360)?;
                let a3_nest = insert_msg(tx, "ann", "", "@pat Noted.", Some(pat_nested), "said", base_t - 355)?;
                insert_receipt(tx, "pat", a3_nest, rank::DIRECT, None, Some(base_t), Some(base_t))?;
                let cid_side = insert_msg(tx, "cid", "", "Side comment.", None, "said", base_t - 350)?;
                let a3_side = insert_msg(tx, "ann", "", "@pat Agree with cid.", Some(cid_side), "said", base_t - 345)?;
                insert_receipt(tx, "pat", a3_side, rank::DIRECT, None, Some(base_t), Some(base_t))?;

                // Q4: pat asks bob; pat adds standalone follow-up ("I mean for the sky.") and bob replies to it -> ANSWERED.
                let q4 = insert_msg(tx, "pat", "", "@bob Blue or green?", None, "open", base_t - 300)?;
                insert_receipt(tx, "bob", q4, rank::PERSON, None, Some(base_t), Some(base_t))?;
                let pat_clarify = insert_msg(tx, "pat", "", "I mean for the sky.", None, "said", base_t - 295)?;
                let a4 = insert_msg(tx, "bob", "", "@pat Blue.", Some(pat_clarify), "said", base_t - 290)?;
                insert_receipt(tx, "pat", a4, rank::DIRECT, None, Some(base_t), Some(base_t))?;

                // Q5: away agent asks ann -> filtered out because away is neither person nor here.
                let q5 = insert_msg(tx, "away", "", "@ann Still there?", None, "open", base_t - 280)?;
                insert_receipt(tx, "ann", q5, rank::ANSWER, None, Some(base_t), Some(base_t))?;

                // Q6: unread question to ann (not shown to agent) vs unread question to pat (SHOWN to person!).
                let q6 = insert_msg(tx, "bob", "", "@ann Unread?", None, "open", base_t - 270)?;
                insert_receipt(tx, "ann", q6, rank::ANSWER, None, Some(base_t), None)?;
                let q7 = insert_msg(tx, "bob", "", "@pat Unread for person?", None, "open", base_t - 260)?;
                insert_receipt(tx, "pat", q7, rank::ANSWER, None, Some(base_t), None)?;

                // Q8: self-question from cid to cid.
                let q8 = insert_msg(tx, "cid", "", "Did I forget?", None, "open", base_t - 250)?;
                insert_receipt(tx, "cid", q8, rank::ANSWER, None, Some(base_t), Some(base_t))?;

                // Q9: pat asks cid; pat sends empty standalone text "" and cid replies to it -> ANSWERED.
                let q9 = insert_msg(tx, "pat", "", "@cid Empty follow-up?", None, "open", base_t - 240)?;
                insert_receipt(tx, "cid", q9, rank::PERSON, None, Some(base_t), Some(base_t))?;
                let pat_empty = insert_msg(tx, "pat", "", "", None, "said", base_t - 235)?;
                let a9 = insert_msg(tx, "cid", "", "@pat Done.", Some(pat_empty), "said", base_t - 230)?;
                insert_receipt(tx, "pat", a9, rank::DIRECT, None, Some(base_t), Some(base_t))?;

                Ok(())
            })
            .unwrap();

        let check_all = |label: &str| {
            project
                .read(|view| {
                    for who in ["ann", "bob", "cid", "pat", "away", ""] {
                        let got = waiting(view, who)?;
                        let want = waiting_original(view, who)?;
                        assert_eq!(got, want, "waiting mismatch ({label}) for who={who}");
                        assert_eq!(forgotten(view, who)?.len(), got.len().min(3));
                    }
                    Ok(())
                })
                .unwrap();
        };

        check_all("with open task");

        // Close all tasks so the `messages.at >= max(tasks.updated)` gate is exercised too.
        project
            .write(|tx| {
                tx.run("UPDATE tasks SET state = 'done', updated = ?1", (base_t - 350,))?;
                Ok(())
            })
            .unwrap();
        check_all("after tasks closed");

        // Verify expected waiting counts: ann still waits on Q1 and Q3 (Q2 answered, Q5 away, Q6 unread).
        project
            .read(|view| {
                // After tasks.updated = base_t - 350, Q1 (-500) and Q3 (-400) are older than updated, so 0 waiting for ann.
                assert!(waiting(view, "ann")?.is_empty());
                assert_eq!(waiting(view, "pat")?.len(), 1);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn waiting_matches_original_on_random_message_graphs() {
        const SEED: u64 = 0x5EED_7A1C_2027_0050;
        let mut rng = SEED;
        let mut next_u64 = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let texts = [
            "What port?",
            "Using 8080.",
            "Ready?",
            "Done.",
            "?",
            "",
            "I mean for the sky.",
            "Should I land?",
            "Yes.",
            "let x = read()?;",
        ];

        for trial in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open("rand_wait", &dir.path().join("rw.db")).unwrap();
            let agents = ["pat", "ann", "bob", "cid", "dan"];
            project.meet(&Caller::person("pat"), true).unwrap();
            for &name in &agents[1..] {
                project.meet(&Caller { name: name.into(), owner: "pat".into(), session: format!("s_{name}"), ..Caller::default() }, true).unwrap();
            }
            if next_u64() % 2 == 0 {
                let dan = Caller { name: "dan".into(), owner: "pat".into(), session: "s_dan".into(), ..Caller::default() };
                project.memory.presence.has_ended(&dan);
                project.let_pass(Duration::from_secs(15));
            }
            let base_t = now();
            project
                .write(|tx| {
                    let task_state = if next_u64() % 3 == 0 { "done" } else { "open" };
                    tx.run(
                        "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES ('T', '', 1, ?1, 'pat', '', ?2, ?2)",
                        (task_state, base_t - 50),
                    )?;
                    let n_msgs = 15 + (next_u64() % 40) as usize;
                    let mut ids = Vec::with_capacity(n_msgs);
                    for i in 0..n_msgs {
                        let sender = if next_u64() % 12 == 0 { "" } else { agents[(next_u64() as usize) % agents.len()] };
                        let text = texts[(next_u64() as usize) % texts.len()];
                        let reply_to = if !ids.is_empty() && next_u64() % 3 != 0 {
                            Some(ids[(next_u64() as usize) % ids.len()])
                        } else {
                            None
                        };
                        let state = if asks(text) && next_u64() % 3 != 0 { "open" } else { "said" };
                        let at = base_t - 100 + i as Millis;
                        let id = insert_msg(tx, sender, "", text, reply_to, state, at)?;
                        ids.push(id);
                        for &reader in &agents {
                            if next_u64() % 2 == 0 {
                                let rank = (next_u64() % 6) as i64;
                                let read = (next_u64() % 4 != 0).then_some(at);
                                insert_receipt(tx, reader, id, rank, None, Some(at), read)?;
                            }
                        }
                    }
                    Ok(())
                })
                .unwrap();

            project
                .read(|view| {
                    for &who in &agents {
                        let got = waiting(view, who)?;
                        let want = waiting_original(view, who)?;
                        assert_eq!(got, want, "seed={SEED} trial={trial} who={who}");
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn news_catch_up_tell_all_workers_and_tell_sender_cover_all_paths() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("talk_ops", &dir.path().join("talk_ops.db")).unwrap();
        let pat = project.meet(&Caller::person("pat"), true).unwrap();
        let eve = project.meet(&Caller::person("eve"), true).unwrap();
        let ann = project.meet(&Caller { name: "ann".into(), owner: "pat".into(), session: "s_ann".into(), ..Caller::default() }, true).unwrap();
        let bob = project.meet(&Caller { name: "bob".into(), owner: "pat".into(), session: "s_bob".into(), ..Caller::default() }, true).unwrap();
        let stranger = project.meet(&Caller { name: "stranger".into(), owner: "eve".into(), session: "s_str".into(), ..Caller::default() }, true).unwrap();
        let away = project.meet(&Caller { name: "away".into(), owner: "pat".into(), session: "s_away".into(), ..Caller::default() }, true).unwrap();
        let _ = (&pat, &eve, &bob);

        project.let_pass(PATIENCE + Duration::from_secs(5));
        for c in [&ann, &bob, &stranger] {
            project.meet(c, true).unwrap();
        }

        let ctx_ann = Ctx { project: &project, who: &ann, id: "call-1", late: false };
        // Idle fast path: no unread receipts.
        assert!(news(&ctx_ann, None).unwrap().is_empty());

        // tell_all & told_all.
        assert_eq!(project.read(told_all).unwrap(), None);
        project.write(|tx| tell_all(tx, "Rule one")).unwrap();
        assert_eq!(project.read(told_all).unwrap().as_deref(), Some("Rule one"));
        // Repeating the same text is a no-op.
        project.write(|tx| tell_all(tx, "Rule one")).unwrap();
        assert_eq!(project.read(|view| view.value::<i64>("SELECT count(*) FROM messages WHERE sender = '' AND target = 'all'", ())).unwrap(), Some(1));
        // Replacing with new text marks old replaced and removes old unread receipts.
        project.write(|tx| tell_all(tx, "Rule two")).unwrap();
        assert_eq!(project.read(told_all).unwrap().as_deref(), Some("Rule two"));
        assert_eq!(
            project.read(|view| view.value::<i64>("SELECT count(*) FROM messages WHERE sender = '' AND target = 'all' AND state <> 'replaced'", ())).unwrap(),
            Some(1)
        );
        assert_eq!(
            project.read(|view| view.value::<i64>("SELECT count(*) FROM receipts WHERE agent = 'ann' AND read IS NULL", ())).unwrap(),
            Some(1)
        );

        // Stranger flood (> MOST_OF_STRANGERS) + rank 5 broadcast trim + @pat person forwarding.
        let t = now();
        project
            .write(|tx| {
                for i in 0..8 {
                    let id = insert_msg(tx, "stranger", "", &format!("@ann spam {i}"), None, "said", t)?;
                    insert_receipt(tx, "ann", id, rank::DIRECT, None, None, None)?;
                }
                let for_pat = insert_msg(tx, "bob", "", "@pat please check", None, "said", t)?;
                insert_receipt(tx, &any_of("pat"), for_pat, rank::DIRECT, None, None, None)?;
                for i in 0..5 {
                    let id = insert_msg(tx, "bob", "all", &format!("all msg {i}"), None, "said", t)?;
                    insert_receipt(tx, "ann", id, rank::ALL, None, None, None)?;
                }
                let person_all = insert_msg(tx, "pat", "all", "Person announcement.", None, "said", t)?;
                insert_receipt(tx, "ann", person_all, rank::ALL, None, None, None)?;
                Ok(())
            })
            .unwrap();

        // Waiting on Land returns empty.
        let land = Call::Land(Land { summary: "s".into(), why: "w".into(), ruled_out: None, proof: vec![], more: false });
        assert!(news(&ctx_ann, Some(&land)).unwrap().is_empty());

        // Deliver direct + hub + stranger cut + rank 5 broadcast trim in one call.
        let batch1 = news(&ctx_ann, None).unwrap();
        assert!(batch1.iter().any(|l| l.contains("please check")), "{batch1:?}");
        assert!(batch1.iter().any(|l| l.contains("more from eve")), "{batch1:?}");
        assert!(batch1.iter().any(|l| l.contains("Person announcement.")), "{batch1:?}");
        assert!(batch1.iter().any(|l| l.contains("more in the chat: show chat")), "{batch1:?}");
        // Same call id replays the delivered messages (without ephemeral overflow summary lines).
        let replay = news(&ctx_ann, None).unwrap();
        let delivered: Vec<_> = batch1.iter().filter(|l| !l.contains("more from ") && !l.contains("more in the chat")).cloned().collect();
        assert_eq!(replay, delivered);
        project.heard("ann", &["call-1"]).unwrap();

        // Show waiting filter wakes on DIRECT, not ALL.
        let show = Call::Show(Show { what: None, at: None, path: None });
        assert!(news(&Ctx { project: &project, who: &ann, id: "call-2", late: false }, Some(&show)).unwrap().is_empty());

        // catch_up for newcomer: receives recent hub-all and person-all (non-answered), skips old & replaced & agent-all.
        let newcomer = project.join(&Newcomer { name: Some("newbie".into()), owner: "pat".into(), ..Newcomer::default() }).unwrap();
        project
            .write(|tx| {
                tx.run("DELETE FROM receipts WHERE agent = ?1", (&newcomer.name,))?;
                let old_pat = insert_msg(tx, "pat", "all", "Old news.", None, "said", t - DAY - 10_000)?;
                let answered_q = insert_msg(tx, "pat", "all", "Answered?", None, "answered", t)?;
                let _ = (old_pat, answered_q);
                catch_up(tx, &newcomer.name)?;
                Ok(())
            })
            .unwrap();
        let caught: Vec<(String, i64)> = project
            .read(|view| view.rows("SELECT m.text, r.rank FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 ORDER BY m.id", (&newcomer.name,)))
            .unwrap();
        assert_eq!(caught, vec![("Rule two".into(), rank::HUB), ("Person announcement.".into(), rank::ALL)]);

        // workers & tell_sender.
        project
            .write(|tx| {
                let t_done = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('Old', 'src/lib.rs', 1, 'done', 'bob', 'pat', 'ok', 1, 1)", ())?);
                let t_taken = TaskId(tx.insert("INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('Live', 'Edit src/lib.rs', 1, 'taken', 'bob', 'pat', '', 1, 1)", ())?);
                tx.insert(
                    "INSERT INTO workspaces (agent, task, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('away', ?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                    (t_taken, *EMPTY_TREE),
                )?;
                tx.insert(
                    "INSERT INTO workspaces (agent, task, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('away', ?1, 'closed', 1, ?2, ?2, '', '[]', 2, 2)",
                    (t_done, *EMPTY_TREE),
                )?;
                let w_active = WorkspaceId(tx.insert(
                    "INSERT INTO workspaces (agent, task, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('ann', NULL, 'active', 1, ?1, ?1, '', '[]', 3, 3)",
                    (*EMPTY_TREE,),
                )?);
                let pid = tx.path_id("src/lib.rs")?;
                tx.run("INSERT INTO edits (path, workspace) VALUES (?1, ?2)", (pid, w_active))?;

                let found = workers(tx, "src/lib.rs")?;
                assert_eq!(found, vec!["ann".to_string(), "bob".to_string()]);

                let reply = tell_sender_for_test(tx, &[&away.name])?;
                let json = serde_json::Value::from(reply);
                assert!(json["away"][0].as_str().unwrap().contains(&format!("bob goes on with their {t_taken}")), "{json}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn talk_queries_use_expected_indexes_without_full_table_scans() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("talk_eqp", &dir.path().join("talk_eqp.db")).unwrap();

        let check = |stage: &str| {
            let eqp = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> String {
                project
                    .read(|view| {
                        let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
                        Ok(rows.into_iter().map(|(_, _, _, d)| d).collect::<Vec<_>>().join("\n"))
                    })
                    .unwrap()
            };

            let p_first = eqp(NEWS_FIRST_RANK_SQL, &[&"ann", &1i64]);
            assert!(p_first.contains("USING INDEX receipts_unread"), "{stage}: {p_first}");
            assert!(!p_first.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {p_first}");

            let p_mine = eqp(NEWS_MINE_SQL, &[&"@pat"]);
            assert!(p_mine.contains("USING COVERING INDEX receipts_unread"), "{stage}: {p_mine}");

            let ready_one_sql = crate::project::select::<Message>(NEWS_READY_ONE_REST);
            let p_ready_one = eqp(&ready_one_sql, &[&"ann", &rank::DIRECT, &(MOST as i64)]);
            assert!(p_ready_one.contains("USING COVERING INDEX receipts_unread"), "{stage}: {p_ready_one}");
            assert!(!p_ready_one.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {p_ready_one}");

            let ready_both_sql = crate::project::select::<Message>(NEWS_READY_BOTH_REST);
            let p_ready_both = eqp(&ready_both_sql, &[&"ann", &"@pat", &rank::DIRECT, &(MOST as i64)]);
            assert!(p_ready_both.contains("USING COVERING INDEX receipts_unread"), "{stage}: {p_ready_both}");

            let next_sql = crate::project::select::<Message>(NEWS_NEXT_REST);
            let p_next = eqp(&next_sql, &[&"ann", &1i64, &(MOST as i64 + 1)]);
            assert!(p_next.contains("USING INDEX receipts_unread"), "{stage}: {p_next}");
            assert!(!p_next.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {p_next}");

            let newest_sql = crate::project::select::<Message>(NEWS_NEWEST_REST);
            let p_newest = eqp(&newest_sql, &[&"ann", &1i64, &(MOST_TO_ALL as i64), &"pat"]);
            assert!(p_newest.contains("USING INDEX receipts_unread"), "{stage}: {p_newest}");

            let p_del = eqp(NEWS_DELETE_ALL_SQL, &[&"ann", &1i64]);
            assert!(p_del.contains("USING INDEX receipts_unread"), "{stage}: {p_del}");

            let p_cut = eqp(CUT_SQL, &[&"ann", &1i64, &"pat"]);
            assert!(p_cut.contains("USING INDEX receipts_unread"), "{stage}: {p_cut}");

            let p_wait = eqp(WAITING_REPLIES_SQL, &[&"bob", &MessageId(1), &rank::DIRECT, &"ann"]);
            assert!(p_wait.contains("SEARCH a USING INDEX messages_sender (sender=? AND id>?)"), "{stage}: {p_wait}");
            assert!(p_wait.contains("SEARCH r USING PRIMARY KEY (agent=? AND message=?)"), "{stage}: {p_wait}");
            assert!(!p_wait.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {p_wait}");

            let catch_sql = crate::project::select::<Message>(CATCH_UP_REST);
            let p_catch = eqp(&catch_sql, &[&1i64]);
            assert!(p_catch.contains("SEARCH messages USING INDEX messages_all (at>?)"), "{stage}: {p_catch}");

            let p_told = eqp(TOLD_ALL_SQL, &[]);
            assert!(p_told.contains("USING INDEX messages_hub_all"), "{stage}: {p_told}");
            assert!(!p_told.contains("USE TEMP B-TREE FOR ORDER BY"), "{stage}: {p_told}");

            let p_drop = eqp(TELL_ALL_DROP_RECEIPTS_SQL, &[]);
            assert!(p_drop.contains("USING COVERING INDEX messages_hub_all") || p_drop.contains("USING INDEX messages_hub_all"), "{stage}: {p_drop}");
            assert!(p_drop.contains("USING INDEX receipts_message") || p_drop.contains("USING COVERING INDEX receipts_message"), "{stage}: {p_drop}");

            let p_repl = eqp(TELL_ALL_REPLACE_SQL, &[]);
            assert!(p_repl.contains("USING INDEX messages_hub_all"), "{stage}: {p_repl}");

            let taken_sql = crate::project::select::<Task>(TAKEN_TASKS_REST);
            let p_taken = eqp(&taken_sql, &[]);
            assert!(p_taken.contains("USING INDEX tasks_taken"), "{stage}: {p_taken}");

            let p_sender = eqp(TELL_SENDER_NEXT_SQL, &[&"away"]);
            assert!(p_sender.contains("USING INDEX tasks_taken"), "{stage}: {p_sender}");
            assert!(p_sender.contains("SEARCH w USING INDEX workspaces_task (task=?)"), "{stage}: {p_sender}");
        };

        check("empty");
        project
            .write(|tx| {
                for i in 0..200 {
                    let m = insert_msg(tx, "ann", "", "hi", None, "said", i)?;
                    insert_receipt(tx, "ann", m, rank::DIRECT, Some("c"), Some(i), Some(i))?;
                    tx.run(
                        "INSERT INTO tasks (title, spec, priority, state, agent, made_by, result, at, updated) VALUES ('T', '', 1, 'done', 'bob', 'pat', 'ok', ?1, ?1)",
                        (i,),
                    )?;
                }
                tx.run("ANALYZE", ())?;
                Ok(())
            })
            .unwrap();
        check("populated+ANALYZE");
    }
}
