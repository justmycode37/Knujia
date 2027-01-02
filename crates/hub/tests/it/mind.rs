//! What must be said is said once, and what doesn't matter is never said.

use super::world::{Agent, World};
use knujia_core::time::worked;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const QUEUE: &str = "/// Holds jobs.\npub struct Queue {\n    max: usize,\n}\n\nimpl Queue {\n    pub fn push(&mut self, job: Job) {\n        self.jobs.push(job);\n    }\n\n    pub fn next(&mut self) -> Option<Job> {\n        self.jobs.pop()\n    }\n}\n\npub fn drain(queue: &mut Queue) -> usize {\n    queue.len()\n}\n";
const MAIN: &str = "use crate::queue;\n\nfn main() {\n    start();\n}\n\nfn start() {\n    println!(\"hello\");\n}\n";

fn world() -> World {
    World::with(&[("src/queue.rs", QUEUE), ("src/main.rs", MAIN), ("schema.sql", "a\nb\nc\nd\ne\nf\ng\nh\n"), ("docs/idea.md", "# Idea\n\nOne.\n\n## Words\n\nTen.\n")])
}

/// An agent who is on something.
fn at_work(world: &World, name: &str) -> Agent {
    let mut agent = world.agent(name);
    agent.start(&format!("Work of {name}"));
    agent
}

fn replace(agent: &mut Agent, path: &str, old: &str, new: &str) {
    let text = agent.read(path);
    assert!(text.contains(old), "{old:?} isn't in {path}");
    agent.write(path, &text.replacen(old, new, 1));
}

/// Somebody else lands this.
fn lands(world: &World, path: &str, old: &str, new: &str) {
    let mut ben = world.agent("ben");
    ben.start("Ben's work");
    replace(&mut ben, path, old, new);
    ben.land("Ben was here");
}

/// What an agent hears after some tool has run.
fn after(agent: &mut Agent) -> Vec<String> {
    news(&agent.ok("keep", json!({ "moment": "after" })))
}

fn news(reply: &Value) -> Vec<String> {
    reply["news"].as_array().into_iter().flatten().map(|n| n.as_str().unwrap().to_string()).collect()
}

const NONE: [&str; 0] = [];
const TRUNK: &str = "Trunk (save to pull)";
const NOW: &str = "Changed";

#[test]
fn an_agent_hears_once_that_a_function_is_not_as_it_has_read_it() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/queue.rs", None);
    assert_eq!(after(&mut ann), NONE);
    lands(&world, "src/queue.rs", "next(&mut self)", "next(&mut self, wait: u64)");
    // As long as she only has read it, what is in her directory is what counts.
    assert_eq!(after(&mut ann), NONE);
    assert_eq!(news(&ann.save()), [format!("{NOW}, C3 by ben: src/queue.rs: Queue::next() takes wait: u64 too")]);
    // Not again: not with the next tool, and not after she reads it again.
    assert_eq!(after(&mut ann), NONE);
    assert_eq!(news(&ann.save()), NONE);
    ann.look("src/queue.rs", None);
    assert_eq!(after(&mut ann), NONE);
    // But when it changes again.
    lands(&world, "src/queue.rs", "wait: u64", "wait: u8");
    assert_eq!(news(&ann.save()), [format!("{NOW}, C4 by ben: src/queue.rs: Queue::next(&mut self, wait: u8) -> Option<Job>, was next(&mut self, wait: u64) -> Option<Job>")]);
}

#[test]
fn what_doesnt_matter_is_never_said() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    // She has read all of one file, and one function of another.
    ann.look("src/queue.rs", None);
    ann.look("src/main.rs", Some((3, 5)));
    for (path, old, new) in [
        ("src/queue.rs", "/// Holds jobs.", "/// Holds the jobs."),
        ("src/queue.rs", "    max: usize,", "        max: usize,"),
        ("src/queue.rs", "self.jobs.pop()", "self.jobs.pop_front()"),
        ("src/queue.rs", "pub fn drain", "pub fn new_one() {}\n\npub fn drain"),
        ("src/main.rs", "fn start() {", "fn start(fast: bool) {"),
        ("src/queue.rs", "    max: usize,", "    most: usize,"),
        ("schema.sql", "a\n", "b\n"),
    ] {
        lands(&world, path, old, new);
        assert_eq!(after(&mut ann), NONE, "{path}: {new}");
    }
    // Nor does anybody hear of their own landings, or before they have read anything.
    replace(&mut ann, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: Queue)");
    assert_eq!(news(&ann.ok("land", json!({ "summary": "Mine", "why": "-" }))), NONE);
    assert_eq!(after(&mut ann), NONE);
    assert_eq!(news(&world.agent("cid").start("New here")), NONE);
}

