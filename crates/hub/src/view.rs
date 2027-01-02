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
            let gone = taken_back(view)?;
            let groups = recent_groups(view, &gone)?;
            let done = |(task, sum, ids): (Option<TaskId>, Sum, Vec<ChangeId>)| {
                let changes: Vec<Landed> = ids.iter().map(|id| read_landed(view, &people, *id)).collect::<Result<_>>()?;
                let title = match task.filter(|_| sum.changes > 1) {
                    Some(task) => sentence(&view.task(task)?),
                    None => changes[0].title.clone(),
                };
                Ok(Done { title, sum, changes })
            };
            let new = count_new(view, since, &gone)?;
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
            let gone = taken_back(view)?;
            let changes = count_landed(view, &gone)?;
            let last = if changes == 0 { None } else { newest_landed(view, &gone)? };
            let at_work = workers(&Faces::read(view)?)?;
            let seen = view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0);
            Ok(Glance { changes, last, seen, at_work: at_work.into_iter().map(|w| w.face).collect() })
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

/// How many non-start changes have landed and are still there.
/// Only `id = 1` is ever `ChangeKind::Start` (`Project::open_with`), so counting `changes_at` avoids scanning the table.
fn count_landed(view: &View, gone: &HashSet<ChangeId>) -> Result<usize> {
    let total: i64 = view.value("SELECT count(*) FROM changes INDEXED BY changes_at", ())?.unwrap_or(0);
    let has_start = view.value::<i64>("SELECT 1 FROM changes WHERE id = 1 AND kind = 'start'", ())?.is_some();
    let gone = gone.len() - usize::from(has_start && gone.contains(&ChangeId(1)));
    Ok((total as usize).saturating_sub(usize::from(has_start) + gone))
}

/// When the newest non-start change still on trunk landed, if any.
fn newest_landed(view: &View, gone: &HashSet<ChangeId>) -> Result<Option<Millis>> {
    let mut before = i64::MAX;
    let mut limit = if gone.is_empty() { 1_i64 } else { 16_i64 };
    loop {
        let batch: Vec<(ChangeId, Millis)> = view.rows(
            "SELECT id, at FROM changes WHERE id <= ?1 AND kind <> 'start' ORDER BY id DESC LIMIT ?2",
            (before, limit),
        )?;
        if let Some((_, at)) = batch.iter().find(|(id, _)| !gone.contains(id)) {
            return Ok(Some(*at));
        }
        let Some((last, _)) = batch.last() else { return Ok(None) };
        if batch.len() < limit as usize {
            return Ok(None);
        }
        let Some(next) = last.0.checked_sub(1) else { return Ok(None) };
        before = next;
        limit = (limit * 2).min(256);
    }
}

/// How many non-start changes still on trunk have `at > since`.
fn count_new(view: &View, since: Millis, gone: &HashSet<ChangeId>) -> Result<usize> {
    let Some(min_at) = view.value::<Option<Millis>>("SELECT min(at) FROM changes", ())?.flatten() else {
        return Ok(0);
    };
    if min_at > since {
        return count_landed(view, gone);
    }
    let Some(max_at) = view.value::<Option<Millis>>("SELECT max(at) FROM changes", ())?.flatten() else {
        return Ok(0);
    };
    if max_at <= since {
        return Ok(0);
    }
    let at_count = view.value::<i64>("SELECT count(*) FROM changes INDEXED BY changes_at WHERE at > ?1", (since,))?.unwrap_or(0) as usize;
    if gone.is_empty() {
        let start_new = view.value::<i64>("SELECT 1 FROM changes WHERE id = 1 AND kind = 'start' AND at > ?1", (since,))?.is_some();
        return Ok(at_count.saturating_sub(usize::from(start_new)));
    }
    if at_count <= gone.len() {
        let ids: Vec<ChangeId> = view.column("SELECT id FROM changes INDEXED BY changes_at WHERE at > ?1 AND kind <> 'start'", (since,))?;
        return Ok(ids.iter().filter(|id| !gone.contains(id)).count());
    }
    let start_new = view.value::<i64>("SELECT 1 FROM changes WHERE id = 1 AND kind = 'start' AND at > ?1", (since,))?.is_some();
    let mut gone_new = 0;
    for id in gone {
        if view.value::<i64>("SELECT 1 FROM changes WHERE id = ?1 AND kind <> 'start' AND at > ?2", (id, since))?.is_some() {
            gone_new += 1;
        }
    }
    Ok(at_count.saturating_sub(usize::from(start_new) + gone_new))
}

