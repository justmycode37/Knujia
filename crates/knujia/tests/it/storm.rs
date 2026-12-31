//! Everything at once: agents side by side in directories on a disk, some with a second one, and a
//! hub that somebody kills now and then. No edit and no message may get
//! lost, or come twice.

use crate::player::{PATIENCE, Player, Said, wait_for};
use crate::truth;
use crate::world::World;
use serde_json::json;
use std::collections::BTreeSet;
use std::env::var;
use std::fs;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Random numbers that are the same every time. What happens at the same time isn't, so a seed
/// only makes it likely to see something again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides as u64) as usize
    }
}

fn number(name: &str) -> Option<u64> {
    var(name).ok()?.parse().ok()
}

/// One in a normal test run. `STORMS=100 cargo test -p knujia storm` has more, `SEED=17` only that
/// one, `AGENTS` and `STEPS` make them larger, `TALK=1` shows every word, and `KEEP=1` leaves the hub
/// and all directories where they are if it fails.
fn storms() -> Range<u64> {
    number("SEED").map_or(0..number("STORMS").unwrap_or(1), |seed| seed..seed + 1)
}

/// A line that the check doesn't let through.
const BROKEN: &str = "broken";

/// Instead of the number of answers: it needs none any more.
const DONE: usize = usize::MAX;

/// Refusals that are part of an ordinary day. The same agent may begin a review, end it or bring in a
/// conflict in its other directory, and a review is over when the author hands in something newer.
const EXPECTED: [&str; 5] = ["nothing_to_land", "not_landed", "in_review", "not_reviewing", "unsettled"];

/// An agent, and what is known about what it did.
struct Hand<'w> {
    player: Player<'w>,
    dice: Dice,
    /// Lines that nobody else ever writes. They have to be somewhere at the end.
    lines: BTreeSet<String>,
    /// What it said, and to whom. And everything that it heard.
    said: Vec<(String, String)>,
    heard: Vec<String>,
    /// How many answers it has got.
    answers: Arc<AtomicUsize>,
}

