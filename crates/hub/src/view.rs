//! What people see: plain structs, in words for people. The site only draws them.
//!
//! The hub itself puts no path, code or log into it. Titles, reasons and what is said are the words of whoever
//! wrote them, and can hold anything.

mod chat;
mod mine;
mod team;

pub use chat::{About, Line, Part, Somebody, Talk};
pub use mine::{Lately, Mine, Wanted, Why, Word};
pub use team::{Flow, Member, Own, Waits};

pub mod about;
pub mod change;
pub mod made;
pub mod pace;
pub mod task;

use crate::counts::Sum;
use crate::project::{Project, View};
use crate::proof;
use crate::rows::*;
use crate::{Caller, called, landing, reviews, talk};
use knujia_core::commands::{Call, Undo};
use knujia_core::ids::*;
use knujia_core::time::{Millis, now, zone};
use knujia_core::{Hash, Result, words};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const MINUTE: Millis = 60_000;
const HOUR: Millis = 60 * MINUTE;
/// Whoever comes back after this long is on a new visit, and sees what is new since the last one.
const VISIT: Millis = 30 * MINUTE;
/// An agent without work rests after this.
const TIRED: Millis = 30 * MINUTE;
/// Of everything that has landed, one looks at the newest at most, and of a long task too.
const LOOKED_AT: usize = 20;

words! {
    /// What an agent's eyes show.
    pub enum Mood {
        Writing = "writing",
        Reading = "reading",
        Waiting = "waiting",
        Landed = "landed",
        Stuck = "stuck",
        Asleep = "asleep",
        Gone = "gone",
    }
}

/// An agent or a person, as people know them.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub name: String,
    /// How many agents joined before it. That decides what it looks like. A person has none.
    pub n: Option<u32>,
    pub mood: Mood,
}

/// Something that has landed.
#[derive(Clone, Debug)]
pub struct Landed {
    pub id: ChangeId,
    pub at: Millis,
    pub title: String,
    /// One more sentence, or nothing.
    pub say: String,
    pub who: Face,
    pub proof: Option<Proof>,
}

/// The same with everything that there is to know about it.
#[derive(Clone, Debug)]
pub struct Whole {
    pub change: Landed,
    pub why: String,
    pub ruled_out: String,
    /// Whose computers have run its checks.
    pub checked_on: String,
    pub still: Still,
}

/// What has become of something that landed.
#[derive(Clone, Debug, PartialEq)]
pub enum Still {
    Here,
    /// Somebody is taking it back.
    Going,
    /// Somebody wanted to. It says why it didn't go, and whom to ask.
    Stuck(String),
    Gone,
}

/// What shows that something is better.
#[derive(Clone, Debug, PartialEq)]
pub enum Proof {
    /// A small page to touch.
    Scene(Hash),
    Picture(Media),
    Pair(Media, Media),
    Clip(Media),
    /// "4,000 crashes, nothing lost", or "2 ms" where it was "1.4 s" before.
    Text { before: Option<String>, now: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub hash: Hash,
    /// Such as "image/png".
    pub kind: &'static str,
}

/// Since when things are new to somebody.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Since {
    /// It is morning, and they went to bed.
    Night,
    Away,
    /// They have never been here.
    Ever,
}

#[derive(Debug)]
pub struct Today {
    pub since: Since,
    /// How much has landed since then, however much of it is here.
    pub new: usize,
    /// The newest first, also what they know already.
    pub done: Vec<Done>,
    /// What nobody has begun, the most urgent first.
    pub waiting: Vec<ToDo>,
}

#[derive(Debug)]
pub struct ToDo {
    pub title: String,
    /// Who wants it, and since when.
    pub who: Face,
    pub at: Millis,
}

/// What has landed for one task, or a change that belongs to none.
#[derive(Debug)]
pub struct Done {
    /// The sentence of the task, if it took several changes.
    pub title: String,
    /// What it took. Only the newest of very many changes are here.
    pub sum: Sum,
    pub changes: Vec<Landed>,
}

/// Somebody at work.
#[derive(Clone, Debug)]
pub struct Worker {
    pub face: Face,
    /// What it does, to be read behind its name.
    pub does: String,
}

#[derive(Debug)]
pub struct Team {
    /// Who began first stands first.
    pub at_work: Vec<Worker>,
    pub free: Vec<Face>,
}

