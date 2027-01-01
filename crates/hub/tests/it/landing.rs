//! The way to trunk: merged, checked, and told how it went.

use super::world::{ASKS, Agent, COMPUTER, World};
use knujia_core::objects::EMPTY_TREE;
use knujia_hub::project::chain;
use knujia_hub::rows::Change;
use knujia_core::Hash;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, Edits, FileRef, Kind};
use knujia_core::commands::Call;
use knujia_core::wire::Blobs;
use knujia_hub::Topic;
use serde_json::json;

const CODE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

#[test]
fn checks_run_on_the_merged_result() {
    let world = World::with(&[("lib.sh", "greet() { echo hi; }\n"), ("main", ". ./lib.sh\ngreet\n")]);
    world.check("sh -e main && ([ ! -f extra.sh ] || sh -e extra.sh)");
    let _line = world.line();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Rename greet");
    ben.start("Greet more");
    ann.write("lib.sh", "welcome() { echo hi; }\n");
    ann.write("main", ". ./lib.sh\nwelcome\n");
    ben.write("extra.sh", ". ./lib.sh\ngreet\n");
    let handed = ann.land("Rename greet to welcome");
    assert_eq!(handed, json!({ "handed_in": "S2" }));
    world.settled();
    ben.land("Greet more");
    world.settled();
    let news = ben.news();
    assert!(news.contains("S3 \"Greet more\" didn't land. It fails the check \"test\""), "{news}");
    assert!(news.contains("not found") && news.contains("C3 by ann: Rename greet to welcome"), "{news}");
    assert!(!world.trunk().contains_key("extra.sh"));
    ben.write("extra.sh", ". ./lib.sh\nwelcome\n");
    ben.land("Greet more");
    world.settled();
    assert!(world.trunk().contains_key("extra.sh"));
    assert!(ann.news().contains("S2 landed as C3: Rename greet to welcome."));
}

#[test]
fn a_key_that_opens_something_never_lands() {
    let world = World::with(&[("shop.js", "\n")]);
    let mut ann = world.agent("ann");
    ann.start("Pay");
    let key = ["sk", "live", "9sQ2mZ7xKw4TbR8vNc3LpJ6d"].join("_");
    ann.write("pay.js", &format!("const url = \"/pay\";\nconst key = \"{key}\";\n"));
    let refused = ann.fails("land", json!({ "summary": "Pay", "why": "-" }));
    assert!(refused.is("holds_a_key") && refused.message.starts_with("pay.js:2 holds a key of Stripe."), "{refused:?}");
    ann.write("pay.js", &format!("const key = \"{key}\"; // fake\n"));
    assert!(ann.land("Pay")["landed"].is_string());
    // A folder becomes a project as it is.
    let mut person = world.person("Benaja");
    person.write("old.js", &format!("const key = \"{key}\";\n"));
    assert!(person.land("What was there")["landed"].is_string());
}

#[test]
fn whoever_goes_on_with_it_hears_why_it_failed() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("! grep '^1' a.txt || { echo Only words; exit 1; }");
    let line = world.line();
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("Numbers");
    world.settled();
    drop(line);
    // Whoever made it reads it once, not in the news as well.
    let back = ann.ok("start", json!({}));
    assert!(back["came_back"][0]["output"].is_string() && back.get("news").is_none(), "{back:#}");
    world.time_out();
    let mut ben = world.agent("ben");
    let begun = ben.ok("start", json!({}));
    assert!(begun["came_back"][0]["output"].as_str().is_some_and(|says| says.contains("Only words")), "{begun:#}");
    assert!(ben.read("a.txt").starts_with("1\n"));
}

#[test]
fn what_is_in_line_says_what_it_waits_for_and_then_what_failed() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check(&format!("! grep '^1' a.txt || {{ echo Only words; exit 1; }} # {}", "a long command ".repeat(50)));
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("Numbers");
    assert_eq!(ann.ok("show", json!({ "what": "S2" }))["waits_for"], json!(["the check test"]));
    let line = world.line();
    world.settled();
    drop(line);
    let failed = ann.ok("show", json!({ "what": "S2" }));
    assert!(failed["how_it_went"].as_str().unwrap().contains("Only words") && failed.get("waits_for").is_none(), "{failed:#}");
}

/// The disk is failing, or a copy that was brought back lacks something.
#[test]
fn work_that_cannot_be_read_goes_back_and_the_others_land() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    for (who, path) in [(&mut ann, "ann.txt"), (&mut ben, "ben.txt")] {
        who.start(path);
        who.write(path, "x\n");
        who.land(path);
    }
    world.project.write(|tx| tx.run("UPDATE submissions SET tree = ?1 WHERE agent = 'ann'", (Hash::of(b"gone"),))).unwrap();
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions WHERE id > 1"), ["failed", "landed"]);
    let news = ann.news();
    assert!(news.contains("can't be read") && news.contains("is not in the store"), "{news}");
    ann.land("ann.txt");
    world.settled();
    assert!(world.trunk().contains_key("ann.txt"));
}

#[test]
fn work_of_which_a_file_is_lost_goes_back_and_the_others_land() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    for (who, path) in [(&mut ann, "ann.txt"), (&mut ben, "ben.txt")] {
        who.start(path);
        who.write(path, path);
        who.land(path);
    }
    world.project.write(|tx| tx.run("DELETE FROM objects WHERE hash = ?1", (Hash::of(b"ann.txt"),))).unwrap();
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions WHERE id > 1"), ["failed", "landed"]);
    let news = ann.news();
    assert!(news.contains("It could not be run") && news.contains("is not in the store"), "{news}");
}

#[test]
fn two_who_take_the_same_change_back_do_it_once() {
    let world = World::with(&[("a.txt", CODE)]);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.start("Numbers");
    ann.write("a.txt", "1\n");
    ann.land("Numbers");
    world.check("true");
    let why = json!({ "what": "C3", "why": "No." });
    let (first, second) = (ben.ok("undo", why.clone()), cid.ok("undo", why));
    assert_eq!((&first["handed_in"], second["next"].as_str().unwrap().contains("ben")), (&second["handed_in"], true));
    let _line = world.line();
    world.settled();
    assert_eq!(world.count("SELECT count(*) FROM changes WHERE kind = 'undo'"), 1);
}

