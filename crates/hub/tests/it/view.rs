//! What people see of a project, without HTML.

use super::storm::{Dice, storms};
use super::world::World;
use knujia_core::ids::*;
use knujia_core::time::{Millis, now, worked};
use knujia_core::{Hash, objects::EMPTY_TREE};
use knujia_hub::rows::{Change, ChangeKind, Json};
use knujia_hub::view::*;
use knujia_hub::view::change::How;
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
fn what_a_person_landed_has_no_agents_face() {
    let world = World::new();
    world.agent("ann").save();
    world.person("pat").save();
    let [by_ann, by_pat] = ["Hers", "Theirs"].map(|says| made(&world, says, "", json!({}), now()));
    sql(&world, &format!("UPDATE changes SET agent = 'pat' WHERE id = {}", by_pat.0));
    let n = |id| world.project.whole(id).unwrap().change.who.n;
    assert_eq!((n(by_ann), n(by_pat)), (Some(0), None));
}

#[test]
fn what_landed_for_one_task_is_one_thing() {
    let world = World::new();
    let task = world.agent("ann").start("Search finds everything");
    let task: i64 = task["task"].as_str().unwrap().split(' ').next().unwrap().trim_start_matches('T').parse().unwrap();
    let [a, b, c, d] = ["It finds words", "Tidier", "It finds names", "Faster"].map(|says| made(&world, says, "", json!({}), now()));
    sql(&world, &format!("UPDATE changes SET task = {task} WHERE id IN ({}, {})", a.0, c.0));
    let done = || world.project.today(0).unwrap().done.into_iter().map(|d| (d.title, d.sum.changes, d.changes.iter().map(|c| c.id).collect::<Vec<_>>())).collect::<Vec<_>>();
    assert_eq!(done(), [("Faster".into(), 1, vec![d]), ("Search finds everything".into(), 2, vec![c, a]), ("Tidier".into(), 1, vec![b])]);
    // Its lines are those of all its changes, whether they have been counted yet or not.
    sql(&world, &format!("UPDATE changes SET added = 10 * id, removed = NULL WHERE task = {task}"));
    let sum = world.project.today(0).unwrap().done[1].sum;
    assert_eq!((sum.added, sum.removed), (10 * (a.0 + c.0), 0));
    // A title that was cut has its end in the text.
    sql(&world, &format!("UPDATE tasks SET title = 'Search finds every…', spec = 'Search finds everything, also names' || char(10) || 'More.' WHERE id = {task}"));
    assert_eq!(done()[1].0, "Search finds everything, also names");
    sql(&world, &format!("UPDATE tasks SET title = 'Search finds everything' WHERE id = {task}"));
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
        assert_eq!((landed().contains(&id), world.project.whole(id).unwrap().still), (is_there, if is_there { Still::Here } else { Still::Gone }), "after {last}");
    }
}

/// From a phone, with nobody else there.
#[test]
fn a_person_takes_a_change_back_on_its_page() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (mut ann, pat) = (world.agent("ann"), world.person("pat"));
    ann.start("Faster");
    ann.write("a.txt", "two\n");
    ann.land("Two");
    let id = world.project.read(|view| view.head()).unwrap().id;
    let still = || world.project.whole(id).unwrap().still;
    world.check("true");
    world.project.take_back(&pat.who, id, "I liked it more before.").unwrap();
    assert_eq!(still(), Still::Going);
    let line = world.line();
    world.settled();
    drop(line);
    let undone = world.project.read(|view| view.head()).unwrap();
    assert_eq!((still(), undone.agent.as_str(), undone.why.as_str(), &*world.trunk()["a.txt"]), (Still::Gone, "pat", "I liked it more before.", "one\n"));
    assert!(ann.news().contains("I liked it more before."));
    let again = world.project.take_back(&pat.who, id, "").unwrap_err();
    assert!(again.message.contains("on trunk any more"), "{again:?}");
}

