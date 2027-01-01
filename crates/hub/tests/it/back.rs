//! A hub that has gone back in time, and computers that know what had landed since.

use super::mirror::{came, git};
use super::storm::{Dice, storms};
use super::server::Running;
use super::world::{Agent, World};
use knujia_core::ids::ChangeId;
use knujia_core::{Hash, Result, err};
use knujia_core::wire::On;
use knujia_client::receipts::Receipts;
use knujia_core::objects::NewObjects;
use knujia_hub::back::{self, Brought};
use knujia_hub::forget;
use knujia_hub::people::{add_person, put_in};
use knujia_hub::server::With;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::env::var;
use std::sync::Arc;
use tempfile::TempDir;

/// The files here have little in them, and some of it stays behind all the same.
const ROOM: u64 = 400;

/// What is between two calls, and after how long a directory waits for no other computer any more. In milliseconds.
const PAUSE: i64 = 1_000;
const PATIENT: i64 = 90_000;

/// A computer with its receipts. It works like the client (client/src/desk.rs), but without a network between.
struct Computer {
    home: TempDir,
    /// What is in its directories. If a content is missing, it is looked for in all of them.
    has: HashMap<Hash, Arc<[u8]>>,
    /// Nobody has brought what a directory stands on, so all that the hub doesn't know counts as edits of its own.
    gave_up: bool,
}

impl Default for Computer {
    fn default() -> Computer {
        Computer { home: tempfile::tempdir().unwrap(), has: HashMap::new(), gave_up: false }
    }
}

impl Clone for Computer {
    fn clone(&self) -> Computer {
        let new = Computer::default();
        copied(self.home.path(), new.home.path());
        new
    }
}

impl Computer {
    fn receipts(&self) -> Receipts {
        Receipts::at(self.home.path().into(), "hub", "p")
    }

    fn numbers(&self) -> Vec<i64> {
        self.receipts().all().iter().map(|on| on.0.0).collect()
    }

    fn look(&mut self, team: &[Agent]) {
        self.has = team.iter().flat_map(|who| who.files.values()).map(|(_, data)| (Hash::of(data), data.clone())).collect();
    }

    /// Nobody waits for that here.
    fn time_passes(&self, time: i64) {
        for file in std::fs::read_dir(self.home.path().join("landed")).into_iter().flatten().map(|dir| dir.unwrap().path().join("waits")).filter(|file| file.exists()) {
            let mut waits: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            for name in ["since", "asked"] {
                waits[name] = json!(waits[name].as_i64().unwrap() - time);
            }
            std::fs::write(file, waits.to_string()).unwrap();
        }
    }

    fn bring_back(&self, world: &World, who: &Agent) -> bool {
        let project = &world.project;
        let post = |what: &str, body: &[u8]| {
            let forgotten = || project.read(forget::last);
            let answer = if what == "lost" {
                let all: Vec<On> = serde_json::from_value(serde_json::from_slice::<Value>(body)?["changes"].clone())?;
                let lost: Vec<On> = all.into_iter().filter(|on| !project.read(|view| back::is_known(view, *on)).unwrap()).collect();
                json!({ "lost": lost, "forgotten": forgotten()? })
            } else {
                let brought = back::bring(project, body)?;
                assert_ne!(brought, Brought::Wrong, "it is ours");
                json!({ "kept": brought == Brought::Kept, "needs": if let Brought::Needs(missing) = brought { Some(missing) } else { None }, "forgotten": forgotten()? })
            };
            Ok(serde_json::to_vec(&answer)?)
        };
        let look_for = |wanted: HashSet<Hash>| {
            let here: HashMap<Hash, _> = who.files.values().map(|(_, data)| (Hash::of(data), data.clone())).chain(self.has.clone()).filter(|(hash, _)| wanted.contains(hash)).collect();
            let is_all = here.len() == wanted.len();
            let here = NewObjects { blobs: here, ..NewObjects::default() };
            project.change(|view| view.pack(here.clone()), |tx, packed| Ok(tx.put(&packed)?.then_some(())))?;
            Ok(is_all)
        };
        self.receipts().bring_back(&post, &look_for).unwrap()
    }