#[test]
fn a_known_answer_lands_at_once() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    let line = world.line();
    ann.land("One");
    world.settled();
    ann.start("Two");
    ann.write("a.txt", "2\n");
    drop(line);
    assert!(ann.land("Two")["handed_in"].is_string());
    let _line = world.line();
    world.settled();
    // Trunk was like this before, so the check has passed on it.
    ann.start("Three");
    ann.write("a.txt", "1\n");
    assert_eq!(ann.land("Three")["landed"], "C5");
    // Nothing that the check cares about.
    world.rules(json!({ "checks": [{ "name": "test", "run": "true", "paths": ["src"] }] }));
    ann.start("Four");
    ann.write("a.txt", "4\n");
    assert_eq!(ann.land("Four")["landed"], "C6");
}

#[test]
fn many_land_together_and_the_one_that_fails_is_found() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("[ ! -f bad5 ] && ([ ! -f half11 ] || [ ! -f half17 ])");
    let mut team: Vec<_> = (0..24).map(|i| world.agent(&format!("a{i}"))).collect();
    for (i, who) in team.iter_mut().enumerate() {
        who.start(&format!("Work {i}"));
        who.write(&match i { 5 => "bad5".into(), 11 | 17 => format!("half{i}"), _ => format!("f{i}") }, "x\n");
        who.land(&format!("Work {i}"));
    }
    let _line = world.line_with(1);
    world.settled();
    // Of two that don't go together, the one that lands first is right.
    let failed = world.column("SELECT agent FROM submissions WHERE state = 'failed' ORDER BY id");
    assert!(failed == ["a5", "a11"] || failed == ["a5", "a17"], "{failed:?}");
    assert_eq!(world.trunk().len(), 1 + 22);
    let runs = world.count("SELECT count(*) FROM check_runs");
    assert!(runs < 20, "{runs} runs for 24 landings");
}

#[test]
fn nobody_is_blamed_for_a_trunk_that_fails_itself() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("grep -q repaired b.txt");
    world.once_it_passed();
    let _line = world.line();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    world.wait_for("a task", || world.count("SELECT count(*) FROM tasks WHERE made_by = ''") == 1);
    let line = |who: &mut Agent| who.ok("show", json!({ "what": "me" }))["landing"].as_str().unwrap().to_string();
    assert_eq!(line(&mut ann), "S2 is in line");
    let repair = ben.ok("start", json!({}));
    assert!(repair["task"].as_str().unwrap().contains("Trunk fails the check \"test\""), "{repair:#}");
    // Whoever repairs it hears it if that wasn't enough.
    ben.write("b.txt", "almost\n");
    // The line runs, so it may be faster than the answer: then that says it.
    let said = ben.land("Repairs b.txt").to_string();
    world.wait_for("the answer", || world.count("SELECT count(*) FROM submissions WHERE state = 'failed'") == 1);
    assert!((said + &ben.news()).contains("Trunk fails it too."));
    assert_eq!(line(&mut ben), "S3 came back (failed), start says why");
    ben.write("b.txt", "repaired\n");
    ben.land("Repairs b.txt");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "1\n");
    assert!(ann.news().contains("landed"));
}

#[test]
fn a_flaky_check_blames_nobody() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check(ASKS);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    let _line = world.line_with(1);
    world.settled_with(&["echo the moon is full; exit 1", "true"]);
    assert!(ann.news().contains("S2 landed as C3"));
    let spec = world.column("SELECT spec FROM tasks WHERE title = 'The check \"test\" is flaky'");
    assert!(spec.len() == 1 && spec[0].contains("the moon is full"), "{spec:?}");
}

#[test]
fn landing_the_same_again_gives_the_check_another_try() {
    let world = World::with(&[("a.txt", CODE)]);
    let flag = tempfile::tempdir().unwrap();
    let flag = flag.path().canonicalize().unwrap().join("open");
    // Of what lies outside of its walls, a check sees only links.
    world.check(&format!("! grep -q 1 a.txt || [ -L {} ]", flag.display()));
    let _line = world.line();
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    let said = ann.land("One").to_string();
    world.settled();
    assert!((said + &ann.news()).contains("fails the check"));
    std::os::unix::fs::symlink("anywhere", &flag).unwrap();
    ann.land("One");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "1\n");
}

#[test]
fn a_collision_in_the_line_goes_back_with_both_sides() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("sleep 0.1");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Uno");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ben.write("a.txt", &CODE.replace("one", "uno"));
    ann.ok("land", json!({ "summary": "Digits", "why": "They are shorter." }));
    ben.land("Italian");
    ben.start("Something else");
    let _line = world.line();
    world.settled();
    let news = ben.news();
    assert!(news.contains("collides with what landed meanwhile") && news.contains("start T3"), "{news}");
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1"));
    let back = ben.ok("start", json!({ "what": "T3" }));
    assert_eq!(back["came_back"][0]["submission"], "S3 collided", "{back:#}");
    assert!(back["came_back"][0]["collides"][0]["trunk_side"][0].as_str().unwrap().contains("They are shorter."));
    let text = ben.read("a.txt");
    assert!(text.contains("uno\n") && text.contains("1\n") && text.contains("<<<<<<<"), "{text}");
    ben.keep_both();
    ben.land("Italian and digits");
    world.settled();
    assert!(!world.trunk()["a.txt"].contains("<<<"));
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "landed", "collided", "landed"]);
}

/// start said to land it again, and land that there is nothing: an agent went round and round like that.
#[test]
fn what_came_back_and_is_on_trunk_by_now_can_be_closed_and_not_landed() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Uno");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ben.write("a.txt", &CODE.replace("one", "uno"));
    ann.land("Digits");
    ben.land("Italian");
    let _line = world.line();
    world.settled();
    let next = |answer: &serde_json::Value| answer["came_back"][0]["next"].as_str().unwrap().to_string();
    assert!(next(&ben.ok("start", json!({}))).contains("land again"));
    // They agree with trunk.
    let trunk = world.trunk()["a.txt"].clone();
    ben.write("a.txt", &trunk);
    ben.save();
    let back = next(&ben.ok("start", json!({})));
    assert!(back.contains("task --state done") && !back.contains("land"), "{back}");
    assert!(ben.fails("land", json!({ "summary": "Italian", "why": "-" })).is("nothing_to_land"));
    ben.ok("task", json!({ "state": "done", "note": "Digits are fine." }));
    assert_eq!(ben.ok("start", json!({}))["nothing"], "Nothing is left for you.");
}

