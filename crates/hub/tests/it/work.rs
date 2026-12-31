//! Starting, saving, landing and going back.

use super::world::World;
use knujia_core::ids::TaskId;
use knujia_hub::rows::TaskState;
use serde_json::json;

#[test]
fn a_call_that_comes_twice_does_nothing_twice() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let what = json!({ "what": "One" });
    let first = ann.lost("1", "start", what.clone());
    assert_eq!(ann.again("1", "start", what), first);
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
    ann.ok("start", json!({ "what": "Make a.txt better" }));
    ann.write("a.txt", "better\n");
    ann.ok("save", json!({ "note": "Half of a.txt is done." }));
    let again = ann.ok("start", json!({}));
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
    assert_eq!(world.agent("cid").ok("save", json!({ "note": "\n  \n Removing c.txt \nIt is empty." }))["task"], "T4 Removing c.txt");
    // Nothing to say, nothing to save.
    let next = world.agent("dan").ok("save", json!({ "note": " \n" }));
    assert!(next["next"].as_str().unwrap().contains("Call start"), "{next:#}");
}

#[test]
fn what_an_agent_wants_with_a_task_is_about_its_own() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    assert!(ann.fails("task", json!({ "state": "open" })).is("bad_input"));
    ann.start("Look into a.txt");
    ann.ok("task", json!({ "state": "done", "note": "It is fine." }));
    let done = world.project.read(|view| view.task(TaskId(2))).unwrap();
    assert_eq!((done.state, done.result.as_str()), (TaskState::Done, "It is fine."));
}

#[test]
fn saving_brings_in_trunk_also_where_it_collides() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n6\n7\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Two");
    ann.write("a.txt", "ann\n2\n3\n4\n5\n6\n7\n");
    ben.write("a.txt", "1\n2\n3\n4\n5\n6\nben\n");
    ben.land("Two");
    let saved = ann.save();
    assert_eq!((ann.read("a.txt").as_str(), &saved["new_on_trunk"]), ("ann\n2\n3\n4\n5\n6\nben\n", &json!("C3")), "{saved:#}");
    // Now in the same line.
    ben.start("Three");
    ben.write("a.txt", "ben again\n2\n3\n4\n5\n6\nben\n");
    ben.ok("land", json!({ "summary": "Three", "why": "The first line has to be ben's." }));
    let saved = ann.save();
    assert_eq!((&saved["to_settle"], &saved["collides"][0]["path"]), (&json!(["a.txt"]), &json!("a.txt:1")), "{saved:#}");
    assert!(saved["collides"][0]["trunk_side"][0].as_str().unwrap().contains("The first line has to be ben's."));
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
    // Whoever wants something gone that has landed hears how.
    let nothing = ann.fails("undo", json!({}));
    assert!(nothing.is("nothing_to_undo") && nothing.next[0].contains("undo <change> --why"), "{nothing:?}");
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
fn what_others_land_meanwhile_is_nobodys_own_edit() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    let mut team = ["a", "b", "c"].map(|name| world.agent(name));
    for who in &mut team {
        let file = format!("{}.txt", who.who.name);
        who.start(&file);
        who.write(&file, "new\n");
        who.save();
    }
    for who in &mut team {
        who.land("Step");
        // It goes on where it is, and hears only later what the others have landed.
        who.write(&format!("{}.txt", who.who.name), "newer\n");
    }
    for who in &mut team {
        who.save();
        let edits = who.ok("start", json!({}))["edits"].clone();
        assert_eq!(edits, json!([format!("{}.txt", who.who.name)]));
    }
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

#[test]
fn edits_without_a_task_have_a_beginning_to_go_back_to() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.write("a.txt", "early\n");
    ann.save();
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), "a\n");
}

#[test]
fn edits_without_a_task_never_finish_what_somebody_else_is_on() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Work");
    ann.write("a.txt", "a\n");
    ann.save();
    ben.write("b.txt", "b\n");
    ben.land("Work");
    assert_eq!(ann.ok("start", json!({}))["task"], "T1 Work");
    ann.land("Work");
    assert_eq!(world.trunk().len(), 2);
}

