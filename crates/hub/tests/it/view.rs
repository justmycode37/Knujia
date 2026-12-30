//! What people see of a project, without HTML.

use crate::world::World;
use knujia_core::ids::*;
use knujia_core::policy::{Check, Measure, Policy};
use knujia_core::time::{Millis, now};
use knujia_core::{Hash, objects::EMPTY_TREE};
use knujia_hub::project::NewChange;
use knujia_hub::view::*;
use serde_json::{Value, json};

const HOUR: Millis = 3_600_000;

/// Something that has landed for a task.
fn made(world: &World, agent: &str, task: Option<TaskId>, people: &str, detail: Value) -> ChangeId {
    made_at(world, agent, task, people, detail, now(), *EMPTY_TREE)
}

fn made_at(world: &World, agent: &str, task: Option<TaskId>, people: &str, detail: Value, at: Millis, tree: Hash) -> ChangeId {
    let detail = detail.as_object().cloned().unwrap_or_default();
    world.project.write(|tx| Ok(tx.add_change(NewChange { agent: agent.into(), task, people: people.into(), detail, at: Some(at), tree, ..NewChange::default() })?.id)).unwrap()
}

fn sql(world: &World, sql: &str) {
    world.project.write(|tx| tx.run(sql, ())).unwrap();
}

fn says(world: &World, from: &str, to: &str, text: &str, options: Value, reply_to: Option<MessageId>, at: Millis) -> MessageId {
    let row = (from, to, text, options.to_string(), reply_to, at);
    MessageId(world.project.write(|tx| tx.insert("INSERT INTO messages (sender, target, text, options, reply_to, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", row)).unwrap())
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
    let line = &reply["tasks"][0];
    line["id"].as_str().or_else(|| line.as_str()?.split_whitespace().next()).unwrap_or_else(|| panic!("no task in {reply}"))
}

fn states(goal: &Goal) -> Vec<(StepState, &str)> {
    goal.steps.iter().map(|s| (s.state, s.text.as_str())).collect()
}

#[test]
fn a_wish_shows_its_steps_in_the_words_of_people() {
    let world = World::new();
    let (goal, parts) = wish(&world, "I want to search my photos by what is on them", &["It knows what is on a photo", "You type and it finds", "It works without internet"]);
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "take": parts[0] }));
    ann.write("eyes.rs", "fn see() {}");
    ann.ok("land", json!({ "summary": "Add see() to eyes.rs", "why": "x", "people": "It recognises 400 things.\nEven a dog behind a fence." }));
    world.agent("bob").ok("start", json!({ "take": parts[1] }));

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
    ann.ok("start", json!({ "take": goal }));
    assert_eq!((states(&look()), look().steps[0].say.as_str()), (vec![(StepState::Now, "")], "ann is at it."));
    ann.write("a.rs", "fast");
    ann.land("Cache parse() in a.rs");
    assert!(look().reached);
    assert_eq!((states(&look()), look().steps[0].say.as_str()), (vec![(StepState::Done, "")], "It is there."));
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
    ann.ok("start", json!({ "take": parts[0] }));
    ann.write("undo.rs", "1");
    ann.ok("land", json!({ "summary": "s", "why": "w", "more": true }));
    sql(&world, "UPDATE submissions SET state = 'failed', people = 'Undo works in the list'");
    let found = world.project.goal(goal, 0).unwrap();
    assert_eq!(states(&found)[0], (StepState::Failed, "Undo works in the list"));
    assert_eq!(found.steps[0].say, "ann tried it, but it didn’t hold. So you didn’t get it.");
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
    let check = Check { name: "open".into(), run: "./open".into(), timeout_s: 60, paths: vec![], measure, offline: false };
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
    assert!(!today.untouched && World::new().project.today(0).unwrap().untouched);
}

#[test]
fn a_question_says_what_happens_without_an_answer() {
    let world = World::new();
    world.agent("ann").save();
    world.project.meet(&world.person("ben").who, true).unwrap();
    let options = json!(["Only here: nothing leaves your Mac", "Everywhere"]);
    let asked = says(&world, "ann", "ben", "Where should your photos be?", options.clone(), None, now());
    says(&world, "ann", "person", "And the old ones?", options, None, now() - 2 * HOUR);
    let look = || world.project.today(now() - 3 * HOUR).unwrap().questions;
    assert_eq!(look()[0].options, [("Only here".into(), "nothing leaves your Mac".into()), ("Everywhere".into(), String::new())]);
    assert!(look()[0].answer.is_none() && look()[0].until > now());
    let silent = look()[1].answer.clone().unwrap();
    assert!(silent.silent && silent.text == "Only here");
    says(&world, "ben", "ann", "Everywhere", json!([]), Some(asked), now());
    let answer = look()[0].answer.clone().unwrap();
    assert!(!answer.silent && answer.text == "Everywhere");
    assert!(world.project.said(Place::Today(0)).unwrap().is_empty(), "an answer to a question isn't also something that was said");
}