/// The newest `LOOKED_AT` groups (each distinct task once, or an untasked change), with exact sums
/// across all non-start changes still on trunk and up to `LOOKED_AT` newest change ids per group.
fn recent_groups(view: &View, gone: &HashSet<ChangeId>) -> Result<Vec<(Option<TaskId>, Sum, Vec<ChangeId>)>> {
    let mut groups: Vec<(Option<TaskId>, Sum, Vec<ChangeId>)> = vec![];
    let mut of: HashMap<TaskId, usize> = HashMap::new();
    let mut before = i64::MAX;
    let mut limit = 64_i64;
    let mut older_than: Option<ChangeId> = None;

    loop {
        let batch: Vec<(ChangeId, Option<TaskId>, i64, i64)> = view.rows(
            "SELECT id, task, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE id <= ?1 AND kind <> 'start' ORDER BY id DESC LIMIT ?2",
            (before, limit),
        )?;
        let full = batch.len() == limit as usize;
        for &(id, task, added, removed) in &batch {
            if gone.contains(&id) {
                continue;
            }
            let at = match task {
                Some(t) => match of.get(&t).copied() {
                    Some(at) => Some(at),
                    None if groups.len() < LOOKED_AT => {
                        let at = groups.len();
                        of.insert(t, at);
                        groups.push((Some(t), Sum::default(), vec![]));
                        Some(at)
                    }
                    None => None,
                },
                None if groups.len() < LOOKED_AT => {
                    let at = groups.len();
                    groups.push((None, Sum::default(), vec![]));
                    Some(at)
                }
                None => None,
            };
            if let Some(at) = at {
                let (_, sum, ids) = &mut groups[at];
                *sum = Sum { changes: sum.changes + 1, added: sum.added + added, removed: sum.removed + removed };
                if ids.len() < LOOKED_AT {
                    ids.push(id);
                }
            }
        }
        let Some(&(last, ..)) = batch.last() else { break };
        if !full {
            break;
        }
        if groups.len() == LOOKED_AT {
            older_than = Some(last);
            break;
        }
        let Some(next) = last.0.checked_sub(1) else { break };
        before = next;
        limit = (limit * 2).min(4096);
    }

    if let Some(cursor) = older_than {
        for (task, sum, ids) in &mut groups {
            let Some(task) = *task else { continue };
            for (id, added, removed) in view.rows::<(ChangeId, i64, i64)>(
                "SELECT id, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE task = ?1 AND id < ?2 AND kind <> 'start' ORDER BY id DESC",
                (task, cursor),
            )? {
                if !gone.contains(&id) {
                    *sum = Sum { changes: sum.changes + 1, added: sum.added + added, removed: sum.removed + removed };
                    if ids.len() < LOOKED_AT {
                        ids.push(id);
                    }
                }
            }
        }
    }

    Ok(groups)
}

/// Some changes as people know them.
pub fn known(view: &View, changes: &[Change]) -> Result<Vec<Landed>> {
    let people = Faces::read(view)?;
    Ok(changes.iter().map(|c| change(&people, c)).collect())
}

pub(crate) fn change(people: &Faces, c: &Change) -> Landed {
    landed_row(people, c.id, c.at, &c.agent, &c.people, &c.summary, &c.detail)
}

fn landed_row(people: &Faces, id: ChangeId, at: Millis, agent: &str, words: &str, summary: &str, detail: &Map<String, Value>) -> Landed {
    // Old ones have a sentence of their own for people.
    let (title, say) = title_and_say(if words.is_empty() { summary } else { words });
    Landed {
        id,
        at,
        title: title.into(),
        say,
        who: people.author(agent, detail, Mood::Landed),
        proof: detail.get("proof").and_then(|all| all.as_array()?.iter().filter(|p| proof::is_for_people(p)).find_map(Proof::read)),
    }
}