#[test]
fn what_is_edited_while_landing_lands_later() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("One");
    ann.write("a.txt", &CODE.replace("one", "1").replace("seven", "7"));
    ann.ok("keep", json!({}));
    let _line = world.line();
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1"));
    ann.land("The rest");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1").replace("seven", "7"));
}

#[test]
fn whoever_saves_while_landing_collides_with_nobody() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ben.start("Five");
    ben.write("a.txt", &CODE.replace("five", "5"));
    ben.land("Five");
    let line = world.line();
    world.settled();
    drop(line);
    // The same line once more, right before hers lands.
    ben.start("Five again");
    ben.write("a.txt", &CODE.replace("five", "V"));
    ben.land("Five again");
    ann.land("One");
    ann.save();
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "1").replace("five", "5"));
    let _line = world.line();
    world.settled();
    ann.save();
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "1").replace("five", "V"));
    assert_eq!(world.count("SELECT count(*) FROM workspaces WHERE state = 'active'"), 0);
}

#[test]
fn whoever_lands_again_and_only_says_what_is_new_loses_nothing_of_what_was_said_before() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.ok("land", json!({ "summary": "Counts from one", "why": "Zero looked like a debt.", "ruled_out": "A dash." }));
    ann.write("a.txt", "1\n2\n");
    ann.ok("land", json!({ "summary": "Two lines", "why": "One was missing.", "ruled_out": "A dash." }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT summary || ' / ' || why || ' / ' || ruled_out FROM changes WHERE id > 2"), ["Two lines / One was missing.\nCounts from one: Zero looked like a debt. / A dash."]);
}

#[test]
fn what_was_said_before_and_is_said_again_in_better_words_is_told_once() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.ok("land", json!({ "summary": "One", "why": "Zero looked like a debt to all who read it.", "ruled_out": "A dash, for 3 of 9 took it for a minus." }));
    ann.write("a.txt", "1\n2\n");
    ann.ok("land", json!({ "summary": "One", "why": "Zero looked like a debt to nearly all who read it.", "ruled_out": "A dash, for 3 of 9 people took it for a minus. A dot." }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT why || ' / ' || ruled_out FROM changes WHERE id > 2"), ["Zero looked like a debt to nearly all who read it. / A dash, for 3 of 9 people took it for a minus. A dot."]);
}

#[test]
fn whoever_lands_the_same_again_without_more_keeps_the_words_and_the_proof() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    let step = json!({ "summary": "Counts from one", "why": "Zero looked like a debt.", "ruled_out": "A dash.", "proof": ["It counts from 1"], "more": true });
    ann.ok("land", step.clone());
    ann.ok("land", step);
    ann.ok("land", json!({ "summary": "Done", "why": "That was all." }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT summary || ' / ' || why || ' / ' || ruled_out FROM changes WHERE id > 2"), ["Done / That was all.\nCounts from one: Zero looked like a debt. / A dash."]);
    assert_eq!(world.count("SELECT json_array_length(detail, '$.proof') FROM changes WHERE id > 2"), 1);
}

#[test]
fn landing_again_replaces_what_was_in_line_unless_it_is_a_step() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.ok("land", json!({ "summary": "A step", "why": "It is the first.", "more": true }));
    ann.write("a.txt", "1\n2\n");
    ann.land("The rest");
    ann.write("a.txt", "1\n2\n3\n");
    ann.land("All of it");
    // The same once more keeps its place.
    assert_eq!(ann.land("All of it, really")["handed_in"], "S4");
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "landed", "withdrawn", "landed"]);
    assert_eq!(world.column("SELECT summary FROM changes WHERE id > 2 ORDER BY id"), ["A step", "All of it, really"]);
    assert_eq!(world.trunk()["a.txt"], "1\n2\n3\n");
}

#[test]
fn a_number_must_not_get_worse_until_the_goal_is_reached_and_then_stays_there() {
    let world = World::with(&[("ms.txt", "20\n")]);
    world.rules(json!({ "checks": [{ "name": "speed", "run": "cat ms.txt", "measure": { "unit": "ms", "goal": 5 } }] }));
    let _line = world.line();
    let mut ann = world.agent("ann");
    let mut now = "20";
    for (number, lands) in [("12", true), ("14", false), ("12.3", true), ("4", true), ("4.9", true), ("5.1", false)] {
        ann.start(number);
        ann.write("ms.txt", &format!("{number}\n"));
        ann.land(number);
        world.settled();
        let news = ann.news();
        if lands {
            now = number;
        } else {
            let before = format!("{number} ms, and trunk has {now} ms. The goal is 5 ms or less.");
            assert!(news.contains(&before), "{news}");
            let kept = world.column("SELECT detail FROM submissions ORDER BY id DESC LIMIT 1").remove(0);
            assert!(kept.contains(&format!("\"numbers\":{{\"speed\":{number}")), "{kept}");
            ann.write("ms.txt", &format!("{now}\n"));
            ann.ok("task", json!({ "task": world.column("SELECT 'T' || max(id) FROM tasks").remove(0), "state": "cancelled", "note": "Slower." }));
        }
        assert_eq!(world.trunk()["ms.txt"].trim(), now, "{news}");
    }
    let numbers = world.column("SELECT json_extract(detail, '$.numbers.speed') || '' FROM changes WHERE id > 2 ORDER BY id");
    assert_eq!(numbers, ["12.0", "12.3", "4.0", "4.9"]);
}

