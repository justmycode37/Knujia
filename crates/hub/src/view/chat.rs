//! The chat of a project as its page shows it: what somebody says stands together, and what agents only
//! say to each other is folded.

use super::{Faces, MINUTE, first_line, short};
use crate::chat::{self, Said};
use crate::project::{Project, View};
use crate::rows::Point;
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::Millis;

/// So many messages are on one page.
const MANY: usize = 100;
/// Cap on one opened fold so a hostile range stays bounded.
const FOLD_MOST: usize = 1000;
/// What somebody says within this time belongs together.
const TOGETHER: Millis = 10 * MINUTE;

#[derive(Debug)]
pub struct Talk {
    pub parts: Vec<Part>,
    /// Where it goes on to the past.
    pub older: Option<MessageId>,
}

#[derive(Debug)]
pub enum Part {
    /// By one of them, one after the other.
    Open(Vec<Line>),
    /// Agents among themselves.
    Between(Vec<Line>),
}

#[derive(Debug)]
pub struct Line {
    pub id: MessageId,
    pub by: Somebody,
    pub text: String,
    /// Who is meant by an `@name` in the text, and how it is written there.
    pub names: Vec<(String, Somebody)>,
    pub about: Vec<About>,
    pub points: Vec<Point>,
    /// Whose words it answers, and how they begin, unless they stand right above.
    pub answers: Option<(MessageId, String, String)>,
    pub at: Millis,
    /// Who is addressed and hasn't read it yet.
    pub waits_for: Vec<String>,
    pub is_for_me: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Somebody {
    pub name: String,
    /// What an agent looks like. A person has none.
    pub n: Option<u32>,
    /// Whose agent it is, if there is more than one person.
    pub owner: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct About {
    /// "C12", "T4", a file.
    pub word: String,
    pub title: String,
    pub change: Option<ChangeId>,
}

impl Project {
    /// Whom one can address: the people, and the agents that are here, whoever did something last first.
    pub fn names(&self) -> Result<Vec<Somebody>> {
        self.read(|view| {
            let people = Faces::read(view)?;
            let all = view.column::<String>("SELECT name FROM agents ORDER BY person DESC, seen DESC", ())?;
            all.iter().filter(|name| people.all.get(*name).is_none_or(|(_, agent)| self.is_here(&agent.name))).map(|name| Ok(people.somebody(name))).collect()
        })
    }

    /// The newest messages, or those before one. `me` has read them then.
    pub fn talk(&self, me: &str, before: Option<MessageId>) -> Result<Talk> {
        let (ids, talk) = self.read(|view| {
            let said = chat::page(view, before, MANY)?;
            let ids: Vec<_> = said.iter().map(|m| m.id).collect();
            let older = said.first().map(|m| m.id).filter(|_| said.len() == MANY);
            Ok((ids, Talk { parts: parts(view, me, said)?, older }))
        })?;
        self.saw(me, &ids)?;
        Ok(talk)
    }

    /// Messages from `from` through `to` (inclusive), oldest first. Only those are marked as read by `me`.
    pub fn fold(&self, me: &str, from: MessageId, to: MessageId) -> Result<Vec<Line>> {
        if from > to {
            return Ok(vec![]);
        }
        let (ids, lines) = self.read(|view| {
            let said = chat::between(view, from, to, FOLD_MOST)?;
            let ids: Vec<_> = said.iter().map(|m| m.id).collect();
            Ok((ids, lines(view, me, said)?.into_iter().map(|(line, _)| line).collect::<Vec<_>>()))
        })?;
        if !ids.is_empty() {
            self.saw(me, &ids)?;
        }
        Ok(lines)
    }

    /// The newest of what was said about a change or about work in line. `me` has read it then.
    pub fn said_about(&self, me: &str, thing: &Ref) -> Result<Vec<Part>> {
        let (ids, mut parts) = self.read(|view| {
            let mut said = chat::page_about(view, thing)?;
            said.drain(..said.len().saturating_sub(MANY));
            Ok((said.iter().map(|m| m.id).collect::<Vec<_>>(), parts(view, me, said)?))
        })?;
        // Whoever reads it there knows what it is about.
        let is_this = |about: &About| about.word == thing.to_string() || about.change.is_some_and(|id| *thing == Ref::Change(id));
        for Part::Open(lines) | Part::Between(lines) in &mut parts {
            lines.iter_mut().for_each(|line| line.about.retain(|about| !is_this(about)));
        }
        self.saw(me, &ids)?;
        Ok(parts)
    }
}

impl Faces<'_> {
    fn somebody(&self, name: &str) -> Somebody {
        let owner = self.all.get(name).filter(|_| !self.is_one_persons).map(|(_, agent)| agent.owner.clone()).filter(|owner| !owner.is_empty());
        Somebody { name: name.into(), n: self.n(name), owner }
    }
}

/// What was said, and whether it is between agents.
fn lines(view: &View, me: &str, said: Vec<Said>) -> Result<Vec<(Line, bool)>> {
    let people = Faces::read(view)?;
    let mut lines: Vec<(Line, bool)> = Vec::with_capacity(said.len());
    for m in said {
        // "@talk" is opus-talk, if there is only one.
        let names = m.names.iter().map(|(written, name)| (written.clone(), people.somebody(name))).collect::<Vec<_>>();
        let is_between = is_between_agents(view, &m, &names)?;
        let mut line = line(view, &people, me, m, names)?;
        // What stands right above needs no quote.
        if line.answers.as_ref().is_some_and(|(id, ..)| lines.last().is_some_and(|(above, was)| above.id == *id && *was == is_between)) {
            line.answers = None;
        }
        lines.push((line, is_between));
    }
    Ok(lines)
}

fn parts(view: &View, me: &str, said: Vec<Said>) -> Result<Vec<Part>> {
    let mut parts: Vec<Part> = vec![];
    for (line, is_between) in lines(view, me, said)? {
        match parts.last_mut() {
            Some(Part::Between(lines)) if is_between => lines.push(line),
            Some(Part::Open(lines)) if !is_between && lines.last().is_some_and(|l| l.by == line.by && line.at - l.at < TOGETHER) => lines.push(line),
            _ => parts.push(if is_between { Part::Between(vec![line]) } else { Part::Open(vec![line]) }),
        }
    }
    Ok(parts)
}

/// What no person has to read: it is by an agent, and for some other agents.
fn is_between_agents(view: &View, m: &Said, names: &[(String, Somebody)]) -> Result<bool> {
    if m.by.is_person || m.is_for_all || names.iter().any(|(_, who)| who.n.is_none()) {
        return Ok(false);
    }
    m.answers.as_ref().map_or(Ok(true), |quote| Ok(!view.is_person(&quote.by)?))
}

fn line(view: &View, people: &Faces, me: &str, m: Said, names: Vec<(String, Somebody)>) -> Result<Line> {
    let mut waits_for: Vec<String> = names.iter().map(|(_, who)| who.name.clone()).filter(|name| *name != m.by.name && !m.read_by.contains(name)).collect();
    waits_for.dedup();
    Ok(Line {
        id: m.id,
        is_for_me: m.by.name != me && (names.iter().any(|(_, who)| who.name == me) || m.answers.as_ref().is_some_and(|quote| quote.by == me)),
        names,
        about: m.about.into_iter().map(|thing| about(view, thing)).collect::<Result<_>>()?,
        answers: m.answers.map(|quote| (quote.id, quote.by, short(first_line(&quote.text), 120))),
        by: people.somebody(&m.by.name),
        points: m.points,
        text: m.text,
        at: m.at,
        waits_for,
    })
}

fn about(view: &View, word: String) -> Result<About> {
    let found = match parse_ref(&word) {
        Some(Ref::Change(id)) => view.get_change(id).map(|c| (c.summary, Some(id))),
        Some(Ref::Task(id)) => view.task(id).map(|t| (t.title, None)),
        Some(Ref::Submission(id)) => view.submission(id).map(|s| (s.summary, s.change)),
        _ => Ok(Default::default()),
    };
    // A path can look like a number: a directory "S9".
    let (title, change) = found.or_else(|e| if e.status == 404 { Ok(Default::default()) } else { Err(e) })?;
    Ok(About { word, title: short(first_line(&title), 80), change })
}
