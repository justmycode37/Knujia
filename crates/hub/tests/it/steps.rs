//! Several steps of one work on their way together: each lines up behind the one before.

use super::world::{Agent, World};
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
    world.ran(None, &[(true, None)]);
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

/// The next step stood on 268 MB of build output, and the only way out was to cancel the task.
#[test]
fn an_author_takes_a_step_out_of_the_line_with_all_that_stands_on_it() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Three steps");
    step(&mut ann, "a.txt", "1\n", true);
    step(&mut ann, "build.o", "a lot\n", true);
    step(&mut ann, "c.txt", "3\n", false);
    let back = ann.ok("undo", json!({ "what": "S3" }));
    assert_eq!(back, json!({ "taken_back": "S3, S4", "next": "T2 goes on, with all edits. Land when it is right." }));
    assert_eq!((states(&world), ann.read("build.o")), (vec!["2 open".into(), "3 withdrawn".into(), "4 withdrawn".into()], "a lot\n".into()));
    assert!(ann.fails("undo", json!({ "what": "S3" })).is("over"));
    ann.remove("build.o");
    assert_eq!(ann.land("Without the build")["handed_in"], "S5");
    // Anybody may, as with a change, if they say why.
    assert!(ben.fails("undo", json!({ "what": "S5" })).is("bad_input"));
    assert_eq!(ben.ok("undo", json!({ "what": "S5", "why": "c.txt is wrong." }))["taken_back"], "S5");
    assert!(ann.news().contains("ben has taken S5 \"Without the build\" out of the line: c.txt is wrong."));
    ann.ok("start", json!({ "what": "Something else" }));
    assert_eq!((ann.start("T2")["task"].as_str(), ann.read("c.txt")), (Some("T2 Three steps"), "3\n".into()));
    let _line = world.line();
    ann.land("Without the build");
    world.settled();
    let error = ann.fails("undo", json!({ "what": "S6" }));
    assert!(error.message.contains("S6 has landed as C4") && error.next[0].contains("undo C4"), "{error:?}");
    // What only was there to take something back is over.
    let handed = ben.ok("undo", json!({ "what": "C4", "why": "-" }));
    assert!(handed.get("handed_in").is_some() || handed.get("landed").is_some(), "{handed}");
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
    assert_eq!(ann.ok("start", json!({}))["came_back"][0]["submission"], "S2 failed");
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
    ann.agrees();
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
        ann.agrees();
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
fn a_repair_of_a_step_goes_along_whatever_becomes_of_the_one_before_it_meanwhile() {
    for repaired in [false, true] {
        let world = World::with(&[("a.txt", CODE)]);
        world.rules(json!({ "approvals": 1 }));
        let (mut ann, mut ben, mut cal) = (world.agent("ann"), world.agent("ben"), world.agent("cal"));
        ann.start("Steps");
        step(&mut ann, "b.txt", "2\n", true);
        step(&mut ann, "c.txt", "3\n", false);
        let _line = world.line();
        ben.ok("start", json!({ "what": "S3" }));
        ben.write("fix.txt", "repaired\n");
        cal.ok("start", json!({ "what": "S2" }));
        if repaired {
            cal.write("b.txt", "two\n");
        }
        cal.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
        if repaired {
            ann.agrees();
        }
        world.wait_for("the first one", || states(&world) == ["2 landed", "3 open"]);
        let given = ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        assert!(given.get("your_repair").is_none(), "{given:#}");
        ann.agrees();
        world.settled();
        let trunk = world.trunk();
        let b = if repaired { "two\n" } else { "2\n" };
        assert_eq!((&*trunk["b.txt"], &*trunk["c.txt"], trunk.get("fix.txt").map(|text| &**text)), (b, "3\n", Some("repaired\n")));
    }
}

