//! The one chat of a project, as it is read: by agents with `show chat`, by people on its page, and next
//! to what it is about. How something gets into it, and who hears it when, is in `talk`.

use crate::project::{Project, View};
use crate::rows::*;
use crate::show::points;
use crate::talk::{self, MOST_OF_OLD, Names};
use knujia_core::ids::*;
use knujia_core::reply::short;
use knujia_core::time::{Millis, now};
use knujia_core::Result;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// A message as its page shows it.
pub struct Said {
    pub id: MessageId,
    pub by: Voice,
    pub text: String,
    /// The `@names` in the text that really are somebody here: as they are written there, and who that is.
    pub names: Vec<(String, String)>,
    pub is_for_all: bool,
    /// T4, S12, C12 or a path, and nothing if it is about nothing.
    pub about: Vec<String>,
    pub answers: Option<Quote>,
    /// What it points at in the project, and the files that came with it.
    pub points: Vec<Point>,
    pub at: Millis,
    /// Whom it has reached. Nobody hears about an own message.
    pub read_by: Vec<String>,
}

/// Somebody who says something.
pub struct Voice {
    pub name: String,
    pub is_person: bool,
    /// Of an agent: its person.
    pub owner: Option<String>,
}

/// What a message answers.
pub struct Quote {
    pub id: MessageId,
    pub by: String,
    pub text: String,
}

/// The newest messages of everybody, or those before one, the oldest first. What the hub says is in it
/// only if it is for all.
pub fn page(view: &View, before: Option<MessageId>, most: usize) -> Result<Vec<Said>> {
    let names = Names::read(view)?;
    messages(view, before, most)?.iter().map(|m| said(view, &names, m)).collect()
}

/// What was said about one thing, the oldest first.
pub fn page_about(view: &View, thing: &Ref) -> Result<Vec<Said>> {
    let names = Names::read(view)?;
    about_thing(view, thing)?.iter().map(|m| said(view, &names, m)).collect()
}

/// Messages from `from` through `to` (inclusive), the oldest first.
pub fn between(view: &View, from: MessageId, to: MessageId, most: usize) -> Result<Vec<Said>> {
    let names = Names::read(view)?;
    let found: Vec<Message> = view.all("WHERE sender <> '' AND id >= ?1 AND id <= ?2 ORDER BY id ASC LIMIT ?3", (from, to, most as i64))?;
    found.iter().map(|m| said(view, &names, m)).collect()
}

pub fn messages(view: &View, before: Option<MessageId>, most: usize) -> Result<Vec<Message>> {
    let mut found: Vec<Message> = view.all("WHERE (sender <> '' OR target = 'all') AND id < ?1 ORDER BY id DESC LIMIT ?2", (before.map_or(i64::MAX, |id| id.0), most as i64))?;
    found.reverse();
    Ok(found)
}

fn said(view: &View, names: &Names, m: &Message) -> Result<Said> {
    let answers = m.reply_to.map(|id| view.message(id)).transpose()?.filter(|m| !m.sender.is_empty());
    Ok(Said {
        id: m.id,
        by: Voice { is_person: view.is_person(&m.sender)?, owner: talk::owner(view, &m.sender)?, name: m.sender.clone() },
        names: talk::mentions(&m.text).into_iter().filter_map(|name| Some((name.into(), names.find(name)?.into()))).collect(),
        is_for_all: talk::is_for_all(m),
        about: m.target.split(", ").filter(|thing| !["", talk::ALL].contains(thing)).map(String::from).collect(),
        answers: answers.map(|m| Quote { id: m.id, text: short(&m.text, 200), by: m.sender }),
        points: points::of(view, m.id)?,
        at: m.at,
        read_by: view.column("SELECT agent FROM receipts WHERE message = ?1 AND read IS NOT NULL ORDER BY read, agent", (m.id,))?,
        text: m.text.clone(),
    })
}

impl Project {
    /// Somebody has had these in front of them. So they are no news any more, and whoever wrote them can see
    /// that they were read.
    pub fn saw(&self, who: &str, these: &[MessageId]) -> Result<()> {
        const THESE: &str = "FROM messages WHERE id IN (SELECT value FROM json_each(?2)) AND sender <> ?1";
        let these = serde_json::to_string(&these.iter().map(|id| id.0).collect::<Vec<_>>())?;
        // Whoever looks again and again has read most of it, and reading is free.
        let new = format!("SELECT 1 {THESE} AND NOT EXISTS (SELECT 1 FROM receipts WHERE agent = ?1 AND message = id AND read IS NOT NULL) LIMIT 1");
        if self.read(|view| view.value::<i64>(&new, (who, &these)))?.is_none() {
            return Ok(());
        }
        self.memory.has_words.lock().remove(who);
        self.write(|tx| {
            tx.run(
                &format!(
                    "INSERT INTO receipts (agent, message, rank, at, read) SELECT ?1, id, {}, ?3, ?3 {THESE}
                     ON CONFLICT (agent, message) DO UPDATE SET at = coalesce(at, excluded.at), read = coalesce(read, excluded.read)",
                    talk::rank::ALL
                ),
                (who, &these, now()),
            )?;
            // A person who has read it needs no agent to tell them.
            tx.run("DELETE FROM receipts WHERE agent = ?1 AND message IN (SELECT value FROM json_each(?2))", (talk::any_of(who), &these)).map(drop)
        })
    }
}

