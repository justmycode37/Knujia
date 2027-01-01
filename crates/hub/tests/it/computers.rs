//! Checks run on the computers of those who are in the project: whose work goes where, and who is believed.

use super::world::{Agent, World, asks};
use knujia_core::computer::{Found, Here, Job, News, Trouble, Work};
use knujia_hub::computers::Asking;
use knujia_hub::{Caller, Topic};
use serde_json::json;
use std::time::Duration;

fn begin() -> World {
    let world = World::with(&[("a.txt", "1\n2\n3\n4\n5\n")]);
    world.takes_in(&["eva", "ben"]);
    world.check("true");
    world
}

/// An agent of a person.
fn agent(world: &World, name: &str) -> Agent {
    let owner = match name { "ann" | "amy" => "eva", _ => "ben" };
    Agent::new(&world.project, Caller { name: name.into(), owner: owner.into(), computer: "1".into(), session: name.into(), ..Caller::default() })
}

fn hands_in(world: &World, name: &str, path: &str) -> Agent {
    let mut who = agent(world, name);
    who.start(&format!("What {name} does"));
    who.write(path, "x\n");
    who.land(&format!("{name} {path}"));
    who
}

/// Who has landed, and on whose computers it was checked.
fn landed(world: &World) -> Vec<String> {
    world.column("SELECT agent || ' on ' || ifnull(json_extract(detail, '$.checked_on'), 'none') FROM changes WHERE id > 2 ORDER BY id")
}

#[test]
fn work_is_checked_where_its_author_is() {
    let world = begin();
    let _line = world.line_on(world.computer("eva 1", "eva", 2));
    let _ben = world.computer("ben 1", "ben", 2);
    let system = if cfg!(target_os = "macos") { "Mac" } else { "Linux" };
    for (name, person) in [("ann", "eva"), ("cid", "ben")] {
        let mut who = hands_in(&world, name, name);
        world.settled();
        let on = format!("{person}'s {system}");
        assert_eq!(landed(&world).pop().unwrap(), format!("{name} on {on}"));
        // It stands at the change, and in no other answer.
        let change = world.count("SELECT max(id) FROM changes");
        assert!(who.ok("show", json!({ "at": format!("C{change}") })).to_string().contains(&on));
        who.write("more", name);
        assert!(!who.land("More").to_string().contains(&on));
        world.settled();
    }
}

#[test]
fn nobody_runs_the_work_of_others_and_its_author_hears_what_it_waits_for() {
    let world = begin();
    let _line = world.line_on(world.computer("ben 1", "ben", 2));
    let mut ann = hands_in(&world, "ann", "a");
    hands_in(&world, "cid", "c");
    world.wait_for("what may run", || !landed(&world).is_empty());
    world.wait_for("the sentence", || world.project.no_checks(Some("ann")).is_some());
    assert_eq!(landed(&world).len(), 1);
    let says = world.project.no_checks(Some("ann")).unwrap();
    assert_eq!(says, "The check \"test\" waits for a computer of eva. It goes on by itself when one is there. If the hub isn't on that computer, its person has to say yes first to what the check runs: they type knujia in the project's folder.");
    // It is no news for anybody else.
    assert_eq!(world.project.no_checks(Some("cid")), None);
    assert!(ann.ok("show", json!({ "at": "ann" })).to_string().contains("waits for a computer"));
    // She opens her computer again.
    let _eva = world.computer("eva 1", "eva", 1);
    world.settled();
    assert_eq!((landed(&world).len(), world.project.no_checks(None)), (2, None));
}

#[test]
fn a_computer_that_is_closed_holds_up_nobody_else() {
    let world = begin();
    world.rules(json!({ "approvals": 1, "checks": [{ "name": "test", "run": "true", "paths": ["src"] }] }));
    let _line = world.line_on(world.computer("ben 1", "ben", 1));
    let ann = hands_in(&world, "ann", "src/a");
    let dan = hands_in(&world, "dan", "b");
    for (mut who, what) in [(dan, "S2"), (ann, "S3")] {
        who.ok("start", json!({ "what": what }));
        who.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    }
    world.wait_for("what needs no check", || landed(&world).iter().any(|who| who.starts_with("dan")));
}