/// A project among others.
#[derive(Debug)]
pub struct Glance {
    /// How much has landed there, and when the last of it did.
    pub changes: usize,
    pub last: Option<Millis>,
    /// When somebody did something there.
    pub seen: Millis,
    /// Who is on something.
    pub at_work: Vec<Face>,
}

impl Project {
    /// Remembers that a person is here, and says since when things are new to them. What was new
    /// stays new until their visit is over.
    pub fn look(&self, person: &str) -> Result<Millis> {
        let at = now();
        self.write(|tx| {
            let since = match tx.row::<(Millis, Millis)>("SELECT since, at FROM looks WHERE person = ?1", (person,))? {
                Some((since, last)) if at - last < VISIT => since,
                Some((_, last)) => last,
                None => 0,
            };
            tx.run("INSERT OR REPLACE INTO looks (person, since, at) VALUES (?1, ?2, ?3)", (person, since, at))?;
            Ok(since)
        })
    }

    pub fn today(&self, since: Millis) -> Result<Today> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let all = landed(view)?;
            let mut groups: Vec<(Option<TaskId>, Sum, Vec<ChangeId>)> = vec![];
            let mut of: HashMap<TaskId, Option<usize>> = HashMap::new();
            for (id, _, task, added, removed) in &all {
                let has_room = groups.len() < LOOKED_AT;
                // The newest of a task says where it stands. One without room is known too, so it isn't begun again.
                let at = task.and_then(|task| of.get(&task).copied()).unwrap_or_else(|| {
                    let new = has_room.then_some(groups.len());
                    task.map(|task| of.insert(task, new));
                    if has_room {
                        groups.push((*task, Sum::default(), vec![]));
                    }
                    new
                });
                if let Some(at) = at {
                    let (_, sum, ids) = &mut groups[at];
                    *sum = Sum { changes: sum.changes + 1, added: sum.added + added, removed: sum.removed + removed };
                    ids.push(*id);
                }
            }
            let done = |(task, sum, ids): (Option<TaskId>, Sum, Vec<ChangeId>)| {
                let changes: Vec<Landed> = ids.iter().take(LOOKED_AT).map(|id| Ok(change(&people, &view.get_change(*id)?))).collect::<Result<_>>()?;
                let title = match task.filter(|_| ids.len() > 1) {
                    Some(task) => sentence(&view.task(task)?),
                    None => changes[0].title.clone(),
                };
                Ok(Done { title, sum, changes })
            };
            let new = all.iter().filter(|(_, at, ..)| *at > since).count();
            let waiting = view.all::<Task>("WHERE state = 'open' ORDER BY priority DESC, id", ())?;
            let tasks = waiting.iter().map(|t| ToDo { title: sentence(t), who: people.face(&t.made_by, Mood::Waiting), at: t.at });
            let guests = reviews::of_guests(view)?.into_iter().map(|s| ToDo { title: format!("Needs a yes: {}", s.summary), who: people.face(&s.agent, Mood::Waiting), at: s.at });
            let waiting = guests.chain(tasks).collect();
            Ok(Today { since: Since::from(since, now()), new, done: groups.into_iter().map(done).collect::<Result<_>>()?, waiting })
        })
    }

    pub fn whole(&self, id: ChangeId) -> Result<Whole> {
        self.read(|view| {
            let found = view.get_change(id)?;
            let checked_on = found.detail.get("checked_on").and_then(|names| names.as_str()).unwrap_or_default().into();
            let still = match landing::on_its_way_out(view, &found)? {
                _ if taken_back(view)?.contains(&id) => Still::Gone,
                None => Still::Here,
                Some(why) if why.is_empty() => Still::Going,
                Some(why) => Still::Stuck(why),
            };
            Ok(Whole { change: change(&Faces::read(view)?, &found), checked_on, why: found.why, ruled_out: found.ruled_out, still })
        })
    }

    /// A person takes something back on its page, without a folder and without an agent. If it doesn't go by
    /// itself, the error is a sentence for them.
    pub fn take_back(&self, who: &Caller, id: ChangeId, why: &str) -> Result<()> {
        let why = if why.trim().is_empty() { "They didn't say why." } else { why };
        self.on_the_site(who, &Call::Undo(Undo { what: Some(id.to_string()), why: Some(why.into()), at: None })).map(drop)
    }

    pub fn team(&self) -> Result<Team> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let at_work = workers(&people)?;
            Ok(Team { free: people.free(&at_work), at_work })
        })
    }

    pub fn glance(&self) -> Result<Glance> {
        self.read(|view| {
            let (all, at_work) = (landed(view)?, workers(&Faces::read(view)?)?);
            let seen = view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0);
            Ok(Glance { changes: all.len(), last: all.first().map(|(_, at, ..)| *at), seen, at_work: at_work.into_iter().map(|w| w.face).collect() })
        })
    }
}