    fn call(&mut self, world: &World, who: &mut Agent, command: &str, args: Value) -> Result<Value> {
        who.follow(world);
        self.time_passes(PAUSE);
        let receipts = self.receipts();
        for _ in 0..8 {
            let knows = receipts.known();
            let forgotten = Some(receipts.forgotten());
            let last = || world.project.read(forget::last).unwrap();
            let answer = if forgotten > Some(last()) || knows.first().is_some_and(|on| !world.project.read(|view| back::is_known(view, *on)).unwrap()) {
                Err(err!("unknown_snapshot", "The hub has gone back."))
            } else {
                who.call(command, args.clone())
            };
            if var("LOG").is_ok() {
                println!("    {} {command} on {:?}, knows {:?} of {:?} -> {}", who.who.name, who.on.iter().map(|on| on.0).collect::<Vec<_>>(), knows.first().map(|on| on.0), self.numbers(), answer.as_ref().map_or_else(|e| format!("{e:?}"), |v| v.to_string()));
            }
            match answer {
                Err(e) if e.is("unknown_snapshot") => {
                    if !self.bring_back(world, who) {
                        if receipts.is_patient() {
                            return Err(err!("behind", "Another computer has to bring it first."));
                        }
                        let mut on = who.on.clone();
                        if let Some(newest) = who.on.first() {
                            on.extend(receipts.all().into_iter().rev().filter(|older| older.0 < newest.0));
                        }
                        let workspace = who.workspace;
                        self.gave_up |= !world.project.read(|view| back::is_known(view, who.on[0])).unwrap();
                        who.start_over();
                        (who.on, who.workspace) = (on, workspace);
                    }
                }
                answer => {
                    if let Some(on) = knows.first() {
                        receipts.is_back(*on);
                    }
                    receipts.forget(last(), back::note(&world.project, forgotten)?.as_deref()).unwrap();
                    for (on, receipt) in back::receipts(&world.project, &knows, forgotten, ROOM)? {
                        receipts.keep(on, &receipt).unwrap();
                    }
                    return answer;
                }
            }
        }
        panic!("{} {command} goes on and on", who.who.name);
    }

    fn ok(&mut self, world: &World, who: &mut Agent, command: &str, args: Value) -> Value {
        match self.call(world, who, command, args) {
            Err(e) if e.is("behind") => Value::Null,
            answer => answer.unwrap_or_else(|e| panic!("{} {command}: {e:?}", who.who.name)),
        }
    }

    /// Again and again, until another computer has brought what is missing or nobody waits for it any more.
    fn patiently_saves(&mut self, world: &World, who: &mut Agent) {
        assert!((0..2 * PATIENT / PAUSE).any(|_| self.call(world, who, "save", json!({})).is_ok()), "{} waits for ever", who.who.name);
    }

    fn land(&mut self, world: &World, who: &mut Agent, summary: &str) -> Value {
        self.ok(world, who, "land", json!({ "summary": summary, "why": "Because." }))
    }
}

const FILES: &[(&str, &str)] = &[("a.txt", "1\n2\n3\n"), ("b.txt", "b\n"), ("gone.txt", "gone\n")];

fn log(world: &World) -> Vec<String> {
    world.column("SELECT id || ' ' || hex(hash) || ' ' || agent || ' ' || summary || ' ' || ifnull(submission, 0) || ' ' || ifnull(task, 0) || ' ' || ifnull(added, -1) FROM changes ORDER BY id")
}

#[test]
fn what_had_landed_comes_back_in_its_place_with_all_that_belongs_to_it() {
    let world = World::with(FILES);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    let mut computer = Computer::default();
    computer.ok(&world, &mut eva, "keep", json!({}));
    computer.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    let old = world.killed();
    ann.write("a.txt", "1\n2 by ann\n3\n");
    ann.remove("gone.txt");
    computer.land(&world, &mut ann, "One");
    computer.ok(&world, &mut ben, "start", json!({ "what": "Two" }));
    ben.write("new.txt", "new\n");
    computer.land(&world, &mut ben, "Two");
    computer.ok(&world, &mut eva, "keep", json!({}));
    computer.ok(&world, &mut ann, "start", json!({ "what": "Three" }));
    ann.write("a.txt", "0\n1\n2 by ann\n3\n");
    computer.ok(&world, &mut ann, "save", json!({}));
    let (before, trunk, files) = (log(&world), world.trunk(), eva.files.clone());

    // The person's folder is there first.
    computer.ok(&old, &mut eva, "keep", json!({}));
    assert_eq!((log(&old), old.trunk(), &eva.files), (before, trunk, &files));
    for (table, columns) in [("submissions", "id || state || change || summary || hex(tree)"), ("tasks", "id || state || title")] {
        let sql = format!("SELECT {columns} FROM {table} ORDER BY id LIMIT 3");
        assert_eq!(old.column(&sql), world.column(&sql));
    }
    assert_eq!(old.count("SELECT count(*) FROM workspaces WHERE state = 'active'"), 0);
    assert_eq!(old.column("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE change > 2 ORDER BY 1"), ["a.txt", "gone.txt", "new.txt"]);

    // Work that the hub has never seen is still what it was.
    let said = computer.ok(&old, &mut ann, "save", json!({}));
    assert!(said["news"].to_string().contains("The hub has lost what it heard last"), "{said:#}");
    assert_eq!(ann.read("a.txt"), "0\n1\n2 by ann\n3\n");
    computer.land(&old, &mut ann, "Three");
    assert_eq!(old.trunk()["a.txt"], "0\n1\n2 by ann\n3\n");
    computer.ok(&old, &mut eva, "keep", json!({}));
    assert_eq!(eva.read("a.txt"), "0\n1\n2 by ann\n3\n");
    assert_eq!(old.count("SELECT count(*) FROM workspaces WHERE state = 'active'"), 0);
    let news = computer.ok(&old, &mut ann, "save", json!({}))["news"].to_string();
    assert!(!news.contains("The hub has lost"), "once is enough: {news}");
}

