//! What people see: plain structs, in words for people. The site only draws them.
//!
//! Nothing in here ever holds a path, code, a log or an id as text. Titles, summaries and notes are
//! what agents write for each other, so they stay out: what a person reads was written for people
//! (`people`), is their own wish, or is one of the few sentences in this file.

use crate::answers;
use crate::crew::{self, Candidate};
use crate::preview::can_try;
use crate::project::{Project, View};
use crate::rows::*;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, Result, words};
use rusqlite::params;
use std::collections::{HashMap, HashSet};

const MINUTE: Millis = 60_000;
const HOUR: Millis = 60 * MINUTE;
/// Whoever comes back after this long is on a new visit, and sees what is new since the last one.
const VISIT: Millis = 30 * MINUTE;
/// An agent without work rests after this.
const TIRED: Millis = 30 * MINUTE;
/// How many steps back one can go in the product.
const MOMENTS: usize = 4;
/// So few steps are no stairs.
const FEW: usize = 2;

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

/// An agent as people know it.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub name: String,
    /// How many joined before it. That decides what it looks like.
    pub n: u32,
    pub mood: Mood,
}

/// Something that is better now than it was.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub id: ChangeId,
    pub title: String,
    /// One more sentence, or nothing.
    pub say: String,
    pub who: Face,
    pub proof: Option<Proof>,
    /// The wish it belongs to.
    pub wish: Option<TaskId>,
    /// Another way that was possible. The person can still have it.
    pub instead: Option<String>,
    pub at: Millis,
}

/// What shows that something is better.
#[derive(Clone, Debug, PartialEq)]
pub enum Proof {
    /// A small page to touch.
    Scene(Hash),
    Picture(Media),
    Pair(Media, Media),
    Clip(Media),
    /// "4,000 crashes, nothing lost"
    Number(String),
    /// "1.4 s" and "2 ms"
    Race(String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub hash: Hash,
    /// Such as "image/png".
    pub kind: &'static str,
}

#[derive(Clone, Debug)]
pub struct Question {
    pub id: MessageId,
    pub who: Face,
    pub text: String,
    /// Each answer and what follows from it. Without any, only words can answer.
    pub options: Vec<(String, String)>,
    /// When the first answer counts by itself.
    pub until: Millis,
    /// What counts: what somebody answered, or the first one after a while.
    pub answer: Option<String>,
}

/// One thing that was said: by the person, or by an agent to them.
#[derive(Clone, Debug)]
pub struct Said {
    pub id: MessageId,
    /// Nobody: the person said it.
    pub who: Option<Face>,
    /// The outcome or the wish that it is about.
    pub about: String,
    /// What the person had said, if this answers it and it doesn't stand right above.
    pub answers: String,
    pub text: String,
}

/// Where people talk with the team.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    /// Everything that was said since then.
    Today(Millis),
    Goal(TaskId),
    Outcome(ChangeId),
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
    /// The newest first.
    pub better: Vec<Outcome>,
    pub questions: Vec<Question>,
    /// Who is at work right now.
    pub at_work: Vec<Face>,
    /// Whoever would take the next wish.
    pub next: Option<Face>,
    /// Nobody has wished for anything yet, and nothing was made.
    pub untouched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Done,
    /// They tried, and it didn't hold.
    Failed,
    Now,
    Open,
}

/// One step on the way to a wish.
#[derive(Clone, Debug)]
pub struct Step {
    pub state: StepState,
    /// What it is, or nothing if nobody has found words for it yet.
    pub text: String,
    /// What was measured, if the wish is a number.
    pub value: Option<f64>,
    /// One sentence, as a friend would tell it. Nothing if the step says it all.
    pub say: String,
    pub who: Option<Face>,
    pub change: Option<ChangeId>,
    /// They haven't seen it yet.
    pub is_new: bool,
}

#[derive(Clone, Debug)]
pub struct Goal {
    pub id: TaskId,
    /// Their own words, untouched.
    pub wish: String,
    /// "ms", if the wish is a number.
    pub unit: Option<String>,
    /// Who is on it now.
    pub who: Option<Face>,
    pub steps: Vec<Step>,
    pub reached: bool,
    /// It came true in a step or two, and this says better than stairs what it is.
    pub shown: Option<Outcome>,
}