#[test]
fn what_does_not_go_by_itself_says_why_and_whom_to_ask() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (mut ann, pat) = (world.agent("ann"), world.person("pat"));
    let ids = ["two\n", "three\n"].map(|text| {
        ann.start(text.trim());
        ann.write("a.txt", text);
        ann.land(text.trim());
        world.project.read(|view| view.head()).unwrap().id
    });
    let still = |id| world.project.whole(id).unwrap().still;
    let says = |because: &str, id: ChangeId, who: &str| format!("{because}, so it doesn't go by itself. Ask {who} in the chat to take back {id}.");
    let error = world.project.take_back(&pat.who, ids[0], "").unwrap_err();
    assert_eq!((error.message.clone(), still(ids[0])), (says("Newer work stands on it", ids[0], "ann"), Still::Here));
    // It is in line, and then a check needs what it takes away.
    world.check("grep -q three a.txt");
    world.project.take_back(&pat.who, ids[1], "").unwrap();
    let line = world.line();
    world.settled();
    drop(line);
    assert_eq!(still(ids[1]), Still::Stuck(says("Without it a check fails", ids[1], "ann")));
    world.time_out();
    assert_eq!(still(ids[1]), Still::Stuck(says("Without it a check fails", ids[1], "an agent")));
    // An agent that settles it by hand is on it.
    assert!(ann.ok("undo", json!({ "what": ids[0], "why": "Pat asked." }))["not_landed"].is_string());
    assert_eq!(still(ids[0]), Still::Going);
}