#[test]
fn what_was_taken_out_for_good_is_out_again_before_anything_comes_back() {
    let world = World::with(FILES);
    let (mut eva, mut ann, mut ben) = (world.person("eva"), world.agent("ann"), world.agent("ben"));
    let (mut here, mut there) = (Computer::default(), Computer::default());
    here.ok(&world, &mut eva, "keep", json!({}));
    let nothing = world.killed();
    for text in ["my secret", "nothing here"] {
        here.ok(&world, &mut ann, "start", json!({ "what": "The key" }));
        ann.write("key.txt", text);
        here.land(&world, &mut ann, text);
    }
    // This computer is away from now on, and has it.
    there.ok(&world, &mut ben, "start", json!({ "what": "Something" }));
    let landed = world.killed();
    eva.ok("forget", json!({ "path": "key.txt", "for_good": true }));
    here.ok(&world, &mut ann, "start", json!({ "what": "After that" }));
    assert_eq!(here.numbers().len(), 3, "it has them again, without what is gone");
    let hash = Hash::of(b"my secret");

    for old in [landed, nothing] {
        let (mut here, mut ann, mut ben) = (here.clone(), ann.clone(), ben.clone());
        here.ok(&old, &mut ann, "save", json!({}));
        there.clone().ok(&old, &mut ben, "save", json!({}));
        assert!(old.project.read(|view| forget::is_gone(view, hash)).unwrap());
        assert!(old.project.read(|view| forget::content(view, hash)).unwrap_err().is("missing_object"));
        assert_eq!(log(&old), log(&world));
        let mut eva = eva.clone();
        eva.follow(&old);
        assert!(eva.news().contains("That is taken out again"));
    }
}

/// There is no receipt of what came with the project, so the note can't wait for one.
#[test]
fn what_was_forgotten_right_after_an_import_stays_out_when_the_hub_goes_back() {
    let from = tempfile::tempdir().unwrap();
    git(from.path(), &["init", "--quiet", "--initial-branch=main"]);
    for text in ["my secret", "nothing here"] {
        std::fs::write(from.path().join("key.txt"), text).unwrap();
        git(from.path(), &["add", "key.txt"]);
        git(from.path(), &["commit", "--quiet", "-m", text]);
    }
    let world = World::new();
    let (mut kim, mut here) = (world.person("kim"), Computer::default());
    kim.ok("import", came(from.path()));
    here.ok(&world, &mut kim, "keep", json!({}));
    let old = world.killed();
    kim.ok("forget", json!({ "path": "key.txt", "for_good": true }));
    here.ok(&world, &mut kim, "keep", json!({}));
    assert_eq!(here.numbers(), Vec::<i64>::new());
    here.ok(&old, &mut kim, "keep", json!({}));
    assert!(old.project.read(|view| forget::is_gone(view, Hash::of(b"my secret"))).unwrap());
}

#[test]
fn what_lost_its_place_is_handed_in_again_and_no_folder_goes_backwards() {
    let world = World::with(FILES);
    let (mut eva, mut ann, mut cid) = (world.person("eva"), world.agent("ann"), world.agent("cid"));
    let [mut here, mut there] = [Computer::default(), Computer::default()];
    here.ok(&world, &mut eva, "keep", json!({}));
    let old = world.killed();
    for (n, text) in ["1\n2 by ann\n3\n", "1\n2 by ann\n3\n4\n"].into_iter().enumerate() {
        here.ok(&world, &mut ann, "start", json!({ "what": format!("Part {n}") }));
        ann.write("a.txt", text);
        here.land(&world, &mut ann, &format!("Part {n}"));
    }
    here.ok(&world, &mut eva, "keep", json!({}));
    eva.write("mine.txt", "mine\n");

    // Somebody on another computer knows nothing about that.
    there.ok(&old, &mut cid, "start", json!({ "what": "Other" }));
    cid.write("b.txt", "b by cid\n");
    there.land(&old, &mut cid, "Other");
    here.ok(&old, &mut eva, "keep", json!({}));
    assert_eq!([eva.read("a.txt"), eva.read("b.txt"), eva.read("mine.txt")], ["1\n2 by ann\n3\n4\n", "b by cid\n", "mine\n"]);
    let line = old.line();
    old.settled();
    drop(line);
    assert_eq!(old.column("SELECT agent || ' ' || summary FROM changes WHERE id > 2 ORDER BY id"), ["cid Other", "ann Part 0", "ann Part 1"]);
    assert_eq!(old.trunk()["a.txt"], "1\n2 by ann\n3\n4\n");
    here.ok(&old, &mut eva, "keep", json!({}));
    assert_eq!(old.column("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path JOIN workspaces w ON w.id = workspace WHERE state = 'active'"), ["mine.txt"]);
    let news = here.ok(&old, &mut ann, "save", json!({}))["news"].to_string();
    assert!(news.contains("It is handed in again as S") && ann.read("b.txt") == "b by cid\n", "{news}");
}

