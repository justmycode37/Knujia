//! Who makes a project: its people, each with their agents, and what each has contributed.

use super::made::contributions;
use super::{Face, Faces, HOUR, Mood, first_line, short, taken_back, workers};
use crate::counts::Sum;
use crate::project::Project;
use crate::talk;
use crate::rows::Message;
use knujia_core::Result;
use knujia_core::ids::{ChangeId, MessageId};
use knujia_core::objects::{Kind, walk};
use knujia_core::time::{Millis, now};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

/// Agents nobody knows a person for are together, without one.
#[derive(Debug, Default)]
pub struct Member {
    pub person: Option<Face>,
    /// Or they have left, and what they made stays theirs.
    pub is_in: bool,
    /// With what their agents made, also those that have gone.
    pub sum: Sum,
    /// How many changes of theirs landed on which day, the oldest first.
    pub days: Vec<(i64, i64)>,
    /// Who is here: whoever is at work first, then whoever has made the most.
    pub agents: Vec<Own>,
    /// What others have said to them and they haven't read, or asked them and they haven't answered, the newest first.
    pub waits: Vec<Waits>,
}

/// How it goes with what was handed in and landed lately.
#[derive(Debug, PartialEq)]
pub struct Flow {
    pub landed: usize,
    /// Half of it was there after this time, from when it was handed in.
    pub waited: Millis,
    /// Somebody else has looked at so many of them.
    pub reviewed: usize,
    /// So many aren't there any more, because somebody took them back.
    pub taken_back: usize,
}

/// Of fewer than these no number says anything.
const ENOUGH: usize = 10;
const LATELY: Millis = 30 * 24 * HOUR;

#[derive(Debug)]
pub struct Waits {
    pub id: MessageId,
    pub by: Face,
    pub says: String,
}

#[derive(Debug)]
pub struct Own {
    pub face: Face,
    /// What it is on, or nothing.
    pub does: String,
    pub changes: i64,
}

impl Project {
    /// The files that only whoever is in it can read.
    pub fn sealed(&self) -> Result<Vec<String>> {
        self.read(|view| {
            let mut all = vec![];
            walk(view, view.head()?.tree, &mut |path, file| {
                if file.kind == Kind::Sealed {
                    all.push(path.to_string());
                }
                Ok(())
            })?;
            Ok(all)
        })
    }

    /// The last 30 days, if enough landed in them. What only takes something back isn't work of its own.
    pub fn flow(&self) -> Result<Option<Flow>> {
        self.read(|view| {
            let sql = "SELECT c.id, c.at - s.at, EXISTS (SELECT 1 FROM reviews r WHERE r.submission = s.id AND r.agent <> s.agent)
                       FROM changes c JOIN submissions s ON s.id = c.submission WHERE c.at > ?1 AND c.kind <> 'import' AND s.undoes IS NULL";
            let all: Vec<(ChangeId, Millis, bool)> = view.rows(sql, (now() - LATELY,))?;
            if all.len() < ENOUGH {
                return Ok(None);
            }
            let gone = taken_back(view)?;
            let mut waited: Vec<Millis> = all.iter().map(|(_, waited, _)| *waited.max(&0)).collect();
            waited.sort_unstable();
            let count = |is: &dyn Fn(&(ChangeId, Millis, bool)) -> bool| all.iter().filter(|one| is(one)).count();
            Ok(Some(Flow { landed: all.len(), waited: waited[waited.len() / 2], reviewed: count(&|(.., is)| *is), taken_back: count(&|(id, ..)| gone.contains(id)) }))
        })
    }

    /// Whoever has contributed the most stands first.
    pub fn members(&self) -> Result<Vec<Member>> {
        let team = self.people()?;
        self.read(|view| {
            let people = Faces::read(view)?;
            let mut members: Vec<Member> = team.iter().map(|name| Member { person: Some(people.face(name, Mood::Waiting)), is_in: true, ..Member::default() }).collect();
            let mut find = |person: Option<&str>| {
                let at = members.iter().position(|m| m.person.as_ref().map(|face| &*face.name) == person).unwrap_or(members.len());
                if at == members.len() {
                    members.push(Member { person: person.map(|name| people.face(name, Mood::Waiting)), ..Member::default() });
                }
                at
            };
            let mut made: Vec<(usize, i64, Sum)> = vec![];
            let mut by_agent: HashMap<String, i64> = HashMap::new();
            for (person, name, day, sum) in contributions(&people, None)? {
                made.push((find(person.as_deref()), day, sum));
                *by_agent.entry(name).or_default() += sum.changes;
            }
            let at_work = workers(&people)?;
            let free = people.free(&at_work);
            let mut here = vec![];
            for (face, does) in at_work.into_iter().map(|w| (w.face, w.does)).chain(free.into_iter().map(|face| (face, String::new()))) {
                let owner = talk::owner(view, &face.name)?;
                // Their person was just sent away, and the hub thinks for a moment that they may come back.
                if owner.as_ref().is_some_and(|owner| !team.contains(owner)) {
                    continue;
                }
                let changes = by_agent.get(&face.name).copied().unwrap_or(0);
                here.push((find(owner.as_deref()), Own { face, does, changes }));
            }
            let mut days: Vec<BTreeMap<i64, i64>> = vec![BTreeMap::new(); members.len()];
            for (at, day, sum) in made {
                members[at].sum.add(sum);
                *days[at].entry(day).or_default() += sum.changes;
            }
            for (member, days) in members.iter_mut().zip(days) {
                member.days = days.into_iter().collect();
                if let Some(person) = member.person.as_ref().filter(|_| member.is_in) {
                    member.waits = waits(&people, &person.name)?;
                }
            }
            here.sort_by_key(|(_, own)| (own.does.is_empty(), Reverse(own.changes)));
            here.into_iter().for_each(|(at, own)| members[at].agents.push(own));
            members.sort_by_key(|m| Reverse(m.sum.changes));
            Ok(members)
        })
    }
}

fn waits(people: &Faces, person: &str) -> Result<Vec<Waits>> {
    let view = people.view;
    let unread = "JOIN receipts r INDEXED BY receipts_unread ON r.message = messages.id WHERE r.agent = ?1 AND r.read IS NULL AND r.rank <= ?2 AND messages.sender NOT IN ('', ?1)";
    let mut all: Vec<Message> = view.all(unread, (person, talk::rank::DIRECT))?;
    all.extend(talk::waiting(view, person)?);
    all.sort_by_key(|m| Reverse(m.id));
    all.dedup_by_key(|m| m.id);
    Ok(all.into_iter().map(|m| Waits { id: m.id, by: people.face(&m.sender, Mood::Waiting), says: short(first_line(&m.text), 120) }).collect())
}
