//! Tasks, their parts, and the wishes they come from.

use super::crash::finish;
use super::storm::{Dice, storms};
use super::world::{Agent, World};
use serde_json::{Value, json};
use std::time::Duration;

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
fn what_a_person_has_done_themselves_is_no_wish_that_came_true() {
    let world = World::new();
    let mut pat = world.person("pat");
    pat.write("a.txt", "a\n");
    pat.land("p as it was when it came to Knujia");
    assert_eq!(world.count("SELECT count(*) FROM tasks WHERE wish <> ''"), 0);
    pat.ok("task", json!({ "title": "it must never lose anything" }));
    assert_eq!(world.column("SELECT wish FROM tasks WHERE wish <> ''"), ["it must never lose anything"]);
}

#[test]
fn a_wish_keeps_its_words_and_its_parts() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "it must never lose anything", "spec": "even if my Mac dies" }));
    let begun = ann.ok("start", json!({}));
    assert!(begun["spec"] == "even if my Mac dies" && begun["wish"].as_str().unwrap().contains("own words"), "{begun:#}");
    // She splits it, and takes the first part herself.
    let split = ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Write it down" }, { "title": "Read it again" }] }));
    assert_eq!(split["parts"], json!(["T2 Write it down (ready)", "T3 Read it again (ready)"]), "{split:#}");
    let part = ann.ok("start", json!({}));
    assert_eq!((task_of(&part), part["wish"].as_str()), ("Write it down", Some("T1 it must never lose anything\neven if my Mac dies")));
    // What comes up on the way belongs to it too.
    ann.ok("task", json!({ "title": "Also flush it" }));
    done(&mut ann);
    assert_eq!((next(&mut ann), next(&mut ben)), ("Read it again".into(), "Also flush it".into()));
    done(&mut ann);
    // All parts are done, so somebody makes sure that the wish has come true, also the one who split it.
    assert_eq!(next(&mut ann), "it must never lose anything");
    ann.ok("task", json!({ "task": "T1", "state": "done", "note": "I pulled the plug 100 times." }));
    let news = pat.save()["news"].to_string();
    assert!(news.contains("I pulled the plug 100 times."), "{news}");
}

/// Pat wishes for a shop, and ann has edits for it while others can take its parts.
fn shop() -> (World, Agent, Agent) {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    pat.ok("task", json!({ "title": "a shop" }));
    ann.ok("start", json!({ "what": "T1" }));
    ann.write("base.rs", "fn base() {}");
    ann.ok("task", json!({ "tasks": [{ "title": "Shelves" }, { "title": "Till" }] }));
    (world, ann, pat)
}

const STATES: &str = "SELECT id || ' ' || state FROM tasks ORDER BY id";

#[test]
fn nobody_waits_for_what_was_cancelled() {
    let (world, mut ann, mut pat) = shop();
    let cancel = |id: &str| json!({ "task": id, "state": "cancelled", "note": "Nobody needs it." });
    let mut ben = world.agent("ben");
    ben.ok("task", json!({ "title": "Lights", "needs": ["T3"] }));
    ann.ok("task", cancel("T2"));
    ann.ok("task", cancel("T3"));
    let begun = ben.ok("start", json!({}));
    assert_eq!(task_of(&begun), "Lights");
    let news = begun.to_string().replace("\\\"", "\"");
    assert!(news.contains("T4 \"Lights\" doesn't wait for T3 any more, which was cancelled: Nobody needs it."), "{news}");
    ann.land("All of it");
    assert_eq!(world.column(STATES), ["1 done", "2 cancelled", "3 cancelled", "4 taken"]);
    assert!(pat.save()["news"].to_string().contains("All of it"));
}