#[test]
fn whoever_goes_on_from_a_change_that_lost_its_place_lands_only_what_is_new() {
    let world = World::with(FILES);
    let (mut ann, mut cid) = (world.agent("ann"), world.agent("cid"));
    let [mut here, mut there] = [Computer::default(), Computer::default()];
    here.ok(&world, &mut ann, "start", json!({ "what": "Numbers" }));
    let old = world.killed();
    ann.write("a.txt", "1\n2\n3\n4\n");
    here.land(&world, &mut ann, "Four");
    ann.write("a.txt", "1\n2\n3\n5\n4\n");
    there.ok(&old, &mut cid, "start", json!({ "what": "Other" }));
    cid.write("b.txt", "b by cid\n");
    there.land(&old, &mut cid, "Other");
    for (summary, text) in [("Five", "1\n2\n3\n5\n4\n"), ("Six", "1\n2\n3\n6\n5\n4\n")] {
        ann.write("a.txt", text);
        here.ok(&old, &mut ann, "land", json!({ "summary": summary, "why": "Because.", "more": true }));
        here.ok(&old, &mut ann, "save", json!({}));
    }
    let line = old.line();
    old.settled();
    drop(line);
    ann.write("a.txt", "1\n2\n3\n7\n6\n5\n4\n");
    here.land(&old, &mut ann, "Seven");
    assert_eq!(old.trunk()["a.txt"], "1\n2\n3\n7\n6\n5\n4\n");
    assert_eq!(old.column("SELECT summary || ' ' || added FROM changes WHERE id > 2 ORDER BY id"), ["Other 1", "Four 1", "Five 1", "Six 1", "Seven 1"]);
}

#[test]
fn nobody_brings_in_something_that_has_never_landed() {
    let world = World::with(FILES);
    let mut ann = world.agent("ann");
    let mut computer = Computer::default();
    computer.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    let old = world.killed();
    ann.write("a.txt", "by ann\n");
    computer.land(&world, &mut ann, "One");
    let receipt = computer.receipts().read(*computer.receipts().all().last().unwrap()).unwrap();
    for at in [0, 31, 40, receipt.len() - 1] {
        let mut other = receipt.to_vec();
        other[at] ^= 1;
        assert!(back::bring(&old.project, &other).unwrap() == Brought::Wrong, "{at}");
    }
    let longer = [&receipt[..], b"more"].concat();
    for other in [&b""[..], &[7; 32], &receipt[..32], &receipt[..100], &longer] {
        assert!(back::bring(&old.project, other).unwrap() == Brought::Wrong);
    }
    // The receipt of another hub, and of another project of this one.
    let stranger = World::with(FILES);
    assert!(back::bring(&stranger.project, &receipt).unwrap() == Brought::Wrong);
    let other = old.hub.create("other").unwrap();
    assert!(back::bring(&other, &receipt).unwrap() == Brought::Wrong);
    assert_eq!(old.trunk()["a.txt"], "1\n2\n3\n");
    assert_eq!([(); 2].map(|()| back::bring(&old.project, &receipt).unwrap()), [Brought::Kept, Brought::Kept]);
    assert_eq!(log(&old), log(&world));
}

