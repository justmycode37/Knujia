//! Calls that were made while the hub was away, and arrive when it is back.

use super::world::{Agent, World};
use knujia_core::commands::Call;
use knujia_core::Result;
use serde_json::{Value, json};

/// What its keeper sends later, with the directory as it is now.
fn late(world: &World, agent: &mut Agent, id: &str, command: &str, args: Value, has_desk: bool) -> Result<()> {
    let (desk, blobs) = agent.desk();
    world.project.call_late(&agent.who, id, &Call::read(command, args)?, has_desk.then_some(&desk), &blobs).map(drop)
}

fn told(world: &World) -> Vec<String> {
    world.project.read(|view| view.column("SELECT text FROM messages WHERE text LIKE 'From when the hub was away%' ORDER BY id", ())).unwrap()
}

#[test]
fn what_came_of_a_late_call_is_news_once_for_whoever_goes_on() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.ok("task", json!({ "title": "Two" }));
    ann.write("a.txt", "one\n");
    let land = || json!({ "summary": "One", "why": "Because." });
    for _ in 0..2 {
        late(&world, &mut ann, "1", "land", land(), true).unwrap();
    }
    assert_eq!(told(&world), ["From when the hub was away, land \"One\": it is on trunk as C3."]);
    // Nobody is there to hear what comes next, so the next task stays free.
    let on = world.project.read(|view| view.value::<Option<i64>>("SELECT agent IS NOT NULL FROM tasks WHERE title = 'Two'", ())).unwrap();
    assert_eq!(on.flatten(), Some(0));
    // What can't work is said, and isn't an error, or it would come again for ever.
    for _ in 0..2 {
        late(&world, &mut ann, "2", "land", land(), true).unwrap();
        late(&world, &mut ann, "3", "review", json!({ "what": "S99", "verdict": "approve", "text": "Good." }), true).unwrap();
        late(&world, &mut ann, "4", "land", land(), false).unwrap();
    }
    let told = told(&world);
    assert!(told.len() == 4 && told[1].contains("No edits to land") && told[2].contains("S99") && told[3].contains("what the files were made from"), "{told:#?}");
    let news = ann.ok("show", json!({}))["news"].to_string();
    assert!(news.contains("it is on trunk as C3") && news.contains("S99"), "{news}");
    assert!(!ann.ok("show", json!({}))["news"].to_string().contains("From when"));
}

#[test]
fn a_late_landing_never_overwrites_what_its_agent_has_not_heard_of() {
    let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Three");
    ben.write("a.bin", "\0ben\n");
    ben.land("Three");
    ann.write("a.bin", "\0ann\n");
    late(&world, &mut ann, "1", "land", json!({ "summary": "One", "why": "Because." }), true).unwrap();
    ann.write("b.txt", "two\n");
    late(&world, &mut ann, "2", "land", json!({ "summary": "Two", "why": "Because." }), true).unwrap();
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0ben\n", "b\n"));
    let told = told(&world);
    assert!(told.len() == 2 && told[0].contains("a.bin") && told[1].contains("came back before it"), "{told:#?}");
    // It hears that, decides, and then all of it lands at once.
    assert!(ann.news().contains("land \"Two\""));
    ann.save();
    ann.write("a.bin", "\0both\n");
    ann.land("Both");
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0both\n", "two\n"));
}

#[test]
fn a_late_landing_waits_while_its_agent_has_not_read_why_the_one_before_came_back() {
    let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
    world.check("sleep 0.1");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.start("Three");
    ben.write("a.bin", "\0ben\n");
    ben.ok("land", json!({ "summary": "Three", "why": "Because." }));
    ann.start("One");
    ann.write("a.bin", "\0ann\n");
    late(&world, &mut ann, "1", "land", json!({ "summary": "One", "why": "Because.", "more": true }), true).unwrap();
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "landed", "collided"]);
    ann.write("b.txt", "two\n");
    late(&world, &mut ann, "2", "land", json!({ "summary": "Two", "why": "Because." }), true).unwrap();
    world.settled();
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0ben\n", "b\n"));
    assert!(told(&world).last().unwrap().contains("S3 came back before it"), "{:#?}", told(&world));
    // Now it reads it, and what it lands then is what it wants.
    let news = ann.news();
    ann.save();
    assert!(news.contains("collides with what landed meanwhile") && news.contains("S3 came back before it"), "{news}");
    late(&world, &mut ann, "3", "land", json!({ "summary": "Two", "why": "Because." }), true).unwrap();
    world.settled();
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0ann\n", "two\n"));
}

