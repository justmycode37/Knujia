//! Everything at once, in any order: no edit may get lost.

use super::mirror::repository;
use super::world::{Agent, World};
use knujia_core::Hash;
use knujia_core::objects::{Source, files};
use knujia_hub::rows::{WorkState, Workspace};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env::var;
use std::ops::Range;
use std::path::Path;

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

/// Takes out a line that somebody has written. `None` if there is none.
fn take_out(who: &mut Agent, dice: &mut Dice) -> Option<String> {
    let all: Vec<(String, String)> = who.files.keys().flat_map(|path| words_in([who.read(path)].iter()).into_iter().map(|word| (path.clone(), word.to_string())).collect::<Vec<_>>()).collect();
    let (path, word) = all.get(dice.roll(all.len().max(1)))?.clone();
    who.write(&path, &who.read(&path).lines().filter(|line| *line != word).map(|line| format!("{line}\n")).collect::<String>());
    Some(word)
}

/// Whether a line was ever between markers. Both sides of a conflict stay, so it may come back.
fn was_in_a_conflict(world: &World, word: &str) -> bool {
    let trees: Vec<Hash> = world.project.read(|view| view.column("SELECT DISTINCT tree FROM checkpoints", ())).unwrap();
    let is_in = |text: &String| text.split("<<<<<<< yours: ").skip(1).filter_map(|rest| rest.split(">>>>>>> theirs: ").next()).any(|sides| sides.lines().any(|line| line == word));
    trees.into_iter().any(|tree| world.files_of(tree).values().any(is_in))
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
    let (mut words, mut gone) = (BTreeSet::new(), BTreeSet::new());
    for step in 0..150 {
        let at = dice.roll(team.len());
        let who = &mut team[at];
        let word = format!("{}-{step}", who.who.name);
        match dice.roll(20) {
            0..=7 => {
                edit(who, &mut dice, &word);
                words.insert(word);
            }
            8 => {
                who.keep_both();
                gone.extend(take_out(who, &mut dice));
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
        assert!(times > 0 || gone.contains(word) || timeouts && left.contains(word), "seed {seed}: {word} is gone");
        if times > 0 && gone.contains(word) {
            assert!(renames || was_in_a_conflict(&world, word), "seed {seed}: {word} is back");
            continue;
        }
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

/// After every step, each line that ann has written is on trunk, in line, in her directory, or some reply has
/// said where it waits.
fn ann_knows_where_everything_is(seed: u64) {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("src/b.txt", "1\n2\n3\n"), ("src/c.txt", "")]);
    world.check("true");
    let mut dice = Dice(seed);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let (mut words, mut gone): (BTreeSet<String>, BTreeSet<String>) = Default::default();
    // What she has heard since a line was last in her directory.
    let mut heard: BTreeMap<String, String> = BTreeMap::new();
    let mut log = vec![];
    for step in 0..40 {
        let word = format!("ann-{step}");
        let what = dice.roll(20);
        let summary = json!({ "summary": word, "why": "-", "more": what == 9 });
        let reply = match what {
            0..=5 => {
                edit(&mut ann, &mut dice, &word);
                words.insert(word.clone());
                ann.ok("keep", json!({}))
            }
            6..=9 => {
                settle(&mut ann);
                ann.call("land", summary).unwrap_or_else(|e| e.to_json())
            }
            10 | 11 => ann.call("start", json!({ "what": word })).unwrap_or_else(|e| e.to_json()),
            12 => ann.ok("start", json!({})),
            13 => {
                ann.keep_both();
                // What she takes out in a review is only a proposal.
                if world.count("SELECT count(*) FROM workspaces w JOIN agents a ON a.workspace = w.id WHERE a.name = 'ann' AND w.review IS NOT NULL") == 0 {
                    gone.extend(take_out(&mut ann, &mut dice).filter(|word| words.remove(word)));
                }
                ann.ok("save", json!({}))
            }
            14 => {
                // Something of hers from before, or of ben's.
                let all = world.column("SELECT 'T' || id FROM tasks WHERE agent = 'ann' AND state = 'taken' UNION ALL SELECT 'S' || id FROM submissions WHERE state = 'open' AND agent = 'ben'");
                let one = all.get(dice.roll(all.len().max(1))).cloned().unwrap_or(word.clone());
                ann.call("start", json!({ "what": one })).unwrap_or_else(|e| e.to_json())
            }
            15 => ann.call("review", json!({ "verdict": (["approve", "changes"][dice.roll(2)]), "text": "-" })).unwrap_or_else(|e| e.to_json()),
            16 => {
                let mine = world.column("SELECT 'S' || id FROM submissions WHERE state = 'open' AND agent = 'ann' UNION ALL SELECT 'C' || id FROM changes WHERE agent = 'ben'");
                let one = mine.get(dice.roll(mine.len().max(1))).cloned().unwrap_or("S99".into());
                // What she has repaired for him goes with it.
                if let Some(id) = one.strip_prefix('C') {
                    let trees: Vec<Hash> = world.project.read(|view| view.column("SELECT tree FROM changes WHERE id IN (?1 - 1, ?1) ORDER BY id", (id,))).unwrap();
                    let [before, after] = [0, 1].map(|at| world.files_of(trees[at]));
                    let before = words_in(before.values());
                    words_in(after.values()).iter().filter(|word| !before.contains(word)).for_each(|word| _ = words.remove(*word));
                }
                ann.call("undo", json!({ "what": one, "why": "-" })).unwrap_or_else(|e| e.to_json())
            }
            17 | 18 => {
                settle(&mut ben);
                edit(&mut ben, &mut dice, &format!("ben-{step}"));
                _ = ben.call("land", json!({ "summary": word, "why": "-" }));
                ann.ok("keep", json!({}))
            }
            _ => {
                let _line = world.line();
                world.settled();
                ann.ok("save", json!({}))
            }
        };
        log.push(format!("{step}: {what} {reply}"));
        // What she repairs in a review is ben's from then on.
        let sql = "SELECT tree FROM submissions WHERE state = 'open' UNION SELECT tree FROM workspaces WHERE agent = 'ben' UNION SELECT tree FROM changes WHERE id = (SELECT max(id) FROM changes)";
        let safe: Vec<Hash> = world.project.read(|view| view.column(sql, ())).unwrap();
        let safe: BTreeSet<String> = safe.into_iter().flat_map(|tree| words_in(world.files_of(tree).values()).into_iter().map(String::from).collect::<Vec<_>>()).collect();
        let here = texts(&ann).concat();
        let is_here = |word: &str| here.lines().any(|line| line == word);
        let mut said = None;
        for word in &words.clone() {
            if is_here(word) || safe.contains(word) {
                heard.remove(word);
                continue;
            }
            // News wait for her next word.
            let said = said.get_or_insert_with(|| format!("{reply} {}", ann.ok("save", json!({}))));
            *heard.entry(word.clone()).or_default() += said;
            let holders = world.project.read(|view| {
                let mut found = vec![];
                for w in view.all::<Workspace>("WHERE agent = 'ann' AND state <> 'landed'", ())? {
                    if files(view, w.tree)?.values().any(|file| view.blob(file.hash).is_ok_and(|text| String::from_utf8_lossy(&text).lines().any(|line| line == word))) {
                        found.push(match (w.review, w.task) {
                            _ if w.state == WorkState::Closed => format!("{}.", w.id),
                            (Some(id), _) => format!("the review of {id} "),
                            (None, Some(task)) => format!("{task} "),
                            (None, None) => "edits without a task".into(),
                        });
                    }
                }
                Ok(found)
            });
            let holders = holders.unwrap();
            assert!(holders.iter().any(|name| heard[word].contains(name.as_str())), "seed {seed}, step {step}: nobody has said where {word} is, in {holders:?}, only {}\n{}", heard[word], log[log.len().saturating_sub(12)..].join("\n"));
            // What she repaired in a review and doesn't fit any more is for whoever wants it: both have heard where.
            if holders.iter().all(|name| name.starts_with('W')) {
                words.remove(word);
            }
        }
    }
    let _line = world.line();
    for round in 0.. {
        assert!(round < 60, "seed {seed}: this never ends");
        // What she has repaired for ben lands with his.
        let more = [&mut ann, &mut ben].map(|who| {
            // A review that is still open comes before everything else.
            _ = who.call("review", json!({ "verdict": "approve", "text": "-" }));
            world.settled();
            finish_something(who)
        });
        if more == [false; 2] {
            break;
        }
    }
    let trunk = world.trunk();
    let all = words_in(trunk.values());
    for word in &words {
        assert_eq!(all.iter().filter(|line| *line == word).count(), 1, "seed {seed}: {word}\n{}", log.join("\n"));
    }
    let back = gone.iter().find(|word| all.contains(&word.as_str()) && !was_in_a_conflict(&world, word));
    assert_eq!(back, None, "seed {seed}\n{}", log.join("\n"));
}

#[test]
fn whoever_edits_something_always_knows_where_it_is() {
    storms().for_each(ann_knows_where_everything_is);
}

/// Lines of one word each, in some files.
fn words_in<'a>(texts: impl Iterator<Item = &'a String>) -> Vec<&'a str> {
    texts.flat_map(|text| text.lines()).map(|line| line.trim_end_matches('!')).filter(|line| line.contains('-')).collect()
}

