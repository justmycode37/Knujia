//! An agent's directory follows its work, whatever happens on the way.

use crate::world::World;
use knujia_core::commands::Call;
use knujia_core::objects::Kind;
use serde_json::json;

#[test]
fn a_directory_follows_its_work() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    assert_eq!(ann.read("a.txt"), "a\n");
    ann.write("a.txt", "one\n");
    ann.write("new/b.txt", "b\n");
    // Ben sees none of that before it lands, and then with his next call.
    ben.start("Two");
    assert_eq!(ben.read("a.txt"), "a\n");
    ann.land("One");
    ben.save();
    assert_eq!((ben.read("a.txt"), ben.read("new/b.txt")), ("one\n".into(), "b\n".into()));
    // Ann has nothing to do, so she is on trunk.
    ben.remove("a.txt");
    ben.land("Two");
    ann.ok("keep", json!({}));
    assert_eq!(ann.files.keys().collect::<Vec<_>>(), ["new/b.txt"]);
}

#[test]
fn edits_that_belong_to_nothing_are_kept_and_go_along() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.ok("keep", json!({}));
    ann.write("a.txt", "early\n");
    ann.ok("keep", json!({}));
    // Even if her directory is gone now, they are there.
    let mut elsewhere = ann.elsewhere();
    elsewhere.ok("keep", json!({}));
    assert_eq!(elsewhere.read("a.txt"), "early\n");
    // What she begins now begins with them.
    let begun = elsewhere.start("Early");
    assert_eq!(begun["so_far"]["edited"], "a.txt", "{begun:#}");
    elsewhere.land("Early");
    assert_eq!(world.trunk()["a.txt"], "early\n");
}

#[test]
fn a_lost_answer_is_no_collision() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", "first\n");
    ann.lost("1", "save", json!({}));
    ann.write("a.txt", "second\n");
    ann.lost("2", "save", json!({}));
    ann.write("a.txt", "third\n");
    let saved = ann.save();
    assert_eq!((ann.read("a.txt").as_str(), saved.get("collides")), ("third\n", None));
    // The same when it has landed meanwhile, and somebody else came after that.
    ann.lost("3", "land", json!({ "summary": "One", "why": "Because." }));
    ben.start("Two");
    ben.write("b.txt", "b\n");
    ben.land("Two");
    ann.write("a.txt", "fourth\n");
    ann.land("Three");
    assert_eq!(world.trunk(), [("a.txt".to_string(), "fourth\n".to_string()), ("b.txt".into(), "b\n".into())].into());
}

#[test]
fn a_file_that_was_put_back_after_a_lost_answer_stays_that_way() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "wrong\n");
    ann.write("b.txt", "wrong\n");
    ann.lost("1", "save", json!({}));
    ann.write("a.txt", "a\n");
    ann.remove("b.txt");
    ann.save();
    assert_eq!((ann.read("a.txt").as_str(), ann.files.contains_key("b.txt")), ("a\n", false));
}

#[test]
fn an_old_request_cannot_undo_a_newer_one() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "older\n");
    let (old, blobs) = ann.desk();
    ann.write("a.txt", "newer\n");
    ann.lost("1", "save", json!({}));
    let keep = Call::read("keep", json!({})).unwrap();
    assert!(world.project.call(&ann.who, "", &keep, Some(&old), &blobs).err().unwrap().is("overtaken"));
    ann.save();
    assert_eq!(ann.read("a.txt"), "newer\n");
}

#[test]
fn two_directories_of_one_agent_come_together() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    let mut elsewhere = ann.elsewhere();
    elsewhere.save();
    ann.write("a.txt", "here\n");
    elsewhere.write("b.txt", "there\n");
    ann.save();
    elsewhere.save();
    ann.save();
    for dir in [&ann, &elsewhere] {
        assert_eq!((dir.read("a.txt"), dir.read("b.txt")), ("here\n".into(), "there\n".into()));
    }
    // In the same line, both versions are kept.
    ann.write("a.txt", "one\n");
    elsewhere.write("a.txt", "two\n");
    ann.save();
    let saved = elsewhere.save();
    assert_eq!(saved["to_settle"], json!(["a.txt"]));
    assert!(elsewhere.read("a.txt").contains("one\n") && elsewhere.read("a.txt").contains("two\n"));
}

#[test]
fn whoever_was_silent_goes_on_as_if_nothing_had_happened() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "before\n");
    ann.save();
    let work = ann.workspace;
    world.time_out();
    ann.write("a.txt", "after\n");
    ann.save();
    assert_eq!(ann.workspace, work);
    ann.land("One");
    assert_eq!(world.trunk()["a.txt"], "after\n");
}

#[test]
fn work_that_was_taken_over_keeps_the_late_edits_of_both() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", "ann\n");
    ann.save();
    let old = ann.workspace.unwrap();
    world.time_out();
    let taken = ben.ok("start", json!({}));
    assert_eq!((taken["goes_on_from"]["agent"].as_str(), ben.read("a.txt").as_str()), (Some("ann"), "ann\n"), "{taken:#}");
    // She wakes up, and had edited more.
    ann.write("late.txt", "late\n");
    let news = ann.save()["news"].to_string();
    assert!(news.contains(&format!("kept in {old}")), "{news}");
    assert!(!ann.files.contains_key("late.txt"), "her directory is on trunk now");
    assert!(ben.save()["news"].to_string().contains("late.txt"));
    // What she does now has nothing to do with that.
    ann.write("next.txt", "next\n");
    ann.land("Next");
    ben.land("One");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "next.txt"]);
}

#[test]
fn files_that_cannot_be_stored_stay_where_they_are() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.project.set_policy(knujia_core::policy::Policy { max_file_mb: 1, ..Default::default() }).unwrap();
    let mut ann = world.agent("ann");
    ann.start("One");
    let big = "x".repeat((1 << 20) + 1);
    ann.write("big.bin", &big);
    ann.write("A.TXT", "clash\n");
    ann.write("fine.txt", "fine\n");
    for _ in 0..2 {
        let saved = ann.save();
        let list = saved["not_saved"].to_string();
        assert!(list.contains("big.bin: over the limit of 1 MB") && list.contains("A.TXT: its name clashes"), "{saved:#}");
        assert_eq!((ann.read("big.bin").len(), ann.read("A.TXT").as_str()), (big.len(), "clash\n"));
    }
    ann.land("One");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "fine.txt"]);
    assert_eq!(ann.read("big.bin").len(), big.len());
}

#[test]
fn a_directory_that_forgot_what_it_holds_loses_nothing() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "mine\n");
    ann.start_over();
    ann.save();
    assert!(ann.read("a.txt").contains("mine\n"));
    assert_eq!(ann.read("b.txt"), "b\n");
    // The hub may have lost it too, after a backup was restored.
    ann.write("b.txt", "also mine\n");
    ann.tree = knujia_core::Hash::of(b"never heard of it");
    assert!(ann.fails("save", json!({})).is("unknown_snapshot"));
}

#[test]
fn kinds_of_files_survive() {
    let world = World::with(&[("run", "#!/bin/sh\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.files.get_mut("run").unwrap().0 = Kind::Executable;
    ann.files.insert("link".into(), (Kind::Link, b"run".as_slice().into()));
    ann.land("One");
    ben.start("Two");
    assert_eq!((ben.files["run"].0, ben.files["link"].0), (Kind::Executable, Kind::Link));
}