#[test]
fn what_a_person_has_closed_stays_closed_when_the_last_of_it_lands() {
    let (world, mut ann, mut pat) = shop();
    world.rules(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({ "what": "T3" }));
    ann.ok("land", json!({ "summary": "The base", "why": "x" }));
    let reply = pat.ok("task", json!({ "task": "T1", "state": "done", "note": "That is enough for me." }));
    assert_eq!(reply["on_the_way"], "S1", "{reply:#}");
    // Nobody has begun with the shelves, and ben goes on.
    let now = ["1 done", "2 cancelled", "3 taken"];
    assert_eq!(world.column(STATES), now);
    let _line = world.line();
    ben.ok("start", json!({ "what": "S1" }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    assert_eq!((world.column(STATES), world.trunk().contains_key("base.rs")), (now.map(String::from).to_vec(), true));
}

/// Ann says that the wish has come true, whatever others still do for it, as soon as her last step
/// has landed. Ben sends that back.
fn said_too_early() -> (World, Agent, Agent) {
    let (world, mut ann, _) = shop();
    world.rules(json!({ "approvals": 1 }));
    ann.ok("land", json!({ "summary": "The base", "why": "x" }));
    let said = ann.ok("task", json!({ "task": "T1", "state": "done", "note": "It needs no more." }));
    assert_eq!(said["next"], "The task is done when S1 has landed.", "{said:#}");
    let mut ben = world.agent("ben");
    ben.ok("start", json!({ "what": "S1" }));
    ben.ok("review", json!({ "verdict": "changes", "text": "Where is the door?" }));
    (world, ann, ben)
}

#[test]
fn a_wish_whose_last_step_fails_still_waits_for_its_parts() {
    let (_world, mut ann, _) = said_too_early();
    let back = ann.ok("task", json!({ "task": "T1", "state": "open", "note": "I have to go." }));
    assert_eq!(back["task"], "T1 a shop (waits for T2, T3)");
}

#[test]
fn whoever_has_said_that_it_is_done_says_it_once() {
    let (world, mut ann, mut ben) = said_too_early();
    let _line = world.line();
    ann.write("base.rs", "fn base() {} fn door() {}");
    ann.ok("land", json!({ "summary": "The base with a door", "why": "x" }));
    ben.ok("start", json!({ "what": "S2" }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    assert_eq!(world.column(STATES), ["1 done", "2 open", "3 open"]);
}

#[test]
fn what_a_person_has_closed_stays_closed_when_the_last_of_it_comes_back() {
    for (word, how) in ["done", "cancelled"].into_iter().flat_map(|word| ["failed", "collided", "changes"].map(|how| (word, how))) {
        let world = World::with(&[("a.txt", "0\n")]);
        let run = if how == "failed" { "grep -q 0 a.txt" } else { "true" };
        world.rules(json!({ "checks": [{ "name": "test", "run": run }], "approvals": u32::from(how == "changes") }));
        let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
        if how == "collided" {
            ben.start("Other");
            ben.write("a.txt", "2\n");
            ben.land("Two");
        }
        ann.start("One");
        ann.write("a.txt", "1\n");
        ann.land("One");
        let one = "SELECT 'T' || id || ' ' || state || ' ' || result FROM tasks WHERE title = 'One'";
        let id = world.column(one)[0].split(' ').next().unwrap().to_string();
        let mine = "SELECT state FROM submissions WHERE agent = 'ann'";
        if how == "changes" {
            ben.ok("start", json!({ "what": "S2" }));
        }
        pat.ok("task", json!({ "task": id, "state": word, "note": "Enough." }));
        let _line = (how != "changes").then(|| world.line());
        if how == "changes" && word == "done" {
            ben.ok("review", json!({ "verdict": "changes", "text": "No." }));
        }
        world.settled();
        // What is cancelled is taken back at once, so nothing of it can come back.
        assert_eq!(world.column(mine), [if word == "done" { how } else { "withdrawn" }], "{word} {how}");
        assert_eq!(world.column(one), [format!("{id} {word} Enough.")], "{word} {how}");
        assert!(!ben.ok("start", json!({}))["task"].to_string().contains("One"), "{word} {how}");
        let news = ann.news();
        assert!(word == "cancelled" || news.contains(&format!("{id} is done, so nobody goes on with it.")), "{how}: {news}");
        let told = pat.news();
        assert_eq!(told.contains(&format!("You closed {id} \"One\", and the last of it didn't work, so it isn't there: One.")), word == "done", "{word} {how}: {told}");
        // Whoever wants it after all says so, and goes on with what was there.
        pat.ok("task", json!({ "task": id, "state": "open" }));
        let begun = ann.ok("start", json!({ "what": id }));
        assert!(ann.read("a.txt").contains('1'), "{word} {how}: {begun:#}");
    }
}

/// However a wish is taken apart, it ends once, and nobody is left waiting.
#[test]
fn every_wish_comes_true_once_or_is_given_up() {
    storms().for_each(wishes);
}

fn wishes(seed: u64) {
    let world = World::new();
    let (mut dice, mut pat) = (Dice(seed), world.person("pat"));
    let mut team: Vec<Agent> = ["ann", "ben", "cid"].iter().map(|name| world.agent(name)).collect();
    let line = world.line();
    let mut closed = vec![];
    let never_open = |closed: &[String], when: &str| {
        for id in closed {
            assert_eq!(world.count(&format!("SELECT count(*) FROM tasks WHERE id = {id} AND state = 'open'")), 0, "seed {seed}, {when}: T{id} was closed: {:#?}", world.column("SELECT kind || ' ' || agent || ' ' || about || ' ' || text FROM events ORDER BY id"));
        }
    };
    pat.ok("task", json!({ "title": "wish 0" }));
    for step in 1..120 {
        let all = world.count("SELECT count(*) FROM tasks") as usize;
        let any = (dice.roll(all) + 1).to_string();
        let at = dice.roll(team.len());
        let who = &mut team[at];
        let state = |state: &str| json!({ "state": state, "note": format!("said in step {step}") });
        let of = |state: &str| json!({ "task": any, "state": state, "note": format!("said in step {step}") });
        // Much of that is refused, such as closing what is somebody else's.
        match dice.roll(16) {
            0..=3 => _ = who.call("start", json!({})),
            4 => _ = who.call("start", json!({ "what": format!("T{any}") })),
            5..=7 => who.write(&format!("{step}.txt"), "new\n"),
            8 | 9 => _ = who.call("land", json!({ "summary": format!("step {step}"), "why": "-", "more": dice.roll(2) == 0 })),
            10 => {
                let parts: Vec<Value> = (0..=dice.roll(3)).map(|n| json!({ "title": format!("part {step}.{n}") })).collect();
                _ = who.call("task", json!({ "tasks": parts }));
            }
            11 => _ = who.call("task", state(["done", "open"][dice.roll(2)])),
            12 => _ = who.call("task", of("cancelled")),
            // Whoever changes their mind about something that is over hears of it again.
            13 if world.count(&format!("SELECT count(*) FROM tasks WHERE id = {any} AND state IN ('open', 'taken')")) == 0 => {}
            13 if dice.roll(3) == 0 => _ = pat.call("task", of("cancelled")),
            13 => {
                if pat.call("task", of("done")).is_ok() {
                    closed.push(any.clone());
                }
            }
            14 if all < 30 => _ = pat.call("task", json!({ "title": format!("wish {step}") })),
            14 => world.time_out(),
            _ => world.rules(json!({ "approvals": dice.roll(2) })),
        }
        never_open(&closed, &format!("step {step}"));
    }
    // What all of them have given back waits for somebody new.
    team.push(world.agent("dan"));
    let mut rounds = 0;
    loop {
        assert!(rounds < 200, "seed {seed}: this never ends: {:?}", world.column(STATES));
        // Asked first: what lands while they look may bring something new.
        let quiet = world.count("SELECT count(*) FROM submissions WHERE state = 'open'") == 0;
        let more = team.iter_mut().map(finish).filter(|more| *more).count();
        never_open(&closed, "the end");
        if more == 0 && quiet {
            break;
        }
        rounds += u32::from(quiet);
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(line);
    let story = "SELECT kind || ' ' || agent || ' ' || about || ' ' || text FROM events ORDER BY id";
    assert_eq!(world.column("SELECT 'T' || id || ' ' || title FROM tasks WHERE state IN ('open', 'taken')"), [""; 0], "seed {seed}: {:#?}", world.column(story));
    let told = "SELECT 'T' || id || ' ' || state FROM tasks t WHERE wish <> '' AND (SELECT count(*) FROM events WHERE kind = 'reached' AND about = 'T' || t.id) NOT IN (1, state = 'done')";
    assert_eq!(world.column(told), [""; 0], "seed {seed}: {:#?}", world.column(story));
}

#[test]
fn a_wish_has_not_come_true_before_its_parts_are_done() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    let parts = |names: [&str; 2]| json!({ "tasks": names.map(|name| json!({ "title": name })) });
    pat.ok("task", json!({ "title": "a shop" }));
    ann.ok("start", json!({}));
    // The first step has landed. She doesn't have to say whose parts they are.
    ann.write("base.rs", "fn base() {}");
    ann.ok("land", json!({ "summary": "The base", "why": "x", "more": true }));
    let split = ann.ok("task", parts(["Shelves", "Till"]));
    assert_eq!((&split["task"], &split["parts"][0]), (&json!("T1 a shop (waits for T2, T3)"), &json!("T2 Shelves (ready)")), "{split:#}");
    assert_eq!(next(&mut ann), "Shelves");
    assert_eq!(next(&mut ben), "Till");
    done(&mut ben);
    done(&mut ann);
    assert_eq!(next(&mut ann), "a shop");
    // And now she has edits of her own for it, which land while others are on the parts.
    ann.write("sign.rs", "fn sign() {}");
    ann.ok("task", parts(["Lights", "Music"]));
    ann.ok("land", json!({ "summary": "A sign", "why": "x" }));
    let state = || world.project.read(|view| view.column::<String>("SELECT state FROM tasks WHERE id = 1", ())).unwrap();
    assert_eq!(state(), ["open"]);
    assert_eq!(next(&mut ann), "Lights");
    assert_eq!(next(&mut ben), "Music");
    done(&mut ann);
    done(&mut ben);
    assert_eq!(next(&mut ben), "a shop");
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
    // Also if the words are so long that only their beginning is the title.
    let long = "Find out why the queue forgets what was put into it while another one empties it, and repair that";
    ann.start(long);
    let nothing = ben.ok("start", json!({ "what": long }))["nothing"].to_string();
    assert!(nothing.contains("ann is on it"), "{nothing}");
}

#[test]
fn whoever_wants_what_somebody_has_gets_a_part_of_it() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "a shop" }));
    assert_eq!(next(&mut ann), "a shop");
    // She has split nothing yet.
    assert_eq!(ben.ok("start", json!({ "what": "T1" }))["nothing"], "T1 a shop (ann is on it)");
    ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Shelves" }, { "title": "Till", "needs": ["Shelves"] }] }));
    let text = |who: &mut Agent, what: &str| who.ok("start", json!({ "what": what }));
    assert_eq!(task_of(&text(&mut ann, "Shelves")), "Shelves");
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
fn of_many_parts_a_goal_says_only_what_they_did() {
    let world = World::new();
    let mut ann = world.agent("ann");
    for parts in [3, 4] {
        let tasks: Vec<Value> = (0..parts).map(|n| json!({ "title": format!("Part {n} of {parts}") })).collect();
        ann.ok("task", json!({ "title": format!("All {parts}"), "tasks": tasks }));
        for _ in 0..parts {
            let part = next(&mut ann);
            ann.write(&part, "done\n");
            ann.land(&part);
        }
        let builds_on = ann.ok("start", json!({}))["builds_on"].clone();
        assert_eq!((builds_on.as_array().unwrap().len(), builds_on.to_string().contains("Because.")), (parts, parts == 3), "{builds_on:#}");
        ann.ok("task", json!({ "state": "done", "note": "All of it." }));
    }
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
    assert!(ann.fails("task", json!({ "task": "T1", "needs": ["T3"] })).is("bad_input"));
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
    for (who, before) in [(&mut ann, Value::Null), (&mut ben, json!({ "agent": "ann", "note": "It needs a Mac." }))] {
        let begun = who.ok("start", json!({}));
        // Whoever comes next hears why, also if nothing was edited.
        assert_eq!((&begun["task"], &begun["goes_on_from"]), (&json!("T2 Too hard"), &before));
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

/// One agent alone took something back because its person had asked for that. The old wish was open
/// again, and ten agents after it looked at it and could do nothing.
#[test]
fn a_wish_ends_with_the_word_of_its_person_whoever_passes_it_on() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "Round to 10 cents" }));
    pat.ok("task", json!({ "title": "Show a total" }));
    assert_eq!(next(&mut ann), "Round to 10 cents");
    ann.write("a.txt", "rounded\n");
    ann.land("Rounded");
    ben.ok("show", json!({}));
    let hint = ann.ok("say", json!({ "to": "ben", "text": "It rounds now." }))["sent"].clone();
    std::thread::sleep(std::time::Duration::from_millis(2));
    pat.ok("task", json!({ "title": "Take the rounding back" }));
    ann.start("T4");
    ben.ok("undo", json!({ "what": "C3", "why": "The numbers were wrong." }));
    let news = ann.news();
    assert!(news.contains("T2 is open again. If your person has taken it back themselves, name the task or message where they did"), "{news}");
    // An agent's own opinion isn't enough, nor what was said before, nor what another agent says.
    for note in ["Nobody needs it.", "T1 is over.", "T2", hint.as_str().unwrap(), "M99, T99"] {
        assert!(ann.fails("task", json!({ "task": "T2", "state": "cancelled", "note": note })).is("not_yours"), "{note}");
    }
    ann.ok("task", json!({ "task": "T2", "state": "cancelled", "note": "They took it back in T4." }));
    ann.ok("task", json!({ "task": "T4", "state": "done", "note": "C4" }));
    // The same goes for a question to them, once it has its answer.
    assert_eq!(next(&mut ben), "Show a total");
    let asked = ben.ok("say", json!({ "to": "person", "text": "Is a total still useful without rounding?", "options": ["No", "Yes"] }))["sent"].clone();
    let give_up = json!({ "task": "T3", "state": "cancelled", "note": asked });
    assert!(ben.fails("task", give_up.clone()).is("not_yours"));
    ben.ok("task", json!({ "state": "open", "note": "It waits for an answer." }));
    // Until then nobody is sent there.
    assert_eq!((next(&mut ann), next(&mut ben)), ("".into(), "".into()));
    pat.ok("say", json!({ "to": asked, "text": "No" }));
    assert_eq!(ann.ok("start", json!({ "what": "T3" }))["goes_on_from"]["note"], "It waits for an answer.");
    ann.ok("task", give_up);
    assert_eq!(world.column("SELECT state FROM tasks ORDER BY id"), ["done", "cancelled", "cancelled", "done"]);
}

