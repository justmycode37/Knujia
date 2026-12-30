//! Housekeeping: what is needed stays, whatever happens at the same time.

use crate::world::{Agent, World};
use knujia_core::Hash;
use knujia_core::objects::{self, NewObjects, Source};
use knujia_core::time::now;
use rusqlite::Connection;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const NEVER: &dyn Fn() -> bool = &|| false;

fn file(world: &World) -> PathBuf {
    world.home().join("hub/projects/test.db")
}

/// Looks at the tables from outside.
fn count(world: &World, sql: &str) -> i64 {
    Connection::open(file(world)).unwrap().query_one(sql, (), |row| row.get(0)).unwrap()
}

/// Everything but what is needed goes, also what came in just now.
fn sweep(world: &World) -> usize {
    world.project.sweep(Duration::ZERO, NEVER).unwrap() + world.project.sweep(Duration::ZERO, NEVER).unwrap()
}

#[test]
fn what_nothing_refers_to_goes_and_everything_else_stays() {
    let world = World::with(&[("a/b.txt", "one\n"), ("c.txt", "two\n")]);
    let mut ann = world.agent("ann");
    ann.start("Paint it");
    ann.write("a/b.txt", "three\n");
    ann.save();
    let mut lost = NewObjects::default();
    let data: std::sync::Arc<[u8]> = b"nobody needs this".as_slice().into();
    lost.blobs.insert(Hash::of(&data), data.clone());
    world.project.change(|view| view.pack(lost.clone()), |tx, packed| Ok(tx.put(&packed)?.then_some(()))).unwrap();
    // It came in just now, so somebody may be about to use it.
    assert_eq!(world.project.sweep(Duration::from_secs(3600), NEVER).unwrap(), 0);
    assert!(world.project.read(|view| view.blob(Hash::of(&data))).is_ok());
    assert_eq!(sweep(&world), 1);
    assert!(world.project.read(|view| view.blob(Hash::of(&data))).is_err());
    assert_eq!(world.project.problems(NEVER).unwrap(), Vec::<String>::new());
    // The state before the edit is still there to go back to.
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a/b.txt"), "one\n");
    let ben = world.agent("ben").start("Look at it");
    assert!(ben["task"].is_string());
}

#[test]
fn old_states_go_but_not_the_way_back() {
    let world = World::with(&[("a.txt", "0\n")]);
    let mut ann = world.agent("ann");
    ann.start("Count");
    for n in 1..6 {
        ann.write("a.txt", &format!("{n}\n"));
        // Only what is saved on purpose is something to come back to.
        ann.ok(if n == 2 { "save" } else { "keep" }, json!({}));
    }
    let states = "SELECT count(*) FROM checkpoints WHERE workspace = 2";
    assert_eq!(count(&world, states), 6);
    world.project.forget(now(), NEVER).unwrap();
    assert_eq!(count(&world, states), 6);
    world.project.forget(now() + 15 * 86_400_000, NEVER).unwrap();
    // The beginning, the one that was wanted, and the last.
    assert_eq!(count(&world, states), 3);
    // And the last that was heard of the directory.
    assert_eq!(count(&world, "SELECT 10 * (SELECT count(*) FROM calls) + (SELECT count(*) FROM desks WHERE agent = 'ann')"), 1);
    sweep(&world);
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "2\n");
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "0\n");
}

