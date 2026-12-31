//! Somebody pulls the plug, at every moment of a story (core/plug.rs). Whoever comes back finds
//! everything they did, once.

use crate::player::{Player, kill, wait_for};
use crate::truth;
use crate::world::World;
use knujia_core::plug::PULLED;
use std::ops::Range;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

/// Which moments: a few in every run, and all of them with `PLUG=all`. `PLUG=17` is only that one.
fn moments(part: usize, parts: usize) -> impl Iterator<Item = usize> {
    let plug = std::env::var("PLUG").unwrap_or_default();
    let range: Range<usize> = plug.parse().map_or(1..1000, |n: usize| n..n + 1);
    let step = if plug.is_empty() { parts * 3 } else if range.len() == 1 { 1 } else { parts };
    let first = if range.len() == 1 { 0 } else { part };
    range.skip(first).step_by(step)
}

/// An agent's day. Each part may be cut off, and is done again then.
fn work(kim: &Player, ben: &Player, n: usize) {
    kim.start(&format!("Task {n}"));
    kim.write(&format!("kim/{n}.txt"), &format!("begun {n}\n"));
    kim.ok(&["save", "--note", "Half of it"]);
    kim.write(&format!("kim/{n}.txt"), &format!("done {n}\n"));
    ben.ok(&["save"]);
    ben.edit("a.txt", "end\n", &format!("ben {n}\nend\n"));
    ben.land(&format!("Ben's {n}"));
    let text = kim.read("a.txt");
    kim.write("a.txt", &format!("kim {n}\n{text}"));
    kim.land(&format!("Kim's {n}"));
}

/// Everything that anybody wrote is on trunk, once.
fn all_there(world: &World, done: &[usize]) {
    let trunk = world.trunk();
    for n in done {
        assert_eq!(trunk.get(&format!("kim/{n}.txt")), Some(&format!("done {n}\n")), "moment {n}");
        for line in [format!("kim {n}"), format!("ben {n}")] {
            assert_eq!(trunk["a.txt"].lines().filter(|l| **l == line).count(), 1, "moment {n}: {line} in\n{}", trunk["a.txt"]);
        }
    }
}

fn hub_dies(part: usize) {
    let world = World::with(&[("a.txt", "begin\nend\n")]);
    let mut done = vec![];
    for n in moments(part, 3) {
        world.kill();
        world.kill_hub();
        world.serve(&format!("serve {n}"));
        let (kim, ben) = (world.agent("kim"), world.agent("ben"));
        work(&kim, &ben, n);
        done.push(n);
        let was_pulled = world.has_ended();
        assert!(was_pulled.is_none_or(|code| code == PULLED), "{was_pulled:?}");
        all_there(&world, &done);
        kim.ok(&["save"]);
        ben.ok(&["save"]);
        truth::check(&world, &[&kim, &ben, &world.person()]);
        if was_pulled.is_none() {
            break;
        }
    }
    assert!(!done.is_empty());
}

#[test]
fn a_hub_that_dies_loses_nothing_1() {
    hub_dies(0);
}

#[test]
fn a_hub_that_dies_loses_nothing_2() {
    hub_dies(1);
}

#[test]
fn a_hub_that_dies_loses_nothing_3() {
    hub_dies(2);
}

/// A command dies in the middle, and its agent calls it again.
#[test]
fn a_command_that_dies_can_be_repeated() {
    let world = World::with(&[("a.txt", "begin\nend\n")]);
    let kim = world.agent("kim");
    for (command, words) in [("start", vec!["start", "Something"]), ("save", vec!["save"]), ("land", vec!["land", "It", "Because."])] {
        for n in moments(0, 1) {
            let line = format!("{command} {n}");
            if command != "start" {
                let text = if kim.dir.join("a.txt").exists() { kim.read("a.txt") } else { String::new() };
                kim.write("a.txt", &format!("{line}\n{text}"));
            }
            let status = kim.command(&words).env("KNUJIA_PLUG", &line).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            let was_pulled = status.code() == Some(PULLED);
            assert!(was_pulled || status.success(), "{line}: {status}");
            if command == "land" {
                // It may have landed already.
                let said = kim.say(&words);
                assert!(said.ok || said.reply["error"]["code"] == "nothing_to_land", "{line}: {:#}", said.reply);
                assert_eq!(world.trunk()["a.txt"].lines().filter(|l| *l == line).count(), 1, "{line}");
            } else {
                kim.ok(&words);
            }
            if !was_pulled {
                break;
            }
        }
    }
    truth::check(&world, &[&kim]);
    wait_for("the hub to end", || world.hub_process().is_none_or(|pid| !crate::player::is_alive(pid)));
}

#[test]
fn a_hub_that_is_killed_while_it_starts_starts_again() {
    let world = World::with(&[("a.txt", "1\n")]);
    let ben = world.agent("ben");
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // Each one as soon as it has a number, for as long as this takes three of them.
            let mut last = None;
            for _ in 0..3 {
                let new = loop {
                    match world.hub_process() {
                        Some(pid) if last != Some(pid) => break pid,
                        _ if done.load(SeqCst) => return,
                        _ => {}
                    }
                };
                kill(new);
                last = Some(new);
            }
        });
        let said = ben.say(&["save"]);
        done.store(true, SeqCst);
        assert!(said.ok, "{:#}", said.reply);
    });
}

/// On a busy computer it can take a while until a hub that has begun answers.
#[test]
fn nobody_starts_a_second_hub_while_one_begins() {
    let world = World::with(&[("a.txt", "1\n")]);
    let ben = world.agent("ben");
    world.kill();
    // The mark of a hub that lives.
    let mark = std::fs::File::options().write(true).open(world.home().join("hub/hub.pid")).unwrap();
    mark.lock().unwrap();
    std::thread::scope(|scope| {
        let save = scope.spawn(|| ben.say(&["save"]));
        // Longer than a second hub would try to get the mark.
        let lock = std::fs::File::options().write(true).create(true).truncate(false).open(world.home().join("start.lock")).unwrap();
        wait_for("somebody who starts a hub", || lock.try_lock().map(|()| lock.unlock().unwrap()).is_err());
        std::thread::sleep(Duration::from_secs(1));
        drop(mark);
        let said = save.join().unwrap();
        assert!(said.ok, "{:#}", said.reply);
    });
    let log = std::fs::read_to_string(world.home().join("hub/hub.log")).unwrap();
    assert!(!log.contains("already_running"), "{log}");
}