#[test]
fn a_changed_body_matters_to_whoever_has_looked_at_just_that_or_edits_it() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    ann.look("src/queue.rs", Some((11, 13)));
    cid.look("src/queue.rs", None);
    after(&mut ann);
    after(&mut cid);
    lands(&world, "src/queue.rs", "self.jobs.pop()", "self.jobs.pop_front()");
    assert_eq!(news(&ann.save()), [format!("{NOW}, C3 by ben: src/queue.rs: inside Queue::next()")]);
    assert_eq!(after(&mut cid), NONE);
    replace(&mut cid, "src/queue.rs", "queue.len()", "queue.jobs.len()");
    assert_eq!(after(&mut cid), NONE);
    replace(&mut cid, "src/queue.rs", "-> Option<Job> {\n", "-> Option<Job> {\n        self.check();\n");
    // It is said once, when it is in her directory.
    assert_eq!(after(&mut cid), NONE);
    assert_eq!(news(&cid.save()), [format!("{NOW}, C3 by ben: src/queue.rs: inside Queue::next()")]);
    assert_eq!(after(&mut cid), NONE);
}

#[test]
fn whoever_calls_something_hears_that_it_changed_even_without_having_read_it() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    lands(&world, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: &mut Queue, max: usize)");
    assert_eq!(after(&mut ann), NONE);
    // Her directory still has the old one, so that is how she calls it.
    replace(&mut ann, "src/main.rs", "    start();", "    start();\n    queue::drain(&mut q);");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("src/queue.rs: drain() takes max: usize too"), "{heard:?}");
    replace(&mut ann, "src/main.rs", "hello", "hello again");
    assert_eq!(after(&mut ann), NONE);
    // A name alone is not enough: this is another drain.
    let mut cid = at_work(&world, "cid");
    lands(&world, "src/queue.rs", ", max: usize)", ")");
    cid.write("src/list.rs", "fn go(list: Vec<u8>) {\n    list.drain(..);\n}\n");
    assert_eq!(after(&mut cid), NONE);
}

#[test]
fn a_name_that_means_something_else_is_no_use_of_a_function() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    // Another language, a variable, a parameter, and a function of its own.
    ann.write("tools/a.py", "import queue\n\nprint(queue.drain(1))\n");
    ann.write("src/b.rs", "use crate::queue;\n\nfn b() {\n    let drain = queue::Queue::new();\n    drain(1);\n}\n");
    ann.write("src/c.rs", "use crate::queue;\n\nfn c(drain: &queue::Queue) {\n    drain.push(1);\n}\n");
    ann.write("src/d.rs", "use crate::queue::Queue;\n\nfn drain(queue: Queue) {}\n\nfn d(queue: Queue) {\n    drain(queue);\n}\n");
    after(&mut ann);
    lands(&world, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: &mut Queue, max: usize)");
    assert_eq!(after(&mut ann), NONE);
    ann.write("src/e.rs", "use crate::queue;\n\nfn e(q: &mut queue::Queue) {\n    queue::drain(q);\n}\n");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("(you use it in src/e.rs:4)"), "{heard:?}");
}

#[test]
fn whoever_has_forgotten_hears_it_again_though_nothing_has_moved() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/main.rs", "    start();", "    start();\n    queue::drain(&mut q);");
    lands(&world, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: &mut Queue, max: usize)");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("drain() takes max: usize too"), "{heard:?}");
    assert_eq!(after(&mut ann), NONE);
    let again = news(&ann.ok("recall", json!({})));
    assert_eq!((again, after(&mut ann)), (heard.clone(), vec![]));
    ann.who.session = "another".into();
    assert_eq!(after(&mut ann), heard);
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn files_that_moved_or_are_gone_are_named() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/queue.rs", None);
    ann.look("src/main.rs", None);
    after(&mut ann);
    let mut ben = at_work(&world, "ben");
    let text = ben.read("src/queue.rs").replace("push(&mut self, job: Job)", "push(&mut self, job: Job, first: bool)");
    ben.remove("src/queue.rs");
    ben.remove("src/main.rs");
    ben.write("src/jobs/queue.rs", &text);
    ben.land("Tidy up");
    let heard = news(&ann.save());
    assert_eq!(heard.len(), 1, "{heard:?}");
    for part in ["src/queue.rs is src/jobs/queue.rs now", "src/main.rs is gone", "src/jobs/queue.rs: Queue::push() takes first: bool too"] {
        assert!(heard[0].contains(part), "{part}: {heard:?}");
    }
    assert_eq!(after(&mut ann), NONE);
    lands(&world, "src/jobs/queue.rs", "pub fn next(&mut self)", "pub fn take(&mut self)");
    assert_eq!(news(&ann.save()), [format!("{NOW}, C4 by ben: src/jobs/queue.rs: Queue::next() is Queue::take() now")]);
}

