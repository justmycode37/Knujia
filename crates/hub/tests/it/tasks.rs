//! Tasks and their parts.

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
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.ok("task", json!({ "tasks": [
        { "title": "Ordinary" }, { "title": "Urgent", "first": true }, { "title": "Later", "needs": ["The way"], "first": true }, { "title": "The way" },
    ] }));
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
fn whoever_splits_a_task_gets_it_back_when_its_parts_are_done() {
    let world = World::new();
    let (mut ann, mut pat) = (world.agent("ann"), world.person("pat"));
    pat.ok("task", json!({ "title": "it must never lose anything", "spec": "even if my Mac dies" }));
    assert_eq!(ann.ok("start", json!({}))["spec"], "even if my Mac dies");
    // She splits it, and takes the first part herself.
    let split = ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Write it down" }, { "title": "Read it again" }] }));
    assert_eq!(split["parts"], json!(["T2 Write it down (ready)", "T3 Read it again (ready)"]), "{split:#}");
    for part in ["Write it down", "Read it again"] {
        assert_eq!(next(&mut ann), part);
        done(&mut ann);
    }
    assert_eq!(next(&mut ann), "it must never lose anything");
    ann.ok("task", json!({ "task": "T1", "state": "done", "note": "I pulled the plug 100 times." }));
    let news = pat.save()["news"].to_string();
    assert!(news.contains("I pulled the plug 100 times."), "{news}");
}

