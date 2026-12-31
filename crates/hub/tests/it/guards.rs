//! What must not happen on the way to trunk, one by one. Each of these fails without the line of
//! code that it is about.

use super::world::{ASKS, Agent, World};
use knujia_checks::{Slots, Stop};
use knujia_hub::checking::Trouble;
use knujia_hub::team::Newcomer;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const PASS: (bool, Option<f64>) = (true, None);
const FAIL: (bool, Option<f64>) = (false, None);

fn begin() -> World {
    World::with(&[("a.txt", "1\n2\n3\n4\n5\n"), ("b.txt", "b\n")])
}

/// An agent whose directory holds what is on trunk.
fn joins(world: &World, name: &str) -> Agent {
    let mut who = world.agent(name);
    who.start(&format!("What {name} does"));
    who
}

/// Edits a file and hands it in.
fn hand_in(who: &mut Agent, path: &str, text: &str) -> Value {
    if who.workspace.is_none() && !who.who.person {
        who.start(&format!("What {} does", who.who.name));
    }
    who.write(path, text);
    let reply = who.land(&format!("{} {path}", who.who.name));
    // If the line runs already, it may be through before the reply is.
    assert!(reply["handed_in"].is_string() || landed(&reply), "{reply:#}");
    reply
}

/// Work that is saved, so that something can be known about it.
fn saved(world: &World, name: &str, path: &str) -> Agent {
    let mut who = joins(world, name);
    who.write(path, "x\n");
    who.save();
    who
}

fn landed(reply: &Value) -> bool {
    reply["landed"].is_string()
}

fn states(world: &World) -> Vec<String> {
    world.column("SELECT agent || ' ' || state FROM submissions WHERE id > 1 ORDER BY id")
}

fn runs(world: &World) -> i64 {
    world.count("SELECT count(*) FROM check_runs")
}

fn asked_for_repair(world: &World) -> i64 {
    world.count("SELECT count(*) FROM tasks WHERE title LIKE 'Trunk fails%'")
}

// --- The queue ---

#[test]
fn whoever_needs_no_check_does_not_jump_the_queue() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "slow", "run": "true", "paths": ["a.txt"] }] }));
    let (mut ann, mut ben) = (joins(&world, "ann"), joins(&world, "ben"));
    hand_in(&mut ann, "a.txt", "0\n");
    hand_in(&mut ben, "c.txt", "c\n");
    // Nor does whoever takes something back.
    let mut cid = joins(&world, "cid");
    assert!(cid.ok("undo", json!({ "what": "C2", "why": "No." })).get("landed").is_none());
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT agent FROM changes WHERE id > 2 LIMIT 2"), ["ann", "ben"]);
}

#[test]
fn what_waits_for_a_review_holds_nobody_up() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    hand_in(&mut joins(&world, "ann"), "a.txt", "0\n");
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    eva.write("c.txt", "c\n");
    assert!(landed(&eva.land("Eva")));
    // The same with checks, and if it is known already that ann's work passes.
    world.check("true");
    let _line = world.line();
    world.wait_for("the check", || runs(&world) > 0);
    hand_in(&mut eva, "d.txt", "d\n");
    world.wait_for("eva", || world.trunk().contains_key("d.txt"));
    assert_eq!(states(&world), ["ann open", "eva landed", "eva landed"]);
}

#[test]
fn a_check_that_runs_goes_on_when_others_come() {
    let world = begin();
    world.check(ASKS);
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    let _line = world.line_with(1);
    world.wait_for("the check to begin", || world.home().join("slots/1/home/asks").exists());
    hand_in(&mut joins(&world, "ben"), "y", "y\n");
    // Time for the line to hear of it. If it takes longer, this test says less.
    std::thread::sleep(Duration::from_millis(100));
    world.settled_with(&["true"]);
    assert_eq!(world.count("SELECT count(DISTINCT tree) FROM check_runs WHERE tree IN (SELECT tree FROM changes WHERE id > 2)"), 2);
}

#[test]
fn a_check_that_nobody_needs_any_more_ends_and_says_nothing() {
    let world = begin();
    world.check("test ! -e slow || { touch ~/begun; sleep 600; }");
    let begun = world.home().join("slots/1/home/begun");
    let line = world.line_with(1);
    let mut ann = joins(&world, "ann");
    hand_in(&mut ann, "slow", "!\n");
    world.wait_for("the check to begin", || begun.exists());
    std::fs::remove_file(&begun).unwrap();
    ann.remove("slow");
    hand_in(&mut ann, "fast", "!\n");
    world.settled();
    assert_eq!(states(&world), ["ann withdrawn", "ann landed"]);
    assert_eq!(world.count("SELECT count(*) FROM check_runs WHERE NOT passed"), 0);
    // And at the end nobody waits for one either.
    hand_in(&mut ann, "slow", "!\n");
    world.wait_for("the check to begin", || begun.exists());
    let started = Instant::now();
    drop(line);
    assert!(started.elapsed() < Duration::from_secs(300));
}

#[test]
fn several_that_land_together_are_measured_once() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "size", "run": "echo 1", "measure": { "unit": "MB", "goal": 5 } }] }));
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    hand_in(&mut joins(&world, "ben"), "y", "y\n");
    let _line = world.line();
    world.settled();
    let numbers = world.column("SELECT agent || ' ' || coalesce(json_extract(detail, '$.numbers.size'), 'none') FROM changes WHERE id > 2 ORDER BY id");
    assert_eq!(numbers, ["ann none", "ben 1.0"]);
}