fn are_twice<'a>(lines: &[&str], words: &'a [String]) -> impl Iterator<Item = &'a String> {
    words.iter().filter(|word| lines.iter().filter(|line| *line == word).count() > 1)
}

fn texts(who: &Agent) -> Vec<String> {
    who.files.keys().map(|path| who.read(path)).collect()
}

/// Which file each word is in.
fn places(who: &Agent) -> BTreeMap<String, String> {
    who.files.keys().flat_map(|path| words_in([who.read(path)].iter()).into_iter().map(|word| (word.to_string(), path.clone())).collect::<Vec<_>>()).collect()
}

/// The words on trunk, and in what somebody is about to land.
fn on_its_way(world: &World, who: &Agent) -> BTreeSet<String> {
    let sql = "SELECT tree FROM submissions WHERE state = 'open' AND agent = ?1 UNION SELECT tree FROM changes WHERE id = (SELECT max(id) FROM changes)";
    let trees: Vec<Hash> = world.project.read(|view| view.column(sql, (&who.who.name,))).unwrap();
    trees.into_iter().flat_map(|tree| words_in(world.files_of(tree).values()).into_iter().map(String::from).collect::<Vec<_>>()).collect()
}

/// Settles conflicts like somebody who looks at them: what has moved is there once. `false` if there are none.
/// What it throws out goes to `twice`.
fn settle_well(who: &mut Agent, twice: &mut BTreeSet<String>) -> bool {
    if !texts(who).iter().any(|text| text.contains("<<<<<<<")) {
        return false;
    }
    who.keep_both();
    let mut seen = BTreeSet::new();
    for path in who.files.keys().cloned().collect::<Vec<_>>() {
        let text = who.read(&path);
        let mut is_first = |line: &str| !line.contains('-') || seen.insert(line.trim_end_matches('!').to_string());
        let (once, again): (Vec<&str>, Vec<&str>) = text.lines().partition(|line| is_first(line));
        twice.extend(again.iter().map(|line| line.trim_end_matches('!').to_string()));
        who.write(&path, &once.iter().map(|line| format!("{line}\n")).collect::<String>());
    }
    true
}

