//! What the hub does with one file, without the hub: agents write at the same place of a file that
//! was empty, move what is there, leave half of a marker, save, land, go on while that is under way, and
//! have a second directory. Every line has to be on trunk exactly once in the end, in whatever order all
//! of that happens.

use std::collections::HashSet;
use knujia_core::merge::{Labels, has_markers, merge_text};

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides as u64) as usize
    }
}

/// The merge, and whether it collided.
fn merge(base: &str, yours: &str, trunk: &str) -> (String, bool) {
    if yours == trunk || base == trunk {
        return (yours.into(), false);
    }
    if base == yours {
        return (trunk.into(), false);
    }
    let merged = merge_text(base.as_bytes(), yours.as_bytes(), trunk.as_bytes(), &Labels::default());
    (String::from_utf8(merged.text).unwrap(), !merged.regions.is_empty())
}

const OPEN: &str = "<<<<<<< yours: ";
const CLOSE: &str = ">>>>>>> theirs: ";

/// The text in pieces: lines outside of collisions, and of every collision trunk's lines and then
/// yours. Half of one is text.
fn pieces(text: &str) -> Vec<(bool, Vec<&str>)> {
    let lines: Vec<&str> = text.lines().collect();
    let (mut pieces, mut done) = (vec![], 0);
    for close in (0..lines.len()).filter(|i| lines[*i].starts_with(CLOSE)) {
        let block = &lines[done..close];
        let last = |marker: &str, before: usize| block[..before].iter().rposition(|line| line.starts_with(marker));
        let whole = (0..block.len()).rev().filter(|split| block[*split] == "=======").find_map(|split| {
            let base = last("||||||| before", split)?;
            Some((last(OPEN, base)?, base, split))
        });
        let Some((open, base, split)) = whole else { continue };
        pieces.push((false, block[..open].to_vec()));
        pieces.push((true, [&block[split + 1..], &block[open + 1..base]].concat()));
        done = close + 1;
    }
    pieces.push((false, lines[done..].to_vec()));
    pieces
}

/// Whether a line is there twice outside of collisions, or a collision is inside the markers of another
/// one: then an end is left over, and nobody writes only that. With half of a marker about, nobody can
/// tell what is outside.
fn is_wrong(text: &str) -> bool {
    let outside: Vec<&str> = pieces(text).into_iter().filter(|(collided, _)| !collided).flat_map(|(_, lines)| lines).collect();
    let mut seen = HashSet::new();
    let twice = outside.iter().any(|line| !is_marker(line) && !seen.insert(*line));
    outside.iter().any(|line| line.starts_with(CLOSE)) || twice && !outside.iter().any(|line| line.starts_with(OPEN))
}

fn is_marker(line: &str) -> bool {
    line.starts_with(OPEN) || line.starts_with(CLOSE) || line == "||||||| before" || line == "======="
}

fn is_marked(text: &str) -> bool {
    has_markers(text.as_bytes())
}

/// Work of an agent, as in `work.rs`.
#[derive(Clone, Debug, Default)]
struct Work {
    base: String,
    tree: String,
    over: bool,
    /// Edits that belong to no task.
    loose: bool,
    /// What it has handed in and has not landed: its base, and what it is.
    handed: Option<(String, String)>,
    /// That was only a step.
    more: bool,
    /// What it has become a part of.
    went_to: Option<usize>,
}

/// A directory: what the hub last saw in it, what is in it now, and the work it is for.
#[derive(Clone, Debug, Default)]
struct Desk {
    since: String,
    text: String,
    home: Option<usize>,
}

#[derive(Debug, Default)]
struct Agent {
    works: Vec<Work>,
    current: Option<usize>,
    desks: Vec<Desk>,
}

impl Agent {
    fn open(&mut self, work: Work) -> usize {
        self.works.push(work);
        self.works.len() - 1
    }

    fn blank(&self, trunk: &str) -> Work {
        Work { base: trunk.into(), tree: trunk.into(), loose: true, ..Work::default() }
    }

    /// `renew` in `work.rs`.
    fn renewed(&self, at: usize, trunk: &str) -> (Work, bool) {
        let w = &self.works[at];
        let (tree, collided) = merge(&w.base, &w.tree, trunk);
        (Work { base: trunk.into(), tree, ..w.clone() }, collided)
    }

    fn renew(&mut self, at: usize, trunk: &str) {
        self.works[at] = self.renewed(at, trunk).0;
    }

    fn go_to(&mut self, at: usize, trunk: &str) {
        let loose = self.current.replace(at).filter(|now| *now != at && !self.works[*now].over && self.works[*now].loose);
        let Some(loose) = loose else { return };
        let (to, from) = (self.renewed(at, trunk), self.renewed(loose, trunk));
        let (tree, collided) = merge(&from.0.base, &from.0.tree, &to.0.tree);
        if !collided && !to.1 && !from.1 {
            (self.works[loose].over, self.works[loose].went_to) = (true, Some(at));
            self.works[at] = Work { tree, ..to.0 };
        }
    }

