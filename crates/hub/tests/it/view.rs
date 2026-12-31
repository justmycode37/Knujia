//! What people see of a project, without HTML.

use super::world::World;
use knujia_core::ids::*;
use knujia_core::policy::{Check, Measure, Policy};
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, objects::EMPTY_TREE};
use knujia_hub::rows::{Change, ChangeKind, Json};
use knujia_hub::view::*;
use serde_json::{Value, json};

const HOUR: Millis = 3_600_000;

/// Something that has landed for a task.
fn made(world: &World, agent: &str, task: Option<TaskId>, people: &str, detail: Value) -> ChangeId {
    made_at(world, agent, task, people, detail, now(), *EMPTY_TREE)
}

fn made_at(world: &World, agent: &str, task: Option<TaskId>, people: &str, detail: Value, at: Millis, tree: Hash) -> ChangeId {
    let detail = detail.as_object().cloned().unwrap_or_default();
    world.project.write(|tx| Ok(tx.add_change(Change { agent: agent.into(), task, people: people.into(), detail: Json(detail), at, ..Change::new(ChangeKind::Land, tree) })?.id)).unwrap()
}

fn sql(world: &World, sql: &str) {
    world.project.write(|tx| tx.run(sql, ())).unwrap();
}

fn says(world: &World, from: &str, to: &str, text: &str, options: Value, reply_to: Option<MessageId>, at: Millis) -> MessageId {
    let row = (from, to, text, options.to_string(), reply_to, at);
    MessageId(world.project.write(|tx| tx.insert("INSERT INTO messages (sender, target, text, options, reply_to, at, about, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', 'said')", row)).unwrap())
}

/// What somebody says about an outcome, as the website hands it on.
fn points(world: &World, who: &str, about: &str, text: &str) -> MessageId {
    let id = says(world, who, "", text, json!([]), None, now());
    world.project.write(|tx| tx.run("UPDATE messages SET about = ?1 WHERE id = ?2", (about, id))).unwrap();
    id
}

/// A person's wish, and its parts.
fn wish(world: &World, words: &str, parts: &[&str]) -> (TaskId, Vec<TaskId>) {
    let reply = world.person("ben").ok("task", json!({ "title": words }));
    let goal: TaskId = first_id(&reply).parse().unwrap();
    if parts.is_empty() {
        return (goal, vec![]);
    }
    let list: Vec<Value> = parts.iter().map(|p| json!({ "title": format!("part {p}"), "people": p })).collect();
    world.agent("planner").ok("task", json!({ "task": goal, "tasks": list }));
    (goal, world.project.read(|view| view.column("SELECT id FROM tasks WHERE goal = ?1 ORDER BY id", (goal,))).unwrap())
}

fn first_id(reply: &Value) -> &str {
    reply["task"].as_str().and_then(|line| line.split_whitespace().next()).unwrap_or_else(|| panic!("no task in {reply}"))
}

fn states(goal: &Goal) -> Vec<(StepState, &str)> {
    goal.steps.iter().map(|s| (s.state, s.text.as_str())).collect()
}