/// Does something with a line of eva's that somebody has taken along: throws it out, writes it anew, or puts
/// it somewhere else. Returns what is gone.
fn rework(who: &mut Agent, dice: &mut Dice, trunk: &[String]) -> Option<String> {
    let on_trunk = words_in(trunk.iter());
    let theirs: Vec<(String, String)> = who.files.keys().flat_map(|path| who.read(path).lines().map(|line| (path.clone(), line.to_string())).collect::<Vec<_>>()).collect();
    let theirs: Vec<_> = theirs.into_iter().filter(|(_, line)| line.starts_with("eva-") && !on_trunk.contains(&line.trim_end_matches('!'))).collect();
    let (path, line) = theirs.get(dice.roll(theirs.len().max(1)))?.clone();
    let how = dice.roll(6);
    let lines: Vec<String> = who.read(&path).lines().filter(|l| how == 0 || *l != line).map(|l| if *l == line { format!("{l}!") } else { l.into() }).collect();
    who.write(&path, &lines.iter().map(|l| format!("{l}\n")).collect::<String>());
    match how {
        0 => {}
        1 => return Some(line.trim_end_matches('!').into()),
        _ => {
            let to = who.files.keys().nth(dice.roll(who.files.len())).unwrap().clone();
            let mut lines: Vec<String> = who.read(&to).lines().map(String::from).collect();
            lines.insert(dice.roll(lines.len() + 1), line);
            who.write(&to, &lines.iter().map(|l| format!("{l}\n")).collect::<String>());
        }
    }
    None
}

/// Where eva has something that isn't on trunk, as whoever begins something reads it.
fn told_to_take(begun: &str) -> Option<&str> {
    begun.split("eva has edited").nth(1)?.split("undo . --at ").nth(1)?.split(['"', '.']).next()
}

/// What `git stash` does for one look, and `git stash pop` after it. If trunk has brought something meanwhile,
/// she leaves it at that. Returns what is gone then.
fn stash(world: &World, eva: &mut Agent) -> Vec<String> {
    eva.ok("keep", json!({}));
    let clean: Vec<Hash> = world.project.read(|view| view.column("SELECT base_tree FROM workspaces WHERE state = 'active' AND id = (SELECT workspace FROM agents WHERE name = 'eva')", ())).unwrap();
    let Some(clean) = clean.first().map(|tree| world.files_of(*tree)) else { return vec![] };
    let had = eva.files.clone();
    eva.files.clear();
    clean.iter().for_each(|(path, text)| eva.write(path, text));
    let away = eva.files.clone();
    eva.ok("keep", json!({}));
    if eva.files != away {
        let has = places(eva);
        return had.values().flat_map(|(_, text)| words_in([String::from_utf8_lossy(text).into_owned()].iter()).into_iter().map(String::from).collect::<Vec<_>>()).filter(|word| !has.contains_key(word)).collect();
    }
    eva.files = had;
    eva.ok("keep", json!({}));
    vec![]
}

