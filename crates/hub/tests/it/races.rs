//! Everybody lands at the same moment. Whatever was worked out before somebody else was faster
//! must not count any more.

use crate::crash::check;
use crate::world::{Agent, World};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Mutex;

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
