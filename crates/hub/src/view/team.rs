//! Who makes a project: its people, each with their agents, and what each has contributed.

use super::made::contributions;
use super::{Face, Faces, Mood, workers};
use crate::counts::Sum;
use crate::project::Project;
use crate::talk;
use knujia_core::Result;
use knujia_core::objects::{Kind, walk};

/// Agents nobody knows a person for are together, without one.
#[derive(Debug, Default)]
pub struct Member {
    pub person: Option<Face>,
    /// Or they have left, and what they made stays theirs.
    pub is_in: bool,
    /// With what their agents made, also those that have gone.
    pub sum: Sum,
    /// Who is here: whoever is at work first, then whoever has made the most.
    pub agents: Vec<Own>,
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
            let mut made: Vec<(usize, String, Sum)> = vec![];
            for (person, name, sum) in contributions(&people, None)? {
                made.push((find(person.as_deref()), name, sum));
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
                let changes = made.iter().filter(|(_, name, _)| *name == face.name).map(|(.., sum)| sum.changes).sum();
                here.push((find(owner.as_deref()), Own { face, does, changes }));
            }
            for (at, _, sum) in made {
                let all = &mut members[at].sum;
                (all.changes, all.added, all.removed) = (all.changes + sum.changes, all.added + sum.added, all.removed + sum.removed);
            }
            here.sort_by_key(|(_, own)| (own.does.is_empty(), std::cmp::Reverse(own.changes)));
            here.into_iter().for_each(|(at, own)| members[at].agents.push(own));
            members.sort_by_key(|m| std::cmp::Reverse(m.sum.changes));
            Ok(members)
        })
    }
}