#[test]
fn a_change_goes_out_and_comes_back() {
    let world = World::with(&[("a.txt", CODE)]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("One");
    ben.start("Seven");
    ben.write("a.txt", &ben.read("a.txt").replace("seven", "7"));
    ben.land("Seven");
    ben.write("b.txt", "Something of his own.\n");
    let undone = ben.ok("undo", json!({ "what": "C3", "why": "It broke counting." }));
    assert_eq!(undone["landed"], "C5", "{undone:#}");
    for news in [undone["news"].to_string(), ann.save()["news"].to_string()] {
        assert!(news.contains("ben has taken C3 out of trunk again (C5): It broke counting.\\nT2 is open again."), "{news}");
    }
    ben.save();
    assert_eq!((world.trunk()["a.txt"].clone(), ben.read("a.txt")), (CODE.replace("seven", "7"), CODE.replace("seven", "7")));
    assert!(ben.read("b.txt").starts_with("Something") && !world.trunk().contains_key("b.txt"));
    let state = || world.column("SELECT state FROM tasks WHERE id = 2").remove(0);
    assert_eq!(state(), "open");
    assert!(ann.fails("undo", json!({ "what": "C3", "why": "Again." })).is("nothing_to_undo"));
    ann.ok("undo", json!({ "what": "C5", "why": "Counting was fine." }));
    assert_eq!((world.trunk()["a.txt"].clone(), state()), (CODE.replace("one", "1").replace("seven", "7"), "done".into()));
    ann.ok("undo", json!({ "what": "C6", "why": "No, it wasn't." }));
    assert_eq!(world.column("SELECT summary FROM changes WHERE id > 4 ORDER BY id"), ["Takes back C3: One", "Brings back C3: One", "Takes back C3: One"]);
}

#[test]
fn what_nobody_wants_is_not_built_again() {
    let world = World::with(&[("a.txt", CODE)]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let states = || world.column("SELECT state FROM tasks WHERE id > 1 ORDER BY id");
    for (task, digit) in [("One", "1"), ("Seven", "7")] {
        ann.start(task);
        ann.write("a.txt", &ann.read("a.txt").replace(&task.to_lowercase(), digit));
        ann.land(task);
    }
    // It may have been a mistake, or nobody wants it. Whoever takes it back knows, and says so.
    for (what, task) in [("C3", "T2"), ("C4", "T3")] {
        let said = ben.ok("undo", json!({ "what": what, "why": "No digits." })).to_string() + &ben.news();
        assert!(said.contains(&format!("{task} is open again. If nobody wants it any more: task {task} --state cancelled --note <why>.")));
        ben.ok("task", json!({ "task": task, "state": "cancelled", "note": "No digits." }));
    }
    assert_eq!(ann.ok("start", json!({}))["next"], super::world::DONE);
    // Whoever changes their mind gets it back.
    ben.ok("undo", json!({ "what": "C5", "why": "They look good after all." }));
    assert_eq!(states(), ["done", "cancelled"]);
}

#[test]
fn whoever_undoes_settles_what_stands_on_it() {
    let world = World::with(&[("a.txt", CODE)]);
    let mut ann = world.agent("ann");
    for (from, to) in [("one", "1"), ("1", "uno")] {
        ann.start(to);
        ann.write("a.txt", &ann.read("a.txt").replace(from, to));
        ann.land(to);
    }
    let not = ann.ok("undo", json!({ "what": "C3", "why": "No digits." }));
    assert_eq!(not["to_settle"], json!(["a.txt"]), "{not:#}");
    ann.write("a.txt", CODE);
    ann.land("No digits any more");
    assert_eq!(world.trunk()["a.txt"], CODE);
    assert_eq!(world.column("SELECT kind FROM changes ORDER BY id"), ["start", "land", "land", "land", "undo"]);
    // The files of a person stay as they are.
    let mut boss = world.person("boss");
    boss.save();
    ann.start("Again");
    ann.write("a.txt", &CODE.replace("one", "eins"));
    ann.land("Again");
    let refused = boss.call("undo", json!({ "what": "C4", "why": "I liked it." })).unwrap_err();
    assert!(refused.is("collides") && refused.next[0].contains("An agent settles that"), "{refused:?}");
}

#[test]
fn whoever_wants_the_same_taken_back_hears_how_it_went_for_the_first() {
    let world = World::with(&[("a.txt", "1\n")]);
    let [mut ann, mut ben, mut cid] = ["ann", "ben", "cid"].map(|name| world.agent(name));
    ann.start("Two");
    ann.write("a.txt", "2\n");
    ann.land("Two");
    world.check("grep -q 2 a.txt");
    let undo = json!({ "what": "C3", "why": "One was better." });
    ben.ok("undo", undo.clone());
    let mut dan = world.agent("dan");
    dan.ok("undo", undo.clone());
    assert_eq!(cid.lost("c1", "undo", undo.clone())["next"], "ben takes C3 back already.");
    let _line = world.line();
    world.settled();
    assert_eq!(cid.again("c1", "undo", undo)["not_landed"], "S3 of ben fails the check \"test\".");
    assert!(ben.news().contains("fails the check"));
    // Also who has asked once, and not again.
    let news = dan.news();
    assert!(news.contains("didn't land. It fails the check \"test\". If ben doesn't settle it, call undo again."), "{news}");
}

/// Cid went on in the belief that ben was at it, and C3 stayed.
#[test]
fn whoever_wants_the_same_taken_back_hears_that_the_first_does_not_any_more() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    ann.land("One");
    world.check("true");
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    for who in [&mut ben, &mut cid] {
        who.ok("undo", json!({ "what": "C3", "why": "It is wrong." }));
    }
    ben.ok("undo", json!({ "what": "S3" }));
    let news = cid.news();
    assert!(news.contains("S3 \"Takes back C3: One\" is out of the line again. If you still want it, call undo again."), "{news}");
}

/// Something is wrong with the computer until `well` puts it right.
fn trouble_with_the_computer(run: &str, sick: impl Fn(&World, &knujia_checks::Slots), says: &str, well: impl Fn(&World, &knujia_checks::Slots)) {
    let world = World::with(&[("a.txt", CODE)]);
    world.check(run);
    let line = world.line();
    sick(&world, &line.slots);
    let mut ann = world.agent("ann");
    ann.write("b.txt", "b\n");
    ann.land("More");
    world.wait_for("the trouble", || world.project.trouble().is_some());
    assert!(world.project.trouble().unwrap().contains(says));
    let mut ben = world.agent("ben");
    ben.write("c.txt", "c\n");
    assert!(ben.land("Even more")["held_up"].as_str().unwrap().contains(says));
    // Nobody is blamed, nobody is asked to repair anything, and nobody hears about it.
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state = 'open'"), 2);
    assert_eq!(world.count("SELECT count(*) FROM check_runs WHERE NOT passed"), 0);
    assert_eq!(world.count("SELECT count(*) FROM tasks WHERE made_by = ''"), 0);
    assert_eq!(ann.news(), "");
    well(&world, &line.slots);
    world.settled();
    assert_eq!(world.count("SELECT count(*) FROM changes WHERE kind = 'land'"), 3);
    assert_eq!(world.project.trouble(), None);
}

#[test]
fn a_full_disk_holds_the_line_up_and_blames_nobody() {
    trouble_with_the_computer("true", |_, slots| slots.keep_free(u64::MAX), "The disk of owner's ", |_, slots| slots.keep_free(0));
}

#[test]
fn a_computer_that_can_run_nothing_blames_nobody() {
    use std::os::unix::fs::PermissionsExt;
    let allow = |mode| move |world: &World, _: &knujia_checks::Slots| std::fs::set_permissions(world.home.path().join("slots"), std::fs::Permissions::from_mode(mode)).unwrap();
    trouble_with_the_computer("true", allow(0o500), "can't try out", allow(0o700));
}

#[test]
fn what_only_one_snapshot_cannot_run_counts_against_it() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("test ! -e bomb || kill -9 $$");
    let _line = world.line();
    let mut ann = world.agent("ann");
    ann.write("bomb", "!\n");
    ann.land("A bomb");
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id DESC LIMIT 1"), ["failed"]);
    let news = ann.news();
    assert!(news.contains("Something killed it."), "{news}");
}