    /// `take` and `place` in `desk.rs`. The answer may get lost.
    fn call(&mut self, desk: usize, trunk: &str, lost: bool) {
        self.take(desk, trunk);
        if !lost {
            self.place(desk, trunk);
        }
    }

    fn take(&mut self, desk: usize, trunk: &str) {
        let Desk { since, text, mut home } = self.desks[desk].clone();
        while let Some(on) = home.and_then(|home| self.works[home].went_to) {
            home = Some(on);
        }
        self.desks[desk].since = text.clone();
        let current = self.current.filter(|now| !self.works[*now].over);
        let home = home.filter(|home| !self.works[*home].over).or(current.filter(|now| self.works[*now].loose || home.is_none()));
        if since == text {
            return;
        }
        let home = home.unwrap_or_else(|| {
            let new = self.open(self.blank(trunk));
            self.current = current.or(Some(new));
            new
        });
        self.desks[desk].home = Some(home);
        let w = &mut self.works[home];
        w.tree = if w.tree == since { text } else { merge(&since, &text, &w.tree).0 };
    }

    fn place(&mut self, desk: usize, trunk: &str) {
        let home = self.current.filter(|now| !self.works[*now].over);
        let text = home.map_or(trunk, |home| &self.works[home].tree).to_string();
        self.desks[desk] = Desk { since: text.clone(), text, home };
    }

    fn at(&self) -> Option<usize> {
        self.current.filter(|now| !self.works[*now].over)
    }

    fn save(&mut self, trunk: &str) {
        if let Some(at) = self.at().filter(|at| !is_marked(&self.works[*at].tree)) {
            self.renew(at, trunk);
        }
    }

    fn land(&mut self, trunk: &str, more: bool) {
        let Some(at) = self.at() else { return };
        let w = &self.works[at];
        if w.base == w.tree || is_marked(&w.tree) {
            return;
        }
        if merge(&w.base, &w.tree, trunk).1 {
            return self.renew(at, trunk);
        }
        let w = &mut self.works[at];
        (w.handed, w.loose, w.more) = (Some((w.base.clone(), w.tree.clone())), false, more);
    }

    /// Something new, or what it has begun before.
    fn start(&mut self, trunk: &str, new: bool) {
        let open = |w: &Work| !w.over && w.handed.is_none() && w.tree != w.base;
        let begun = (!new).then(|| (0..self.works.len()).find(|at| open(&self.works[*at]))).flatten();
        let at = begun.or(self.at().filter(|at| self.works[*at].loose)).unwrap_or_else(|| self.open(self.blank(trunk)));
        if begun.is_none() {
            self.works[at].loose = false;
            let (renewed, collided) = self.renewed(at, trunk);
            if !collided {
                self.works[at] = renewed;
            }
        }
        self.go_to(at, trunk);
    }

    /// Whether what this work has handed in is on trunk now, or came back. `landed` in `work.rs`.
    fn arrive(&mut self, at: usize, trunk: &mut String) {
        let Some((base, handed)) = self.works[at].handed.take() else { return };
        let (tree, collided) = merge(&base, &handed, trunk);
        if collided {
            if !is_marked(&self.works[at].tree) {
                self.renew(at, trunk);
            }
            return;
        }
        *trunk = tree;
        let w = &mut self.works[at];
        let (handed, _) = merge(&base, &handed, &w.base);
        (w.tree, w.base) = (merge(&handed, &w.tree, trunk).0, trunk.clone());
        if !w.more {
            // What is left belongs to no task.
            (w.over, w.loose) = (w.tree == w.base, w.tree != w.base);
        }
    }
}

/// What an agent makes of a collision: both, trunk's first. If two directories settled one collision in
/// another order, or a line has moved, it is in two places, and the agent keeps one of them.
fn keep_both(text: &str) -> String {
    let mut seen = HashSet::new();
    let lines = pieces(text).into_iter().flat_map(|(_, lines)| lines).filter(|line| !is_marker(line) && seen.insert(*line));
    lines.map(|line| format!("{line}\n")).collect()
}

