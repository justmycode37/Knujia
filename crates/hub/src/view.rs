//! What people see: plain structs, in words for people. The site only draws them.
//!
//! Nothing in here ever holds a path, code, a log or an id as text. Titles, summaries and notes are
//! what agents write for each other, so they stay out: what a person reads was written for people
//! (`people`), is their own wish, or is one of the few sentences in this file.

use crate::answers;
use crate::crew::{self, Candidate};
use crate::landing;
use crate::preview::can_try;
use crate::project::{Project, View};
use crate::proof;
use crate::rows::*;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, Result, words};
use std::collections::{HashMap, HashSet};

const MINUTE: Millis = 60_000;
const HOUR: Millis = 60 * MINUTE;
/// Whoever comes back after this long is on a new visit, and sees what is new since the last one.
const VISIT: Millis = 30 * MINUTE;
/// An agent without work rests after this.
const TIRED: Millis = 30 * MINUTE;
/// How many steps back one can go in the product.
const MOMENTS: usize = 4;
/// Of everything that got better, one looks at the newest at most.
const LOOKED_AT: usize = 50;
/// A wish that came true without a word is only a line, and there is room for so many.
const LINES: usize = 6;
/// Of a long way one sees so many steps, the last ones. More of them would be a ramp.
const STEPS: usize = 30;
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
    /// Another way that was possible. The person can still have it.
    pub instead: Option<String>,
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
    /// How many things got better, however many of them are here.
    pub all: usize,
    /// The newest first.
    pub better: Vec<Outcome>,
    /// Wishes that came true, and nobody said how.
    pub came_true: Vec<Goal>,
    pub questions: Vec<Question>,
    /// Nobody has wished for anything yet, and nothing was made.
    pub untouched: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepState {
    Done,
    /// They tried, and it didn't hold.
    Failed,
    Now,
    #[default]
    Open,
}

/// One step on the way to a wish.
#[derive(Clone, Debug, Default)]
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

impl Goal {
    /// Whether anybody has found words for any of its steps. If not, there is only the wish.
    pub fn is_told(&self) -> bool {
        self.unit.is_some() || self.steps.iter().any(|step| !step.text.is_empty())
    }
}