/// A person edits in their own folder, puts that away for a moment, reviews, and now and then lands
/// something, while agents take it along, also from each other, rework it, give it back, disappear with it,
/// go back and forward, and go on with what others have begun.
fn beside_a_person(seed: u64, renames: bool) {
    // Of a tiny file nobody can tell whether it has moved.
    let more = if renames { ", and enough more to know this line again" } else { "" };
    let text = |lines: u32| (1..=lines).map(|line| format!("{line}{more}\n")).collect::<String>();
    let world = World::with(&[("a.txt", &text(8)), ("src/b.txt", &text(3)), ("src/c.txt", "")]);
    // In every other storm nothing lands before the line has looked at it.
    let in_line = seed % 2 == 1;
    if in_line {
        world.check("true");
    }
    let go_on = || if in_line {
        let _line = world.line();
        world.settled();
    };
    let mut dice = Dice(seed);
    let mut eva = world.person("eva");
    let mut team = ["ann", "ben"].map(|name| world.agent(name));
    let (mut words, mut decided, mut undone, mut twice) = (vec![], BTreeSet::new(), [vec![], vec![]], BTreeSet::new());
    // What the agents have written.
    let mut theirs = vec![];
    let mut reviews = false;
    let log = var("LOG").is_ok();
    let show = |who: &Agent, world: &World| if log {
        let all = world.column("SELECT 'W' || w.id || ' ' || w.agent || ' ' || w.state || ' ' || w.taken || ifnull(' T' || t.id || ' ' || t.state, '') FROM workspaces w LEFT JOIN tasks t ON t.id = w.task WHERE w.state = 'active' OR w.taken <> '[]'
             UNION ALL SELECT 'S' || id || ' of W' || workspace || ' ' || state || ' ' || taken || ifnull(' C' || change, '') FROM submissions
             UNION ALL SELECT 'F' || id || ifnull(' C' || landed, '') || ifnull(' of F' || part_of, '') FROM taken");
        println!("   {} {:?}\n   trunk {:?}\n   rows {}", who.who.name, who.files.keys().map(|path| (path, who.read(path))).collect::<Vec<_>>(), world.trunk(), all.join("; "));
    };
    for step in 0..150 {
        let at = dice.roll(2);
        let who = &mut team[at];
        let name = who.who.name.clone();
        let what = dice.roll(34);
        if log {
            println!("{step}: {what} by {name}");
        }
        match what {
            // Her folder has what she reviews, and not her edits.
            0..=3 | 7 | 24..=26 | 28 | 29 if reviews => {}
            0..=3 | 24..=26 => {
                let word = format!("eva-{step}{more}");
                edit(&mut eva, &mut dice, &word);
                words.push(word);
            }
            4 | 5 => _ = eva.ok("keep", json!({})),
            6 => _ = eva.lost("", "keep", json!({})),
            7 => _ = eva.call("land", json!({ "summary": format!("Eva's {step}"), "why": "-" })),
            8 if renames => rename(if reviews || dice.roll(2) == 0 { who } else { &mut eva }, &mut dice, &step.to_string()),
            8 | 9 => {
                settle_well(who, &mut twice);
                let word = format!("{name}-{step}{more}");
                edit(who, &mut dice, &word);
                theirs.push(word);
            }
            10..=12 => {
                // Now and then it has nothing to do with a task.
                let begun = if dice.roll(3) == 0 { Value::Null } else { who.start(&format!("{name}'s {step}")) }.to_string();
                let told = told_to_take(&begun);
                let what = if dice.roll(3) == 0 { "src" } else { "." };
                let said = who.call("undo", json!({ "what": what, "at": told.unwrap_or("eva") }));
                assert!(told.is_none() || what != "." || !said.as_ref().is_err_and(|e| e.is("nothing_to_undo")), "seed {seed}, step {step}: that was the advice: {said:?}");
            }
            13 | 14 => {
                settle_well(who, &mut twice);
                decided.extend(rework(who, &mut dice, &world.trunk().into_values().collect::<Vec<_>>()));
            }
            15 | 16 => {
                let back = undone[at].get(dice.roll(undone[at].len().max(1))).and_then(|way: &Value| way.as_str()?.strip_prefix("undo "));
                let path = ["a.txt", "src/b.txt", "src", "."][dice.roll(4)];
                let to = back.filter(|_| what == 16).unwrap_or(path).to_string();
                let (had, lands) = (places(who), on_its_way(&world, who));
                if let Ok(back) = who.call("undo", json!({ "what": to })) {
                    undone[at].push(back[if what == 15 { "to_go_back" } else { "to_go_forward_again" }].clone());
                    // What was somewhere else than in her folder, and what lands or has landed: from here on
                    // it is wherever they have put it by hand, or nowhere, and no longer her edit.
                    let (has, hers) = (places(who), places(&eva));
                    let is_theirs = |word: &String, at: &String| to == path && to != "." && hers.get(word) != Some(at) || lands.contains(word) && has.get(word) != Some(at);
                    decided.extend(had.iter().filter(|(word, path)| is_theirs(word, path)).map(|(word, _)| word.clone()));
                }
            }
            27 => {
                if let Some(k) = who.save()["saved"].as_str() {
                    undone[at].push(format!("undo {k}").into());
                }
            }
            17 | 18 => {
                who.save();
                settle_well(who, &mut twice);
                _ = who.call("land", json!({ "summary": format!("{name}'s {step}"), "why": "-", "more": dice.roll(3) == 0 }));
            }
            19 => {
                let task = world.column(&format!("SELECT 'T' || id FROM tasks WHERE agent = '{name}' AND state = 'taken' ORDER BY id DESC LIMIT 1"));
                let state = ["open", "done"][dice.roll(2)];
                if let Some(task) = task.first() {
                    _ = who.call("task", json!({ "task": task, "state": state, "note": "Enough." }));
                }
            }
            20 => _ = who.call("start", json!({})),
            21 => _ = who.lost("", ["save", "keep"][dice.roll(2)], json!({})),
            22 if dice.roll(2) == 0 => world.time_out(),
            28 | 29 => decided.extend(stash(&world, &mut eva)),
            30 | 31 => {
                // Whoever has gone without a task leaves what they have to the next one, also what they have from her.
                let other = ["ben", "ann"][at];
                world.time_out();
                who.save();
                if world.count(&format!("SELECT count(*) FROM workspaces w JOIN agents a ON a.workspace = w.id WHERE a.name = '{other}' AND w.state = 'active' AND w.task IS NULL AND w.review IS NULL AND w.tree <> w.base_tree")) > 0 {
                    settle_well(who, &mut twice);
                    let what = [".", ".", "src", "a.txt"][dice.roll(4)];
                    _ = who.call("undo", json!({ "what": what, "at": other }));
                }
            }
            32 => {
                // Edits without a task go along to one that somebody has begun already.
                let open = world.column("SELECT 'T' || id FROM tasks WHERE state = 'open' ORDER BY id");
                if let Some(task) = open.get(dice.roll(open.len().max(1))) {
                    _ = who.call("start", json!({ "what": task }));
                }
            }
            33 if reviews => {
                _ = eva.call("review", json!({ "verdict": "approve", "text": "Fine." }));
                reviews = world.count("SELECT count(*) FROM workspaces w JOIN agents a ON a.workspace = w.id WHERE a.name = 'eva' AND w.review IS NOT NULL") > 0;
            }
            33 => {
                let open = world.column("SELECT 'S' || id FROM submissions WHERE state = 'open' AND agent <> 'eva' ORDER BY id DESC LIMIT 1");
                reviews = open.first().is_some_and(|s| eva.call("start", json!({ "what": s })).is_ok());
            }
            _ => go_on(),
        }
        show(&eva, &world);
        show(&team[at], &world);
        let (has, trunk) = (texts(&eva), world.trunk());
        let landed = words_in(trunk.values());
        // Whoever has nothing left to land has what trunk has.
        if matches!(what, 4 | 5) && !reviews && !renames && words_in(has.iter()).iter().all(|word| landed.contains(word)) {
            let missing: Vec<&&str> = landed.iter().filter(|word| !words_in(has.iter()).contains(word)).collect();
            let same = eva.files.len() == trunk.len() && eva.files.keys().all(|path| trunk.get(path) == Some(&eva.read(path)));
            assert!(same, "seed {seed}, step {step}: her folder doesn't follow, although all of hers is on trunk. It lacks {missing:?}");
        }
        assert!(!has.iter().any(|text| text.contains("<<<<<<<")), "seed {seed}, step {step}: nobody writes both versions into a person's files");
        for (whose, all) in [("her folder", words_in(has.iter())), ("trunk", landed)] {
            let twice = are_twice(&all, &words).chain(are_twice(&all, &theirs)).find(|word| !decided.contains(*word));
            assert!(renames || twice.is_none(), "seed {seed}, step {step}: {twice:?} is in {whose} twice");
        }
    }
    // Everybody finishes what they have, and what others have left behind. Whatever eva still has is
    // brought by the next one who does something for her.
    if reviews {
        _ = eva.call("review", json!({ "verdict": "approve", "text": "Fine." }));
    }
    // A task isn't offered to those who have given it back.
    let mut team: Vec<Agent> = team.into_iter().chain([world.agent("cid")]).collect();
    for round in 0.. {
        assert!(round < 60, "seed {seed}: this never ends");
        go_on();
        eva.ok("keep", json!({}));
        let mut more = false;
        for who in &mut team {
            // What was open already may hide more.
            while {
                who.save();
                settle_well(who, &mut twice)
            } {}
            if log {
                println!("END {round}:");
                show(who, &world);
            }
            more |= finish_something(who);
            if renames {
                // A file with another name and hardly a line of the old one is a new file for everybody. Whoever
                // sees the same lines in both may throw out one of them, or somebody else the other.
                twice.extend(are_twice(&words_in(world.trunk().values()), &words).cloned());
            }
        }
        if !more {
            let begun = team[0].start(&format!("The rest {round}"));
            let begun = begun["not_on_trunk"].to_string();
            let Some(at) = told_to_take(&begun) else { break };
            team[0].ok("undo", json!({ "what": ".", "at": at }));
        }
    }
    if log {
        println!("END decided {} of {} {:?}", decided.len(), words.len(), world.column("SELECT 'taken ' || count(*) || ' landed ' || count(landed) || ' parts ' || count(part_of) FROM taken UNION ALL SELECT 'S ' || state || ' ' || count(*) FROM submissions GROUP BY state UNION ALL SELECT 'eva S ' || state || ' ' || count(*) FROM submissions WHERE agent = 'eva' GROUP BY state"));
    }
    let trunk = world.trunk();
    let has: Vec<String> = eva.files.keys().map(|path| (path.clone(), eva.read(path))).filter(|(path, text)| trunk.get(path) != Some(text)).map(|(path, _)| path).collect();
    let differ = |path: &String| format!("\n{path}: she has {:?}, and trunk has {:?}", eva.read(path), trunk.get(path));
    assert!(has.is_empty() && eva.files.len() == trunk.len(), "seed {seed}: not everything is as on trunk:{}", has.iter().map(differ).collect::<String>());
    let lines = words_in(trunk.values());
    decided.extend(twice.into_iter().filter(|_| renames));
    for word in &words {
        let times = lines.iter().filter(|line| *line == word).count();
        assert!(times == 1 || decided.contains(word), "seed {seed}: {word} is there {times} times");
    }
    assert_eq!(world.count("SELECT count(*) FROM tasks WHERE agent = 'eva' AND state = 'taken'"), 0, "seed {seed}");
}

#[test]
fn nothing_gets_lost_or_doubled_in_a_persons_folder() {
    storms().for_each(|seed| beside_a_person(seed, false));
}

#[test]
fn nothing_gets_lost_in_a_persons_folder_when_files_move() {
    storms().for_each(|seed| beside_a_person(seed, true));
}

/// What lies in the folder that a project is made of.
const BEGINNING: [(&str, &str); 4] = [("a.txt", "3\n"), ("gone.txt", "1\n2\n3\n"), ("src/b.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("src/c.txt", "1\n")];

/// Kim has two folders of one project that began in Git. Answers get lost, reviews begin and end between
/// her edits, and old saves are cleaned away.
fn two_folders(seed: u64, from: &Path) {
    let world = World::new();
    let mut dice = Dice(seed);
    let mut kim = [world.person("kim"), world.person("kim").elsewhere()];
    let [mut ann, mut ben] = ["ann", "ben"].map(|name| world.agent(name));
    // Which file each word was written into, and what she has deleted.
    let (mut words, mut deleted, mut thrown_out) = (BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    // What she has written in no review, and has not handed in.
    let mut private = BTreeSet::new();
    let is_in_review = |who: &Agent| who.workspace.is_some_and(|w| world.count(&format!("SELECT count(*) FROM workspaces WHERE 'W' || id = '{w}' AND state = 'active' AND review IS NOT NULL")) > 0);
    let mut paths: BTreeSet<String> = BEGINNING.iter().map(|(path, _)| path.to_string()).collect();
    BEGINNING.iter().for_each(|(path, text)| kim[0].write(path, text));
    for path in ["gone.txt", "src/c.txt"] {
        if dice.roll(2) == 0 {
            kim[0].remove(path);
            deleted.insert(path.to_string());
        }
    }
    let import = super::mirror::came(from);
    if dice.roll(2) == 0 { _ = kim[0].lost("import", "import", import) } else { _ = kim[0].ok("import", import) }
    // What was gone before is still gone when the folder has heard of the import. Not so if a review
    // is the first that it hears of, with other files: then it may come back afterwards.
    let mut stays_gone = Some(deleted.clone());
    world.rules(json!({ "approvals": 1 }));
    let land = |ben: &mut Agent, id: &str| {
        _ = ben.call("start", json!({ "what": id }));
        if ben.call("review", json!({ "verdict": "approve", "text": "Fine." })).is_ok_and(|said| said["now"] == "It goes on to trunk.") {
            let _line = world.line();
            world.wait_for("the line", || world.count(&format!("SELECT count(*) FROM submissions WHERE state = 'open' AND 'S' || id = '{id}'")) == 0);
        }
    };
    let log = var("LOG").is_ok();
    for step in 0..80 {
        let at = dice.roll(2);
        let what = dice.roll(28);
        let who = &mut kim[at];
        if log {
            println!("{step}: {what} in {at}");
        }
        let open = world.column("SELECT 'S' || id FROM submissions WHERE state = 'open'");
        let one = open.get(dice.roll(open.len().max(1)));
        match what {
            0..=5 => {
                let word = format!("kim-{step}");
                edit(who, &mut dice, &word);
                words.insert(word.clone(), places(who)[&word].clone());
                private.extend((!is_in_review(who)).then_some(word));
            }
            6 if step % 3 == 0 && !who.files.is_empty() => {
                let path = who.files.keys().nth(dice.roll(who.files.len())).unwrap().clone();
                who.remove(&path);
                deleted.insert(path);
            }
            6 => _ = who.lost("", "keep", json!({})),
            7..=11 => {
                _ = who.ok("keep", json!({}));
                for path in stays_gone.take_if(|_| at == 0).into_iter().flatten() {
                    let is_back = who.files.contains_key(&path) && BEGINNING.contains(&(&path, &who.read(&path)));
                    assert!(!is_back, "seed {seed}, step {step}: {path} is back");
                }
            }
            12 => {
                _ = who.call("land", json!({ "summary": format!("Kim's {step}"), "why": "-" }));
                private.clear();
            }
            // One after the other, without an answer to any of them, and then something in a folder on a new computer.
            13 => {
                open.iter().for_each(|id| _ = who.call("start", json!({ "what": id })));
                let line = format!("kim-{step}");
                _ = kim[1 - at].ok("keep", json!({}));
                kim[1 - at] = kim[1 - at].elsewhere();
                stays_gone = stays_gone.filter(|_| at == 0);
                let who = &mut kim[1 - at];
                private.insert(line.clone());
                who.write(&format!("docs/{line}.txt"), &format!("{line}\n"));
                words.insert(line.clone(), format!("docs/{line}.txt"));
                _ = who.ok("keep", json!({}));
            }
            14 => if let Some(id) = one {
                _ = who.send("", "start", json!({ "what": id }));
            },
            15..=17 => {
                let word = format!("ann-{step}");
                _ = ann.start(&word);
                edit(&mut ann, &mut dice, &word);
                settle(&mut ann);
                _ = ann.call("land", json!({ "summary": word, "why": "-" }));
            }
            18..=20 => if let Some(id) = one {
                land(&mut ben, id);
            },
            21 => if let Some(task) = world.column("SELECT 'T' || task FROM submissions WHERE state = 'open' AND agent = 'ann'").first() {
                _ = ann.call("task", json!({ "task": task, "state": "cancelled", "note": "No." }));
            },
            22 => world.time_out(),
            23 => world.weeks_pass(),
            // Both write into the same line, and one of them something else too.
            24 => for (at, who) in kim.iter_mut().enumerate() {
                let line = format!("kim-{step}-{at}");
                private.extend((!is_in_review(who)).then(|| [line.clone(), format!("{line}-too")]).into_iter().flatten());
                if who.files.contains_key("a.txt") {
                    who.write("a.txt", &format!("{line}\n{}", who.read("a.txt")));
                    words.insert(line.clone(), "a.txt".into());
                }
                who.write(&format!("docs/{line}.txt"), &format!("{line}-too\n"));
                words.insert(format!("{line}-too"), format!("docs/{line}.txt"));
                _ = who.ok("keep", json!({}));
            },
            // Whoever gets it back has what was repaired in it, and nothing else of hers.
            25 => if let Some(id) = one {
                _ = ben.call("start", json!({ "what": id }));
                _ = ben.call("review", json!({ "verdict": "changes", "text": "Not yet." }));
                _ = ann.call("start", json!({}));
            },
            // Something that fitted, and that nobody but her has seen, is no longer wanted.
            _ => {
                [1 - at, at].iter().for_each(|at| _ = kim[*at].ok("keep", json!({})));
                let who = &mut kim[at];
                let fitted = who.files.keys().find(|path| path.starts_with("docs/kim-") && private.contains(who.read(path).trim_end())).cloned();
                if let Some(path) = fitted.filter(|_| !is_in_review(who)) {
                    thrown_out.insert(who.read(&path).trim_end().to_string());
                    if log {
                        println!("   {at} throws out {path}");
                    }
                    who.remove(&path);
                    [at, 1 - at].iter().for_each(|at| _ = kim[*at].ok("keep", json!({})));
                }
            }
        }
        for (at, who) in kim.iter().enumerate() {
            if log {
                println!("   {at}: {:?}", who.files.keys().map(|path| (path, who.read(path))).collect::<Vec<_>>());
            }
            assert!(!texts(who).iter().any(|text| text.contains("<<<<<<<")), "seed {seed}, step {step}");
        }
        if log {
            println!("   ROWS {:?}", world.column("SELECT 'W' || w.id || ifnull(' review S' || review, '') || ' ' || state || iif(w.id = (SELECT workspace FROM agents WHERE name = 'kim'), ' NOW', '') || (SELECT group_concat(' K' || k.id || '^' || ifnull(parent, 0) || ' C' || base || ' ' || substr(hex(k.tree), 1, 4) || ifnull(' by ' || stamp, ''), ';') FROM checkpoints k WHERE k.workspace = w.id) FROM workspaces w WHERE agent = 'kim'"));
            println!("   HAS {:?}", kim.iter().map(|who| (who.tree.to_string()[..4].to_string(), who.workspace, who.stamp)).collect::<Vec<_>>());
        }
        if world.count("SELECT count(*) FROM workspaces WHERE agent = 'kim' AND state = 'active' AND review IS NOT NULL") > 0 {
            stays_gone = None;
        }
        let trunk = world.trunk();
        let told = texts(&ann);
        let told: Vec<_> = words_in(told.iter().chain(trunk.values())).into_iter().filter(|word| private.contains(*word)).collect();
        assert!(told.is_empty(), "seed {seed}, step {step}: {told:?} were only hers");
        for (path, text) in &trunk {
            words.extend(words_in([text].into_iter()).into_iter().map(|word| (word.to_string(), path.clone())));
        }
        paths.extend(trunk.into_keys());
    }
    // Reviews come to their end, and agents bring what she has to trunk, wherever it doesn't merge.
    world.rules(json!({ "approvals": 0 }));
    world.time_out();
    for round in 0.. {
        assert!(round < 60, "seed {seed}: this never ends");
        for at in [0, 1, 0] {
            kim[at].ok("keep", json!({}));
        }
        for id in world.column("SELECT 'S' || id FROM submissions WHERE state = 'open'") {
            land(&mut ben, &id);
        }
        if log {
            println!("END {round}: {:?}", world.column("SELECT 'W' || id || ' ' || agent || ' ' || state || ifnull(' T' || task, '') || ifnull(' review S' || review, '') || CASE WHEN tree = base_tree THEN ' empty' ELSE '' END FROM workspaces WHERE state IN ('active', 'lost') UNION ALL SELECT 'S' || id || ' ' || state || ' ' || agent || ' T' || task FROM submissions WHERE state <> 'landed' UNION ALL SELECT 'T' || id || ' ' || state || ifnull(' ' || agent, '') FROM tasks WHERE state IN ('open', 'taken')"));
        }
        if finish_something(&mut ann) | finish_something(&mut ben) {
            continue;
        }
        let begun = ann.start(&format!("The rest {round}"))["not_on_trunk"].to_string();
        let Some((_, at)) = begun.split_once("undo . --at ") else { break };
        let at: String = at.chars().take_while(|c| c.is_alphanumeric()).collect();
        let done = ann.call("undo", json!({ "what": ".", "at": at }));
        if log {
            println!("END {round}: {begun}\n   {done:?}");
        }
    }
    let trunk = world.trunk();
    for who in &mut kim {
        who.ok("keep", json!({}));
        let has: BTreeMap<String, String> = who.files.keys().map(|path| (path.clone(), who.read(path))).collect();
        assert_eq!(has, trunk, "seed {seed}");
    }
    let gone: Vec<_> = paths.iter().filter(|path| !trunk.contains_key(*path) && !deleted.contains(*path)).collect();
    assert!(gone.is_empty(), "seed {seed}: {gone:?} are gone, and nobody has deleted them");
    let on_trunk = words_in(trunk.values());
    let back: Vec<_> = thrown_out.iter().filter(|word| on_trunk.contains(&&***word)).collect();
    assert!(back.is_empty(), "seed {seed}: {back:?} are back");
    // What she wrote into somebody else's work during a review stays with that.
    let trees: Vec<Hash> = world.project.read(|view| view.column("SELECT tree FROM workspaces UNION SELECT tree FROM changes WHERE id = (SELECT max(id) FROM changes)", ())).unwrap();
    let kept: BTreeSet<String> = trees.into_iter().flat_map(|tree| words_in(world.files_of(tree).values()).into_iter().map(String::from).collect::<Vec<_>>()).collect();
    for (word, path) in &words {
        assert!(kept.contains(word) || thrown_out.contains(word) || deleted.contains(path), "seed {seed}: {word} in {path} is gone");
    }
}

#[test]
fn nothing_gets_lost_between_two_folders_of_a_person() {
    let from = tempfile::tempdir().unwrap();
    std::fs::create_dir(from.path().join("src")).unwrap();
    BEGINNING.iter().for_each(|(path, text)| std::fs::write(from.path().join(path), text).unwrap());
    repository(from.path());
    storms().for_each(|seed| two_folders(seed, from.path()));
}
