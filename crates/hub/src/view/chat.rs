//! The chat of a project as its page shows it: what somebody says stands together, and what agents only
//! say to each other is folded.

use super::{Faces, MINUTE, first_line, short};
use crate::chat::{self, Said};
use crate::project::{Project, View};
use crate::talk;
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::Millis;

/// So many messages are on one page.
const MANY: usize = 100;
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
            all.iter().filter(|name| people.all.get(*name).is_none_or(|(_, agent)| self.is_here(&agent.name))).map(|name| people.somebody(name)).collect()
        })
    }

    /// The newest messages, or those before one. `me` has read them then.
    pub fn talk(&self, me: &str, before: Option<MessageId>) -> Result<Talk> {
        let (said, talk) = self.read(|view| {
            let said = chat::page(view, before, MANY)?;
            let ends = said.first().map(|m| m.id).zip(said.last().map(|m| m.id));
            let older = said.first().map(|m| m.id).filter(|_| said.len() == MANY);
            Ok((ends, Talk { parts: parts(view, me, said)?, older }))
        })?;
        if let Some((first, last)) = said {
            self.saw(me, first, last)?;
        }
        Ok(talk)
    }
}

impl Faces<'_> {
    /// Then nobody has to be told whose an agent is.
    fn is_one_persons(&self) -> Result<bool> {
        Ok(self.view.value::<i64>("SELECT count(*) FROM agents WHERE person", ())?.unwrap_or(0) < 2)
    }

    fn somebody(&self, name: &str) -> Result<Somebody> {
        Ok(Somebody { name: name.into(), n: self.n(name), owner: if self.is_one_persons()? { None } else { talk::owner(self.view, name)? } })
    }
}

fn parts(view: &View, me: &str, said: Vec<Said>) -> Result<Vec<Part>> {
    let people = Faces::read(view)?;
    let mut parts: Vec<Part> = vec![];
    let mut above = None;
    for m in said {
        // "@talk" is opus-talk, if there is only one.
        let mut names = vec![];
        for written in &m.names {
            if let Some(agent) = talk::somebody(view, written)? {
                names.push((written.clone(), people.somebody(&agent.name)?));
            }
        }
        let is_between = is_between_agents(view, &m, &names)?;
        let mut line = line(view, &people, me, m, names)?;
        // What stands right above needs no quote.
        if line.answers.as_ref().is_some_and(|(id, ..)| above == Some((*id, is_between))) {
            line.answers = None;
        }
        above = Some((line.id, is_between));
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
    // "@all" is nobody's name.
    let is_for_all = talk::mentions(&m.text).len() > names.len() || (names.is_empty() && m.answers.is_none() && m.about.is_empty());
    if m.by.is_person || is_for_all || names.iter().any(|(_, who)| who.n.is_none()) {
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
        by: people.somebody(&m.by.name)?,
        text: m.text,
        at: m.at,
        waits_for,
    })
}

fn about(view: &View, word: String) -> Result<About> {
    let (title, change) = match parse_ref(&word) {
        Some(Ref::Change(id)) => (view.get_change(id)?.summary, Some(id)),
        Some(Ref::Task(id)) => (view.task(id)?.title, None),
        Some(Ref::Submission(id)) => view.submission(id).map(|s| (s.summary, s.change))?,
        _ => (String::new(), None),
    };
    Ok(About { word, title: short(first_line(&title), 80), change })
}