#[test]
fn what_nobody_has_begun_stands_there_with_who_wants_it() {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    pat.ok("task", json!({ "title": "Search finds names" }));
    ann.ok("task", json!({ "tasks": [{ "title": "Tidy the shelves" }, { "title": "Hats", "spec": "Of felt." }] }));
    let waiting = || world.project.today(0).unwrap().waiting.into_iter().map(|t| (t.title, t.who.name, t.who.n)).collect::<Vec<_>>();
    let [names, shelves, hats] = [("Search finds names", "pat", None), ("Tidy the shelves", "ann", Some(0)), ("Hats", "ann", Some(0))].map(|(title, who, n)| (title.to_string(), who.to_string(), n));
    assert_eq!(waiting(), [names.clone(), shelves, hats.clone()]);
    ann.ok("start", json!({ "what": "T2" }));
    assert_eq!(waiting(), [names, hats]);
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

#[test]
fn what_landed_lately_stands_in_hours_or_in_days_if_there_is_little() {
    let world = World::new();
    // 10:30 on the clock of somebody who is two hours ahead.
    let (noon, zone) = (20_000 * 24 * HOUR + 8 * HOUR + HOUR / 2, 2 * HOUR);
    let young = World::new();
    made(&young, "Slower", "", json!({}), noon - 48 * HOUR);
    assert_eq!(young.project.pace(noon, zone).unwrap().columns.iter().map(Vec::len).collect::<Vec<_>>(), [0, 0, 0, 0, 1, 0, 0]);
    let made = |hours: i64| made(&world, "Faster.\nMuch.", "", json!({}), noon - hours * HOUR);
    let old = [made(24 * 40), made(24 * 3), made(11), made(10)];
    let pace = world.project.pace(noon, zone).unwrap();
    let day = |from_the_end: usize| pace.columns[29 - from_the_end].iter().map(|square| square.id).collect::<Vec<_>>();
    assert_eq!((pace.each, pace.columns.len(), pace.count()), (24 * HOUR, 30, 3));
    // Eleven hours ago it was yesterday there, and not in Greenwich.
    assert_eq!((day(3), day(1), day(0)), (vec![old[1]], vec![old[2]], vec![old[3]]));
    for _ in 0..8 {
        made(0);
    }
    let pace = world.project.pace(noon, zone).unwrap();
    assert_eq!((pace.each, pace.columns.len(), pace.count()), (HOUR, 24, 10));
    assert_eq!((pace.columns[23].len(), pace.columns[13].len(), pace.columns[12].len()), (8, 1, 1));
    assert_eq!((pace.begins.rem_euclid(24 * HOUR), pace.columns[23][0].title.as_str()), (11 * HOUR, "Faster"));
    assert!(pace.columns[23].iter().all(|square| square.at == noon));
}

#[test]
fn a_change_names_its_files_and_what_became_of_them() {
    let world = World::with(&[("a/old.txt", "One sees where a file has gone,\nif there is enough in it to know it again.\n"), ("b.txt", "b\n"), ("c.txt", "c\n")]);
    let _line = world.line();
    let mut ann = world.agent("ann");
    ann.start("Tidy up");
    let text = ann.read("a/old.txt");
    ann.remove("a/old.txt");
    ann.write("a/new.txt", &text);
    ann.remove("b.txt");
    ann.write("c.txt", "c\nd\n");
    ann.write("d.txt", "d\n");
    ann.land("It is tidy");
    world.settled();
    let size = world.project.size(ChangeId(3)).unwrap();
    let touched: Vec<_> = size.touched.iter().map(|file| (&*file.path, &file.how)).collect();
    assert_eq!(touched, [("a/new.txt", &How::Moved("a/old.txt".into())), ("b.txt", &How::Gone), ("c.txt", &How::Changed), ("d.txt", &How::New)]);
    assert_eq!((size.files, size.lines), (4, Some((2, 1))));
    let all: Vec<(String, String)> = (0..1_000).map(|i| (format!("{i:04}.txt"), "x\n".into())).collect();
    let large = World::with(&all.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>());
    let size = large.project.size(ChangeId(2)).unwrap();
    assert_eq!((size.files, size.touched.len()), (1_000, 200));
}

#[test]
fn what_is_for_people_stands_open_in_the_chat_and_the_rest_is_folded() {
    let world = World::new();
    let [mut ann, mut ben, mut pat] = [world.agent("ann"), world.agent("opus-talk"), world.person("pat")];
    ann.save();
    ben.save();
    pat.save();
    let mut say = |who: usize, to: &str, text: &str| [&mut ann, &mut ben, &mut pat][who].ok("say", json!({ "to": to, "text": text }));
    say(0, "", "I am here, @talk, and \"@ada\" is nobody.");
    say(1, "ann", "So am I.");
    say(0, "pat", "Red or blue?");
    say(0, "", "Look at a.txt, @all.");
    say(2, "M3", "Blue.");
    say(1, "", "Everybody, it is blue.");
    say(2, "M6", "Good.");
    let talk = |me: &str| world.project.talk(me, None).unwrap();
    let drawn = |talk: &Talk| -> Vec<String> {
        let words = |lines: &[Line]| lines.iter().map(|l| format!("{}: {}", l.by.name, l.text)).collect::<Vec<_>>().join(" / ");
        talk.parts.iter().map(|part| match part { Part::Open(lines) => words(lines), Part::Between(lines) => format!("({})", words(lines)) }).collect()
    };
    let first = talk("pat");
    assert_eq!(drawn(&first), ["(ann: I am here, @opus-talk, and \"@ada\" is nobody. / opus-talk: @ann So am I.)", "ann: @pat Red or blue? / ann: Look at a.txt, @all.", "pat: Blue.", "opus-talk: Everybody, it is blue.", "pat: Good."]);
    let (Part::Between(among), Part::Open(asked), Part::Open(answered)) = (&first.parts[0], &first.parts[1], &first.parts[2]) else { panic!("{first:?}") };
    // An "@talk" says whom it means, and who hasn't read it.
    assert_eq!((among[0].names[0].0.as_str(), among[0].names[0].1.name.as_str(), &among[0].waits_for), ("opus-talk", "opus-talk", &vec![]));
    assert!(asked[0].is_for_me && !among[0].is_for_me && asked[0].waits_for == ["pat"], "{asked:?}");
    assert_eq!(answered[0].answers.as_ref().map(|(_, who, text)| (who.as_str(), text.as_str())), Some(("ann", "@pat Red or blue?")));
    // Where it stands says what it answers, unless that is only one of several.
    assert_eq!(answered[0].below, Some((1, "ann".into())));
    assert!(matches!(&first.parts[4], Part::Open(lines) if lines[0].answers.is_none()));
    assert!(answered[0].by.n.is_none() && asked[0].by.n.is_some() && asked[0].by.owner.is_none());
    // Whoever has looked has read it.
    let Part::Open(asked) = &talk("ann").parts[1] else { panic!() };
    assert!(asked[0].waits_for.is_empty() && !asked[0].is_for_me);
}

#[test]
fn an_answer_stands_below_what_it_answers_and_the_newest_is_the_last() {
    let world = World::new();
    let [mut ann, mut pat] = [world.person("ann"), world.person("pat")];
    let mut say = |who: usize, to: &str, text: &str| [&mut ann, &mut pat][who].ok("say", json!({ "to": to, "text": text }));
    for (who, to, text) in [(0, "", "Tea?"), (1, "", "It rains."), (1, "M1", "Yes."), (0, "M2", "Much."), (0, "M3", "Green?"), (1, "M1", "Or coffee.")] {
        say(who, to, text);
    }
    let drawn = || -> Vec<String> {
        let parts = world.project.talk("pat", None).unwrap().parts;
        parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).map(|l| {
            assert!(l.answers.is_none(), "where it stands says it: {l:?}");
            format!("{}{}", "> ".repeat(l.below.as_ref().map_or(0, |(deep, _)| *deep)), l.text)
        }).collect()
    };
    assert_eq!(drawn(), ["It rains.", "> Much.", "Tea?", "> Yes.", "> > Green?", "> Or coffee."]);
    say(0, "M4", "Still.");
    assert_eq!(drawn(), ["Tea?", "> Yes.", "> > Green?", "> Or coffee.", "It rains.", "> Much.", "> > Still."]);
}