// --- Who ---

/// Every agent that was ever here, by name.
pub(crate) struct Faces<'a> {
    view: &'a View<'a>,
    all: HashMap<String, (u32, Agent)>,
    /// With one person nobody has to be told whose an agent is.
    is_one_persons: bool,
}

impl Faces<'_> {
    pub(crate) fn read<'a>(view: &'a View<'a>) -> Result<Faces<'a>> {
        let agents = view.all::<Agent>("WHERE NOT person ORDER BY id", ())?;
        let is_one_persons = !talk::has_strangers(view)?;
        Ok(Faces { view, is_one_persons, all: agents.into_iter().enumerate().map(|(n, agent)| (agent.name.clone(), (n as u32, agent))).collect() })
    }

    fn n(&self, name: &str) -> Option<u32> {
        self.all.get(name).map(|(n, _)| *n)
    }

    pub(crate) fn face(&self, name: &str, mood: Mood) -> Face {
        Face { name: name.into(), n: self.n(name), mood }
    }

    /// Whoever made something. An author from Git doesn't get the face of an agent with that name.
    fn author(&self, name: &str, detail: &Map<String, Value>, mood: Mood) -> Face {
        let face = self.face(name, mood);
        if called::from_git(name, detail).is_some() { Face { n: None, ..face } } else { face }
    }

    /// Who is here and has nothing to do. Everybody keeps their place; whoever sleeps stands last.
    fn free(&self, at_work: &[Worker]) -> Vec<Face> {
        let mut free: Vec<&(u32, Agent)> = self.all.values().filter(|(_, a)| self.view.project.is_here(&a.name) && !at_work.iter().any(|w| w.face.name == a.name)).collect();
        let asleep = |agent: &Agent| now() - agent.seen > TIRED;
        free.sort_by_key(|(n, agent)| (asleep(agent), *n));
        free.into_iter().map(|(_, agent)| self.face(&agent.name, if asleep(agent) { Mood::Asleep } else { Mood::Waiting })).collect()
    }
}

/// Everybody who is on something, whoever began first stands first.
fn workers(people: &Faces) -> Result<Vec<Worker>> {
    let view = people.view;
    let active: Vec<Workspace> = view.all("JOIN agents ON agents.workspace = workspaces.id WHERE workspaces.state = 'active' AND NOT agents.person ORDER BY workspaces.id", ())?;
    let mut found = vec![];
    for w in active {
        let (mood, does) = match (w.task, w.review) {
            (Some(task), _) => {
                let mood = match landing::last(view, w.id)?.map(|s| s.state) {
                    Some(Landing::Open) => Mood::Waiting,
                    Some(Landing::Failed | Landing::Collided | Landing::Changes) => Mood::Stuck,
                    _ => Mood::Writing,
                };
                (mood, sentence(&view.task(task)?))
            }
            (_, Some(review)) => (Mood::Reading, format!("looks at what {} made", view.submission(review)?.agent)),
            _ => continue,
        };
        found.push(Worker { face: people.face(&w.agent, mood), does });
    }
    Ok(found)
}

// --- What has landed ---

/// What isn't there any more, and what only took something back. From the newest on, so that what was
/// taken back by something that is gone itself is there again.
pub fn taken_back(view: &View) -> Result<HashSet<ChangeId>> {
    let mut gone = HashSet::new();
    for (undo, id) in view.rows::<(ChangeId, ChangeId)>("SELECT change, undoes FROM submissions WHERE undoes IS NOT NULL AND change IS NOT NULL ORDER BY change DESC", ())? {
        if gone.insert(undo) {
            gone.insert(id);
        }
    }
    Ok(gone)
}