#[test]
fn a_late_save_in_between_settles_nothing_that_its_agent_has_not_seen() {
    for between in ["save", "land"] {
        let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ann.start("One");
        ben.start("Three");
        ben.write("a.bin", "\0ben\n");
        ben.land("Three");
        let land = |summary: &str| json!({ "summary": summary, "why": "Because.", "more": true });
        ann.write("a.bin", "\0ann\n");
        if between == "land" {
            late(&world, &mut ann, "1", "land", land("One"), true).unwrap();
        }
        late(&world, &mut ann, "2", "save", json!({}), true).unwrap();
        ann.write("a.bin", "\0ann again\n");
        late(&world, &mut ann, "3", "land", land("Two"), true).unwrap();
        assert_eq!(world.trunk()["a.bin"], "\0ben\n", "{between}: {:#?}", told(&world));
        // Once it has heard of that, what it lands is what it wants.
        let news = ann.news();
        assert!(news.contains("land \"Two\"") && news.contains("a.bin"), "{between}: {news}");
        ann.save();
        ann.write("a.bin", "\0both\n");
        ann.land("Both");
        assert_eq!(world.trunk()["a.bin"], "\0both\n", "{between}");
    }
}

#[test]
fn nobody_decides_what_no_answer_has_shown_them() {
    let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Three");
    let land = |summary: &str| json!({ "summary": summary, "why": "Because.", "more": true });
    // What she has landed puts her work on top of his, and there it collides. Nobody says so.
    ann.write("b.txt", "1\n");
    world.check("sleep 0.1");
    ben.write("a.bin", "\0ben\n");
    ben.ok("land", land("Three"));
    late(&world, &mut ann, "1", "land", land("One"), true).unwrap();
    ann.write("a.bin", "\0ann\n");
    late(&world, &mut ann, "2", "say", json!({ "text": "Well." }), true).unwrap();
    let _line = world.line();
    world.settled();
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0ben\n", "1\n"));
    ann.write("a.bin", "\0ann again\n");
    late(&world, &mut ann, "3", "land", land("Two"), true).unwrap();
    world.settled();
    assert_eq!(world.trunk()["a.bin"], "\0ben\n", "{:#?}", told(&world));
    assert!(ann.news().contains("land \"Two\""));
}

#[test]
fn an_answer_that_got_lost_has_told_nobody_what_collides() {
    let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("One");
    ben.start("Three");
    ben.write("a.bin", "\0ben\n");
    ben.land("Three");
    ann.write("a.bin", "\0ann\n");
    let land = |summary: &str| json!({ "summary": summary, "why": "Because.", "more": true });
    let never_seen = ann.lost("1", "land", land("One"));
    assert!(never_seen.to_string().contains("a.bin"), "{never_seen:#}");
    // Its keeper asks again with the same id, and then for what came after it.
    late(&world, &mut ann, "1", "land", land("One"), true).unwrap();
    ann.write("b.txt", "two\n");
    late(&world, &mut ann, "2", "land", land("Two"), true).unwrap();
    assert_eq!((&*world.trunk()["a.bin"], &*world.trunk()["b.txt"]), ("\0ben\n", "b\n"), "{:#?}", told(&world));
    let news = ann.news();
    assert!(news.contains("land \"One\"") && news.contains("land \"Two\"") && news.contains("a.bin"), "{news}");
}

#[test]
fn a_late_save_in_between_does_not_use_up_that_something_changed_on_trunk() {
    let world = World::with(&[("src/queue.py", "def fill(queue):\n    return queue\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Other");
    ben.start("Most");
    ben.write("src/queue.py", "def fill(queue, most):\n    return queue[:most]\n");
    ben.land("Most");
    ann.write("src/other.py", "import queue\n\ndef other():\n    queue.fill([])\n");
    late(&world, &mut ann, "1", "save", json!({}), true).unwrap();
    late(&world, &mut ann, "2", "land", json!({ "summary": "Other", "why": "Because." }), true).unwrap();
    assert!(!world.trunk().contains_key("src/other.py"), "{:#?}", told(&world));
    let news = ann.news();
    assert!(news.contains("fill() takes most too"), "{news}");
    // That it is fine as it is, is hers to say.
    ann.save();
    ann.land("Other");
    assert!(world.trunk().contains_key("src/other.py"));
}

#[test]
fn whoever_closes_a_task_late_takes_no_other_one() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    world.agent("ben").ok("task", json!({ "tasks": [{ "title": "One" }, { "title": "Two" }] }));
    // It takes whatever is next.
    ann.ok("start", json!({}));
    late(&world, &mut ann, "1", "task", json!({ "state": "done", "note": "Nothing to do." }), true).unwrap();
    assert_eq!(world.column("SELECT title || ' ' || state FROM tasks WHERE id > 1 ORDER BY id"), ["One done", "Two open"]);
}

#[test]
fn what_goes_wrong_inside_of_the_hub_is_no_answer_to_a_late_call() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    ann.write("a.txt", "one\n");
    let land = || json!({ "summary": "One", "why": "Because." });
    let now = |sql: &str| world.project.write(|tx| tx.run(sql, ())).unwrap();
    now("CREATE TRIGGER broken BEFORE INSERT ON submissions BEGIN SELECT raise(ABORT, 'made up'); END");
    let error = late(&world, &mut ann, "1", "land", land(), true).unwrap_err();
    assert!(error.status >= 500 && told(&world).is_empty(), "{error:?}");
    now("DROP TRIGGER broken");
    late(&world, &mut ann, "1", "land", land(), true).unwrap();
    assert_eq!((told(&world).len(), &*world.trunk()["a.txt"]), (1, "one\n"));
}

