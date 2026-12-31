//! Everybody lands at the same moment. Whatever was worked out before somebody else was faster
//! must not count any more.

use super::crash::check;
use super::world::{Agent, World};
use knujia_core::commands::Call;
use knujia_core::policy::Policy;
use knujia_core::wire::Blobs;
use knujia_hub::Caller;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Barrier, Mutex};
use std::time::Duration;

/// Four agents at once, each of whom does something again and again.
fn at_once(world: &World, times: usize, turn: impl Fn(&mut Agent, usize) + Sync) {
    std::thread::scope(|threads| {
        for name in ["ann", "ben", "cid", "dan"] {
            let (mut who, turn) = (world.agent(name), &turn);
            threads.spawn(move || (0..times).for_each(|i| turn(&mut who, i)));
        }
    });
}

fn file(who: &Agent, i: usize) -> String {
    format!("{}-{i}", who.who.name)
}

fn all_there(world: &World, times: usize) {
    let trunk = world.trunk();
    let missing: Vec<String> = ["ann", "ben", "cid", "dan"].iter().flat_map(|name| (0..times).map(move |i| format!("{name}-{i}"))).filter(|file| !trunk.contains_key(file)).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn whoever_lands_at_the_same_moment_gets_there_too() {
    let world = World::new();
    at_once(&world, 15, |who, i| {
        who.write(&file(who, i), "x\n");
        assert!(who.land("One")["landed"].is_string());
    });
    all_there(&world, 15);
    check(&world, 0);
}

#[test]
fn landing_again_while_the_line_moves_replaces_or_follows() {
    let world = World::new();
    world.check("true");
    let line = world.line();
    at_once(&world, 12, |who, i| {
        who.write(&file(who, i), "x\n");
        // The work may have landed in the meantime, together with this.
        _ = who.call("land", json!({ "summary": "One", "why": "-", "more": i % 3 == 0 }));
        std::thread::sleep(std::time::Duration::from_millis(i as u64 % 4 * 5));
    });
    world.settled();
    drop(line);
    check(&world, 0);
    all_there(&world, 12);
}

/// Whoever is told to stop doesn't ask again. Here there is always something, or somebody else is at it.
#[test]
fn nobody_is_told_to_stop_while_something_comes_back() {
    let world = World::new();
    let (ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    world.person("eve").ok("task", json!({ "tasks": ["Build it", { "title": "Paint it", "needs": "T1" }] }));
    ben.ok("start", json!({ "what": "T1" }));
    let turn = |all: &[&str]| world.project.write(|tx| all.iter().try_for_each(|sql| tx.run(sql, ()).map(drop))).unwrap();
    for i in 0..60 {
        std::thread::scope(|threads| {
            threads.spawn(|| match i % 2 {
                0 => turn(&["UPDATE tasks SET state = 'open', agent = NULL WHERE id = 1"]),
                _ => turn(&["UPDATE workspaces SET state = 'lost' WHERE agent = 'ann'", "UPDATE tasks SET state = 'taken', agent = 'ben' WHERE id = 1"]),
            });
            // Several times, so that one of them falls right between.
            for _ in 0..4 {
                let answer = Value::from(world.project.call(&ann.who, "", &Call::read("start", json!({})).unwrap(), None, &Blobs::new()).unwrap().reply);
                assert!(answer["next"] != super::world::DONE, "{i}: {answer}");
            }
        });
    }
}

#[test]
fn whoever_asks_at_the_same_moment_gets_another_task() {
    let world = World::new();
    let tasks: Vec<_> = (0..32).map(|i| json!({ "title": format!("Build part {i}") })).collect();
    world.person("eve").ok("task", json!({ "tasks": tasks }));
    let got = Mutex::new(BTreeSet::new());
    at_once(&world, 8, |who, i| {
        let gets = |who: &Agent, task: &Value| task.is_string() && got.lock().unwrap().insert((task.to_string(), who.who.name.clone()));
        let task = who.ok("start", json!({}))["task"].clone();
        gets(who, &task);
        // Whoever was quicker has the last ones already.
        if task.is_string() {
            who.write(&file(who, i), "x\n");
            let next = who.land("One")["yours_now"]["task"].clone();
            gets(who, &next);
        }
    });
    let got = got.into_inner().unwrap();
    let tasks: BTreeSet<_> = got.iter().map(|(task, _)| task).collect();
    assert_eq!((got.len(), tasks.len()), (32, 32), "{got:#?}");
}

/// Whoever has worked out that nothing is left to check doesn't know yet of a check that comes now.
#[test]
fn nothing_lands_without_a_check_that_was_there_before() {
    let world = World::with(&[("a.txt", "0\n")]);
    let mut ann = world.agent("ann");
    let newest = || world.count("SELECT max(id) FROM changes");
    for i in 0..60 {
        world.rules(json!({ "checks": [] }));
        ann.write(&format!("{i}.txt"), "new\n");
        let begin = Barrier::new(2);
        let before = std::thread::scope(|threads| {
            threads.spawn(|| { begin.wait(); ann.land("Counted") });
            begin.wait();
            std::thread::sleep(Duration::from_micros(i % 20 * 100));
            world.rules(json!({ "checks": [{ "name": "no", "run": "false" }] }));
            newest()
        });
        assert_eq!(newest(), before, "round {i}");
    }
}

#[test]
fn rules_in_memory_are_those_committed_last_and_none_gets_lost() {
    let world = World::with(&[("a.txt", "0\n")]);
    world.project.write(|tx| tx.run("CREATE TRIGGER full BEFORE INSERT ON settings WHEN NEW.value LIKE '%\"approvals\":7%' BEGIN SELECT RAISE(ABORT, 'no room'); END", ()).map(drop)).unwrap();
    let person = Caller { name: "pat".into(), person: true, ..Caller::default() };
    let says = |set: Value| world.project.call(&person, "", &Call::read("policy", json!({ "set": set })).unwrap(), None, &Blobs::new()).map(drop);
    says(json!({ "checks": [] })).unwrap();
    for i in 1..=5 {
        let check = format!("check {i}");
        std::thread::scope(|threads| {
            // All of them know the old rules before the first one can write.
            world.project.write(|_| {
                threads.spawn(|| says(json!({ "checks": [{ "name": &check, "run": "true" }] })).unwrap());
                threads.spawn(|| says(json!({ "approvals": i })).unwrap());
                threads.spawn(|| says(json!({ "approvals": 7 })).unwrap_err());
                std::thread::sleep(Duration::from_millis(20));
                Ok(())
            }).unwrap();
        });
        let rules = world.project.policy();
        assert_eq!((&*rules.checks[0].name, rules.approvals), (&*check, i), "round {i}");
        let stored = world.column("SELECT value FROM settings WHERE key = 'policy'").remove(0);
        assert_eq!(serde_json::from_str::<Policy>(&stored).unwrap(), *rules, "round {i}");
    }
}

#[test]
fn when_an_agent_was_heard_is_written_down_later_if_it_could_not_be_now() {
    let world = World::with(&[("a.txt", "0\n")]);
    let mut ann = world.agent("ann");
    let sql = |sql: &str| world.project.write(|tx| tx.run(sql, ()).map(drop)).unwrap();
    ann.ok("show", json!({}));
    world.project.let_pass(Duration::from_secs(1));
    ann.ok("show", json!({}));
    sql("UPDATE agents SET heard = 0");
    sql("CREATE TRIGGER full BEFORE UPDATE ON agents BEGIN SELECT RAISE(ABORT, 'no room'); END");
    world.project.tick().unwrap_err();
    sql("DROP TRIGGER full");
    world.project.tick().unwrap();
    assert_eq!(world.count("SELECT heard > 0 FROM agents WHERE name = 'ann'"), 1);
}