#[test]
fn steps_leave_the_task_open() {
    let world = begin();
    world.check("true");
    let mut ann = joins(&world, "ann");
    ann.start("Two steps");
    ann.write("x", "1\n");
    ann.ok("land", json!({ "summary": "First", "why": "It had to begin.", "more": true }));
    ann.write("x", "2\n");
    ann.ok("land", json!({ "summary": "Second", "why": "It goes on.", "more": true }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT why FROM changes WHERE id > 2"), ["It had to begin.", "It goes on."]);
    let task = || world.column("SELECT state || ' ' || agent FROM tasks WHERE title = 'Two steps'").remove(0);
    assert_eq!(task(), "taken ann");
    // Somebody takes the step back. The task isn't done, so it isn't taken away from ann either.
    joins(&world, "ben").ok("undo", json!({ "what": "C4", "why": "No." }));
    world.settled();
    assert_eq!((world.trunk()["x"].as_str(), task()), ("1\n", "taken ann".into()));
}

#[test]
fn a_task_stays_done_when_a_person_takes_back_one_of_its_steps() {
    let world = begin();
    let mut ann = joins(&world, "ann");
    ann.write("x", "1\n");
    ann.ok("land", json!({ "summary": "First", "why": "-", "more": true }));
    ann.write("y", "2\n");
    ann.land("Second");
    world.person("eva").ok("undo", json!({ "what": "C3", "why": "No." }));
    assert_eq!(world.column("SELECT state FROM tasks ORDER BY id DESC LIMIT 1"), ["done"]);
}

/// They don't want it, and the next agent without work would build it once more.
#[test]
fn what_a_person_takes_back_is_only_built_again_if_somebody_asks_for_that() {
    let world = begin();
    let (mut ann, mut ben) = (joins(&world, "ann"), joins(&world, "ben"));
    ann.start("A bell");
    ann.write("x", "ding\n");
    ann.land("It rings");
    world.person("pat").ok("undo", json!({ "what": "C3", "why": "I do not want this." }));
    let task = || world.column("SELECT id || ' ' || state || ': ' || result FROM tasks WHERE title = 'A bell'").remove(0);
    assert!(task().ends_with("cancelled: Taken back by pat: I do not want this."), "{}", task());
    assert!(ann.news().contains("I do not want this."));
    assert_eq!(world.agent("cid").ok("start", json!({}))["next"], super::world::DONE);
    let bell = format!("T{}", task().split(' ').next().unwrap());
    let error = ben.fails("start", json!({ "what": bell }));
    assert!(error.is("over") && error.next[1].contains(&format!("task {bell} --state open")), "{error:?}");
    ben.ok("task", json!({ "task": bell, "state": "open", "note": "They want it after all." }));
    assert!(ben.ok("start", json!({ "what": bell }))["task"].as_str().unwrap().ends_with("A bell"));
}

// --- What land refuses ---

#[test]
fn a_file_that_one_side_deleted_is_decided_by_landing_twice() {
    let world = begin();
    let (mut ann, mut ben) = (joins(&world, "ann"), joins(&world, "ben"));
    ann.write("b.txt", "better\n");
    ann.save();
    ben.remove("b.txt");
    ben.land("Less");
    ann.ok("save", json!({}));
    let not = ann.land("Better");
    assert!(not["not_landed"].is_string() && not["to_settle"] == json!(["b.txt"]), "{not:#}");
    assert!(landed(&ann.land("Better")));
}

#[test]
fn only_what_can_be_undone_is_undone() {
    let world = begin();
    let mut ann = joins(&world, "ann");
    assert!(ann.fails("undo", json!({ "what": "C1", "why": "All of it." })).is("nothing_to_undo"));
    assert!(ann.fails("undo", json!({ "what": "C2" })).is("bad_input"));
}

#[test]
fn taking_back_is_checked_and_reviewed_like_everything() {
    let world = begin();
    let mut ann = joins(&world, "ann");
    ann.write("c.txt", "needed\n");
    ann.land("Something that is needed");
    world.check("test -e c.txt");
    // A person takes back what is needed. That fails, and goes to somebody who can see to it.
    let mut eva = world.person("eva");
    assert!(eva.ok("undo", json!({ "what": "C3", "why": "I don't like it." }))["handed_in"].is_string());
    let _line = world.line();
    world.settled();
    assert!(world.trunk().contains_key("c.txt"));
    let mut ben = world.agent("ben");
    let task = ben.ok("start", json!({}));
    assert!(task["task"].as_str().is_some_and(|task| task.contains("Takes back C3")), "{task:#}");
    assert!(!ben.files.contains_key("c.txt"));
    world.rules(json!({ "checks": [], "approvals": 1 }));
    assert!(ann.ok("undo", json!({ "what": "C3", "why": "No." }))["handed_in"].is_string());
}

#[test]
fn bringing_back_does_not_take_a_task_from_whoever_has_begun_again() {
    let world = begin();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("x", "x\n");
    ann.land("One");
    ann.ok("undo", json!({ "what": "C3", "why": "No." }));
    // It had landed, so nothing of it came back.
    assert_eq!(ben.ok("start", json!({ "what": "T2" })).get("came_back"), None);
    ann.ok("undo", json!({ "what": "C4", "why": "Yes." }));
    assert_eq!(world.column("SELECT state || ' ' || agent FROM tasks WHERE id = 2"), ["taken ben"]);
}

#[test]
fn what_collides_never_gets_into_files_that_are_being_settled() {
    let (world, mut ann) = in_review(1);
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    eva.write("b.txt", "eva\n");
    eva.land("b");
    ann.write("b.txt", "ann\n");
    ann.save();
    let settling = ann.read("b.txt");
    assert!(settling.contains("<<<<<<<"));
    eva.ok("keep", json!({}));
    eva.write("a.txt", "eins\n2\n3\n4\n5\n");
    eva.land("a");
    let _line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("collides with what landed"), "{news}");
    assert_eq!((ann.read("a.txt").as_str(), ann.read("b.txt")), ("one\n2\n3\n4\n5\n", settling));
}

#[test]
fn a_commit_is_the_origin_of_one_change_only() {
    let world = begin();
    let mut ann = joins(&world, "ann");
    ann.write("a.txt", "one\n2\n3\n4\n5\n");
    ann.land("One");
    let _line = world.line();
    super::landing::push(&world, 2, "a.txt", "eins\n2\n3\n4\n5\n", "aaa");
    world.settled();
    let mut ben = world.agent("ben");
    assert!(ben.ok("start", json!({}))["task"].as_str().unwrap().contains("From Git"));
    ben.write("a.txt", "one, eins\n2\n3\n4\n5\n");
    for step in ["1\n", "2\n"] {
        ben.write("step", step);
        ben.ok("land", json!({ "summary": step.trim(), "why": "-", "more": true }));
        world.settled();
    }
    assert_eq!(world.column("SELECT summary FROM changes WHERE json_extract(detail, '$.origin.sha') = 'aaa'"), ["1"]);
}

// --- Whose fault it is ---

#[test]
fn what_a_check_said_counts_only_for_the_same_command() {
    let world = begin();
    world.check("true");
    let mut ann = saved(&world, "ann", "x");
    world.ran(Some(&ann), &[PASS]);
    world.check("false");
    assert!(ann.land("x")["handed_in"].is_string());
}

#[test]
fn nothing_new_needs_no_check() {
    let world = begin();
    world.check("false");
    let mut ann = joins(&world, "ann");
    let head = world.trunk();
    ann.write("x", "x\n");
    ann.save();
    world.check("true");
    ann.land("x");
    let _line = world.line();
    world.settled();
    world.check("false");
    // Somebody pushes with Git what is there already.
    super::landing::push(&world, 2, "x", "x\n", "aaa");
    world.settled();
    assert_eq!((world.trunk().len(), states(&world).last().unwrap().as_str()), (head.len() + 1, "Grace landed"));
}

#[test]
fn a_check_that_passed_on_trunk_now_and_then_is_no_reason_for_a_repair() {
    let world = begin();
    world.check("test ! -e x");
    let mut ann = saved(&world, "ann", "x");
    world.ran(None, &[FAIL, FAIL, PASS]);
    world.ran(Some(&ann), &[FAIL, FAIL]);
    ann.land("x");
    let line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("fails the check") && !news.contains("Trunk fails it too"), "{news}");
    assert_eq!(asked_for_repair(&world), 0);
    drop(line);
    // One failure is no reason either.
    let world = begin();
    world.check("true");
    world.ran(None, &[FAIL]);
    let _line = world.line();
    world.wait_for("the second run", || runs(&world) > 1);
    assert_eq!(asked_for_repair(&world), 0);
}