#[test]
fn whatever_came_back_is_told_until_something_newer_is_handed_in() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Steps");
    for path in ["a.txt", "b.txt", "c.txt"] {
        step(&mut ann, path, "new\n", true);
    }
    let _line = world.line();
    let back = |who: &mut Agent| who.ok("start", json!({ "what": "Steps" }))["came_back"].as_array().into_iter().flatten().map(|s| s["submission"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    review(&mut ben, "S4", "changes");
    ann.news();
    // The one before it lands or comes back too: that doesn't make it any better.
    review(&mut ben, "S2", "approve");
    world.wait_for("the first one", || states(&world)[0] == "2 landed");
    assert_eq!(back(&mut ann), ["S4 changes"]);
    review(&mut ben, "S3", "changes");
    assert_eq!(back(&mut ann), ["S3 changes", "S4 changes"]);
    step(&mut ann, "c.txt", "better\n", true);
    assert_eq!(back(&mut ann), [""; 0]);
}

/// Two steps of ann that wait for a review, and what she then says about the task.
fn closed_as(state: &str) -> (World, Agent, Value) {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let mut ann = world.agent("ann");
    ann.start("Steps");
    step(&mut ann, "b.txt", "2\n", true);
    step(&mut ann, "c.txt", "3\n", true);
    let reply = ann.ok("task", json!({ "state": state, "note": "That was it." }));
    (world, ann, reply)
}

const TASK: &str = "SELECT state || ' ' || coalesce(agent, '-') FROM tasks WHERE title = 'Steps'";

#[test]
fn a_task_that_is_said_to_be_done_ends_with_the_last_step_on_its_way() {
    let (world, mut ann, reply) = closed_as("done");
    assert_eq!((&reply["on_the_way"], &reply["next"]), (&json!("S2, S3"), &json!("The task is done when S3 has landed.")));
    assert_eq!(world.column(TASK), ["taken ann"]);
    let _line = world.line();
    let mut ben = world.agent("ben");
    review(&mut ben, "S2", "approve");
    review(&mut ben, "S3", "approve");
    world.settled();
    assert_eq!((states(&world), world.column(TASK)), (vec!["2 landed".to_string(), "3 landed".into()], vec!["done ann".into()]));
    assert!(world.trunk().contains_key("b.txt") && world.trunk().contains_key("c.txt"));
    ann.news();
    assert!(ann.workspace.is_none());
}

#[test]
fn a_task_that_is_given_back_leaves_its_steps_in_line_and_the_next_one_goes_on_from_there() {
    let (world, mut ann, reply) = closed_as("open");
    assert_eq!(reply["on_the_way"], "S2, S3");
    let (mut ben, mut cal) = (world.agent("ben"), world.agent("cal"));
    ben.ok("start", json!({ "what": "Steps" }));
    assert_eq!((&*ben.read("b.txt"), &*ben.read("c.txt")), ("2\n", "3\n"));
    let _line = world.line();
    // What is repaired in it, and what is wrong with it, goes to whoever is on it now.
    cal.ok("start", json!({ "what": "S2" }));
    cal.write("fix.txt", "missing\n");
    cal.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
    ann.agrees();
    world.wait_for("the first one", || states(&world) == ["2 landed", "3 open"]);
    assert_eq!(world.column(TASK), ["taken ben"]);
    cal.ok("start", json!({ "what": "S3" }));
    cal.write("more.txt", "missing too\n");
    cal.ok("review", json!({ "verdict": "changes", "text": "Three is a word." }));
    let news = ben.news();
    assert!(news.contains("S3 \"c.txt\" didn't land") && news.contains("Three is a word."), "{news}");
    assert_eq!((&*ben.read("more.txt"), world.column(TASK)), ("missing too\n", vec!["taken ben".into()]));
    ben.land("The rest");
    // Cal has written a part of it.
    let mut dan = world.agent("dan");
    dan.ok("start", json!({}));
    dan.ok("review", json!({ "verdict": "approve", "text": "Good." }));
    world.settled();
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt", "fix.txt", "more.txt"]);
    assert_eq!(world.column(TASK), ["done ben"]);
}

#[test]
fn what_comes_back_of_a_task_that_nobody_is_on_is_there_for_whoever_takes_it() {
    let (world, mut ann, _) = closed_as("open");
    let mut cal = world.agent("cal");
    cal.ok("start", json!({ "what": "S2" }));
    cal.write("more.txt", "missing\n");
    cal.ok("review", json!({ "verdict": "changes", "text": "Two is a word." }));
    assert!(ann.news().contains("Nobody is on it. Whoever takes it with start T2 goes on from there."));
    assert_eq!((states(&world), world.column(TASK)), (vec!["2 changes".to_string(), "3 withdrawn".into()], vec!["open -".into()]));
    let begun = ann.ok("start", json!({ "what": "Steps" }));
    assert_eq!(begun["came_back"][0]["submission"], "S2 changes", "{begun:#}");
    assert_eq!((&*ann.read("c.txt"), &*ann.read("more.txt")), ("3\n", "missing\n"));
}

#[test]
fn a_step_goes_to_whoever_takes_the_task_also_if_its_edits_were_taken_back_since() {
    for silent in [false, true] {
        let world = World::with(&[("a.txt", CODE)]);
        world.rules(json!({ "approvals": 1 }));
        let [mut ann, mut ben, mut cal, mut dot] = ["ann", "ben", "cal", "dot"].map(|name| world.agent(name));
        ann.start("Steps");
        step(&mut ann, "a.txt", "new\n", true);
        ann.write("a.txt", CODE);
        ann.save();
        if silent {
            world.time_out();
        } else {
            ann.ok("task", json!({ "state": "open", "note": "Not like this." }));
        }
        ben.ok("start", json!({ "what": "Steps" }));
        assert_eq!(ben.read("a.txt"), CODE);
        review(&mut cal, "S2", "changes");
        let news = ben.news();
        assert!(news.contains("S2 \"a.txt\" didn't land"), "silent: {silent} {news}");
        // It is still Ben's, so nobody else gets it.
        assert_eq!(world.column(TASK), ["taken ben"]);
        assert!(dot.ok("start", json!({}))["task"].is_null());
    }
}

#[test]
fn nobody_closes_a_task_while_edits_of_their_own_are_not_on_their_way() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let done = || json!({ "task": "T2", "state": "done", "note": "Nothing to change." });
    ann.start("Steps");
    ann.write("a.txt", "new\n");
    ann.save();
    // Also from a directory that has seen none of it.
    let refused = ann.elsewhere().fails("task", done());
    assert!(refused.is("not_landed") && refused.message.contains("a.txt"), "{refused:?}");
    step(&mut ann, "b.txt", "2\n", true);
    ann.write("c.txt", "3\n");
    let refused = ann.fails("task", done());
    assert!(refused.message.contains("c.txt") && !refused.message.contains("b.txt"), "{refused:?}");
    assert_eq!(world.column(TASK), ["taken ann"]);
    // What was taken back is no edit any more.
    ann.ok("undo", json!({ "what": "c.txt" }));
    assert_eq!(ann.ok("task", done())["on_the_way"], "S2");
    // Whoever else closes it can't land them, and says where they are.
    ben.start("Other");
    ben.write("d.txt", "4\n");
    ben.save();
    world.person("eva").ok("task", json!({ "task": "T3", "state": "done", "note": "Enough." }));
    assert!(ben.news().contains("Your edits are kept in W3."));
}