/// Somebody could make a new wish of old words, or ask at night and take silence for a yes.
#[test]
fn neither_old_words_nor_silence_end_a_wish() {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    let before = pat.ok("say", json!({ "text": "Make it blue." }))["sent"].clone();
    std::thread::sleep(std::time::Duration::from_millis(2));
    pat.ok("task", json!({ "title": "Make it green" }));
    ann.ok("task", json!({ "title": "Blue", "asked_in": before }));
    let give_up = |ann: &mut Agent, note: &Value| ann.fails("task", json!({ "task": "T1", "state": "cancelled", "note": note })).is("not_yours");
    assert!(give_up(&mut ann, &json!("T2")));
    ann.ok("task", json!({ "state": "done", "note": "It is blue." }));
    assert_eq!(next(&mut ann), "Make it green");
    let asked = ann.ok("say", json!({ "to": "person", "text": "Is green still right?", "options": ["No", "Yes"] }))["sent"].clone();
    ann.ok("task", json!({ "state": "open", "note": "It waits for an answer." }));
    assert_eq!(next(&mut ann), "");
    // Nobody says anything for an hour. She can go on with it then, but it is still wished for.
    world.project.write(|tx| tx.run("UPDATE messages SET due = 0 WHERE due IS NOT NULL", ()).map(drop)).unwrap();
    world.project.tick().unwrap();
    assert!(give_up(&mut ann, &asked));
    assert_eq!(next(&mut ann), "Make it green");
    ann.ok("task", json!({ "state": "open", "note": "It still does." }));
    assert_eq!(next(&mut ann), "");
    pat.ok("say", json!({ "to": asked, "text": "No" }));
    assert_eq!(next(&mut ann), "Make it green");
    ann.ok("task", json!({ "task": "T1", "state": "cancelled", "note": asked }));
}