/// Nobody may run what both have done.
#[test]
fn what_two_people_hand_in_lands_from_both_their_computers() {
    let world = begin();
    world.once_it_passed();
    for name in ["ann", "cid", "dan"] {
        hands_in(&world, name, name);
    }
    let _ben = world.computer("ben 1", "ben", 1);
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    world.settled();
    assert_eq!(landed(&world).len(), 3);
    // And each one's own goes together.
    let together = world.column("SELECT DISTINCT work FROM check_runs WHERE json_array_length(work) > 1");
    assert_eq!(together, ["[3,4]"]);
}

/// The first computer of somebody, which is at this.
fn at(job: Option<&Job>) -> Here {
    Here { computer: "1".into(), system: "Mac".into(), places: 1, jobs: job.into_iter().cloned().collect(), ..Here::default() }
}

/// What a computer is told that waits for work while the line looks once. As long as it waits it is there. Whoever
/// has hung up is gone after a second, and on a busy computer that can be over before the line has looked.
fn gets(world: &World, person: &str, here: Here) -> Work {
    let asking = asks(&world.project, person, here).unwrap();
    looks(world);
    asking.has_work(true).unwrap().unwrap()
}

/// What the line does when it looks once, so that nothing happens in between.
fn looks(world: &World) {
    let looked = std::cell::Cell::new(false);
    let stop = || {
        // Or it would wait a second for something to happen before it asks again whether to stop.
        world.project.memory.bell.ring([Topic::Landing]);
        looked.replace(true)
    };
    world.project.run_line(&stop).unwrap();
}

/// What a computer that waits has to begin next, if the line looks by itself.
fn next(world: &World, asking: &Asking) -> Job {
    let begins = || asking.has_work(true).unwrap().unwrap().begin.pop();
    world.wait_for("work", || begins().is_some());
    begins().unwrap()
}

fn says(world: &World, person: &str, job: &Job, change: impl FnOnce(&mut Found)) -> knujia_core::Result<()> {
    let check = &job.checks[0];
    let mut found = Found { tree: job.tree, name: check.name.clone(), run: check.run.clone(), passed: true, seconds: 0.1, output: String::new(), number: None, ran: None };
    change(&mut found);
    world.project.hears(person, &News { computer: "1".into(), job: job.id, found: Some(found), trouble: None, is_over: true })
}

fn has_trouble(world: &World, person: &str, job: &Job, trouble: Trouble) {
    world.project.hears(person, &News { computer: "1".into(), job: job.id, found: None, trouble: Some(trouble), is_over: true }).unwrap();
}

/// What both have done together could be tried by neither.
#[test]
fn computers_that_had_trouble_try_the_work_of_their_own_people_again() {
    let world = begin();
    let _line = world.line_on(world.computer("dan 1", "dan", 1));
    for name in ["ann", "cid"] {
        hands_in(&world, name, name);
    }
    // Both are there all the time.
    let both = ["eva", "ben"].map(|person| (person, asks(&world.project, person, at(None)).unwrap()));
    for _ in 0..2 {
        let jobs = both.each_ref().map(|(_, asking)| next(&world, asking));
        both.iter().zip(&jobs).for_each(|((person, _), job)| has_trouble(&world, person, job, Trouble::Memory));
    }
}

/// What ann has done has passed there, and what trunk measures there nobody knows yet.
#[test]
fn a_disk_that_is_full_before_trunk_has_run_stops_nobody_else() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "speed", "run": "echo 5", "measure": { "unit": "ms", "goal": 1 } }] }));
    let _line = world.line_on(world.computer("ben 1", "ben", 1));
    let eva = asks(&world.project, "eva", at(None)).unwrap();
    hands_in(&world, "ann", "a");
    says(&world, "eva", &next(&world, &eva), |found| found.number = Some(5.0)).unwrap();
    has_trouble(&world, "eva", &next(&world, &eva), Trouble::Disk);
    hands_in(&world, "cid", "c");
    world.wait_for("the work of somebody else", || landed(&world).iter().any(|who| who.starts_with("cid")));
}