/// Somebody at work.
#[derive(Clone, Debug)]
pub struct Worker {
    pub face: Face,
    /// What it does, to be read behind its name.
    pub does: String,
    /// `does` is what will be there in the end.
    pub is_named: bool,
    /// What it has to say when somebody turns to it, or nothing.
    pub says: String,
    /// The question it has for the person.
    pub asks: Option<MessageId>,
    /// The wish it works for.
    pub goal: Option<TaskId>,
    /// How often it had to start over.
    pub tries: u32,
    /// Its work is finished, and somebody tries to break it.
    pub tested: bool,
    /// Whoever it works with stands next to it.
    pub side: Option<Side>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Debug)]
pub struct Team {
    /// In the order in which they stand.
    pub at_work: Vec<Worker>,
    pub free: Vec<Face>,
    /// Who brought something in since yesterday, the oldest first.
    pub better: Vec<Face>,
    /// The words of the wishes they work for.
    pub wishes: Vec<(TaskId, String)>,
}

/// The product at some time, or as somebody is making it.
#[derive(Clone, Debug)]
pub struct Moment {
    /// What `preview` takes. Nothing is now.
    pub at: Option<String>,
    pub name: String,
    pub who: Face,
}

/// A project among others.
#[derive(Debug)]
pub struct Glance {
    pub better: usize,
    pub asks: bool,
    /// When something happened there last.
    pub seen: Millis,
    pub team: Vec<Face>,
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
            let changes: Vec<Change> = view.all("WHERE people <> '' AND at > ?1 ORDER BY id DESC", (since,))?;
            let better = still_there(view, changes)?.iter().map(|c| outcome(view, &people, c)).collect::<Result<Vec<_>>>()?;
            let workers = workers(view, &people)?;
            // What a project brings along from before is nothing that anybody made here.
            let is_begun = view.value::<i64>(
                "SELECT EXISTS (SELECT 1 FROM tasks WHERE wish <> '' OR made_by NOT IN (SELECT name FROM agents WHERE person))
                 OR EXISTS (SELECT 1 FROM changes WHERE kind <> 'start' AND agent NOT IN (SELECT name FROM agents WHERE person))",
                (),
            )?;
            Ok(Today {
                since: Since::from(since, now()),
                better,
                questions: questions(view, &people, since)?,
                next: people.free(&workers).into_iter().next().or_else(|| workers.first().map(|w| w.face.clone())),
                at_work: workers.into_iter().map(|w| w.face).collect(),
                untouched: is_begun == Some(0),
            })
        })
    }

    /// Everything that people wished for: what is being made in the order in which the team does
    /// it, then what came true, the newest first.
    pub fn goals(&self, since: Millis) -> Result<Vec<Goal>> {
        self.read(|view| {
            let all: Vec<Task> = view.all("WHERE wish <> '' AND state <> 'cancelled' ORDER BY state = 'done', CASE WHEN state = 'done' THEN -updated ELSE -priority END, id", ())?;
            goals(view, &Faces::read(view)?, all, since)
        })
    }

    pub fn goal(&self, id: TaskId, since: Millis) -> Result<Goal> {
        self.read(|view| {
            let task = view.task(id)?;
            if !task.is_goal() {
                return Err(gone());
            }
            goals(view, &Faces::read(view)?, vec![task], since)?.pop().ok_or_else(gone)
        })
    }

    pub fn outcome(&self, id: ChangeId) -> Result<Outcome> {
        self.read(|view| {
            let change = view.get_change(id)?;
            if change.people.is_empty() {
                return Err(gone());
            }
            let mut found = outcome(view, &Faces::read(view)?, &change)?;
            if still_there(view, vec![change])?.is_empty() {
                found.say = "This was taken back.".into();
            }
            Ok(found)
        })
    }

    /// What the person said there and what they were told, without questions and their answers.
    pub fn said(&self, place: Place) -> Result<Vec<Said>> {
        self.read(|view| said(view, &Faces::read(view)?, place))
    }

    pub fn team(&self) -> Result<Team> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let at_work = workers(view, &people)?;
            let mut wishes = vec![];
            for id in at_work.iter().filter_map(|w| w.goal) {
                if !wishes.iter().any(|(known, _)| *known == id) {
                    wishes.push((id, first_line(&view.task(id)?.wish).to_string()));
                }
            }
            let mut better: Vec<String> = view.column("SELECT agent FROM changes WHERE people <> '' AND at > ?1 ORDER BY id DESC LIMIT 6", (now() - 24 * HOUR,))?;
            better.reverse();
            Ok(Team { free: people.free(&at_work), better: better.iter().map(|name| people.face(name, Mood::Landed)).collect(), at_work, wishes })
        })
    }

    /// What one can go back to and look ahead at, as far as it can be tried, the oldest first. Each is called by what was new
    /// then, or will be.
    pub fn moments(&self) -> Result<Vec<Moment>> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let mut past = still_there(view, view.all("WHERE people <> '' ORDER BY id DESC LIMIT 20", ())?)?;
            past.truncate(MOMENTS + 1);
            let mut found: Vec<Moment> =
                past.iter().map(|c| Moment { at: Some(c.id.to_string()), name: title_and_say(&c.people).0.into(), who: people.face(&c.agent, Mood::Landed) }).collect();
            // Whoever made the newest one stands at now.
            let last = if found.is_empty() { people.face("", Mood::Waiting) } else { found.remove(0).who };
            found.insert(0, Moment { at: None, name: "Now".into(), who: last });
            found.reverse();
            let making = workers(view, &people)?.into_iter().filter(|w| w.face.mood != Mood::Reading && (w.is_named || w.goal.is_some()));
            found.extend(making.take(MOMENTS / 2).map(|w| Moment { at: Some(w.face.name.clone()), name: format!("{}, not finished yet", w.does.trim_end_matches('.')), who: w.face }));
            found.retain(|m| can_try(view, m.at.as_deref()));
            Ok(found)
        })
    }

    /// Whoever could be brought in, the way they will look: as before, if they were here already.
    pub fn newcomers(&self) -> Result<Vec<(Candidate, Face)>> {
        let all = self.candidates();
        self.read(|view| {
            let people = Faces::read(view)?;
            let look = |c: Candidate| {
                let mood = if c.ready { Mood::Waiting } else { Mood::Gone };
                let face = crew::at_home(view, c.agent, "")?.map_or_else(|| Face { name: c.title.into(), n: people.all.len() as u32, mood }, |m| people.face(&m.agent, mood));
                Ok((c, face))
            };
            all.into_iter().map(look).collect()
        })
    }

    pub fn glance(&self, person: &str) -> Result<Glance> {
        self.read(|view| {
            let since = view.value::<Millis>("SELECT at FROM looks WHERE person = ?1", (person,))?.unwrap_or(0);
            let people = Faces::read(view)?;
            let at_work = workers(view, &people)?;
            let better = still_there(view, view.all("WHERE people <> '' AND at > ?1", (since,))?)?.len();
            let mut team: Vec<Face> = at_work.iter().map(|w| w.face.clone()).collect();
            team.extend(people.free(&at_work));
            let seen = view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0);
            Ok(Glance { better, seen, asks: at_work.iter().any(|w| w.asks.is_some()), team })
        })
    }
}

