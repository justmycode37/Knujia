//! An agent's directory follows its work, whatever happens on the way.

use super::world::{Agent, World};
use knujia_core::commands::Call;
use knujia_core::ids::TaskId;
use knujia_core::objects::Kind;
use knujia_core::sealed::Keys;
use knujia_hub::rows::TaskState;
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
fn an_old_request_cannot_bring_back_what_was_taken_out() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("secret.txt", "oops\n");
    let (old, blobs) = ann.desk();
    ann.remove("secret.txt");
    ann.lost("1", "save", json!({}));
    let keep = Call::read("keep", json!({})).unwrap();
    assert!(world.project.call(&ann.who, "", &keep, Some(&old), &blobs).err().unwrap().is("overtaken"));
    ann.save();
    assert!(!ann.files.contains_key("secret.txt"));
}

/// Our client seals them first, so this one isn't ours. What lands would take the place of the person's
/// own file.
#[test]
fn the_hub_takes_no_secret_that_the_project_does_not_have() {
    let key = "-----BEGIN PRIVATE KEY-----\nx\n";
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    let secrets = [(".env", "A=1"), ("web/.ENV.local", "A=1"), ("tls/a.pem", key), ("signing.p8", key), (".env.key", "x"), (".env~", "x"), ("prod.env", "x"), ("id_ed25519", "x"), (".env/x", "x")];
    for (path, text) in secrets {
        ann.write(path, text);
        let reply = ann.ok("save", json!({}));
        assert!(reply["not_saved"].to_string().contains(&format!("{path}: has secrets in it")), "{path}: {reply}");
        ann.remove(path);
    }
    ann.write("tls/ca.pem", "-----BEGIN CERTIFICATE-----\n");
    ann.write(".env.example", "A=\n");
    ann.write(".env", "A=1");
    ann.land("Some of it");
    let names: Vec<String> = world.trunk().into_keys().collect();
    assert_eq!(names, [".env.example", "a.txt", "tls/ca.pem"]);
}

#[test]
fn the_hub_takes_a_secret_only_if_nobody_can_read_it() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    let seal = |is_env, plain: &str, before: &[u8]| Keys::new(&[[1; 32]]).seal(is_env, plain.as_bytes(), before).unwrap();
    let mixed = seal(true, "PORT=1\n# public: PORT=1\nKEY=hunter2\n", b"");
    for (path, kind, data, is_taken) in [
        ("b.pem", Kind::Sealed, b"-----BEGIN PRIVATE KEY-----\n".to_vec(), false), ("b.pem", Kind::Sealed, seal(false, "x", b""), true),
        (".env", Kind::Sealed, b"PORT=1\nKEY=hunter2\n".to_vec(), false), (".env", Kind::Sealed, mixed, true), (".env", Kind::File, b"PORT=1\nKEY=hunter2\n".to_vec(), false),
    ] {
        let was = ann.files.insert(path.into(), (kind, data.into()));
        let reply = ann.ok("save", json!({}));
        assert_eq!(!reply["not_saved"].to_string().contains(path), is_taken, "{path}: {reply}");
        if !is_taken {
            ann.files.remove(path);
            ann.files.extend(was.map(|was| (path.into(), was)));
        }
    }
    ann.land("Two secrets");
    let trunk = format!("{:?}", world.trunk());
    assert!(trunk.contains("PORT=1") && trunk.contains("KEY=sealed:") && !trunk.contains("hunter2"), "{trunk}");
}

