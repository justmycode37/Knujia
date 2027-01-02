//! Housekeeping: what is needed stays, whatever happens at the same time.

use super::world::{Agent, World};
use knujia_core::{Hash, err};
use knujia_core::objects::{self, NewObjects, Source};
use knujia_core::time::now;
use rusqlite::Connection;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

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
    world.project.sweep(Duration::ZERO, NEVER).unwrap();
    // The state before the edit is still there to go back to.
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a/b.txt"), "one\n");
    let ben = world.agent("ben").start("Look at it");
    assert!(ben["task"].is_string());
}

/// Only the line knows what two pieces of work look like together, until they land.
#[test]
fn what_the_line_has_merged_outlives_the_sweep() {
    let world = World::with(&[("a.txt", "a\nb\nc\nd\ne\nf\n")]);
    let waits = "if grep -q A a.txt && grep -q F a.txt; then : > runs; until test -e go; do sleep 0.01; done; echo broken > a.txt; fi";
    world.rules(json!({ "checks": [{ "name": "waits", "run": waits }, { "name": "reads", "run": "grep broken a.txt; [ $? = 1 ]" }] }));
    for (name, from, to) in [("ann", "a\n", "A\n"), ("ben", "f\n", "F\n")] {
        let mut who = world.agent(name);
        who.start(name);
        who.write("a.txt", &"a\nb\nc\nd\ne\nf\n".replace(from, to));
        who.land(name);
    }
    let _line = world.line();
    let slots = world.home().join("slots");
    let running = || std::fs::read_dir(&slots).ok()?.flatten().map(|slot| slot.path().join("files")).find(|files| files.join("runs").exists());
    world.wait_for("the check of both", || running().is_some());
    assert!(sweep(&world) > 0);
    std::fs::write(running().unwrap().join("go"), "").unwrap();
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "A\nb\nc\nd\ne\nF\n");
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
    // And the last that was heard of the directory and of ann: that call may come again after weeks without a hub.
    assert_eq!(count(&world, "SELECT 10 * (SELECT count(*) FROM calls WHERE agent = 'ann') + (SELECT count(*) FROM desks WHERE agent = 'ann')"), 11);
    sweep(&world);
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "2\n");
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "0\n");
}

#[test]
fn a_call_that_comes_again_after_days_gets_its_answer_also_if_it_had_several_steps() {
    let world = World::with(&[("a.txt", "0\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.ok("task", json!({ "tasks": [{ "title": "One" }, { "title": "Two" }, { "title": "Three" }] }));
    ann.ok("start", json!({}));
    let done = || json!({ "state": "done", "note": "Nothing to do." });
    let first = ann.lost("1", "task", done());
    // Each step has its own moment.
    world.project.write(|tx| tx.run("UPDATE calls SET at = at - 5 WHERE id = '1'", ())).unwrap();
    world.project.forget(now() + 15 * 86_400_000, NEVER).unwrap();
    assert_eq!(ann.again("1", "task", done())["task"], first["task"]);
    assert_eq!(world.column("SELECT title || ' ' || state FROM tasks WHERE title IN ('One', 'Two', 'Three') ORDER BY id"), ["One done", "Two taken", "Three open"]);
}

#[test]
fn nothing_is_lost_when_it_is_swept_while_agents_work() {
    let world = World::with(&[("a.txt", "0\n"), ("d/b.txt", "0\n")]);
    let (done, swept) = (AtomicBool::new(false), AtomicUsize::new(0));
    let last = std::thread::scope(|scope| {
        let sweeper = scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                // Everything is old at once, and what isn't needed any more is deleted right away.
                world.project.forget(now() + 15 * 86_400_000, NEVER).unwrap();
                swept.fetch_add(world.project.sweep(Duration::ZERO, NEVER).unwrap(), Ordering::Relaxed);
            }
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
            let swept = &swept;
            scope.spawn(move || {
                let mut round = 0;
                // On a busy computer it takes longer until something is swept.
                while round < 12 || round < 500 && swept.load(Ordering::Relaxed) == 0 {
                    ask(&mut agent, "start", json!({ "what": format!("Round {who} {round}") }));
                    let path = format!("d/{who}.txt");
                    // Back and forth, so that what was just let go is needed again.
                    for text in ["x\n", "y\n", "x\n"] {
                        agent.write(&path, text);
                        ask(&mut agent, "keep", json!({}));
                    }
                    agent.write(&path, &format!("{round}\n"));
                    ask(&mut agent, "land", json!({ "summary": format!("Round {who} {round}"), "why": "Because." }));
                    round += 1;
                }
                round - 1
            })
        }).collect();
        let all: Vec<_> = agents.into_iter().map(|agent| agent.join()).collect();
        // Also if one of them failed, or this would never end.
        done.store(true, Ordering::Relaxed);
        sweeper.join().unwrap();
        all.into_iter().map(|agent| agent.unwrap()).collect::<Vec<_>>()
    });
    assert!(swept.into_inner() > 0);
    assert_eq!(world.project.problems(NEVER).unwrap(), Vec::<String>::new());
    world.project.sweep(Duration::ZERO, NEVER).unwrap();
    let trunk = world.trunk();
    assert!(last.iter().enumerate().all(|(who, round)| trunk[&format!("d/{who}.txt")] == format!("{round}\n")), "{last:?} {trunk:?}");
}

