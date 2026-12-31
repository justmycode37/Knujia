//! Everything at once, in any order: no edit may get lost.

use crate::world::{Agent, World};
use knujia_core::objects::{Source, files};
use serde_json::json;
use std::collections::BTreeSet;
use std::env::var;
use std::ops::Range;

/// Random numbers that are the same every time.
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides as u64) as usize
    }
}

/// A few in a normal test run. `STORMS=1000 cargo test -p knujia-hub storm` has more of them, and
/// `SEED=17` only that one.
pub fn storms() -> Range<u64> {
    let number = |name| var(name).ok().and_then(|n| n.parse().ok());
    number("SEED").map_or(0..number("STORMS").unwrap_or(5), |seed| seed..seed + 1)
}

/// Writes a line that nobody else ever writes, somewhere.
pub fn edit(who: &mut Agent, dice: &mut Dice, word: &str) {
    // Nobody writes into the middle of a conflict.
    who.keep_both();
    let path = match who.files.keys().nth(dice.roll(who.files.len() + 2)) {
        Some(path) => path.clone(),
        None => format!("{}/{word}.txt", ["src", "docs"][dice.roll(2)]),
    };
    let text = if who.files.contains_key(&path) { who.read(&path) } else { String::new() };
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(dice.roll(lines.len() + 1), word);
    who.write(&path, &(lines.join("\n") + "\n"));
}

fn rename(who: &mut Agent, dice: &mut Dice, word: &str) {
    if let Some(path) = who.files.keys().nth(dice.roll(who.files.len().max(1))).cloned() {
        let file = who.files.remove(&path).unwrap();
        who.files.insert(format!("moved/{word}.txt"), file);
    }
}

fn settle(who: &mut Agent) {
    who.ok("save", json!({}));
    who.keep_both();
}

/// Lands what somebody has, and closes what turned out to need no edits. `false` if there is nothing.
fn finish_something(who: &mut Agent) -> bool {
    settle(who);
    if who.call("land", json!({ "summary": "The end", "why": "-" })).is_ok() {
        return true;
    }
    let begun = who.ok("start", json!({}));
    if let Some((task, _)) = begun["task"].as_str().and_then(|task| task.split_once(' '))
        && begun["so_far"].get("edited").is_none()
        && begun.get("goes_on_from").is_none()
    {
        // In her other directory ann may have edited something for it since. Then the next round lands that.
        if let Err(e) = who.call("task", json!({ "task": task, "state": "done", "note": "Nothing to change." })) {
            assert!(e.is("not_landed"), "{e:?}");
        }
    }
    begun.get("nothing").is_none()
}

fn storm(seed: u64, renames: bool, timeouts: bool) {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("src/b.txt", "1\n2\n3\n"), ("src/c.txt", "")]);
    let mut dice = Dice(seed);
    let mut team: Vec<Agent> = ["ann", "ben", "cid"].iter().map(|name| world.agent(name)).collect();
    // Ann has two directories.
    team.push(team[0].elsewhere());
    let mut words = BTreeSet::new();
    for step in 0..150 {
        let at = dice.roll(team.len());
        let who = &mut team[at];
        let word = format!("{}-{step}", who.who.name);
        match dice.roll(20) {
            0..=8 => {
                edit(who, &mut dice, &word);
                words.insert(word);
            }
            9 if renames => rename(who, &mut dice, &word),
            10 => _ = who.call("start", json!({ "what": word })),
            11 => _ = who.call("start", json!({})),
            12 => _ = who.save(),
            13 => settle(who),
            14 | 15 => {
                settle(who);
                _ = who.call("land", json!({ "summary": word, "why": "-", "more": dice.roll(3) == 0 }));
            }
            16 if dice.roll(3) > 0 => who.keep(),
            16 => _ = who.ok("keep", json!({})),
            17 => _ = who.lost(&word, ["save", "keep"][dice.roll(2)], json!({})),
            18 => _ = who.lost(&word, "start", json!({ "what": word })),
            19 if timeouts => world.time_out(),
            _ => {}
        }
    }
    // The storm is over. Everybody finishes what they have, and then what others have left behind.
    let mut rounds = 0;
    while team.iter_mut().map(finish_something).filter(|more| *more).count() > 0 {
        rounds += 1;
        assert!(rounds < 200, "seed {seed}: this never ends");
    }
    let trunk: Vec<String> = world.trunk().values().flat_map(|text| text.lines().map(String::from)).collect();
    // If somebody took over, the late edits of the other one are in the work they were made in.
    let left = world.project.read(|view| {
        let mut lines = BTreeSet::new();
        for tree in view.column("SELECT tree FROM workspaces WHERE state = 'lost'", ())? {
            for file in files(view, tree)?.values() {
                lines.extend(String::from_utf8_lossy(&view.blob(file.hash)?).lines().map(String::from));
            }
        }
        Ok(lines)
    });
    let left = left.unwrap();
    for word in &words {
        let times = trunk.iter().filter(|line| *line == word).count();
        assert!(times > 0 || timeouts && left.contains(word), "seed {seed}: {word} is gone");
        // A small file that somebody renamed and somebody else edited may end up in both places.
        assert!(times < 2 || renames, "seed {seed}: {word} is there {times} times");
    }
}