// --- What was said about something ---

/// What was said about a task, oldest first. What whoever is on it will hear as news isn't in it.
pub fn about_task(view: &View, task: TaskId, reader: &str) -> Result<Vec<String>> {
    let mut messages: Vec<Message> = view.all(
        "WHERE task = ?1 AND sender <> '' AND NOT EXISTS (
           SELECT 1 FROM receipts r WHERE r.message = messages.id AND r.read IS NULL AND r.agent = (SELECT agent FROM tasks WHERE id = ?1))
         ORDER BY id DESC LIMIT 10",
        (task,),
    )?;
    messages.reverse();
    messages.iter().map(|m| talk::line(view, m, reader, MOST_OF_OLD)).collect()
}

/// What whoever works on these files should know: what was said about them, and about the directories they
/// are in. What people said first, and then what is about the longest path, which fits best.
pub fn about_paths(view: &View, paths: &[String], reader: &str) -> Result<Vec<String>> {
    let paths = || paths.iter().take(200).map(String::as_str);
    let above = paths().flat_map(|path| std::iter::successors(Some(path), |path| path.rsplit_once('/').map(|(above, _)| above)));
    let mut said: Vec<(MessageId, usize)> = vec![];
    for path in above.chain(["."]).collect::<BTreeSet<_>>() {
        said.extend(view.column("SELECT message FROM places WHERE path = ?1 ORDER BY message DESC LIMIT 20", (path,))?.into_iter().map(|id| (id, path.len())));
    }
    for path in paths() {
        let (from, to) = talk::below(path);
        said.extend(view.column("SELECT message FROM places WHERE path > ?1 AND path < ?2 LIMIT 20", (from, to))?.into_iter().map(|id| (id, usize::MAX)));
    }
    let mut found = BTreeMap::new();
    for (id, length) in said {
        let m = view.message(id)?;
        // Questions are no use to those who come later.
        if m.state != Talk::Replaced && !talk::asks(&m.text) {
            found.insert((!view.is_person(&m.sender)?, Reverse(length), Reverse(id)), m);
        }
    }
    let mut told = BTreeSet::new();
    found.values().filter(|m| told.insert(m.id)).take(5).map(|m| talk::line(view, m, reader, MOST_OF_OLD)).collect()
}

/// What was said about a change or about work in line, the oldest first, with the answers to it. What
/// was said while it stood in line goes on at the change that it has become, and so does what was
/// said about a try that didn't land.
pub fn about_thing(view: &View, thing: &Ref) -> Result<Vec<Message>> {
    let mut places = vec![place_of(thing)];
    let last: Option<SubmissionId> = match thing {
        Ref::Change(id) => view.value("SELECT id FROM submissions WHERE change = ?1", (id,))?,
        Ref::Submission(id) => Some(*id),
        _ => None,
    };
    if let Some(last) = last {
        let tries: Vec<SubmissionId> = view.column(
            "SELECT id FROM submissions s WHERE workspace = (SELECT workspace FROM submissions WHERE id = ?1) AND id <= ?1
               AND NOT EXISTS (SELECT 1 FROM submissions l WHERE l.workspace = s.workspace AND l.change IS NOT NULL AND l.id >= s.id AND l.id < ?1)
             ORDER BY id DESC LIMIT 20",
            (last,),
        )?;
        places.extend(tries.into_iter().map(|id| place_of(&Ref::Submission(id))));
    }
    let mut found: BTreeMap<MessageId, Message> = BTreeMap::new();
    for place in places {
        for m in view.all::<Message>("JOIN places p ON p.message = messages.id WHERE p.path = ?1 AND messages.state <> 'replaced' ORDER BY messages.id DESC LIMIT 50", (place,))? {
            for answer in view.all::<Message>("WHERE reply_to = ?1 AND sender <> '' ORDER BY id LIMIT 20", (m.id,))? {
                found.insert(answer.id, answer);
            }
            found.insert(m.id, m);
        }
    }
    Ok(found.into_values().collect())
}

/// Where the words about a change or about work in line are kept. No path of a project begins like this.
pub fn place_of(thing: &Ref) -> String {
    format!("/{thing}")
}