/// Two people, each on a computer of their own with an agent, and a hub that goes back at any moment to any
/// earlier one. Everybody writes only below their own name, so nothing ever collides. No line leaves a folder
/// that it was in, nobody gets stuck, and in the end trunk has everything that an agent has written, once. Each agent
/// has a file of its own with all of it new every time, about as large as what there is room for in the receipts.
/// Now and then that is nowhere any more when the hub needs it. Then what had landed is handed in by everybody who has
/// it, and they have to settle that. Nobody can offer the files of the others, or one that nobody ever edits, and that
/// is no reason for any of them to go.
#[test]
fn a_hub_goes_back_at_any_moment_and_nothing_is_lost_or_doubled() {
    let again = |world: &World| world.column("SELECT hex(hash) FROM lost UNION ALL SELECT id || state FROM submissions WHERE id IN (SELECT s.id FROM submissions s, json_each(s.taken))");
    let (mut seeds, mut gave_up) = (0, vec![]);
    'seeds: for seed in storms() {
        seeds += 1;
        let mut dice = Dice(seed);
        let text = ["ann", "ben", "cid", "eva", "kim", "pia"].map(|name| format!("{name}\n\n\n\n")).concat();
        let mut world = World::with(&[("a.txt", &text), ("b.txt", &text), ("waits.txt", "as it was\n")]);
        let mut computers = [("eva", "ann"), ("kim", "ben"), ("pia", "cid")].map(|(person, agent)| (Computer::default(), [world.person(person), world.agent(agent)]));
        for (computer, team) in &mut computers {
            for who in team {
                who.not_offered = ["waits.txt", "ann.txt", "ben.txt", "cid.txt"].iter().filter(|path| **path != format!("{}.txt", who.who.name)).map(|path| path.to_string()).collect();
                computer.ok(&world, who, "keep", json!({}));
            }
        }
        let mut earlier = vec![world.killed()];
        let mut written = vec![];
        let mut large: HashMap<String, String> = HashMap::new();
        let log = var("LOG").is_ok();
        for step in 0..60 {
            if computers.iter().any(|(computer, _)| computer.gave_up) {
                break;
            }
            if log {
                println!("  {:?}", world.column("SELECT 'W' || id || ' ' || agent || ' C' || base || ' ' || taken || ifnull(' T' || task, '') FROM workspaces WHERE state = 'active' UNION ALL SELECT 'S' || id || ' W' || workspace || ' ' || state || ' ' || taken || ifnull(' C' || change, '') FROM submissions UNION ALL SELECT 'lost C' || base || ' ' || taken FROM lost"));
            }
            let (computer, team) = &mut computers[dice.roll(3)];
            computer.look(team);
            let what = dice.roll(22);
            let is_agent = what > 3 || dice.roll(2) == 0;
            let who = &mut team[usize::from(is_agent)];
            let name = who.who.name.clone();
            if log {
                println!("{step}: {what} {name}");
            }
            match what {
                0..=7 => {
                    let path = ["a.txt", "b.txt"][dice.roll(2)];
                    let word = format!("{name}-{step}");
                    let text = who.read(path).replacen(&format!("{name}\n"), &format!("{name}\n{word}\n"), 1);
                    who.write(path, &text);
                    written.push((is_agent, path, word));
                }
                // Something new puts aside what hasn't landed.
                8 => {
                    if !who.who.person && computer.call(&world, who, "land", json!({ "summary": format!("Step {step}"), "why": "Because." })).is_err_and(|e| e.is("nothing_to_land") || e.is("behind")) {
                        computer.ok(&world, who, "start", json!({ "what": format!("Task {step}") }));
                    }
                }
                9..=10 => _ = computer.ok(&world, who, "save", json!({})),
                11..=13 => match computer.call(&world, who, "land", json!({ "summary": format!("Step {step}"), "why": "Because.", "more": step % 2 == 0 })) {
                    Err(e) if !e.is("nothing_to_land") && !e.is("behind") => panic!("seed {seed}, step {step}: {e:?}"),
                    _ => {}
                },
                14..=16 => _ = computer.ok(&world, &mut team[0], "keep", json!({})),
                17..=18 => earlier.push(world.killed()),
                // While something is handed in again, no hub forgets that once more: some folders would have it as
                // it was in the beginning, and others as it has landed since. Then somebody has to settle it.
                20..=21 => {
                    let who = &mut team[1];
                    let (word, room) = (format!("{}-{step}\n", who.who.name), ROOM as usize);
                    let size = [20, room / 2, room - 20 + dice.roll(40), 3 * room][dice.roll(4)];
                    let text = word.repeat(size / word.len() + 1);
                    who.write(&format!("{}.txt", who.who.name), &text);
                    large.insert(who.who.name.clone(), text);
                }
                _ if again(&world) != again(&earlier[0]) => earlier = vec![world.killed()],
                _ => {
                    world = earlier.swap_remove(dice.roll(earlier.len()));
                    // What was later than that has never been.
                    earlier = vec![world.killed()];
                    if dice.roll(2) == 0 {
                        drop(world.line());
                    }
                }
            }
            if dice.roll(8) == 0 {
                // A new computer hasn't got all of them, and then another one has to bring them.
                let n = dice.roll(3);
                let other: Vec<On> = computers[(n + 1) % 3].0.receipts().all();
                if !other.is_empty() {
                    computers[n].0.receipts().remove(other[dice.roll(other.len())]);
                }
            }
            if dice.roll(3) == 0 {
                let line = world.line();
                world.settled();
                drop(line);
            }
            for (_, team) in &computers {
                for who in team {
                    if let Some(text) = large.get(&who.who.name) {
                        assert_eq!(&who.read(&format!("{}.txt", who.who.name)), text, "seed {seed}, step {step}");
                    }
                    for (_, path, word) in written.iter().filter(|(.., word)| word.starts_with(&who.who.name)) {
                        assert_eq!(who.read(path).matches(&format!("{word}\n")).count(), 1, "seed {seed}, step {step}: {word} in the folder of {}\n{}", who.who.name, who.read(path));
                    }
                }
            }
        }
        for _ in 0..12 {
            for n in 0..3 {
                if computers.iter().any(|(computer, _)| computer.gave_up) {
                    gave_up.push(seed);
                    continue 'seeds;
                }
                let (computer, team) = &mut computers[n];
                computer.look(team);
                let [person, agent] = team;
                // What no computer has, nobody waits for any more.
                computer.time_passes(PATIENT / 9);
                for summary in ["The rest", "All"] {
                    if let Err(e) = computer.call(&world, agent, "land", json!({ "summary": summary, "why": "Because." })) {
                        assert!(e.is("nothing_to_land") || e.is("behind") || computer.gave_up, "seed {seed}: {e:?}");
                    }
                }
                let line = world.line();
                world.settled();
                drop(line);
                computer.ok(&world, person, "keep", json!({}));
            }
        }
        let trunk = world.trunk();
        assert_eq!(trunk["waits.txt"], "as it was\n", "seed {seed}");
        for (name, text) in &large {
            let path = format!("{name}.txt");
            assert_eq!(&trunk[&path], text, "seed {seed}: trunk");
            for (_, [person, _]) in &computers {
                assert_eq!(&person.read(&path), text, "seed {seed}: {}", person.who.name);
            }
        }
        for (is_agent, path, word) in &written {
            let line = format!("{word}\n");
            assert_eq!(trunk[*path].matches(&line).count(), usize::from(*is_agent), "seed {seed}: {word} on trunk\n{}", trunk[*path]);
            for (_, [person, _]) in &computers {
                let is_there = *is_agent || word.starts_with(&person.who.name);
                assert_eq!(person.read(path).matches(&line).count(), usize::from(is_there), "seed {seed}: {word} in the folder of {}\n{}", person.who.name, person.read(path));
            }
        }
    }
    assert!(gave_up.len() * 5 <= seeds, "too often nobody has what the hub needs: {gave_up:?}");
}