/// It took ten: the files still had it, nobody said what becomes of the two wishes, and what comes
/// next had to be asked for.
#[test]
fn taking_back_what_somebody_wished_for_takes_three_calls() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    for title in ["Round it", "Take the rounding back", "Show a total"] {
        pat.ok("task", json!({ "title": title }));
    }
    assert_eq!(next(&mut ann), "Round it");
    ann.write("a.txt", "rounded\n");
    assert_eq!(task_of(&ann.land("Rounded")["yours_now"]), "Take the rounding back");
    let undone = ann.ok("undo", json!({ "what": "C3", "why": "The numbers were wrong." }));
    assert_eq!((&undone["landed"], &undone["your_files"], ann.read("a.txt")), (&json!("C4"), &json!("without C3 now"), "a\n".into()));
    assert_eq!(undone["next"], "If that was all of T3: task --state done --note C4.");
    assert!(undone["news"].to_string().contains("T2 is open again. If T3 asks for that: task T2 --state cancelled --note T3."), "{undone:#}");
    ann.ok("task", json!({ "task": "T2", "state": "cancelled", "note": "T3" }));
    // Also if the answer gets lost on its way.
    let done = json!({ "state": "done", "note": "C4" });
    let lost = ann.lost("c1", "task", done.clone())["yours_now"].clone();
    assert_eq!((task_of(&lost), &ann.again("c1", "task", done)["yours_now"]), ("Show a total", &lost));
}