#[test]
fn what_somebody_said_arrives_also_if_nobody_knows_their_files_any_more() {
    let world = World::with(&[("a.txt", "a\n")]);
    let mut ann = world.agent("ann");
    ann.start("One");
    late(&world, &mut ann, "1", "say", json!({ "text": "Look at a.txt:1 please." }), false).unwrap();
    let said: Vec<String> = world.project.read(|view| view.column("SELECT text FROM messages WHERE sender = 'ann'", ())).unwrap();
    assert!(said == ["Look at a.txt:1 please."] && told(&world).is_empty(), "{said:?}");
}

#[test]
fn a_lost_answer_to_save_or_start_has_shown_nobody_what_collides() {
    for lost in ["save", "start"] {
        let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ann.start("One");
        ben.start("Three");
        let land = |summary: &str| json!({ "summary": summary, "why": "Because.", "more": true });
        // What she has landed puts her work on top of his, and there it collides. Nobody says so.
        ann.write("b.txt", "1\n");
        world.check("sleep 0.1");
        ben.write("a.bin", "\0ben\n");
        ben.ok("land", land("Three"));
        late(&world, &mut ann, "1", "land", land("One"), true).unwrap();
        ann.write("a.bin", "\0ann\n");
        late(&world, &mut ann, "2", "say", json!({ "text": "Well." }), true).unwrap();
        let _line = world.line();
        world.settled();
        let never_seen = ann.lost("3", lost, json!({}));
        assert!(never_seen.to_string().contains("a.bin"), "{lost}: {never_seen:#}");
        if lost == "save" {
            late(&world, &mut ann, "3", "save", json!({}), true).unwrap();
        }
        ann.write("a.bin", "\0ann again\n");
        late(&world, &mut ann, "4", "land", land("Two"), true).unwrap();
        world.settled();
        assert_eq!(world.trunk()["a.bin"], "\0ben\n", "{lost}: {:#?}", told(&world));
        let news = ann.news();
        assert!(news.contains("land \"Two\"") && news.contains("a.bin"), "{lost}: {news}");
    }
}

#[test]
fn an_outcome_that_got_lost_is_still_news() {
    for how in ["collided", "failed"] {
        let world = World::with(&[("a.bin", "\0one\n"), ("b.txt", "b\n")]);
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ann.start("One");
        ben.start("Three");
        let land = |summary: &str| json!({ "summary": summary, "why": "Because.", "more": true });
        // What ben lands passes, so the check says something about hers.
        world.check("! grep -q ann a.bin");
        ben.write(if how == "collided" { "a.bin" } else { "b.txt" }, "\0ben\n");
        ben.ok("land", land("Three"));
        ann.write("a.bin", "\0ann\n");
        assert!(ann.lost("1", "land", land("One"))["handed_in"].is_string());
        let _line = world.line();
        world.settled();
        // She was waiting for it. What she would have read says how it went, and stands there once.
        let never_seen = ann.lost("1", "land", land("One"));
        assert!(never_seen["not_landed"].is_string() && never_seen["news"].is_null(), "{how}: {never_seen:#}");
        if how == "collided" {
            ann.write("a.bin", "\0ann again\n");
            let not = ann.ok("land", land("Two"));
            assert!(not["not_landed"].as_str().is_some_and(|why| why.contains("came back before it")), "{not:#}");
            assert_eq!(world.trunk()["a.bin"], "\0ben\n");
        }
        // By now it is clear that the answer isn't on its way any more.
        world.project.write(|tx| tx.run("UPDATE receipts SET at = at - 20000", ()).map(drop)).unwrap();
        let news = ann.news();
        assert!(news.contains("\"One\" didn't land"), "{how}: {news}");
        assert!(!ann.news().contains("didn't land"), "{how}");
    }
}