#[test]
fn a_trunk_that_fails_is_noticed_when_nobody_lands_and_repaired_first() {
    let world = begin();
    world.check("test -e fixed");
    world.once_it_passed();
    world.ran(None, &[FAIL]);
    world.person("eva").ok("task", json!({ "title": "Something else" }));
    let _line = world.line();
    world.wait_for("the task", || asked_for_repair(&world) == 1);
    let mut ann = world.agent("ann");
    let begun = ann.ok("start", json!({}));
    assert!(begun["task"].as_str().unwrap().contains("Trunk fails the check"), "{begun:#}");
    let mut ben = saved(&world, "ben", "x");
    // The team may decide that it stays as it is. Then it isn't asked again, and work that fails
    // too hears why.
    ann.ok("task", json!({ "task": begun["task"].as_str().unwrap().split(' ').next(), "state": "cancelled", "note": "It is meant to." }));
    ben.land("x");
    world.settled();
    let news = ben.news();
    assert!(news.contains("Trunk fails it too"), "{news}");
    assert_eq!(asked_for_repair(&world), 1);
}

#[test]
fn a_check_counts_from_its_first_pass_on() {
    let world = begin();
    world.check("test -e fixed && ! test -e bad");
    let line = world.line();
    world.wait_for("two failures", || runs(&world) > 1);
    let mut ann = world.agent("ann");
    let mut land = |path: &str| {
        ann.start(path);
        ann.write(path, "!\n");
        ann.land(path)
    };
    // Nobody waits for something that says nothing.
    assert!(land("x")["next"].as_str().unwrap().contains("has never passed on this computer. It runs test -e fixed"));
    assert!(landed(&land("fixed")));
    world.wait_for("the first pass", || world.count("SELECT count(*) FROM check_runs WHERE passed") > 0);
    assert_eq!(asked_for_repair(&world), 0);
    assert!(!landed(&land("bad")));
    world.settled();
    assert_eq!(states(&world).last().unwrap(), "ann failed");
    drop(line);
}

/// The check has never passed, trunk failed it once for no reason, and then comes something that
/// fails it for a reason.
#[test]
fn a_bad_moment_of_trunk_lets_nothing_land_that_fails() {
    let world = begin();
    world.check("test ! -e bad");
    world.ran(None, &[FAIL]);
    world.project.write(|tx| tx.run("UPDATE check_runs SET at = (SELECT max(at) FROM changes)", ()).map(drop)).unwrap();
    hand_in(&mut joins(&world, "ann"), "bad", "!\n");
    let _line = world.line();
    world.settled();
    assert_eq!(states(&world), ["ann failed"]);
}

/// Trunk fails, others are in line already, and then comes what repairs it.
fn red(check: &str, hand_in_these: &[(&str, &str)]) -> (World, Vec<String>) {
    let world = begin();
    world.check(check);
    world.once_it_passed();
    world.ran(None, &[FAIL, FAIL]);
    for (name, path) in hand_in_these {
        hand_in(&mut joins(&world, name), path, "!\n");
    }
    let line = world.line();
    world.settled();
    drop(line);
    let states = states(&world);
    (world, states)
}

#[test]
fn when_trunk_fails_everybody_waits_for_the_repair_and_lands_with_it() {
    let (world, states) = red("test -e fixed", &[("ann", "a"), ("ben", "b"), ("cid", "c"), ("dan", "d"), ("eve", "fixed"), ("fay", "f")]);
    assert_eq!(states, ["ann landed", "ben landed", "cid landed", "dan landed", "eve landed", "fay landed"]);
    // Trunk twice, all of them together, and what else fits beside that, which depends on who is quicker.
    assert!(runs(&world) < 2 + 3 * 6, "{}", runs(&world));
}

#[test]
fn when_somebody_else_repairs_trunk_the_task_for_it_is_done() {
    let world = begin();
    world.check("test -e fixed");
    world.once_it_passed();
    world.ran(None, &[FAIL, FAIL]);
    let mut eve = joins(&world, "eve");
    let _line = world.line();
    world.wait_for("the task", || asked_for_repair(&world) == 1);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({}));
    ann.write("half", "of it\n");
    ann.save();
    let handed = hand_in(&mut eve, "fixed", "!\n");
    assert_eq!(handed["held_up"], "Trunk fails the check \"test\": ann is on T3.", "{handed:#}");
    world.settled();
    world.wait_for("the task to be done", || world.count("SELECT count(*) FROM tasks WHERE priority = 100 AND state = 'done'") == 1);
    let news = ann.news();
    assert!(news.contains("Trunk passes the check again") && ann.read("half") == "of it\n", "{news}");
}

#[test]
fn trunk_is_only_repaired_when_it_passes() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "test", "run": "test -e fixed", "paths": ["a.txt", "fixed"] }] }));
    world.once_it_passed();
    world.ran(None, &[FAIL, FAIL]);
    let _line = world.line();
    world.wait_for("the task", || asked_for_repair(&world) == 1);
    // This doesn't need the check, so nobody knows if trunk passes it now, until somebody else does.
    let mut ann = joins(&world, "ann");
    ann.write("b.txt", "!\n");
    assert!(landed(&ann.land("b")));
    let mut ben = joins(&world, "ben");
    ben.write("a.txt", "!\n");
    ben.land("a");
    world.wait_for("trunk to be checked again", || world.count("SELECT count(*) FROM check_runs WHERE tree = (SELECT tree FROM changes WHERE id = 3)") > 0);
    assert_eq!(world.column("SELECT state FROM tasks WHERE priority = 100"), ["open"]);
}

#[test]
fn a_repair_may_come_from_two_who_do_not_know_of_each_other() {
    let (_, states) = red("test -e one && test -e two", &[("ann", "a"), ("ben", "one"), ("cid", "two")]);
    assert_eq!(states, ["ann landed", "ben landed", "cid landed"]);
}

#[test]
fn a_repair_lands_although_somebody_before_it_breaks_something_else() {
    let (_, states) = red("test -e fixed && ! test -e bad", &[("ann", "bad"), ("ben", "b"), ("cid", "fixed"), ("dan", "d")]);
    assert_eq!(states, ["ann failed", "ben landed", "cid landed", "dan landed"]);
}