#[test]
fn a_wish_that_came_after_an_undo_did_not_ask_for_it() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    pat.ok("task", json!({ "title": "Round it" }));
    assert_eq!(next(&mut ann), "Round it");
    ann.write("a.txt", "rounded\n");
    ann.land("Rounded");
    world.check("true");
    ann.ok("undo", json!({ "what": "C3", "why": "The numbers were wrong." }));
    std::thread::sleep(std::time::Duration::from_millis(2));
    pat.ok("task", json!({ "title": "Paint the door" }));
    assert_eq!(next(&mut ann), "Paint the door");
    let _line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("T2 is open again. If your person has taken it back themselves"), "{news}");
}

#[test]
fn a_task_that_was_left_before_anything_was_done_can_be_begun_after_all() {
    let world = World::new();
    let mut ann = world.agent("ann");
    ["Paint", "Lamp", "T1"].into_iter().for_each(|what| _ = ann.start(what));
    assert_eq!(world.column("SELECT state || ' ' || result FROM tasks ORDER BY id"), ["taken ", "cancelled It was left before anything was done."]);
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

#[test]
fn an_agent_without_a_task_that_makes_exactly_one_is_on_it_at_once() {
    let world = World::new();
    let sent = world.person("pat").ok("say", json!({ "text": "Export as JSON instead of CSV." }))["sent"].clone();
    let mut ann = world.agent("ann");
    ann.ok("start", json!({}));
    for (new, title) in [(json!({ "title": "Remove" }), "Remove"), (json!({ "asked_in": sent, "title": "Export as JSON" }), "Export as JSON")] {
        // What she has edited already is the beginning of it.
        ann.write("export.py", title);
        let made = ann.ok("task", new);
        assert!(made["task"].as_str().unwrap().contains("ann is on it") && made["next"].as_str().unwrap().contains("Started"), "{made:#}");
        ann.write("more.py", title);
        assert!(ann.land(title)["landed"].is_string());
        assert_eq!(world.column(&format!("SELECT state FROM tasks WHERE title = '{title}'")), ["done"]);
    }
    assert_eq!(world.count("SELECT count(*) FROM tasks"), 2);
}

#[test]
fn a_plan_begins_nothing() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    let parts = json!([{ "title": "Walls" }, { "title": "Roof" }]);
    ann.ok("task", json!({ "tasks": parts }));
    ann.ok("task", json!({ "title": "House", "tasks": parts }));
    ann.ok("task", json!({ "title": "Garden", "needs": ["Walls"] }));
    world.person("pat").ok("task", json!({ "title": "Fence" }));
    ann.ok("task", json!({ "title": "Fence" }));
    assert_eq!(world.count("SELECT count(*) FROM tasks WHERE state != 'open'"), 0);
    // Whoever is on something notes the next thing, and what nobody has begun stays there.
    ann.ok("task", json!({ "title": "Paint" }));
    let later = ann.ok("task", json!({ "title": "Lamp" }));
    assert!(later.get("next").is_none(), "{later:#}");
    ann.start("Lamp");
    assert_eq!(world.column("SELECT title FROM tasks WHERE state = 'taken'"), ["Lamp"]);
    ben.start("Paint");
}

