//! The chat of a project as its page shows it: what somebody says stands together, an answer stands below what
//! it answers, and what agents only say to each other is folded.
//!
//! A talk stands where its newest message would stand, and so does every branch of it. So the newest of all is
//! always the last on the page, where people read, and nobody misses an answer to something far above.

use super::{Faces, MINUTE, first_line, short};
use crate::chat::{self, Said};
use crate::project::{Project, View};
use crate::rows::Point;
use knujia_core::Result;
use knujia_core::ids::*;
use knujia_core::time::Millis;
use std::collections::HashMap;

/// So many messages are on one page.
const MANY: usize = 100;
/// Cap on one opened fold so a hostile range stays bounded.
const FOLD_MOST: usize = 1000;
/// What somebody says within this time belongs together.
const TOGETHER: Millis = 10 * MINUTE;
/// So many steps an answer is moved in at most, or a phone has no room for its words.
const DEEP: usize = 4;

#[derive(Debug)]
pub struct Talk {
    pub parts: Vec<Part>,
    /// Where it goes on to the past.
    pub older: Option<MessageId>,
}

#[derive(Debug)]
pub enum Part {
    /// By one of them, one after the other, all below the same.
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
    /// Whose words it answers, and how they begin, unless one sees that from where it stands.
    pub answers: Option<(MessageId, String, String)>,
    /// It stands below the words of somebody: so many steps in, and who that is.
    pub below: Option<(usize, String)>,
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
            // What stands open meanwhile isn't in it.
            let mut lines: Vec<Line> = lines(view, me, chat::between(view, from, to, FOLD_MOST)?)?.into_iter().filter_map(|(line, is_between)| is_between.then_some(line)).collect();
            quote(&mut lines);
            Ok((lines.iter().map(|l| l.id).collect::<Vec<_>>(), lines))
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
        lines.push((line(view, &people, me, m, names)?, is_between));
    }
    Ok(lines)
}

/// In a fold one stands after the other, and what stands right above needs no quote.
fn quote(lines: &mut [Line]) {
    let mut above = None;
    for line in lines {
        line.answers.take_if(|(id, ..)| above == Some(*id));
        above = Some(line.id);
    }
}

/// What somebody says one after the other, and what answers it.
struct Block {
    lines: Vec<Line>,
    by: String,
    last: MessageId,
    above: Option<usize>,
    below: Vec<usize>,
    /// The newest in it and below it.
    newest: MessageId,
}

fn parts(view: &View, me: &str, said: Vec<Said>) -> Result<Vec<Part>> {
    let (mut blocks, mut at): (Vec<Block>, HashMap<MessageId, usize>) = Default::default();
    let mut between = vec![];
    let mut is_open = false;
    for (line, is_between) in lines(view, me, said)? {
        let goes_on = std::mem::replace(&mut is_open, !is_between);
        if is_between {
            between.push(line);
            continue;
        }
        // An answer is younger than what it answers, so that has its block already, or is on another page.
        let above = line.answers.as_ref().and_then(|(id, ..)| at.get(id).copied());
        let (n, newest) = (blocks.len(), line.id);
        match blocks.last_mut() {
            Some(block) if goes_on && block.above == above && block.lines.last().is_some_and(|l| l.by == line.by && line.at - l.at < TOGETHER) => {
                at.insert(newest, n - 1);
                (block.last, block.newest) = (newest, newest);
                block.lines.push(line);
            }
            _ => {
                at.insert(newest, n);
                blocks.push(Block { by: line.by.name.clone(), last: newest, lines: vec![line], above, below: vec![], newest });
            }
        }
    }
    for i in (0..blocks.len()).rev() {
        if let Some(above) = blocks[i].above {
            blocks[above].newest = blocks[above].newest.max(blocks[i].newest);
            blocks[above].below.push(i);
        }
    }
    // The newest is the first on the pile, and so the last on the page.
    let mut talks: Vec<usize> = (0..blocks.len()).filter(|i| blocks[*i].above.is_none()).collect();
    talks.sort_by_key(|i| blocks[*i].newest);
    let mut between = between.into_iter().peekable();
    let mut parts = vec![];
    for talk in talks {
        let before: Vec<Line> = std::iter::from_fn(|| between.next_if(|l| l.id < blocks[talk].newest)).collect();
        fold(&mut parts, before);
        let (mut pile, mut right_above) = (vec![(talk, 0)], None);
        while let Some((i, deep)) = pile.pop() {
            let mut below = std::mem::take(&mut blocks[i].below);
            below.sort_by_key(|i| std::cmp::Reverse(blocks[*i].newest));
            pile.extend(below.into_iter().map(|i| (i, deep + 1)));
            let mut lines = std::mem::take(&mut blocks[i].lines);
            if let Some((above, last, who)) = blocks[i].above.map(|above| (above, blocks[above].last, blocks[above].by.clone())) {
                for line in &mut lines {
                    line.below = Some((deep.min(DEEP), who.clone()));
                    line.answers.take_if(|(id, ..)| *id == last && (deep <= DEEP || right_above == Some(above)));
                }
            }
            right_above = Some(i);
            parts.push(Part::Open(lines));
        }
    }
    fold(&mut parts, between.collect());
    Ok(parts)
}

fn fold(parts: &mut Vec<Part>, mut lines: Vec<Line>) {
    if !lines.is_empty() {
        quote(&mut lines);
        parts.push(Part::Between(lines));
    }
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
        below: None,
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