fn gone() -> knujia_core::Error {
    knujia_core::err!("not_found", "There is nothing here.").status(404)
}

// --- Who ---

/// Everybody who was ever here, by name.
struct Faces<'a> {
    view: &'a View<'a>,
    all: HashMap<String, (u32, Agent)>,
}

impl Faces<'_> {
    fn read<'a>(view: &'a View<'a>) -> Result<Faces<'a>> {
        let agents = view.all::<Agent>("WHERE NOT person ORDER BY id", ())?;
        Ok(Faces { view, all: agents.into_iter().enumerate().map(|(n, agent)| (agent.name.clone(), (n as u32, agent))).collect() })
    }

    fn face(&self, name: &str, mood: Mood) -> Face {
        Face { name: name.into(), n: self.all.get(name).map_or(0, |(n, _)| *n), mood }
    }

    /// Who is here and has nothing to do. Everybody keeps their place; whoever sleeps stands last.
    fn free(&self, at_work: &[Worker]) -> Vec<Face> {
        let mut free: Vec<&(u32, Agent)> = self.all.values().filter(|(_, a)| self.view.project.is_here(&a.name) && !at_work.iter().any(|w| w.face.name == a.name)).collect();
        let asleep = |agent: &Agent| now() - agent.seen > TIRED;
        free.sort_by_key(|(n, agent)| (asleep(agent), *n));
        free.into_iter().map(|(_, agent)| self.face(&agent.name, if asleep(agent) { Mood::Asleep } else { Mood::Waiting })).collect()
    }
}