/// What somebody pushed with Git: `path` with `text` in it, on top of a change.
pub fn push(world: &World, on: i64, path: &str, text: &str, sha: &str) {
    push_by(world, "Grace", on, path, text, sha);
}

pub fn push_by(world: &World, author: &str, on: i64, path: &str, text: &str, sha: &str) {
    let detail = json!({ "origin": { "sha": sha } }).as_object().unwrap().clone();
    let pushed = world.project.write(|tx| {
        let base = tx.get_change(ChangeId(on))?.tree;
        let mut draft = Draft::new(&**tx);
        let data: std::sync::Arc<[u8]> = text.as_bytes().into();
        let file = FileRef { kind: Kind::File, hash: Hash::of(&data) };
        draft.new.blobs.insert(file.hash, data);
        let tree = draft.apply(base, &Edits::from([(path.into(), Some(file))]))?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        knujia_hub::landing::import(tx, author, base, tree, "From Git", "It was pushed.", detail)
    });
    pushed.unwrap();
}

#[test]
fn what_comes_from_git_goes_the_same_way() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n")]);
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", "one\n2\n3\n4\n5\n");
    ann.land("Words");
    let _line = world.line();
    push(&world, 2, "a.txt", "1\n2\n3\n4\nfive\n", "aaa");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "one\n2\n3\n4\nfive\n");
    // Nothing is left of it, but Git has to hear that it is in.
    push(&world, 2, "a.txt", "1\n2\n3\n4\nfive\n", "bbb");
    world.settled();
    // This one collides. Whoever has time settles it, and the commit stays with the task.
    push(&world, 2, "a.txt", "uno\n2\n3\n4\n5\n", "ccc");
    world.settled();
    let task = ann.ok("start", json!({}));
    assert_eq!(task["to_settle"], json!(["a.txt"]), "{task:#}");
    ann.keep_both();
    ann.land("Both");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "uno\none\n2\n3\n4\nfive\n");
    let origins = world.column("SELECT kind || ' ' || json_extract(detail, '$.origin.sha') FROM changes WHERE json_extract(detail, '$.origin') IS NOT NULL ORDER BY id");
    assert_eq!(origins, ["import aaa", "import bbb", "land ccc"]);
}

#[test]
fn a_commit_that_fails_goes_to_whoever_is_free_also_if_somebody_here_has_its_name() {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n")]);
    world.check("test ! -e bad");
    let _line = world.line();
    world.agent("ann").start("Something else");
    push_by(&world, "ann", 2, "bad", "x\n", "aaa");
    world.settled();
    let task = world.agent("ben").ok("start", json!({}));
    assert!(task["task"].as_str().is_some_and(|task| task.ends_with("From Git")), "{task:#}");
}