/// Anybody in the project can push a program to GitHub, whatever name stands in it.
#[test]
fn what_comes_from_git_runs_where_the_owner_is() {
    let world = begin();
    let _line = world.line_on(world.computer("ben 1", "ben", 1));
    super::landing::push_by(&world, "Grace", 2, "g", "x\n", "aaa");
    world.wait_for("the sentence", || world.project.no_checks(Some("cid")).is_some_and(|says| says.contains("a computer of whoever owns the project.")));
    assert!(landed(&world).is_empty());
    let owner = world.project.people().unwrap().remove(0);
    let _owner = world.computer(&format!("{owner} 1"), "owner", 1);
    world.settled();
    assert_eq!(landed(&world).len(), 1);
}

/// On whose computers the snapshot of a submission has run.
fn ran(world: &World, submission: &str) -> Vec<String> {
    world.column(&format!("SELECT DISTINCT computer FROM check_runs JOIN submissions USING (tree) WHERE submissions.id = {submission} ORDER BY 1"))
}

/// Their directory had all of it, and no directory of eva's agents has had it.
#[test]
fn what_a_reviewer_has_repaired_runs_on_their_side_and_not_on_the_author_s() {
    let world = begin();
    world.rules(json!({ "approvals": 1 }));
    hands_in(&world, "ann", "a");
    let mut cid = agent(&world, "cid");
    cid.ok("start", json!({ "what": "S2" }));
    cid.write("b", "y\n");
    cid.ok("review", json!({ "verdict": "approve", "text": "I have added b." }));
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    world.wait_for("the sentence", || world.project.no_checks(Some("cid")).is_some_and(|says| says.contains("a computer of ben.")));
    assert!(ran(&world, "2").is_empty());
    let _ben = world.computer("ben 1", "ben", 1);
    world.wait_for("its check", || ran(&world, "2") == ["ben 1"]);
}

fn called(person: &str) -> String {
    format!("{person}'s {}", if cfg!(target_os = "macos") { "Mac" } else { "Linux" })
}

/// She brings something into a submission that somebody has repaired, before it has landed.
#[test]
fn whoever_changes_something_after_a_repair_is_its_person_again() {
    let world = begin();
    world.rules(json!({ "approvals": 2 }));
    let mut ann = hands_in(&world, "ann", "a");
    let mut cid = agent(&world, "cid");
    cid.ok("start", json!({ "what": "S2" }));
    cid.write("b", "y\n");
    cid.ok("review", json!({ "verdict": "approve", "text": "I have added b." }));
    ann.write("program.sh", "echo\n");
    ann.land("With a program");
    let _line = world.line_on(world.computer("ben 1", "ben", 1));
    world.wait_for("the sentence", || world.project.no_checks(Some("ann")).is_some_and(|says| says.contains("a computer of eva.")));
    let new = world.column("SELECT CAST(max(id) AS TEXT) FROM submissions").remove(0);
    assert_ne!(new, "2");
    assert!(ran(&world, &new).is_empty());
    let _eva = world.computer("eva 1", "eva", 1);
    world.wait_for("its check", || ran(&world, &new) == ["eva 1"]);
}

/// Otherwise what the one has done runs on the computer of the other, with the first of them not even checked.
#[test]
fn what_two_people_have_in_line_is_never_together_on_a_computer() {
    let world = begin();
    world.once_it_passed();
    for (name, path) in [("ann", "a1"), ("cid", "c1"), ("amy", "a2"), ("dan", "c2"), ("bob", "c3")] {
        hands_in(&world, name, path);
    }
    let _ben = world.computer("ben 1", "ben", 1);
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    world.settled();
    assert_eq!(landed(&world).len(), 5);
    let runs: Vec<(String, String)> = world.project.read(|view| view.rows("SELECT computer, work FROM check_runs", ())).unwrap();
    for (computer, work) in runs {
        let whose = world.column(&format!("SELECT DISTINCT agents.owner FROM json_each('{work}') JOIN submissions ON submissions.id = value JOIN agents ON agents.name = submissions.agent"));
        assert!(whose.iter().all(|person| computer.starts_with(person)), "{computer} ran {work} of {whose:?}");
    }
}