#[test]
fn a_file_that_went_back_and_forth_is_found_where_it_is() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/queue.rs", None);
    after(&mut ann);
    for (from, to) in [("src/queue.rs", "src/a.rs"), ("src/a.rs", "src/queue.rs"), ("src/queue.rs", "src/b.rs")] {
        let mut ben = at_work(&world, "ben");
        let text = ben.read(from);
        ben.remove(from);
        ben.write(to, &text);
        ben.land("Moved");
    }
    let heard = news(&ann.save());
    assert!(heard.len() == 1 && heard[0].ends_with("src/queue.rs is src/b.rs now"), "{heard:?}");
}

#[test]
fn a_file_without_functions_is_one_thing_and_a_document_has_sections() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("schema.sql", None);
    ann.look("docs/idea.md", None);
    after(&mut ann);
    lands(&world, "schema.sql", "g\n", "G\n");
    assert_eq!(news(&ann.save()), [format!("{NOW}, C3 by ben: schema.sql is different")]);
    assert_eq!(news(&ann.save()), NONE);
    lands(&world, "docs/idea.md", "Ten.", "Eight.");
    assert_eq!(news(&ann.save()), [format!("{NOW}, C4 by ben: docs/idea.md: inside Words")]);
}

#[test]
fn two_in_the_same_function_both_hear_it_once_and_again_only_if_it_gets_worse() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    ann.ok("save", json!({ "note": "Queue::next() gets a limit" }));
    replace(&mut ann, "src/queue.rs", "next(&mut self) -> Option<Job> {\n", "next(&mut self) -> Option<Job> {\n        self.check();\n");
    assert_eq!(after(&mut ann), NONE);
    // She works in the same file, which is nobody's business.
    replace(&mut cid, "src/queue.rs", "queue.len()", "queue.jobs.len()");
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    // The same function, and it merges.
    replace(&mut cid, "src/queue.rs", "fn next(&mut self)", "fn next(&mut self, wait: u64)");
    assert_eq!(after(&mut cid), ["ann is changing Queue::next() in src/queue.rs too. ann (model) is on T2 Work of ann: Queue::next() gets a limit"]);
    assert_eq!(after(&mut ann), ["cid is changing Queue::next() in src/queue.rs too. cid (model) is on T3 Work of cid"]);
    replace(&mut cid, "src/queue.rs", "wait: u64)", "wait: u8)");
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    // His first note concerns her, now that they have met. Another one can wait for other news.
    cid.ok("save", json!({ "note": "Queue::next() waits" }));
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec!["cid (model) is on T3 Work of cid: Queue::next() waits".to_string()]));
    ann.ok("save", json!({ "note": "Queue::next() gets no limit" }));
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    // Now it doesn't merge any more.
    replace(&mut cid, "src/queue.rs", "self.jobs.pop()", "self.look();\n        self.jobs.pop()");
    assert_eq!(after(&mut cid), ["Your edits and those of ann don't merge: Queue::next() in src/queue.rs. ann (model) is on T2 Work of ann: Queue::next() gets no limit"]);
    assert_eq!(after(&mut ann), ["Your edits and those of cid don't merge: Queue::next() in src/queue.rs"]);
    replace(&mut cid, "src/queue.rs", "self.look();", "self.look(1);");
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    // Not with a save either: whoever was told knows it.
    let saved = ann.save();
    assert!(!saved.to_string().contains("cid"), "{saved:#}");
    // Unless they have forgotten. Then all of it is news.
    ann.ok("recall", json!({}));
    let heard = news(&ann.save());
    assert!(heard.len() == 1 && heard[0].contains("don't merge") && !cid.save().to_string().contains("ann"), "{heard:?}");
    ann.who.session = "another".into();
    assert_eq!(news(&ann.save()), heard);
}