/// Somebody at work.
#[derive(Clone, Debug)]
pub struct Worker {
    pub face: Face,
    /// What it does, to be read behind its name.
    pub does: String,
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
            let gone = taken_back(view)?;
            let new = better(view, &gone, since)?;
            let came_true = came_true(view, &gone, since)?;
            let better = new.iter().take(LOOKED_AT).map(|id| Ok(outcome(&people, &view.get_change(*id)?))).collect::<Result<_>>()?;
            // What a project brings along from before is nothing that anybody made here.
            let is_begun = view.value::<i64>(
                "SELECT EXISTS (SELECT 1 FROM tasks WHERE wish <> '' OR made_by NOT IN (SELECT name FROM agents WHERE person))
                 OR EXISTS (SELECT 1 FROM changes WHERE kind <> 'start' AND agent NOT IN (SELECT name FROM agents WHERE person))",
                (),
            )?;
            let all = new.len() + came_true.len();
            let came_true = came_true.into_iter().take(LINES).map(|id| goal(&people, &gone, view.task(id)?, since)).collect::<Result<_>>()?;
            Ok(Today { since: Since::from(since, now()), all, better, came_true, questions: questions(&people, since)?, untouched: is_begun == Some(0) })
        })
    }

    /// Everything that people wished for: what is being made in the order in which the team does
    /// it, then what came true, the newest first.
    pub fn goals(&self, since: Millis) -> Result<Vec<Goal>> {
        self.read(|view| {
            let all: Vec<Task> = view.all("WHERE wish <> '' AND state <> 'cancelled' ORDER BY state = 'done', CASE WHEN state = 'done' THEN -done ELSE -priority END, id", ())?;
            let (people, gone) = (Faces::read(view)?, taken_back(view)?);
            all.into_iter().map(|task| goal(&people, &gone, task, since)).collect()
        })
    }

    pub fn goal(&self, id: TaskId, since: Millis) -> Result<Goal> {
        self.read(|view| {
            let task = view.task(id)?;
            if !task.is_goal() {
                return Err(nothing());
            }
            goal(&Faces::read(view)?, &taken_back(view)?, task, since)
        })
    }

    pub fn outcome(&self, id: ChangeId) -> Result<Outcome> {
        self.read(|view| {
            let change = view.get_change(id)?;
            if change.people.is_empty() {
                return Err(nothing());
            }
            let mut found = outcome(&Faces::read(view)?, &change);
            if taken_back(view)?.contains(&id) {
                found.say = "This was taken back.".into();
            }
            Ok(found)
        })
    }

    /// What the person said there and what they were told, without questions and their answers.
    pub fn said(&self, place: Place) -> Result<Vec<Said>> {
        self.read(|view| said(&Faces::read(view)?, place))
    }

    pub fn team(&self) -> Result<Team> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let at_work = workers(&people)?;
            let mut wishes = vec![];
            for id in at_work.iter().filter_map(|w| w.goal) {
                if !wishes.iter().any(|(known, _)| *known == id) {
                    wishes.push((id, first_line(&view.task(id)?.wish).to_string()));
                }
            }
            let mut better: Vec<String> = view.column("SELECT agent FROM changes WHERE people <> '' AND at > ?1 ORDER BY at DESC, id DESC LIMIT 6", (now() - 24 * HOUR,))?;
            better.reverse();
            Ok(Team { free: people.free(&at_work), better: better.iter().map(|name| people.face(name, Mood::Landed)).collect(), at_work, wishes })
        })
    }

    /// What one can go back to and look ahead at, as far as it can be tried, the oldest first. Each is
    /// called by what was new then, or will be.
    pub fn moments(&self) -> Result<Vec<Moment>> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let gone = taken_back(view)?;
            let mut past: Vec<Change> = view.all("WHERE people <> '' ORDER BY id DESC LIMIT 20", ())?;
            past.retain(|c| !gone.contains(&c.id));
            let moment = |c: &Change| Moment { at: Some(c.id.to_string()), name: title_and_say(&c.people).0.into(), who: people.face(&c.agent, Mood::Landed) };
            let mut found: Vec<Moment> = past.iter().take(MOMENTS + 1).skip(1).map(moment).collect();
            found.reverse();
            // Whoever made the newest one stands at now.
            let who = past.first().map_or_else(|| people.face("", Mood::Waiting), |c| people.face(&c.agent, Mood::Landed));
            found.push(Moment { at: None, name: "Now".into(), who });
            let making = workers(&people)?.into_iter().filter(|w| w.face.mood != Mood::Reading && w.does != UNSEEN);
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
            let at_work = workers(&people)?;
            let gone = taken_back(view)?;
            let better = better(view, &gone, since)?.len() + came_true(view, &gone, since)?.len();
            let mut team: Vec<Face> = at_work.iter().map(|w| w.face.clone()).collect();
            team.extend(people.free(&at_work));
            let seen = view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0);
            Ok(Glance { better, seen, asks: at_work.iter().any(|w| w.asks.is_some()), team })
        })
    }
}