#[test]
fn nobody_writes_a_key_into_a_file_that_was_there() {
    let key = "-----BEGIN PRIVATE KEY-----\nx\n";
    // As it comes in from Git.
    let (from, world) = (tempfile::tempdir().unwrap(), World::new());
    for (path, text) in [("key.pem", ""), ("id_rsa", ""), (".env", ""), ("deploy", "to do\n"), ("test.pem", key), ("open.env", "A=1\n")] {
        std::fs::write(from.path().join(path), text).unwrap();
    }
    super::mirror::repository(from.path());
    world.person("kim").ok("import", super::mirror::came(from.path()));
    let mut ann = world.agent("ann");
    ann.start("One");
    for (path, text) in [("key.pem", key), ("id_rsa", "x"), (".env", "A=1"), ("deploy", key)] {
        let was = ann.read(path);
        ann.write(path, text);
        let reply = ann.ok("save", json!({}));
        assert!(reply["not_saved"].to_string().contains(&format!("{path}: has secrets in it")), "{path}: {reply}");
        ann.write(path, &was);
    }
    // These were in the open all along.
    ann.write("test.pem", &format!("{key}y\n"));
    ann.write("open.env", "A=2\n");
    assert!(ann.ok("save", json!({}))["not_saved"].is_null());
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
fn another_directory_finds_what_is_left_after_landing() {
    let world = World::with(&[("a.txt", "")]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    ann.write("a.txt", "1\n2\n");
    ann.save();
    let mut elsewhere = ann.elsewhere();
    elsewhere.save();
    elsewhere.write("a.txt", "1\n2\n3\n");
    let line = world.line();
    world.settled();
    drop(line);
    // What is left is handed in, so it is no longer something that takes any edits.
    ann.land("Two");
    let saved = elsewhere.save();
    assert_eq!((elsewhere.read("a.txt").as_str(), &saved["to_settle"]), ("1\n2\n3\n", &json!(null)), "{saved:#}");
    assert_eq!(world.count("SELECT count(*) FROM workspaces WHERE state = 'active'"), 1);
}

#[test]
fn another_directory_finds_the_work_that_its_loose_edits_went_to() {
    let world = World::with(&[("a.txt", "")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.start("Two");
    ann.ok("task", json!({ "task": "T3", "state": "done", "note": "Nothing to do." }));
    ann.write("b.txt", "loose\n");
    ann.save();
    let mut elsewhere = ann.elsewhere();
    elsewhere.save();
    elsewhere.write("b.txt", "loose\nmore\n");
    ann.start("One");
    let saved = elsewhere.save();
    assert_eq!((elsewhere.read("a.txt").as_str(), elsewhere.read("b.txt").as_str()), ("1\n", "loose\nmore\n"), "{saved:#}");
    assert_eq!(world.count("SELECT count(*) FROM workspaces WHERE state = 'active'"), 1);
}

#[test]
fn a_file_deleted_here_and_edited_there_is_something_to_settle() {
    let world = World::with(&[("a.txt", "old\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    let mut elsewhere = ann.elsewhere();
    elsewhere.save();
    ann.write("a.txt", "new\n");
    ann.save();
    elsewhere.remove("a.txt");
    let saved = elsewhere.save();
    assert!(saved["to_settle"][0].as_str().is_some_and(|open| open.starts_with("a.txt: ")), "{saved:#}");
    assert_eq!(elsewhere.read("a.txt"), "new\n");
    // Nothing in the file shows it, so she hears it before it can land.
    let back = elsewhere.land("One");
    assert!(back["not_landed"].as_str().is_some_and(|why| why.contains("not decided")) && back["to_settle"][0] == "a.txt", "{back:#}");
    // Whatever she does with it now is her decision.
    elsewhere.remove("a.txt");
    assert_eq!(elsewhere.save().get("to_settle"), None);
    elsewhere.land("One");
    assert!(world.trunk().is_empty());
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
fn a_directory_stays_as_it_is_until_its_agent_does_something() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let state = || world.project.read(|view| view.task(TaskId(2))).unwrap().state;
    ann.start("One");
    ann.write("a.txt", "ann\n");
    ann.keep();
    ben.start("Two");
    ben.write("b.txt", "ben\n");
    ben.land("Two");
    world.time_out();
    // Something may still run in there, so nothing is pulled away from under it. But nobody is there.
    ann.keep();
    assert_eq!((ann.read("b.txt").as_str(), state()), ("b\n", TaskState::Open));
    // Whoever edits something is there.
    ann.write("a.txt", "ann again\n");
    ann.keep();
    assert_eq!((ann.read("b.txt").as_str(), state()), ("b\n", TaskState::Taken));
    ann.save();
    assert_eq!(ann.read("b.txt"), "ben\n");
    ann.land("One");
    assert_eq!(world.trunk()["a.txt"], "ann again\n");
}

#[test]
fn work_that_comes_back_stays_apart_from_edits_that_belong_to_nothing() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.save();
    let mut elsewhere = ann.elsewhere();
    world.time_out();
    elsewhere.write("loose.txt", "loose\n");
    elsewhere.save();
    ann.write("a.txt", "one and more\n");
    let news = ann.save()["news"].to_string();
    assert!(news.contains("loose.txt") && news.contains("waits in W"), "{news}");
    // Her last edits there come too late to go anywhere else.
    elsewhere.write("loose.txt", "loose and more\n");
    elsewhere.save();
    assert_eq!((elsewhere.read("a.txt").as_str(), elsewhere.files.contains_key("loose.txt")), ("one and more\n", false));
    ann.land("One");
    assert_eq!(world.trunk(), [("a.txt".into(), "one and more\n".into())].into());
    assert_eq!(ann.ok("start", json!({}))["edits"], json!(["loose.txt"]));
    ann.land("The loose one");
    assert_eq!(world.trunk()["loose.txt"], "loose and more\n");
}

#[test]
fn nobody_can_speak_for_the_directory_of_another() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Two");
    ann.write("a.txt", "one\n");
    ann.lost("1", "save", json!({}));
    (ben.stamp, ben.turn) = (ann.stamp, ann.turn + 10);
    ben.write("b.txt", "two\n");
    ben.lost("2", "save", json!({}));
    ann.write("a.txt", "one and more\n");
    ann.save();
    assert_eq!((ann.read("a.txt").as_str(), ann.files.len()), ("one and more\n", 1));
}

#[test]
fn edits_for_something_that_is_over_do_not_land_with_the_next() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    let mut elsewhere = ann.elsewhere();
    elsewhere.save();
    ann.write("a.txt", "one\n");
    ann.land("One");
    ann.start("Two");
    elsewhere.write("stray.txt", "stray\n");
    let news = elsewhere.save()["news"].to_string();
    assert!(news.contains("don't belong to what you are on"), "{news}");
    assert!(!elsewhere.files.contains_key("stray.txt"));
    ann.write("a.txt", "two\n");
    ann.land("Two");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt"]);
    // She gets them back when she is done.
    assert_eq!(ann.ok("start", json!({}))["edits"], json!(["stray.txt"]));
    ann.land("The stray one");
    assert_eq!(world.trunk()["stray.txt"], "stray\n");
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
fn whoever_comes_back_goes_on_from_the_last_one_who_had_the_task() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", "ann\n");
    ann.save();
    world.time_out();
    ben.ok("start", json!({ "what": "T2" }));
    ben.write("a.txt", "ben\n");
    ben.ok("task", json!({ "task": "T2", "state": "open", "note": "That is as far as I get." }));
    let begun = ann.ok("start", json!({}));
    assert_eq!((begun["goes_on_from"]["agent"].as_str(), ann.read("a.txt").as_str()), (Some("ben"), "ben\n"), "{begun:#}");
}

#[test]
fn files_that_cannot_be_stored_stay_where_they_are() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("A.TXT", "clash\n");
    ann.write("fine.txt", "fine\n");
    let deep = "d/".repeat(101) + "deep.txt";
    ann.write(&deep, "deep\n");
    for _ in 0..2 {
        let saved = ann.save();
        let list = saved["not_saved"].to_string();
        for why in ["A.TXT: its name clashes", "deep.txt: its name lies in more than 100 directories"] {
            assert!(list.contains(why), "{saved:#}");
        }
        assert_eq!(ann.read("A.TXT"), "clash\n");
    }
    ann.land("One");
    assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt", "fine.txt"]);
    assert_eq!(ann.read("A.TXT"), "clash\n");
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

#[test]
fn whoever_gets_another_lock_file_hears_what_to_run() {
    let world = World::with(&[("web/package-lock.json", "{}\n"), ("Cargo.lock", "1\n"), ("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let mut kim = world.agent("kim");
    kim.save();
    ben.start("Two");
    let begun = ann.start("One");
    assert!(!begun.to_string().contains("npm"), "a new directory has nothing installed yet: {begun:#}");
    ann.write("web/package-lock.json", "{\"zod\": 1}\n");
    ann.write("Cargo.lock", "2\n");
    let landed = ann.land("Zod");
    assert!(!landed.to_string().contains("npm") && !ann.news().contains("npm"), "{landed:#}");
    // Kim does nothing, so a keeper brings the files before anything is said.
    kim.ok("keep", json!({}));
    assert_eq!(kim.read("Cargo.lock"), "2\n");
    for agent in [&mut ben, &mut kim] {
        let news = agent.news();
        assert!(news.contains(" by ann brings another web/package-lock.json: run npm install in web before"), "{news}");
        assert!(!news.contains("Cargo"), "{news}");
        assert!(!agent.news().contains("npm"));
    }
}

#[test]
fn a_new_directory_full_of_files_is_said_once() {
    let many: Vec<_> = (0..200).map(|n| (format!("lib/{n}.txt"), format!("{n}\n"))).collect();
    let files: Vec<_> = many.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let world = World::with(&files);
    let mut ann = world.agent("ann");
    ann.start("One");
    // Only moved.
    for (path, text) in &many {
        ann.remove(path);
        ann.write(&path.replace("lib/", "src/lib/"), text);
    }
    assert!(!ann.save().to_string().contains(" is new in your directory"));
    // A program makes them one after the other, while a keeper looks.
    let made = |ann: &mut Agent, all: std::ops::Range<u32>| all.for_each(|n| ann.write(&format!("web/out/{n}.js"), &format!("made {n}\n")));
    made(&mut ann, 0..199);
    ann.keep();
    assert!(!ann.news().contains(" is new in your directory"));
    made(&mut ann, 199..300);
    ann.keep();
    let news = ann.news();
    assert!(news.contains("web/ is new in your directory, and its 300 files (1 MB)"), "{news}");
    made(&mut ann, 300..400);
    assert!(!ann.save().to_string().contains(" is new in your directory"));
}

/// What was taken out again there was looked for in what its agent was on by then, and landed.
#[test]
fn a_directory_takes_its_edits_back_where_it_has_brought_them() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    let mut there = ann.elsewhere();
    ann.start("One");
    there.write("secret.txt", "key\n");
    there.lost("1", "keep", json!({}));
    ann.start("Two");
    there.remove("secret.txt");
    there.ok("keep", json!({}));
    let begun = ann.start("T2");
    assert!(!ann.files.contains_key("secret.txt"), "{begun:#}");
}