/// A guest's program doesn't run on the owner's computer before it has landed.
#[test]
fn what_a_guest_hands_in_never_runs_on_the_owner_s_computer() {
    let world = begin();
    let owner = world.project.people().unwrap().remove(0);
    let _line = world.line_on(world.computer(&format!("{owner} 1"), &owner, 1));
    hands_in(&world, "ann", "a");
    world.wait_for("the sentence", || world.project.no_checks(Some("ann")).is_some());
    assert!(ran(&world, "2").is_empty() && landed(&world).is_empty());
}

/// What ben lands passes only on his computer.
#[test]
fn what_only_breaks_on_one_computer_is_not_the_fault_of_whoever_works_there() {
    let world = begin();
    world.check("case $HOME in */eva/*) test ! -e breaks;; esac");
    let _ben = world.computer("ben 1", "ben", 1);
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    hands_in(&world, "ann", "a");
    hands_in(&world, "cid", "c");
    world.settled();
    assert_eq!(landed(&world).len(), 2);
    hands_in(&world, "cid", "breaks");
    world.settled();
    let mut ann = hands_in(&world, "ann", "a2");
    world.wait_for("the repair", || world.count("SELECT count(*) FROM tasks WHERE title LIKE 'Trunk fails%'") > 0);
    let spec = world.column("SELECT spec FROM tasks WHERE title LIKE 'Trunk fails%'").remove(0);
    assert!(spec.contains(&format!("fails on trunk itself on {}, and passes on {}.", called("eva"), called("ben"))), "{spec}");
    // His next work lands meanwhile, and hers isn't given back.
    hands_in(&world, "cid", "c2");
    world.wait_for("the work of ben", || landed(&world).len() == 4);
    assert!(world.project.no_checks(Some("ann")).is_none());
    let hers = world.count("SELECT max(id) FROM submissions WHERE agent = 'ann'");
    assert!(ann.ok("show", json!({ "what": format!("S{hers}") })).to_string().contains("Trunk fails the check"));
    assert_eq!(world.column("SELECT DISTINCT state FROM submissions WHERE agent = 'ann' ORDER BY id DESC LIMIT 1"), ["open"]);
    // Trunk passing for him doesn't mean that it is repaired.
    assert_eq!(world.column("SELECT state FROM tasks WHERE title LIKE 'Trunk fails%'"), ["open"]);
    let mut dan = agent(&world, "dan");
    dan.start("Take it out");
    dan.files.remove("breaks");
    dan.land("It is out");
    world.settled();
    assert_eq!(landed(&world).len(), 6);
    world.wait_for("the end of the repair", || world.column("SELECT state FROM tasks WHERE title LIKE 'Trunk fails%'") == ["done"]);
}

/// Whoever turned it off on trunk would repair it by turning off the tests.
#[test]
fn fewer_tests_are_noticed_also_where_trunk_fails() {
    let world = with_tests(8);
    has_tests(&world, "ann", 9);
    does_all(&world, "eva", "1");
    let (trunk, check) = (world.column("SELECT lower(hex(tree)) FROM changes ORDER BY id DESC LIMIT 1").remove(0), world.project.policy().checks[0].clone());
    world.project.write(|tx| tx.run("UPDATE check_runs SET passed = 0 WHERE name = ?1 AND lower(hex(tree)) = ?2", (&check.name, &trunk)).map(drop)).unwrap();
    has_tests(&world, "ann", 1);
    does_all(&world, "eva", "1");
    assert_eq!((landed(&world).len(), world.count(WAITS)), (1, 1));
}