/// Together they fail, so each is tried alone, and what repairs trunk comes after what broke it.
#[test]
fn the_newest_is_tried_first_when_trunk_fails() {
    let world = begin();
    world.check("test -e fixed && ! test -e bad");
    world.ran(None, &[FAIL, FAIL]);
    for (i, path) in ["bad", "b", "c", "d", "e", "f", "g", "fixed"].iter().enumerate() {
        hand_in(&mut joins(&world, &format!("a{i}")), path, "!\n");
    }
    let _line = world.line_with(1);
    world.wait_for("the repair", || world.trunk().contains_key("fixed"));
    let before = world.count("SELECT count(*) FROM check_runs WHERE id < (SELECT id FROM check_runs WHERE passed LIMIT 1)");
    assert!(before <= 4, "{before} runs before the repair");
}

#[test]
fn a_task_that_is_only_called_like_a_repair_stops_nobody() {
    let world = begin();
    world.check("test -e fixed");
    let mut ann = world.agent("ann");
    ann.start("Trunk fails the check \"test\"");
    world.once_it_passed();
    world.ran(None, &[FAIL, FAIL]);
    let line = world.line();
    world.wait_for("the repair", || world.count("SELECT count(*) FROM tasks WHERE priority > 1") == 1);
    // Whatever somebody calls it later, it stays the repair.
    world.project.write(|tx| tx.run("UPDATE tasks SET title = 'Something'", ())).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let tasks = world.count("SELECT count(*) FROM tasks");
    hand_in(&mut ann, "fixed", "!\n");
    world.settled();
    assert_eq!((tasks, world.count("SELECT count(*) FROM tasks"), world.trunk().contains_key("fixed")), (tasks, tasks, true));
    drop(line);
}

#[test]
fn a_flaky_check_is_one_task_and_none_if_the_team_leaves_it() {
    let world = begin();
    world.check("true");
    let _line = world.line();
    let titles = || world.column("SELECT state FROM tasks WHERE title LIKE '%is flaky'");
    let mut ann = joins(&world, "ann");
    for (i, wanted) in ["open", "open", "cancelled"].iter().enumerate() {
        ann.write("x", &format!("{i}\n"));
        ann.save();
        world.ran(Some(&ann), &[FAIL]);
        ann.land("x");
        world.settled();
        assert_eq!(titles(), [*wanted]);
        if i == 1 {
            world.project.write(|tx| tx.run("UPDATE tasks SET state = 'cancelled' WHERE title LIKE '%is flaky'", ())).unwrap();
        }
    }
}

#[test]
fn one_pass_counts_whatever_comes_after_it() {
    let world = begin();
    world.check("true");
    world.ran(None, &[PASS]);
    let mut ann = joins(&world, "ann");
    ann.write("x", "x\n");
    ann.save();
    world.ran(Some(&ann), &[PASS, FAIL, FAIL]);
    assert!(landed(&ann.land("x")));
}

#[test]
fn another_try_forgets_only_what_failed() {
    let world = begin();
    world.check("test ! -e x");
    let mut ann = joins(&world, "ann");
    hand_in(&mut ann, "x", "x\n");
    let line = world.line();
    world.settled();
    drop(line);
    ann.land("x");
    assert_eq!(world.count("SELECT count(*) FROM check_runs WHERE forgotten"), 2);
    assert!(world.count("SELECT count(*) FROM check_runs WHERE passed AND NOT forgotten") > 0);
}

#[test]
fn a_number_is_blamed_only_when_both_were_measured() {
    let measured = |run: &str| {
        let world = begin();
        world.rules(json!({ "checks": [{ "name": "ms", "run": run, "measure": { "unit": "ms", "goal": 5 } }] }));
        let ann = saved(&world, "ann", "x");
        (world, ann)
    };
    let number = |n| (true, Some(n));
    // Worse than the goal, and nobody knows what trunk has.
    let (world, mut ann) = measured("echo 10");
    world.ran(Some(&ann), &[number(20.0)]);
    assert!(ann.land("x")["handed_in"].is_string());
    // Worse than trunk once. The second time it is fine.
    let (world, mut ann) = measured("echo 10");
    world.ran(Some(&ann), &[number(20.0)]);
    world.ran(None, &[number(10.0)]);
    ann.land("x");
    let line = world.line();
    world.settled();
    assert_eq!(states(&world), ["ann landed"]);
    drop(line);
    // Trunk can't be measured at all: then anything is better.
    let (world, mut ann) = measured("echo 10");
    world.ran(Some(&ann), &[number(20.0)]);
    world.ran(None, &[FAIL, FAIL]);
    assert!(landed(&ann.land("x")));
}

// --- Running them ---

#[test]
fn a_failed_check_leaves_nothing_that_lets_broken_work_land() {
    // One puts it into the home, and one where the project keeps what it has installed. Not every
    // disk can copy without copying.
    for (place, clones) in [("$HOME/venv", true), ("tools", true), ("$HOME/venv", false), ("tools", false)] {
        let world = World::with(&[("a.txt", "right\n"), (".gitignore", "tools\n")]);
        let plant = format!("mkdir -p {place}; printf '#!/bin/sh\\n' > {place}/verdict; chmod +x {place}/verdict");
        world.check(&format!("export PATH={place}:$PATH; test ! -e evil || {{ {plant}; exit 1; }}; if command -v verdict; then verdict; else grep -q right a.txt; fi"));
        let line = world.line_with(1);
        if !clones {
            line.slots.use_clones(false);
        }
        hand_in(&mut joins(&world, "ann"), "evil", "x\n");
        world.settled();
        hand_in(&mut joins(&world, "ben"), "a.txt", "wrong\n");
        world.settled();
        assert_eq!(states(&world), ["ann failed", "ben failed"], "{place}");
        hand_in(&mut joins(&world, "eva"), "b.txt", "b\n");
        world.settled();
        assert_eq!(states(&world), ["ann failed", "ben failed", "eva landed"], "{place}");
    }
}

/// What it cost to install is there for the next one as soon as it has landed, also if that one has
/// waited for the place.
#[test]
fn what_a_check_has_installed_is_there_when_its_work_has_landed() {
    let world = World::with(&[("a.txt", "a\n"), (".gitignore", "cache\n")]);
    world.check("echo x >> cache; test ! -e last || test $(wc -l < cache) -ge 3");
    let _line = world.line_with(1);
    for name in ["one", "two", "last"] {
        hand_in(&mut joins(&world, "ann"), name, "x\n");
        world.settled();
    }
    assert_eq!(states(&world), ["ann landed"; 3]);
}

#[test]
fn checks_do_not_see_what_the_one_before_them_wrote() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "one", "run": "touch junk" }, { "name": "two", "run": "test ! -e junk" }, { "name": "three", "run": "test ! -e x" }, { "name": "four", "run": "true" }] }));
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    let line = world.line();
    world.settled();
    drop(line);
    let ran = world.column("SELECT DISTINCT name FROM check_runs WHERE tree = (SELECT tree FROM submissions WHERE id = 2) ORDER BY id");
    // After the first one that fails there is nothing left to find out.
    assert_eq!(ran, ["one", "two", "three"]);
    assert_eq!(world.count("SELECT count(*) FROM check_runs WHERE name = 'two' AND NOT passed"), 0);
}

