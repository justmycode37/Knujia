//! Second opinions that repair.

use crate::world::World;
use serde_json::json;

const CODE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

/// Work of ann that waits for a review.
fn waiting(set: serde_json::Value) -> (World, crate::world::Agent) {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(set);
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    let handed = ann.land("One is a number now");
    assert_eq!(handed, json!({ "handed_in": "S2" }));
    (world, ann)
}

#[test]
fn what_a_reviewer_repairs_goes_along() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    let mut ben = world.agent("ben");
    let job = ben.ok("start", json!({}));
    assert_eq!(job["review"], "S2 by ann: One is a number now");
    assert_eq!((job["why"].as_str(), job["changed"][0].as_str()), (Some("Because."), Some("a.txt: +1 -1 lines")), "{job:#}");
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1"));
    ben.write("a.txt", &CODE.replace("one", "1").replace("two", "2"));
    let given = ben.ok("review", json!({ "verdict": "approve", "text": "Two was missing." }));
    assert_eq!(given["now"], "It goes on to trunk.");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1").replace("two", "2"));
    assert!(ben.workspace.is_none());
    let news = ann.news();
    assert!(news.contains("S2 landed as C3") && news.contains("ben approves (repaired a.txt): Two was missing."), "{news}");
    assert_eq!((ann.workspace, ann.read("a.txt")), (None, world.trunk()["a.txt"].clone()));
    let detail = world.column("SELECT detail FROM changes WHERE id = 3").remove(0);
    assert!(detail.contains(r#""repaired":["a.txt"]"#), "{detail}");
}

#[test]
fn a_repair_is_not_lost_when_its_author_lands_again() {
    // Whether ann has something new, and whether ben is done.
    for (new, approved) in [(false, true), (true, true), (true, false)] {
        let (world, mut ann) = waiting(json!({ "approvals": 1 }));
        let mut ben = world.agent("ben");
        ben.ok("start", json!({}));
        ben.write("fix.txt", "missing\n");
        if approved {
            ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        } else {
            ben.ok("keep", json!({}));
        }
        if new {
            ann.write("b.txt", "more\n");
        }
        let handed = ann.land("One is a number now");
        assert!(handed["handed_in"].is_string(), "it isn't what was worked out any more: {handed:#}");
        if new {
            let news = handed["news"].to_string();
            assert!(news.contains("What ben has repaired in S2 is in your files now: fix.txt."), "{handed:#}");
            assert_eq!(ann.read("fix.txt"), "missing\n");
            ben.ok("start", json!({ "what": "S3" }));
            assert_eq!((&*ben.read("fix.txt"), &*ben.read("b.txt")), ("missing\n", "more\n"));
            ben.ok("review", json!({ "verdict": "approve", "text": "Now it is complete." }));
        }
        let _line = world.line();
        world.settled();
        assert_eq!((&*world.trunk()["fix.txt"], world.trunk().contains_key("b.txt")), ("missing\n", new));
    }
}

#[test]
fn a_repair_is_not_lost_when_the_work_fails() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    world.rules(json!({ "checks": [{ "name": "test", "run": "! test -e fix.txt" }] }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("fix.txt", "missing\n");
    ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
    let _line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("fails the check") && news.contains("What ben has repaired in S2"), "{news}");
    assert_eq!(ann.read("fix.txt"), "missing\n");
}

#[test]
fn wanted_changes_arrive_as_a_proposal() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("a.txt", &CODE.replace("one", "uno"));
    ben.ok("review", json!({ "verdict": "changes", "text": "It has to be Italian." }));
    let news = ann.news();
    assert!(news.contains("S2") && news.contains("It has to be Italian."), "{news}");
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "uno"));
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "1"));
    world.rules(json!({ "approvals": 0 }));
    let mut cid = world.agent("cid");
    cid.write("b.txt", "b\n");
    cid.land("Something else");
    world.rules(json!({ "approvals": 1 }));
    // The second time only what is new counts, and not what others have landed.
    ann.write("a.txt", &CODE.replace("one", "uno, 1"));
    ann.save();
    ann.land("One is Italian");
    let again = ben.ok("start", json!({}));
    assert_eq!(again["your_last_review"], "changes: It has to be Italian.");
    let changed = again["changed"].to_string();
    assert!(changed.contains("a.txt") && !changed.contains("b.txt"), "{changed}");
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "changes", "landed", "open"]);
}

