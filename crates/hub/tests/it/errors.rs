//! An error is true in every case that leads to it, and what it says to do next works right there. So
//! whoever runs into one here does what it says.

use crate::world::World;
use serde_json::json;

#[test]
fn undo_of_everything_says_a_call_that_undo_takes() {
    let world = World::with(&[("a.txt", "one\n")]);
    let mut ann = world.agent("ann");
    ann.start("Two");
    ann.write("a.txt", "two\n");
    ann.land("Two");
    let error = ann.fails("undo", json!({ "what": "." }));
    assert!(error.next[0].contains("undo . --at <change>"), "{error:?}");
    ann.ok("undo", json!({ "what": ".", "at": "C2" }));
    assert_eq!(ann.read("a.txt"), "one\n");
}

#[test]
fn whoever_made_a_task_can_close_it_and_the_error_for_others_says_so() {
    let world = World::new();
    let [mut ann, mut ben, mut cid] = ["ann", "ben", "cid"].map(|name| world.agent(name));
    ben.ok("task", json!({ "title": "Dig" }));
    ann.ok("start", json!({ "what": "T1" }));
    let close = json!({ "task": "T1", "state": "done", "note": "It is there already." });
    let error = cid.fails("task", close.clone());
    assert!(error.message.contains("ann is on T1, so only they, whoever made it or a person"), "{error:?}");
    cid.ok("say", json!({ "to": "T1", "text": "It is there already." }));
    ben.ok("task", close);
}

#[test]
fn a_verdict_that_comes_too_late_hears_what_became_of_the_submission() {
    let world = World::with(&[("a.txt", "one\n")]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Two");
    ann.write("a.txt", "two\n");
    ann.land("Two");
    assert!(ben.ok("start", json!({}))["review"].is_string());
    ann.ok("task", json!({ "state": "cancelled", "note": "Nobody needs it." }));
    let error = ben.fails("review", json!({ "verdict": "approve", "text": "Fine." }));
    assert_eq!(error.message, "S2 is withdrawn by now, so it needs no review any more.");
    ben.ok("start", json!({}));
    // Whoever has never been on one hears just that.
    assert_eq!(world.agent("cid").fails("review", json!({ "verdict": "approve", "text": "Fine." })).message, "You are on no review.");
}

#[test]
fn a_question_of_an_agent_is_answered_and_not_started() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.save();
    let sent = ann.ok("say", json!({ "to": "ben", "text": "Which port do you use?" }))["sent"].as_str().unwrap().to_string();
    let error = ben.fails("start", json!({ "what": sent }));
    assert_eq!(error.next, [format!("Answer it: say --reply_to {sent}.")]);
    ben.ok("say", json!({ "reply_to": sent, "text": "7421." }));
    assert!(ben.fails("start", json!({ "what": sent })).message.ends_with("doesn't wait for an answer."));
}

/// The only file somebody has made can't be stored. "There are no edits to land" isn't all of it.
#[test]
fn whoever_has_nothing_to_land_hears_what_was_left_out() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("A.TXT", "clash\n");
    let error = ann.fails("land", json!({ "summary": "One", "why": "It was missing." }));
    assert!(error.is("nothing_to_land") && error.next.iter().any(|next| next.contains("A.TXT: its name clashes")), "{error:?}");
}

#[test]
fn what_is_said_to_a_place_that_is_still_to_come_goes_to_one_that_is_there() {
    let world = World::with(&[("src/a.rs", "a\n")]);
    let mut ann = world.agent("ann");
    for (wanted, there) in [("src/new/deep/b.rs", "src"), ("other/c.rs", "."), ("d.rs", ".")] {
        let error = ann.fails("say", json!({ "to": wanted, "text": "It will need the clock." }));
        assert!(error.next[0].ends_with(&format!("say --to {there}.")), "{error:?}");
        ann.ok("say", json!({ "to": there, "text": "It will need the clock." }));
    }
}