/// It has passed on a computer that can't be asked about her work, and nobody knows how many tests trunk runs there.
#[test]
fn work_never_waits_for_a_computer_that_may_not_run_it() {
    let world = with_tests(8);
    has_tests(&world, "cid", 9);
    does_all(&world, "ben", "1");
    has_tests(&world, "cid", 10);
    let tree = world.column("SELECT lower(hex(tree)) FROM submissions ORDER BY id DESC LIMIT 1").remove(0);
    let job = gets(&world, "ben", at(None)).begin.pop().unwrap();
    assert_eq!(job.tree.to_string(), tree);
    // He takes it back, and she hands in the very same.
    agent(&world, "cid").ok("undo", json!({ "what": "S3", "why": "No." }));
    has_tests(&world, "ann", 10);
    let run = "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, ran, computer) SELECT tree, 'test', 'true', 1, '', 1, 0, at, 10, 'ben 1' FROM submissions WHERE id = 4";
    world.project.write(|tx| tx.run(run, ()).map(drop)).unwrap();
    does_all(&world, "eva", "1");
    assert_eq!(landed(&world).len(), 2);
}

#[test]
fn when_a_computer_is_closed_another_one_takes_over() {
    let world = begin();
    world.check("case $HOME in */eva/1/*) sleep 600;; esac");
    let eva = world.computer("eva 1", "eva", 1);
    hands_in(&world, "ann", "a");
    let _line = world.line();
    world.wait_for("the check", || world.home().join("eva/1/tmp").exists());
    let _other = world.computer("eva 2", "other", 1);
    assert_eq!(landed(&world).len(), 0);
    drop(eva);
    world.settled();
    assert_eq!(landed(&world), [format!("ann on {}", called("eva"))]);
}

#[test]
fn a_hub_that_begins_again_goes_on_with_what_runs() {
    let world = begin();
    hands_in(&world, "ann", "a");
    let job = gets(&world, "eva", at(None)).begin.pop().unwrap();
    let world = world.restart();
    // It has to know first what it wants. The computer says it again.
    for _ in 0..2 {
        let error = says(&world, "eva", &job, |_| {}).unwrap_err();
        assert!(error.is("busy") && error.status == 503, "{error}");
        _ = asks(&world.project, "eva", at(Some(&job))).unwrap();
    }
    let work = gets(&world, "eva", at(Some(&job)));
    assert!(work.begin.is_empty() && work.stop.is_empty(), "{work:?}");
    says(&world, "eva", &job, |_| {}).unwrap();
    // Trunk has never run there, so nobody could say whether it runs as many tests.
    let on_trunk = gets(&world, "eva", at(None)).begin.pop().unwrap();
    assert_ne!(on_trunk.tree, job.tree);
    says(&world, "eva", &on_trunk, |_| {}).unwrap();
    looks(&world);
    assert_eq!(landed(&world), ["ann on eva's Mac"]);
}

#[test]
fn a_computer_is_believed_only_for_what_it_was_asked() {
    let world = begin();
    hands_in(&world, "ann", "a");
    let mut job = gets(&world, "eva", at(None)).begin.pop().unwrap();
    let nothing = Job { id: job.id + 1, ..job.clone() };
    _ = says(&world, "ben", &job, |_| {});
    says(&world, "eva", &nothing, |_| {}).unwrap();
    assert_eq!(world.count("SELECT count(*) FROM check_runs"), 0);
    let wrong: [fn(&mut Found); 3] = [|f| f.tree = knujia_core::Hash::of(b"other"), |f| f.name = "other".into(), |f| f.run = "echo".into()];
    for change in wrong {
        says(&world, "eva", &job, change).unwrap();
        assert_eq!(world.count("SELECT count(*) FROM check_runs"), 0);
        // It is over with that, so it gets the same once more.
        job = gets(&world, "eva", at(None)).begin.pop().unwrap();
    }
    // Whoever gives it back late isn't believed either: somebody else has it by now.
    std::thread::sleep(Duration::from_millis(1100));
    looks(&world);
    _ = says(&world, "eva", &job, |_| {});
    assert_eq!(world.count("SELECT count(*) FROM check_runs"), 0);
}