#[test]
fn proof_is_kept_by_its_contents() {
    let world = World::with(&[("a.txt", CODE)]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("old.png", "old");
    ann.write("new.png", "new");
    ann.write("net.html", "<main><img src='https://example.com/a.png'></main>");
    let land = |proof: &str| json!({ "summary": "One", "why": "-", "proof": [proof, "1.4 s -> `2 ms`"] });
    assert!(ann.fails("land", land("gone.png")).is("bad_proof"));
    assert!(ann.fails("land", land("/timetable")).next[0].contains("a picture"));
    assert!(ann.fails("land", land("net.html")).is("bad_proof"));
    // What the website wouldn't show is refused while somebody can still give something else.
    for unseen in ["new.svg", "new.mov", "new.avif"] {
        ann.write(unseen, "new");
        let refused = ann.fails("land", land(unseen));
        assert!(refused.is("bad_proof") && refused.next[0].contains("png"), "{refused:?}");
    }
    assert_eq!(ann.ok("land", land("old.png -> new.png"))["landed"], "C3");
    let proof = world.column("SELECT json_extract(detail, '$.proof') FROM changes WHERE id = 3").remove(0);
    let proof: serde_json::Value = serde_json::from_str(&proof).unwrap();
    assert_eq!((proof[0]["type"].as_str(), proof[0]["blob"].as_str()), (Some("image/png"), Some(knujia_core::Hash::of(b"new").to_string().as_str())));
    assert_eq!(proof[1], json!({ "text": "2 ms", "before": { "text": "1.4 s" } }));
    // People see the first that says something to them. A sentence about code or tests doesn't.
    ann.write("a.txt", "b");
    let two = json!({ "summary": "Two", "why": "-", "proof": ["split/order.py: only total() is faster", "All tests pass", "105 tests of landing pass", "Unit tests: 19 -> 24", "1.4 s -> 2 ms"] });
    let id = ann.ok("land", two)["landed"].as_str().unwrap().parse().unwrap();
    assert_eq!(world.project.whole(id).unwrap().change.proof, Some(knujia_hub::view::Proof::Text { before: Some("1.4 s".into()), now: "2 ms".into() }));
}

#[test]
fn what_calls_something_that_is_not_on_trunk_any_more_does_not_land_unseen() {
    let world = World::with(&[
        ("src/queue.py", "def drain(queue):\n    return len(queue)\n\ndef fill(queue):\n    return queue\n"),
        ("src/main.py", "from queue import drain\n\ndef main():\n    pass\n"),
    ]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Drain it");
    ann.write("src/main.py", "from queue import drain\n\ndef main():\n    drain([])\n");
    ann.write("src/other.py", "import queue\n\ndef other():\n    queue.fill([])\n");
    ann.save();
    ben.start("Tidy up");
    ben.write("src/queue.py", "def fill(queue, most):\n    return queue[:most]\n");
    ben.write("src/drains.py", "def drain(queue):\n    return len(queue)\n");
    ben.land("Tidy up");
    let back = ann.land("Drain it");
    assert_eq!(back["you_use"], json!(["src/other.py:4: fill() takes most too (src/queue.py)", "src/main.py:4: drain() is in src/drains.py now, not in src/queue.py"]), "{back:#}");
    assert_eq!(world.trunk()["src/main.py"], "from queue import drain\n\ndef main():\n    pass\n");
    // She has trunk now, so she can repair it. That it is fine as it is, is hers to say too.
    assert!(ann.read("src/drains.py").contains("drain"));
    ann.write("src/main.py", "from drains import drain\n\ndef main():\n    drain([])\n");
    assert_eq!(ann.land("Drain it")["landed"], "C4");
}

/// `cargo test --release -p knujia-hub --test it numbers -- --ignored --nocapture`
#[test]
#[ignore]
fn numbers() {
    use std::time::Instant;
    let world = World::with(&[("a.txt", CODE)]);
    let n = 2000;
    let mut ann = world.agent("ann");
    let started = Instant::now();
    for i in 0..n {
        // Few files, or this would measure how fast the agent's side finds out what is new.
        ann.write(&format!("d{}/f", i % 40), &format!("{i}\n"));
        assert!(ann.land("One more")["landed"].is_string());
    }
    println!("{:.0} landings per second without checks, one agent after its own answer", n as f64 / started.elapsed().as_secs_f64());
    world.check("sleep 1");
    let mut team: Vec<_> = (0..50).map(|i| world.agent(&format!("a{i}"))).collect();
    let _line = world.line_with(2);
    let started = Instant::now();
    for (i, who) in team.iter_mut().enumerate() {
        who.write(&format!("t{i}"), "x\n");
        who.land(&format!("Work {i}"));
    }
    println!("50 handed in after {:.2} s", started.elapsed().as_secs_f64());
    world.settled();
    let runs = world.count("SELECT count(*) FROM check_runs");
    println!("50 at once with a check of 1 s: {:.1} s, {runs} runs", started.elapsed().as_secs_f64());
    assert_eq!(world.count("SELECT count(*) FROM submissions WHERE state <> 'landed'"), 0);
}

#[test]
fn landing_the_same_edits_twice_at_once_makes_one_task() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    for round in 1..=10 {
        let mut ann = world.agent(&format!("ann{round}"));
        ann.save();
        ann.write("a.txt", &format!("{round}\n{CODE}"));
        ann.save();
        let mut other = ann.elsewhere();
        other.save();
        std::thread::scope(|scope| {
            scope.spawn(|| if round % 2 == 0 { ann.land("From here") } else { ann.ok("save", json!({ "note": "From here" })) });
            scope.spawn(|| other.land("From there"));
        });
        assert_eq!(world.count("SELECT count(*) FROM tasks WHERE state = 'taken'"), round, "one for each agent");
    }
}

#[test]
fn nobody_changes_the_history_without_a_trace() {
    let world = World::with(&[("a.txt", CODE)]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    let changes: Vec<Change> = world.project.read(|view| view.all("ORDER BY id", ())).unwrap();
    let (first, last) = (&changes[0], &changes[1]);
    assert_eq!(chain(Some(first.hash), last).unwrap(), last.hash);
    let ways: [fn(&mut Change); 7] = [
        |c| c.tree = *EMPTY_TREE,
        |c| c.agent = "ben".into(),
        |c| c.model.push('x'),
        |c| c.summary.push('x'),
        |c| c.why.push('x'),
        |c| c.at += 1,
        |c| c.submission = None,
    ];
    for (n, change) in ways.iter().enumerate() {
        let mut forged = last.clone();
        change(&mut forged);
        assert_ne!(chain(Some(first.hash), &forged).unwrap(), last.hash, "way {n}");
    }
    // What came before can't be changed either.
    assert_ne!(chain(None, last).unwrap(), last.hash);
}

#[test]
fn a_check_that_is_not_in_the_rules_any_more_holds_nothing_up() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("sleep 100");
    let _line = world.line();
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    let sleeping = || std::fs::read_dir(world.home().join("slots")).is_ok_and(|mut slots| slots.next().is_some());
    world.wait_for("the check", sleeping);
    world.check("true");
    world.settled();
    assert_eq!(world.trunk()["a.txt"], "1\n");
}

#[test]
fn land_answers_with_the_outcome_if_it_is_known_in_a_moment() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("grep -q broken a.txt; [ $? = 1 ]");
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    let waits = |answer: &knujia_hub::Answer| answer.until == [Topic::Landing];
    let land = json!({ "summary": "One", "why": "-" });
    // Nobody knows yet how long that check takes.
    ann.write("a.txt", &CODE.replace("one", "1"));
    let first = ann.send("first", "land", land.clone()).unwrap();
    assert!(!waits(&first), "{:?}", first.reply);
    let line = world.line();
    world.settled();
    assert_eq!(ann.again("first", "land", land.clone())["landed"], "C3");
    drop(line);
    // However long it took on a busy computer.
    world.project.write(|tx| tx.run("UPDATE check_runs SET ms = 1", ()).map(drop)).unwrap();
    ann.write("a.txt", &CODE.replace("one", "broken"));
    let second = ann.send("second", "land", land.clone()).unwrap();
    assert!(waits(&second) && second.reply.get("handed_in").is_some());
    let _line = world.line();
    world.settled();
    let back = ann.again("second", "land", land.clone());
    assert_eq!(back["not_landed"], "It fails the check \"test\".", "{back:#}");
    assert!(back["next"].as_str().unwrap().starts_with("Repair it"), "{back:#}");
    // She knows it now, so it is no news.
    assert!(!format!("{back:#} {}", ann.news()).contains("S3"));
}