#[test]
fn a_file_with_both_versions_in_it_does_not_land_under_another_name() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Two");
    ann.write("a.txt", "ann\n");
    ann.land("One");
    ben.write("a.txt", "ben\n");
    ben.ok("save", json!({}));
    let both = ben.files.remove("a.txt").unwrap();
    ben.files.insert("b.txt".into(), both);
    assert!(ben.fails("land", json!({ "summary": "Two", "why": "-" })).is("unsettled"));
    ben.write("b.txt", "ann and ben\n");
    ben.land("Two");
    assert_eq!(world.trunk(), [("b.txt".to_string(), "ann and ben\n".to_string())].into());
}

#[test]
fn undo_of_a_path_leaves_the_rest_alone() {
    let world = World::with(&[("a.txt", "a\n"), ("src/b.txt", "b\n"), ("src/c.txt", "c\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    for (path, text) in [("a.txt", "mine\n"), ("src/b.txt", "mine\n"), ("src/new.txt", "new\n")] {
        ann.write(path, text);
    }
    ann.remove("src/c.txt");
    // As agents write it: the whole path, with their directory in front.
    let undone = ann.ok("undo", json!({ "what": "/home/p/.knujia/agents/ann/src/" }));
    assert_eq!(undone["changed"], "src/b.txt, src/c.txt, src/new.txt");
    assert_eq!((ann.read("a.txt").as_str(), ann.read("src/b.txt").as_str(), ann.files.len()), ("mine\n", "b\n", 3));
    let back = undone["to_go_back"].as_str().unwrap().strip_prefix("undo ").unwrap();
    ann.ok("undo", json!({ "what": back }));
    assert_eq!((ann.read("src/new.txt").as_str(), ann.files.contains_key("src/c.txt")), ("new\n", false));
    ann.ok("undo", json!({ "what": "." }));
    assert_eq!(ann.read("a.txt"), "a\n");
    let nothing = ann.fails("undo", json!({ "what": "a.txt" }));
    assert!(nothing.is("nothing_to_undo") && nothing.next[0].contains("undo a.txt --at <change>"), "{nothing:?}");
    assert!(ann.fails("undo", json!({ "what": "b.txt" })).is("not_found"));
    assert!(ann.fails("undo", json!({ "at": "C2" })).is("bad_input"));
}

#[test]
fn undo_of_a_path_says_what_is_in_the_way_and_a_new_name_goes_with_the_old_one() {
    let world = World::with(&[("Foo", "foo\n"), ("dir/a", "a\n"), ("dir/b", "b\n"), ("Src/a", "a\n"), ("Src/b", "b\n")]);
    let before = world.trunk();
    let mut ann = world.agent("ann");
    ann.start("Other names");
    before.keys().for_each(|path| ann.remove(path));
    for path in ["foo", "dir", "src/a", "src/b"] {
        ann.write(path, "mine\n");
    }
    // One name on a Mac, so one of them can't come back beside the other.
    assert_eq!(ann.ok("undo", json!({ "what": "Foo" }))["changed"], "Foo, foo");
    // Nothing goes that nobody has named, and nothing is said to be done that isn't.
    for (path, other, both) in [("dir/a", "dir", "dir"), ("Src/a", "src/b", "Src"), ("src/a", "src/b", "Src")] {
        let error = ann.fails("undo", json!({ "what": path }));
        assert!(error.is("in_the_way") && error.message.ends_with(&format!("alone: {other} is in the way.")) && error.next == [format!("Undo both: undo {both}.")], "{error:?}");
        assert!(ann.fails("undo", json!({ "what": path, "at": "C2" })).next[0].ends_with(&format!("undo {both} --at C2.")));
    }
    ann.ok("undo", json!({ "what": "dir" }));
    ann.ok("undo", json!({ "what": "Src" }));
    assert_eq!(ann.files.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());
}

#[test]
fn only_a_whole_path_loses_the_directory_of_its_agent() {
    let world = World::with(&[("x", "1\n"), ("src/agents/ann/x", "1\n")]);
    let mut ann = world.agent("ann");
    ann.start("Two of a name");
    let whole = |path: &str| format!("/home/p/.knujia/agents/ann/{path}");
    for (named, path) in [("src/agents/ann/x".into(), "src/agents/ann/x"), (whole("src/agents/ann/x"), "src/agents/ann/x"), (whole("x"), "x")] {
        ann.write("x", "2\n");
        ann.write("src/agents/ann/x", "2\n");
        assert_eq!(ann.ok("undo", json!({ "what": named }))["changed"], path);
        assert!(ann.ok("show", json!({ "what": named }))["at"].as_str().unwrap().starts_with(path));
        ann.ok("say", json!({ "to": named, "text": "Take care." }));
        assert_eq!(world.column("SELECT target FROM messages ORDER BY id DESC LIMIT 1"), [path]);
    }
}

#[test]
fn a_path_becomes_what_it_was_or_gets_what_somebody_else_did_to_it() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.start("Two");
    ben.write("a.txt", "1\n2\n3\n4\nben\n");
    ben.write("b.txt", "ben\n");
    ben.save();
    ann.start("One");
    ann.write("a.txt", "ann\n2\n3\n4\n5\n");
    ann.land("One");
    // It has nothing to do yet, and wants a part of what ben hasn't landed: on top of trunk, not
    // instead of it, though ben began before.
    ann.ok("undo", json!({ "what": "a.txt", "at": "ben" }));
    assert_eq!((ann.read("a.txt").as_str(), ann.read("b.txt").as_str()), ("ann\n2\n3\n4\nben\n", "b\n"));
    // As it was before.
    ann.ok("undo", json!({ "what": "a.txt", "at": "C2" }));
    assert_eq!(ann.read("a.txt"), "1\n2\n3\n4\n5\n");
    assert!(ann.fails("undo", json!({ "what": "a.txt", "at": "C2" })).is("nothing_to_undo"));
    // Where both have edited the same, nothing is chosen in silence.
    ann.write("b.txt", "ann\n");
    let both = ann.ok("undo", json!({ "what": "b.txt", "at": "ben" }));
    assert_eq!(both["to_settle"], json!(["b.txt"]));
    assert!(ann.fails("land", json!({ "summary": "One", "why": "-" })).is("unsettled"));
    ann.keep_both();
    ann.land("Both");
    assert_eq!(world.trunk()["b.txt"], "ann\nben\n");
}

#[test]
fn whoever_begins_something_else_hears_where_their_edits_are() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    assert_eq!(ann.start("Two").get("put_aside"), None);
    ann.write("a.txt", "two\n");
    assert!(ann.start("Urgent")["put_aside"].as_str().unwrap().starts_with("T3 Two, with your edits."));
    assert_eq!(ann.read("a.txt"), "a\n");
    ann.write("b.txt", "b\n");
    ann.land("Urgent");
    assert_eq!(ann.ok("start", json!({}))["task"], "T3 Two");
    assert_eq!(ann.read("a.txt"), "two\n");
}