/// Everything of a hub that has stopped.
fn copied(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for file in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let to = to.join(file.file_name());
        if file.path().is_dir() { copied(&file.path(), &to) } else { _ = std::fs::copy(file.path(), to) }
    }
}

#[test]
fn after_a_hub_has_gone_back_nobody_but_the_owner_gets_in_until_they_have_looked() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let people = &hub.server.hub.people;
    people.write(|db| ["ben", "max"].iter().try_for_each(|name| add_person(db, name))).unwrap();
    let place = people.find("kim/p", Some("kim")).unwrap();
    people.write(|db| ["ben", "max"].iter().try_for_each(|name| put_in(db, place.id, name, Some("kim")))).unwrap();
    let agent = |name: &str, person: &str| {
        let token = people.let_in_person(person, None, "").unwrap();
        hub.post("/api/join", &token, &json!({ "project": "kim/p", "name": name })).json()["token"].as_str().unwrap().to_string()
    };
    let (bob, mia) = (agent("bob", "ben"), agent("mia", "max"));
    people.set_public(&place, Some(ChangeId(1))).unwrap();
    back::key(&hub.home().join("hub")).unwrap();
    let (home, old) = (hub.stop(), tempfile::tempdir().unwrap());
    copied(home.path(), old.path());

    // Something lands, Ben is sent away, and then the hub goes back to before that.
    let hub = Running::at(home, With::default());
    let mut eva = Agent::of(&hub.project(), "ann");
    eva.start("One");
    eva.write("a.txt", "1\n");
    eva.land("One");
    let receipt = back::receipts(&hub.project(), &[], None, ROOM).unwrap().pop().unwrap().1;
    let kim = hub.server.hub.people.who(&hub.person).unwrap().who.clone();
    hub.server.hub.send_away(&place, &kim, "ben").unwrap();
    hub.stop();
    let hub = Running::at(old, With::default());
    let people = &hub.server.hub.people;
    let show = |token: &str| hub.post("/api/p/kim/p/show", token, &json!({ "args": {} }));
    let bring = || hub.send("POST", "/api/p/kim/p/back", &format!("authorization: Bearer {ann}\r\n"), &receipt).json()["kept"].clone();
    assert_eq!(show(&bob).status, 200, "nobody knows it yet");
    assert_eq!(bring(), true);
    assert_eq!([&bob, &mia].map(|token| show(token).code()), [(409, "unsure".to_string()), (409, "unsure".into())]);
    assert!(people.find("kim/p", None).unwrap_err().is("no_project"));
    assert!(show(&ann).reply().to_string().contains("One"));

    let place = people.find("kim/p", Some("kim")).unwrap();
    assert!(place.unsure);
    hub.server.hub.looked(&place, &kim, &["max".to_string()].into(), true).unwrap();
    assert_eq!([show(&bob).status, show(&mia).status, show(&ann).status], [401, 200, 200]);
    assert_eq!(people.find("kim/p", None).unwrap().since, Some(ChangeId(1)));
    // Another computer brings the same, and nobody is asked twice.
    assert_eq!(bring(), true);
    assert_eq!(show(&mia).status, 200);
}

/// Ann lands a step, and the hub goes back to when that was in line. She goes on before anybody brings it back.
fn goes_on_before_it_comes_back(was_in_line: bool, something_else: bool) {
    let world = World::with(FILES);
    world.check("true");
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    let [mut here, mut there] = [Computer::default(), Computer::default()];
    here.ok(&world, &mut ann, "start", json!({ "what": "Numbers" }));
    ann.write("a.txt", "1\n2\n3\n4\n");
    here.ok(&world, &mut ann, "save", json!({}));
    let mut old = world.killed();
    // She never hears about it.
    ann.lost("x", "land", json!({ "summary": "Four", "why": "Because.", "more": true }));
    if was_in_line {
        old = world.killed();
    }
    let line = world.line();
    world.settled();
    drop(line);
    assert_eq!(world.trunk()["a.txt"], "1\n2\n3\n4\n");
    there.ok(&world, &mut ben, "start", json!({ "what": "Look" }));

    if something_else {
        old.rules(json!({ "checks": [] }));
        let mut other = Computer::default();
        other.ok(&old, &mut cid, "start", json!({ "what": "Other" }));
        cid.write("b.txt", "b by cid\n");
        other.land(&old, &mut cid, "Other");
    }
    ann.write("later.txt", "later\n");
    ann.write("a.txt", "0\n1\n2\n3\n4\n");
    here.ok(&old, &mut ann, "save", json!({}));
    there.ok(&old, &mut ben, "save", json!({}));
    for _ in 0..2 {
        here.ok(&old, &mut ann, "save", json!({}));
        assert_eq!([ann.read("later.txt"), ann.read("a.txt")], ["later\n", "0\n1\n2\n3\n4\n"]);
        let line = old.line();
        old.settled();
        drop(line);
    }
    here.land(&old, &mut ann, "Later");
    let line = old.line();
    old.settled();
    drop(line);
    assert_eq!([&old.trunk()["later.txt"], &old.trunk()["a.txt"]], ["later\n", "0\n1\n2\n3\n4\n"]);
    let all: &[&str] = match (something_else, was_in_line) {
        (false, _) => &["Four 1", "Later 2"],
        // Without a check it has landed once more by itself.
        (true, true) => &["Four 1", "Other 1", "Later 2"],
        (true, false) => &["Other 1", "Four 1", "Later 2"],
    };
    assert_eq!(old.column("SELECT summary || ' ' || added FROM changes WHERE id > 2 ORDER BY id"), all);
}