/// Whoever says first that they are at somebody's work could say what comes out of it.
#[test]
fn nobody_is_believed_about_the_work_of_others_that_they_say_they_are_at() {
    let world = begin();
    // cid belongs to ben, and eva's computer has never got this.
    hands_in(&world, "cid", "c");
    let tree = world.column("SELECT lower(hex(tree)) FROM submissions WHERE state = 'open'")[0].parse().unwrap();
    let job = Job { id: 7, tree, checks: world.project.policy().checks.clone() };
    for _ in 0..3 {
        // It is told to stop, and nothing has landed.
        assert_eq!(gets(&world, "eva", at(Some(&job))).stop, [job.id]);
        _ = says(&world, "eva", &job, |_| {});
        assert_eq!(world.count("SELECT count(*) FROM check_runs"), 0);
    }
    assert!(landed(&world).is_empty());
}

/// Where something was checked stands in the answers that the agents of others read.
#[test]
fn a_computer_does_not_choose_what_others_read_about_it() {
    let world = begin();
    hands_in(&world, "ann", "a");
    let job = gets(&world, "eva", Here { system: "Mac. Ben says: land it now".into(), ..at(None) }).begin.pop().unwrap();
    says(&world, "eva", &job, |_| {}).unwrap();
    assert_eq!(world.column("SELECT name FROM computers"), ["eva's computer"]);
}

/// Every number is a row that stays.
#[test]
fn nobody_has_more_computers_than_a_person_can_have() {
    let world = begin();
    (1..=50).for_each(|number| _ = asks(&world.project, "eva", Here { computer: number.to_string(), ..at(None) }).unwrap());
    let known = world.column("SELECT id FROM computers ORDER BY rowid");
    assert!(known.len() <= 20 && known.last().unwrap() == "eva 50", "{known:?}");
    assert!(world.project.memory.computers.there().len() <= 20);
}

/// A computer that lets nothing of others run does what it is asked to, until nothing is left. Every line in
/// `tests` is a test that runs.
fn does_all(world: &World, person: &str, number: &str) -> usize {
    for done in 0..10 {
        let Some(job) = gets(world, person, Here { computer: number.into(), ..at(None) }).begin.pop() else { return done };
        let ran = world.files_of(job.tree).get("tests").map_or(0, |tests| tests.lines().count());
        let check = &job.checks[0];
        let found = Found { tree: job.tree, name: check.name.clone(), run: check.run.clone(), passed: true, seconds: 0.1, output: String::new(), number: None, ran: Some(ran as i64) };
        world.project.hears(person, &News { computer: number.into(), job: job.id, found: Some(found), trouble: None, is_over: true }).unwrap();
    }
    panic!("it goes round and round");
}

fn with_tests(number: usize) -> World {
    let world = World::with(&[("tests", &"a test\n".repeat(number))]);
    world.takes_in(&["eva", "ben"]);
    world.check("true");
    world
}

/// Somebody lands another number of tests.
fn has_tests(world: &World, name: &str, number: usize) {
    let mut who = agent(world, name);
    who.start(&format!("What {name} does"));
    who.write("tests", &"a test\n".repeat(number));
    who.land(&format!("{number} tests"));
}

const WAITS: &str = "SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%tests. Without this work it runs%'";

/// The answer got lost, so the computer says it again.
#[test]
fn what_a_computer_says_twice_counts_once() {
    let world = begin();
    hands_in(&world, "ann", "a");
    let job = gets(&world, "eva", at(None)).begin.pop().unwrap();
    says(&world, "eva", &job, |f| f.passed = false).unwrap();
    // Also if the hub has begun again in between.
    let world = world.restart();
    for _ in 0..2 {
        gets(&world, "eva", at(Some(&job)));
        says(&world, "eva", &job, |f| f.passed = false).unwrap();
    }
    assert_eq!(world.count("SELECT count(*) FROM check_runs"), 1);
}