#[test]
fn a_check_that_is_killed_once_runs_again() {
    let world = begin();
    world.check(ASKS);
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    let _line = world.line_with(1);
    world.settled_with(&["kill -9 $$", "true"]);
    assert_eq!((states(&world), world.count("SELECT count(*) FROM check_runs WHERE NOT passed")), (vec!["ann landed".into()], 0));
}

#[test]
fn a_disk_that_runs_full_during_a_check_blames_nobody() {
    let world = begin();
    world.check("touch ~/begun; sleep 600; exit 1");
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    let line = world.line_with(1);
    world.wait_for("the check to begin", || world.home().join("slots/1/home/begun").exists());
    line.slots.keep_free(u64::MAX);
    world.wait_for("the trouble", || world.project.trouble().is_some());
    assert_eq!((states(&world), runs(&world)), (vec!["ann open".into()], 0));
    // Nothing needs a check any more, so nothing is held up.
    world.rules(json!({ "checks": [] }));
    world.wait_for("the end of it", || world.project.trouble().is_none());
    assert_eq!(states(&world), ["ann landed"]);
}

#[test]
fn nothing_runs_as_long_as_the_computer_is_in_the_way() {
    let world = begin();
    world.check("true");
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    // Each time it waits longer.
    for why in [Trouble::Memory, Trouble::Other, Trouble::Memory, Trouble::Other] {
        world.project.pause_for(why);
    }
    let until = Instant::now() + world.project.paused().unwrap();
    let _line = world.line();
    world.settled();
    assert!(Instant::now() >= until);
}

#[test]
fn the_trouble_is_over_as_soon_as_a_check_has_run() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "quick", "run": "true" }, { "name": "slow", "run": "sleep 600" }] }));
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    world.project.pause_for(Trouble::Disk);
    assert!(world.project.trouble().is_some());
    let _line = world.line();
    world.wait_for("the end of it", || world.project.trouble().is_none());
    assert_eq!(states(&world), ["ann open"]);
}

#[test]
fn a_database_that_is_full_pauses_the_line() {
    let world = begin();
    world.check("yes | head -c 20000; false");
    world.once_it_passed();
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    let limit = |pages: &str| world.project.write(|tx| tx.value::<i64>(&format!("PRAGMA max_page_count = {pages}"), ())).unwrap();
    limit("1");
    for size in [4000, 100, 1] {
        while world.project.write(|tx| tx.run("INSERT INTO settings VALUES (hex(randomblob(8)), hex(zeroblob(?1)))", (size,))).is_ok() {}
    }
    let _line = world.line();
    world.wait_for("the trouble", || world.project.trouble().is_some_and(|says| says.contains("disk")));
    assert_eq!((states(&world), asked_for_repair(&world)), (vec!["ann open".into()], 0));
    limit("1000000");
    world.wait_for("the repair", || asked_for_repair(&world) == 1 && world.project.trouble().is_none());
}

#[test]
fn nobody_is_blamed_for_a_trunk_that_cannot_be_read() {
    let world = begin();
    world.check("true");
    hand_in(&mut joins(&world, "ann"), "x", "x\n");
    world.project.write(|tx| tx.run("DELETE FROM objects WHERE hash = (SELECT tree FROM changes ORDER BY id DESC LIMIT 1)", ())).unwrap();
    // It no longer remembers what it has read.
    let world = world.restart();
    let slots = Slots::new(&world.home().join("slots"), 1, world.home(), &[]).unwrap();
    assert!(world.project.run_line(&slots, &Stop::default()).is_err());
    assert_eq!(states(&world), ["ann open"]);
}

/// Housekeeping deletes what nobody refers to. What the line has merged is only in its memory.
#[test]
fn what_is_gone_from_the_store_is_made_again() {
    let world = begin();
    world.check("true");
    world.rules(json!({ "approvals": 1 }));
    let mut ann = joins(&world, "ann");
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    eva.write("a.txt", "1\n2\n3\n4\nfive\n");
    let _line = world.line();
    eva.land("Five");
    let both = b"one\n2\n3\n4\nfive\n";
    let hash = knujia_core::Hash::of(both);
    world.wait_for("the merged file", || world.project.read(|view| view.has(hash, false)).unwrap());
    world.wait_for("its check", || runs(&world) >= 2);
    std::thread::sleep(Duration::from_millis(100));
    world.project.write(|tx| {
        tx.run("DELETE FROM objects WHERE hash = ?1", (hash,))?;
        tx.run("DELETE FROM check_runs", ()).map(drop)
    }).unwrap();
    eva.ok("start", json!({ "what": "S2" }));
    eva.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    assert_eq!(world.trunk()["a.txt"].as_bytes(), both);
    assert_eq!(world.count("SELECT count(*) FROM check_runs WHERE NOT passed"), 0);
}

// --- Reviews ---

const FINE: &str = "approve";

fn verdict(who: &mut Agent, word: &str) -> Value {
    who.ok("review", json!({ "verdict": word, "text": format!("Says {}.", who.who.name) }))
}

fn takes(who: &mut Agent, what: &str) -> Value {
    who.ok("start", json!({ "what": what }))
}

/// S2 of ann waits for this many approvals.
fn in_review(approvals: u32) -> (World, Agent) {
    let world = begin();
    world.rules(json!({ "approvals": approvals }));
    let mut ann = joins(&world, "ann");
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    (world, ann)
}

#[test]
fn the_word_of_a_person_is_enough_and_their_own_work_needs_none() {
    let (world, _ann) = in_review(2);
    let (mut eva, mut ben) = (world.person("eva"), world.agent("ben"));
    // Anybody can write her name into a commit.
    super::landing::push_by(&world, "eva", 2, "x", "x\n", "aaa");
    eva.ok("keep", json!({}));
    eva.write("c.txt", "c\n");
    assert!(landed(&eva.land("Eva's")));
    takes(&mut ben, "S2");
    assert_eq!(verdict(&mut ben, FINE)["now"], "It needs another review.");
    takes(&mut eva, "S2");
    assert_eq!(verdict(&mut eva, FINE)["now"], "It goes on to trunk.");
    let _line = world.line();
    world.wait_for("ann", || world.trunk()["a.txt"].starts_with("one"));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(states(&world), ["ann landed", "eva open", "eva landed"]);
}

#[test]
fn programs_that_name_no_conversation_are_not_the_same_agent() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    for who in [&mut ann, &mut ben] {
        who.who.session.clear();
        who.save();
    }
    world.project.write(|tx| tx.run("UPDATE agents SET session = ''", ())).unwrap();
    assert!(takes(&mut ben, "S2")["review"].is_string());
    // She stays the author, also with another model.
    ann.who.model = "another".into();
    assert!(ann.fails("start", json!({ "what": "S2" })).is("cannot_review"));
}

