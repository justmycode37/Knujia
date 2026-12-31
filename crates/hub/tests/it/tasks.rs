//! Tasks, their parts, and the wishes they come from.

use crate::world::{Agent, World};
use serde_json::{Value, json};

fn task_of(reply: &Value) -> &str {
    reply["task"].as_str().unwrap_or_default().split_once(' ').unwrap_or_default().1
}

fn next(agent: &mut Agent) -> String {
    task_of(&agent.ok("start", json!({}))).into()
}

fn done(agent: &mut Agent) {
    let task = agent.ok("start", json!({}))["task"].as_str().unwrap().split_once(' ').unwrap().0.to_string();
    agent.ok("task", json!({ "task": task, "state": "done", "note": "Nothing to change." }));
}

#[test]
fn the_best_task_comes_first() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    ann.ok("task", json!({ "tasks": [
        { "title": "Ordinary" }, { "title": "Urgent", "first": true }, { "title": "Later", "needs": ["The way"], "first": true }, { "title": "The way" },
    ] }));
    pat.ok("task", json!({ "title": "make it faster" }));
    // What a person wishes for comes before everything that agents thought of.
    assert_eq!(next(&mut ann), "make it faster");
    assert_eq!(next(&mut ben), "Urgent");
    done(&mut ben);
    assert_eq!(next(&mut ben), "Ordinary");
    done(&mut ben);
    // It is needed for the one that waits for it, and nobody gets that before.
    assert_eq!(next(&mut ben), "The way");
    assert_eq!(ann.ok("start", json!({ "what": "T3" }))["nothing"], "T3 Later (waits for T4)");
    done(&mut ben);
    assert_eq!(next(&mut ben), "Later");
}

#[test]
fn a_wish_keeps_its_words_and_its_parts() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "it must never lose anything", "spec": "even if my Mac dies" }));
    let begun = ann.ok("start", json!({}));
    assert!(begun["spec"] == "even if my Mac dies" && begun["wish"].as_str().unwrap().contains("in the words of the person"), "{begun:#}");
    // She splits it, and takes the first part herself.
    let split = ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Write it down" }, { "title": "Read it again" }] }));
    assert_eq!(split["parts"], json!(["T2 Write it down (ready)", "T3 Read it again (ready)"]), "{split:#}");
    let part = ann.ok("start", json!({}));
    assert_eq!((task_of(&part), part["wish"].as_str()), ("Write it down", Some("T1 it must never lose anything\neven if my Mac dies")));
    // What comes up on the way belongs to it too.
    ann.ok("task", json!({ "title": "Also flush it" }));
    done(&mut ann);
    assert_eq!(next(&mut ben), "Read it again");
    done(&mut ben);
    // All parts are done, so somebody makes sure that the wish has come true, also the one who split it.
    assert_eq!(next(&mut ann), "it must never lose anything");
    ann.ok("task", json!({ "task": "T1", "state": "done", "note": "I pulled the plug 100 times." }));
    let news = pat.save()["news"].to_string();
    assert!(news.contains("I pulled the plug 100 times."), "{news}");
}

#[test]
fn a_cancelled_wish_takes_its_parts_along() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "a logo" }));
    ann.ok("start", json!({}));
    ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Draw it" }, { "title": "Colour it" }] }));
    assert_eq!(next(&mut ben), "Draw it");
    pat.ok("task", json!({ "task": "T1", "state": "cancelled", "note": "I found one." }));
    let states = world.project.read(|view| view.column::<String>("SELECT state FROM tasks ORDER BY id", ())).unwrap();
    // Ben is on his part, and hears of it. Nobody begins the other one any more.
    assert_eq!(states, ["cancelled", "taken", "cancelled"]);
}

#[test]
fn one_idea_is_one_task() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Fix the queue");
    let added = ben.ok("task", json!({ "title": "fix the QUEUE" }));
    assert_eq!(added["task"], "T1 Fix the queue (ann is on it, was there already)");
    assert_eq!(ben.ok("start", json!({ "what": "Fix the queue" }))["nothing"], "T1 Fix the queue (ann is on it)");
}