#[test]
fn a_save_says_who_is_near_in_one_place_only() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "None");
    ann.save();
    replace(&mut cid, "src/queue.rs", "self.jobs.pop()", "self.jobs.next()");
    for note in [json!({ "note": "Queue::next() is faster" }), json!({ "note": "Queue::next() is faster, and tested" }), json!({})] {
        let saved = cid.ok("save", note.clone()).to_string();
        assert_eq!(saved.matches("ann (model) is on T2").count(), usize::from(note == json!({ "note": "Queue::next() is faster" })), "{saved}");
    }
}

#[test]
fn whoever_meets_somebody_hears_once_what_they_are_up_to() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "self.jobs.pop_front()");
    after(&mut ann);
    replace(&mut cid, "src/queue.rs", "next(&mut self)", "next(&mut self, wait: u64)");
    cid.ok("save", json!({ "note": "Queue::next() gets a wait" }));
    assert_eq!(after(&mut ann), ["cid is changing Queue::next() in src/queue.rs too. cid (model) is on T3 Work of cid: Queue::next() gets a wait"]);
}

#[test]
fn nobody_hears_that_something_is_under_way_when_it_is_over() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "self.jobs.pop_front()");
    after(&mut ann);
    // A long build of Ann's. Meanwhile Cid begins, tells, and lands.
    replace(&mut cid, "src/queue.rs", "next(&mut self)", "next(&mut self, wait: u64)");
    cid.ok("save", json!({ "note": "Queue::next() gets a wait" }));
    cid.land("Waits");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].starts_with(&format!("{TRUNK}, C3 by cid: src/queue.rs: Queue::next(")), "{heard:?}");
}

#[test]
fn half_an_edit_and_a_conflict_take_no_function_away() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/main.rs", "    start();", "    start();\n    queue::drain(&mut q);");
    assert_eq!(after(&mut ann), NONE);
    // Cid has written the beginning of something, and nothing below it can be read.
    replace(&mut cid, "src/queue.rs", "pub fn drain(queue: &mut Queue) -> usize {", "<<<<<<< yours\npub fn drain(queue: &mut Queue -> {{\n=======\n");
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    // The same with the marks of a real conflict.
    let mut dan = at_work(&world, "dan");
    replace(&mut dan, "src/queue.rs", "queue.len()", "queue.jobs.len()");
    after(&mut dan);
    lands(&world, "src/queue.rs", "queue.len()", "queue.max");
    let saved = dan.ok("save", json!({}));
    assert!(dan.read("src/queue.rs").contains("<<<<<<<"), "{saved:#}");
    after(&mut dan);
    assert!(!format!("{:?}", after(&mut ann)).contains("dan"));
}

#[test]
fn whoever_moves_a_file_away_is_near_everybody_who_looks_for_it() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    let text = ann.read("src/queue.rs");
    ann.remove("src/queue.rs");
    ann.write("core/line.rs", &text);
    after(&mut ann);
    let near = world.agent("ben").start("A limit for src/queue.rs")["near"].to_string();
    assert!(near.contains("ann (model) edits core/line.rs, for T2"), "{near}");
    assert_eq!(world.agent("cid").start("A limit for docs/queue.md")["near"], json!(null));
}

#[test]
fn the_marks_of_a_collision_are_no_functions() {
    let world = World::with(&[("calc.py", "def add(a, b):\n    return a + b\n")]);
    let (mut ann, mut ben) = (at_work(&world, "ann"), at_work(&world, "ben"));
    replace(&mut ann, "calc.py", "a + b", "int(a) + b");
    replace(&mut ben, "calc.py", "a + b", "a + int(b)");
    ben.land("Numbers");
    ann.save();
    assert!(ann.read("calc.py").contains("<<<<<<<"));
    assert_eq!(ann.ok("start", json!({}))["so_far"]["edited"], "calc.py");
}

#[test]
fn what_collides_is_not_told_again_as_news() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "None");
    after(&mut ann);
    let mut ben = at_work(&world, "ben");
    replace(&mut ben, "src/queue.rs", "self.jobs.pop()", "self.jobs.next()");
    replace(&mut ben, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: Queue)");
    ann.look("src/queue.rs", None);
    ben.land("Next");
    let said = ann.ok("save", json!({}));
    assert!(said["collides"][0]["path"].as_str().unwrap().starts_with("src/queue.rs:"), "{said:#}");
    // That another function has changed too, the collision doesn't say.
    let heard = format!("{:?}", news(&said));
    assert!(!heard.contains("Queue::next") && heard.contains("drain("), "{said:#}");
}