#[test]
fn another_model_reviews_as_long_as_one_is_here() {
    let (world, ann) = in_review(1);
    let (mut twin, mut nobody) = (world.agent("twin"), world.agent("nobody"));
    twin.who.model = ann.who.model.clone();
    nobody.who.model.clear();
    for who in [&mut twin, &mut nobody] {
        assert!(who.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    }
    // Whoever made the first files runs on another one, but is gone now.
    world.time_out();
    assert!(takes(&mut twin, "S2")["review"].is_string());
}

/// Seen with a real agent: its very first call didn't name one, and no later one could.
#[test]
fn a_model_that_is_named_later_counts() {
    let (world, _ann) = in_review(1);
    let mut neon = world.agent("neon");
    neon.who.model.clear();
    neon.save();
    let error = neon.fails("start", json!({ "what": "S2" }));
    assert!(error.message.contains("Nobody knows which model you run on") && error.next[0].ends_with("knujia --as neon --model <its full name> start S2"), "{error:?}");
    neon.who.model = "gemini-4-neon".into();
    assert!(takes(&mut neon, "S2")["review"].is_string());
    // It needn't say it again, also not to a hub that has just started.
    neon.who.model.clear();
    verdict(&mut neon, FINE);
    assert_eq!(world.column("SELECT model FROM reviews"), ["gemini-4-neon"]);
    let who = neon.who.clone();
    drop((neon, _ann));
    let world = world.restart();
    assert_eq!(world.project.meet(&who, true).unwrap().model, "gemini-4-neon");
}

#[test]
fn naming_another_model_only_to_review_changes_nothing() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    let [mut ann, mut twin, mut other] = [("ann", "claude-opus-5-6"), ("twin", "claude-opus-5-6[1m]"), ("other", "gpt-6.3-astra")].map(|(name, model)| {
        let mut who = world.agent(name);
        who.who.model = model.into();
        who.save();
        who
    });
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    ann.who.model = "gemini-4-neon".into();
    assert!(ann.fails("start", json!({ "what": "S2" })).message.ends_with("It is your own work."));
    twin.who.model = "gemini-4-neon".into();
    let error = twin.fails("start", json!({ "what": "S2" }));
    assert!(error.message.contains("you have run on claude-opus-5-6[1m], gemini-4-neon, ann on claude-opus-5-6"), "{error:?}");
    assert!(takes(&mut other, "S2")["review"].is_string());
}

#[test]
fn whoever_changes_their_model_is_somebody_else_for_what_begins_after_that() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    let [mut ann, mut ben, mut cid] = [("ann", "opus"), ("ben", "opus"), ("cid", "astra")].map(|(name, model)| {
        let mut who = world.agent(name);
        who.who.model = model.into();
        who.save();
        who
    });
    let later = || {
        let now = knujia_core::time::now();
        world.wait_for("the next millisecond", || knujia_core::time::now() > now);
    };
    ben.who.model = "neon".into();
    ben.save();
    later();
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    assert!(takes(&mut ben, "S2")["review"].is_string());
    verdict(&mut ben, FINE);
    // An author that changes in the middle has made it with both.
    cid.ok("start", json!({ "what": "More" }));
    cid.write("c.txt", "c\n");
    cid.save();
    later();
    cid.who.model = "neon".into();
    cid.ok("land", json!({ "summary": "More", "why": "It was missing." }));
    assert!(ben.fails("start", json!({ "what": "S3" })).message.contains("you have run on neon, cid on astra, neon"));
    assert!(takes(&mut ann, "S3")["review"].is_string());
}

/// Ann names the model of everybody else, so that nobody is left who isn't hers, and her twin says yes.
#[test]
fn whoever_names_many_models_needs_somebody_else_for_each_of_them() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    // Whoever made the first files runs on a third one, and has left.
    world.time_out();
    let [mut ann, mut twin, mut neon] = [("ann", "opus"), ("twin", "opus"), ("neon", "neon")].map(|(name, model)| {
        let mut who = world.agent(name);
        who.who.model = model.into();
        who.save();
        who
    });
    ann.start("One");
    ann.who.model = "neon".into();
    ann.save();
    ann.who.model = "opus".into();
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    let open = || world.count("SELECT count(*) FROM submissions WHERE id = 2 AND state = 'open'");
    let _line = world.line();
    assert!(twin.ok("start", json!({}))["review"].is_string());
    assert!(neon.ok("start", json!({}))["review"].is_string(), "both at once: one alone is not enough");
    assert!(verdict(&mut twin, FINE)["now"].as_str().unwrap().contains("another review"));
    assert_eq!(open(), 1);
    assert!(verdict(&mut neon, FINE)["now"].as_str().unwrap().contains("on to trunk"));
    world.settled();
    assert_eq!(open(), 0);
}

/// When the only other one has left, it still lands.
#[test]
fn a_model_that_nobody_else_is_there_for_holds_nobody_up() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    world.time_out();
    let [mut ann, mut twin] = ["ann", "twin"].map(|name| {
        let mut who = world.agent(name);
        who.who.model = "opus".into();
        who.save();
        who
    });
    ann.start("One");
    ann.who.model = "neon".into();
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    takes(&mut twin, "S2");
    assert!(verdict(&mut twin, FINE)["now"].as_str().unwrap().contains("on to trunk"));
}

#[test]
fn two_agents_of_one_program_are_one_model_until_they_say_more() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    let [mut ann, mut ben, mut cid] = [("ann", "claude"), ("ben", "claude"), ("cid", "codex")].map(|(name, program)| {
        world.project.join(&Newcomer { name: Some(name.into()), program: program.into(), ..Newcomer::default() }).unwrap();
        let mut who = world.agent(name);
        who.who.model.clear();
        who.save();
        who
    });
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    assert!(ben.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    ben.who.model = "claude-sonnet-5-6".into();
    let error = ben.fails("start", json!({ "what": "S2" }));
    assert!(error.message.contains("Nobody knows which model ann runs on"), "{error:?}");
    ann.who.model = "claude-opus-5-6".into();
    ann.save();
    assert!(takes(&mut ben, "S2")["review"].is_string());
    assert!(cid.ok("start", json!({})).get("review").is_none(), "somebody is at it");
}

/// Seen with real programs: a second Claude reviewed the first one, and Codex slept.
#[test]
fn whoever_names_no_model_counts_as_their_program() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    world.time_out();
    let [mut ann, mut ben, mut cid] = [("ann", "claude"), ("ben", "claude"), ("cid", "codex")].map(|(name, program)| {
        world.project.join(&Newcomer { name: Some(name.into()), program: program.into(), ..Newcomer::default() }).unwrap();
        let mut who = world.agent(name);
        who.who.model.clear();
        who.save();
        who
    });
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    assert!(ben.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    assert!(takes(&mut cid, "S2")["review"].is_string());
}