#[test]
fn what_was_said_about_an_outcome_stands_next_to_it() {
    let world = World::new();
    world.agent("ann").save();
    world.project.meet(&world.person("ben").who, true).unwrap();
    let mine = says(&world, "ben", "", &about("Search finds everything", "", "Not my old ones"), json!([]), None, now());
    says(&world, "ann", "ben", "They come next.", json!([]), Some(mine), now());
    says(&world, "ben", "", "Is anybody here?", json!([]), None, now());
    says(&world, "ann", "bob", "Between the two of us", json!([]), None, now());
    let texts = |place| world.project.said(place).unwrap().into_iter().map(|s| (s.who.map(|f| f.name).unwrap_or_default(), s.text)).collect::<Vec<_>>();
    let one = [(String::new(), "Not my old ones".to_string()), ("ann".into(), "They come next.".into())];
    assert_eq!(texts(Place::Outcome("Search finds everything")), one);
    assert_eq!(texts(Place::Today(0)).len(), 3);
}

#[test]
fn what_is_said_about_a_wish_comes_with_the_wish() {
    let world = World::new();
    let (goal, _) = wish(&world, "please, softer colours", &[]);
    let first = says(&world, "ann", "ben", "They are softer now.", json!([]), None, now());
    let sure = says(&world, "ben", "", "Are you sure?", json!([]), Some(first), now());
    says(&world, "ann", "ben", "Look yourself.", json!([]), Some(sure), now());
    sql(&world, &format!("UPDATE messages SET task = {}", goal.0));
    let abouts = |place| world.project.said(place).unwrap().into_iter().map(|s| s.about).collect::<Vec<_>>();
    // Once is enough: who answers is still talking about the same.
    assert_eq!(abouts(Place::Today(0)), ["“please, softer colours”", "", ""]);
}

#[test]
fn proof_is_only_what_a_browser_can_show_safely() {
    let world = World::new();
    let blob = Hash::of(b"x");
    let proof = |value: Value| {
        let id = made(&world, "ann", None, "Better", json!({ "proof": [value] }));
        world.project.outcome(id).unwrap().proof
    };
    assert_eq!(proof(json!({ "kind": "number", "text": "2 ms", "before": { "text": "1.4 s" } })), Some(Proof::Race("1.4 s".into(), "2 ms".into())));
    assert_eq!(proof(json!({ "kind": "number", "text": "400 things" })), Some(Proof::Number("400 things".into())));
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
    ann.ok("start", json!({ "take": parts[0] }));
    bob.ok("start", json!({ "take": parts[1] }));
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
    assert_eq!(team.at_work[1].does, "looks after what nobody sees");
    assert_eq!(team.free.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["planner", "dan"]);
    assert_eq!(team.wishes, [(goal, "Search".to_string())]);
}

#[test]
fn long_wishes_keep_their_beginning_and_their_end() {
    let long = "I want to be able to look for a photo by what is on it without having to be online at all";
    let cut = short(long, 60);
    assert!(cut.chars().count() <= 60 && cut.starts_with("I want to be able") && cut.ends_with("online at all"), "{cut}");
    assert_eq!(short("Search", 60), "Search");
    short(&"🦊".repeat(200), 60);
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
    ben.ok("start", json!({ "take": parts[0] }));
    let moments = world.project.moments().unwrap();
    let names: Vec<&str> = moments.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Step 4", "Step 5", "Step 7", "Now", "Any beach you like, not finished yet"]);
    assert_eq!((moments[0].at.as_deref(), moments[3].at.as_deref(), moments[4].at.as_deref()), (Some("C5"), None, Some("bob")));
}

#[test]
fn a_spot_is_for_agents_and_people_see_only_their_words() {
    let world = World::new();
    wish(&world, "a page about tides", &[]);
    for (title, spot, text) in [("Tides", "10% from the left", "Bigger: much"), ("Tides", "", "And”, blue: please"), ("A “b” c", "", "x")] {
        says(&world, "ben", "", &about(title, spot, text), json!([]), None, now());
        let said = world.project.said(Place::Today(0)).unwrap().pop().unwrap();
        assert_eq!((said.about.as_str(), said.text.as_str()), (title, text));
    }
}
