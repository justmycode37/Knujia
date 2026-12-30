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
    assert_eq!((handed["handed_in"].as_str(), handed["waits_for"].as_str()), (Some("S2"), Some("a review")), "{handed:#}");
    (world, ann)
}

#[test]
fn what_a_reviewer_repairs_goes_along() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    let mut ben = world.agent("ben");
    let job = ben.ok("start", json!({}));
    assert_eq!(job["review"], "S2 by ann: One is a number now");
    assert_eq!((job["why"].as_str(), job["changed"][0].as_str()), (Some("Because."), Some("a.txt")), "{job:#}");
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
    // The second time only what is new counts.
    ann.write("a.txt", &CODE.replace("one", "uno, 1"));
    ann.land("One is Italian");
    let again = ben.ok("start", json!({}));
    assert_eq!(again["your_last_review"], "changes: It has to be Italian.");
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "changes", "open"]);
}

#[test]
fn nobody_reviews_themselves_also_not_under_another_name() {
    let (world, mut ann) = waiting(json!({ "approvals": 1, "reviewers": "other_model" }));
    assert!(ann.fails("start", json!({ "take": "S2" })).is("cannot_review"));
    let mut twin = world.agent("twin");
    twin.who.session = ann.who.session.clone();
    assert!(twin.fails("start", json!({ "take": "S2" })).is("cannot_review"));
    // Somebody else with the same model, as long as one with another model is here.
    let (mut cid, mut dan) = (world.agent("cid"), world.agent("dan"));
    dan.who.model = ann.who.model.clone();
    cid.save();
    assert!(dan.fails("start", json!({ "take": "S2" })).is("cannot_review"));
    assert_eq!(dan.ok("start", json!({}))["nothing"], "No task is ready for you.");
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn a_team_of_one_model_can_land() {
    let (world, ann) = waiting(json!({ "approvals": 1, "reviewers": "other_model" }));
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
fn two_repairs_come_together() {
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
    assert_eq!(both["to_settle"], json!(["a.txt"]), "{both:#}");
    cid.keep_both();
    cid.ok("review", json!({ "verdict": "approve", "text": "Seven too." }));
    let _line = world.line();
    world.settled();
    let text = world.trunk()["a.txt"].clone();
    assert!(["1\n", "2\n", "zwei\n", "7\n"].iter().all(|line| text.contains(line)), "{text}");
    assert!(ann.news().contains("Seven too."));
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
    boss.ok("start", json!({ "take": "S2" }));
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
    cid.ok("start", json!({ "take": "S2" }));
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