#[test]
fn before_it_stops_an_agent_hears_once_who_waits_for_its_answer() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    ann.ok("say", json!({ "to": "cid", "text": "Which port do you take?" }));
    after(&mut cid);
    let mut end = || cid.ok("keep", json!({ "moment": "end" }))["you_were_asked"].to_string();
    assert!(end().contains("Which port"));
    assert_eq!(end(), "null");
}

#[test]
fn whoever_has_landed_doesnt_hear_who_was_in_their_way() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "None");
    after(&mut ann);
    replace(&mut cid, "src/queue.rs", "self.jobs.pop()", "self.jobs.next()");
    assert_eq!(after(&mut cid).len(), 1);
    assert_eq!(news(&ann.land("Empty")), NONE);
    assert_eq!(after(&mut ann), NONE);
}

/// What she had edited meanwhile stays in the same workspace, but it is other work now.
#[test]
fn two_who_have_met_hear_of_each_other_again_when_one_comes_back_with_other_work() {
    let world = world();
    world.check("true");
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "self.jobs.pop_front()");
    after(&mut ann);
    replace(&mut cid, "src/queue.rs", "next(&mut self)", "next(&mut self, wait: u64)");
    assert_eq!((after(&mut cid).len(), after(&mut ann).len()), (1, 1));
    ann.land("The first comes first");
    replace(&mut ann, "docs/idea.md", "Ten.", "Eleven.");
    after(&mut ann);
    let _line = world.line();
    world.settled();
    cid.save();
    after(&mut cid);
    ann.start("Look before");
    replace(&mut ann, "src/queue.rs", "self.jobs.pop_front()", "self.look();\n        self.jobs.pop_front()");
    let heard = (after(&mut ann), after(&mut cid));
    assert!(heard.0.iter().any(|n| n.starts_with("cid is changing Queue::next()")) && heard.1.iter().any(|n| n.starts_with("ann is changing Queue::next()")), "{heard:#?}");
    // Once is enough for that, too.
    replace(&mut ann, "src/queue.rs", "self.look();", "self.look(1);");
    assert_eq!((after(&mut ann), after(&mut cid)), (vec![], vec![]));
}

#[test]
fn that_one_calls_what_the_other_changes_is_news_once_it_is_on_trunk() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/main.rs", "    start();", "    start();\n    queue::drain(&mut q);");
    replace(&mut cid, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: Queue)");
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    cid.land("Drain takes all");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("drain(queue: Queue) -> usize, was drain(queue: &mut Queue) -> usize (you use it in src/main.rs:5)"), "{heard:?}");
}

#[test]
fn what_is_gone_is_said_once_however_often_its_file_changed_since() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/queue.rs", "/// Holds jobs.", "fn small() -> Queue {\n    Queue { max: 1 }\n}\n\n/// Holds jobs.");
    assert_eq!(after(&mut ann), NONE);
    lands(&world, "src/queue.rs", "    max: usize,\n", "");
    lands(&world, "src/queue.rs", "    queue.len()", "    queue.len() + 1");
    let heard = after(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("Queue::max is gone (you use it in src/queue.rs:2)"), "{heard:?}");
    ann.write("src/other.rs", "fn other() {}\n");
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn that_more_files_may_use_something_is_no_news() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/main.rs", None);
    replace(&mut ann, "src/main.rs", "    println!(\"hello\");", "    start();");
    after(&mut ann);
    lands(&world, "src/main.rs", "fn start()", "pub fn start()");
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn what_is_new_inside_is_heard_also_if_more_files_may_use_it_now() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/main.rs", Some((7, 9)));
    assert_eq!(after(&mut ann), NONE);
    lands(&world, "src/main.rs", "fn start() {", "pub fn start() {\n    stop();");
    let heard = news(&ann.save());
    assert!(heard.len() == 1 && heard[0].contains("inside start()"), "{heard:?}");
}