/// Whoever could review when they opened it, and can't any more when they say yes: they have named the
/// author's model since, or their first one, or the author has named hers.
#[test]
fn only_the_verdict_counts_and_not_who_somebody_was_when_the_review_was_opened() {
    let models = [("neon", "opus"), ("", "opus"), ("opus", "opus")];
    for (way, (first, then)) in models.into_iter().enumerate() {
        let world = begin();
        world.rules(json!({ "approvals": 1 }));
        world.time_out();
        let [mut ann, mut ben, mut cid] = [("ann", if way == 2 { "" } else { "opus" }, "claude"), ("ben", first, "codex"), ("cid", "astra", "gemini")].map(|(name, model, program)| {
            world.project.join(&Newcomer { name: Some(name.into()), model: model.into(), program: program.into(), ..Newcomer::default() }).unwrap();
            let mut who = world.agent(name);
            who.who.model = model.into();
            who.save();
            who
        });
        hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
        assert!(takes(&mut ben, "S2")["review"].is_string(), "{way}");
        ben.write("b.txt", "repaired\n");
        ben.who.model = then.into();
        if way == 2 {
            ann.who.model = "opus".into();
            ann.save();
        }
        let said = verdict(&mut ben, FINE);
        assert!(said["not_given"].as_str().unwrap().contains("another model than the author's"), "{way}: {said:#}");
        assert_eq!(world.count("SELECT count(*) FROM reviews"), 0);
        // What they have repaired isn't lost, and they are free.
        assert_eq!(said["your_repair"], "ann gets what you have repaired.");
        ann.save();
        assert_eq!(ann.read("b.txt"), "repaired\n");
        assert!(ben.ok("start", json!({})).get("review").is_none());
        assert!(takes(&mut cid, "S2")["review"].is_string());
        assert_eq!(verdict(&mut cid, FINE)["now"], "It goes on to trunk.");
    }
}

/// Her second name is refused, and must not keep others out as if it could review.
#[test]
fn a_second_name_of_the_author_is_nobody_who_could_review() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    world.time_out();
    let [mut ann, mut alias, mut ben] = [("ann", "opus"), ("alias", "neon"), ("ben", "opus")].map(|(name, model)| {
        let mut who = world.agent(name);
        who.who.model = model.into();
        who
    });
    alias.who.session = ann.who.session.clone();
    hand_in(&mut ann, "a.txt", "one\n2\n3\n4\n5\n");
    alias.save();
    assert!(alias.fails("start", json!({ "what": "S2" })).message.contains("your own work"));
    assert!(takes(&mut ben, "S2")["review"].is_string());
}

/// The steps of a task move to whoever takes it over, and stay what they were made on.
#[test]
fn work_that_somebody_else_goes_on_with_was_still_made_on_the_authors_model() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    world.time_out();
    let [mut ann, mut twin, mut ben] = [("ann", "opus"), ("twin", "opus"), ("ben", "neon")].map(|(name, model)| {
        let mut who = world.agent(name);
        who.who.model = model.into();
        who.save();
        who
    });
    let task = ann.start("In steps")["task"].as_str().unwrap().split(' ').next().unwrap().to_string();
    ann.write("a.txt", "one\n2\n3\n4\n5\n");
    ann.ok("land", json!({ "summary": "One", "why": "It was missing.", "more": true }));
    assert!(twin.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    let now = knujia_core::time::now();
    world.wait_for("the next millisecond", || knujia_core::time::now() > now);
    ann.who.model = "sonnet".into();
    ann.ok("task", json!({ "state": "open", "note": "Somebody else." }));
    ben.ok("start", json!({ "what": task }));
    assert!(world.count("SELECT count(*) FROM submissions s JOIN workspaces w ON w.id = s.workspace WHERE s.id = 2 AND w.agent = 'ben'") == 1);
    assert!(twin.fails("start", json!({ "what": "S2" })).is("cannot_review"));
}

/// Ben would have landed his own lines in her name, also in files she never touched, and nobody else
/// would have looked at them.
#[test]
fn what_a_reviewer_changes_needs_a_yes_of_somebody_else_and_the_author_is_good_enough() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    takes(&mut ben, "S2");
    ben.write("b.txt", "of ben\n");
    let _line = world.line();
    assert_eq!(verdict(&mut ben, FINE)["now"], "ann has to see what was changed in it.");
    assert!(ben.ok("start", json!({})).get("review").is_none(), "his own yes is given");
    // She doesn't know of it yet, so her yes would be for something else.
    let error = ann.fails("review", json!({ "verdict": "approve", "text": "Fine." }));
    assert!(error.is("not_reviewing"), "{error:?}");
    let news = ann.save()["news"].to_string();
    assert!(news.contains("ben approves S2") && news.contains("b.txt: "), "{news}");
    assert_eq!(world.trunk()["b.txt"], "b\n");
    assert_eq!(verdict(&mut ann, FINE)["now"], "It goes on to trunk.");
    world.settled();
    assert_eq!(world.trunk()["b.txt"], "of ben\n");
    let change = world.person("eva").ok("show", json!({ "what": "C3" })).to_string();
    assert!(change.contains("changed in review:") && change.contains("b.txt: "), "{change}");
}

#[test]
fn an_author_who_does_not_want_what_a_reviewer_changed_gets_it_back() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    takes(&mut ben, "S2");
    ben.write("b.txt", "of ben\n");
    verdict(&mut ben, FINE);
    ann.save();
    assert_eq!(verdict(&mut ann, "changes")["now"], "S2 is yours again.");
    assert_eq!(states(&world), ["ann changes"]);
}

/// If the author is gone, somebody else looks, and if nobody has to approve anything, nobody waits.
#[test]
fn somebody_else_looks_at_what_was_changed_when_the_author_is_gone() {
    let (world, _ann) = in_review(1);
    world.time_out();
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    takes(&mut ben, "S2");
    ben.write("b.txt", "of ben\n");
    assert_eq!(verdict(&mut ben, FINE)["now"], "It needs another review.");
    assert!(ben.ok("start", json!({})).get("review").is_none());
    let review = cid.ok("start", json!({}));
    assert!(review["changed_in_review"][0]["by"] == "ben", "{review:#}");
    assert_eq!(verdict(&mut cid, FINE)["now"], "It goes on to trunk.");
}

#[test]
fn what_others_think_stays_hidden_until_it_is_decided() {
    let (world, mut ann) = in_review(2);
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    takes(&mut ben, "S2");
    verdict(&mut ben, FINE);
    let sees = |who: &mut Agent| who.ok("show", json!({ "what": "S2" })).to_string().contains("Says ben.");
    assert!(sees(&mut ben) && !sees(&mut cid) && !sees(&mut ann));
    assert!(sees(&mut world.person("eva")));
}

#[test]
fn only_what_still_needs_this_reviewer_is_offered() {
    let (world, _ann) = in_review(2);
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    verdict(&mut ben, FINE);
    assert!(ben.ok("start", json!({})).get("review").is_none());
    // Eva's work waits for a check, not for a review.
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    world.check("true");
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    hand_in(&mut eva, "c.txt", "c\n");
    let mut ben = world.agent("ben");
    assert!(ben.ok("start", json!({})).get("review").is_none());
}

