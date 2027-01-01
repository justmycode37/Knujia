//! What concerns one person in a project, for the pages over all of theirs. Nothing here counts as a visit.

use super::{Face, Faces, LOOKED_AT, Landed, Mood, Worker, change, first_line, short, taken_back, workers};
use crate::project::{Project, View};
use crate::rows::{Change, Message, Submission, Workspace};
use crate::{Hub, called, reviews, talk};
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now};

/// What nobody has gone on with for so long isn't missed by anybody.
const WEEK: Millis = 7 * 24 * super::HOUR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Somebody has asked them, and can be answered.
    Asks,
    /// Work of a guest that needs their yes.
    Yes,
    /// Work that didn't get onto trunk.
    Stuck,
}

/// Something for one person, and who wants it.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub why: Why,
    pub who: Face,
    pub text: String,
    /// A message, or work in line.
    pub thing: Ref,
    pub at: Millis,
}

/// A message in which somebody is named, or that answers them.
#[derive(Debug)]
pub struct Word {
    pub said: Wanted,
    pub is_answer: bool,
    pub is_new: bool,
}

/// A change as a number among others.
#[derive(Debug)]
pub struct Lately {
    pub at: Millis,
    pub who: Face,
    /// Whose agent that is, or themselves. Nobody, if that isn't known.
    pub person: Option<String>,
    pub lines: (i64, i64),
}

/// What somebody wants to know of a project when they look at all of theirs.
#[derive(Debug)]
pub struct Mine {
    /// When somebody did something there.
    pub seen: Millis,
    pub at_work: Vec<Worker>,
    /// What has landed since the time they asked for, the newest first.
    pub lately: Vec<Lately>,
    /// The newest, however old.
    pub newest: Vec<Landed>,
    /// Questions that they haven't answered, work of guests, and what failed and has nobody any more. The oldest first.
    pub waits: Vec<Wanted>,
    /// The newest state of trunk that was tried doesn't pass its checks.
    pub fails: bool,
}

impl Project {
    /// `most` is how many of the newest changes.
    pub fn mine(&self, me: &str, since: Millis, most: usize) -> Result<Mine> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let gone = taken_back(view)?;
            let landed = view.all::<Change>("WHERE at >= ?1 AND kind <> 'start' ORDER BY id DESC", (since,))?;
            let lately = landed.iter().filter(|c| !gone.contains(&c.id)).map(|c| {
                let who = people.author(&c.agent, &c.detail, Mood::Landed);
                Ok(Lately { at: c.at, person: called::maker(view, &c.agent, &c.detail)?.map(|a| if a.person { a.name } else { a.owner }).filter(|name| !name.is_empty()), who, lines: (c.added.unwrap_or(0), c.removed.unwrap_or(0)) })
            });
            let lately = lately.collect::<Result<_>>()?;
            let newest = view.all::<Change>("WHERE kind <> 'start' ORDER BY id DESC LIMIT ?1", ((most + LOOKED_AT) as i64,))?;
            let mut waits: Vec<Wanted> = talk::waiting(view, me)?.iter().map(|m| word(&people, m)).collect();
            waits.extend(lost(&people, me)?);
            waits.extend(yes(&people, me)?);
            waits.sort_by_key(|wanted| wanted.at);
            Ok(Mine {
                seen: view.value("SELECT max(seen) FROM agents", ())?.flatten().unwrap_or(0),
                at_work: workers(&people)?,
                lately,
                newest: newest.iter().filter(|c| !gone.contains(&c.id)).take(most).map(|c| change(&people, c)).collect(),
                waits,
                fails: passes(view)? == Some(false),
            })
        })
    }

    /// The work of guests that needs the yes of this person.
    pub fn needs_yes(&self, me: &str) -> Result<Vec<Wanted>> {
        self.read(|view| yes(&Faces::read(view)?, me))
    }
}

fn yes(people: &Faces, me: &str) -> Result<Vec<Wanted>> {
    let view = people.view;
    let all = reviews::of_guests(view)?.into_iter().filter_map(|s| reviews::host(view, &s).map(|host| (host.as_deref() == Some(me)).then_some(s)).transpose());
    all.map(|s| s.map(|s| handed_in(people, &s, Why::Yes))).collect()
}

