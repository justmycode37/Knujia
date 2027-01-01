//! What concerns one person in a project, for the pages over all of theirs. Nothing here counts as a visit.

use super::{Face, Faces, Glance, Landed, Mood, VISIT, change, first_line, glance, landed, short};
use crate::counts::Sum;
use crate::project::Project;
use crate::rows::Message;
use crate::{Hub, reviews, talk};
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now};

/// Of what has landed somewhere else, one sees so much.
const FEW: usize = 3;

/// Something for one person, and who wants it.
#[derive(Debug)]
pub struct Wanted {
    pub who: Face,
    pub text: String,
    /// A message to them, or work in line that needs their yes.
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

#[derive(Debug)]
pub struct Mine {
    pub glance: Glance,
    /// What has landed since they were here, and the newest of it.
    pub new: Sum,
    pub newest: Vec<Landed>,
    /// Questions that they haven't answered, and work of guests, the newest first.
    pub waits: Vec<Wanted>,
}

impl Project {
    pub fn mine(&self, me: &str) -> Result<Mine> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let since = match view.row::<(Millis, Millis)>("SELECT since, at FROM looks WHERE person = ?1", (me,))? {
                Some((since, last)) if now() - last < VISIT => since,
                Some((_, last)) => last,
                None => 0,
            };
            let (mut new, mut newest) = (Sum::default(), vec![]);
            for (id, _, _, added, removed) in landed(view)?.iter().filter(|(_, at, ..)| *at > since) {
                new = Sum { changes: new.changes + 1, added: new.added + added, removed: new.removed + removed };
                if newest.len() < FEW {
                    newest.push(change(&people, &view.get_change(*id)?));
                }
            }
            let mut waits: Vec<Wanted> = talk::waiting(view, me)?.iter().map(|m| word(&people, m)).collect();
            for s in reviews::of_guests(view)? {
                if reviews::host(view, &s)?.as_deref() == Some(me) {
                    waits.push(Wanted { who: people.face(&s.agent, Mood::Waiting), text: format!("Needs your yes: {}", short(first_line(&s.summary), 200)), thing: Ref::Submission(s.id), at: s.at });
                }
            }
            waits.sort_by_key(|wanted| std::cmp::Reverse(wanted.at));
            Ok(Mine { glance: glance(view)?, new, newest, waits })
        })
    }
}

/// What is for all, or for everybody who has to do with a file, is for nobody by name.
const MEANT: &str = "FROM receipts r JOIN messages m ON m.id = r.message WHERE r.agent = ?1 AND r.rank <= ?2 AND m.sender NOT IN ('', ?1) AND m.state <> 'replaced'";

impl Project {
    /// What was said to somebody by name, and what answers them, the newest first. They have read it then.
    pub fn words_for(&self, me: &str, most: usize) -> Result<Vec<Word>> {
        let words = self.read(|view| {
            let people = Faces::read(view)?;
            let found = view.rows::<(MessageId, bool)>(&format!("SELECT m.id, r.read IS NULL {MEANT} ORDER BY m.id DESC LIMIT ?3"), (me, talk::rank::DIRECT, most as i64))?;
            let word = |(id, is_new)| {
                let m = view.message(id)?;
                let is_answer = m.reply_to.map(|id| view.message(id)).transpose()?.is_some_and(|m| m.sender == me);
                Ok(Word { said: word(&people, &m), is_answer, is_new })
            };
            found.into_iter().map(word).collect::<Result<Vec<_>>>()
        })?;
        let ids: Vec<MessageId> = words.iter().filter_map(|word| if let Ref::Message(id) = word.said.thing { Some(id) } else { None }).collect();
        self.saw(me, &ids)?;
        Ok(words)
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
    Wanted { who: people.face(&m.sender, Mood::Waiting), text: short(&first_line(talk::without_names(&m.text)).replace('`', ""), 200), thing: Ref::Message(m.id), at: m.at }
}