impl<'w> Hand<'w> {
    fn new(player: Player<'w>, seed: u64) -> Hand<'w> {
        Hand { player, dice: Dice(seed), lines: BTreeSet::new(), said: vec![], heard: vec![], answers: Arc::default() }
    }

    /// Its directory, short.
    fn place(&self) -> String {
        self.player.dir.strip_prefix(self.player.world.dir.parent().unwrap()).unwrap().display().to_string().replace("/.knujia/agents", "")
    }

    fn call(&mut self, words: &[&str]) -> Said {
        let begun = Instant::now();
        let said = self.player.say(words);
        let code = said.reply["error"]["code"].as_str().unwrap_or_default();
        if var("TALK").is_ok() {
            eprintln!("{} {words:?} {:.1?} -> {}", self.place(), begun.elapsed(), said.reply);
        }
        // Anything else would mean that a part of the storm never happens.
        assert!(said.ok || EXPECTED.contains(&code), "{:?} {words:?}: {:#}", self.player.name, said.reply);
        self.heard.extend(said.reply["news"].as_array().into_iter().flatten().map(|text| text.as_str().unwrap().to_string()));
        self.answers.fetch_add(1, SeqCst);
        said
    }

    /// Whether it was told where to find this line. What a reviewer has repaired doesn't always fit to
    /// what its author has done since then.
    fn was_told_of(&self, line: &str) -> bool {
        let places = self.heard.iter().filter(|text| text.contains("repaired")).flat_map(|text| text.split([' ', '.']));
        let mut places = places.filter(|word| word.strip_prefix('W').is_some_and(|n| n.parse::<u32>().is_ok()));
        places.any(|w| {
            let shown = self.player.ok(&["show", w, "--path", "."]);
            shown.as_object().unwrap().values().filter_map(|text| text.as_str()).flat_map(str::lines).any(|there| there.trim_start_matches('+').trim() == line)
        })
    }

    fn talk(&mut self, to: &str, word: String) {
        self.call(&["say", to, &word]);
        self.said.push((word, to.into()));
    }

    /// Settles all conflicts: what is on trunk stays where it is, and what is new comes after it.
    fn keep_both(&self) {
        for (path, text) in self.player.files() {
            if !text.contains("\n>>>>>>> theirs: ") {
                continue;
            }
            let (mut settled, mut yours, mut trunk) = (vec![], vec![], vec![]);
            let mut part = 0;
            for line in text.lines() {
                match line {
                    _ if line.starts_with("<<<<<<< yours: ") => {
                        assert_eq!(part, 0, "markers inside of markers: {text}");
                        part = 1;
                    }
                    "||||||| before" => part = 2,
                    "=======" => part = 3,
                    _ if line.starts_with(">>>>>>> theirs: ") => {
                        yours.retain(|line| !trunk.contains(line));
                        settled.append(&mut trunk);
                        settled.append(&mut yours);
                        part = 0;
                    }
                    _ => match part {
                        0 => settled.push(line),
                        1 => yours.push(line),
                        2 => {}
                        _ => trunk.push(line),
                    },
                }
            }
            // Two directories may have settled the same collision in another order.
            let mut seen = BTreeSet::new();
            settled.retain(|line| seen.insert(*line));
            self.player.write(&path, &(settled.join("\n") + "\n"));
        }
    }

    fn settle(&mut self) {
        self.call(&["save"]);
        self.keep_both();
    }

    /// Takes whatever comes next. A review gets its verdict, and what the reviewer has changed goes
    /// along. `false` if there is nothing.
    fn next(&mut self, strict: bool) -> bool {
        let begun = self.call(&["start"]).reply;
        if begun.get("review").is_some() {
            let verdict = if strict && self.dice.roll(3) == 0 { "changes" } else { "approve" };
            self.call(&["review", verdict, "I have looked at it."]);
            return true;
        }
        // What came back may be on trunk by now, all of it.
        let has_edits = begun["so_far"].get("edited").is_some() || begun.get("goes_on_from").is_some() || begun.get("to_settle").is_some();
        if let Some((task, _)) = begun["task"].as_str().and_then(|task| task.split_once(' '))
            && !strict
            && !has_edits
        {
            self.call(&["task", "--task", task, "--state", "done", "--note", "Nothing to change."]);
        }
        begun.get("nothing").is_none()
    }

    /// Takes out what the check doesn't let through.
    fn repair(&mut self) {
        for (path, text) in self.player.files() {
            if text.contains(BROKEN) {
                self.player.write(&path, &text.lines().filter(|line| *line != BROKEN).map(|line| format!("{line}\n")).collect::<String>());
            }
        }
    }

    fn pick(&mut self) -> Option<(String, String)> {
        let files = self.player.files();
        let at = self.dice.roll(files.len() + 1);
        files.into_iter().nth(at)
    }

    fn edit(&mut self, line: &str) {
        self.keep_both();
        let (path, text) = self.pick().unwrap_or_else(|| (format!("{}/{line}.txt", ["src", "docs", "a/b/c"][self.dice.roll(3)]), String::new()));
        let mut lines: Vec<&str> = text.lines().collect();
        lines.insert(self.dice.roll(lines.len() + 1), line);
        if self.dice.roll(6) == 0 {
            lines.push(BROKEN);
        }
        self.player.write(&path, &(lines.join("\n") + "\n"));
        if var("TALK").is_ok() {
            eprintln!("{} writes {line} into {path}", self.place());
        }
        self.lines.insert(line.into());
    }

    fn rename(&mut self, name: &str) {
        if let Some((path, _)) = self.pick() {
            self.player.write(&format!("moved/{name}.txt"), "");
            fs::rename(self.player.dir.join(path), self.player.dir.join(format!("moved/{name}.txt"))).unwrap();
        }
    }

    /// Lands what it has, and takes what is left. `false` if there is nothing.
    fn finish(&mut self) -> bool {
        self.settle();
        self.repair();
        // It is also content as long as it is on its way, and it may come back.
        let is_on_its_way = self.call(&["land", "The end", "The storm is over."]).ok;
        self.next(false) || is_on_its_way
    }
}

/// The same agent on another computer, which has its token and an empty directory.
fn elsewhere<'w>(world: &'w World, player: &Player<'w>) -> Player<'w> {
    let name = player.name.clone().unwrap();
    let folder = world.dir.with_file_name(format!("{name}-elsewhere"));
    let dir = folder.join(".knujia/agents").join(&name);
    fs::create_dir_all(dir.join(".knujia")).unwrap();
    fs::copy(world.dir.join(".knujia/config.json"), folder.join(".knujia/config.json")).unwrap();
    fs::copy(player.dir.join(".knujia/config.json"), dir.join(".knujia/config.json")).unwrap();
    // It is known by its directory there. The name would lead to the first one.
    Player { world, name: None, dir }
}

fn storm(seed: u64) {
    let names = ["amy", "ben", "cid", "dot", "eli", "fay", "gus", "hal", "ida", "jon", "kay", "leo", "mia", "ned", "ola", "pia", "ray", "sue", "tom", "uma"];
    let names = &names[..number("AGENTS").map_or(4, |n| n as usize).min(names.len())];
    let steps = number("STEPS").unwrap_or(15);
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n"), ("src/b.txt", "1\n2\n3\n"), ("src/c.txt", "")]);
    // Every other storm has reviews too.
    let rules = json!({ "checks": [{ "name": "whole", "run": format!("grep -rqx {BROKEN} .; [ $? = 1 ]") }], "approvals": seed % 2 });
    world.person().ok(&["policy", "--set", &rules.to_string()]);
    let hands: Vec<Mutex<Hand>> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let player = world.agent(name);
            player.ok(&["save"]);
            Mutex::new(Hand::new(player, seed * 100 + i as u64))
        })
        .collect();
    let second = elsewhere(&world, &hands[0].lock().unwrap().player);
    let mut hands = hands;
    hands.push(Mutex::new(Hand::new(second, seed * 100 + 99)));

    let answers: Vec<Arc<AtomicUsize>> = hands.iter().map(|hand| hand.lock().unwrap().answers.clone()).collect();
    std::thread::scope(|scope| {
        for (i, (hand, answers)) in hands.iter().zip(&answers).enumerate() {
            scope.spawn(move || {
                // The one who pulls the plug has to stop also if this goes wrong.
                struct Done<'a>(&'a AtomicUsize);
                impl Drop for Done<'_> {
                    fn drop(&mut self) {
                        self.0.store(DONE, SeqCst);
                    }
                }
                let _done = Done(answers);
                let hand = &mut *hand.lock().unwrap();
                for step in 0..steps {
                    let word = format!("s{seed}-{i}-{step}");
                    match hand.dice.roll(20) {
                        0..=8 => hand.edit(&word),
                        9 => hand.rename(&word),
                        10 | 11 => _ = hand.call(&["start", &word]),
                        12 => _ = hand.call(&["save"]),
                        13 => hand.settle(),
                        14..=16 => {
                            hand.settle();
                            let more: &[&str] = if hand.dice.roll(2) == 0 { &["--more"] } else { &[] };
                            _ = hand.call(&[&["land", &word, "Because of the storm."], more].concat());
                        }
                        17 => _ = hand.next(true),
                        // To everybody but itself, which is also the one with two directories.
                        _ => {
                            let to = names[(i % names.len() + 1 + hand.dice.roll(names.len() - 1)) % names.len()];
                            hand.talk(to, format!("m{seed}-{i}-{step}."));
                        }
                    }
                }
            });
        }
        let mut dice = Dice(seed);
        let answers = || answers.iter().map(|n| n.load(SeqCst)).collect::<Vec<_>>();
        while answers().iter().any(|n| *n != DONE) {
            std::thread::sleep(Duration::from_millis(dice.roll(400) as u64));
            world.kill_hub();
            // Now and then once more, while it begins.
            if dice.roll(3) == 0 {
                std::thread::sleep(Duration::from_millis(dice.roll(200) as u64));
                world.kill_hub();
            }
            // However long it takes to begin on a busy computer: everybody gets through before the next time.
            let before = answers();
            wait_for("everybody to get an answer", || answers().iter().zip(&before).all(|(now, before)| *now == DONE || now != before));
        }
    });

    // The storm is over. Everybody finishes what they have, and what others have left behind.
    let mut hands: Vec<Hand> = hands.into_iter().map(|hand| hand.into_inner().unwrap()).collect();
    // All at the same time, because start waits as long as others may still bring something. It is over
    // when everybody has asked since anybody last had something.
    let had = AtomicUsize::new(1);
    let asked: Vec<AtomicUsize> = hands.iter().map(|_| AtomicUsize::new(0)).collect();
    std::thread::scope(|scope| {
        for (hand, mine) in hands.iter_mut().zip(&asked) {
            let (had, asked) = (&had, &asked);
            scope.spawn(move || {
                let begun = Instant::now();
                loop {
                    // Everybody has the same limit: if only one gave up, the others would wait for it.
                    assert!(begun.elapsed() < PATIENCE, "seed {seed}: this never ends");
                    let before = had.load(SeqCst);
                    if hand.finish() {
                        had.fetch_add(1, SeqCst);
                    } else {
                        mine.store(before, SeqCst);
                    }
                    if asked.iter().all(|at| at.load(SeqCst) == had.load(SeqCst)) {
                        break;
                    }
                }
            });
        }
    });
    hands.iter_mut().for_each(|hand| _ = hand.call(&["save"]));
    for (word, to) in hands.iter().flat_map(|hand| &hand.said) {
        // Whoever has two directories hears it in one of them.
        let heard: Vec<&String> = hands.iter().flat_map(|hand| &hand.heard).filter(|text| text.contains(word)).collect();
        assert_eq!(heard.len(), 1, "seed {seed}: {word} for {to}: {heard:?}");
    }
    let trunk = world.trunk();
    assert!(!trunk.values().any(|text| text.contains(BROKEN)), "seed {seed}: trunk doesn't pass its check");
    for line in hands.iter().flat_map(|hand| &hand.lines) {
        // It may be in two files: whoever is asked which one to keep keeps both.
        let most = trunk.values().map(|text| text.lines().filter(|there| there == line).count()).max();
        assert!(most == Some(1) || most == Some(0) && hands.iter().any(|hand| hand.was_told_of(line)), "seed {seed}: {line} {most:?} {trunk:#?}");
    }
    truth::check(&world, &hands.iter().filter(|hand| hand.player.name.is_some()).map(|hand| &hand.player).collect::<Vec<_>>());
}

#[test]
fn nothing_gets_lost_in_a_storm() {
    storms().for_each(storm);
}