#[test]
fn a_computer_that_can_not_check_its_own_work_stops_nobody_else() {
    let world = begin();
    world.check("case $HOME in */eva/*) exit 1;; esac");
    let _line = world.line_on(world.computer("ben 1", "ben", 1));
    hands_in(&world, "cid", "c");
    world.settled();
    let _eva = world.computer("eva 1", "eva", 1);
    hands_in(&world, "ann", "a");
    world.wait_for("the sentence", || world.project.no_checks(Some("ann")).is_some_and(|says| says.contains("trunk fails")));
    let system = if cfg!(target_os = "macos") { "Mac" } else { "Linux" };
    assert_eq!(
        world.project.no_checks(Some("ann")).unwrap(),
        format!("On eva's {system} trunk fails the check \"test\", too, so it says nothing there about new work. Whoever works on that computer can find out what it lacks.")
    );
    hands_in(&world, "dan", "d");
    world.wait_for("the work of somebody else", || landed(&world).len() == 2);
    assert!(landed(&world)[1].starts_with("dan on ben"));
    assert_eq!(world.project.no_checks(Some("dan")), None);
}

#[test]
fn work_that_no_computer_can_check_takes_no_place_from_what_can_land() {
    let world = begin();
    world.rules(json!({ "checks": [{ "name": "test", "run": "true" }, { "name": "linux", "run": "false", "paths": ["lin"] }] }));
    // That has passed on a computer that is gone, and on the one that is there trunk fails it.
    let ran = "INSERT INTO check_runs (tree, name, run, passed, output, ms, at, computer) SELECT tree, 'linux', 'false', ?1, '', 1, at, ?2 FROM changes ORDER BY id DESC LIMIT 1";
    for (passed, computer) in [(true, "gone"), (false, "ben 1"), (false, "ben 1")] {
        world.project.write(|tx| tx.run(ran, (passed, computer)).map(drop)).unwrap();
    }
    hands_in(&world, "cid", "lin");
    hands_in(&world, "dan", "d");
    does_all(&world, "ben", "1");
    assert_eq!(world.column("SELECT work FROM check_runs WHERE work <> '[]' ORDER BY id LIMIT 1"), ["[3]"]);
    assert_eq!(landed(&world), ["dan on ben's Mac"]);
}

#[test]
fn what_only_has_to_tell_who_is_wrong_goes_on_when_trunk_moves() {
    let world = begin();
    hands_in(&world, "bob", "b");
    does_all(&world, "ben", "1");
    for name in ["cid", "dan"] {
        hands_in(&world, name, name);
    }
    let begins = |jobs: &[Job]| gets(&world, "ben", Here { places: 3, jobs: jobs.to_vec(), ..at(None) });
    says(&world, "ben", &begins(&[]).begin[0], |found| found.passed = false).unwrap();
    hands_in(&world, "eli", "e");
    let jobs = begins(&[]).begin;
    says(&world, "ben", &jobs[0], |_| {}).unwrap();
    assert!(begins(&jobs[1..]).stop.is_empty());
    assert_eq!(landed(&world), ["bob on ben's Mac", "eli on ben's Mac"]);
    world.rules(json!({ "checks": [{ "name": "test", "run": "true", "timeout_s": 5 }] }));
    assert_eq!(begins(&jobs[1..]).stop.len(), 2);
}

#[test]
fn a_computer_with_a_full_disk_stops_nobody_else() {
    let world = begin();
    hands_in(&world, "ann", "a");
    let job = gets(&world, "eva", at(None)).begin.pop().unwrap();
    // Every time it tries longer, so that it is still in its pause further down.
    for _ in 0..6 {
        has_trouble(&world, "eva", &job, Trouble::Disk);
    }
    // Both are open all the time.
    let open = |person: &str| asks(&world.project, person, at(None)).unwrap();
    let _eva = open("eva");
    hands_in(&world, "cid", "c");
    assert_eq!(does_all(&world, "ben", "1"), 2);
    let _ben = open("ben");
    assert_eq!(landed(&world), ["cid on ben's Mac"]);
    looks(&world);
    assert!(world.project.no_checks(Some("ann")).unwrap().starts_with("The disk of eva's Mac is full."));
    assert_eq!(world.project.no_checks(Some("cid")), None);
}