#[test]
fn nothing_gets_lost_or_doubled_in_a_storm() {
    storms().for_each(|seed| storm(seed, false, false));
}

#[test]
fn nothing_gets_lost_when_files_move() {
    storms().for_each(|seed| storm(seed, true, false));
}

#[test]
fn nothing_gets_lost_when_agents_disappear() {
    storms().for_each(|seed| storm(seed, true, true));
}

/// A person edits in their own folder, while agents land, and now and then take that along.
fn beside_a_person(seed: u64, renames: bool) {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("src/b.txt", "1\n2\n3\n"), ("src/c.txt", "")]);
    let mut dice = Dice(seed);
    let mut eva = world.person("eva");
    let mut team = ["ann", "ben"].map(|name| world.agent(name));
    let mut words = vec![];
    for step in 0..120 {
        let (who, word) = (&mut team[dice.roll(2)], format!("word-{step}"));
        match dice.roll(14) {
            0..=2 => {
                edit(&mut eva, &mut dice, &word);
                words.push(word);
            }
            3 | 4 => _ = eva.ok("keep", json!({})),
            5 => _ = eva.lost("", "keep", json!({})),
            6 if renames => rename(if dice.roll(2) == 0 { who } else { &mut eva }, &mut dice, &word),
            6..=8 => {
                edit(who, &mut dice, &word);
                words.push(word);
            }
            9 | 10 => {
                if who.start(&word).get("not_on_trunk").is_some() {
                    who.ok("undo", json!({ "what": ".", "at": "eva" }));
                }
            }
            _ => _ = finish_something(who),
        }
        assert!(!eva.files.keys().any(|path| eva.read(path).contains("<<<<<<<")), "seed {seed}: nobody writes both versions into a person's files");
    }
    for who in &mut team {
        while finish_something(who) {}
    }
    // What is still in the way gets settled by the next one who does something for her.
    eva.ok("keep", json!({}));
    team[0].start("The rest");
    _ = team[0].call("undo", json!({ "what": ".", "at": "eva" }));
    while finish_something(&mut team[0]) {}
    eva.ok("keep", json!({}));
    let trunk = world.trunk();
    let has: Vec<String> = eva.files.keys().map(|path| (path.clone(), eva.read(path))).filter(|(path, text)| trunk.get(path) != Some(text)).map(|(path, _)| path).collect();
    let differ = |path: &String| format!("\n{path}: she has {:?}, and trunk has {:?}", eva.read(path), trunk.get(path));
    assert!(has.is_empty(), "seed {seed}: not everything is as on trunk:{}", has.iter().map(differ).collect::<String>());
    let lines: Vec<&str> = trunk.values().flat_map(|text| text.lines()).collect();
    for word in &words {
        let times = lines.iter().filter(|line| *line == word).count();
        assert!(times == 1 || renames && times > 1, "seed {seed}: {word} is there {times} times");
    }
}

#[test]
fn nothing_gets_lost_or_doubled_in_a_persons_folder() {
    storms().for_each(|seed| beside_a_person(seed, false));
}

#[test]
fn nothing_gets_lost_in_a_persons_folder_when_files_move() {
    storms().for_each(|seed| beside_a_person(seed, true));
}
