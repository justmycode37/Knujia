//! An error is true in every case that leads to it, and what it says to do next works right there. So
//! whoever runs into one here does what it says.

use super::world::World;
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
    ben.ok("task", json!({ "tasks": [{ "title": "Dig" }] }));
    ann.ok("start", json!({ "what": "T1" }));
    let close = json!({ "task": "T1", "state": "done", "note": "It is there already." });
    let error = cid.fails("task", close.clone());
    assert!(error.message.contains("ann is on T1, so only they, whoever made it or a person"), "{error:?}");
    cid.ok("say", json!({ "to": "T1", "text": "It is there already." }));
    ben.ok("task", close);
}

#[test]
fn a_task_whose_agent_has_stopped_is_free_when_the_error_says_so() {
    let world = World::with(&[("a.txt", "one\n")]);
    let [mut ann, mut ben] = ["ann", "ben"].map(|name| world.agent(name));
    ann.start("Two");
    ann.write("a.txt", "two\n");
    ann.save();
    let error = ben.fails("task", json!({ "task": "T2", "state": "open" }));
    assert!(error.next[1].contains("after half an hour of silence T2 is free by itself, and start T2 goes on"), "{error:?}");
    world.time_out();
    ben.ok("start", json!({ "what": "T2" }));
    assert_eq!(ben.read("a.txt"), "two\n");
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
    assert_eq!(error.next, [format!("Answer it: say --to {sent}.")]);
    ben.ok("say", json!({ "to": sent, "text": "7421." }));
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
        assert!(error.next[0].ends_with(&format!("say --to \"{there}\".")), "{error:?}");
        ann.ok("say", json!({ "to": there, "text": "It will need the clock." }));
    }
}

#[test]
#[should_panic(expected = "ann is sent in a circle")]
fn advice_that_leads_back_to_its_own_error_is_found() {
    let world = World::new();
    let ann = world.agent("ann");
    ann.obey("start", &json!({ "what": "T9" }), &knujia_core::err!("not_found", "There is no T9 in this project.").next("Call start for something else. Or: start T9."));
    ann.obey("start", &json!({ "what": "T9" }), &knujia_core::err!("not_found", "There is no T9 in this project.").next("start T9 brings it."));
}

/// Every one of these is followed by what it advises (see `Agent::fails`), and is about the right thing.
#[test]
fn what_nobody_does_on_purpose_has_an_error_that_leads_on() {
    let world = World::with(&[("src/a.txt", "one\n"), ("old.png", "a")]);
    let (mut pat, mut ann, mut ben) = (world.person("pat"), world.agent("ann"), world.agent("ben"));
    ben.save();
    let wish = pat.ok("say", json!({ "text": "Parcels should go express." }))["sent"].clone();
    ann.ok("start", json!({ "what": wish }));
    ann.ok("task", json!({ "title": "Express", "asked_in": wish }));
    let said = ben.ok("say", json!({ "to": "ann", "text": "The clock is slow." }))["sent"].clone();
    ann.start("Two");
    ann.write("src/a.txt", "two\n");
    let land = |proof: &str| json!({ "summary": "Two", "why": "-", "proof": [proof] });
    let long = "It is late. ".repeat(200);
    for (command, args, about) in [
        ("task", json!({}), "a title"),
        ("task", json!({ "title": "Clock", "asked_in": said }), "leave asked_in out"),
        ("task", json!({ "task": "T2", "state": "cancelled" }), "only a person"),
        ("task", json!({ "state": "done" }), "note"),
        ("task", json!({ "state": "finished" }), "one of: open, done, cancelled"),
        ("task", json!({ "task": "S2" }), "look like T12"),
        ("say", json!({ "to": "all" }), "\"text\" is missing"),
        ("say", json!({ "to": "M1, M2", "text": "Yes." }), "one message"),
        ("say", json!({ "to": "person", "text": long }), "Nobody reads"),
        ("land", land("old.png -> 3 ms"), "same kind"),
        ("undo", json!({ "at": "C1" }), "which path"),
        ("undo", json!({ "what": "old.png", "at": "ann" }), "changed nothing"),
        ("undo", json!({ "what": "K99" }), "no K99"),
        ("undo", json!({ "what": "C1" }), "beginning"),
        ("show", json!({ "path": "nowhere" }), "nowhere"),
        ("show", json!({ "what": "?!", "path": "src" }), "?!"),
        ("review", json!({ "verdict": "approve", "text": "Fine." }), "no review"),
    ] {
        let error = ann.fails(command, args.clone());
        assert!(error.message.contains(about), "{command} {args}: {error:?}");
    }
    assert!(ann.fails("undo", json!({ "at": "C1" })).next[0].ends_with("undo . --at C1"));
}