/// Everything that has landed and is still there, the newest first: when that was, for which task, and
/// how many lines it added and removed.
fn landed(view: &View) -> Result<Vec<(ChangeId, Millis, Option<TaskId>, i64, i64)>> {
    let gone = taken_back(view)?;
    let mut all = view.rows::<(ChangeId, Millis, Option<TaskId>, i64, i64)>("SELECT id, at, task, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE kind <> 'start' ORDER BY id DESC", ())?;
    all.retain(|(id, ..)| !gone.contains(id));
    Ok(all)
}

/// Some changes as people know them.
pub fn known(view: &View, changes: &[Change]) -> Result<Vec<Landed>> {
    let people = Faces::read(view)?;
    Ok(changes.iter().map(|c| change(&people, c)).collect())
}

pub(crate) fn change(people: &Faces, c: &Change) -> Landed {
    // Old ones have a sentence of their own for people.
    let (title, say) = title_and_say(if c.people.is_empty() { &c.summary } else { &c.people });
    Landed {
        id: c.id,
        at: c.at,
        title: title.into(),
        say,
        who: people.author(&c.agent, &c.detail, Mood::Landed),
        proof: c.detail.get("proof").and_then(|all| all.as_array()?.iter().filter(|p| proof::is_for_people(p)).find_map(Proof::read)),
    }
}

impl Proof {
    fn read(value: &serde_json::Value) -> Option<Proof> {
        if let Some(text) = value["text"].as_str() {
            return Some(Proof::Text { before: value["before"]["text"].as_str().map(String::from), now: text.into() });
        }
        let media = |value: &serde_json::Value| {
            let kind = value.get("type")?.as_str()?;
            let kind = KINDS.iter().find(|known| **known == kind)?;
            Some(Media { hash: value.get("blob")?.as_str()?.parse().ok()?, kind })
        };
        let now = media(value)?;
        Some(match value.get("before").and_then(media) {
            Some(before) => Proof::Pair(before, now),
            None if now.kind == "text/html" => Proof::Scene(now.hash),
            None if now.kind.starts_with("video/") => Proof::Clip(now),
            None => Proof::Picture(now),
        })
    }
}

/// Nothing else is ever served to a person's browser from what agents made.
pub const KINDS: &[&str] = &["text/html", "image/png", "image/jpeg", "image/webp", "image/gif", "video/mp4", "video/webm"];

// --- Words ---

/// What a line begins with that names another way which was possible.
const INSTEAD: &str = "Not:";

/// What a person will notice: a title in the first line, and what else there is to say behind it.
fn title_and_say(people: &str) -> (&str, String) {
    let mut lines = people.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with(INSTEAD));
    let title = lines.next().unwrap_or_default().trim_end_matches('.');
    (title, lines.collect::<Vec<_>>().join(" "))
}

/// What a task is about. A title that the hub has made out of a long text ends in the middle, but the
/// text begins with all of it.
fn sentence(task: &Task) -> String {
    short(first_line(if task.title.ends_with('…') { &task.spec } else { &task.title }), 200)
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default().trim()
}

/// The beginning of a long sentence, up to where a thought ends, or else a whole word. Never its end
/// too: a lost "not" in between would make it say the opposite.
pub fn short(text: &str, most: usize) -> String {
    let Some((end, next)) = text.char_indices().nth(most) else { return text.into() };
    let start = &text[..end];
    let whole = if next.is_whitespace() { start } else { start.rsplit_once(char::is_whitespace).map_or(start, |(whole, _)| whole) };
    let is_end = |(at, c): &(usize, char)| ",;:.!?".contains(*c) && whole[at + 1..].chars().next().is_none_or(char::is_whitespace) && at * 2 >= end;
    let whole = whole.char_indices().rev().find(is_end).map_or(whole, |(at, _)| &whole[..=at]);
    format!("{}…", whole.trim_end_matches(|c: char| c.is_whitespace() || ",;:.".contains(c)))
}

impl Since {
    fn from(since: Millis, at: Millis) -> Since {
        let (then, hour) = (clock(since).0, clock(at).0);
        match since {
            0 => Since::Ever,
            _ if (4..12).contains(&hour) && at - since > 4 * HOUR && at - since < 16 * HOUR && !(4..18).contains(&then) => Since::Night,
            _ => Since::Away,
        }
    }
}

/// Hour and minute on this computer.
pub fn clock(at: Millis) -> (i64, i64) {
    let minutes = (at + zone(at)).div_euclid(MINUTE);
    (minutes.div_euclid(60).rem_euclid(24), minutes.rem_euclid(60))
}
