//! What people see of a project, without HTML.

use super::world::World;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now, worked};
use knujia_core::{Hash, objects::EMPTY_TREE};
use knujia_hub::rows::{Change, ChangeKind, Json};
use knujia_hub::view::*;
use serde_json::{Value, json};

const HOUR: Millis = 3_600_000;

fn made(world: &World, summary: &str, people: &str, detail: Value, at: Millis) -> ChangeId {
    let detail = detail.as_object().cloned().unwrap_or_default();
    world.project.write(|tx| Ok(tx.add_change(Change { agent: "ann".into(), summary: summary.into(), people: people.into(), detail: Json(detail), at, ..Change::new(ChangeKind::Land, *EMPTY_TREE) })?.id)).unwrap()
}

fn sql(world: &World, sql: &str) {
    world.project.write(|tx| tx.run(sql, ())).unwrap();
}

#[test]
fn today_tells_what_is_new_since_the_last_visit() {
    let world = World::new();
    let yesterday = now() - 10 * HOUR;
    let old = made(&world, "Old news", "", json!({}), yesterday);
    assert_eq!(world.project.look("ben").unwrap(), 0);
    sql(&world, &format!("UPDATE looks SET at = {}", yesterday + HOUR));
    let new = made(&world, "Search forgives typos.\nIt even finds Müller.", "", json!({}), now());
    let since = world.project.look("ben").unwrap();
    assert_eq!(since, yesterday + HOUR);
    assert_eq!(world.project.look("ben").unwrap(), since, "a visit doesn't end by looking again");
    let today = world.project.today(since).unwrap();
    assert_eq!((today.new, today.done.iter().map(|d| d.changes[0].id).collect::<Vec<_>>()), (1, vec![new, old]));
    assert_eq!((today.done[0].changes[0].title.as_str(), today.done[0].changes[0].say.as_str(), today.done[0].changes[0].who.name.as_str()), ("Search forgives typos", "It even finds Müller.", "ann"));
    let glance = world.project.glance().unwrap();
    assert_eq!((glance.changes, glance.last), (2, Some(today.done[0].changes[0].at)));
}

#[test]
fn what_landed_for_one_task_is_one_thing() {
    let world = World::new();
    let task = world.agent("ann").start("Search finds everything");
    let task: i64 = task["task"].as_str().unwrap().split(' ').next().unwrap().trim_start_matches('T').parse().unwrap();
    let [a, b, c, d] = ["It finds words", "Tidier", "It finds names", "Faster"].map(|says| made(&world, says, "", json!({}), now()));
    sql(&world, &format!("UPDATE changes SET task = {task} WHERE id IN ({}, {})", a.0, c.0));
    let done = || world.project.today(0).unwrap().done.into_iter().map(|d| (d.title, d.all, d.changes.iter().map(|c| c.id).collect::<Vec<_>>())).collect::<Vec<_>>();
    assert_eq!(done(), [("Faster".into(), 1, vec![d]), ("Search finds everything".into(), 2, vec![c, a]), ("Tidier".into(), 1, vec![b])]);
    // One alone says itself what it is.
    sql(&world, &format!("UPDATE changes SET task = NULL WHERE id = {}", a.0));
    assert_eq!(done()[1], ("It finds names".into(), 1, vec![c]));
    // Of very many, all are counted, and a task that has no place any more doesn't come in through the back.
    for i in 0..60 {
        made(&world, &format!("More {i}"), "", json!({}), now());
    }
    sql(&world, &format!("UPDATE changes SET task = {task} WHERE summary LIKE 'More 5%'"));
    let all = done();
    assert!(all.len() == 20 && all[0].1 == 12 && all.iter().filter(|d| d.0 == "Search finds everything").count() == 1, "{all:?}");
}

#[test]
fn an_old_change_keeps_the_words_it_had_for_people() {
    let world = World::new();
    let id = made(&world, "Add find() to a.rs", "Search finds everything\nEven typos.\nNot: Ask a server, because it would see your photos", json!({}), now());
    let found = world.project.whole(id).unwrap().change;
    assert_eq!((found.title.as_str(), found.say.as_str()), ("Search finds everything", "Even typos."));
}