/// An agent saw its files make way for a review, took its work for lost, and did it again in there.
#[test]
fn whoever_begins_something_else_hears_that_what_they_handed_in_is_not_lost() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.land("One");
    let next = ann.start("Two");
    assert!(next["on_its_way"].as_str().is_some_and(|text| text.starts_with("S2,")), "{next:#}");
    assert_eq!(ann.read("a.txt"), "a\n");
    // It has been said, and isn't about what comes after.
    ann.write("b.txt", "b\n");
    let urgent = ann.start("Urgent");
    assert!(urgent.get("on_its_way").is_none() && urgent.get("put_aside").is_some(), "{urgent:#}");
    let refused = ann.fails("task", json!({ "task": "T3", "state": "done", "note": "Done." }));
    assert!(refused.is("not_landed") && refused.next[0].contains("start T3 brings them back"), "{refused:?}");
}

/// It left the directory without a word, and the next land said that there was nothing.
#[test]
fn what_was_edited_after_handing_in_goes_along_to_what_comes_next() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.land("One");
    ann.write("b.txt", "two\n");
    let next = ann.start("Two");
    assert_eq!((ann.read("a.txt"), ann.read("b.txt"), next.get("put_aside")), ("a\n".into(), "two\n".into(), None), "{next:#}");
    assert_eq!(ann.land("Two")["handed_in"], "S3");
    assert_eq!(world.column("SELECT count(*) || '' FROM edits GROUP BY workspace"), ["1", "1"], "each has its own");
    let _line = world.line();
    world.settled();
    assert_eq!(world.trunk(), [("a.txt", "one\n"), ("b.txt", "two\n")].map(|(path, text)| (path.into(), text.into())).into());
    assert_eq!(ann.ok("start", json!({}))["next"], super::world::DONE);
}