#[test]
fn whoever_wants_what_somebody_has_gets_a_part_of_it() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "a shop" }));
    assert_eq!(next(&mut ann), "a shop");
    // She has split nothing yet, and may still.
    let answer = ben.send("", "start", json!({ "what": "T1" })).unwrap();
    assert!(!answer.until.is_empty());
    ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Shelves" }, { "title": "Till", "needs": ["Shelves"] }] }));
    assert_eq!(next(&mut ann), "Shelves");
    let text = |who: &mut Agent, what: &str| who.ok("start", json!({ "what": what }));
    assert_eq!(text(&mut ben, "T1")["nothing"], "T1 a shop (waits for T2, T3)");
    done(&mut ann);
    assert_eq!(task_of(&text(&mut ben, "T1 a shop")), "Till");
    // Its id is enough, whatever follows. What isn't there is new.
    pat.ok("task", json!({ "title": "a logo" }));
    assert_eq!(task_of(&text(&mut ann, "T4: the logo")), "a logo");
    assert_eq!(task_of(&text(&mut ann, "T99 is a tank")), "T99 is a tank");
    assert!(ann.fails("start", json!({ "what": "T99" })).is("not_found"));
}

#[test]
fn a_goal_and_its_parts_are_one_call() {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    let asked = pat.ok("say", json!({ "text": "I want a shop.\nFor my bread." }))["sent"].clone();
    let added = ann.ok("task", json!({ "asked_in": asked, "tasks": [{ "title": "Shelves" }, { "title": "Till" }] }));
    assert_eq!(added, json!({ "task": "T1 I want a shop. (waits for T2, T3)", "parts": ["T2 Shelves (ready)", "T3 Till (ready)"] }));
    let part = ann.ok("start", json!({}));
    assert_eq!((task_of(&part), &part["wish"]), ("Shelves", &json!("T1 I want a shop.\nFor my bread.")));
}

#[test]
fn a_long_wish_keeps_all_its_words() {
    let mut ann = World::new().agent("ann");
    let words = "Search has to find umlauts, also when somebody writes them as two letters, and it must stay fast\nSee src/search.rs";
    let begun = ann.ok("start", json!({ "what": words }));
    assert_eq!((task_of(&begun).chars().count(), &begun["spec"]), (80, &json!(words)));
}

#[test]
fn nothing_waits_for_itself() {
    let world = World::new();
    let mut ann = world.agent("ann");
    ann.ok("task", json!({ "tasks": [{ "title": "A" }, { "title": "B", "needs": ["a"] }, { "title": "C", "needs": ["T2"] }] }));
    assert!(ann.fails("task", json!({ "task": "T1", "needs": ["T3"] })).is("task_loop"));
    assert!(ann.fails("task", json!({ "tasks": [{ "title": "D", "needs": ["T99"] }] })).is("not_found"));
    // All or nothing.
    assert_eq!(world.project.read(|view| view.value::<i64>("SELECT count(*) FROM tasks", ())).unwrap(), Some(3));
}

#[test]
fn a_task_that_was_given_back_goes_to_somebody_else() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    ann.ok("start", json!({ "what": "One" }));
    ann.write("a.txt", "half\n");
    ann.ok("task", json!({ "task": "T2", "state": "open", "note": "The other half needs a Mac." }));
    // Her directory is on trunk again, and nobody asks her to go on.
    assert_eq!(ann.read("a.txt"), "a\n");
    assert_eq!(next(&mut ann), "");
    let begun = ben.ok("start", json!({}));
    assert_eq!(begun["goes_on_from"], json!({ "agent": "ann", "note": "The other half needs a Mac.", "edited": "a.txt" }));
    assert_eq!(ben.read("a.txt"), "half\n");
    // Nobody takes it away from him, except a person.
    assert!(world.agent("cid").fails("task", json!({ "task": "T2", "state": "cancelled" })).is("not_yours"));
    pat.ok("task", json!({ "task": "T2", "state": "open", "note": "Not now." }));
    let news = ben.save()["news"].to_string();
    assert!(news.contains("isn't yours any more") && news.contains("Not now."), "{news}");
    // When it is something else now, she may be asked again.
    ann.ok("task", json!({ "task": "T2", "spec": "Do it on any machine." }));
    assert_eq!(next(&mut ann), "One");
}