#[test]
fn a_variable_of_the_same_name_is_not_the_function() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/main.rs", "    start();", "    let (drain, rest) = queue::both();\n    start();");
    after(&mut ann);
    lands(&world, "src/queue.rs", "drain(queue: &mut Queue)", "drain(queue: Queue)");
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn what_is_private_is_not_used_in_another_crate() {
    let world = World::with(&[("hub/src/queue.rs", "fn drain(queue: &mut Queue) {}\n"), ("client/src/main.rs", "fn main() {\n    start(queue);\n}\n")]);
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "client/src/main.rs", "start(queue)", "drain(queue)");
    lands(&world, "hub/src/queue.rs", "queue: &mut Queue", "queue: Queue");
    let said = ann.land("Drain");
    assert!(said["you_use"].is_null() && said["not_landed"].is_null(), "{said:#}");
}

#[test]
fn a_function_that_is_handed_on_from_elsewhere_is_not_gone() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/main.rs", "    start();", "    start();\n    queue::drain(&mut q);");
    after(&mut ann);
    let mut ben = at_work(&world, "ben");
    let text = ben.read("src/queue.rs");
    let (rest, drain) = text.split_once("pub fn drain").unwrap();
    ben.write("src/drain.rs", &format!("pub fn drain{drain}"));
    ben.write("src/queue.rs", &format!("pub use crate::drain::drain;\n\n{rest}"));
    ben.land("Smaller files");
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn moving_a_file_is_in_nobodys_way_but_deleting_it_is() {
    let world = world();
    let (mut ann, mut cid) = (at_work(&world, "ann"), at_work(&world, "cid"));
    replace(&mut ann, "src/queue.rs", "queue.len()", "0");
    after(&mut ann);
    let text = cid.read("src/queue.rs");
    cid.remove("src/queue.rs");
    cid.write("src/jobs.rs", &text);
    assert_eq!((after(&mut cid), after(&mut ann)), (vec![], vec![]));
    cid.write("src/jobs.rs", &text.replace("queue.len()", "queue.max"));
    assert_eq!((after(&mut cid).len(), after(&mut ann).len()), (1, 1));
    cid.remove("src/jobs.rs");
    assert_eq!(after(&mut cid), ["Your edits and those of ann don't merge: one of you deletes src/queue.rs"]);
    assert_eq!(after(&mut ann), ["Your edits and those of cid don't merge: one of you deletes src/queue.rs"]);
}

#[test]
fn before_it_stops_an_agent_hears_once_what_it_leaves_behind() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    replace(&mut ann, "src/main.rs", "hello", "bye");
    let end = |agent: &mut Agent| agent.ok("keep", json!({ "moment": "end" }))["before_you_stop"].clone();
    assert_eq!(end(&mut ann), "T2 unlanded (start() in src/main.rs). Land it, or leave a note: save --note <what is left>.");
    assert_eq!(end(&mut ann), Value::Null);
    ann.land("Bye");
    assert_eq!(end(&mut ann), Value::Null);
}

#[test]
fn whoever_stops_because_something_is_missing_hears_who_is_making_it() {
    let world = world();
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": "A page with all prices and the tax in them" }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({ "what": "Every price says how much of it is tax" }));
    let end = ann.ok("keep", json!({ "moment": "end" }));
    let task = ben.ok("show", json!({ "what": "me" }))["on"].as_str().unwrap().split(": ").nth(1).unwrap().split(' ').next().unwrap().to_string();
    assert!(end["others"].as_str().unwrap().starts_with(&format!("ben is on {task} Every price says how much of it is tax. If you miss")), "{end}");
    ann.ok("task", json!({ "state": "open", "needs": [task] }));
    ben.write("src/tax.rs", "pub const TAX: u32 = 19;\n");
    ben.land("Tax");
    let begun = ann.ok("start", json!({}));
    assert!(begun["task"].as_str().unwrap().contains("A page with all prices"), "{begun}");
    assert!(ann.read("src/tax.rs").contains("19"));
}

#[test]
fn a_conversation_that_begins_anew_knows_nothing() {
    let world = world();
    let mut ann = at_work(&world, "ann");
    ann.look("src/queue.rs", None);
    after(&mut ann);
    ann.ok("recall", json!({}));
    lands(&world, "src/queue.rs", "next(&mut self)", "next(self)");
    assert_eq!(after(&mut ann), NONE);
    ann.look("src/queue.rs", None);
    after(&mut ann);
    ann.who.session = "another".into();
    lands(&world, "src/queue.rs", "next(self)", "next(&self)");
    assert_eq!(after(&mut ann), NONE);
}