#[test]
fn whoever_went_on_after_handing_in_keeps_that_when_it_comes_back() {
    goes_on_before_it_comes_back(true, false);
    goes_on_before_it_comes_back(false, false);
}

#[test]
fn whoever_went_on_after_handing_in_keeps_that_when_it_is_handed_in_again() {
    goes_on_before_it_comes_back(true, true);
    goes_on_before_it_comes_back(false, true);
}

#[test]
fn a_receipt_waits_until_another_computer_has_brought_what_is_missing() {
    let world = World::with(FILES);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    let [mut anns, mut bens, mut cids] = [Computer::default(), Computer::default(), Computer::default()];
    cids.ok(&world, &mut cid, "start", json!({ "what": "Nothing" }));
    bens.ok(&world, &mut ben, "start", json!({ "what": "Much" }));
    let old = world.killed();
    anns.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    ann.write("a.txt", "by ann\n");
    anns.land(&world, &mut ann, "One");
    // Too much to travel along, and only those who have it in their directory can bring it.
    let much = "much\n".repeat(200);
    ben.write("much.txt", &much);
    bens.land(&world, &mut ben, "Much");
    cids.ok(&world, &mut cid, "save", json!({}));
    for computer in [&cids, &bens] {
        computer.receipts().all().into_iter().filter(|on| on.0.0 != 4).for_each(|on| computer.receipts().remove(on));
    }
    cid.write("cid.txt", "cid\n");

    assert_eq!(cids.call(&old, &mut cid, "save", json!({})).unwrap_err().code, "behind");
    assert_eq!(bens.call(&old, &mut ben, "save", json!({})).unwrap_err().code, "behind");
    assert_eq!([cids.numbers(), bens.numbers()], [[4], [4]]);
    anns.ok(&old, &mut ann, "save", json!({}));
    bens.patiently_saves(&old, &mut ben);
    cids.patiently_saves(&old, &mut cid);
    assert_eq!(log(&old), log(&world));
    assert_eq!(old.trunk()["much.txt"], much);
    assert_eq!(old.column("SELECT p.path FROM edits e JOIN paths p ON p.id = e.path"), ["cid.txt"]);
}

#[test]
fn a_large_change_hides_none_of_those_before_it() {
    let world = World::with(FILES);
    let mut ann = world.agent("ann");
    let mut anns = Computer::default();
    anns.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    let old = world.killed();
    let mut others = World::killed(&old).agent("ben");
    others.follow(&world);
    others.start("Small");
    others.write("b.txt", "b by ben\n");
    others.land("Small");
    ann.write("much.txt", &"much\n".repeat(200));
    anns.land(&world, &mut ann, "Much");
    assert_eq!(anns.numbers(), [2, 3, 4]);
    anns.ok(&old, &mut ann, "save", json!({}));
    assert_eq!(log(&old), log(&world));
}

#[test]
fn what_nobody_can_bring_back_is_in_the_way_of_nothing_that_is_newer() {
    let world = World::with(FILES);
    let mut ann = world.agent("ann");
    let mut anns = Computer::default();
    anns.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    let old = world.killed();
    // It is in no receipt, and soon in no directory.
    for text in ["much\n".repeat(200), "little\n".into()] {
        ann.write("much.txt", &text);
        anns.land(&world, &mut ann, "Much");
        anns.ok(&world, &mut ann, "start", json!({ "what": "And on" }));
    }
    assert_eq!(anns.call(&old, &mut ann, "save", json!({})).unwrap_err().code, "behind");
    anns.patiently_saves(&old, &mut ann);
    // Work goes on, and the hub goes back once more.
    anns.land(&old, &mut ann, "What was lost");
    assert_eq!(old.trunk()["much.txt"], "little\n");
    let later = old.killed();
    for n in 0..2 {
        anns.ok(&old, &mut ann, "start", json!({ "what": "And on" }));
        ann.write("a.txt", &format!("{n}\n"));
        anns.land(&old, &mut ann, "And on");
    }
    anns.ok(&later, &mut ann, "save", json!({}));
    assert_eq!(log(&later), log(&old));
}