#[test]
fn a_part_that_landed_without_a_word_for_people_is_there_in_the_words_of_the_plan() {
    let world = World::new();
    let (goal, parts) = wish(&world, "A hall without paper", &["Book a course", "A map of the walls"]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": parts[0] }));
    ann.write("book.rs", "fn book() {}");
    ann.ok("land", json!({ "summary": "A step", "why": "x", "more": true }));
    let since = now() - HOUR;
    assert!(world.project.today(since).unwrap().better.is_empty(), "a step isn't the part");
    ann.write("book.rs", "fn book() -> bool { true }");
    ann.ok("land", json!({ "summary": "Add book()", "why": "x" }));
    assert_eq!(states(&world.project.goal(goal, since).unwrap()), [(StepState::Done, "Book a course"), (StepState::Open, "A map of the walls")]);
    assert_eq!(world.project.today(since).unwrap().better[0].title, "Book a course");
}

#[test]
fn nobody_reads_that_something_is_there_while_parts_of_it_are_missing() {
    let world = World::new();
    let (_, parts) = wish(&world, "A hall without paper", &["Dark mode works"]);
    let (mut ann, mut bob) = (world.agent("ann"), world.agent("bob"));
    let titles = || world.project.today(now() - HOUR).unwrap().better.iter().map(|outcome| outcome.title.clone()).collect::<Vec<_>>();
    ann.ok("start", json!({ "what": parts[0] }));
    ann.write("dark.rs", "fn dark() {}");
    let split = ann.ok("task", json!({ "task": parts[0], "tasks": [{ "title": "Choose the colours" }] }));
    ann.ok("land", json!({ "summary": "Add dark()", "why": "x" }));
    assert!(titles().is_empty(), "{split:#}");
    bob.ok("start", json!({ "what": "Choose the colours" }));
    bob.write("colours.rs", "fn colours() {}");
    bob.ok("land", json!({ "summary": "Add colours()", "why": "x" }));
    assert!(titles().is_empty());
    ann.ok("start", json!({ "what": parts[0] }));
    ann.write("dark.rs", "fn dark() { colours() }");
    ann.ok("land", json!({ "summary": "Use them", "why": "x" }));
    assert_eq!(titles(), ["Dark mode works"]);
}

#[test]
fn a_wish_shows_its_steps_in_the_words_of_people() {
    let world = World::new();
    let (goal, parts) = wish(&world, "I want to search my photos by what is on them", &["It knows what is on a photo", "You type and it finds", "It works without internet"]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": parts[0] }));
    ann.write("eyes.rs", "fn see() {}");
    ann.ok("land", json!({ "summary": "Add see() to eyes.rs", "why": "x", "people": "It recognises 400 things.\nEven a dog behind a fence." }));
    world.agent("bob").ok("start", json!({ "what": parts[1] }));

    let found = world.project.goal(goal, now() - HOUR).unwrap();
    assert_eq!(found.wish, "I want to search my photos by what is on them");
    assert_eq!(states(&found), [(StepState::Done, "It knows what is on a photo"), (StepState::Now, "You type and it finds"), (StepState::Open, "It works without internet")]);
    assert_eq!(found.steps[0].say, "It recognises 400 things");
    assert!(found.steps[0].is_new && !world.project.goal(goal, now() + HOUR).unwrap().steps[0].is_new);
    assert_eq!(found.who.as_ref().unwrap().name, "bob");
    assert_eq!(world.project.goals(0).unwrap()[0].steps.len(), 3);
}

#[test]
fn a_wish_that_nobody_has_found_words_for_still_has_a_step() {
    let world = World::new();
    let (goal, _) = wish(&world, "Make it faster", &[]);
    let look = || world.project.goal(goal, 0).unwrap();
    assert_eq!(states(&look()), [(StepState::Open, "")]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": goal }));
    assert_eq!((states(&look()), look().steps[0].say.as_str()), (vec![(StepState::Now, "")], "ann is at it."));
    ann.write("a.rs", "fast");
    ann.land("Cache parse() in a.rs");
    assert!(look().reached);
    assert_eq!((states(&look()), look().steps[0].say.as_str()), (vec![(StepState::Done, "")], ""));
}

#[test]
fn a_wish_that_came_true_along_with_another_shows_what_made_it_true() {
    let world = World::new();
    let id = made(&world, "ann", None, "Your team has faces\nEveryone has their own.", json!({}));
    let (goal, _) = wish(&world, "I don't like the circles", &[]);
    let finish = |result: &str| world.project.write(|tx| tx.run("UPDATE tasks SET state = 'done', result = ?1", (result,))).unwrap();
    let step = || world.project.goal(goal, 0).unwrap().steps.remove(0);
    for (result, shown) in [(format!("{id}: the marks"), Some(id)), (format!("{id}"), Some(id)), ("C99".into(), None), ("Cool".into(), None), ("C’est ça".into(), None), (String::new(), None)] {
        finish(&result);
        assert_eq!(step().change, shown, "{result}");
    }
    finish(&id.to_string());
    assert_eq!((step().text.as_str(), step().say.as_str(), step().who.unwrap().name.as_str()), ("Your team has faces", "Everyone has their own.", "ann"));
}

#[test]
fn what_did_not_hold_is_one_hole_until_it_works() {
    let world = World::new();
    let (goal, parts) = wish(&world, "Undo everywhere", &["Undo in the list"]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": parts[0] }));
    ann.write("undo.rs", "1");
    ann.ok("land", json!({ "summary": "s", "why": "w", "more": true }));
    sql(&world, "UPDATE submissions SET state = 'failed', people = 'Undo works in the list'");
    let found = world.project.goal(goal, 0).unwrap();
    assert_eq!(states(&found)[0], (StepState::Failed, "Undo works in the list"));
    assert_eq!(found.steps[0].say, "ann tried it, but it didn’t work yet.");
    made_at(&world, "ann", Some(parts[0]), "Undo works in the list", json!({}), now() + 5, *EMPTY_TREE);
    let found = world.project.goal(goal, 0).unwrap();
    assert_eq!(states(&found)[0].0, StepState::Done);
    assert!(!found.steps.iter().any(|s| s.state == StepState::Failed));
}

#[test]
fn a_number_climbs_with_every_change_that_anybody_would_notice() {
    let world = World::new();
    let (goal, _) = wish(&world, "Opening it should take less than 100 ms", &[]);
    let measure = Some(Measure { unit: "ms".into(), goal: 100.0, more: false, wish: Some(goal) });
    let check = Check { measure, ..Check::new("open", "./open") };
    world.project.set_policy(Policy { checks: vec![check], ..Policy::default() }).unwrap();
    let mut trees = vec![];
    for (i, (number, people)) in [(900.0, ""), (880.0, ""), (400.0, "Pictures load later"), (398.0, "Nobody notices this"), (120.0, "")].into_iter().enumerate() {
        let tree = Hash::of(&[i as u8]);
        world.project.write(|tx| tx.run("INSERT INTO check_runs (tree, name, run, passed, number, output, ms, at) VALUES (?1, 'open', '', 1, ?2, '', 1, 0)", (tree, number))).unwrap();
        let id = made_at(&world, "ann", None, people, json!({}), now() + if i < 2 { -HOUR } else { i as i64 + 1 }, *EMPTY_TREE);
        trees.push((tree, id));
    }
    for (tree, id) in trees {
        world.project.write(|tx| tx.run("UPDATE changes SET tree = ?1 WHERE id = ?2", (tree, id))).unwrap();
    }
    let found = world.project.goal(goal, 0).unwrap();
    assert_eq!(found.steps.iter().map(|s| s.value.unwrap()).collect::<Vec<_>>(), [880.0, 400.0, 120.0, 100.0]);
    assert_eq!(found.steps.iter().map(|s| s.say.as_str()).collect::<Vec<_>>(), ["That is where it was when you asked.", "Pictures load later", "A little better.", "That is where you want it."]);
    assert_eq!(found.steps[3].state, StepState::Open);
}

#[test]
fn today_tells_what_is_new_since_the_last_visit() {
    let world = World::new();
    let yesterday = now() - 10 * HOUR;
    made_at(&world, "ann", None, "Old news", json!({}), yesterday, *EMPTY_TREE);
    assert_eq!(world.project.look("ben").unwrap(), 0);
    sql(&world, &format!("UPDATE looks SET at = {}", yesterday + HOUR));
    let c = made(&world, "ann", None, "Search finds everything\nIt even forgives typos.\nNot: Ask a server, because it would see your photos", json!({ "proof": [{ "kind": "scene", "blob": Hash::of(b"x"), "type": "text/html" }] }));
    made(&world, "ann", None, "", json!({}));
    let since = world.project.look("ben").unwrap();
    assert_eq!(since, yesterday + HOUR);
    assert_eq!(world.project.look("ben").unwrap(), since, "a visit doesn't end by looking again");
    let today = world.project.today(since).unwrap();
    assert_eq!(today.better.len(), 1);
    let new = &today.better[0];
    assert_eq!((new.id, new.title.as_str(), new.say.as_str()), (c, "Search finds everything", "It even forgives typos."));
    assert_eq!(new.instead.as_deref(), Some("Ask a server, because it would see your photos"));
    assert_eq!(new.proof, Some(Proof::Scene(Hash::of(b"x"))));
    assert!(!today.untouched);
    // What a person brings along from before is no beginning either.
    let fresh = World::new();
    fresh.project.meet(&fresh.person("ben").who, true).unwrap();
    made(&fresh, "ben", None, "", json!({}));
    sql(&fresh, "INSERT INTO tasks (title, spec, priority, state, made_by, wish, people, result, at, updated) VALUES ('As it was', '', 1, 'done', 'ben', '', '', '', 1, 1)");
    assert!(fresh.project.today(0).unwrap().untouched);
}

#[test]
fn what_was_taken_back_and_brought_back_is_there_again() {
    let world = World::with(&[("a.txt", "one\n")]);
    let mut ann = world.agent("ann");
    ann.start("Faster");
    ann.write("a.txt", "two\n");
    ann.ok("land", json!({ "summary": "Two", "why": "Because.", "people": "Search is faster\nTwice as fast." }));
    let better = || world.project.today(0).unwrap().better.into_iter().map(|o| o.id).collect::<Vec<_>>();
    let id = better()[0];
    let said = || world.project.outcome(id).unwrap().say;
    let mut last = id.to_string();
    for is_there in [false, true, false] {
        ann.ok("undo", json!({ "what": last, "why": "Not like this." }));
        last = world.project.read(|view| view.head()).unwrap().id.to_string();
        assert_eq!((better().contains(&id), said().as_str()), (is_there, if is_there { "Twice as fast." } else { "This was taken back." }), "after {last}");
    }
}

#[test]
fn a_question_says_what_happens_without_an_answer() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.person("ben"));
    world.project.meet(&ben.who, true).unwrap();
    let options = json!(["Only here: nothing leaves your Mac", "Everywhere"]);
    ann.ok("say", json!({ "to": "person", "text": "And the old ones?", "options": options }));
    sql(&world, "UPDATE messages SET at = at - 7200000, due = due - 7200000");
    world.project.tick().unwrap();
    let asked = ann.ok("say", json!({ "to": "ben", "text": "Where should your photos be?", "options": options }))["sent"].clone();
    let look = || world.project.today(now() - 3 * HOUR).unwrap().questions;
    assert_eq!(look()[0].answer.as_deref(), Some("Only here"));
    assert_eq!(look()[1].options, [("Only here".into(), "nothing leaves your Mac".into()), ("Everywhere".into(), String::new())]);
    assert!(look()[1].answer.is_none() && look()[1].until > now());
    ben.ok("say", json!({ "to": asked, "text": "Everywhere" }));
    assert_eq!(look()[1].answer.as_deref(), Some("Everywhere"));
    assert!(world.project.said(Place::Today(0)).unwrap().is_empty(), "an answer to a question isn't also something that was said");
}

#[test]
fn what_was_said_about_an_outcome_stands_next_to_it() {
    let world = World::new();
    world.agent("ann").save();
    world.project.meet(&world.person("ben").who, true).unwrap();
    let mine = points(&world, "ben", "C4 “Search finds everything”", "Not my old ones");
    points(&world, "ben", "C41 “Search finds everything”", "Another one of the same name");
    says(&world, "ann", "ben", "They come next.", json!([]), Some(mine), now());
    says(&world, "ben", "", "Is anybody here?", json!([]), None, now());
    says(&world, "ann", "bob", "Between the two of us", json!([]), None, now());
    let texts = |place| world.project.said(place).unwrap().into_iter().map(|s| (s.who.map(|f| f.name).unwrap_or_default(), s.text)).collect::<Vec<_>>();
    let one = [(String::new(), "Not my old ones".to_string()), ("ann".into(), "They come next.".into())];
    assert_eq!(texts(Place::Outcome(ChangeId(4))), one);
    assert_eq!(texts(Place::Today(0)).len(), 4);
}

#[test]
fn an_answer_says_what_it_answers_unless_that_stands_right_above() {
    let world = World::new();
    let (goal, parts) = wish(&world, "write it in rust\nor something really solid", &["It is fast"]);
    let first = says(&world, "ben", "", "Make the title blue", json!([]), None, now());
    let second = points(&world, "ben", "C4 “Tides”", "Bigger please");
    says(&world, "planner", "ben", "It is bigger.", json!([]), Some(second), now());
    let blue = says(&world, "planner", "ben", "It is blue.", json!([]), Some(first), now());
    says(&world, "planner", "ben", "Is it blue enough?", json!([]), Some(blue), now());
    says(&world, "planner", "ben", "All of it.", json!([]), None, now());
    world.project.write(|tx| tx.run("UPDATE messages SET task = ?1 WHERE text = 'All of it.'", (parts[0],))).unwrap();
    let said = world.project.said(Place::Today(0)).unwrap();
    let answers: Vec<_> = said.iter().filter(|s| s.who.is_some()).map(|s| (s.text.as_str(), s.answers.as_str())).collect();
    assert_eq!(answers, [("It is bigger.", ""), ("It is blue.", "Make the title blue"), ("Is it blue enough?", ""), ("All of it.", "write it in rust")]);
    world.project.write(|tx| tx.run("UPDATE messages SET task = ?1 WHERE text = 'All of it.'", (goal,))).unwrap();
    assert_eq!(world.project.said(Place::Goal(goal)).unwrap()[0].answers, "");
}

#[test]
fn a_wish_that_came_true_at_once_is_what_came_of_it() {
    let world = World::new();
    let shown = |parts: usize, proof: &[Value]| {
        let (goal, _) = wish(&world, "Search", &vec!["It finds"; parts]);
        for (i, proof) in proof.iter().enumerate() {
            made(&world, "ann", Some(goal), &format!("Result {i}"), json!({ "proof": [proof] }));
        }
        world.project.write(|tx| tx.run("UPDATE tasks SET state = 'done' WHERE id = ?1", (goal,))).unwrap();
        world.project.goal(goal, 0).unwrap().shown.map(|o| (o.title, o.proof.is_some()))
    };
    let number = json!({ "text": "400 things" });
    // The last one that can be seen, or else the last one.
    assert_eq!(shown(0, &[number.clone(), json!(null)]), Some(("Result 0".into(), true)));
    assert_eq!(shown(0, &[json!(null), json!(null)]), Some(("Result 1".into(), false)));
    assert_eq!(shown(0, &[number.clone(), number.clone(), number]), None);
}

/// Rows for `n` tasks, numbered from 1 as `i`.
fn many(world: &World, n: usize, insert: &str) {
    sql(world, &format!("WITH RECURSIVE all_of(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM all_of WHERE i < {n}) {insert}"));
}

#[test]
fn every_wish_that_came_true_without_a_word_is_news_once() {
    let world = World::new();
    let came_true = |since| (world.project.today(since).unwrap().all, world.project.glance("ben").unwrap().better);
    let done = |world: &World, words: &str| {
        let (id, _) = wish(world, words, &[]);
        world.person("ben").ok("task", json!({ "task": id, "state": "done", "note": "It is there." }));
        id
    };
    let first = done(&world, "A page about tides");
    let since = now();
    std::thread::sleep(std::time::Duration::from_millis(2));
    // What was told already doesn't hide what nobody has heard of.
    for i in 0..21 {
        done(&world, &format!("Wish {i}"));
    }
    assert_eq!((came_true(0), came_true(since)), ((22, 22), (21, 22)));
    assert!(world.project.today(0).unwrap().came_true.len() < 22, "nobody looks at all of them");
    for i in 0..21 {
        let told = done(&world, &format!("Told {i}"));
        made(&world, "ann", Some(told), "It says when to swim", json!({}));
    }
    assert_eq!(came_true(0), (43, 43));
    // Whoever gives an old wish another name, or says once more that it is done, doesn't make it come true again.
    let ben = &mut world.person("ben");
    ben.ok("task", json!({ "task": first, "title": "Tides" }));
    ben.ok("task", json!({ "task": first, "state": "done", "note": "It is there, really." }));
    assert_eq!(came_true(since), (42, 43));
    ben.ok("task", json!({ "task": first, "state": "open" }));
    ben.ok("task", json!({ "task": first, "state": "done", "note": "Now with the moon." }));
    assert_eq!(came_true(since), (43, 43));
}

#[test]
fn words_that_did_not_land_are_no_news_of_a_wish_that_came_true() {
    let world = World::with(&[("a.txt", "one\n")]);
    world.check("true");
    let (id, _) = wish(&world, "A page about tides", &[]);
    let mut ann = world.agent("ann");
    ann.start(&id.to_string());
    ann.write("a.txt", "two\n");
    ann.ok("land", json!({ "summary": "Two", "why": "It is two.", "people": "It shows the tides" }));
    sql(&world, "UPDATE submissions SET state = 'failed'");
    world.person("ben").ok("task", json!({ "task": id, "state": "done", "note": "It was there already." }));
    assert_eq!(world.project.today(0).unwrap().all, 1);
}

#[test]
fn a_wish_with_very_many_parts_is_there_at_once() {
    // Each part with each change would take 2.5 s, and this takes 0.1 s.
    const N: usize = 10_000;
    let world = World::new();
    let (goal, _) = wish(&world, "Everything", &[]);
    made(&world, "ann", None, "", json!({}));
    let columns = "c.hash, c.tree, c.kind, c.agent, c.model, c.submission, c.summary, c.why, c.ruled_out, c.detail";
    many(&world, N, &format!("INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, at, updated) SELECT 't', '', 1, 'done', 'ann', '', {}, 'Part ' || i, '', i, i FROM all_of", goal.0));
    sql(&world, &format!("INSERT INTO changes (id, task, people, at, {}) SELECT 1000000 + t.id, t.id, 'It works', t.at, {columns} FROM tasks t JOIN changes c ON c.id = (SELECT max(id) FROM changes) WHERE t.goal = {}", columns.replace("c.", ""), goal.0));
    let took = |look: &dyn Fn()| (0..3).map(|_| { let begun = std::time::Instant::now(); look(); begun.elapsed() }).min().unwrap();
    let open = took(&|| assert!(world.project.goal(goal, 0).unwrap().steps.iter().any(|s| s.text == format!("Part {N}"))));
    world.person("ben").ok("task", json!({ "task": goal, "state": "done", "note": "All of it." }));
    let today = took(&|| assert_eq!(world.project.today(0).unwrap().all, N));
    assert!(open.max(today) < std::time::Duration::from_secs(1), "{open:?} and {today:?}");
}

#[test]
fn what_is_said_about_a_wish_comes_with_the_wish() {
    let world = World::new();
    let (goal, _) = wish(&world, "please, softer colours", &[]);
    world.agent("ann").save();
    let first = says(&world, "ann", "ben", "They are softer now.", json!([]), None, now());
    let sure = says(&world, "ben", "", "Are you sure?", json!([]), Some(first), now());
    says(&world, "ann", "ben", "Look yourself.", json!([]), Some(sure), now());
    sql(&world, &format!("UPDATE messages SET task = {}", goal.0));
    let abouts = |place| world.project.said(place).unwrap().into_iter().map(|s| s.about + &s.answers).collect::<Vec<_>>();
    // Once is enough: who answers is still talking about the same.
    assert_eq!(abouts(Place::Today(0)), ["please, softer colours", "", ""]);
}

#[test]
fn proof_is_only_what_a_browser_can_show_safely() {
    let world = World::new();
    let blob = Hash::of(b"x");
    let proof = |value: Value| {
        let id = made(&world, "ann", None, "Better", json!({ "proof": [value] }));
        world.project.outcome(id).unwrap().proof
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
    let world = World::new();
    let (goal, parts) = wish(&world, "Search", &["It sees", "It finds"]);
    let (mut ann, mut bob, mut cat) = (world.agent("ann"), world.agent("bob"), world.agent("cat"));
    ann.ok("start", json!({ "what": parts[0] }));
    bob.ok("start", json!({ "what": parts[1] }));
    cat.start("Tidy up");
    world.agent("dan").save();
    for agent in [&mut ann, &mut cat] {
        agent.write("same.rs", &agent.who.name.clone());
        agent.save();
    }
    let team = world.project.team().unwrap();
    let names: Vec<_> = team.at_work.iter().map(|w| (w.face.name.as_str(), w.side)).collect();
    assert_eq!(names, [("ann", Some(Side::Right)), ("cat", Some(Side::Left)), ("bob", None)]);
    assert_eq!((team.at_work[0].does.as_str(), team.at_work[0].goal), ("It sees", Some(goal)));
    assert_eq!(team.at_work[1].does, "");
    assert_eq!(team.free.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["planner", "dan"]);
    assert_eq!(team.wishes, [(goal, "Search".to_string())]);
}

#[test]
fn a_long_wish_keeps_its_beginning_and_never_says_the_opposite() {
    assert_eq!(short("a better place to work, which is for agents, and not just lousy humans", 48), "a better place to work, which is for agents…");
    assert_eq!(short("Rethink all of it, why am I shown code? Rethink everything", 45), "Rethink all of it, why am I shown code?…");
    // A single word at the beginning is no thought yet, and the dot in a number ends none.
    assert_eq!(short("please, make version 2.0 of this so much better", 30), "please, make version 2.0 of…");
    assert_eq!(short("a better place, which is for agents", 15), "a better place…");
    assert_eq!(short("Search", 60), "Search");
    assert_eq!(short(&"🦊".repeat(200), 60), "🦊".repeat(60) + "…");
}

#[test]
fn one_can_go_back_to_what_was_new_and_look_at_what_is_coming() {
    let world = World::new();
    assert!(world.project.moments().unwrap().is_empty());
    let (_, parts) = wish(&world, "a page about tides", &["Any beach you like"]);
    let mut ann = world.agent("ann");
    ann.start("Tides");
    ann.write("index.html", "<h1>High tide at 14:20</h1>");
    ann.save();
    let page: Hash = world.project.read(|view| view.value("SELECT tree FROM workspaces WHERE agent = 'ann'", ())).unwrap().unwrap();
    // Step 6 was nothing that anybody could try, and what nobody notices is no moment either.
    for i in 1..=9 {
        let (people, tree) = (if i == 9 { String::new() } else { format!("Step {i}\nIt works.") }, if i == 6 { *EMPTY_TREE } else { page });
        made_at(&world, "ann", None, &people, json!({}), now(), tree);
    }
    let mut ben = world.agent("bob");
    ben.ok("start", json!({ "what": parts[0] }));
    let moments = world.project.moments().unwrap();
    let names: Vec<&str> = moments.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Step 4", "Step 5", "Step 7", "Now", "Any beach you like, not finished yet"]);
    assert_eq!((moments[0].at.as_deref(), moments[3].at.as_deref(), moments[4].at.as_deref()), (Some("C5"), None, Some("bob")));
}

#[test]
fn what_is_being_made_can_be_tried_before_anything_is_finished() {
    let world = World::new();
    let (goal, _) = wish(&world, "a page about tides", &[]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": goal }));
    assert!(world.project.moments().unwrap().is_empty());
    ann.write("index.html", "<h1>High tide at 14:20</h1>");
    ann.save();
    let moments = world.project.moments().unwrap();
    assert_eq!(moments.iter().map(|m| (m.at.as_deref(), m.name.as_str())).collect::<Vec<_>>(), [(Some("ann"), "“a page about tides”, not finished yet")]);
}

#[test]
fn a_spot_is_for_agents_and_people_see_only_their_words() {
    let world = World::new();
    wish(&world, "a page about tides", &[]);
    for (title, about, text) in [("Tides", "C4 “Tides”, 10% from the left", "Bigger: much"), ("Now", "“Now”", "And”, blue: please"), ("A “b” c", "C4 “A “b” c”", "x"), ("", "nonsense”“", "y")] {
        points(&world, "ben", about, text);
        let said = world.project.said(Place::Today(0)).unwrap().pop().unwrap();
        assert_eq!((said.about.as_str(), said.text.as_str()), (title, text));
    }
}
