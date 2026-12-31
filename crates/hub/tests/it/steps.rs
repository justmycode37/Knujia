//! Several steps of one work on their way together: each lines up behind the one before.

use crate::world::{Agent, World};
use serde_json::{Value, json};

const CODE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

fn step(who: &mut Agent, path: &str, text: &str, more: bool) -> Value {
    who.write(path, text);
    who.ok("land", json!({ "summary": path, "why": format!("Why {path}."), "more": more }))
}

fn states(world: &World) -> Vec<String> {
    world.column("SELECT id || ' ' || state FROM submissions WHERE id > 1 ORDER BY id")
}

fn review(who: &mut Agent, what: &str, verdict: &str) -> Value {
    let job = who.ok("start", json!({ "what": what }));
    who.ok("review", json!({ "verdict": verdict, "text": "I tried it." }));
    job
}

#[test]
fn three_steps_land_in_order_after_one_check_of_all() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Three steps");
    let first = step(&mut ann, "a.txt", &CODE.replace("one", "1"), true);
    assert_eq!((first["handed_in"].as_str(), first.get("stands_on")), (Some("S2"), None));
    // The next one is a step on top, also if trunk has moved and is in the directory.
    ben.start("Seven");
    ben.write("a.txt", &CODE.replace("seven", "7"));
    ben.ok("save", json!({}));
    world.ran(Some(&ben), &[(true, None)]);
    world.project.write(|tx| tx.run("UPDATE submissions SET state = 'withdrawn' WHERE id = 2", ()).map(drop)).unwrap();
    assert!(ben.land("Seven").get("landed").is_some());
    world.project.write(|tx| tx.run("UPDATE submissions SET state = 'open' WHERE id = 2", ()).map(drop)).unwrap();
    ann.save();
    assert_eq!(step(&mut ann, "a.txt", &CODE.replace("one", "1, 2").replace("seven", "7"), true)["stands_on"], "S2");
    assert_eq!(step(&mut ann, "c.txt", "3\n", false)["stands_on"], "S4");
    // Each has only what is new in it.
    let edits = ann.ok("show", json!({ "what": "S4" }));
    assert!(edits["edits"].to_string().contains("+1 -1") && edits["waits_for"].to_string().contains("S2, which it stands on"), "{edits:#}");
    let runs = world.count("SELECT count(*) FROM check_runs");
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT summary || ': ' || why FROM changes WHERE id > 3 ORDER BY id"), ["a.txt: Why a.txt.", "a.txt: Why a.txt.", "c.txt: Why c.txt."]);
    assert_eq!(world.count("SELECT count(*) FROM check_runs") - runs, 1);
    assert_eq!((world.trunk()["a.txt"].as_str(), ann.read("c.txt")), (&*CODE.replace("one", "1, 2").replace("seven", "7"), "3\n".into()));
    assert_eq!(world.column("SELECT state FROM tasks WHERE title = 'Three steps'"), ["done"]);
}

#[test]
fn what_stands_on_a_step_that_fails_comes_back_with_it_in_one_message() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("! grep -rq bad .");
    world.once_it_passed();
    let mut ann = world.agent("ann");
    ann.start("Steps");
    step(&mut ann, "a.txt", "bad\n", true);
    step(&mut ann, "b.txt", "2\n", true);
    step(&mut ann, "c.txt", "3\n", false);
    {
        let _line = world.line();
        world.settled();
    }
    assert_eq!(states(&world), ["2 failed", "3 withdrawn", "4 withdrawn"]);
    let news = ann.news();
    assert!(news.contains("S2 \"a.txt\" didn't land. It fails the check") && news.contains("S3 and S4 stood on it") && !news.contains("S3 \""), "{news}");
    assert_eq!(ann.ok("start", json!({}))["came_back"]["submission"], "S2 failed");
    // The next one has all of it.
    ann.write("a.txt", "good\n");
    assert!(ann.land("All of it").get("stands_on").is_none());
    let _line = world.line();
    world.settled();
    let trunk = world.trunk();
    assert_eq!((&*trunk["a.txt"], &*trunk["b.txt"], &*trunk["c.txt"]), ("good\n", "2\n", "3\n"));
}

#[test]
fn a_step_that_fails_does_not_hold_up_the_one_before_it() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("! grep -rq bad .");
    world.once_it_passed();
    let mut ann = world.agent("ann");
    ann.start("Steps");
    step(&mut ann, "a.txt", "good\n", true);
    step(&mut ann, "b.txt", "bad\n", false);
    let _line = world.line();
    world.settled();
    assert_eq!(states(&world), ["2 landed", "3 failed"]);
    assert_eq!(world.column("SELECT state FROM tasks WHERE title = 'Steps'"), ["taken"]);
    step(&mut ann, "b.txt", "better\n", false);
    world.settled();
    assert_eq!(world.trunk()["b.txt"], "better\n");
}