#[test]
fn what_was_taken_back_is_open_again_also_if_both_are_handed_in_again() {
    for something_else in [false, true] {
        let world = World::with(FILES);
        let (mut ann, mut cid) = (world.agent("ann"), world.agent("cid"));
        let mut here = Computer::default();
        here.ok(&world, &mut ann, "start", json!({ "what": "Wrong" }));
        let old = world.killed();
        ann.write("a.txt", "wrong\n");
        here.land(&world, &mut ann, "Wrong");
        here.ok(&world, &mut ann, "undo", json!({ "what": "C3", "why": "It is wrong." }));
        let tasks = "SELECT title || ' ' || state FROM tasks WHERE title = 'Wrong'";
        assert_eq!(world.column(tasks), ["Wrong open"]);
        if something_else {
            let mut other = Computer::default();
            other.ok(&old, &mut cid, "start", json!({ "what": "Other" }));
            cid.write("b.txt", "b by cid\n");
            other.land(&old, &mut cid, "Other");
        }
        here.ok(&old, &mut ann, "save", json!({}));
        let line = old.line();
        old.settled();
        drop(line);
        assert_eq!(old.trunk()["a.txt"], "1\n2\n3\n");
        assert_eq!(old.column(tasks), ["Wrong open"], "{something_else}");
        let undone = old.column("SELECT c.id || ' ' || s.undoes FROM changes c JOIN submissions s ON s.id = c.submission WHERE kind = 'undo'");
        assert_eq!(undone, [if something_else { "5 4" } else { "4 3" }]);
    }
}

#[test]
fn what_waits_goes_on_waiting_when_the_hub_has_got_something_else_back() {
    let world = World::with(FILES);
    let (mut ann, mut ben, mut cid, mut dan) = (world.agent("ann"), world.agent("ben"), world.agent("cid"), world.agent("dan"));
    let [mut anns, mut bens, mut cids, mut dans] = [Computer::default(), Computer::default(), Computer::default(), Computer::default()];
    for (computer, who) in [(&mut anns, &mut ann), (&mut bens, &mut ben), (&mut cids, &mut cid), (&mut dans, &mut dan)] {
        computer.ok(&world, who, "start", json!({ "what": "Something" }));
    }
    let old = world.killed();
    ann.write("one.txt", "one\n");
    anns.land(&world, &mut ann, "One");
    ben.write("two.txt", "two\n");
    bens.land(&world, &mut ben, "Two");
    // Cid's computer has Two, but not One, which that stands on.
    cids.ok(&world, &mut cid, "save", json!({}));
    cids.receipts().all().into_iter().filter(|on| on.0.0 == 3).for_each(|on| cids.receipts().remove(on));

    let later = old.killed();
    for n in 3..=8 {
        dan.write("dan.txt", &format!("{n}\n"));
        dans.ok(&old, &mut dan, "land", json!({ "summary": format!("{n}"), "why": "Because.", "more": true }));
    }
    cids.patiently_saves(&old, &mut cid);
    assert_eq!(cids.numbers(), [2, 3, 4, 4, 5, 6, 7, 8]);
    // Somebody else there has no edits of their own.
    let mut eve = old.agent("eve");
    cids.ok(&old, &mut eve, "save", json!({}));
    // Of what has landed since it has only the newest. The hub goes back once more, and gets that back first.
    let (all, two) = (cids.receipts().all(), cids.receipts().known());
    all.into_iter().filter(|on| on.0.0 != 4 && on.0.0 != 8 || on.0.0 == 4 && two.contains(on)).for_each(|on| cids.receipts().remove(on));
    assert_eq!(cids.numbers(), [4, 8]);
    assert_eq!(cids.call(&later, &mut eve, "save", json!({})).unwrap_err().code, "behind");
    dans.ok(&later, &mut dan, "save", json!({}));
    cids.time_passes(PATIENT / 2);
    cids.ok(&later, &mut eve, "save", json!({}));
    anns.ok(&later, &mut ann, "save", json!({}));
    cids.time_passes(4 * PATIENT);
    cids.ok(&later, &mut eve, "save", json!({}));
    let line = later.line();
    later.settled();
    drop(line);
    assert_eq!((&*later.trunk()["one.txt"], &*later.trunk()["two.txt"], &*later.trunk()["dan.txt"]), ("one\n", "two\n", "8\n"));
}

#[test]
fn what_a_computer_has_does_not_come_again_while_something_is_handed_in_again() {
    let world = World::with(FILES);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let [mut anns, mut bens] = [Computer::default(), Computer::default()];
    anns.ok(&world, &mut ann, "start", json!({ "what": "One" }));
    bens.ok(&world, &mut ben, "start", json!({ "what": "Two" }));
    let old = world.killed();
    // More than it names.
    for n in 3..=14 {
        ann.write("a.txt", &format!("{n}\n"));
        anns.ok(&world, &mut ann, "land", json!({ "summary": format!("{n}"), "why": "Because.", "more": true }));
    }
    ben.write("b.txt", "by ben\n");
    bens.land(&old, &mut ben, "Two");
    anns.ok(&old, &mut ann, "save", json!({}));
    assert_eq!(anns.numbers(), [2, 3].into_iter().chain(3..=14).collect::<Vec<_>>());
    let knows = anns.receipts().known();
    assert_eq!(knows[0].0.0, 14);
    assert!(back::receipts(&old.project, &knows, Some(0), ROOM).unwrap().is_empty());
}