#[test]
fn the_housekeeping_ends_also_while_an_agent_goes_on() {
    let world = World::with(&[("a.txt", "0\n")]);
    let (ann, steps) = (RefCell::new(world.agent("ann")), Cell::new(0));
    // Before each step there is one more call and one more state of a directory, and both are old at once.
    let goes_on = || {
        ann.borrow_mut().write("a.txt", &format!("{}\n", steps.get()));
        ann.borrow_mut().ok("keep", json!({}));
        steps.set(steps.get() + 1);
        steps.get() > 20
    };
    ann.borrow_mut().ok("start", json!({}));
    world.project.forget(now() + 15 * 86_400_000, &goes_on).unwrap();
    assert!(steps.get() < 10, "{} steps", steps.get());
}

#[test]
fn a_clock_that_was_wrong_does_not_stop_the_housekeeping() {
    let world = World::with(&[("a.txt", "one\n")]);
    let copy = world.home().join("hub/backups/projects/test.db");
    let made = || std::fs::metadata(&copy).unwrap().modified().unwrap();
    let was_made = |at: SystemTime| std::fs::File::open(&copy).unwrap().set_modified(at).unwrap();
    world.project.care(NEVER).unwrap();
    let hour_ago = SystemTime::now() - Duration::from_secs(3600);
    was_made(hour_ago);
    world.project.care(NEVER).unwrap();
    assert!(made() <= hour_ago);
    // For a moment it was ten years later.
    was_made(SystemTime::now() + Duration::from_secs(3650 * 86_400));
    world.project.care(NEVER).unwrap();
    assert!(made() <= SystemTime::now());
}

#[test]
fn a_copy_is_made_when_all_is_well() {
    let world = World::with(&[("a.txt", "one\n")]);
    let copy = world.home().join("hub/backups/test.db");
    let made = || std::fs::metadata(&copy).unwrap().modified().unwrap();
    world.project.back_up(&copy, NEVER).unwrap();
    let first = made();
    let mut ann = world.agent("ann");
    ann.save();
    ann.write("a.txt", "two\n");
    ann.land("Two");
    world.project.back_up(&copy, NEVER).unwrap();
    assert_ne!(made(), first);
    let copied = knujia_hub::Project::open("copy", &copy).unwrap();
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
    assert!(world.project.sweep(Duration::ZERO, NEVER).unwrap_err().message.contains("gone"));
}

#[test]
fn people_hear_what_does_not_get_well_by_itself() {
    let world = World::with(&[("a.txt", "one\n")]);
    let project = &world.project;
    let full = || Err(err!("disk_full", "The disk is full."));
    assert_eq!(project.failing(Duration::ZERO), None);
    project.went("Git", &Err(err!("git", "Nobody answers.")));
    assert_eq!(project.failing(Duration::ZERO), None);
    // The copy here counts more than the one elsewhere, but not even that is worth a word at once.
    project.went("housekeeping", &full());
    assert!(project.failing(Duration::ZERO).unwrap().contains("no safety copy"));
    assert_eq!(project.trouble(), None);

    // What only a person can settle is said at once, but only if they want a copy elsewhere.
    project.went("Git", &Err(err!("git_protected", "GH006: main is protected.")));
    assert_eq!(project.trouble(), None);
    world.rules(json!({ "mirror": { "remote": "ssh://pat:geheim@github.com/pat/shop" } }));
    assert!(project.trouble().unwrap().contains("GitHub doesn't take anything new, because a rule"));
    let said = world.person("kim").ok("policy", json!({})).to_string();
    assert!(said.contains("because a rule") && said.contains("GH006") && said.contains("…@github.com") && !said.contains("geheim"), "{said}");
    project.went("Git", &Err(err!("git_failed", "Nobody answers.")));
    assert_eq!(project.trouble(), None);

    project.care(NEVER).unwrap();
    project.went("housekeeping", &project.sweep(Duration::ZERO, NEVER).map(|_| ()));
    assert!(project.failing(Duration::ZERO).unwrap().contains("nothing new has reached GitHub"));
    Connection::open(file(&world)).unwrap().execute("DELETE FROM objects", ()).unwrap();
    project.went("housekeeping", &project.sweep(Duration::ZERO, NEVER).map(|_| ()));
    let said = project.trouble().unwrap();
    assert!(said.contains("damaged") && project.copied().is_some(), "{said}");
}