#[test]
fn nobody_reviews_themselves_also_not_under_another_name() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    assert!(ann.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    let mut twin = world.agent("twin");
    twin.who.session = ann.who.session.clone();
    assert!(twin.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    // Somebody else with the same model, as long as one with another model is here.
    let (mut cid, mut dan) = (world.agent("cid"), world.agent("dan"));
    dan.who.model = ann.who.model.clone();
    cid.save();
    assert!(dan.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    assert!(dan.ok("start", json!({}))["nothing"].is_string());
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn a_team_of_one_model_can_land() {
    let (world, ann) = waiting(json!({ "approvals": 1 }));
    let mut dan = world.agent("dan");
    dan.who.model = ann.who.model.clone();
    // The first files came from an agent with another model.
    world.project.write(|tx| tx.run("UPDATE agents SET model = ?1", (&ann.who.model,))).unwrap();
    assert!(dan.ok("start", json!({}))["review"].is_string());
}

#[test]
fn one_review_is_not_given_twice_and_silence_gives_it_back() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    assert!(ben.ok("start", json!({}))["review"].is_string());
    assert!(cid.ok("start", json!({})).get("review").is_none());
    world.time_out();
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn the_second_repair_goes_to_the_author() {
    let (world, mut ann) = waiting(json!({ "approvals": 2 }));
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    ben.ok("start", json!({}));
    cid.ok("start", json!({}));
    ben.write("a.txt", &ben.read("a.txt").replace("two", "2"));
    cid.write("a.txt", &cid.read("a.txt").replace("seven", "7").replace("two", "zwei"));
    ben.ok("review", json!({ "verdict": "approve", "text": "Two too." }));
    // What ben thinks stays hidden from cid, here and in everything else that happened.
    let events = world.column("SELECT text FROM events WHERE kind = 'reviewed'");
    assert_eq!(events, [""]);
    let both = cid.ok("review", json!({ "verdict": "approve", "text": "Seven too." }));
    assert!(both["your_repair"].as_str().unwrap().contains("ann gets your changes as a proposal"), "{both:#}");
    let _line = world.line();
    world.settled();
    let text = world.trunk()["a.txt"].clone();
    assert!(text.contains("2\n") && !text.contains("7\n"), "{text}");
    let news = ann.news();
    assert!(news.contains("What cid has repaired in S2") && news.contains("Seven too."), "{news}");
}

#[test]
fn other_rules_count_at_once() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    world.rules(json!({ "approvals": 0 }));
    world.settled();
    assert!(world.trunk()["a.txt"].starts_with("1\n"));
}

#[test]
fn a_review_that_is_over_leaves_nothing_behind() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut boss) = (world.agent("ben"), world.person("boss"));
    boss.save();
    ben.ok("start", json!({}));
    ben.write("b.txt", "missing\n");
    ben.ok("keep", json!({}));
    boss.ok("start", json!({ "what": "S2" }));
    boss.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    let line = world.line();
    world.settled();
    drop(line);
    assert!(ann.news().contains("S2 landed as C3"));
    assert!(ben.news().contains("your own work now"));
    ben.land("The missing file");
    world.rules(json!({ "approvals": 0 }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.trunk()["b.txt"], "missing\n");
}

#[test]
fn whoever_comes_back_to_a_decided_review_changes_nothing_about_it() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    world.time_out();
    let mut cid = world.agent("cid");
    cid.ok("start", json!({ "what": "S2" }));
    let line = world.line();
    cid.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    drop(line);
    ben.write("a.txt", &CODE.replace("one", "1").replace("two", "2"));
    assert!(ben.fails("review", json!({ "verdict": "changes", "text": "No." })).is("not_reviewing"));
    assert_eq!(world.column("SELECT state FROM submissions WHERE id = 2"), ["landed"]);
    // What ben repaired is work of its own.
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1").replace("two", "2"));
    assert!(ben.land("Two")["landed"].is_string() || world.count("SELECT count(*) FROM submissions") == 3);
}

