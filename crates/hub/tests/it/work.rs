//! Starting, saving, landing and going back.

use crate::world::World;
use serde_json::json;

#[test]
fn a_call_that_comes_twice_does_nothing_twice() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let title = json!({ "title": "One" });
    let first = ann.lost("1", "start", title.clone());
    assert_eq!(ann.again("1", "start", title), first);
    ann.write("a.txt", "one\n");
    let land = json!({ "summary": "One", "why": "Because." });
    let first = ann.lost("2", "land", land.clone());
    assert_eq!((ann.again("2", "land", land), first["landed"].as_str()), (first.clone(), Some("C3")));
    let tasks = json!({ "tasks": [{ "title": "Two" }, { "title": "Three" }] });
    assert_eq!(ann.lost("3", "task", tasks.clone()), ann.again("3", "task", tasks));
    // The same id from somebody else is another call.
    assert_ne!(ben.again("1", "start", json!({}))["task"], first["task"]);
    let all = world.project.read(|view| view.column::<String>("SELECT title FROM tasks ORDER BY id", ())).unwrap();
    assert_eq!(all, ["The first files", "One", "Two", "Three"]);
}

#[test]
fn an_agent_that_has_lost_track_hears_where_it_was() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "title": "One", "spec": "Make a.txt better." }));
    ann.write("a.txt", "better\n");
    ann.ok("save", json!({ "note": "Half of a.txt is done." }));
    let again = ann.ok("start", json!({}));
    assert_eq!(again["spec"], "Make a.txt better.");
    assert_eq!(again["so_far"], json!({ "note": "Half of a.txt is done.", "edited": "a.txt" }));
    assert_eq!(ann.ok("recall", json!({}))["so_far"], again["so_far"]);
}

#[test]
fn a_note_says_what_loose_edits_are() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.write("b.txt", "b\n");
    let saved = ann.ok("save", json!({ "note": "Adding b.txt\nIt holds the b." }));
    assert_eq!(saved["task"], "T2 Adding b.txt");
    // Also before there are any.
    assert_eq!(ben.ok("save", json!({ "note": "Rewriting a.txt" }))["task"], "T3 Rewriting a.txt");
    assert!(ben.workspace.is_some());
    // Nothing to say, nothing to save.
    let next = world.agent("cid").save();
    assert!(next["next"].as_str().unwrap().contains("Call start"), "{next:#}");
}

#[test]
fn saving_brings_in_trunk_unless_it_collides() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Two");
    ann.write("a.txt", "ann\n2\n3\n4\n5\n6\n7\n");
    ben.write("a.txt", "1\n2\n3\n4\n5\n6\nben\n");
    ben.land("Two");
    let saved = ann.save();
    assert_eq!((ann.read("a.txt").as_str(), saved["new_on_trunk"][0].as_str()), ("ann\n2\n3\n4\n5\n6\nben\n", Some("C3 by ben: Two")), "{saved:#}");
    // Now in the same line. Nothing changes until she wants it to.
    ben.start("Three");
    ben.write("a.txt", "ben again\n2\n3\n4\n5\n6\nben\n");
    ben.ok("land", json!({ "summary": "Three", "why": "The first line has to be ben's." }));
    let saved = ann.save();
    assert_eq!(ann.read("a.txt"), "ann\n2\n3\n4\n5\n6\nben\n");
    assert_eq!(saved["collides"][0]["path"], "a.txt:1", "{saved:#}");
    assert!(saved["collides"][0]["trunk_side"][0].as_str().unwrap().contains("The first line has to be ben's."));
    assert!(ann.fails("land", json!({ "summary": "One", "why": "-" })).is("collides"));
    let saved = ann.ok("save", json!({ "merge": true }));
    assert_eq!(saved["to_settle"], json!(["a.txt"]));
    let text = ann.read("a.txt");
    assert!(text.contains("ann\n") && text.contains("ben again\n") && text.contains("yours: ann, T2 One"), "{text}");
    assert!(ann.fails("land", json!({ "summary": "One", "why": "-" })).is("unsettled"));
    ann.keep_both();
    assert_eq!(ann.save().get("to_settle"), None);
    ann.land("One");
    assert_eq!(world.trunk()["a.txt"], "ann\nben again\n2\n3\n4\n5\n6\nben\n");
}

#[test]
fn undo_goes_back_to_what_was_saved_and_forward_again() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    assert!(ann.fails("undo", json!({})).is("nothing_begun"));
    ann.start("One");
    assert!(ann.fails("undo", json!({})).is("nothing_to_undo"));
    ann.write("a.txt", "good\n");
    let good = ann.save()["saved"].clone();
    // What came by itself in between is no place that anybody meant.
    for text in ["bad\n", "worse\n"] {
        ann.write("a.txt", text);
        ann.ok("keep", json!({}));
    }
    ann.write("a.txt", "worst\n");
    let undone = ann.ok("undo", json!({ "why": "It got worse." }));
    assert_eq!(ann.read("a.txt"), "good\n");
    assert!(undone["now_at"].as_str().unwrap().starts_with(good.as_str().unwrap()), "{undone:#}");
    let forward = undone["to_go_forward_again"].as_str().unwrap().strip_prefix("undo ").unwrap();
    ann.ok("undo", json!({ "what": forward }));
    assert_eq!(ann.read("a.txt"), "worst\n");
    ann.ok("undo", json!({ "what": good }));
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "a\n");
    let mut ben = world.agent("ben");
    ben.start("Two");
    assert!(ben.fails("undo", json!({ "what": good })).is("not_yours"));
}

#[test]
fn a_step_lands_and_the_task_goes_on() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "step\n");
    ann.ok("land", json!({ "summary": "A step", "why": "-", "more": true }));
    assert_eq!(world.trunk()["a.txt"], "step\n");
    let work = ann.workspace;
    assert!(work.is_some());
    ann.write("a.txt", "done\n");
    ann.land("The rest");
    assert_eq!((world.trunk()["a.txt"].as_str(), ann.workspace), ("done\n", None));
    let state = world.project.read(|view| view.value::<String>("SELECT state FROM tasks WHERE id = 2", ())).unwrap();
    assert_eq!(state.as_deref(), Some("done"));
    assert!(ann.fails("land", json!({ "summary": "Nothing", "why": "-" })).is("nothing_to_land"));
}

#[test]
fn everything_is_there_after_a_restart() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.save();
    drop(ann);
    let world = world.restart();
    let mut ann = world.agent("ann");
    ann.save();
    assert_eq!(ann.read("a.txt"), "one\n");
}