#[test]
fn a_step_keeps_its_review_and_what_stands_on_it_waits_for_it() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Steps");
    step(&mut ann, "a.txt", &CODE.replace("one", "1"), true);
    step(&mut ann, "b.txt", "2\n", false);
    let _line = world.line();
    // The reviewer has both in the directory, and reads only about the second one.
    let job = review(&mut ben, "S3", "approve");
    assert!(job["stands_on"].as_str().unwrap().starts_with("S2,") && job["changed"].as_array().unwrap().len() == 1, "{job:#}");
    assert_eq!(ben.ok("start", json!({}))["review"].as_str().unwrap().split(' ').next(), Some("S2"));
    assert_eq!(states(&world), ["2 open", "3 open"]);
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1"));
    // What is repaired in the first one is under the second one too, and comes to its author.
    ben.write("a.txt", &CODE.replace("one", "1").replace("five", "5"));
    ben.ok("review", json!({ "verdict": "approve", "text": "Five was missing." }));
    world.settled();
    assert_eq!(states(&world), ["2 landed", "3 landed"]);
    assert_eq!(world.column("SELECT count(*) || '' FROM change_paths WHERE change = 4"), ["1"]);
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1").replace("five", "5"));
}

#[test]
fn a_repair_of_a_step_stays_when_the_next_one_comes_or_is_repaired_too() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Steps");
    step(&mut ann, "a.txt", &CODE.replace("one", "1"), true);
    for (what, path) in [("S2", "fix.txt"), ("S3", "more.txt")] {
        ben.ok("start", json!({ "what": what }));
        ben.write(path, "repaired\n");
        ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        step(&mut ann, &format!("after {what}"), "x\n", what == "S2");
    }
    review(&mut ben, "S4", "approve");
    let _line = world.line();
    world.settled();
    assert_eq!(states(&world), ["2 landed", "3 landed", "4 landed"]);
    let trunk = world.trunk();
    assert!(["fix.txt", "more.txt", "after S2", "after S3"].iter().all(|path| trunk.contains_key(*path)), "{trunk:?}");
    assert_eq!(world.column("SELECT count(*) || '' FROM change_paths WHERE change > 2 GROUP BY change ORDER BY change"), ["2", "2", "1"]);
    assert!(ann.fails("land", json!({ "summary": "Nothing", "why": "-" })).is("nothing_to_land"));
}

#[test]
fn changes_that_a_review_wants_bring_back_the_step_and_what_stands_on_it() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Steps");
    step(&mut ann, "a.txt", "1\n", true);
    step(&mut ann, "b.txt", "2\n", true);
    // The second one alone goes back alone, and the next takes its place.
    review(&mut ben, "S3", "changes");
    assert_eq!(states(&world), ["2 open", "3 changes"]);
    assert_eq!(step(&mut ann, "b.txt", "two\n", false)["stands_on"], "S2");
    review(&mut ben, "S2", "changes");
    assert_eq!(states(&world), ["2 changes", "3 changes", "4 withdrawn"]);
    assert!(ann.land("All of it").get("stands_on").is_none());
}

#[test]
fn trunk_that_fails_is_never_repaired_by_half_of_the_steps() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("test -e b.txt && test -e c.txt");
    world.once_it_passed();
    let mut ann = world.agent("ann");
    ann.start("Steps");
    step(&mut ann, "b.txt", "1\n", true);
    step(&mut ann, "c.txt", "2\n", false);
    let _line = world.line();
    world.settled();
    assert_eq!((states(&world), world.column("SELECT submission || '' FROM changes WHERE id > 2 ORDER BY id")), (vec!["2 landed".to_string(), "3 landed".into()], vec!["2".into(), "3".into()]));
}

#[test]
fn a_step_that_does_not_fit_any_more_lands_as_one_with_the_next_and_keeps_its_words() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut eva) = (world.agent("ann"), world.person("eva"));
    ann.start("Steps");
    step(&mut ann, "a.txt", &CODE.replace("one", "1"), true);
    eva.start("Roman");
    eva.write("a.txt", &CODE.replace("one", "I"));
    assert!(eva.land("Roman").get("landed").is_some());
    ann.save();
    ann.write("a.txt", &CODE.replace("one", "I, 1"));
    let handed = ann.ok("land", json!({ "summary": "Both", "why": "They want both." }));
    assert!(handed.get("stands_on").is_none(), "{handed:#}");
    assert_eq!(world.column("SELECT why FROM submissions WHERE state = 'open'"), ["They want both.\na.txt: Why a.txt."]);
}

#[test]
fn only_the_step_that_turns_tests_off_waits_for_a_yes() {
    let world = World::with(&[("t/a.txt", "1\n2\n")]);
    world.check("[ -f off ] || echo $(cat t/* | grep -c .) passed");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.save();
    let _line = world.line();
    ann.start("Steps");
    step(&mut ann, "t/a.txt", "1\n2\n3\n", true);
    world.settled();
    // Both of them are on their way at the same time.
    world.rules(json!({ "approvals": 1 }));
    step(&mut ann, "t/b.txt", "4\n", true);
    step(&mut ann, "off", "", false);
    let less = "SELECT id || '' FROM submissions WHERE detail LIKE '%ran 0 tests. Without this work it runs 4%'";
    world.wait_for("the count", || world.column(less) == ["4"]);
    review(&mut ben, "S3", "approve");
    world.wait_for("the first one", || states(&world) == ["2 landed", "3 landed", "4 open"]);
    assert!(review(&mut ben, "S4", "approve")["checked_differently"].to_string().contains("ran 0 tests"));
    world.settled();
    assert_eq!(states(&world), ["2 landed", "3 landed", "4 landed"]);
}