#[test]
fn new_rules_count_for_what_waits_already() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    assert!(ann.fails("policy", json!({ "set": { "approvals": 0 } })).is("only_people"));
    let mut eva = world.person("eva");
    assert!(eva.fails("policy", json!({ "set": { "approval": 0 } })).is("bad_policy"));
    assert_eq!(eva.ok("policy", json!({}))["policy"]["approvals"], 1);
    assert_eq!(eva.ok("policy", json!({ "set": { "approvals": 0 } }))["policy"]["approvals"], 0);
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1"));
}

// --- What is tested gets less ---

const RULES: &str = "if not documented(f):\n    fail(f)\nif too_long(f):\n    fail(f)\n";

/// A project whose check runs `check.py`. Ann takes a rule out of that and lands, with ben there or not.
fn weaker(ben_is_here: bool, people: &str) -> (World, crate::world::Agent, serde_json::Value) {
    let world = World::with(&[("check.py", RULES), ("a.txt", CODE)]);
    world.check("true check.py");
    world.time_out();
    if ben_is_here {
        world.agent("ben").save();
    }
    let mut ann = world.agent("ann");
    ann.start("No comments");
    ann.write("check.py", &RULES[RULES.find("if too").unwrap()..]);
    ann.save();
    world.ran(Some(&ann), &[(true, None)]);
    let handed = ann.ok("land", json!({ "summary": "No comments", "why": "Asked for.", "people": people }));
    (world, ann, handed)
}

fn told_to_people(world: &World) -> Vec<String> {
    world.column("SELECT people FROM changes WHERE people <> ''")
}

#[test]
fn whoever_makes_the_checks_weaker_needs_the_yes_of_another_agent_and_people_read_it() {
    let (world, _ann, handed) = weaker(true, "The comments are gone.");
    let told = "check.py, which a check runs, is different\nnot in it any more: if not documented(f):, fail(f)";
    assert_eq!(handed["checked_differently"][0].as_str(), Some(told), "{handed:#}");
    let mut ben = world.agent("ben");
    let job = ben.ok("start", json!({}));
    assert_eq!(job["checked_differently"][0].as_str(), Some(told), "{job:#}");
    ben.ok("review", json!({ "verdict": "approve", "text": "They wished for that." }));
    let _line = world.line();
    world.settled();
    assert_eq!(told_to_people(&world), ["The comments are gone.\nThis changes what keeps mistakes out, and ben agreed."]);
}

#[test]
fn a_rule_that_the_reviewer_puts_back_is_nothing_to_tell() {
    let (world, _ann, _) = weaker(true, "The comments are gone.");
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("check.py", RULES);
    ben.write("a.txt", "Something else\n");
    ben.ok("review", json!({ "verdict": "approve", "text": "They want no comments, but nobody wished for fewer rules." }));
    let _line = world.line();
    world.settled();
    assert_eq!((told_to_people(&world), world.trunk()["check.py"].as_str()), (vec!["The comments are gone.".to_string()], RULES));
}

#[test]
fn whoever_is_alone_makes_the_checks_weaker_alone_but_people_read_it() {
    let (world, mut ann, landed) = weaker(false, "");
    assert_eq!(landed["landed"], "C3", "{landed:#}");
    let told = told_to_people(&world);
    assert_eq!(told, ["What we check has changed\nThis changes what keeps mistakes out, and nobody else was there to say if that is right."]);
    // It counts as something that people may read, and with more rules there is nothing to tell.
    ann.start("Rules");
    ann.write("check.py", RULES);
    ann.save();
    world.ran(Some(&ann), &[(true, None)]);
    let landed = ann.land("The rules are back");
    assert!(landed["landed"].is_string(), "{landed:#}");
}

#[test]
fn people_make_the_checks_weaker_without_asking_anybody() {
    let world = World::with(&[("test_a.py", "def test_adds():\n    assert add(1) == 2\n")]);
    world.agent("ben").save();
    let mut eva = world.person("eva");
    eva.start("Fewer tests");
    eva.remove("test_a.py");
    assert!(eva.land("Fewer tests")["landed"].is_string());
    let mut ann = world.agent("ann");
    let back = ann.ok("undo", json!({ "what": "C3", "why": "We need it." }));
    assert!(back["landed"].is_string(), "{back:#}");
    // What brought a test takes it along again.
    let back = ann.ok("undo", json!({ "what": "C4", "why": "We don't." }));
    assert!(back["landed"].is_string(), "{back:#}");
}