#[test]
fn naming_a_task_never_waits_and_nothing_is_begun_twice() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Fix totals");
    let answer = ben.send("", "start", json!({ "what": "fix totals" })).unwrap();
    assert!(answer.until.is_empty(), "once it is done, another look would begin it anew");
    assert_eq!(answer.reply.get("nothing"), Some(&json!("T1 Fix totals (ann is on it)")));
    ann.write("a.txt", "a\n");
    ann.land("Totals are right");
    let over = ben.fails("start", json!({ "what": "T1" }));
    assert!(over.is("over") && over.message.contains("Totals are right"), "{over:?}");
    assert_eq!(world.count("SELECT count(*) FROM tasks"), 1);
}

#[test]
fn a_task_that_somebody_only_looked_at_is_free_for_the_others() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.ok("task", json!({ "tasks": [{ "title": "Left alone" }] }));
    for title in ["Left alone", "Only an idea", "Has a note", "Has edits", "Has landed a step", "A goal"] {
        ann.start(title);
        match title {
            "Has a note" => _ = ann.ok("save", json!({ "note": "I begin with a.txt" })),
            "Has edits" => ann.write("b.txt", "b\n"),
            "Has landed a step" => {
                ann.write("c.txt", "c\n");
                ann.ok("land", json!({ "summary": "A step", "why": "-", "more": true }));
            }
            _ => {}
        }
    }
    // What she begins while she is on it is a part of it.
    ann.ok("task", json!({ "title": "The first part" }));
    world.project.write(|tx| tx.run("UPDATE tasks SET goal = 6 WHERE id = 7", ()).map(drop)).unwrap();
    ann.start("T7");
    assert_eq!(world.column("SELECT title FROM tasks WHERE state = 'open'"), ["Left alone"]);
    assert_eq!(world.column("SELECT title FROM tasks WHERE state = 'cancelled'"), ["Only an idea"]);
    assert_eq!(next(&mut ben), "Left alone");
}