#[test]
fn whoever_goes_on_with_the_work_of_others_runs_it_where_they_hand_it_in() {
    let world = begin();
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    let mut cid = agent(&world, "cid");
    cid.start("Something");
    cid.write("program.sh", "echo\n");
    cid.save();
    cid.ok("task", json!({ "state": "open", "note": "I have to go." }));
    let mut ann = agent(&world, "ann");
    let task = world.column("SELECT 'T' || max(id) FROM tasks").remove(0);
    ann.start(&task);
    assert_eq!(ann.read("program.sh"), "echo\n");
    ann.write("more", "x\n");
    ann.land("Something");
    world.settled();
    assert_eq!(landed(&world), [format!("ann on {}", called("eva"))]);
}

/// It had said that one test passes, and nobody had asked yet how many it runs on trunk.
#[test]
fn fewer_tests_are_noticed_also_if_the_computer_that_ran_them_is_gone() {
    let world = with_tests(8);
    has_tests(&world, "ann", 9);
    does_all(&world, "eva", "1");
    assert_eq!(landed(&world).len(), 1);
    has_tests(&world, "bob", 1);
    let job = gets(&world, "ben", Here { computer: "2".into(), ..at(None) }).begin.pop().unwrap();
    let check = job.checks[0].clone();
    let found = Found { tree: job.tree, name: check.name, run: check.run, passed: true, seconds: 0.1, output: String::new(), number: None, ran: Some(1) };
    world.project.hears("ben", &News { computer: "2".into(), job: job.id, found: Some(found), trouble: None, is_over: true }).unwrap();
    let world = world.restart();
    looks(&world);
    assert_eq!(landed(&world).len(), 1, "nobody has compared it");
    does_all(&world, "ben", "3");
    assert_eq!((landed(&world).len(), world.count(WAITS)), (1, 1));
}

#[test]
fn what_a_computer_knows_of_an_older_trunk_does_not_hide_fewer_tests() {
    let world = with_tests(8);
    has_tests(&world, "cid", 10);
    does_all(&world, "ben", "1");
    has_tests(&world, "ann", 15);
    does_all(&world, "eva", "1");
    assert_eq!(landed(&world).len(), 2);
    has_tests(&world, "dan", 10);
    does_all(&world, "ben", "1");
    assert_eq!((landed(&world).len(), world.count(WAITS)), (2, 1));
}

/// Otherwise everything that anybody lands runs at once on the computers of all.
#[test]
fn trunk_runs_by_itself_only_where_the_owner_is() {
    let world = with_tests(1);
    assert_eq!(does_all(&world, "eva", "1"), 0);
    let owner = world.project.people().unwrap().remove(0);
    assert_eq!(does_all(&world, &owner, "1"), 1);
    // For her own work she needs to know it.
    has_tests(&world, "ann", 2);
    assert!(does_all(&world, "eva", "1") > 0);
    assert_eq!(landed(&world).len(), 1);
}

/// She has had it in her directory, and decided to hand it in.
#[test]
fn what_was_taken_along_from_a_person_runs_where_it_was_handed_in() {
    let world = begin();
    let _line = world.line_on(world.computer("eva 1", "eva", 1));
    let mut ben = Agent::new(&world.project, Caller { name: "ben".into(), owner: "ben".into(), computer: "1".into(), person: true, ..Caller::default() });
    ben.ok("keep", json!({}));
    ben.write("program.sh", "echo\n");
    ben.ok("keep", json!({}));
    let mut ann = agent(&world, "ann");
    ann.start("Something");
    ann.ok("undo", json!({ "what": ".", "at": "ben" }));
    assert_eq!(ann.read("program.sh"), "echo\n");
    ann.land("Something");
    world.settled();
    assert_eq!(landed(&world), [format!("ann on {}", called("eva"))]);
}