#[test]
fn whoever_has_forgotten_everything_is_back_at_work_after_one_answer() {
    let world = world();
    let mut mia = world.person("mia");
    mia.ok("task", json!({ "title": "Nobody waits for a job for ever", "spec": "src/queue.rs. next() waits at most for some time." }));
    let mut ann = world.agent("ann");
    ann.ok("start", json!({ "what": "T2" }));
    replace(&mut ann, "src/queue.rs", "max: usize,", "max: usize,\n    wait: u64,");
    ann.ok("land", json!({ "summary": "Queue knows how long to wait", "why": "next() needs it", "ruled_out": "A global setting: two queues need different ones", "more": true }));
    ann.ok("save", json!({ "note": "Queue::next() sleeps in a loop" }));
    replace(&mut ann, "src/queue.rs", "self.jobs.pop()", "loop { sleep(); }");
    ann.save();
    replace(&mut ann, "src/queue.rs", "loop { sleep(); }", "loop { sleep(1); }");
    ann.ok("undo", json!({ "why": "Sleeping keeps a core busy" }));
    replace(&mut ann, "src/queue.rs", "loop { sleep(); }", "self.bell.wait(self.wait)");
    ann.ok("save", json!({ "note": "Queue::next() waits for a bell. Left: push() has to ring it, and a test for the time" }));
    let mut cid = at_work(&world, "cid");
    replace(&mut cid, "src/queue.rs", "self.jobs.push(job);", "self.jobs.push_back(job);");
    after(&mut cid);
    after(&mut ann);
    let text = knujia_core::reply::render(&ann.ok("recall", json!({})));
    println!("{text}\n\n{} tokens", text.len() / 4);
    assert!(text.len() / 4 < 400);
}

/// Three files with four functions each. Every landing gives one of them another signature, so a
/// number says how new something is.
fn numbered(file: usize, versions: &BTreeMap<usize, usize>) -> String {
    (file * 4..file * 4 + 4).map(|f| format!("/// Does {f}.\npub fn work{f}(v: V{}) {{\n    go({f});\n}}\n\n", versions[&f])).collect()
}

fn versions(text: &str) -> BTreeMap<usize, usize> {
    let number = |text: &str| text.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok());
    text.split("pub fn work").skip(1).filter_map(|f| Some((number(f)?, number(f.split_once("(v: V")?.1)?))).collect()
}

/// Gives one function another signature and lands it.
fn edits(who: &mut Agent, path: &str, f: usize, from: usize, to: usize, more: bool) -> Value {
    let text = who.read(path);
    who.write(path, &text.replace(&format!("work{f}(v: V{from})"), &format!("work{f}(v: V{to})")));
    who.ok("land", json!({ "summary": "Step", "why": "-", "more": more }))
}

/// Whatever others land, and whenever an agent reads, saves, edits and lands itself: after every
/// hook it knows how everything it has read is in its directory, and was told nothing that it knew.
#[test]
fn what_an_agent_believes_is_true_after_every_hook() {
    for seed in 0..4 {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed * 2 + 1);
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % below
        };
        let path = |file: usize| format!("src/part{file}.rs");
        let mut newest: BTreeMap<usize, usize> = (0..12).map(|f| (f, 0)).collect();
        let files: Vec<(String, String)> = (0..3).map(|file| (path(file), numbered(file, &newest))).collect();
        let world = World::with(&files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect::<Vec<_>>());
        let (mut ann, mut ben) = (at_work(&world, "ann"), world.agent("ben"));
        let mut believes: BTreeMap<usize, usize> = BTreeMap::new();
        for step in 1..40 {
            let what = random(6);
            let (file, f) = (random(3), random(12));
            // What she reads herself, and then what she hears, once or twice in a step.
            let reads = |believes: &mut BTreeMap<usize, usize>, seen: BTreeMap<usize, usize>| {
                for (f, version) in seen {
                    let known = believes.entry(f).or_insert(version);
                    *known = version.max(*known);
                }
            };
            let hears = |believes: &mut BTreeMap<usize, usize>, newest: &BTreeMap<usize, usize>, heard: &[String]| {
                let told: BTreeMap<usize, usize> = heard.iter().flat_map(|line| line.split("work").skip(1)).filter_map(|part| {
                    let (f, rest) = part.split_once("(v: V")?;
                    Some((f.parse().ok()?, rest.split(')').next()?.parse().ok()?))
                }).filter(|(f, version)| newest[f] == *version).collect();
                for (f, version) in told {
                    assert_eq!((believes.contains_key(&f), believes.insert(f, version) == Some(version)), (true, false), "seed {seed}, step {step}: no news about work{f}: {heard:?}");
                }
            };
            let heard = match what {
                0 => {
                    ben.start(&format!("Step {step}"));
                    edits(&mut ben, &path(f / 4), f, newest[&f], step, false);
                    newest.insert(f, step);
                    continue;
                }
                1 => {
                    let heard = news(&ann.save());
                    hears(&mut believes, &newest, &heard);
                    // Whoever edits a file has all of it in their head.
                    reads(&mut believes, versions(&ann.read(&path(f / 4))));
                    let landed = news(&edits(&mut ann, &path(f / 4), f, newest[&f], step, true));
                    newest.insert(f, step);
                    believes.insert(f, step);
                    landed
                }
                2 => news(&ann.save()),
                3 | 4 => {
                    let part = (what == 4).then(|| random(4));
                    ann.look(&path(file), part.map(|n| (n as u32 * 5 + 1, n as u32 * 5 + 4)));
                    let mut seen = versions(&ann.read(&path(file)));
                    seen.retain(|f, _| part.is_none_or(|n| f % 4 == n));
                    reads(&mut believes, seen);
                    after(&mut ann)
                }
                _ => after(&mut ann),
            };
            hears(&mut believes, &newest, &heard);
            let hers: BTreeMap<usize, usize> = (0..3).flat_map(|file| versions(&ann.read(&path(file)))).collect();
            for (f, version) in &believes {
                assert_eq!(version, &hers[f], "seed {seed}, step {step}: she is wrong about work{f}, and heard {heard:?}");
            }
        }
    }
}