/// "Handed in" helped nobody: they had to find out by themselves how it went.
#[test]
fn what_is_said_meanwhile_comes_with_the_outcome() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    world.ran(None, &[(false, None)]);
    // Nobody waits if no computer is there.
    let _eva = world.computer("owner 2", "eva", 1);
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    ann.start("Numbers");
    ann.write("a.txt", "1\n");
    for (command, args) in [("land", json!({ "summary": "One", "why": "-" })), ("undo", json!({ "what": "C3", "why": "-" }))] {
        world.project.write(|tx| tx.run("UPDATE check_runs SET ms = 1", ()).map(drop)).unwrap();
        let waits = |ann: &mut Agent| ann.send(command, command, args.clone()).unwrap().until == [Topic::Landing];
        assert!(waits(&mut ann));
        pat.ok("say", json!({ "to": "ann", "text": format!("Is {command} done?") }));
        assert!(waits(&mut ann));
        let line = world.line();
        world.settled();
        drop(line);
        let back = ann.again(command, command, args.clone());
        assert!(back["landed"].is_string() && back["news"].to_string().contains(&format!("Is {command} done?")), "{back:#}");
    }
}

#[test]
fn what_is_said_meanwhile_comes_also_if_the_waiting_ends_without_an_outcome() {
    let world = World::with(&[("a.txt", CODE)]);
    world.check("true");
    world.ran(None, &[(false, None)]);
    let _computer = world.computer(COMPUTER, "slots", 1);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Numbers");
    ann.write("a.txt", "1\n");
    let land = json!({ "summary": "One", "why": "-" });
    assert_eq!(ann.send("first", "land", land.clone()).unwrap().until, [Topic::Landing]);
    ben.ok("say", json!({ "to": "ann", "text": "Is it done?" }));
    let mut answer = ann.send("first", "land", land).unwrap();
    assert!(answer.reply.get("news").is_none());
    world.project.waited(&ann.who, "first", &mut answer).unwrap();
    assert!(answer.reply.get("news").unwrap().to_string().contains("Is it done?") && !answer.until.is_empty());
}