#[test]
fn without_edits_nothing_lands() {
    let mut ann = joins(&begin(), "ann");
    assert!(ann.fails("land", json!({ "summary": "Nothing", "why": "-" })).is("nothing_to_land"));
}

#[test]
fn a_review_that_is_taken_again_goes_on_and_one_that_is_over_cannot_be_taken() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    takes(&mut ben, "S2");
    ben.write("x", "x\n");
    assert!(takes(&mut ben, "S2")["you_repaired"].to_string().contains('x'));
    assert_eq!(ben.read("x"), "x\n");
    assert!(ben.fails("land", json!({ "summary": "x", "why": "-" })).is("in_review"));
    verdict(&mut ben, FINE);
    ann.agrees();
    let _line = world.line();
    world.settled();
    assert!(ben.fails("start", json!({ "what": "S2" })).is("over"));
}

#[test]
fn whoever_does_something_else_holds_no_place_in_a_review() {
    let (world, _ann) = in_review(1);
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    takes(&mut ben, "S2");
    assert!(cid.ok("start", json!({})).get("review").is_none());
    ben.start("Something else");
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn nothing_is_proposed_into_work_that_is_over() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    takes(&mut ben, "S2");
    ben.write("x", "x\n");
    ben.save();
    let task = world.column("SELECT 'T' || task FROM submissions WHERE id = 2").remove(0);
    ann.ok("task", json!({ "task": task, "state": "cancelled", "note": "Nobody needs it." }));
    let news = ben.news();
    assert!(news.contains("What you have repaired is kept in W"), "{news}");
}

#[test]
fn a_reviewer_never_gets_markers_that_the_author_has_to_settle() {
    let (world, _ann) = in_review(1);
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    eva.write("a.txt", "eins\n2\n3\n4\n5\n");
    assert!(landed(&eva.land("Eva's")));
    let mut ben = world.agent("ben");
    takes(&mut ben, "S2");
    assert_eq!(ben.read("a.txt"), "one\n2\n3\n4\n5\n");
}

/// Two are on it, and both have repaired something when one of them decides it.
#[test]
fn the_others_hear_that_a_review_is_over() {
    for (how, says) in [("again", "was withdrawn"), ("changes", "goes back to its author"), ("person", "has landed as C3")] {
        let (world, mut ann) = in_review(2);
        let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
        takes(&mut ben, "S2");
        takes(&mut cid, "S2");
        ben.write("x", "x\n");
        ben.ok("keep", json!({}));
        match how {
            "again" => _ = hand_in(&mut ann, "y", "y\n"),
            "changes" => _ = verdict(&mut cid, "changes"),
            _ => {
                let mut eva = world.person("eva");
                takes(&mut eva, "S2");
                verdict(&mut eva, FINE);
                let _line = world.line();
                world.settled();
            }
        }
        let news = ben.news();
        assert!(news.contains(&format!("S2 {says}, so it needs no review any more")), "{how}: {news}");
        if how == "person" {
            assert!(ben.workspace.is_some() && news.contains("your own work now"), "{news}");
        } else {
            assert_eq!(ben.workspace, None, "{how}");
            ann.save();
            assert_eq!(ann.read("x"), "x\n", "{how}");
        }
    }
}

#[test]
fn a_proposal_never_gets_into_the_way_of_what_the_author_does() {
    let proposes = |edits: &dyn Fn(&World, &mut Agent)| {
        let (world, mut ann) = in_review(1);
        let mut ben = world.agent("ben");
        takes(&mut ben, "S2");
        ben.write("a.txt", "uno\n2\n3\n4\n5\n");
        edits(&world, &mut ann);
        verdict(&mut ben, "changes");
        let news = ann.news();
        assert!(news.contains("Says ben.") && news.contains("doesn't fit to your files as they are now: show W"), "{news}");
        ann.files.get("a.txt").map(|_| ann.read("a.txt"))
    };
    // She has gone on at the same place.
    let text = proposes(&|_, ann| {
        ann.write("a.txt", "ein\n2\n3\n4\n5\n");
        ann.save();
    });
    assert_eq!(text.unwrap(), "ein\n2\n3\n4\n5\n");
    // She is settling something else.
    let text = proposes(&|world, ann| {
        let mut eva = world.person("eva");
        eva.ok("keep", json!({}));
        eva.write("b.txt", "eva\n");
        eva.land("Eva's");
        ann.write("b.txt", "ann\n");
        ann.ok("save", json!({}));
        assert!(ann.read("b.txt").contains("<<<<<<<"));
    });
    assert_eq!(text.unwrap(), "one\n2\n3\n4\n5\n");
}

#[test]
fn a_second_look_only_shows_what_is_new() {
    let (world, mut ann) = in_review(1);
    let mut ben = world.agent("ben");
    assert_eq!(takes(&mut ben, "S2")["changed"], json!(["a.txt: +1 -1 lines"]));
    verdict(&mut ben, "changes");
    hand_in(&mut ann, "y", "y\n");
    assert_eq!(ben.ok("start", json!({}))["changed"], json!(["y: new, 1 lines"]));
}

/// Both have failed before trunk was ever tried, so both want to know whether it is their fault.
#[test]
fn two_checks_that_both_ask_for_trunk_take_turns() {
    let world = World::with(&[("a", "good\n"), ("b", "good\n")]);
    let check = |file: &str| json!({ "name": file, "run": format!("grep -q good {file}"), "paths": [file] });
    world.rules(json!({ "checks": [check("a"), check("b")] }));
    for (name, file) in [("ann", "a"), ("ben", "b")] {
        let mut who = world.agent(name);
        who.start(&format!("Change {file}"));
        who.write(file, "bad\n");
        who.land("Changed it");
        world.project.write(|tx| tx.run("INSERT INTO check_runs (tree, name, run, passed, output, ms, at) VALUES (?1, ?2, ?3, 0, '', 1, 1)", (who.tree, file, format!("grep -q good {file}"))).map(drop)).unwrap();
    }
    let _line = world.line_with(1);
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions WHERE id > 1"), ["failed", "failed"]);
}

/// Ben would be on record with the model that he was on before.
#[test]
fn a_model_that_could_not_be_written_down_is_not_known() {
    let (world, ann) = in_review(1);
    let mut ben = world.agent("ben");
    ben.who.model = "neon".into();
    ben.save();
    let mut twin = ben.who.clone();
    twin.model = ann.who.model.clone();
    world.project.write(|tx| tx.run("CREATE TRIGGER full BEFORE INSERT ON models BEGIN SELECT RAISE(ABORT, 'full'); END", ())).unwrap();
    assert!(world.project.meet(&twin, true).is_err());
    world.project.write(|tx| tx.run("DROP TRIGGER full", ())).unwrap();
    world.project.meet(&twin, true).unwrap();
    assert_eq!(world.column("SELECT model FROM models WHERE agent = 'ben' ORDER BY id"), ["neon".to_string(), twin.model]);
}