/// A trunk without what is in line can't say that something was taken out of that again, so nothing was left
/// of it: the secret landed, and nobody had heard a word.
#[test]
fn what_was_taken_out_after_handing_in_is_not_forgotten() {
    let world = World::with(&[("b.txt", "1\n2\n3\n")]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("secret.txt", "key\n");
    ann.write("b.txt", "1\nbad\n2\n3\n");
    ann.land("One");
    ann.remove("secret.txt");
    ann.write("b.txt", "1\n2\n3\n");
    let begun = ann.start("Two");
    let says = "T2 One, with what you edited after S2 and what only fits on top of it: b.txt, secret.txt. start T2 brings it back.";
    assert!(begun.to_string().contains(says), "{begun:#}");
    let _line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("b.txt, secret.txt"), "{news}");
    ann.ok("task", json!({ "state": "open", "note": "Later." }));
    ann.ok("start", json!({}));
    ann.land("Without the secret");
    world.settled();
    assert_eq!(world.trunk(), std::collections::BTreeMap::from([("b.txt".to_string(), "1\n2\n3\n".to_string())]));
}

#[test]
fn whoever_takes_out_all_that_is_in_line_is_never_stuck() {
    for more in [false, true] {
        let world = World::with(&[("b.txt", "b\n")]);
        world.check("true");
        let mut ann = world.agent("ann");
        ann.start("One");
        ann.write("secret.txt", "key\n");
        ann.ok("land", json!({ "summary": "One", "why": "-", "more": more }));
        ann.start("Two");
        ann.start("T2");
        ann.remove("secret.txt");
        if more {
            ann.land("Without the secret");
        } else {
            let error = ann.fails("land", json!({ "summary": "Nothing", "why": "-" }));
            assert!(error.is("nothing_to_land") && error.message.contains("All that S2 brings"), "{error:?}");
            ann.ok("undo", json!({ "what": "S2" }));
            ann.ok("task", json!({ "state": "done", "note": "Nothing is left." }));
        }
        let _line = world.line();
        world.settled();
        assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["b.txt"], "{more}");
    }
}

#[test]
fn what_stands_on_something_in_line_waits_for_it_and_everybody_is_told_where() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.land("One");
    ann.write("a.txt", "one and a half\n");
    let next = ann.start("Two");
    let says = "T2 One, with what you edited after S2 and what only fits on top of it: a.txt. start T2 brings it back.";
    assert_eq!((next["put_aside"].as_str(), ann.read("a.txt")), (Some(says), "a\n".into()));
    let error = ann.fails("land", json!({ "summary": "Two", "why": "-" }));
    assert!(error.is("nothing_to_land") && error.message.contains(says) && error.next[0].starts_with("start T2 brings"), "{error:?}");
    // Nothing else is left, so that is what comes next.
    ann.ok("task", json!({ "state": "done", "note": "Nothing to do." }));
    assert_eq!(ann.ok("start", json!({}))["not_handed_in"], "a.txt");
    assert_eq!(ann.read("a.txt"), "one and a half\n");
    let _line = world.line();
    world.settled();
    ann.land("One and a half");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "one and a half\n");
}

#[test]
fn edits_without_a_task_wait_for_the_end_of_a_review_and_are_named() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.start("Two");
    ben.write("a.txt", "theirs\n");
    ben.land("Two");
    ann.write("a.txt", "mine\n");
    assert_eq!(ann.start("S2")["put_aside"], "edits without a task: a.txt. start brings them back after this.");
    ann.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    let error = ann.fails("land", json!({ "summary": "Mine", "why": "-" }));
    assert!(error.message.contains("edits without a task: a.txt."), "{error:?}");
    ann.ok("start", json!({}));
    assert!(ann.read("a.txt").contains("mine\n"));
}