#[test]
fn whatever_answers_what_nothing_of_the_chat_is_lost() {
    for seed in storms() {
        let world = World::new();
        let mut all = [world.agent("ann"), world.agent("ben"), world.person("pat"), world.person("kim")];
        all[0].save();
        all[1].save();
        let mut dice = Dice(seed);
        let many = 30 + dice.roll(90) as i64;
        for id in 1..=many {
            let who = dice.roll(4);
            let to = if id > 1 && dice.roll(3) > 0 { id - 1 - (dice.roll(id as usize - 1) as i64).min(dice.roll(40) as i64) } else { 0 };
            let args = if to > 0 { json!({ "to": format!("M{to}"), "text": format!("Word {id}") }) } else { json!({ "text": format!("@{} word {id}", ["ben", "ann", "kim", "pat"][who]) }) };
            // Whatever the hub refuses isn't there, and the rest is.
            _ = all[who].call("say", args);
        }
        let talk = world.project.talk("pat", None).unwrap();
        let lines: Vec<&Line> = talk.parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).collect();
        let mut ids: Vec<i64> = lines.iter().map(|l| l.id.0).collect();
        let newest = world.project.read(|view| view.value::<i64>("SELECT max(id) FROM messages", ())).unwrap().unwrap();
        assert_eq!(ids.last(), Some(&newest), "seed {seed}: the newest is the last");
        for (n, line) in lines.iter().enumerate() {
            let Some((deep, who)) = &line.below else { continue };
            // Going up, the first that is less deep is what it answers, up to where nothing is moved in any more.
            let above = lines[..n].iter().rev().find(|l| l.below.as_ref().map_or(0, |(deep, _)| *deep) < *deep).unwrap();
            assert!((1..=4).contains(deep) && (*deep == 4 || above.by.name == *who), "seed {seed}: {line:?} below {above:?}");
        }
        ids.sort_unstable();
        assert_eq!(ids, (newest - ids.len() as i64 + 1..=newest).collect::<Vec<_>>(), "seed {seed}: each is there once");
        assert_eq!(ids.len() as i64, newest.min(100), "seed {seed}");
    }
}