#[test]
fn a_copy_has_whatever_was_written_last() {
    let world = World::with(&[("a.txt", "one\n")]);
    let copy = world.home().join("hub/backups/test.db");
    world.project.back_up(&copy, NEVER).unwrap();
    world.rules(json!({ "approvals": 3 }));
    world.project.back_up(&copy, NEVER).unwrap();
    assert_eq!(knujia_hub::Project::open("copy", &copy).unwrap().policy().approvals, 3);
}

#[test]
fn a_snapshot_that_is_gone_is_noticed_before_anything_else_goes() {
    // What names it, and what has to be there for that to happen.
    for named in ["tree FROM changes ORDER BY id DESC", "tree FROM workspaces ORDER BY id DESC", "base_tree FROM checkpoints ORDER BY id DESC", "handed FROM submissions"] {
        let world = World::with(&[("a.txt", "one\n")]);
        let copy = world.home().join("hub/backups/projects/test.db");
        world.check("true");
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ann.start("Two");
        ann.write("a.txt", "two\n");
        ann.land("Two");
        ben.start("Three");
        ben.write("a.txt", "three\n");
        ben.save();
        world.project.care(NEVER).unwrap();
        std::fs::File::open(&copy).unwrap().set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400)).unwrap();
        let good = std::fs::read(&copy).unwrap();
        let db = Connection::open(file(&world)).unwrap();
        assert_eq!(db.execute(&format!("DELETE FROM objects WHERE hash = (SELECT {named} LIMIT 1)"), ()).unwrap(), 1, "{named}");
        world.rules(json!({ "approvals": 1 }));
        assert!(world.project.care(NEVER).unwrap_err().is("damaged"), "{named}");
        assert!(std::fs::read(&copy).unwrap() == good, "{named}");
        let left = count(&world, "SELECT count(*) FROM objects");
        assert!(world.project.sweep(Duration::ZERO, NEVER).unwrap_err().is("damaged"), "{named}");
        assert_eq!(count(&world, "SELECT count(*) FROM objects"), left, "{named}");
    }
}

#[test]
fn a_restored_project_finds_what_is_said_from_then_on() {
    let world = World::with(&[("a.txt", "one\n")]);
    world.project.care(NEVER).unwrap();
    let find = |world: &World, word: &str| world.agent("ann").ok("show", json!({ "what": word })).to_string();
    let say = |world: &World, text: &str| _ = world.agent("ben").ok("say", json!({ "to": "all", "text": text }));
    for n in 0..5 {
        say(&world, &format!("lost{n} zebra"));
    }
    assert!(find(&world, "zebra").contains("lost4"));
    let world = world.restart_after(|home| _ = knujia_hub::server::restore(home, "test").unwrap());
    say(&world, "The giraffe is new");
    assert!(find(&world, "giraffe").contains("is new"));
    assert!(world.agent("ann").fails("show", json!({ "what": "zebra" })).is("not_found"));
}

/// Somebody deletes the home to start over, and the old hub needs a moment until it has noticed.
#[test]
fn a_hub_never_opens_what_has_taken_the_place_of_its_data() {
    fn read_in_each_other(world: &World, times: usize) -> knujia_core::Result<()> {
        world.project.read(|_| if times == 0 { Ok(()) } else { read_in_each_other(world, times - 1) })
    }
    let world = World::with(&[("a.txt", "a\n")]);
    read_in_each_other(&world, 3).unwrap();
    let (data, log) = (file(&world), file(&world).with_extension("db-wal"));
    fs::rename(&data, data.with_extension("old")).unwrap();
    // More at the same time than were open.
    assert!(read_in_each_other(&world, 20).unwrap_err().is("hub_down"));
    assert!(!data.exists());
    [&data, &log].iter().for_each(|file| fs::write(file, "new").unwrap());
    assert!(read_in_each_other(&world, 20).unwrap_err().is("hub_down"));
    assert!([data, log].iter().all(|file| fs::read_to_string(file).is_ok_and(|text| text == "new")));
}