#[test]
fn a_task_that_is_cancelled_takes_its_steps_back_and_says_which() {
    let (world, _, reply) = closed_as("cancelled");
    assert_eq!((&reply["taken_back"], &reply["edits_kept_in"]), (&json!("S2, S3"), &json!("W2")));
    assert_eq!(states(&world), ["2 withdrawn", "3 withdrawn"]);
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
    eva.ok("keep", json!({}));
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
    // What the second step does is known before the first one has been counted.
    world.check("[ -f off ] || { sleep 0.3; echo $(cat t/* | grep -c .) passed; }");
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

/// Whoever goes on with the task has the step in their files too. It isn't theirs any more.
#[test]
fn a_step_that_landed_after_its_agent_was_gone_does_not_come_back() {
    for silent in [false, true] {
        let world = World::with(&[("a.txt", CODE)]);
        world.check("true");
        let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
        ann.start("Two steps");
        step(&mut ann, "a.txt", &format!("{CODE}eight\n"), true);
        ann.write("b.txt", "half\n");
        ann.save();
        if silent {
            world.time_out();
        } else {
            ann.ok("task", json!({ "task": "T2", "state": "open", "note": "That is as far as I get." }));
        }
        let _line = world.line();
        world.settled();
        assert!(world.trunk()["a.txt"].contains("eight"));
        // Somebody takes it out again.
        cid.start("Seven are enough");
        cid.write("a.txt", CODE);
        cid.land("Seven are enough");
        world.settled();
        assert_eq!(world.trunk()["a.txt"], CODE);
        let job = ben.ok("start", json!({ "what": "T2" }));
        assert_eq!((ben.read("b.txt"), ben.read("a.txt")), ("half\n".into(), CODE.into()), "silent: {silent} {job:#}");
        ben.write("b.txt", "whole\n");
        ben.land("Both");
        world.settled();
        assert_eq!((&*world.trunk()["a.txt"], &*world.trunk()["b.txt"]), (CODE, "whole\n"));
    }
}