/// One landed change, reading only the columns shown in a list.
fn read_landed(view: &View, people: &Faces, id: ChangeId) -> Result<Landed> {
    let found = view.row::<(ChangeId, Millis, String, String, String, String)>(
        "SELECT id, at, agent, people, summary, detail FROM changes WHERE id = ?1",
        (id,),
    )?;
    let (id, at, agent, words, summary, raw_detail) =
        found.ok_or_else(|| knujia_core::err!("not_found", "There is no {id} in this project.").status(404))?;
    if raw_detail == "{}" {
        let (title, say) = title_and_say(if words.is_empty() { &summary } else { &words });
        return Ok(Landed { id, at, title: title.into(), say, who: people.face(&agent, Mood::Landed), proof: None });
    }
    let detail: Map<String, Value> = serde_json::from_str(&raw_detail)?;
    Ok(landed_row(people, id, at, &agent, &words, &summary, &detail))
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

#[cfg(test)]
mod tests {
    use super::pace::{Pace, Square};
    use super::*;
    use knujia_core::objects::EMPTY_TREE;
    use std::time::{Duration, Instant};

    const DAY: Millis = 24 * HOUR;
    const BUSY: usize = 10;

    /// Reference `landed` scan (the original full-table implementation) for differential testing.
    fn ref_landed(view: &View) -> Result<Vec<(ChangeId, Millis, Option<TaskId>, i64, i64)>> {
        let gone = taken_back(view)?;
        let mut all = view.rows::<(ChangeId, Millis, Option<TaskId>, i64, i64)>(
            "SELECT id, at, task, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE kind <> 'start' ORDER BY id DESC",
            (),
        )?;
        all.retain(|(id, ..)| !gone.contains(id));
        Ok(all)
    }

    fn ref_glance(project: &Project) -> Result<Glance> {
        project.read(|view| {
            let (all, at_work) = (ref_landed(view)?, workers(&Faces::read(view)?)?);
            let seen = view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0);
            Ok(Glance { changes: all.len(), last: all.first().map(|(_, at, ..)| *at), seen, at_work: at_work.into_iter().map(|w| w.face).collect() })
        })
    }

    fn ref_pace(project: &Project, now: Millis, zone: Millis) -> Result<Pace> {
        project.read(|view| {
            let all = ref_landed(view)?;
            let since = |each: Millis, columns: i64| ((now + zone).div_euclid(each) - columns + 1) * each;
            let is_busy = all.iter().filter(|(_, at, ..)| at + zone >= since(HOUR, 24)).count() >= BUSY;
            let days = all.iter().map(|(_, at, ..)| (now + zone).div_euclid(DAY) - (at + zone).div_euclid(DAY) + 1).max().unwrap_or(0);
            let (each, columns) = if is_busy { (HOUR, 24) } else { (DAY, days.clamp(7, 30)) };
            let begins = since(each, columns);
            let here: HashSet<ChangeId> = all.iter().filter(|(_, at, ..)| (begins..=now + zone).contains(&(at + zone))).map(|(id, ..)| *id).collect();
            let people = Faces::read(view)?;
            let mut pace = Pace { each, begins, columns: vec![vec![]; columns as usize], lines: (0, 0) };
            let first = here.iter().min().copied().unwrap_or(ChangeId(i64::MAX));
            let sql = "SELECT id, at, agent, people, summary, ifnull(added, 0), ifnull(removed, 0), detail FROM changes WHERE id >= ?1 ORDER BY id";
            for (id, at, agent, words, summary, added, removed, Json(detail)) in view.rows::<(ChangeId, Millis, String, String, String, i64, i64, Json<Map<String, Value>>)>(sql, (first,))? {
                if here.contains(&id) {
                    let title = title_and_say(if words.is_empty() { &summary } else { &words }).0.into();
                    pace.lines = (pace.lines.0 + added, pace.lines.1 + removed);
                    let n = people.author(&agent, &detail, Mood::Landed).n;
                    pace.columns[((at + zone - begins) / each) as usize].push(Square { id, title, agent, n, at, added, removed });
                }
            }
            for column in &mut pace.columns {
                column.sort_by(|a, b| (a.n, &a.agent).cmp(&(b.n, &b.agent)));
            }
            Ok(pace)
        })
    }

    fn ref_today(project: &Project, since: Millis) -> Result<Today> {
        project.read(|view| {
            let people = Faces::read(view)?;
            let all = ref_landed(view)?;
            let mut groups: Vec<(Option<TaskId>, Sum, Vec<ChangeId>)> = vec![];
            let mut of: HashMap<TaskId, Option<usize>> = HashMap::new();
            for (id, _, task, added, removed) in &all {
                let has_room = groups.len() < LOOKED_AT;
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

    fn landed_key(l: &Landed) -> (ChangeId, Millis, &str, &str, &Face, &Option<Proof>) {
        (l.id, l.at, &l.title, &l.say, &l.who, &l.proof)
    }

    fn assert_glance_matches(project: &Project, label: &str) {
        let got = project.glance().unwrap();
        let want = ref_glance(project).unwrap();
        assert_eq!((got.changes, got.last, got.seen, &got.at_work), (want.changes, want.last, want.seen, &want.at_work), "glance mismatch: {label}");
    }

    fn assert_pace_matches(project: &Project, at_now: Millis, tz: Millis, label: &str) {
        let got = project.pace(at_now, tz).unwrap();
        let want = ref_pace(project, at_now, tz).unwrap();
        assert_eq!(got, want, "pace mismatch ({label}, now={at_now}, zone={tz})");
    }

    fn assert_today_matches(project: &Project, since: Millis, label: &str) {
        let got = project.today(since).unwrap();
        let want = ref_today(project, since).unwrap();
        assert_eq!(got.new, want.new, "today.new mismatch ({label}, since={since})");
        if since == 0 {
            assert_eq!(got.since, Since::Ever, "today.since mismatch ({label})");
        }
        assert_eq!(got.done.len(), want.done.len(), "today.done.len mismatch ({label}, since={since})");
        for (i, (g, w)) in got.done.iter().zip(&want.done).enumerate() {
            assert_eq!((&g.title, g.sum), (&w.title, w.sum), "today.done[{i}] header mismatch ({label})");
            let g_changes: Vec<_> = g.changes.iter().map(landed_key).collect();
            let w_changes: Vec<_> = w.changes.iter().map(landed_key).collect();
            assert_eq!(g_changes, w_changes, "today.done[{i}].changes mismatch ({label})");
        }
        let g_wait: Vec<_> = got.waiting.iter().map(|t| (&t.title, &t.who, t.at)).collect();
        let w_wait: Vec<_> = want.waiting.iter().map(|t| (&t.title, &t.who, t.at)).collect();
        assert_eq!(g_wait, w_wait, "today.waiting mismatch ({label})");
    }

    fn open_project() -> (tempfile::TempDir, std::sync::Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        (dir, project)
    }

    fn add_agent(project: &Project, name: &str, person: bool, seen: Millis) {
        project
            .write(|tx| {
                tx.run(
                    "INSERT INTO agents (name, person, model, session, at, seen, owner) VALUES (?1, ?2, '', 's', ?3, ?3, ?4)",
                    (name, person, seen, if person { name } else { "pat" }),
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn add_task(project: &Project, title: &str, spec: &str, state: &str, at: Millis) -> TaskId {
        project
            .write(|tx| {
                let id = tx.insert(
                    "INSERT INTO tasks (title, spec, priority, state, made_by, result, at, updated) VALUES (?1, ?2, 1, ?3, 'pat', '', ?4, ?4)",
                    (title, spec, state, at),
                )?;
                Ok(TaskId(id))
            })
            .unwrap()
    }

    fn add_workspace(project: &Project, agent: &str) -> WorkspaceId {
        project
            .write(|tx| {
                let id = tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (?1, 'closed', 1, ?2, ?2, '', '[]', 1, 1)",
                    (agent, *EMPTY_TREE),
                )?;
                Ok(WorkspaceId(id))
            })
            .unwrap()
    }

    fn insert_change(
        project: &Project,
        id: Option<i64>,
        kind: &str,
        agent: &str,
        task: Option<TaskId>,
        summary: &str,
        people: &str,
        at: Millis,
        added: Option<i64>,
        removed: Option<i64>,
    ) -> ChangeId {
        project
            .write(|tx| {
                let next_id = match id {
                    Some(id) => id,
                    None => tx.value::<Option<i64>>("SELECT max(id) FROM changes", ())?.flatten().unwrap_or(0) + 1,
                };
                let hash = Hash::of(&next_id.to_le_bytes());
                tx.run(
                    "INSERT INTO changes (id, hash, tree, kind, agent, model, task, submission, summary, why, ruled_out, people, detail, at, added, removed)
                     VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, NULL, ?7, '', '', ?8, '{}', ?9, ?10, ?11)",
                    rusqlite::params![next_id, hash, *EMPTY_TREE, kind, agent, task, summary, people, at, added, removed],
                )?;
                Ok(ChangeId(next_id))
            })
            .unwrap()
    }

    fn add_undo(project: &Project, ws: WorkspaceId, agent: &str, undoes: ChangeId, at: Millis) -> ChangeId {
        let undo_change = insert_change(project, None, "undo", agent, None, &format!("Undo {undoes}"), "", at, Some(0), Some(0));
        project
            .write(|tx| {
                let sub = tx.insert(
                    "INSERT INTO submissions (workspace, agent, model, undoes, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, change, at, updated)
                     VALUES (?1, ?2, '', ?3, ?4, 1, ?4, ?4, 'Undo', '', '', '[]', 0, 'landed', '{}', ?5, ?6, ?6)",
                    rusqlite::params![ws, agent, undoes, *EMPTY_TREE, undo_change, at],
                )?;
                tx.run("UPDATE changes SET submission = ?1 WHERE id = ?2", (sub, undo_change))?;
                Ok(())
            })
            .unwrap();
        undo_change
    }

    #[test]
    fn query_plans_for_glance_pace_and_today_use_indexes() {
        let (_dir, project) = open_project();
        let plan = |sql: &str| -> String {
            let rows: Vec<(i64, i64, i64, String)> = project.read(|view| view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), ())).unwrap();
            rows.into_iter().map(|(.., detail)| detail).collect::<Vec<_>>().join(" | ")
        };

        let taken_back_plan = plan("SELECT change, undoes FROM submissions WHERE undoes IS NOT NULL AND change IS NOT NULL ORDER BY change DESC");
        assert!(taken_back_plan.contains("submissions_undoes"), "taken_back_plan: {taken_back_plan}");

        let count_plan = plan("SELECT count(*) FROM changes INDEXED BY changes_at");
        assert!(count_plan.contains("COVERING INDEX changes_at"), "count_plan: {count_plan}");

        let newest_plan = plan("SELECT id, at FROM changes WHERE id <= 100 AND kind <> 'start' ORDER BY id DESC LIMIT 16");
        assert!(newest_plan.contains("SEARCH changes USING INTEGER PRIMARY KEY") && !newest_plan.contains("TEMP B-TREE"), "newest_plan: {newest_plan}");

        let busy_plan = plan("SELECT id, at FROM changes INDEXED BY changes_at WHERE at >= 100 AND kind <> 'start' ORDER BY at, id LIMIT 10");
        assert!(busy_plan.contains("SEARCH changes USING INDEX changes_at") && !busy_plan.contains("TEMP B-TREE"), "busy_plan: {busy_plan}");

        let busy_next_plan = plan("SELECT id, at FROM changes INDEXED BY changes_at WHERE (at, id) > (100, 5) AND kind <> 'start' ORDER BY at, id LIMIT 32");
        assert!(busy_next_plan.contains("SEARCH changes USING INDEX changes_at") && !busy_next_plan.contains("TEMP B-TREE"), "busy_next_plan: {busy_next_plan}");

        let earliest_plan = plan("SELECT id, at FROM changes INDEXED BY changes_at WHERE kind <> 'start' ORDER BY at, id LIMIT 1");
        assert!(earliest_plan.contains("USING INDEX changes_at") && !earliest_plan.contains("TEMP B-TREE"), "earliest_plan: {earliest_plan}");

        let window_plan = plan("SELECT id, at, agent, people, summary, ifnull(added, 0), ifnull(removed, 0), detail FROM changes INDEXED BY changes_at WHERE at BETWEEN 100 AND 200 AND kind <> 'start'");
        assert!(window_plan.contains("SEARCH changes USING INDEX changes_at") && !window_plan.contains("TEMP B-TREE"), "window_plan: {window_plan}");

        let page_plan = plan("SELECT id, task, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE id <= 100 AND kind <> 'start' ORDER BY id DESC LIMIT 64");
        assert!(page_plan.contains("SEARCH changes USING INTEGER PRIMARY KEY") && !page_plan.contains("TEMP B-TREE"), "page_plan: {page_plan}");

        let task_plan = plan("SELECT id, ifnull(added, 0), ifnull(removed, 0) FROM changes WHERE task = 1 AND id < 100 AND kind <> 'start' ORDER BY id DESC");
        assert!(task_plan.contains("SEARCH changes USING INDEX changes_task") && !task_plan.contains("TEMP B-TREE"), "task_plan: {task_plan}");

        let min_at_plan = plan("SELECT min(at) FROM changes");
        assert!(min_at_plan.contains("SEARCH changes USING COVERING INDEX changes_at"), "min_at_plan: {min_at_plan}");

        let max_at_plan = plan("SELECT max(at) FROM changes");
        assert!(max_at_plan.contains("SEARCH changes USING COVERING INDEX changes_at"), "max_at_plan: {max_at_plan}");

        let new_count_plan = plan("SELECT count(*) FROM changes INDEXED BY changes_at WHERE at > 100");
        assert!(new_count_plan.contains("SEARCH changes USING COVERING INDEX changes_at"), "new_count_plan: {new_count_plan}");

        let new_ids_plan = plan("SELECT id FROM changes INDEXED BY changes_at WHERE at > 100 AND kind <> 'start'");
        assert!(new_ids_plan.contains("SEARCH changes USING INDEX changes_at"), "new_ids_plan: {new_ids_plan}");
    }

    #[test]
    fn tied_timestamps_across_chunks_and_no_start_row_match_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        let ws = add_workspace(&project, "ann");
        let base = 1_750_000_000_000_i64;

        // 45 changes with the EXACT SAME `at` timestamp; undo the first 35 so `by_at` crosses a chunk boundary on tied `at`.
        let mut ids = vec![];
        for i in 0..45_i64 {
            ids.push(insert_change(&project, None, "land", "ann", None, &format!("Same time {i}"), "", base, Some(1), Some(0)));
        }
        for id in &ids[..35] {
            add_undo(&project, ws, "ann", *id, base);
        }
        assert_glance_matches(&project, "tied at across chunks");
        assert_pace_matches(&project, base, 0, "tied at across chunks (10 live = BUSY)");
        // Undo one more so only 9 remain live -> drops to daily mode across tied `at`.
        add_undo(&project, ws, "ann", ids[35], base);
        assert_pace_matches(&project, base, 0, "tied at across chunks (9 live = quiet)");
        assert_today_matches(&project, base - 1, "tied at since=base-1");
        assert_today_matches(&project, base, "tied at since=base");

        // Convert `id = 1` from `'start'` to `'land'` (no Start row in table).
        project.write(|tx| tx.run("UPDATE changes SET kind = 'land', agent = 'ann', at = ?1 WHERE id = 1", (base - DAY,))).unwrap();
        // Exercise non-empty JSON `detail` (Git `origin`, `proof`, and whitespace-padded `{ }`).
        project
            .write(|tx| {
                tx.run(r#"UPDATE changes SET detail = '{"origin":{"commit":"abc"}}' WHERE id = ?1"#, (ids[44],))?;
                tx.run(r#"UPDATE changes SET detail = '{"proof":[{"kind":"number","text":"2 ms"}]}' WHERE id = ?1"#, (ids[43],))?;
                tx.run(r#"UPDATE changes SET detail = '{ }' WHERE id = ?1"#, (ids[42],))?;
                Ok(())
            })
            .unwrap();
        assert_glance_matches(&project, "no start row");
        assert_pace_matches(&project, base, 0, "no start row");
        assert_today_matches(&project, 0, "no start row since=0");
        assert_today_matches(&project, base - 2 * DAY, "no start row since=-2d");
        assert_today_matches(&project, base - HOUR, "no start row since=-1h");
    }

    #[test]
    fn empty_and_start_only_projects_match_reference() {
        let (_dir, project) = open_project();
        let t = 1_750_000_000_000_i64;
        // Start-only project (id = 1, kind = 'start').
        assert_glance_matches(&project, "start-only");
        assert_pace_matches(&project, t, 0, "start-only");
        assert_pace_matches(&project, t, 2 * HOUR, "start-only +2h");
        assert_today_matches(&project, 0, "start-only since=0");
        assert_today_matches(&project, t, "start-only since=t");

        // Truly empty `changes` table (no Start row at all).
        project.write(|tx| tx.run("DELETE FROM changes", ())).unwrap();
        assert_glance_matches(&project, "empty");
        assert_pace_matches(&project, t, 0, "empty");
        assert_today_matches(&project, 0, "empty since=0");
        assert_today_matches(&project, t, "empty since=t");
    }

    #[test]
    fn all_undone_and_undo_of_undo_chains_match_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        let ws = add_workspace(&project, "ann");
        let base = 1_750_000_000_000_i64;
        let t1 = add_task(&project, "Task one", "", "done", base);

        // Create 20 changes and undo ALL of them (>16 consecutive undone rows at tail).
        let mut ids = vec![];
        for i in 0..20_i64 {
            ids.push(insert_change(&project, None, "land", "ann", Some(t1), &format!("Work {i}"), "", base - (30 - i) * HOUR, Some(5), Some(1)));
        }
        let mut undos = vec![];
        for (i, id) in ids.iter().enumerate() {
            undos.push(add_undo(&project, ws, "ann", *id, base - (10 - i as i64 / 2) * MINUTE));
        }
        assert_glance_matches(&project, "all 20 undone");
        assert_pace_matches(&project, base, 0, "all 20 undone");
        assert_today_matches(&project, 0, "all 20 undone since=0");
        assert_today_matches(&project, base - HOUR, "all 20 undone recent");

        // Undo-of-undo re-instates ids[0].
        let bring_back = add_undo(&project, ws, "ann", undos[0], base - 2 * MINUTE);
        assert_glance_matches(&project, "undo of undo brings back ids[0]");
        assert_pace_matches(&project, base, 0, "undo of undo brings back ids[0]");
        assert_today_matches(&project, 0, "undo of undo since=0");
        assert_today_matches(&project, base - 25 * HOUR, "undo of undo mid");

        // Triple undo takes ids[0] away again.
        add_undo(&project, ws, "ann", bring_back, base - MINUTE);
        assert_glance_matches(&project, "triple undo");
        assert_pace_matches(&project, base, 0, "triple undo");
        assert_today_matches(&project, 0, "triple undo since=0");
    }

    #[test]
    fn multi_change_tasks_spanning_past_page_boundary_match_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        add_agent(&project, "bob", false, 200);
        let ws = add_workspace(&project, "ann");
        let base = 1_750_000_000_000_i64;
        let long_task = add_task(&project, "Long task…", "Long task full title\nDetails.", "done", base - 100 * HOUR);
        let single_remaining = add_task(&project, "Should not show task title", "", "done", base - 90 * HOUR);
        let hidden_task = add_task(&project, "Hidden task", "", "done", base - 80 * HOUR);

        // 24 old changes for `long_task`, including NULL added/removed and 2 undone ones.
        let mut old_long = vec![];
        for i in 0..24_i64 {
            let added = if i % 5 == 0 { None } else { Some(10 + i) };
            let removed = if i % 7 == 0 { None } else { Some(i) };
            old_long.push(insert_change(&project, None, "land", "ann", Some(long_task), &format!("Long old {i}"), "", base - (200 - i) * HOUR, added, removed));
        }
        add_undo(&project, ws, "ann", old_long[3], base - 170 * HOUR);
        add_undo(&project, ws, "ann", old_long[19], base - 169 * HOUR);

        // `hidden_task` has an old live change, plus a newer change later that gets undone.
        insert_change(&project, None, "land", "bob", Some(hidden_task), "Hidden old", "", base - 160 * HOUR, Some(7), Some(2));
        // `single_remaining` has 2 changes, one of which will be undone -> title must be the change title.
        let sr1 = insert_change(&project, None, "land", "ann", Some(single_remaining), "Lone survivor title", "", base - 150 * HOUR, Some(3), Some(1));

        // Fill >80 intervening changes (spanning past the 64-row pagination chunk) across distinct tasks/untasked.
        for i in 0..85_i64 {
            let task = if i % 3 == 0 { Some(add_task(&project, &format!("Mid task {i}"), "", "done", base - (140 - i) * HOUR)) } else { None };
            insert_change(&project, None, "land", if i % 2 == 0 { "ann" } else { "bob" }, task, &format!("Filler {i}"), "", base - (140 - i) * HOUR, Some(2), Some(1));
        }

        // Bring `long_task` and `single_remaining` into the top 20.
        insert_change(&project, None, "land", "ann", Some(long_task), "Long newest 1", "", base - 3 * HOUR, Some(50), Some(5));
        insert_change(&project, None, "land", "bob", Some(long_task), "Long newest 2", "", base - 2 * HOUR, Some(60), Some(6));
        let sr2 = insert_change(&project, None, "land", "ann", Some(single_remaining), "Undone second", "", base - 90 * MINUTE, Some(99), Some(99));
        add_undo(&project, ws, "ann", sr2, base - 80 * MINUTE);
        // `hidden_task` gets a change at the top that is undone -> must NOT sneak into top 20!
        let hidden_new = insert_change(&project, None, "land", "bob", Some(hidden_task), "Hidden newest", "", base - 70 * MINUTE, Some(1), Some(1));
        add_undo(&project, ws, "bob", hidden_new, base - 60 * MINUTE);
        // Touch `sr1`? No, sr1 stays older than 85 fillers, so `single_remaining` isn't in top 20 — also test one in top 20!
        let top_single = add_task(&project, "Top single task", "", "done", base - 50 * MINUTE);
        insert_change(&project, None, "land", "ann", Some(top_single), "Keep this change title", "", base - 40 * MINUTE, Some(4), Some(2));
        let top_single_undone = insert_change(&project, None, "land", "ann", Some(top_single), "Gone change", "", base - 30 * MINUTE, Some(4), Some(2));
        add_undo(&project, ws, "ann", top_single_undone, base - 20 * MINUTE);
        let _ = sr1;

        assert_glance_matches(&project, "multi-change past 64");
        assert_pace_matches(&project, base, 0, "multi-change past 64");
        assert_today_matches(&project, 0, "multi-change past 64 since=0");
        assert_today_matches(&project, base - 100 * HOUR, "multi-change past 64 since=-100h");
        assert_today_matches(&project, base - 2 * HOUR, "multi-change past 64 since=-2h");
        assert_today_matches(&project, base + HOUR, "multi-change past 64 since=+1h");
    }

    #[test]
    fn single_task_with_over_hundred_changes_matches_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        let base = 1_750_000_000_000_i64;
        let t1 = add_task(&project, "Mega task", "", "done", base - 200 * HOUR);
        for i in 0..140_i64 {
            insert_change(&project, None, "land", "ann", Some(t1), &format!("Step {i}"), "", base - (140 - i) * MINUTE, Some(i), Some(1));
        }
        assert_glance_matches(&project, "140 changes one task");
        assert_today_matches(&project, 0, "140 changes one task since=0");
        assert_today_matches(&project, base - 30 * MINUTE, "140 changes one task recent");
    }

    #[test]
    fn pace_boundaries_timezones_future_and_out_of_order_timestamps_match_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        add_agent(&project, "bob", false, 200);
        let ws = add_workspace(&project, "ann");
        // 10:30 UTC
        let base = 20_000 * DAY + 10 * HOUR + 30 * MINUTE;
        let tz = 5 * HOUR + 30 * MINUTE;
        let since_24h = ((base + tz).div_euclid(HOUR) - 24 + 1) * HOUR;

        // 1 change right BEFORE the 24h cutoff (must not count toward BUSY), plus an old change 12 days ago.
        insert_change(&project, None, "land", "ann", None, "Old 12d", "", base - 12 * DAY, Some(10), Some(3));
        insert_change(&project, None, "land", "ann", None, "Just before 24h", "", since_24h - tz - 1, Some(1), Some(1));

        // Put 8 changes inside the 24h window (including exact lower boundary and exact `now`), plus 1 future change `at > now`.
        // Total with `at + zone >= since(HOUR, 24)` is 9 (< BUSY = 10 -> daily mode!).
        insert_change(&project, None, "land", "ann", None, "Exact 24h start", "", since_24h - tz, Some(2), Some(0));
        for i in 1..=6_i64 {
            // Deliberately out-of-order timestamps!
            let at = base - ((7 - i) % 3) * HOUR - i * MINUTE;
            insert_change(&project, None, "land", if i % 2 == 0 { "ann" } else { "bob" }, None, &format!("Recent {i}"), "", at, Some(i), Some(1));
        }
        insert_change(&project, None, "land", "bob", None, "Exact now", "", base, Some(4), Some(2));
        insert_change(&project, None, "land", "ann", None, "Future +1ms", "", base + 1, Some(99), Some(99));

        for offset in [0, tz, -8 * HOUR, 2 * HOUR] {
            assert_pace_matches(&project, base, offset, "9 changes (just below BUSY)");
        }
        assert_glance_matches(&project, "out-of-order timestamps");

        // Add a 10th change (exact BUSY boundary -> switches to 24h hourly mode!).
        let tenth = insert_change(&project, None, "land", "ann", None, "Tenth pushes to BUSY", "", base - 2 * HOUR, Some(7), Some(1));
        for offset in [0, tz, -8 * HOUR, 2 * HOUR] {
            assert_pace_matches(&project, base, offset, "10 changes (exact BUSY)");
        }

        // Undo the 10th change -> back to 9 non-gone changes (daily mode again!).
        // Note the undo change itself is at `base - HOUR`, which is also in `gone`!
        add_undo(&project, ws, "ann", tenth, base - HOUR);
        for offset in [0, tz, -8 * HOUR, 2 * HOUR] {
            assert_pace_matches(&project, base, offset, "10th undone (back below BUSY)");
        }

        // Put an even older change (40 days ago) -> clamps to 30 days, then undo it -> drops back to 13 days!
        let ancient = insert_change(&project, None, "land", "bob", None, "Ancient 40d", "", base - 40 * DAY, Some(1), Some(0));
        assert_pace_matches(&project, base, tz, "ancient 40d clamps to 30");
        add_undo(&project, ws, "bob", ancient, base - 39 * DAY);
        assert_pace_matches(&project, base, tz, "ancient 40d undone drops back to 13");
    }

    #[test]
    fn gaps_in_change_ids_and_since_edge_cases_match_reference() {
        let (_dir, project) = open_project();
        add_agent(&project, "ann", false, 100);
        let ws = add_workspace(&project, "ann");
        let base = 1_750_000_000_000_i64;
        // Set Start change at `base - 1000` so we can test `since == start.at` and `since < start.at` too.
        project.write(|tx| tx.run("UPDATE changes SET at = ?1 WHERE id = 1", (base - 1000,))).unwrap();

        insert_change(&project, Some(2), "land", "ann", None, "Two", "", base - 500, Some(1), Some(0));
        // Deliberate gap from 3..=1000 (just like `a_history_of_very_many_changes_is_there_at_once`).
        let mut last = ChangeId(2);
        for i in 1..=50_i64 {
            last = insert_change(&project, Some(1000 + i), "land", "ann", None, &format!("Gap {i}"), "", base + i * 100, Some(2), Some(1));
        }
        add_undo(&project, ws, "ann", last, base + 6000);

        assert_glance_matches(&project, "id gaps");
        for since in [0, base - 2000, base - 1000, base - 500, base, base + 2500, base + 5000, base + 6000, base + 100_000] {
            assert_today_matches(&project, since, "id gaps");
        }
    }

    #[test]
    fn randomized_histories_match_reference() {
        for seed in 1..=20_u64 {
            let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = || -> u64 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };

            let (_dir, project) = open_project();
            let agents = ["ann", "bob", "cam", "pat"];
            for (i, &a) in agents.iter().enumerate() {
                add_agent(&project, a, a == "pat", 1000 + i as Millis);
            }
            let ws = add_workspace(&project, "ann");
            let base = 1_750_000_000_000_i64;
            let tasks: Vec<TaskId> = (0..12).map(|i| add_task(&project, &format!("Task {i}"), "", if i < 2 { "open" } else { "done" }, base - i * HOUR)).collect();
            let mut created = vec![];

            let n = 1 + (next() % 180) as usize;
            for _ in 0..n {
                let agent = agents[(next() % agents.len() as u64) as usize];
                let jitter = (next() % (45 * DAY as u64)) as i64 - (2 * HOUR);
                let at = base - jitter;
                if !created.is_empty() && next() % 6 == 0 {
                    let target = created[(next() % created.len() as u64) as usize];
                    let undo_id = add_undo(&project, ws, agent, target, at);
                    created.push(undo_id);
                } else {
                    let task = if next() % 3 == 0 { None } else { Some(tasks[(next() % tasks.len() as u64) as usize]) };
                    let added = if next() % 8 == 0 { None } else { Some((next() % 200) as i64) };
                    let removed = if next() % 8 == 0 { None } else { Some((next() % 100) as i64) };
                    let id = insert_change(&project, None, "land", agent, task, &format!("Change {}", created.len()), "", at, added, removed);
                    created.push(id);
                }
            }

            let label = format!("seed {seed}");
            assert_glance_matches(&project, &label);
            for tz in [0, 2 * HOUR, -7 * HOUR] {
                assert_pace_matches(&project, base, tz, &label);
            }
            for since in [0, base - 40 * DAY, base - 10 * DAY, base - HOUR, base + 3 * HOUR] {
                assert_today_matches(&project, since, &label);
            }
        }
    }

    fn seed_large_project(total_changes: i64) -> (tempfile::TempDir, std::sync::Arc<Project>, Millis, Millis) {
        let (dir, project) = open_project();
        let now_busy = 1_750_000_000_000_i64;
        // Shifted 18 hours forward so only the newest 5 changes fall inside the last 24h -> quiet 30d mode.
        let now_quiet = now_busy + 18 * HOUR;

        project
            .write(|tx| {
                for i in 0..10_i64 {
                    tx.run(
                        "INSERT INTO agents (name, person, model, session, at, seen, owner) VALUES (?1, 0, 'm', 's', ?2, ?3, 'pat')",
                        (format!("agent-{i}"), now_busy - 90 * DAY, now_busy - i * MINUTE),
                    )?;
                }
                tx.run(
                    "INSERT INTO agents (name, person, model, session, at, seen, owner) VALUES ('pat', 1, '', 'p', ?1, ?2, 'pat')",
                    (now_busy - 90 * DAY, now_busy),
                )?;
                let ws = tx.insert(
                    "INSERT INTO workspaces (agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES ('agent-0', 'closed', 1, ?1, ?1, '', '[]', ?2, ?2)",
                    (*EMPTY_TREE, now_busy - 90 * DAY),
                )?;
                for i in 1..=500_i64 {
                    let state = if i > 495 { "open" } else { "done" };
                    tx.run(
                        "INSERT INTO tasks (id, title, spec, priority, state, made_by, result, at, updated) VALUES (?1, ?2, '', 1, ?3, 'pat', '', ?4, ?4)",
                        (i, format!("Task number {i}"), state, now_busy - (500 - i) * HOUR),
                    )?;
                }
                tx.run("UPDATE changes SET at = ?1 WHERE id = 1", (now_busy - 401 * DAY,))?;

                let insert_change_sql = "INSERT INTO changes (id, hash, tree, kind, agent, model, task, submission, summary, why, ruled_out, people, detail, at, added, removed)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'm', ?6, NULL, ?7, ?8, '', '', '{}', ?9, ?10, ?11)";
                let insert_sub_sql = "INSERT INTO submissions (workspace, agent, model, undoes, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, change, at, updated)
                     VALUES (?1, ?2, 'm', ?3, ?4, 1, ?4, ?4, 'Undo', '', '', '[]', 0, 'landed', '{}', ?5, ?6, ?6)";

                let recent_24h = 25_i64;
                let recent_30d = 175_i64;
                let old_count = (total_changes - recent_24h - recent_30d).max(0);
                let mut undoes_to_record: Vec<(i64, i64, Millis)> = vec![];

                for i in 0..total_changes {
                    let id = i + 2;
                    let at = if i < old_count {
                        let span = 370 * DAY;
                        now_busy - 400 * DAY + (i * span) / old_count.max(1)
                    } else if i < old_count + recent_30d {
                        let j = i - old_count;
                        now_busy - 29 * DAY + (j * 27 * DAY) / recent_30d.max(1)
                    } else if i < total_changes - 5 {
                        let j = i - (old_count + recent_30d);
                        now_busy - 22 * HOUR + j * 30 * MINUTE
                    } else {
                        let j = i - (total_changes - 5);
                        now_busy - 45 * MINUTE + j * 8 * MINUTE
                    };
                    // Every 1000th row (and 2 recent rows) is an undo of an earlier row, plus 1 undo-of-undo.
                    let (kind, undo_target) = if i > 10 && (i % 1000 == 500 || i == total_changes - 8 || i == total_changes - 3) {
                        ("undo", Some(id - 5))
                    } else if i == total_changes - 2 {
                        // Undo of the undo at `total_changes - 3`.
                        ("undo", Some(id - 1))
                    } else {
                        ("land", None)
                    };
                    let task: Option<i64> = if undo_target.is_some() || i % 10 < 3 {
                        None
                    } else if i >= total_changes - 20 {
                        // Mix recent long-lived tasks (which also appeared thousands of changes ago) and fresh tasks.
                        Some(480 + (i % 15))
                    } else if i % 200 == 0 {
                        Some(480 + ((i / 200) % 15))
                    } else {
                        Some(1 + (i % 480))
                    };
                    let agent = format!("agent-{}", i % 10);
                    let hash = Hash::of(&id.to_le_bytes());
                    let summary = format!("Change {id} improves module {} and cleans up edge cases", i % 64);
                    let why = "Keep the hot path fast and simple without extra allocations or schema changes.";
                    tx.run(insert_change_sql, rusqlite::params![id, hash, *EMPTY_TREE, kind, agent, task, summary, why, at, (i % 80) + 1, i % 30])?;
                    if let Some(target) = undo_target {
                        undoes_to_record.push((id, target, at));
                    }
                }
                for (undo_id, target_id, at) in undoes_to_record {
                    tx.run(insert_sub_sql, rusqlite::params![ws, "agent-0", target_id, *EMPTY_TREE, undo_id, at])?;
                }
                Ok(())
            })
            .unwrap();
        project.db.settle().unwrap();
        (dir, project, now_busy, now_quiet)
    }

    fn median_of_5<T>(mut f: impl FnMut() -> T) -> (Duration, T) {
        let _warmup = f();
        let mut times = Vec::with_capacity(5);
        let mut last = None;
        for _ in 0..5 {
            let start = Instant::now();
            last = Some(f());
            times.push(start.elapsed());
        }
        times.sort();
        (times[2], last.unwrap())
    }

    #[test]
    #[ignore = "benchmark: run with `cargo test -p knujia-hub --release --lib bench_view_100k_changes -- --ignored --nocapture`"]
    fn bench_view_100k_changes() {
        let seed_start = Instant::now();
        let (_dir, project, now_busy, now_quiet) = seed_large_project(100_000);
        eprintln!("seeded 100,000 changes in {:?}", seed_start.elapsed());

        let (t_glance, glance) = median_of_5(|| project.glance().unwrap());
        let (t_pace_busy, pace_busy) = median_of_5(|| project.pace(now_busy, 0).unwrap());
        let (t_pace_quiet, pace_quiet) = median_of_5(|| project.pace(now_quiet, 0).unwrap());
        let (t_today_recent, today_recent) = median_of_5(|| project.today(now_busy - HOUR).unwrap());
        let (t_today_zero, today_zero) = median_of_5(|| project.today(0).unwrap());

        assert_eq!(pace_busy.each, HOUR);
        assert_eq!(pace_busy.columns.len(), 24);
        assert_eq!(pace_quiet.each, DAY);
        assert_eq!(pace_quiet.columns.len(), 30);
        assert_eq!(today_zero.new, glance.changes);
        assert_eq!(today_recent.done.len(), LOOKED_AT);

        eprintln!("glance()                   : {:>9.3} ms  (changes={}, last={:?})", t_glance.as_secs_f64() * 1000.0, glance.changes, glance.last);
        eprintln!("pace(now_busy, 0) [24h]    : {:>9.3} ms  (count={})", t_pace_busy.as_secs_f64() * 1000.0, pace_busy.count());
        eprintln!("pace(now_quiet, 0) [30d]   : {:>9.3} ms  (count={})", t_pace_quiet.as_secs_f64() * 1000.0, pace_quiet.count());
        eprintln!("today(now_busy - 1h)       : {:>9.3} ms  (new={}, done={})", t_today_recent.as_secs_f64() * 1000.0, today_recent.new, today_recent.done.len());
        eprintln!("today(0)                   : {:>9.3} ms  (new={}, done={})", t_today_zero.as_secs_f64() * 1000.0, today_zero.new, today_zero.done.len());
    }
}