#[test]
fn what_was_said_about_a_change_stands_below_it_and_only_that_is_read_there() {
    let world = World::new();
    let [mut ann, mut pat] = [world.agent("ann"), world.person("pat")];
    ann.save();
    pat.save();
    for text in ["It is about C1.", "@pat, is it cold outside?", "And this is about it too, @pat."] {
        ann.ok("say", json!({ "to": if text.contains("cold") { "" } else { "C1" }, "text": text }));
    }
    pat.ok("say", json!({ "to": "M3", "text": "Fine." }));
    let parts = world.project.said_about("pat", &Ref::Change(ChangeId(1))).unwrap();
    let lines: Vec<&Line> = parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).collect();
    assert_eq!(lines.iter().map(|l| l.id.0).collect::<Vec<_>>(), [1, 3, 4], "{lines:?}");
    assert!(lines.iter().all(|l| l.about.is_empty()), "it says about itself what it is about");
    let read = |id: i64| world.project.read(|view| view.value::<i64>("SELECT 1 FROM receipts WHERE agent = 'pat' AND message = ?1 AND read IS NOT NULL", (id,))).unwrap().is_some();
    assert_eq!([1, 2, 3].map(read), [true, false, true]);
}

#[test]
fn a_long_chat_goes_on_to_the_past() {
    let world = World::new();
    let mut pat = world.person("pat");
    for i in 0..120 {
        pat.ok("say", json!({ "text": format!("Word {i}") }));
    }
    let count = |talk: &Talk| talk.parts.iter().map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines.len() }).sum::<usize>();
    let newest = world.project.talk("pat", None).unwrap();
    let older = world.project.talk("pat", newest.older).unwrap();
    assert_eq!((count(&newest), count(&older), older.older), (100, 20, None));
}

#[test]
fn a_team_is_its_people_each_with_their_agents_and_what_they_made() {
    let world = World::new();
    world.takes_in(&["pat", "mia"]);
    world.person("pat").save();
    world.person("mia").save();
    let own = |name: &str, owner: &str| {
        let mut agent = world.agent(name);
        agent.who.owner = owner.into();
        agent.save();
        agent
    };
    let [_ann, mut bob, _cam] = [own("ann", "pat"), own("bob", "pat"), own("cam", "mia")];
    bob.start("Tidy up");
    let made = |by: &str, person: &str, added: i64| {
        let id = made(&world, "Something", "", json!({}), now());
        sql(&world, &format!("UPDATE changes SET agent = '{by}', person = nullif('{person}', ''), day = 1, added = {added}, removed = 1 WHERE id = {}", id.0));
    };
    made("ann", "pat", 5);
    made("gone", "pat", 7);
    made("cam", "mia", 3);
    made("mia", "", 1);
    made("mia", "mia", 1);
    made("Somebody in Git", "", 100);
    let members = world.project.members().unwrap();
    let drawn: Vec<_> = members.iter().map(|m| (m.person.as_ref().unwrap().name.as_str(), m.sum.changes, m.sum.added, m.agents.iter().map(|a| (a.face.name.as_str(), a.does.as_str(), a.changes)).collect::<Vec<_>>())).collect();
    // Whoever is at work stands before whoever has made more.
    assert_eq!(drawn, [("mia", 3, 5, vec![("cam", "", 1)]), ("pat", 2, 12, vec![("bob", "Tidy up", 0), ("ann", "", 1)]), ("owner", 0, 0, vec![])]);
    assert!(members.iter().all(|m| m.person.as_ref().unwrap().n.is_none()));
    assert_eq!(members[1].days, [(1, 2)], "ann's and gone's are pat's");
}