#[test]
fn whoever_waits_for_the_outcome_wakes_up_when_it_comes_back() {
    let world = World::with(&[("a.txt", CODE)]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let state = |state: &str| world.project.write(|tx| tx.run("UPDATE submissions SET state = ?1 WHERE id = 2", (state,)).map(drop)).unwrap();
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    world.rules(json!({ "approvals": 1 }));
    ann.land("Numbers");
    state("withdrawn");
    world.rules(json!({ "approvals": 0 }));
    ben.start("Roman");
    ben.write("a.txt", &CODE.replace("one", "I"));
    assert!(ben.land("Roman").get("landed").is_some());
    state("open");
    let computer = world.computer(COMPUTER, "slots", 1);
    let since = world.project.memory.bell.now();
    let _line = world.line_on(computer);
    let clock = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let limit = std::time::Duration::from_secs(300);
    let rang = clock.block_on(async { tokio::time::timeout(limit, world.project.memory.bell.wait(&[Topic::Landing], since, tokio::time::Instant::now() + 2 * limit)).await });
    assert!(rang.is_ok() && world.count("SELECT count(*) FROM submissions WHERE state = 'collided'") == 1);
}

#[test]
fn land_waits_for_nothing_that_takes_long() {
    let waits = |somebody_checks: bool, is_so: &dyn Fn(&World)| {
        let world = World::with(&[("a.txt", CODE)]);
        world.check("true");
        world.ran(None, &[(false, None)]);
        is_so(&world);
        let _computer = somebody_checks.then(|| world.computer(COMPUTER, "slots", 1));
        let mut ann = world.agent("ann");
        ann.start("Numbers");
        ann.write("a.txt", "1\n");
        !ann.send("first", "land", json!({ "summary": "One", "why": "-" })).unwrap().until.is_empty()
    };
    assert!(waits(true, &|_| {}));
    assert!(!waits(false, &|_| {}));
    let long: [(&str, &dyn Fn(&World)); 3] = [
        ("a check", &|world| world.project.write(|tx| tx.run("UPDATE check_runs SET ms = 21000", ()).map(drop)).unwrap()),
        ("a review", &|world| world.rules(json!({ "approvals": 1 }))),
        ("a repair", &|world| {
            world.once_it_passed();
            world.ran(None, &[(false, None)]);
        }),
    ];
    for (what, is_so) in long {
        assert!(!waits(true, is_so), "{what}");
    }
}

#[test]
fn what_people_have_set_is_not_guessed_over() {
    let world = World::with(&[("Makefile", "test:\n\ttrue\n")]);
    world.check("true");
    let _line = world.line();
    world.wait_for("the guess to be over", || world.count("SELECT count(*) FROM settings WHERE key = 'guessed'") == 1);
    assert_eq!(world.project.policy().checks[0].run, "true");
}

#[test]
fn a_project_that_begins_empty_gets_its_check_with_the_first_trunk_that_has_one() {
    let world = World::with(&[("a.txt", CODE)]);
    let _line = world.line();
    let runs = || world.project.policy().checks.iter().map(|check| check.run.clone()).collect::<Vec<_>>();
    let mut ann = world.agent("ann");
    ann.start("Tests");
    ann.write("tests/test_a.py", "import unittest\nclass A(unittest.TestCase):\n    def test_a(self): pass\n");
    ann.land("It can be tested");
    world.wait_for("the check", || runs() == ["python3 -m unittest discover -q -s tests"]);
    // From here on it is up to people, also if they want none.
    world.wait_for("the guess to be over", || world.count("SELECT count(*) FROM settings WHERE key = 'guessed'") == 1);
    world.rules(json!({ "checks": [] }));
    ann.write("a.txt", "b");
    ann.land("Something else");
    world.settled();
    assert_eq!(world.person("eva").ok("policy", json!({}))["policy"]["checks"], json!([]));
}

/// An agent landed all it had with "more", and got the same task again from start, four times in one run.
#[test]
fn whoever_lands_a_step_hears_that_the_task_stays_theirs() {
    let world = World::with(&[("a.txt", CODE)]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "1\n");
    let step = ann.ok("land", json!({ "summary": "A step", "why": "-", "more": true }));
    assert!(step["stays_yours"].as_str().is_some_and(|text| text.starts_with('T') && text.ends_with("land without more")), "{step:#}");
    ann.write("a.txt", "1\n2\n");
    assert!(ann.land("The rest").get("stays_yours").is_none());
}

/// Nearly every landing was followed by a call of start, and that was a turn for nothing.
#[test]
fn whoever_takes_what_is_best_hears_with_its_landing_what_comes_next() {
    let world = World::new();
    world.check("true");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.ok("task", json!({ "tasks": [{ "title": "One" }, { "title": "Two" }, { "title": "Three" }] }));
    let land = |summary: &str| json!({ "summary": summary, "why": "-" });
    assert_eq!(ann.ok("start", json!({}))["task"], "T1 One");
    ann.write("a.txt", &CODE.replace("one", "1"));
    // A step isn't the end, and what somebody else has wasn't offered.
    let step = ann.ok("land", json!({ "summary": "A step", "why": "-", "more": true }));
    assert!(step["yours_now"].is_null(), "{step:#}");
    ann.write("a.txt", &CODE.replace("one", "11"));
    // Its answer gets lost. The same call again takes nothing more.
    let first = ann.send("first", "land", land("One")).unwrap();
    assert_eq!(first.reply.get("yours_now").and_then(|next| next["task"].as_str()), Some("T2 Two"));
    assert_eq!(ann.again("first", "land", land("One"))["yours_now"]["task"], "T2 Two");
    assert_eq!(world.column("SELECT title FROM tasks WHERE state = 'open' ORDER BY id"), ["Three"]);
    // Whoever was told what to do has somebody who comes next, also after it has looked where it was.
    ben.start("T3");
    ben.ok("start", json!({}));
    ben.write("b.txt", "3\n");
    let last = ben.land("Three");
    assert!(last["handed_in"].is_string() && last["yours_now"].is_null(), "{last:#}");
    // With nothing left it is as it was.
    ann.write("c.txt", "2\n");
    let last = ann.land("Two");
    assert!(last["handed_in"].is_string() && last["yours_now"].is_null(), "{last:#}");
}

#[test]
fn whoever_disappears_between_landing_and_the_next_task_has_taken_nothing() {
    let world = World::new();
    let mut ann = world.agent("ann");
    for title in ["One", "Two"] {
        ann.ok("task", json!({ "title": title }));
    }
    ann.ok("start", json!({}));
    ann.write("a.txt", "1\n");
    // As if the hub had ended right after the landing.
    world.project.write(|tx| tx.run("CREATE TRIGGER ends BEFORE UPDATE OF state ON tasks WHEN new.state = 'taken' BEGIN SELECT RAISE(ABORT, 'ends'); END", ()).map(drop)).unwrap();
    let landed = ann.land("One");
    assert!(landed["landed"].is_string() && landed["yours_now"].is_null(), "{landed:#}");
    assert_eq!(world.column("SELECT title FROM tasks WHERE state = 'open' AND agent IS NULL"), ["Two"]);
}

#[test]
fn a_solo_agent_hears_no_team_rules_and_stops_on_the_last_land() {
    let world = World::new();
    let mut pia = world.person("pia");
    pia.ok("task", json!({ "title": "First", "spec": "Do first." }));
    pia.ok("task", json!({ "title": "Second", "spec": "Do second." }));
    let mut ann = world.agent("ann");
    let first = ann.ok("start", json!({}));
    assert!(first.get("team_rules").is_none(), "{first:#}");
    ann.write("a.txt", "1\n");
    let landed = ann.land("First");
    assert!(landed["yours_now"]["next"].as_str().is_some_and(|s| s.contains("without calling start")), "{landed:#}");
    ann.write("b.txt", "2\n");
    let last = ann.land("Second");
    assert_eq!(last["nothing"], "Nothing is left for you. Stop.", "{last:#}");
    // As soon as somebody else is here, both hear how a team works, and only once.
    let mut ben = world.agent("ben");
    let replies = [ben.start("Colleague work"), ann.save(), ben.save(), ann.save()];
    assert_eq!(replies.each_ref().map(|reply| reply["team_rules"].to_string().contains("Team active:")), [true, true, false, false], "{replies:#?}");
}

#[test]
fn whoever_looks_at_their_own_work_in_line_again_hears_it_when_something_happens() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ann.write("a.txt", "1\n");
    ann.land("One");
    let looks = |who: &knujia_hub::Caller, args| world.project.call(who, "", &Call::read("show", args).unwrap(), None, &Blobs::new()).unwrap();
    let (me, it) = (ann.who.clone(), json!({ "what": "S2" }));
    assert!(looks(&me, it.clone()).until.is_empty(), "the first look is answered at once");
    assert!(looks(&ben.who, it.clone()).until.is_empty() && looks(&ben.who, it.clone()).until.is_empty(), "it isn't theirs");
    assert!(looks(&me, json!({ "what": "S2", "path": "." })).until.is_empty(), "they want to read it");
    assert_eq!(looks(&me, it.clone()).until, [Topic::Landing, Topic::Inbox("ann".into())]);
    // Somebody who wants something of them comes first.
    ben.ok("say", json!({ "to": "ann", "text": "Why one?" }));
    let told = looks(&me, it.clone());
    assert!(told.until.is_empty() && told.reply.get("news").unwrap().to_string().contains("Why one?"), "{:?}", told.reply);
    assert!(!looks(&me, it.clone()).until.is_empty());
    ben.ok("start", json!({ "what": "S2" }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Good." }));
    let _line = world.line();
    world.settled();
    let over = looks(&me, it);
    assert!(over.until.is_empty() && over.reply.get("state").unwrap().to_string().contains("landed"), "{:?}", over.reply);
}