#[test]
fn nothing_is_lost_when_it_is_swept_while_agents_work() {
    let world = World::with(&[("a.txt", "0\n"), ("d/b.txt", "0\n")]);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let sweeper = scope.spawn(|| {
            let mut swept = 0;
            while !done.load(Ordering::Relaxed) {
                // Everything is old at once, and what isn't needed any more is deleted right away.
                world.project.forget(now() + 15 * 86_400_000, NEVER).unwrap();
                swept += world.project.sweep(Duration::ZERO, NEVER).unwrap();
            }
            swept
        });
        let agents: Vec<_> = (0..4).map(|who| {
            let mut agent = world.agent(&format!("agent{who}"));
            // What a directory was made from goes after two weeks. Then it sends everything, as the
            // client does.
            let ask = |agent: &mut Agent, command: &str, args: serde_json::Value| loop {
                match agent.call(command, args.clone()) {
                    Err(e) if e.is("unknown_snapshot") => agent.start_over(),
                    other => break other.map(drop).unwrap(),
                }
            };
            scope.spawn(move || {
                for round in 0..12 {
                    ask(&mut agent, "start", json!({ "title": format!("Round {who} {round}") }));
                    let path = format!("d/{who}.txt");
                    // Back and forth, so that what was just let go is needed again.
                    for text in ["x\n", "y\n", "x\n"] {
                        agent.write(&path, text);
                        ask(&mut agent, "keep", json!({}));
                    }
                    agent.write(&path, &format!("{round}\n"));
                    ask(&mut agent, "land", json!({ "summary": format!("Round {who} {round}"), "why": "Because." }));
                }
            })
        }).collect();
        let all: Vec<_> = agents.into_iter().map(|agent| agent.join()).collect();
        // Also if one of them failed, or this would never end.
        done.store(true, Ordering::Relaxed);
        all.into_iter().for_each(|agent| agent.unwrap());
        assert!(sweeper.join().unwrap() > 0);
    });
    assert_eq!(world.project.problems(NEVER).unwrap(), Vec::<String>::new());
    let trunk = world.trunk();
    assert!((0..4).all(|who| trunk[&format!("d/{who}.txt")] == "11\n"), "{trunk:?}");
}

#[test]
fn a_clock_that_was_wrong_does_not_stop_the_housekeeping() {
    let world = World::with(&[("a.txt", "one\n")]);
    let copy = world.home().join("hub/backups/projects/test.db");
    let cared_for = |at: i64| Connection::open(file(&world)).unwrap().execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('cared_for', ?1)", [at.to_string()]).unwrap();
    cared_for(now() - 3_600_000);
    world.project.care(NEVER).unwrap();
    assert!(!copy.exists());
    // For a moment it was ten years later.
    cared_for(now() + 3650 * 86_400_000);
    world.project.care(NEVER).unwrap();
    assert!(copy.exists());
}

#[test]
fn a_copy_is_made_when_something_happened_and_all_is_well() {
    let world = World::with(&[("a.txt", "one\n")]);
    let copy = world.home().join("hub/backups/test.db");
    let made = || std::fs::metadata(&copy).unwrap().modified().unwrap();
    world.project.back_up(&copy, NEVER).unwrap();
    let first = made();
    world.project.back_up(&copy, NEVER).unwrap();
    assert_eq!(made(), first);
    let mut ann = world.agent("ann");
    ann.save();
    ann.write("a.txt", "two\n");
    ann.land("Two");
    world.project.back_up(&copy, NEVER).unwrap();
    assert_ne!(made(), first);
    let copied = knujia_hub::Project::open("copy", &copy, None).unwrap();
    assert_eq!(copied.read(|view| objects::files(view, view.head()?.tree)).unwrap().len(), 1);
    drop(copied);
    let good = made();

    // Now a bit on the disk turns over.
    ann.write("a.txt", "three\n");
    ann.land("Three");
    let db = Connection::open(file(&world)).unwrap();
    assert_eq!(db.execute("UPDATE objects SET data = CAST('THREE' || char(10) AS BLOB) WHERE data = CAST('three' || char(10) AS BLOB)", ()).unwrap(), 1);
    let error = world.project.back_up(&copy, NEVER).unwrap_err();
    assert!(error.is("damaged") && error.message.contains("object"), "{error:?}");
    assert_eq!(made(), good);
    db.execute("UPDATE changes SET why = 'Because I say so.' WHERE id = 2", ()).unwrap();
    assert!(world.project.problems(NEVER).unwrap().iter().any(|p| p.starts_with("C2 ")));
    db.execute("DELETE FROM objects WHERE is_tree = 0", ()).unwrap();
    assert!(world.project.problems(NEVER).unwrap().iter().any(|p| p.contains("gone")));
}