/// Says how many lines there are below t/, as a runner says how many tests it ran.
const COUNT: &str = "[ -f off ] || echo $(cat t/* | grep -c .) passed";

#[test]
fn fewer_tests_need_a_yes_whatever_turned_them_off() {
    let world = World::with(&[("t/a.txt", "1\n2\n"), ("t/b.txt", "3\n")]);
    world.check(COUNT);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ben.save();
    let _line = world.line();
    cid.start("One more");
    cid.write("t/b.txt", "3\n4\n");
    cid.land("One more");
    world.settled();
    ann.start("Faster");
    ann.write("off", "");
    ann.land("Faster");
    // Both at once: only the one of them that is to blame waits.
    cid.start("Two more");
    cid.write("t/b.txt", "3\n4\n5\n6\n");
    cid.land("Two more");
    world.wait_for("the other one", || world.trunk()["t/b.txt"].contains('6'));
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests%'") == 1);
    assert!(ann.news().contains("waits for a review: The check test ran 0 tests"));
    let job = ben.ok("start", json!({}));
    assert!(job["checked_differently"][0].as_str().unwrap().starts_with("The check test ran 0 tests. Without this work it runs"), "{job:#}");
    ben.ok("review", json!({ "verdict": "approve", "text": "They are too slow." }));
    world.settled();
    assert!(world.trunk().contains_key("off"));
    assert_eq!(told_to_people(&world), ["What we check has changed\nThis changes what keeps mistakes out, and ben agreed."]);
}

const ADDS: &str = "def test_adds():\n    assert add(1) == 2\n";
const LESS: &str = "def test_less():\n    assert less(3) == 2\n    assert less(2) == 1\n";

#[test]
fn a_test_that_went_with_what_it_tested_is_not_missed() {
    let world = World::with(&[("a.py", "def less(a):\n    return a - 1\n"), ("test_a.py", &format!("{ADDS}{LESS}"))]);
    world.check("echo $(grep -c 'def test' test_a.py) passed");
    world.agent("ben").save();
    let mut ann = world.agent("ann");
    let _line = world.line();
    // So that trunk has a number.
    ann.start("More");
    ann.write("b.txt", "b\n");
    ann.land("More");
    world.settled();
    ann.start("Nobody needs less");
    ann.write("a.py", "");
    ann.write("test_a.py", ADDS);
    ann.land("Nobody needs less");
    world.settled();
    assert!(told_to_people(&world).is_empty());
}

#[test]
fn an_undo_takes_its_own_tests_along_and_no_others() {
    let world = World::with(&[("test_a.py", ADDS), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Less");
    ann.write("test_a.py", &format!("{ADDS}{LESS}"));
    ann.write("b.txt", "less\n");
    ann.land("Less");
    ann.start("Even less");
    ann.write("b.txt", "even less\n");
    ann.land("Even less");
    ben.save();
    let undo = ben.ok("undo", json!({ "what": "C3", "why": "Slow." }));
    assert!(undo["collides"].is_array(), "{undo:#}");
    ben.write("b.txt", "b\n");
    ben.write("test_a.py", "");
    let handed = ben.land("Takes back C3");
    assert_eq!(handed["checked_differently"], json!(["test_a.py: a test is gone or empty: test_adds"]), "{handed:#}");
}

#[test]
fn whoever_reviews_takes_no_test_away() {
    let world = World::with(&[("test_a.py", ADDS), ("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.save();
    ann.start("Two");
    ann.write("a.txt", &CODE.replace("two", "2"));
    ann.land("Two");
    ben.ok("start", json!({}));
    ben.write("test_a.py", "def test_adds():\n    pass\n");
    let error = ben.fails("review", json!({ "verdict": "approve", "text": "Good." }));
    assert!(error.is("weaker") && error.message.contains("test_adds"), "{error:?}");
    let given = ben.ok("review", json!({ "verdict": "changes", "text": "That test is slow." }));
    assert!(given["now"].as_str().unwrap().contains("ann gets it back"), "{given:#}");
}