/// Everybody who is on something, in the order in which they stand: who began first stands first,
/// two who work together stand side by side, and whoever is almost done stands last.
fn workers(view: &View, people: &Faces) -> Result<Vec<Worker>> {
    let active: Vec<Workspace> = view.all(
        "WHERE state = 'active' AND (task IS NOT NULL OR review IS NOT NULL) AND id = (SELECT max(id) FROM workspaces w WHERE w.agent = workspaces.agent AND w.state = 'active') ORDER BY id",
        (),
    )?;
    let asking: HashMap<String, (MessageId, String)> =
        questions(view, people, now())?.into_iter().filter(|q| q.answer.is_none()).map(|q| (q.who.name, (q.id, q.text))).collect();
    let (mut found, mut tested) = (vec![], vec![]);
    let mut placed = HashSet::new();
    for (w, task) in active.iter().filter_map(|w| Some((w, w.task?))) {
        if !placed.insert(w.agent.clone()) {
            continue;
        }
        let task = view.task(task)?;
        let last: Option<Submission> = view.first("WHERE workspace = ?1 ORDER BY id DESC LIMIT 1", (w.id,))?;
        let tries = view.value::<u32>("SELECT count(*) FROM submissions WHERE workspace = ?1 AND state IN ('failed', 'changes')", (w.id,))?.unwrap_or(0);
        let asks = asking.get(&w.agent);
        let handed_in = last.as_ref().is_some_and(|s| s.state == Landing::Open);
        let stuck = last.as_ref().is_some_and(|s| matches!(s.state, Landing::Failed | Landing::Collided | Landing::Changes));
        let mood = if asks.is_some() || handed_in { Mood::Waiting } else if stuck { Mood::Stuck } else { Mood::Writing };
        let says = match asks {
            Some((_, text)) => text.clone(),
            None if handed_in => "I’m done. It’s being tried out before you get it.".into(),
            None if stuck => "My last way didn’t hold, so I’m trying another.".into(),
            None if tries > 0 => format!("I had to start over {}.", times(tries)),
            None => String::new(),
        };
        let goal = task.goal();
        let does = match goal {
            _ if !task.people.is_empty() => first_line(&task.people).to_string(),
            Some(goal) => format!("“{}”", short(first_line(&view.task(goal)?.wish), 60)),
            None => "looks after what nobody sees".into(),
        };
        let mut both = vec![Worker { face: people.face(&w.agent, mood), does, is_named: !task.people.is_empty(), says, asks: asks.map(|(id, _)| *id), goal, tries, tested: false, side: None }];
        if let Some(s) = last.filter(|_| handed_in) {
            let readers: Vec<&Workspace> = active.iter().filter(|r| r.review == Some(s.id)).collect();
            for r in readers {
                if placed.insert(r.agent.clone()) {
                    let says = format!("If I can’t break what {} made, it’s yours.", w.agent);
                    both.push(Worker { face: people.face(&r.agent, Mood::Reading), does: format!("tries to break what {} made", w.agent), is_named: false, says, asks: None, goal, tries: 0, tested: false, side: None });
                    both[0].tested = true;
                }
            }
        }
        if both[0].tested {
            both[0].side = Some(Side::Right);
            both[1].side = Some(Side::Left);
            tested.append(&mut both);
        } else {
            found.append(&mut both);
        }
    }
    beside(view, &active, &mut found)?;
    found.append(&mut tested);
    Ok(found)
}