#[test]
fn whoever_uses_thousands_of_functions_that_change_is_told_at_once_and_briefly() {
    const MANY: usize = 2000;
    let names = |args: &str| (0..MANY).map(|i| format!("pub fn name{i}({args}) {{}}\n")).collect::<String>();
    let world = World::with(&[("src/names.rs", &names("a: u8")), ("src/user.rs", "use crate::names;\n")]);
    let mut ann = at_work(&world, "ann");
    ann.write("src/user.rs", &format!("use crate::names;\n\nfn all() {{\n{}}}\n", (0..MANY).map(|i| format!("    names::name{i}(1);\n")).collect::<String>()));
    after(&mut ann);
    let mut ben = at_work(&world, "ben");
    ben.write("src/names.rs", &names("a: u8, b: u8"));
    ben.land("Names take b too");
    let before = worked();
    let heard = after(&mut ann);
    let back = ann.land("Use all names");
    assert_eq!(
        heard,
        [format!("{TRUNK}, C3 by ben: src/names.rs: name0() takes b: u8 too (you use it in src/user.rs:4); name1() takes b: u8 too (you use it in src/user.rs:5); name10() takes b: u8 too (you use it in src/user.rs:14); also name100(), name1000(), name1001(), name1002() and 1993 more")]
    );
    let used = back["you_use"].as_array().unwrap();
    assert_eq!((used.len(), &used[0], &used[12]), (13, &json!("src/user.rs:4: name0() takes b: u8 too (src/names.rs)"), &json!("and 1988 more from src/names.rs")));
    // It has heard of all of them.
    assert_eq!(after(&mut ann), NONE);
    // It takes one. When each name was looked for anew it took six minutes.
    assert!((worked() - before).as_secs() < 10);
}

#[test]
fn whoever_collides_in_many_files_reads_of_ten() {
    let files: Vec<(String, String)> = (0..30).map(|i| (format!("src/f{i:02}.txt"), "a\n".into())).collect();
    let world = World::with(&files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect::<Vec<_>>());
    let (mut ann, mut ben) = (at_work(&world, "ann"), at_work(&world, "ben"));
    files.iter().for_each(|(path, _)| ann.write(path, "ann\n"));
    ann.save();
    files.iter().for_each(|(path, _)| ben.write(path, "ben\n"));
    ben.land("Ben everywhere");
    let saved = ann.save();
    let collides = saved["collides"].as_array().unwrap();
    assert_eq!((collides.len(), &collides[10]["path"]), (11, &json!("and 20 more files: start lists them all")), "{saved:#}");
    // Which ones, it hears all the same.
    assert_eq!(ann.call("start", json!({})).unwrap()["to_settle"].as_array().unwrap().len(), 30);
}