/// A day of three agents, of which one has two directories. What went wrong, if anything.
fn day(seed: u64, tell: bool) -> Result<(), String> {
    let tail = std::env::var("SEED").map_or(6, |_| usize::MAX);
    let mut dice = Dice(seed);
    let mut trunk = String::new();
    let mut agents: Vec<Agent> = [2, 1, 1].map(|desks| Agent { desks: vec![Desk::default(); desks], ..Agent::default() }).into();
    let (mut lines, mut log) = (vec![], vec![]);
    let steps = 4 + dice.roll(30);
    for step in 0..steps + 600 {
        let quiet = |a: &Agent| a.works.iter().all(|w| w.over || w.handed.is_none() && w.tree == w.base) && a.desks.iter().all(|d| d.text == d.since);
        if step >= steps && agents.iter().all(quiet) {
            break;
        }
        let who = dice.roll(agents.len());
        let desk = dice.roll(agents[who].desks.len());
        let agent = &mut agents[who];
        let evening = step >= steps;
        let what = if evening { [5, 7, 10, 8][step % 4] } else { dice.roll(12) };
        let lost = !evening && dice.roll(8) == 0;
        match what {
            0..=3 => {
                let line = format!("{who}-{desk}-{step}");
                let text = keep_both(&agent.desks[desk].text);
                let mut all: Vec<&str> = text.lines().collect();
                if !all.is_empty() && dice.roll(4) == 0 {
                    let moved = all.remove(dice.roll(all.len()));
                    all.insert(dice.roll(all.len() + 1), moved);
                }
                let at = dice.roll(all.len() + 1);
                all.insert(at, &line);
                if dice.roll(32) == 0 {
                    all.splice(at..at, ["<<<<<<< yours: Ann", "||||||| before"]);
                }
                agent.desks[desk].text = all.iter().map(|line| format!("{line}\n")).collect();
                lines.push(line);
            }
            4 | 5 => {
                agent.take(desk, &trunk);
                agent.save(&trunk);
                if !lost {
                    agent.place(desk, &trunk);
                }
                agent.desks[desk].text = keep_both(&agent.desks[desk].text);
            }
            6 | 7 => {
                agent.take(desk, &trunk);
                agent.land(&trunk, dice.roll(3) == 0);
                if !lost {
                    agent.place(desk, &trunk);
                }
            }
            8 if evening || dice.roll(2) == 0 => {
                agent.take(desk, &trunk);
                agent.start(&trunk, !evening && dice.roll(2) == 0);
                if !lost {
                    agent.place(desk, &trunk);
                }
            }
            8 => agent.call(desk, &trunk, lost),
            _ => {
                let at = if evening { (0..agent.works.len()).find(|at| agent.works[*at].handed.is_some()).unwrap_or(0) } else { dice.roll(agent.works.len().max(1)) };
                if at < agent.works.len() {
                    agent.arrive(at, &mut trunk);
                }
            }
        }
        if tell {
            let mut told = format!("{step}: agent {who}, directory {desk}, does {what}, lost: {lost}\n  trunk {trunk:?}");
            for (at, w) in agents[who].works.iter().enumerate().filter(|(at, w)| !w.over && (w.tree != w.base || w.handed.is_some() || agents[who].current == Some(*at))) {
                told += &format!("\n  work {at}{} {:?} on {:?}, handed in {:?}", if agents[who].current == Some(at) { ", current," } else { "" }, w.tree, w.base, w.handed);
            }
            for d in &agents[who].desks {
                told += &format!("\n  directory for {:?}: {:?}, was {:?}", d.home, d.text, d.since);
            }
            log.push(told);
        }
        let agent = &agents[who];
        let mut texts = agent.works.iter().filter(|w| !w.over).map(|w| &w.tree).chain(agent.desks.iter().map(|d| &d.text)).chain([&trunk]);
        if let Some(text) = texts.find(|text| is_wrong(text)) {
            return Err(format!("seed {seed}: something is there twice, or in markers inside of markers\n{text}{}", log[log.len().saturating_sub(tail)..].join("\n")));
        }
    }
    for line in &lines {
        if !trunk.lines().any(|there| there == line) {
            return Err(format!("seed {seed}: {line} is lost\n{trunk}{agents:#?}"));
        }
    }
    if is_marked(&trunk) { Err(format!("seed {seed}: marks on trunk\n{trunk}")) } else { Ok(()) }
}

/// `DAYS=1000000 cargo test -p knujia-core --release --test same_place` has more, `SEED=17` only that one.
#[test]
fn what_agents_add_at_one_place_is_there_exactly_once() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let days = number("SEED").map_or(0..number("DAYS").unwrap_or(200), |seed| seed..seed + 1);
    let threads = if days.end - days.start > 1000 { 4 } else { 1 };
    let wrong = |thread| days.clone().skip(thread).step_by(threads).filter(|seed| day(*seed, false).is_err()).collect::<Vec<u64>>();
    let wrong = std::thread::scope(|scope| {
        let all: Vec<_> = (0..threads).map(|thread| {
            let wrong = &wrong;
            scope.spawn(move || wrong(thread))
        }).collect();
        all.into_iter().flat_map(|one| one.join().unwrap()).collect::<Vec<u64>>()
    });
    let shortest = wrong.iter().take(200).map(|seed| day(*seed, true).unwrap_err()).min_by_key(String::len);
    assert!(wrong.is_empty(), "{} of {days:?} went wrong, the shortest:\n{}", wrong.len(), shortest.unwrap_or_default());
}