fn nothing() -> knujia_core::Error {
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

/// What somebody does whose work no person will notice.
const UNSEEN: &str = "works behind the scenes";

/// Everybody who is on something, in the order in which they stand: who began first stands first,
/// two who work together stand side by side, and whoever is almost done stands last.
fn workers(people: &Faces) -> Result<Vec<Worker>> {
    let view = people.view;
    let active: Vec<Workspace> = view.all("JOIN agents ON agents.workspace = workspaces.id WHERE workspaces.state = 'active' ORDER BY workspaces.id", ())?;
    let asking: HashMap<String, (MessageId, String)> = questions(people, now())?.into_iter().map(|q| (q.who.name, (q.id, q.text))).collect();
    let (mut found, mut tested) = (vec![], vec![]);
    for (w, task) in active.iter().filter_map(|w| Some((w, w.task?))) {
        let task = view.task(task)?;
        let last = landing::last(view, w.id)?;
        let tries = view.value::<u32>("SELECT count(*) FROM submissions WHERE workspace = ?1 AND state IN ('failed', 'changes')", (w.id,))?.unwrap_or(0);
        let asks = asking.get(&w.agent);
        let (mood, says) = match (asks, last.as_ref().map(|s| s.state)) {
            (Some((_, text)), _) => (Mood::Waiting, text.clone()),
            (_, Some(Landing::Open)) => (Mood::Waiting, "I’m done. It’s being tried out before you get it.".into()),
            (_, Some(Landing::Failed | Landing::Collided | Landing::Changes)) => (Mood::Stuck, "It didn’t work yet, so I’m trying another way.".into()),
            _ if tries > 0 => (Mood::Writing, format!("I had to start over {}.", times(tries))),
            _ => (Mood::Writing, String::new()),
        };
        let goal = task.goal();
        let does = match goal {
            _ if !task.people.is_empty() => first_line(&task.people).to_string(),
            Some(goal) => format!("“{}”", short(first_line(&view.task(goal)?.wish), 60)),
            None => UNSEEN.into(),
        };
        let mut maker = Worker { face: people.face(&w.agent, mood), does, says, asks: asks.map(|(id, _)| *id), goal, tries, tested: false, side: None };
        let handed_in = last.filter(|s| s.state == Landing::Open).map(|s| s.id);
        let mut readers: Vec<Worker> = active
            .iter()
            .filter(|r| r.review.is_some() && r.review == handed_in)
            .map(|r| Worker {
                face: people.face(&r.agent, Mood::Reading),
                does: format!("tries out what {} made", w.agent),
                says: "If I find nothing wrong with it, it’s yours.".into(),
                asks: None,
                tries: 0,
                ..maker.clone()
            })
            .collect();
        if let Some(reader) = readers.first_mut() {
            (maker.tested, maker.side, reader.side) = (true, Some(Side::Right), Some(Side::Left));
            tested.push(maker);
            tested.append(&mut readers);
        } else {
            found.push(maker);
        }
    }
    beside(view, &mut found)?;
    found.append(&mut tested);
    Ok(found)
}

/// Two who are in the same files right now stand side by side.
fn beside(view: &View, all: &mut Vec<Worker>) -> Result<()> {
    let near = view.rows::<(String, String)>(
        "SELECT x.agent, y.agent FROM edits a JOIN edits b ON b.path = a.path AND b.workspace > a.workspace JOIN workspaces x ON x.id = a.workspace JOIN workspaces y ON y.id = b.workspace
         GROUP BY x.id, y.id ORDER BY count(*) DESC, x.id LIMIT 20",
        (),
    )?;
    for (a, b) in near {
        let at = |name| all.iter().position(|w| w.face.name == name && w.side.is_none());
        let (Some(a), Some(b)) = (at(a), at(b)) else { continue };
        let (first, second) = (a.min(b), a.max(b));
        let mut other = all.remove(second);
        other.side = Some(Side::Left);
        all[first].side = Some(Side::Right);
        all.insert(first + 1, other);
    }
    Ok(())
}

// --- What got better ---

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

/// Everything that got better since then and still is, the newest first.
fn better(view: &View, gone: &HashSet<ChangeId>, since: Millis) -> Result<Vec<ChangeId>> {
    let mut all: Vec<ChangeId> = view.column("SELECT id FROM changes WHERE people <> '' AND at > ?1 ORDER BY at DESC, id DESC", (since,))?;
    all.retain(|id| !gone.contains(id));
    Ok(all)
}

/// Agents forget to say what a person will notice. A wish that came true is news all the same, the
/// newest first. Of any other, what was made for it is the news.
fn came_true(view: &View, gone: &HashSet<ChangeId>, since: Millis) -> Result<Vec<TaskId>> {
    let words = view.rows::<(TaskId, ChangeId)>(
        "SELECT w.id, c.id FROM tasks w CROSS JOIN tasks t ON t.id = w.id OR t.goal = w.id CROSS JOIN changes c ON c.task = t.id
         WHERE w.wish <> '' AND w.state = 'done' AND w.done > ?1 AND c.people <> ''",
        (since,),
    )?;
    let told: HashSet<TaskId> = words.into_iter().filter(|(_, change)| !gone.contains(change)).map(|(wish, _)| wish).collect();
    let mut found = vec![];
    for (id, result) in view.rows::<(TaskId, String)>("SELECT id, result FROM tasks WHERE wish <> '' AND state = 'done' AND done > ?1 ORDER BY done DESC, id DESC", (since,))? {
        if !told.contains(&id) && made_by(view, gone, &result)?.is_none() {
            found.push(id);
        }
    }
    Ok(found)
}

fn outcome(people: &Faces, c: &Change) -> Outcome {
    let (title, say) = title_and_say(&c.people);
    Outcome {
        id: c.id,
        title: title.into(),
        say,
        who: people.face(&c.agent, Mood::Landed),
        proof: c.detail.get("proof").and_then(|all| all.as_array()?.iter().filter(|p| proof::is_for_people(people.view, p)).find_map(Proof::read)),
        instead: c.people.lines().find_map(|line| line.trim().strip_prefix(INSTEAD)).map(|way| way.trim().into()),
    }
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
pub const KINDS: &[&str] = &["text/html", "image/png", "image/jpeg", "image/webp", "image/gif", "video/mp4", "video/webm"];

// --- Wishes ---

fn goal(people: &Faces, gone: &HashSet<ChangeId>, task: Task, since: Millis) -> Result<Goal> {
    let parts: Vec<Task> = people.view.all("WHERE goal = ?1 AND wish = '' AND state <> 'cancelled' ORDER BY id", (task.id,))?;
    let is_taken = |t: &&Task| t.state == TaskState::Taken;
    // The one that something happened to last is what they are making. The goal itself only counts
    // if nobody is on a part of it.
    let current = parts.iter().filter(is_taken).max_by_key(|t| t.updated).or(Some(&task).filter(is_taken));
    let who = current.and_then(|t| t.agent.as_ref()).map(|name| people.face(name, Mood::Writing));
    let (unit, mut steps) = match measured(people, &task, since)? {
        Some((unit, steps)) => (Some(unit), steps),
        None => (None, tried(people, gone, &task, &parts, since)?),
    };
    let reached = task.state == TaskState::Done;
    if reached {
        if !steps.iter().any(|s| s.state == StepState::Done) {
            let elsewhere = made_by(people.view, gone, &task.result)?;
            steps.push(elsewhere.map_or_else(|| Step { state: StepState::Done, ..Step::default() }, |c| landed(people, &c, first_line(&task.people), since)));
        }
        // What didn't hold on the way is over. The last thing that worked made the wish come true.
        while steps.last().is_some_and(|s| s.state != StepState::Done) {
            steps.pop();
        }
    } else if unit.is_none() {
        let is_current = |t: &Task| current.is_some_and(|c| c.id == t.id);
        let open = parts.iter().filter(|t| !t.is_over() && !t.people.is_empty() && !is_current(t));
        let behind = steps.len();
        steps.extend(current.into_iter().chain(open).map(|t| Step {
            state: if is_current(t) { StepState::Now } else { StepState::Open },
            text: first_line(&t.people).into(),
            say: t.agent.as_ref().map_or_else(String::new, |agent| format!("{agent} is at it.")),
            ..Step::default()
        }));
        if steps.len() == behind {
            steps.push(Step::default());
        }
    }
    if unit.is_none() {
        steps.drain(..steps.len().saturating_sub(STEPS));
    }
    // The last one that can be seen, or else the last one.
    let mut shown: Option<Outcome> = None;
    for id in steps.iter().filter(|_| reached && unit.is_none() && steps.len() <= FEW).filter_map(|s| s.change) {
        let next = outcome(people, &people.view.get_change(id)?);
        if next.proof.is_some() || shown.as_ref().is_none_or(|o| o.proof.is_none()) {
            shown = Some(next);
        }
    }
    Ok(Goal { id: task.id, wish: task.wish.trim().into(), unit, who, steps, reached, shown })
}

/// Everything that was made for a wish and its parts, and what didn't hold, in the order in which it
/// happened.
fn tried(people: &Faces, gone: &HashSet<ChangeId>, task: &Task, parts: &[Task], since: Millis) -> Result<Vec<Step>> {
    let mut made: Vec<Change> = people.view.all("WHERE people <> '' AND task IN (SELECT id FROM tasks WHERE id = ?1 OR goal = ?1) ORDER BY id", (task.id,))?;
    made.retain(|c| !gone.contains(&c.id));
    let failed: Vec<Submission> = people.view.all(
        "WHERE workspace IN (SELECT w.id FROM tasks t JOIN workspaces w ON w.task = t.id WHERE t.id = ?1 OR t.goal = ?1) AND people <> '' AND state IN ('failed', 'changes', 'withdrawn') ORDER BY id",
        (task.id,),
    )?;
    let mut of: HashMap<Option<TaskId>, (Vec<&Change>, Vec<&Submission>)> = HashMap::new();
    made.iter().for_each(|c| of.entry(c.task).or_default().0.push(c));
    failed.iter().for_each(|s| of.entry(s.task).or_default().1.push(s));
    let mut events: Vec<(Millis, Step)> = vec![];
    for t in std::iter::once(task).chain(parts) {
        let Some((done, fell)) = of.get(&Some(t.id)) else { continue };
        for (i, c) in done.iter().enumerate() {
            // The last thing that landed for a part is that part. What came before were steps.
            let planned = if i + 1 == done.len() && t.state == TaskState::Done { first_line(&t.people) } else { "" };
            events.push((c.at, landed(people, c, planned, since)));
        }
        // However often they tried, it is one hole, and it is only there until it works.
        if let Some(last) = fell.last().filter(|s| done.last().is_none_or(|c| c.at <= s.at)) {
            let often = if fell.len() == 1 { String::new() } else { format!(" {}", times(fell.len() as u32)) };
            let say = format!("{} tried it{often}, but it didn’t work yet.", last.agent);
            events.push((last.updated, Step { state: StepState::Failed, text: title_and_say(&last.people).0.into(), say, who: Some(people.face(&last.agent, Mood::Stuck)), ..Step::default() }));
        }
    }
    events.sort_by_key(|(at, _)| *at);
    Ok(events.into_iter().map(|(_, step)| step).collect())
}

/// The step that a change was. If it was planned, the plan says what it is, and the change how it came.
fn landed(people: &Faces, c: &Change, planned: &str, since: Millis) -> Step {
    let (title, say) = title_and_say(&c.people);
    let (text, say) = if planned.is_empty() { (title, say) } else { (planned, title.into()) };
    Step { state: StepState::Done, text: text.into(), value: None, say, who: Some(people.face(&c.agent, Mood::Landed)), change: Some(c.id), is_new: c.at > since }
}

/// Work for another wish can make this one come true too. Then its result begins with that change.
fn made_by(view: &View, gone: &HashSet<ChangeId>, result: &str) -> Result<Option<Change>> {
    let first = result.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
    match parse_ref(first) {
        Some(Ref::Change(id)) if !gone.contains(&id) => view.first("WHERE id = ?1 AND people <> ''", (id,)),
        _ => Ok(None),
    }
}

/// If a wish is a number: its unit, where it was when they asked, every change that anybody could
/// notice, and where it has to go.
fn measured(people: &Faces, task: &Task, since: Millis) -> Result<Option<(String, Vec<Step>)>> {
    let policy = people.view.project.policy();
    let Some((name, m)) = policy.checks.iter().find_map(|check| check.measure.as_ref().filter(|m| m.wish == Some(task.id)).map(|m| (&check.name, m))) else {
        return Ok(None);
    };
    let numbers = people.view.rows::<(ChangeId, f64)>(
        "SELECT c.id, r.number FROM changes c JOIN check_runs r ON r.tree = c.tree WHERE r.name = ?1 AND r.number IS NOT NULL GROUP BY c.id ORDER BY c.id",
        (name,),
    )?;
    let mut steps: Vec<Step> = vec![];
    for (id, number) in numbers {
        let c = people.view.get_change(id)?;
        let Some(before) = steps.last().and_then(|s| s.value).filter(|_| c.at > task.at) else {
            // Everything before they asked is where it began.
            steps = vec![Step { state: StepState::Done, value: Some(number), say: "That is where it was when you asked.".into(), ..Step::default() }];
            continue;
        };
        if (number - before).abs() < before.abs() * 0.05 {
            continue;
        }
        let mut step = Step { value: Some(number), ..landed(people, &c, "", since) };
        let title = std::mem::take(&mut step.text);
        if c.people.is_empty() {
            step.change = None;
            step.say = if (number < before) != m.more { "A little better." } else { "Something else made it worse." }.into();
        } else if step.say.is_empty() {
            step.say = title;
        }
        steps.push(step);
    }
    let Some(last) = steps.last().and_then(|s| s.value) else { return Ok(None) };
    if if m.more { last < m.goal } else { last > m.goal } {
        steps.push(Step { value: Some(m.goal), say: "That is where you want it.".into(), ..Step::default() });
    }
    Ok(Some((m.unit.clone(), steps)))
}

// --- Talking ---

/// Questions with something to choose from: those that wait, and those that were answered since.
fn questions(people: &Faces, since: Millis) -> Result<Vec<Question>> {
    let view = people.view;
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

fn said(people: &Faces, place: Place) -> Result<Vec<Said>> {
    let view = people.view;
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

/// The beginning of a long wish, up to where a thought ends, or else a whole word. Never its end too: a lost "not" in between
/// would make it say the opposite.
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