#[test]
fn a_note_is_for_whoever_is_on_the_task_now_or_later() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.ok("task", json!({ "tasks": [{ "title": "Fix totals", "spec": "Since yesterday." }] }));
    ben.ok("task", json!({ "task": "T1", "note": "Only in euros." }));
    let begun = ann.ok("start", json!({}));
    assert!(begun["spec"] == "Since yesterday." && begun["messages"].to_string().contains("Only in euros."), "{begun:#}");
    ben.ok("task", json!({ "task": "T1", "needs": [], "note": "In francs too." }));
    let news = ann.save()["news"].to_string();
    assert!(news.contains("In francs too."), "{news}");
}

#[test]
fn what_was_taken_back_has_no_result_any_more() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Faster");
    ann.write("a.txt", "a\n");
    let landed = ann.land("Twice as fast")["landed"].clone();
    ben.ok("undo", json!({ "what": landed, "why": "It is slower." }));
    let again = ben.ok("start", json!({ "what": "T1" }));
    assert!(again["result"].is_null() && again["landed_for_it"].is_null(), "{again:#}");
    assert_eq!(again["didnt_work"], json!(["Twice as fast (C2, taken back by ben: It is slower.)"]));
}

/// Tasks for somebody who hasn't built what they are about.
#[test]
fn what_is_for_others_neither_hides_a_task_nor_is_closed_by_accident() {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    pat.ok("task", json!({ "title": "a shop" }));
    ann.start("T1");
    ann.write("a.txt", "a\n");
    ann.land("Shop");
    let for_others = "INSERT INTO tasks (title, spec, priority, state, made_by, wish, goal, people, result, fresh, at, updated) VALUES (?1, '', 1, 'open', '', '', 1, '', '', 1, 1, 1)";
    world.project.write(|tx| (0..40).try_for_each(|i| tx.run(for_others, (format!("Try it {i}"),)).map(drop))).unwrap();
    ann.write("b.txt", "b\n");
    ann.land("Try it 7");
    assert_eq!(world.count("SELECT count(*) FROM tasks WHERE fresh AND state = 'open'"), 40);
    pat.ok("task", json!({ "title": "a sign", "tasks": [] }));
    world.project.write(|tx| tx.run("UPDATE tasks SET goal = 1, wish = '' WHERE title = 'a sign'", ()).map(drop)).unwrap();
    assert_eq!(next(&mut ann), "a sign");
}