#[test]
fn what_was_taken_back_and_brought_back_is_there_again() {
    let world = World::with(&[("a.txt", "one\n")]);
    let mut ann = world.agent("ann");
    ann.start("Faster");
    ann.write("a.txt", "two\n");
    ann.ok("land", json!({ "summary": "Two", "why": "Because.", "ruled_out": "Three" }));
    let landed = || world.project.today(0).unwrap().done.into_iter().flat_map(|d| d.changes).map(|c| c.id).collect::<Vec<_>>();
    let id = landed()[0];
    let whole = world.project.whole(id).unwrap();
    assert_eq!((whole.why.as_str(), whole.ruled_out.as_str()), ("Because.", "Three"));
    let mut last = id.to_string();
    for is_there in [false, true, false] {
        ann.ok("undo", json!({ "what": last, "why": "Not like this." }));
        last = world.project.read(|view| view.head()).unwrap().id.to_string();
        assert_eq!((landed().contains(&id), world.project.whole(id).unwrap().is_gone), (is_there, !is_there), "after {last}");
    }
}

#[test]
fn a_history_of_very_many_changes_is_there_at_once() {
    const N: usize = 10_000;
    let world = World::new();
    made(&world, "It works", "", json!({}), now());
    let columns = "tree, kind, agent, model, summary, why, ruled_out, people, detail, at";
    sql(&world, &format!("WITH RECURSIVE all_of(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM all_of WHERE i < {N}) INSERT INTO changes (id, hash, {columns}) SELECT 1000 + i, randomblob(32), {columns} FROM all_of, (SELECT * FROM changes ORDER BY id DESC LIMIT 1)"));
    let look = || {
        let before = worked();
        let today = world.project.today(0).unwrap();
        assert!(today.new == N + 1 && today.done.len() < 100);
        worked() - before
    };
    let fastest = (0..3).map(|_| look()).min().unwrap();
    assert!(fastest < std::time::Duration::from_secs(1), "{fastest:?}");
}

#[test]
fn proof_is_only_what_a_browser_can_show_safely() {
    let world = World::new();
    let blob = Hash::of(b"x");
    let proof = |value: Value| {
        let id = made(&world, "Better", "", json!({ "proof": [value] }), now());
        world.project.whole(id).unwrap().change.proof
    };
    assert_eq!(proof(json!({ "kind": "number", "text": "2 ms", "before": { "text": "1.4 s" } })), Some(Proof::Text { before: Some("1.4 s".into()), now: "2 ms".into() }));
    assert_eq!(proof(json!({ "kind": "number", "text": "400 things" })), Some(Proof::Text { before: None, now: "400 things".into() }));
    let png = Media { hash: blob, kind: "image/png" };
    assert_eq!(proof(json!({ "blob": blob, "type": "image/png" })), Some(Proof::Picture(png.clone())));
    assert_eq!(proof(json!({ "blob": blob, "type": "image/png", "before": { "blob": blob, "type": "image/png" } })), Some(Proof::Pair(png.clone(), png)));
    for bad in [json!({ "blob": blob, "type": "image/svg+xml" }), json!({ "blob": "x", "type": "image/png" }), json!(7), json!({}), json!(null)] {
        assert_eq!(proof(bad.clone()), None, "{bad}");
    }
}

#[test]
fn the_team_stands_next_to_what_it_works_on() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (mut ann, mut bob) = (world.agent("ann"), world.agent("bob"));
    ann.start("Tidy up");
    bob.start("Search finds everything");
    world.agent("dan").save();
    let (team, glance) = (world.project.team().unwrap(), world.project.glance().unwrap());
    assert_eq!(glance.at_work.iter().map(|face| face.name.as_str()).collect::<Vec<_>>(), ["ann", "bob"]);
    assert_eq!(team.at_work.iter().map(|w| (w.face.name.as_str(), w.does.as_str(), w.face.mood)).collect::<Vec<_>>(), [("ann", "Tidy up", Mood::Writing), ("bob", "Search finds everything", Mood::Writing)]);
    assert!(team.free.iter().any(|face| face.name == "dan" && face.mood == Mood::Waiting));
    assert!(!team.free.iter().any(|face| ["ann", "bob"].contains(&face.name.as_str())));
}

#[test]
fn a_long_sentence_keeps_its_beginning_and_never_says_the_opposite() {
    assert_eq!(short("a better place to work, which is for agents, and not just lousy humans", 48), "a better place to work, which is for agents…");
    assert_eq!(short("Rethink all of it, why am I shown code? Rethink everything", 45), "Rethink all of it, why am I shown code?…");
    // A single word at the beginning is no thought yet, and the dot in a number ends none.
    assert_eq!(short("please, make version 2.0 of this so much better", 30), "please, make version 2.0 of…");
    assert_eq!(short("a better place, which is for agents", 15), "a better place…");
    assert_eq!(short("Search", 60), "Search");
    assert_eq!(short(&"🦊".repeat(200), 60), "🦊".repeat(60) + "…");
}