/// What didn't get onto trunk, belongs to somebody, and has nobody who goes on with it.
fn lost(people: &Faces, me: &str) -> Result<Vec<Wanted>> {
    let view = people.view;
    let all: Vec<Submission> = view.all(
        "WHERE state IN ('failed', 'collided', 'changes') AND updated > ?1
           AND NOT EXISTS (SELECT 1 FROM submissions n WHERE n.workspace = submissions.workspace AND n.id > submissions.id)
           AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id = submissions.task AND t.state NOT IN ('open', 'taken'))
         ORDER BY id DESC",
        (now() - WEEK,),
    )?;
    let at_work: Vec<Workspace> = if all.is_empty() { vec![] } else { view.all("JOIN agents ON agents.workspace = workspaces.id WHERE workspaces.state = 'active'", ())? };
    let owner = view.project.people()?.into_iter().next();
    let mut lost = vec![];
    for s in &all {
        let has_somebody = at_work.iter().any(|w| (w.id == s.workspace || w.task.is_some() && w.task == s.task) && view.project.is_here(&w.agent));
        // Whoever has the project looks after what nobody has made.
        if !has_somebody && called::person_behind(view, &s.agent, &s.detail)?.or_else(|| owner.clone()).as_deref() == Some(me) {
            lost.push(handed_in(people, s, Why::Stuck));
        }
    }
    Ok(lost)
}

/// The newest state of trunk that was tried says it. A check that failed and then passed on the same files has passed.
fn passes(view: &View) -> Result<Option<bool>> {
    view.value(
        "SELECT min(passed) FROM (SELECT max(r.passed) AS passed FROM check_runs r WHERE NOT r.forgotten AND r.tree =
           (SELECT c.tree FROM (SELECT id, tree FROM changes ORDER BY id DESC LIMIT 20) c WHERE EXISTS (SELECT 1 FROM check_runs WHERE tree = c.tree AND NOT forgotten) ORDER BY c.id DESC LIMIT 1)
         GROUP BY r.name, r.run)",
        (),
    )
    .map(Option::flatten)
}

fn handed_in(people: &Faces, s: &Submission, why: Why) -> Wanted {
    Wanted { why, who: people.face(&s.agent, if why == Why::Stuck { Mood::Stuck } else { Mood::Waiting }), text: short(first_line(&s.summary), 200), thing: Ref::Submission(s.id), at: s.updated }
}

/// What is for all, or for everybody who has to do with a file, is for nobody by name.
const MEANT: &str = "FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.rank <= ?2 AND m.sender NOT IN ('', ?1) AND m.state <> 'replaced'";

impl Project {
    /// What was said to somebody by name, and what answers them, the newest first.
    pub fn words_for(&self, me: &str, most: usize) -> Result<Vec<Word>> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let found = view.rows::<(MessageId, bool)>(&format!("SELECT m.id, r.read IS NULL {MEANT} ORDER BY m.id DESC LIMIT ?3"), (me, talk::rank::DIRECT, most as i64))?;
            let word = |(id, is_new)| {
                let m = view.message(id)?;
                let is_answer = m.reply_to.map(|id| view.message(id)).transpose()?.is_some_and(|m| m.sender == me);
                Ok(Word { said: word(&people, &m), is_answer, is_new })
            };
            found.into_iter().map(word).collect::<Result<Vec<_>>>()
        })
    }

    /// They want nothing of it to be new any more.
    pub fn saw_words(&self, me: &str) -> Result<()> {
        let new = self.read(|view| view.rows::<(MessageId,)>(&format!("SELECT m.id {MEANT} AND r.read IS NULL"), (me, talk::rank::DIRECT)))?;
        self.saw(me, &new.into_iter().map(|(id,)| id).collect::<Vec<_>>())
    }
}

impl Hub {
    /// Whether any project of somebody has such words that are new. Every page asks, so a project that is closed
    /// isn't opened again for it.
    pub fn has_words(&self, me: &str) -> Result<bool> {
        let has = |place| {
            let memory = self.memory(place);
            let now = memory.bell.news();
            if let Some((at, has)) = memory.has_words.lock().get(me) && *at == now {
                return *has;
            }
            // One that is damaged says so elsewhere.
            let has = self.reach(place).and_then(|project| project.read(|view| view.value::<i64>(&format!("SELECT 1 {MEANT} AND r.read IS NULL LIMIT 1"), (me, talk::rank::DIRECT)))).is_ok_and(|found| found.is_some());
            memory.has_words.lock().insert(me.into(), (now, has));
            has
        };
        Ok(self.people.projects_of(me)?.iter().any(has))
    }
}

fn word(people: &Faces, m: &Message) -> Wanted {
    Wanted { why: Why::Asks, who: people.face(&m.sender, Mood::Waiting), text: short(&first_line(talk::without_names(&m.text)).replace('`', ""), 200), thing: Ref::Message(m.id), at: m.at }
}