/// Two who are in the same files right now stand side by side.
fn beside(view: &View, active: &[Workspace], all: &mut Vec<Worker>) -> Result<()> {
    if all.len() < 2 {
        return Ok(());
    }
    let mut near = view.db().prepare_cached(
        "SELECT a.workspace, b.workspace FROM edits a JOIN edits b ON b.path = a.path AND b.workspace > a.workspace
         GROUP BY a.workspace, b.workspace ORDER BY count(*) DESC, a.workspace LIMIT 20",
    )?;
    let near = near.query_map(params![], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<(WorkspaceId, WorkspaceId)>>>()?;
    let agent = |id: WorkspaceId| active.iter().find(|w| w.id == id).map(|w| w.agent.as_str());
    for (a, b) in near {
        let at = |id| agent(id).and_then(|name| all.iter().position(|w| w.face.name == name && w.side.is_none()));
        let (Some(first), Some(second)) = (at(a), at(b)) else { continue };
        let (first, second) = (first.min(second), first.max(second));
        let mut other = all.remove(second);
        other.side = Some(Side::Left);
        all[first].side = Some(Side::Right);
        all.insert(first + 1, other);
    }
    Ok(())
}

// --- What got better ---

/// Without what was taken back since. From the newest on, so that what was taken back by something
/// that is gone itself is there again.
fn still_there(view: &View, changes: Vec<Change>) -> Result<Vec<Change>> {
    let mut undone = HashSet::new();
    for (undo, id) in view.rows::<(ChangeId, ChangeId)>("SELECT c.id, s.undoes FROM changes c JOIN submissions s ON s.id = c.submission WHERE c.kind = 'undo' AND s.undoes IS NOT NULL ORDER BY c.id DESC", ())? {
        if !undone.contains(&undo) {
            undone.insert(id);
        }
    }
    Ok(changes.into_iter().filter(|c| c.kind != ChangeKind::Undo && !undone.contains(&c.id)).collect())
}

fn outcome(view: &View, people: &Faces, c: &Change) -> Result<Outcome> {
    let (title, say) = title_and_say(&c.people);
    let task = c.task.map(|id| view.task(id)).transpose()?;
    Ok(Outcome {
        id: c.id,
        title: title.into(),
        say,
        who: people.face(&c.agent, Mood::Landed),
        proof: c.detail.get("proof").and_then(|all| Proof::read(all.as_array()?.first()?)),
        wish: task.and_then(|task| task.goal()),
        instead: c.people.lines().find_map(|line| line.trim().strip_prefix(INSTEAD)).map(|way| way.trim().into()),
        at: c.at,
    })
}

impl Proof {
    fn read(value: &serde_json::Value) -> Option<Proof> {
        if let Some(text) = value["text"].as_str() {
            return Some(match value["before"]["text"].as_str() {
                Some(before) => Proof::Race(before.into(), text.into()),
                None => Proof::Number(text.into()),
            });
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
const KINDS: &[&str] = &["text/html", "image/png", "image/jpeg", "image/webp", "image/gif", "video/mp4", "video/webm"];

// --- Wishes ---

fn goals(view: &View, people: &Faces, all: Vec<Task>, since: Millis) -> Result<Vec<Goal>> {
    let one = if let [only] = &all[..] { Some(only.id) } else { None };
    let which = if one.is_some() { "goal = ?1" } else { "goal IS NOT NULL AND ?1 IS NULL" };
    let mut parts: HashMap<Option<TaskId>, Vec<Task>> = HashMap::new();
    for part in view.all::<Task>(&format!("WHERE {which} AND wish = '' AND state <> 'cancelled' ORDER BY id"), (one,))? {
        parts.entry(part.goal).or_default().push(part);
    }
    let which = if one.is_some() { "(tasks.id = ?1 OR tasks.goal = ?1)" } else { "?1 IS NULL" };
    let mut made: HashMap<Option<TaskId>, Vec<Change>> = HashMap::new();
    for change in still_there(view, view.all(&format!("JOIN tasks ON tasks.id = changes.task WHERE changes.people <> '' AND {which} ORDER BY changes.id"), (one,))?)? {
        made.entry(change.task).or_default().push(change);
    }
    let mut failed: HashMap<Option<TaskId>, Vec<Submission>> = HashMap::new();
    for s in view.all::<Submission>(
        &format!("JOIN tasks ON tasks.id = submissions.task WHERE submissions.people <> '' AND submissions.state IN ('failed', 'changes', 'withdrawn') AND {which} ORDER BY submissions.id"),
        (one,),
    )? {
        failed.entry(s.task).or_default().push(s);
    }
    let busy: HashMap<Option<TaskId>, String> = view
        .all::<Workspace>("WHERE state = 'active' AND task IS NOT NULL ORDER BY updated", ())?
        .into_iter()
        .map(|w| (w.task, w.agent))
        .collect();
    all.into_iter().map(|task| goal(view, people, task, &mut parts, &made, &failed, &busy, since)).collect()
}

fn goal(
    view: &View,
    people: &Faces,
    task: Task,
    parts: &mut HashMap<Option<TaskId>, Vec<Task>>,
    made: &HashMap<Option<TaskId>, Vec<Change>>,
    failed: &HashMap<Option<TaskId>, Vec<Submission>>,
    busy: &HashMap<Option<TaskId>, String>,
    since: Millis,
) -> Result<Goal> {
    let reached = task.state == TaskState::Done;
    let parts = parts.remove(&Some(task.id)).unwrap_or_default();
    let mut on: Vec<&Task> = std::iter::once(&task).chain(&parts).filter(|t| t.state == TaskState::Taken && busy.contains_key(&Some(t.id))).collect();
    // The one that something happened to last is what they are making. The goal itself only counts
    // if nobody is on a part of it.
    on.sort_by_key(|t| (t.id != task.id, t.updated));
    let current = on.last().copied();
    let who = current.map(|t| people.face(&busy[&Some(t.id)], Mood::Writing));

    let measured = measured(view, &task)?;
    let mut steps = vec![];
    if let Some(measured) = &measured {
        steps = measured.steps(view, people, since)?;
    } else {
        let mut events: Vec<(Millis, Step)> = vec![];
        for t in std::iter::once(&task).chain(&parts) {
            let done = made.get(&Some(t.id)).map(Vec::as_slice).unwrap_or_default();
            for (i, c) in done.iter().enumerate() {
                // The last thing that landed for a part is that part. What came before were steps.
                let planned = if i + 1 == done.len() && t.state == TaskState::Done { first_line(&t.people) } else { "" };
                let step = landed(people, c, planned, since);
                events.push((c.at, step));
            }
            if let Some(fell) = failed.get(&Some(t.id)) {
                // However often they tried, it is one hole, and it is only there until it works.
                let last = &fell[fell.len() - 1];
                let since_then = done.last().is_some_and(|c| c.at > last.at);
                if !since_then {
                    let tried = if fell.len() == 1 { "tried it, but it didn’t hold".into() } else { format!("tried it {}, and it didn’t hold", times(fell.len() as u32)) };
                    let say = format!("{} {tried}. So you didn’t get it.", last.agent);
                    let step = Step { state: StepState::Failed, text: title_and_say(&last.people).0.into(), value: None, say, who: Some(people.face(&last.agent, Mood::Stuck)), change: None, is_new: false };
                    events.push((last.updated, step));
                }
            }
        }
        events.sort_by_key(|(at, _)| *at);
        steps.extend(events.into_iter().map(|(_, step)| step));
    }
    let blank = |state, say: String| Step { state, text: String::new(), value: None, say, who: None, change: None, is_new: false };
    if reached {
        if !steps.iter().any(|s| s.state == StepState::Done) {
            steps.push(made_elsewhere(view, people, &task, since)?.unwrap_or_else(|| blank(StepState::Done, String::new())));
        }
        // What didn't hold on the way is over. The last thing that worked made the wish come true.
        while steps.last().is_some_and(|s| s.state != StepState::Done) {
            steps.pop();
        }
    } else if measured.is_none() {
        if let Some(t) = current {
            steps.push(Step { text: first_line(&t.people).into(), ..blank(StepState::Now, format!("{} is at it.", busy[&Some(t.id)])) });
        }
        for t in parts.iter().filter(|t| !t.is_over() && !t.people.is_empty() && current.is_none_or(|c| c.id != t.id)) {
            let say = busy.get(&Some(t.id)).map_or_else(String::new, |agent| format!("{agent} is at it."));
            steps.push(Step { text: first_line(&t.people).into(), ..blank(StepState::Open, say) });
        }
        if !steps.iter().any(|s| matches!(s.state, StepState::Now | StepState::Open)) {
            steps.push(blank(StepState::Open, String::new()));
        }
    }
    let is_quick = reached && measured.is_none() && steps.len() <= FEW;
    let made = steps.iter().rev().filter(|_| is_quick).filter_map(|s| s.change).map(|id| outcome(view, people, &view.get_change(id)?)).collect::<Result<Vec<_>>>()?;
    let shown = made.iter().find(|o| o.proof.is_some()).or(made.first()).cloned();
    Ok(Goal { id: task.id, wish: task.wish.trim().into(), unit: measured.map(|m| m.unit), who, steps, reached, shown })
}

/// The step that a change was. If it was planned, the plan says what it is, and the change how it came.
fn landed(people: &Faces, c: &Change, planned: &str, since: Millis) -> Step {
    let (title, say) = title_and_say(&c.people);
    let (text, say) = if planned.is_empty() { (title, say) } else { (planned, title.into()) };
    Step { state: StepState::Done, text: text.into(), value: None, say, who: Some(people.face(&c.agent, Mood::Landed)), change: Some(c.id), is_new: c.at > since }
}

/// Work for another wish can make this one come true too. Then its result begins with that change.
fn made_elsewhere(view: &View, people: &Faces, task: &Task, since: Millis) -> Result<Option<Step>> {
    let first = task.result.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
    let Some(Ref::Change(id)) = parse_ref(first) else { return Ok(None) };
    let found = still_there(view, view.all("WHERE id = ?1 AND people <> ''", (id,))?)?;
    Ok(found.first().map(|c| landed(people, c, first_line(&task.people), since)))
}

/// The number that a wish is about, over time.
struct Measured {
    unit: String,
    target: f64,
    /// More is better.
    more: bool,
    numbers: Vec<(ChangeId, f64)>,
    asked: Millis,
}

fn measured(view: &View, task: &Task) -> Result<Option<Measured>> {
    let policy = view.project.policy();
    let Some((name, m)) = policy.checks.iter().find_map(|check| check.measure.as_ref().filter(|m| m.wish == Some(task.id)).map(|m| (&check.name, m))) else {
        return Ok(None);
    };
    let mut query = view.db().prepare_cached(
        "SELECT c.id, r.number FROM changes c JOIN check_runs r ON r.tree = c.tree WHERE r.name = ?1 AND r.number IS NOT NULL GROUP BY c.id ORDER BY c.id",
    )?;
    let numbers = query.query_map((name,), |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(if numbers.is_empty() { None } else { Some(Measured { unit: m.unit.clone(), target: m.goal, more: m.more, numbers, asked: task.at }) })
}

impl Measured {
    /// Where it was when they asked, every change that anybody could notice, and where it has to go.
    fn steps(&self, view: &View, people: &Faces, since: Millis) -> Result<Vec<Step>> {
        let mut steps: Vec<Step> = vec![];
        for (id, number) in &self.numbers {
            let c = view.get_change(*id)?;
            let before = steps.last().and_then(|s| s.value);
            let step = match before {
                Some(before) if c.at > self.asked => {
                    if (number - before).abs() < before.abs() * 0.05 {
                        continue;
                    }
                    let (title, say) = title_and_say(&c.people);
                    let better = (number < &before) != self.more;
                    let say = if !say.is_empty() { say } else if !title.is_empty() { title.into() } else if better { "A little better.".into() } else { "Something else made it worse.".into() };
                    let open = if c.people.is_empty() { None } else { Some(c.id) };
                    Step { state: StepState::Done, text: String::new(), value: Some(*number), say, who: Some(people.face(&c.agent, Mood::Landed)), change: open, is_new: c.at > since }
                }
                _ => {
                    // Everything before they asked is where it began.
                    steps.clear();
                    Step { state: StepState::Done, text: String::new(), value: Some(*number), say: "That is where it was when you asked.".into(), who: None, change: None, is_new: false }
                }
            };
            steps.push(step);
        }
        let there = steps.last().and_then(|s| s.value).is_some_and(|v| if self.more { v >= self.target } else { v <= self.target });
        if !there {
            steps.push(Step { state: StepState::Open, text: String::new(), value: Some(self.target), say: "That is where you want it.".into(), who: None, change: None, is_new: false });
        }
        Ok(steps)
    }
}

// --- Talking ---

/// Questions with something to choose from: those that wait, and those that were answered since.
fn questions(view: &View, people: &Faces, since: Millis) -> Result<Vec<Question>> {
    let all: Vec<Message> = view.all(
        "WHERE options <> '[]' AND (target = 'person' OR target IN (SELECT name FROM agents WHERE person)) AND at > ?1 ORDER BY id DESC LIMIT 20",
        (now() - 48 * HOUR,),
    )?;
    let mut found = vec![];
    for m in all {
        // The last word counts, but the hub's own never counts more than a person's.
        let answers: Vec<Message> = view.all("WHERE reply_to = ?1 AND (sender = '' OR sender IN (SELECT name FROM agents WHERE person)) ORDER BY sender = '', id DESC", (m.id,))?;
        let options: Vec<(String, String)> = m.options.iter().map(|o| o.split_once(':').map_or((o.trim().into(), String::new()), |(a, b)| (a.trim().into(), b.trim().into()))).collect();
        let answer = answers.first().map(|a| if a.sender.is_empty() { options[0].0.clone() } else { a.text.clone() });
        if answers.first().is_none_or(|a| a.at > since) {
            found.push(Question { id: m.id, who: people.face(&m.sender, Mood::Waiting), text: m.text.clone(), options, until: m.at + answers::HOUR, answer });
        }
    }
    found.reverse();
    Ok(found)
}

/// What a person pointed at, in words for them. An agent reads `C41 “Title”, top left`.
fn pointed_at(about: &str) -> &str {
    about.split_once('“').and_then(|(_, rest)| rest.rsplit_once('”')).map_or("", |(title, _)| title)
}

/// What a person said in this message, or nothing if an agent did.
fn theirs(view: &View, id: MessageId) -> Result<String> {
    Ok(view.value("SELECT text FROM messages WHERE id = ?1 AND sender IN (SELECT name FROM agents WHERE person)", (id,))?.unwrap_or_default())
}

fn said(view: &View, people: &Faces, place: Place) -> Result<Vec<Said>> {
    let (task, since) = match place {
        Place::Today(since) => (None, since.max(now() - 12 * HOUR)),
        Place::Goal(id) => (Some(id), 0),
        Place::Outcome(_) => (None, 0),
    };
    let mut all: Vec<Message> = view.all(
        "LEFT JOIN messages asked ON asked.id = messages.reply_to
         WHERE messages.at > ?1 AND (?2 IS NULL OR messages.task = ?2) AND messages.sender <> '' AND messages.options = '[]' AND coalesce(asked.options, '[]') = '[]'
         AND (messages.sender IN (SELECT name FROM agents WHERE person) OR messages.target = 'person' OR messages.target IN (SELECT name FROM agents WHERE person))
         ORDER BY messages.id DESC LIMIT 200",
        (since, task),
    )?;
    all.reverse();
    let mut found: Vec<Said> = vec![];
    for m in all {
        let about = pointed_at(&m.about);
        let is_answer = m.reply_to.is_some_and(|id| found.iter().any(|said| said.id == id));
        if matches!(place, Place::Outcome(id) if !m.about.starts_with(&format!("{id} ")) && !is_answer) {
            continue;
        }
        let who = people.all.contains_key(&m.sender).then(|| people.face(&m.sender, Mood::Writing));
        let above = found.last().map(|said| said.id);
        let wish = match m.task.filter(|_| about.is_empty() && !is_answer && !matches!(place, Place::Goal(_))) {
            Some(id) => view.task(id)?.goal().map(|goal| view.task(goal)).transpose()?.map(|goal| goal.wish).unwrap_or_default(),
            None => String::new(),
        };
        // The person's words stand below what they are about, and those of an agent below what they answer.
        let (about, answers) = match (&who, m.reply_to) {
            (None, _) if !wish.is_empty() => (format!("“{}”", short(first_line(&wish), 60)), String::new()),
            (None, _) => (about.into(), String::new()),
            (_, Some(id)) if above == Some(id) => (about.into(), String::new()),
            (_, Some(id)) => (about.into(), theirs(view, id)?),
            _ => (about.into(), wish),
        };
        found.push(Said { id: m.id, who, about, answers: short(first_line(&answers), 80), text: m.text });
    }
    Ok(found.split_off(found.len().saturating_sub(12)))
}

// --- Words ---

/// What a line begins with that names another way which was possible.
const INSTEAD: &str = "Not:";

/// What a person will notice: a title in the first line, and what else there is to say behind it.
fn title_and_say(people: &str) -> (&str, String) {
    let mut lines = people.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with(INSTEAD));
    let title = lines.next().unwrap_or_default().trim_end_matches('.');
    (title, lines.collect::<Vec<_>>().join(" "))
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default().trim()
}

fn times(n: u32) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        3 => "three times".into(),
        n => format!("{n} times"),
    }
}

/// The beginning of a long wish, up to a whole word. Never its end too: a lost "not" in between
/// would make it say the opposite.
pub fn short(text: &str, most: usize) -> String {
    let Some((end, next)) = text.char_indices().nth(most) else { return text.into() };
    let start = &text[..end];
    let whole = if next.is_whitespace() { start } else { start.rsplit_once(char::is_whitespace).map_or(start, |(whole, _)| whole) };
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
pub fn clock(at: Millis) -> (i32, i32) {
    let seconds: libc::time_t = at / 1000;
    let mut parts = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and all zeroes are a valid `tm` if it fails.
    let parts = unsafe {
        libc::localtime_r(&seconds, parts.as_mut_ptr());
        parts.assume_init()
    };
    (parts.tm_hour, parts.tm_min)
}