#[test]
fn what_everybody_gives_back_stays_until_something_happens() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.ok("task", json!({ "title": "Too hard" }));
    for who in [&mut ann, &mut ben] {
        assert_eq!(next(who), "Too hard");
        who.ok("task", json!({ "state": "open", "note": "It needs a Mac." }));
    }
    // Nobody passes it round and round.
    assert_eq!((next(&mut ann), next(&mut ben)), ("".into(), "".into()));
    // What happens in the same millisecond has no order.
    let later = || std::thread::sleep(std::time::Duration::from_millis(2));
    later();
    ann.ok("task", json!({ "task": "T2", "spec": "Do it on any machine." }));
    assert_eq!(next(&mut ben), "Too hard");
    ben.ok("task", json!({ "state": "done", "note": "It was there already." }));
    // Somebody sees that it isn't.
    later();
    ann.ok("task", json!({ "task": "T2", "state": "open", "note": "No, it wasn't." }));
    assert_eq!(next(&mut ben), "Too hard");
}

#[test]
fn only_those_it_belongs_to_say_what_became_of_a_task() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "make it faster" }));
    ann.start("Tidy up");
    let says = |who: &mut Agent, task, state| who.call("task", json!({ "task": task, "state": state, "note": "-" })).map(drop);
    assert!(says(&mut ben, "T1", "cancelled").unwrap_err().is("not_yours"));
    assert!(says(&mut ben, "T2", "done").unwrap_err().is("not_yours"));
    says(&mut ann, "T2", "done").unwrap();
    assert!(says(&mut ben, "T2", "open").unwrap_err().is("not_yours"));
    // Whoever is on a wish says when it has come true, but doesn't give it up.
    assert_eq!(next(&mut ben), "make it faster");
    assert!(says(&mut ben, "T1", "cancelled").unwrap_err().is("not_yours"));
    says(&mut ben, "T1", "done").unwrap();
    says(&mut pat, "T1", "cancelled").unwrap();
    // Nor does whoever wrote it down for them.
    let asked = pat.ok("say", json!({ "text": "It should have a dark mode." }))["sent"].clone();
    ann.ok("task", json!({ "asked_in": asked, "title": "Dark mode" }));
    assert!(says(&mut ann, "T3", "cancelled").unwrap_err().is("not_yours"));
}

#[test]
fn what_a_person_asks_for_is_not_lost_in_a_task_that_was_there_already() {
    let world = World::new();
    let (mut ben, mut eva) = (world.agent("ben"), world.agent("eva"));
    ben.ok("task", json!({ "title": "Export", "spec": "As CSV." }));
    ben.ok("start", json!({ "what": "T1" }));
    let words = "I want to take my guest list with me, as a table";
    let mut ann = world.person("ann");
    let sent = ann.ok("say", json!({ "text": words }))["sent"].clone();
    eva.ok("task", json!({ "asked_in": sent, "title": "export", "spec": "With a button." }));
    let row = || world.column("SELECT wish || '|' || spec || '|' || agent FROM tasks");
    assert_eq!(row(), [format!("{words}|As CSV.\nWith a button.|ben")], "one task, and it is theirs");
    assert!(ben.news().contains(words));
    // The same again adds nothing, and another wish stands next to the first.
    ann.ok("task", json!({ "title": "Export", "spec": "As CSV." }));
    ann.ok("task", json!({ "title": "Export", "spec": "And for my phone" }));
    let wish = world.column("SELECT wish FROM tasks").remove(0);
    assert!(wish.starts_with(words) && wish.ends_with("And for my phone"), "{wish}");
}