/// Pat wants a shop, and ann has edits for it while others can take its parts.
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
    assert!(ann.ok("task", cancel("T2")).get("still_open").is_none());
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
fn a_task_that_somebody_else_closes_ends_when_the_last_of_it_has_landed() {
    let (world, mut ann, mut pat) = shop();
    world.rules(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({ "what": "T3" }));
    ann.ok("land", json!({ "summary": "The base", "why": "x" }));
    let reply = pat.ok("task", json!({ "task": "T1", "state": "done", "note": "That is enough for me." }));
    assert_eq!((&reply["on_the_way"], &reply["next"]), (&json!("S1"), &json!("The task is done when S1 has landed.")), "{reply:#}");
    // Ben is on the till. Nobody has begun with the shelves, and whoever closes it decides about those.
    assert_eq!(reply["still_open"], "T2 Shelves. Nothing else waits for that, so cancel what nobody needs any more.");
    let _line = world.line();
    ben.ok("start", json!({ "what": "S1" }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    assert_eq!((world.column(STATES), world.trunk().contains_key("base.rs")), (["1 done", "2 open", "3 taken"].map(String::from).to_vec(), true));
}

/// Ann says that it is done, whatever others still do for it, as soon as her last step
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
fn a_task_whose_last_step_fails_still_waits_for_its_parts() {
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
fn what_was_closed_stays_closed_when_work_of_it_comes_back() {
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
        assert!(!ben.ok("start", json!({}))["task"].to_string().contains("One"), "{word} {how}");
        if word == "cancelled" {
            // It is taken back at once, so nothing of it can come back.
            assert_eq!((world.column(mine), world.column(one)), (vec!["withdrawn".to_string()], vec![format!("{id} cancelled Enough.")]), "{how}");
            // Whoever wants it after all says so, and goes on with what was there.
            pat.ok("task", json!({ "task": id, "state": "open" }));
        } else {
            // It isn't done without its last step, which is ann's.
            assert_eq!((world.column(mine), world.column(one)), (vec![how.to_string()], vec![format!("{id} taken Enough.")]), "{how}");
        }
        let begun = ann.ok("start", json!({ "what": id }));
        assert!(ann.read("a.txt").contains('1'), "{word} {how}: {begun:#}");
    }
}

/// However a task is taken apart, it ends once, and nobody is left waiting.
#[test]
fn every_task_is_done_once_or_given_up() {
    storms().for_each(plans);
}

fn plans(seed: u64) {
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
    pat.ok("task", json!({ "title": "plan 0" }));
    for step in 1..120 {
        let all = world.count("SELECT count(*) FROM tasks") as usize;
        let any = (dice.roll(all) + 1).to_string();
        let at = dice.roll(team.len());
        let who = &mut team[at];
        let state = |state: &str| json!({ "state": state, "note": format!("said in step {step}") });
        let of = |state: &str| json!({ "task": any, "state": state, "note": format!("said in step {step}") });
        // Some of that is refused, such as closing a task with edits that nobody would find again.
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
                if pat.call("task", of("done")).is_ok() && world.count(&format!("SELECT count(*) FROM tasks WHERE id = {any} AND state = 'done'")) == 1 {
                    closed.push(any.clone());
                }
            }
            14 if all < 30 => _ = pat.call("task", json!({ "title": format!("plan {step}") })),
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
    let told = "SELECT 'T' || id || ' ' || state FROM tasks t WHERE (SELECT count(*) FROM events WHERE kind = 'done' AND about = 'T' || t.id) NOT IN (1, state = 'done')";
    assert_eq!(world.column(told), [""; 0], "seed {seed}: {:#?}", world.column(story));
}

#[test]
fn a_task_is_not_done_before_its_parts_are() {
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
fn whoever_cancels_a_task_hears_which_parts_nobody_else_waits_for() {
    let world = World::new();
    let (mut ann, mut ben, mut pat) = (world.agent("ann"), world.agent("ben"), world.person("pat"));
    pat.ok("task", json!({ "title": "a logo" }));
    ann.ok("start", json!({}));
    ann.ok("task", json!({ "task": "T1", "tasks": [{ "title": "Draw it" }, { "title": "Colour it" }, { "title": "Buy paint" }] }));
    ann.ok("task", json!({ "tasks": [{ "title": "Paint the door", "needs": ["Buy paint"] }] }));
    assert_eq!(next(&mut ben), "Draw it");
    let reply = pat.ok("task", json!({ "task": "T1", "state": "cancelled", "note": "I found one." }));
    assert!(reply["still_open"].as_str().unwrap().starts_with("T3 Colour it. "), "{reply:#}");
    assert_eq!(world.column(STATES), ["1 cancelled", "2 taken", "3 open", "4 open", "5 open"]);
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
fn a_task_and_its_parts_are_one_call() {
    let mut ann = World::new().agent("ann");
    let added = ann.ok("task", json!({ "title": "A shop", "tasks": [{ "title": "Shelves" }, { "title": "Till" }] }));
    assert_eq!(added, json!({ "task": "T1 A shop (waits for T2, T3)", "parts": ["T2 Shelves (ready)", "T3 Till (ready)"] }));
}

#[test]
fn of_many_parts_a_task_says_only_what_they_did() {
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
fn a_long_title_keeps_all_its_words() {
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
    // Whoever takes it away from him says why, and he hears it.
    assert!(pat.fails("task", json!({ "task": "T2", "state": "open" })).message.contains("why it goes back to the team"));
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
fn anybody_closes_a_task_with_a_reason_and_whoever_is_on_it_hears_that() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Tidy up");
    ann.write("a.txt", "a\n");
    for (state, wants) in [("cancelled", "why nobody needs it any more"), ("done", "what came out of it"), ("open", "why it goes back to the team")] {
        assert!(ben.fails("task", json!({ "task": "T1", "state": state })).message.contains(wants), "{state}");
    }
    ben.ok("task", json!({ "task": "T1", "state": "cancelled", "note": "It is tidy." }));
    let news = ann.news();
    assert!(news.contains("ben closed it as cancelled: It is tidy. Your edits are kept in W1."), "{news}");
    // What is her own she gives back without a word.
    ann.start("Paint");
    ann.ok("task", json!({ "state": "open" }));
}

/// It took ten: the files still had it, nobody said what becomes of the two tasks, and what comes
/// next had to be asked for.
#[test]
fn taking_something_back_takes_three_calls() {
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
    assert!(undone["news"].to_string().contains("T2 is open again. If nobody wants it any more: task T2 --state cancelled --note <why>."), "{undone:#}");
    ann.ok("task", json!({ "task": "T2", "state": "cancelled", "note": "T3" }));
    // Also if the answer gets lost on its way.
    let done = json!({ "state": "done", "note": "C4" });
    let lost = ann.lost("c1", "task", done.clone())["yours_now"].clone();
    assert_eq!((task_of(&lost), &ann.again("c1", "task", done)["yours_now"]), ("Show a total", &lost));
}

#[test]
fn a_task_that_was_left_before_anything_was_done_can_be_begun_after_all() {
    let world = World::new();
    let mut ann = world.agent("ann");
    ["Paint", "Lamp", "T1"].into_iter().for_each(|what| _ = ann.start(what));
    assert_eq!(world.column("SELECT state || ' ' || result FROM tasks ORDER BY id"), ["taken ", "cancelled It was left before anything was done."]);
}

#[test]
fn an_agent_without_a_task_that_makes_exactly_one_is_on_it_at_once() {
    let world = World::new();
    let mut ann = world.agent("ann");
    ann.ok("start", json!({}));
    for (new, title) in [(json!({ "title": "Remove" }), "Remove"), (json!({ "title": "Export as JSON" }), "Export as JSON")] {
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
    for title in ["Left alone", "Only an idea", "Has a note", "Has edits", "Has landed a step", "Has parts"] {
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
    // She goes on with a part of it.
    ann.write("d.txt", "d\n");
    ann.ok("task", json!({ "tasks": [{ "title": "The first part" }] }));
    ann.remove("d.txt");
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
fn what_somebody_says_about_a_task_that_is_there_already_goes_along_with_it() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.ok("task", json!({ "tasks": [{ "title": "Export", "spec": "As CSV." }, "Totals"] }));
    ben.ok("start", json!({ "what": "T1" }));
    let twin = |spec: &str, needs: &str| json!({ "tasks": [{ "title": "export", "spec": spec, "needs": needs }] });
    let said = ann.ok("task", twin("With a button.", "Totals"))["tasks"][0].clone();
    assert_eq!(said, "T1 Export (ben is on it, was there already, and has your words as a note now)");
    assert!(ben.news().contains("With a button."));
    assert_eq!(world.count("SELECT needs FROM task_needs WHERE task = 1"), 2);
    // The same again adds nothing.
    for spec in ["With a button.", "As CSV.", ""] {
        assert_eq!(ann.ok("task", twin(spec, ""))["tasks"][0], "T1 Export (ben is on it, was there already)");
    }
    assert_eq!(world.count("SELECT count(*) FROM messages WHERE task = 1"), 1);
    ann.start("Totals\nOf each month, too.");
    assert!(ann.ok("start", json!({}))["messages"].to_string().contains("Of each month, too."));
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