#[test]
fn a_team_learns_how_long_its_work_waits_once_there_is_enough_of_it() {
    let world = World::new();
    world.agent("ann").ok("start", json!({ "what": "Something" }));
    for n in 1..=12_i64 {
        let id = made(&world, "Something", "", json!({}), now() - if n == 12 { 40 * 24 * 3_600_000 } else { 0 });
        // The last but one only takes the first one back, and the last one is an old one.
        let undoes = if n == 11 { "(SELECT min(id) FROM changes WHERE submission IS NOT NULL)" } else { "NULL" };
        sql(&world, &format!("INSERT INTO submissions (id, workspace, agent, model, undoes, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, change, at, updated) SELECT {n}, (SELECT min(id) FROM workspaces), 'ann', '', {undoes}, tree, 1, tree, tree, '', '', '', '[]', 0, 'landed', '{{}}', id, at - {n} * 60000, at FROM changes WHERE id = {}", id.0));
        sql(&world, &format!("UPDATE changes SET submission = {n} WHERE id = {}", id.0));
        if n == 9 {
            assert_eq!(world.project.flow().unwrap(), None);
        }
    }
    for (who, n) in [("ann", 1), ("bob", 2), ("cam", 2)] {
        sql(&world, &format!("INSERT INTO reviews VALUES ({n}, '{who}', '', 'approve', '', '[]', 1)"));
    }
    assert_eq!(world.project.flow().unwrap(), Some(Flow { landed: 10, waited: 6 * 60_000, reviewed: 1, taken_back: 1 }));
}

#[test]
fn whatever_a_message_is_about_the_chat_can_be_read() {
    let world = World::with(&[("S9/a.txt", "a\n"), ("C99", "b\n")]);
    let mut ann = world.agent("ann");
    ann.ok("say", json!({ "to": "S9", "text": "Slow." }));
    ann.ok("say", json!({ "to": "C99", "text": "Slow too." }));
    let talk = world.project.talk("pat", None).unwrap();
    let about: Vec<_> = talk.parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).flat_map(|l| &l.about).map(|a| (a.word.as_str(), a.title.as_str(), a.change)).collect();
    assert_eq!(about, [("S9", "", None), ("C99", "", None)]);
}

#[test]
fn a_hundred_messages_full_of_names_are_there_at_once() {
    let world = World::new();
    for i in 0..100 {
        world.agent(&format!("opus-{i}")).save();
    }
    let mut pat = world.person("pat");
    for i in 0..100 {
        let names: String = (0..100).map(|n| format!("@nobody-{i}-{n} ")).collect();
        pat.ok("say", json!({ "text": names }));
    }
    let started = std::time::Instant::now();
    assert_eq!(world.project.talk("pat", None).unwrap().parts.len(), 1);
    assert!(started.elapsed().as_secs_f32() < 2.0, "{:?}", started.elapsed());
}

#[test]
fn a_fold_reads_only_its_own_messages_even_beyond_a_hundred() {
    let world = World::new();
    let [mut ann, mut bob, mut pat] = [world.agent("ann"), world.agent("bob"), world.person("pat")];
    ann.save();
    bob.save();
    pat.save();
    for i in 1..=135 {
        ann.ok("say", json!({ "text": format!("@bob Message {i}") }));
    }
    let lines = world.project.fold("pat", MessageId(10), MessageId(125)).unwrap();
    assert_eq!(lines.len(), 116);
    assert_eq!((lines.first().unwrap().id, lines.last().unwrap().id), (MessageId(10), MessageId(125)));
    let read = |id: i64| world.project.read(|view| view.value::<i64>("SELECT 1 FROM receipts WHERE agent = 'pat' AND message = ?1 AND read IS NOT NULL", (id,))).unwrap().is_some();
    assert_eq!([1, 9, 10, 60, 125, 126, 135].map(read), [false, false, true, true, true, false, false]);
}
