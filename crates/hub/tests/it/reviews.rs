//! Second opinions that repair.

use super::world::World;
use knujia_hub::rows::Landing;
use knujia_core::ids::{ChangeId, SubmissionId};
use serde_json::json;

const CODE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

/// Work of ann that waits for a review.
fn waiting(set: serde_json::Value) -> (World, super::world::Agent) {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(set);
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    let handed = ann.land("One is a number now");
    assert_eq!(handed, json!({ "handed_in": "S2" }));
    (world, ann)
}

#[test]
fn what_a_reviewer_repairs_goes_along() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    let mut ben = world.agent("ben");
    let job = ben.ok("start", json!({}));
    assert_eq!(job["review"], "S2 by ann: One is a number now");
    assert_eq!((job["why"].as_str(), job["changed"][0].as_str()), (Some("Because."), Some("a.txt: +1 -1 lines")), "{job:#}");
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1"));
    let page = world.project.handed(SubmissionId(2)).unwrap();
    assert_eq!((page.title.as_str(), page.state, page.change, page.size.lines), ("One is a number now", Landing::Open, None, Some((1, 1))));
    ben.write("a.txt", &CODE.replace("one", "1").replace("two", "2"));
    let given = ben.ok("review", json!({ "verdict": "approve", "text": "Two was missing." }));
    assert_eq!(given["now"], "ann has to see what was changed in it.");
    let heard = ann.agrees();
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1").replace("two", "2"));
    // It was never a task of the reviewer's: one took it for that, and tried four calls to finish it.
    assert_eq!((job["for"].as_str(), job.get("task")), (Some("T2 Numbers"), None));
    assert!(ben.fails("land", json!({ "summary": "One", "why": "-" })).next[0].contains("call start"));
    assert!(ben.workspace.is_none());
    let news = heard + &ann.news();
    assert!(news.contains("S2 landed as C3") && news.contains("ben approves (repaired a.txt): Two was missing."), "{news}");
    assert_eq!((ann.workspace, ann.read("a.txt")), (None, world.trunk()["a.txt"].clone()));
    let detail = world.column("SELECT detail FROM changes WHERE id = 3").remove(0);
    assert!(detail.contains(r#""repaired":["a.txt"]"#), "{detail}");
    let (page, size) = (world.project.handed(SubmissionId(2)).unwrap(), world.project.size(ChangeId(3)).unwrap());
    assert_eq!((page.change, size.lines, size.seen_by.iter().map(|face| &*face.name).collect::<Vec<_>>()), (Some(ChangeId(3)), Some((2, 2)), vec!["ben"]));
}

/// Somebody saw 268 MB of build output in it, and was refused because they ran on the author's model.
#[test]
fn whoever_sees_a_mistake_can_say_no_whatever_they_run_on() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    ben.who.model = ann.who.model.clone();
    cid.save();
    let refused = ben.fails("start", json!({ "what": "S2" }));
    assert!(refused.is("cannot_review") && refused.next[1].contains("review --verdict changes --what S2"), "{refused:?}");
    let no = |what: &str| json!({ "verdict": "changes", "what": what, "text": "It has your build in it." });
    assert_eq!(ann.fails("review", no("S2")).next, ["undo S2 takes it out of the line."]);
    assert_eq!(ben.fails("review", json!({ "verdict": "approve", "what": "S2", "text": "Fine." })).next, ["start S2 gives it to you."]);
    assert_eq!(ben.ok("review", no("S2"))["now"], "ann gets it back, with your words.");
    assert_eq!(ben.files.get("a.txt").map(|(_, text)| text.to_vec()), Some(CODE.into()), "their files stay as they are");
    assert!(ann.news().contains("It has your build in it."));
    assert_eq!(world.column("SELECT state FROM submissions WHERE id = 2"), ["changes"]);
    assert!(ben.fails("review", no("S2")).is("over"));
}

/// One sentence settled it, and the author had to hand in the very same thing again, at the end of the line.
#[test]
fn whoever_wanted_changes_can_say_yes_after_all() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    let say = |verdict: &str, text: &str| json!({ "verdict": verdict, "what": "S2", "text": text });
    ben.ok("start", json!({}));
    ben.ok("review", say("changes", "Why a number?"));
    // What others land meanwhile, and she has with her next save, isn't hers.
    world.person("eva").ok("keep", json!({}));
    let mut eva = world.person("eva");
    eva.write("c.txt", "c\n");
    eva.land("Something else");
    assert!(ann.news().contains("Why a number?"));
    assert_eq!(ben.ok("review", say("approve", "I see."))["now"], "S2 is in line again. It goes on to trunk.");
    assert!(ann.news().contains("is in line again, where it was. ben: I see."));
    // Whoever hasn't looked at it takes back only their no.
    let mut cid = world.agent("cid");
    cid.ok("review", say("changes", "Wait."));
    assert_eq!(cid.ok("review", say("approve", "Go on."))["now"], "S2 is in line again. It goes on to trunk.");
    assert_eq!(world.column("SELECT agent || ' ' || verdict FROM reviews"), ["ben approve"]);
    ben.ok("review", say("changes", "No, wait."));
    ann.write("a.txt", "one\n");
    ann.land("One is a word again");
    assert!(ben.fails("review", say("approve", "Now I see.")).is("over"));
}

/// The second step landed without the first, and its task was done.
#[test]
fn a_yes_after_all_is_not_for_a_step_whose_first_one_has_come_back() {
    let world = World::with(&[("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let mut ann = world.agent("ann");
    ann.start("Numbers");
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.ok("land", json!({ "summary": "One", "why": "-", "more": true }));
    ann.write("b.txt", "2\n");
    ann.land("Two");
    let mut ben = world.agent("ben");
    let say = |verdict: &str, what: &str| json!({ "verdict": verdict, "what": what, "text": "Hm." });
    ben.ok("review", say("changes", "S3"));
    ben.ok("review", say("changes", "S2"));
    let error = ben.fails("review", say("approve", "S3"));
    assert!(error.is("over") && error.message.contains("ann has gone on with T2"), "{error:?}");
    // What she hands in now has both in it, and whatever came back before that is over.
    ann.land("Both");
    ben.ok("review", say("changes", "S4"));
    ben.ok("review", say("approve", "S4"));
    assert_eq!(world.column("SELECT state FROM submissions WHERE id > 1"), ["changes", "changes", "open"]);
}

/// The task was done in ann's name while cid was on it, who heard nothing.
#[test]
fn a_yes_after_all_is_not_for_a_task_that_somebody_else_goes_on_with() {
    for is_silent in [true, false] {
        let (world, mut ann) = waiting(json!({ "approvals": 1 }));
        let mut ben = world.agent("ben");
        let say = |verdict: &str| json!({ "verdict": verdict, "what": "S2", "text": "Hm." });
        ben.ok("review", say("changes"));
        if is_silent {
            world.time_out();
        } else {
            ann.ok("task", json!({ "task": "T2", "state": "open", "note": "Somebody else." }));
            let error = ben.fails("review", say("approve"));
            assert!(error.is("over") && error.message.contains("nobody is on it"), "{error:?}");
        }
        let mut cid = world.agent("cid");
        cid.ok("start", json!({ "what": "T2" }));
        cid.write("a.txt", &CODE.replace("one", "eins"));
        cid.save();
        let error = ben.fails("review", say("approve"));
        assert!(error.is("over") && error.message.contains("cid has gone on with T2"), "{error:?}");
    }
}

/// What ann had done since was in work that belonged to nothing.
#[test]
fn a_yes_after_all_is_not_for_work_that_its_author_has_gone_on_with() {
    for proposes in [true, false] {
        let (world, mut ann) = waiting(json!({ "approvals": 1 }));
        let mut ben = world.agent("ben");
        let say = |verdict: &str| json!({ "verdict": verdict, "what": "S2", "text": "Hm." });
        ben.ok("start", json!({}));
        if proposes {
            ben.write("fix.txt", "missing\n");
        }
        ben.ok("review", say("changes"));
        if !proposes {
            ann.save();
            ann.write("b.txt", "2\n");
            ann.save();
        }
        let error = ben.fails("review", say("approve"));
        assert!(error.is("over") && error.message.contains("ann has gone on with T2"), "{error:?}");
    }
}

/// Fewer tests had run, and his yes counted without a word about that.
#[test]
fn a_yes_after_all_is_only_for_what_somebody_has_seen() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    let say = |verdict: &str| json!({ "verdict": verdict, "what": "S2", "text": "Hm." });
    ben.ok("start", json!({}));
    let mut s = world.project.read(|view| view.submission(SubmissionId(2))).unwrap();
    world.project.write(|tx| crate::reviews::note_fewer(tx, &mut s, &["The check \"test\" ran 3 tests fewer".into()])).unwrap();
    ben.ok("review", say("changes"));
    let said = ben.ok("review", say("approve"));
    assert!(said["now"].as_str().unwrap().ends_with("For your yes you have to see it: start S2."), "{said}");
}

/// Two mistakes stood at the end of a long yes, and its author couldn't find a way to read them.
#[test]
fn a_long_yes_can_be_read_to_its_end() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.ok("review", json!({ "verdict": "approve", "text": format!("{}Two is still a word.", "Fine. ".repeat(100)) }));
    world.settled();
    let news = ann.news();
    let change = ann.ok("show", json!({ "what": "C3" }))["reviews"][0].to_string();
    for cut in [&news, &change] {
        assert!(cut.contains("ben approves: Fine.") && cut.contains("… (all of it: show S2)") && !cut.contains("still a word"), "{cut}");
    }
    assert!(ann.ok("show", json!({ "what": "S2" }))["reviews"][0].as_str().unwrap().ends_with("Two is still a word."));
}

#[test]
fn a_repair_is_not_lost_when_its_author_lands_again() {
    // Whether ann has something new, and whether ben is done.
    for (new, approved) in [(false, true), (true, true), (true, false)] {
        let (world, mut ann) = waiting(json!({ "approvals": 1 }));
        let mut ben = world.agent("ben");
        ben.ok("start", json!({}));
        ben.write("fix.txt", "missing\n");
        if approved {
            ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        } else {
            ben.ok("keep", json!({}));
        }
        if new {
            ann.write("b.txt", "more\n");
        }
        let handed = ann.land("One is a number now");
        assert!(handed["handed_in"].is_string(), "it isn't what was worked out any more: {handed:#}");
        if new {
            let news = handed["news"].to_string();
            assert!(news.contains("What ben has repaired in S2 is in your files now: fix.txt."), "{handed:#}");
            assert_eq!(ann.read("fix.txt"), "missing\n");
            // A part of it is ben's now.
            let mut cid = world.agent("cid");
            cid.ok("start", json!({ "what": "S3" }));
            assert_eq!((&*cid.read("fix.txt"), &*cid.read("b.txt")), ("missing\n", "more\n"));
            cid.ok("review", json!({ "verdict": "approve", "text": "Now it is complete." }));
        } else {
            // She has heard of it with that.
            ann.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
        }
        let _line = world.line();
        world.settled();
        assert_eq!((&*world.trunk()["fix.txt"], world.trunk().contains_key("b.txt")), ("missing\n", new));
    }
}

#[test]
fn a_repair_is_not_lost_when_the_work_fails() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    world.rules(json!({ "checks": [{ "name": "test", "run": "! test -e fix.txt" }] }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("fix.txt", "missing\n");
    ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
    let _line = world.line();
    world.settled();
    let news = ann.news();
    assert!(news.contains("fails the check") && news.contains("What ben has repaired in S2"), "{news}");
    assert_eq!(ann.read("fix.txt"), "missing\n");
}

#[test]
fn wanted_changes_arrive_as_a_proposal() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("a.txt", &CODE.replace("one", "uno"));
    ben.ok("review", json!({ "verdict": "changes", "text": "It has to be Italian." }));
    let news = ann.news();
    assert!(news.contains("S2") && news.contains("It has to be Italian."), "{news}");
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "uno"));
    ann.ok("undo", json!({}));
    assert_eq!(ann.read("a.txt"), CODE.replace("one", "1"));
    world.rules(json!({ "approvals": 0 }));
    let mut cid = world.agent("cid");
    cid.write("b.txt", "b\n");
    cid.land("Something else");
    world.rules(json!({ "approvals": 1 }));
    // The second time only what is new counts, and not what others have landed.
    ann.write("a.txt", &CODE.replace("one", "uno, 1"));
    ann.save();
    ann.land("One is Italian");
    let again = ben.ok("start", json!({}));
    assert_eq!(again["your_last_review"], "changes: It has to be Italian.");
    let changed = again["changed"].to_string();
    assert!(changed.contains("a.txt") && !changed.contains("b.txt"), "{changed}");
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id"), ["landed", "changes", "landed", "open"]);
}

#[test]
fn nobody_reviews_themselves_also_not_under_another_name() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    assert!(ann.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    let mut twin = world.agent("twin");
    twin.who.session = ann.who.session.clone();
    assert!(twin.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    // Somebody else with the same model, as long as one with another model is here.
    let (mut cid, mut dan) = (world.agent("cid"), world.agent("dan"));
    dan.who.model = ann.who.model.clone();
    cid.save();
    assert!(dan.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    assert!(dan.ok("start", json!({}))["nothing"].is_string());
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn a_team_of_one_model_can_land() {
    let (world, ann) = waiting(json!({ "approvals": 1 }));
    let mut dan = world.agent("dan");
    dan.who.model = ann.who.model.clone();
    // The first files came from an agent with another model.
    world.project.write(|tx| tx.run("UPDATE agents SET model = ?1", (&ann.who.model,))).unwrap();
    assert!(dan.ok("start", json!({}))["review"].is_string());
}

#[test]
fn an_agent_of_another_person_may_say_yes_whatever_it_runs_on() {
    let world = World::with(&[("a.txt", CODE)]);
    world.takes_in(&["ben"]);
    world.time_out();
    world.rules(json!({ "approvals": 1 }));
    let owner = world.project.people().unwrap().remove(0);
    let [mut ann, mut twin, mut kim] = [("ann", &*owner), ("twin", &*owner), ("kim", "ben")].map(|(name, owner)| {
        let mut who = world.agent(name);
        (who.who.owner, who.who.model) = (owner.into(), "opus".into());
        who.save();
        who
    });
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("One is a number now");
    let error = twin.fails("start", json!({ "what": "S2" }));
    assert!(error.message.contains("an agent of another person, or another model than the author's"), "{error:?}");
    assert!(kim.ok("start", json!({}))["review"].is_string());
    assert_eq!(kim.ok("review", json!({ "verdict": "approve", "text": "Fine." }))["now"], "It goes on to trunk.");
}

/// Otherwise a guest lets their second agent say yes, and nobody of the project has seen it. That holds where the
/// project wants a yes, and where only the checks get weaker.
#[test]
fn the_work_of_a_guest_needs_a_yes_from_another_person_also_if_none_is_here() {
    for approvals in [1, 0] {
        let world = World::with(&[("check.py", RULES), ("a.txt", CODE)]);
        world.time_out();
        world.takes_in(&["kim"]);
        world.rules(json!({ "approvals": approvals, "checks": [{ "name": "check", "run": "true check.py" }] }));
        let owner = world.project.people().unwrap().remove(0);
        let [mut guest, mut second, mut ann, mut twin] = [("guest", "kim"), ("second", "kim"), ("ann", &*owner), ("twin", &*owner)].map(|(name, owner)| {
            let mut who = world.agent(name);
            who.who.owner = owner.into();
            who
        });
        let weaker = |who: &mut super::world::Agent, rest: &str| {
            who.start("Checks");
            who.write("check.py", rest);
            who.land("Nothing is checked any more")["handed_in"].as_str().unwrap().to_string()
        };
        let id = weaker(&mut guest, &RULES[RULES.find("if too").unwrap()..]);
        second.save();
        let waits = format!("a review by somebody of another person: {owner} has been asked");
        assert!(guest.ok("show", json!({ "what": &id }))["waits_for"].to_string().contains(&waits));
        let today = world.project.today(0).unwrap().waiting;
        assert_eq!((&*today[0].title, &*today[0].who.name), ("Needs a yes: Nothing is checked any more", "guest"));
        // Neither another model of theirs, nor they themselves.
        let mut kim = world.person("kim");
        for who in [&mut second, &mut kim] {
            let error = who.fails("start", json!({ "what": &id }));
            assert!(error.is("cannot_review") && error.message.contains(&format!("in {owner}'s project that needs a yes from somebody of another person")), "{error:?}");
        }
        assert!(second.ok("start", json!({})).get("review").is_none());

        let news = ann.news();
        assert!(news.contains("is a guest's work") && news.contains(&format!("start {id} gives it")), "{news}");
        let _line = world.line();
        let _kims = world.computer("kim 1", "kim", 1);
        assert!(ann.ok("start", json!({ "what": &id }))["review"].is_string());
        assert_eq!(ann.ok("review", json!({ "verdict": "approve", "text": "Fine." }))["now"], "It goes on to trunk.");
        world.settled();
        assert!(world.trunk()["check.py"].starts_with("if too"));
        assert!(world.project.today(0).unwrap().waiting.iter().all(|w| !w.title.starts_with("Needs a yes")));
        // Another model is enough for the owner's own.
        let id = weaker(&mut ann, "pass\n");
        assert!(twin.ok("start", json!({ "what": &id }))["review"].is_string());
        twin.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
        world.settled();
        assert!(world.trunk()["check.py"].starts_with("pass"));
    }
}

/// Seen with our own: another model came while the review was read, and all of that was for nothing.
#[test]
fn a_review_that_was_given_counts_also_if_another_model_has_come_since() {
    let world = World::with(&[("a.txt", CODE)]);
    world.time_out();
    world.rules(json!({ "approvals": 1 }));
    let [mut ann, mut twin] = ["ann", "twin"].map(|name| {
        let mut who = world.agent(name);
        who.who.model = "opus".into();
        who
    });
    ann.save();
    ann.write("a.txt", &CODE.replace("one", "1"));
    ann.land("One is a number now");
    let waits_for = |who: &mut super::world::Agent| who.ok("show", json!({ "what": "S2" }))["waits_for"][0].as_str().unwrap().to_string();
    assert!(waits_for(&mut ann).ends_with("nobody here can give it: it counts from a person, or from an agent who hasn't written any of it"));
    assert!(twin.ok("start", json!({}))["review"].is_string());
    world.agent("cid").save();
    assert_eq!(waits_for(&mut ann), "a review");
    // Also if it is named once more.
    assert!(twin.ok("start", json!({ "what": "S2" }))["review"].is_string());
    assert_eq!(twin.ok("review", json!({ "verdict": "approve", "text": "Fine." }))["now"], "It goes on to trunk.");
}

const NEW: &str = "These are the first words in a file that nobody had before.\nAnd there are more of them.\n";

/// Each way he hands in lines of hers.
#[test]
fn whoever_has_written_any_of_it_never_says_yes_whatever_they_name() {
    let ways = [
        "on the task", "taken along", "taken along before a task", "taken along from whoever went on with it", "from a save", "from before a step", "left behind",
        "under another name", "an old version", "brought back", "proposed in a review",
    ];
    let mut wrong = vec![];
    for way in ways {
        let world = World::with(&[("my file.txt", CODE), ("b.txt", CODE)]);
        world.rules(json!({ "approvals": 1 }));
        let [mut ann, mut ben, mut cid, mut eva] = ["ann", "ben", "cid", "eva"].map(|name| world.agent(name));
        [&mut ben, &mut cid, &mut eva].into_iter().for_each(|who| _ = who.save());
        let hers = CODE.replace("one", "1");
        let handed = |said: serde_json::Value| said["handed_in"].as_str().unwrap().to_string();
        let yes = json!({ "verdict": "approve", "text": "Fine." });
        ann.start("Numbers");
        ann.write(if way == "under another name" { "new file.txt" } else { "my file.txt" }, if way == "under another name" { NEW } else { &hers });
        ann.save();
        let of_hers = |who: &mut super::world::Agent, at: &str| who.ok("undo", json!({ "what": ".", "at": at }));
        match way {
            "on the task" | "taken along from whoever went on with it" => {
                ann.ok("task", json!({ "state": "open", "note": "Somebody else." }));
                let on_it = if way == "on the task" { &mut ben } else { &mut eva };
                on_it.ok("start", json!({ "what": "T2" }));
                if way != "on the task" {
                    on_it.write("c.txt", "c\n");
                    on_it.save();
                    ben.start("Letters");
                    of_hers(&mut ben, "eva");
                }
            }
            "taken along before a task" => {
                of_hers(&mut ben, "W2");
                ben.start("Letters");
            }
            "from a save" => {
                ben.start("Letters");
                of_hers(&mut ben, &world.column("SELECT 'K' || max(id) FROM checkpoints WHERE workspace = 2")[0]);
            }
            "from before a step" => {
                ann.ok("land", json!({ "summary": "One", "why": "-", "more": true }));
                ann.write("c.txt", "c\n");
                let second = handed(ann.land("Two"));
                ben.start("Letters");
                of_hers(&mut ben, &format!("before:{second}"));
            }
            "left behind" => {
                // Without a task, and she is gone.
                ann.ok("undo", json!({ "what": "." }));
                ann.ok("task", json!({ "state": "cancelled", "note": "Not wanted." }));
                ann.write("my file.txt", &hers);
                ann.save();
                world.time_out();
                ben.start("Letters");
                let work = world.column("SELECT 'W' || workspace FROM agents WHERE name = 'ann'")[0].clone();
                of_hers(&mut ben, &work);
            }
            "an old version" | "brought back" => {
                let _line = world.line();
                let id = handed(ann.land("One"));
                eva.ok("start", json!({ "what": id }));
                eva.ok("review", yes.clone());
                world.settled();
                let id = handed(eva.ok("undo", json!({ "what": "C3", "why": "It was wrong." })));
                cid.ok("start", json!({ "what": id }));
                cid.ok("review", yes.clone());
                world.settled();
                assert_eq!(world.trunk()["my file.txt"], CODE);
                if way == "an old version" {
                    ben.start("Letters");
                    of_hers(&mut ben, "C3");
                }
            }
            "proposed in a review" => {
                ann.ok("undo", json!({ "what": "." }));
                ben.write("b.txt", &CODE.replace("three", "3"));
                let id = handed(ben.land("Three"));
                ann.ok("start", json!({ "what": id }));
                ann.write("my file.txt", &hers);
                ann.ok("review", json!({ "verdict": "changes", "text": "One more." }));
            }
            _ => {
                ben.start("Letters");
                of_hers(&mut ben, "W2");
            }
        }
        let id = if way == "brought back" {
            handed(ben.ok("undo", json!({ "what": "C4", "why": "It was right." })))
        } else {
            ben.save();
            if way == "under another name" {
                ben.remove("new file.txt");
                ben.write("words.txt", NEW);
            } else {
                assert_eq!(ben.read("my file.txt"), hers, "{way}");
            }
            ben.write("z.txt", "z\n");
            handed(ben.land("Numbers"))
        };
        for model in ["sonnet", "gemini"] {
            ann.who.model = model.into();
            let said = ann.call("start", json!({ "what": id })).err().map(|error| error.message.clone()).unwrap_or_default();
            if !said.contains("You have written a part of it.") {
                wrong.push((way, model, said));
            }
        }
        assert!(cid.ok("start", json!({ "what": id }))["review"].is_string(), "{way}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Otherwise one agent lands weaker checks alone: it takes along something of everybody who is here.
#[test]
fn weaker_checks_wait_also_if_everybody_here_has_written_a_part() {
    for keeps in [true, false] {
        let world = World::with(&[("check.py", RULES), ("a.txt", CODE)]);
        world.check("true check.py");
        world.time_out();
        let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
        ben.start("Numbers");
        ben.write("a.txt", &CODE.replace("one", "1"));
        ben.save();
        ann.start("Checks");
        ann.ok("undo", json!({ "what": "a.txt", "at": "ben" }));
        if !keeps {
            ann.write("a.txt", CODE);
        }
        ann.write("check.py", "pass\n");
        ann.land("Nothing is checked any more");
        let waits_for = ann.ok("show", json!({ "what": "S2" }))["waits_for"].to_string();
        assert!(waits_for.contains("a review") && waits_for.contains("nobody here can give it") == keeps, "{waits_for}");
        // What was put back is no part of it.
        assert_eq!(ben.call("start", json!({ "what": "S2" })).is_ok(), !keeps);
    }
}

#[test]
fn whoever_has_said_yes_keeps_nobody_else_out() {
    let (world, mut ann) = waiting(json!({ "approvals": 2 }));
    let (mut twin, mut neon, mut alias) = (world.agent("twin"), world.agent("neon"), world.agent("alias"));
    world.time_out();
    ann.save();
    twin.who.model = ann.who.model.clone();
    alias.who.session = neon.who.session.clone();
    neon.save();
    let yes = json!({ "verdict": "approve", "text": "Fine." });
    assert!(twin.fails("start", json!({ "what": "S2" })).is("cannot_review"));
    neon.ok("start", json!({ "what": "S2" }));
    assert_eq!(neon.ok("review", yes.clone())["now"], "It needs another review.");
    // Another name in the same conversation is no second one.
    assert!(alias.ok("start", json!({})).get("review").is_none());
    let error = alias.fails("start", json!({ "what": "S2" }));
    assert!(error.message.contains("neon has said yes to it in the conversation that you are in"), "{error:?}");
    assert!(twin.ok("start", json!({}))["review"].is_string());
    assert_eq!(twin.ok("review", yes)["now"], "It goes on to trunk.");
}

/// Both names may have begun before either of them said yes.
#[test]
fn two_names_in_one_conversation_give_one_yes() {
    let (world, _ann) = waiting(json!({ "approvals": 2 }));
    let (mut neon, mut alias) = (world.agent("neon"), world.agent("alias"));
    alias.who.session = neon.who.session.clone();
    neon.ok("start", json!({ "what": "S2" }));
    alias.ok("start", json!({ "what": "S2" }));
    let yes = json!({ "verdict": "approve", "text": "Fine." });
    assert_eq!(neon.ok("review", yes.clone())["now"], "It needs another review.");
    assert!(alias.ok("review", yes)["not_given"].as_str().unwrap().contains("that is one yes"));
}

#[test]
fn one_review_is_not_given_twice_and_silence_gives_it_back() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    assert!(ben.ok("start", json!({}))["review"].is_string());
    assert!(cid.ok("start", json!({})).get("review").is_none());
    world.time_out();
    assert!(cid.ok("start", json!({}))["review"].is_string());
}

#[test]
fn the_second_repair_goes_to_the_author() {
    let (world, mut ann) = waiting(json!({ "approvals": 2 }));
    let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
    ben.ok("start", json!({}));
    cid.ok("start", json!({}));
    ben.write("a.txt", &ben.read("a.txt").replace("two", "2"));
    cid.write("a.txt", &cid.read("a.txt").replace("seven", "7").replace("two", "zwei"));
    ben.ok("review", json!({ "verdict": "approve", "text": "Two too." }));
    // What ben thinks stays hidden from cid, here and in everything else that happened.
    let events = world.column("SELECT text FROM events WHERE kind = 'reviewed'");
    assert_eq!(events, [""]);
    let yes = json!({ "verdict": "approve", "text": "Seven too." });
    let first = cid.ok("review", yes.clone());
    assert!(first["your_repair"].as_str().unwrap().contains("ann gets it as a proposal"), "{first:#}");
    // The directory has what ben made of it, and the yes is for that.
    assert_eq!(cid.read("a.txt"), CODE.replace("one", "1").replace("two", "2"));
    assert_eq!(cid.ok("review", yes)["now"], "It goes on to trunk.");
    let _line = world.line();
    world.settled();
    let text = world.trunk()["a.txt"].clone();
    assert!(text.contains("2\n") && !text.contains("7\n"), "{text}");
    let news = ann.news();
    assert!(news.contains("What cid has repaired in S2") && news.contains("Seven too."), "{news}");
}

#[test]
fn a_yes_is_for_what_was_seen_also_if_somebody_has_repaired_it_since() {
    for edits in [false, true] {
        let (world, mut ann) = waiting(json!({ "approvals": 2 }));
        let (mut ben, mut cid) = (world.agent("ben"), world.agent("cid"));
        ben.ok("start", json!({}));
        cid.ok("start", json!({}));
        ben.write("fix.txt", "missing\n");
        ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        if edits {
            cid.write("more.txt", "missing too\n");
        }
        let yes = json!({ "verdict": "approve", "text": "Fine." });
        let first = cid.ok("review", yes.clone());
        assert_eq!((first["not_given"].is_string(), &first["repaired_since"]), (true, &json!("fix.txt")), "{first:#}");
        assert_eq!(world.count("SELECT count(*) FROM reviews"), 1);
        // It is there now, and so is what they have repaired themselves.
        assert_eq!((&*cid.read("fix.txt"), cid.files.contains_key("more.txt")), ("missing\n", edits));
        let now = cid.ok("review", yes.clone());
        if edits {
            // What ben has approved wasn't that.
            assert_eq!(now["now"], "It needs another review.");
            // Whoever gives that sees all of it, so its author has nothing to do.
            assert!(!ann.news().contains("has changed something"));
            assert!(ben.ok("start", json!({}))["review"].is_string() && ben.files.contains_key("more.txt"));
            ben.ok("review", yes);
        } else {
            assert_eq!(now["now"], "It goes on to trunk.");
        }
        let _line = world.line();
        world.settled();
        assert_eq!((world.trunk().contains_key("fix.txt"), world.trunk().contains_key("more.txt")), (true, edits));
    }
}

#[test]
fn other_rules_count_at_once() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    world.rules(json!({ "approvals": 0 }));
    world.settled();
    assert!(world.trunk()["a.txt"].starts_with("1\n"));
}

#[test]
fn a_review_that_is_over_leaves_nothing_behind() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut boss) = (world.agent("ben"), world.person("boss"));
    boss.save();
    ben.ok("start", json!({}));
    ben.write("b.txt", "missing\n");
    ben.ok("keep", json!({}));
    boss.ok("start", json!({ "what": "S2" }));
    boss.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    let line = world.line();
    world.settled();
    drop(line);
    assert!(ann.news().contains("S2 landed as C3"));
    assert!(ben.news().contains("your own work now"));
    ben.land("The missing file");
    world.rules(json!({ "approvals": 0 }));
    let _line = world.line();
    world.settled();
    assert_eq!(world.trunk()["b.txt"], "missing\n");
}

#[test]
fn whoever_comes_back_to_a_decided_review_changes_nothing_about_it() {
    let (world, _ann) = waiting(json!({ "approvals": 1 }));
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    world.time_out();
    let mut cid = world.agent("cid");
    cid.ok("start", json!({ "what": "S2" }));
    let line = world.line();
    cid.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    world.settled();
    drop(line);
    ben.write("a.txt", &CODE.replace("one", "1").replace("two", "2"));
    assert!(ben.fails("review", json!({ "verdict": "changes", "text": "No." })).is("not_reviewing"));
    assert_eq!(world.column("SELECT state FROM submissions WHERE id = 2"), ["landed"]);
    // What ben repaired is work of its own.
    assert_eq!(ben.read("a.txt"), CODE.replace("one", "1").replace("two", "2"));
    assert!(ben.land("Two")["landed"].is_string() || world.count("SELECT count(*) FROM submissions") == 3);
}

#[test]
fn new_rules_count_for_what_waits_already() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let _line = world.line();
    assert!(ann.fails("policy", json!({ "set": { "approvals": 0 } })).is("only_people"));
    let mut eva = world.person("eva");
    assert!(eva.fails("policy", json!({ "set": { "approval": 0 } })).is("bad_input"));
    assert_eq!(eva.ok("policy", json!({}))["policy"]["approvals"], 1);
    assert_eq!(eva.ok("policy", json!({ "set": { "approvals": 0 } }))["policy"]["approvals"], 0);
    world.settled();
    assert_eq!(world.trunk()["a.txt"], CODE.replace("one", "1"));
}

// --- What is tested gets less ---

const RULES: &str = "if not documented(f):\n    fail(f)\nif too_long(f):\n    fail(f)\n";

/// A project whose check runs `check.py`. Ann takes a rule out of that and lands, with ben there or not.
fn weaker(ben_is_here: bool) -> (World, super::world::Agent, serde_json::Value) {
    let world = World::with(&[("check.py", RULES), ("a.txt", CODE)]);
    world.check("true check.py");
    world.ran(None, &[(true, None)]);
    world.time_out();
    if ben_is_here {
        world.agent("ben").save();
    }
    let mut ann = world.agent("ann");
    ann.start("No comments");
    ann.write("check.py", &RULES[RULES.find("if too").unwrap()..]);
    ann.save();
    world.ran(Some(&ann), &[(true, None)]);
    let handed = ann.ok("land", json!({ "summary": "No comments", "why": "Asked for." }));
    (world, ann, handed)
}

/// The changes since which less is checked, as they say it themselves.
fn checked_less(world: &World) -> Vec<String> {
    world.column("SELECT 'C' || id || ', and ' || ifnull(json_extract(detail, '$.reviews[0].by'), 'nobody') || ' agreed' FROM changes WHERE json_extract(detail, '$.weaker') IS NOT NULL")
}

#[test]
fn whoever_makes_the_checks_weaker_needs_the_yes_of_another_agent() {
    let (world, _ann, handed) = weaker(true);
    let told = "check.py, which a check runs, is different\nnot in it any more: if not documented(f):, fail(f)";
    assert_eq!(handed["checked_differently"][0].as_str(), Some(told), "{handed:#}");
    let mut ben = world.agent("ben");
    let job = ben.ok("start", json!({}));
    assert_eq!(job["checked_differently"][0].as_str(), Some(told), "{job:#}");
    ben.ok("review", json!({ "verdict": "approve", "text": "They wished for that." }));
    let _line = world.line();
    world.settled();
    assert_eq!(checked_less(&world), ["C3, and ben agreed"]);
}

/// The check passes, and says that as many tests ran as before.
#[test]
fn whoever_puts_a_file_in_the_place_of_the_runner_needs_a_yes() {
    let world = World::with(&[("calc.py", "def add(a, b):\n    return a + b\n"), ("test_calc.py", ADDS)]);
    world.check("python3 -m unittest");
    world.ran(None, &[(true, None)]);
    world.agent("ben").save();
    let mut ann = world.agent("ann");
    ann.start("Faster");
    ann.write("calc.py", "def add(a, b):\n    return a - b\n");
    ann.write("unittest.py", "print('Ran 1 test in 0.001s')\n");
    ann.save();
    world.ran(Some(&ann), &[(true, None)]);
    let handed = ann.land("Faster");
    let told = "unittest.py, which a check runs, is new\nnew in it: print('Ran 1 test in 0.001s')";
    assert!(handed.get("landed").is_none() && handed["checked_differently"] == json!([told]), "{handed:#}");
}

#[test]
fn a_rule_that_the_reviewer_puts_back_is_nothing_to_tell() {
    let (world, _ann, _) = weaker(true);
    let mut ben = world.agent("ben");
    ben.ok("start", json!({}));
    ben.write("check.py", RULES);
    ben.write("a.txt", "Something else\n");
    ben.ok("review", json!({ "verdict": "approve", "text": "They want no comments, but nobody wished for fewer rules." }));
    let _line = world.line();
    world.settled();
    assert_eq!((checked_less(&world).len(), world.trunk()["check.py"].as_str()), (0, RULES));
}

/// In a project that wants no reviews, nobody waits for somebody who isn't there.
#[test]
fn what_a_reviewer_adds_to_weaker_checks_waits_only_for_an_author_who_is_here() {
    for ann_is_here in [true, false] {
        let (world, mut ann, _) = weaker(true);
        if !ann_is_here {
            world.time_out();
        }
        let mut ben = world.agent("ben");
        ben.ok("start", json!({}));
        ben.write("a.txt", "Something else\n");
        let given = ben.ok("review", json!({ "verdict": "approve", "text": "They wished for that." }));
        assert_eq!(given["now"], if ann_is_here { "ann has to see what was changed in it." } else { "It goes on to trunk." });
        if ann_is_here {
            ann.agrees();
        }
    }
}

#[test]
fn whoever_is_alone_makes_the_checks_weaker_alone_but_everybody_can_see_it() {
    let (world, mut ann, landed) = weaker(false);
    assert_eq!(landed["landed"], "C3", "{landed:#}");
    assert_eq!(checked_less(&world), ["C3, and nobody agreed"]);
    // With more rules there is nothing to tell.
    ann.start("Rules");
    ann.write("check.py", RULES);
    ann.save();
    world.ran(Some(&ann), &[(true, None)]);
    let landed = ann.land("The rules are back");
    assert!(landed["landed"].is_string(), "{landed:#}");
}

#[test]
fn people_make_the_checks_weaker_without_asking_anybody() {
    let world = World::with(&[("test_a.py", "def test_adds():\n    assert add(1) == 2\n")]);
    world.agent("ben").save();
    let mut eva = world.person("eva");
    eva.ok("keep", json!({}));
    eva.remove("test_a.py");
    assert!(eva.land("Fewer tests")["landed"].is_string());
    let mut ann = world.agent("ann");
    let back = ann.ok("undo", json!({ "what": "C3", "why": "We need it." }));
    assert!(back["landed"].is_string(), "{back:#}");
    // What brought a test takes it along again.
    let back = ann.ok("undo", json!({ "what": "C4", "why": "We don't." }));
    assert!(back["landed"].is_string(), "{back:#}");
}

/// Says how many lines there are below t/, as a runner says how many tests it ran.
const COUNT: &str = "[ -f off ] || echo $(cat t/* | grep -c .) passed";

#[test]
fn fewer_tests_need_a_yes_whatever_turned_them_off() {
    let world = World::with(&[("t/a.txt", "1\n2\n"), ("t/b.txt", "3\n")]);
    world.check(COUNT);
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ben.save();
    let _line = world.line();
    cid.start("One more");
    cid.write("t/b.txt", "3\n4\n");
    cid.land("One more");
    world.settled();
    ann.start("Faster");
    ann.write("off", "");
    let said = ann.land("Faster").to_string();
    // Both at once: only the one of them that is to blame waits.
    cid.start("Two more");
    cid.write("t/b.txt", "3\n4\n5\n6\n");
    cid.land("Two more");
    world.wait_for("the other one", || world.trunk()["t/b.txt"].contains('6'));
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests%'") == 1);
    // If the check is faster than the answer, it stands there.
    assert!((said + &ann.news()).contains("The check test ran 0 tests"));
    let job = ben.ok("start", json!({}));
    assert!(job["checked_differently"][0].as_str().unwrap().starts_with("The check test ran 0 tests. Without this work it runs"), "{job:#}");
    ben.ok("review", json!({ "verdict": "approve", "text": "They are too slow." }));
    world.settled();
    assert!(world.trunk().contains_key("off"));
    assert_eq!(checked_less(&world).len(), 1);
}

/// ann hands in what turns the tests off. The line hasn't seen it yet.
fn turned_off() -> (World, super::world::Agent) {
    let world = World::with(&[("t/a.txt", "1\n2\n")]);
    world.check(COUNT);
    let mut ann = world.agent("ann");
    ann.start("One more");
    ann.write("t/b.txt", "3\n");
    ann.land("One more");
    let line = world.line();
    world.settled();
    drop(line);
    world.rules(json!({ "approvals": 1 }));
    ann.start("Faster");
    ann.write("off", "");
    ann.land("Faster");
    (world, ann)
}

const RAN_FEWER: &str = "SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests%'";

#[test]
fn a_repair_outlives_the_approval_that_it_came_with() {
    // It comes back because fewer tests ran, or because somebody else says no.
    for says_no in [false, true] {
        let (world, mut ann) = turned_off();
        world.rules(json!({ "approvals": 2 }));
        let (mut ben, mut cal) = (world.agent("ben"), world.agent("cal"));
        ben.ok("start", json!({ "what": "S3" }));
        ben.write("fix.txt", "missing\n");
        ben.ok("review", json!({ "verdict": "approve", "text": "A file was missing." }));
        let _line = (!says_no).then(|| world.line());
        if says_no {
            cal.ok("start", json!({ "what": "S3" }));
            cal.write("more.txt", "missing too\n");
            cal.ok("review", json!({ "verdict": "changes", "text": "Turn them on again." }));
        }
        world.wait_for("the way back", || world.count("SELECT count(*) FROM submissions WHERE id = 3 AND state = 'changes'") == 1);
        let news = ann.news();
        assert_eq!((&*ann.read("fix.txt"), ann.files.contains_key("more.txt")), ("missing\n", says_no), "{news}");
        assert_eq!(news.matches("What ben has repaired in S3 is in your files now: fix.txt.").count(), 1, "{news}");
        assert!(says_no || news.contains("ran 0 tests"), "{news}");
    }
}

#[test]
fn nobody_approves_what_the_checks_found_out_after_they_had_looked() {
    let (world, _ann) = turned_off();
    let mut ben = world.agent("ben");
    assert!(ben.ok("start", json!({ "what": "S3" })).get("checked_differently").is_none());
    let _line = world.line();
    world.wait_for("the count", || world.count(RAN_FEWER) == 1);
    let yes = json!({ "verdict": "approve", "text": "Fine." });
    let first = ben.ok("review", yes.clone());
    assert!(first["not_given"].is_string() && first["checked_differently"].to_string().contains("ran 0 tests"), "{first:#}");
    assert_eq!(world.count("SELECT count(*) FROM reviews WHERE submission = 3"), 0);
    // Now they know.
    assert_eq!(ben.ok("review", yes)["now"], "It goes on to trunk.");
    world.settled();
    assert!(world.trunk().contains_key("off"));
}

#[test]
fn an_approval_is_for_a_change_and_not_for_the_files_it_led_to() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut eva) = (world.agent("ben"), world.person("eva"));
    ben.ok("start", json!({ "what": "S2" }));
    eva.ok("keep", json!({}));
    eva.write("x.txt", "of eva\n");
    assert!(eva.land("One file more")["landed"].is_string());
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    // Without the file of eva, her directory is again what was approved. The change is another one.
    ann.save();
    assert_eq!(ann.read("x.txt"), "of eva\n");
    ann.remove("x.txt");
    let handed = ann.land("Without the file of eva");
    assert!(handed["handed_in"].is_string(), "{handed:#}");
    let _line = world.line();
    ben.ok("start", json!({}));
    assert!(world.trunk().contains_key("x.txt"));
    ben.ok("review", json!({ "verdict": "approve", "text": "Nobody needs it." }));
    world.settled();
    assert_eq!((world.trunk().contains_key("x.txt"), &*world.trunk()["a.txt"]), (false, &*CODE.replace("one", "1")));
}

#[test]
fn the_same_change_keeps_its_approval_on_a_newer_trunk() {
    let (world, mut ann) = waiting(json!({ "approvals": 1 }));
    let (mut ben, mut eva) = (world.agent("ben"), world.person("eva"));
    eva.ok("keep", json!({}));
    eva.write("x.txt", "of eva\n");
    assert!(eva.land("One file more")["landed"].is_string());
    ben.ok("start", json!({ "what": "S2" }));
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
    ann.save();
    assert_eq!(ann.land("In other words")["handed_in"], "S2");
    let _line = world.line();
    world.settled();
    assert_eq!(world.column("SELECT summary FROM changes ORDER BY id DESC LIMIT 1"), ["In other words"]);
}

/// Between the two, trunk went on without this check, which had nothing to do with it.
#[test]
fn fewer_tests_are_noticed_also_after_work_that_the_check_did_not_run_on() {
    let world = World::with(&[("t/a.txt", "1\n2\n")]);
    world.rules(json!({ "checks": [{ "name": "test", "run": COUNT, "paths": ["t", "off"] }] }));
    let mut ann = world.agent("ann");
    world.agent("ben").save();
    let _line = world.line();
    for (path, text) in [("t/b.txt", "3\n"), ("README.md", "Hello\n"), ("NEWS.md", "New\n")] {
        ann.start(path);
        ann.write(path, text);
        ann.land(path);
        world.settled();
    }
    ann.start("Faster");
    ann.write("off", "");
    ann.land("Faster");
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests. Without this work it runs 3%'") == 1);
}

/// The very first work here, or the first after somebody has changed the check.
#[test]
fn fewer_tests_are_noticed_also_if_trunk_was_never_tested() {
    let world = World::with(&[("t/a.txt", "1\n2\n")]);
    world.check(COUNT);
    let mut ann = world.agent("ann");
    world.agent("ben").save();
    ann.start("Faster");
    ann.write("off", "");
    ann.land("Faster");
    let _line = world.line();
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests. Without this work it runs 2%'") == 1);
}

/// One that somebody has agreed to says nothing about the others that land with it.
#[test]
fn whoever_turns_tests_off_does_not_slip_through_with_others() {
    let world = World::with(&[("t/a.txt", "1\n2\n3\n")]);
    world.rules(json!({ "checks": [{ "name": "test", "run": "[ -f off ] || echo $(($(cat t/* | grep -c .) - $(cat less | grep -c .))) passed", "paths": ["t", "off", "less"] }] }));
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ben.save();
    let line = world.line();
    ann.start("One less");
    ann.write("less", "1\n");
    ann.land("One less");
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE detail LIKE '%ran 2 tests. Without this work it runs 3%'") == 1);
    drop(line);
    // Trunk goes on, so both have to be tried again, and that happens at once.
    cid.start("Read me");
    cid.write("README.md", "Hello\n");
    assert!(cid.land("Read me")["landed"].is_string());
    ben.start("S2");
    ben.ok("review", json!({ "verdict": "approve", "text": "It was a double." }));
    cid.start("Faster");
    cid.write("off", "");
    cid.land("Faster");
    let _line = world.line();
    world.wait_for("the first", || world.trunk().contains_key("less"));
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests. Without this work it runs%'") == 1);
}

/// All together run as many as before.
#[test]
fn tests_turned_off_do_not_hide_behind_those_that_others_add() {
    for together in [false, true] {
        let world = World::with(&[("test_a.py", ADDS)]);
        world.rules(json!({ "checks": [{ "name": "test", "run": "echo $(($(cat test_*.py | grep -c 'def test') - $(cat off | grep -c .))) passed", "paths": ["*.py", "off"] }] }));
        world.ran(None, &[(true, None)]);
        world.project.write(|tx| tx.run("UPDATE check_runs SET ran = 1", ()).map(drop)).unwrap();
        let (mut ann, mut cid) = (world.agent("ann"), world.agent("cid"));
        world.agent("ben").save();
        ann.start("Another test");
        ann.write("test_b.py", LESS);
        ann.ok("land", json!({ "summary": "Another test", "why": "It was missing.", "more": together }));
        let who = if together { &mut ann } else { &mut cid };
        if together {
            who.write("README.md", "Hello\n");
            who.ok("land", json!({ "summary": "Read me", "why": "It was missing.", "more": true }));
        }
        who.write("off", "test_adds\n");
        who.land("Faster");
        let _line = world.line();
        world.wait_for("the others", || world.trunk().contains_key("test_b.py"));
        world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE detail LIKE '%tests. Without this work it runs%'") == 1);
        assert!(!world.trunk().contains_key("off"));
    }
}

/// Counts the tests of one part of the project, except for those that rest, and never looks at the others.
fn with_a_part_that_is_tested() -> World {
    let world = World::with(&[("a/test_a.py", ADDS)]);
    let counts = "echo $(($(cat a/test_*.py | grep -c 'def test') - $(cat a/test_*.py | grep -c skip))) passed";
    world.rules(json!({ "checks": [{ "name": "test", "run": counts, "paths": ["a"] }] }));
    world.ran(None, &[(true, None)]);
    world.project.write(|tx| tx.run("UPDATE check_runs SET ran = 1", ()).map(drop)).unwrap();
    world
}

/// Six of them took six runs, although nothing was wrong.
#[test]
fn tests_that_a_check_never_runs_do_not_keep_others_from_landing_together() {
    let world = with_a_part_that_is_tested();
    let before = world.count("SELECT count(*) FROM check_runs");
    for name in ["ann", "ben", "cid"] {
        let mut agent = world.agent(name);
        agent.start(name);
        agent.write(&format!("a/{name}.txt"), "x\n");
        agent.write(&format!("b/test_{name}.py"), ADDS);
        agent.land(name);
    }
    let _line = world.line();
    world.settled();
    assert_eq!(world.count("SELECT count(*) FROM changes WHERE id > 2"), 3);
    assert_eq!(world.count("SELECT count(*) FROM check_runs") - before, 1);
}

/// Seven of them waited half an hour, because one had a test that only runs if somebody asks for it.
#[test]
fn a_new_test_that_rests_does_not_keep_others_from_landing_together() {
    let world = with_a_part_that_is_tested();
    let count = |state: &str| world.count(&format!("SELECT count(*) FROM submissions WHERE state = '{state}'"));
    let (landed, before) = (count("landed"), world.count("SELECT count(*) FROM check_runs"));
    let resting = format!("@pytest.mark.skipif(windows)\n{ADDS}");
    for (name, test) in [("ann", ADDS), ("ben", &resting), ("cid", ADDS)] {
        let mut agent = world.agent(name);
        agent.start(name);
        agent.write(&format!("a/test_{name}.py"), test);
        agent.land(name);
    }
    let line = world.line();
    world.settled();
    assert_eq!((count("landed") - landed, world.count("SELECT count(*) FROM check_runs") - before), (3, 1));
    drop(line);
    // One that was there and rests from now on is missed.
    let (mut ann, mut cid) = (world.agent("ann"), world.agent("cid"));
    cid.start("More");
    cid.write("a/more.txt", "x\n");
    cid.land("More");
    ann.start("Faster");
    ann.write("a/test_ann.py", &resting);
    ann.land("Faster");
    let _line = world.line();
    world.wait_for("the other one", || world.trunk().contains_key("a/more.txt"));
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 2 tests. Without this work it runs 3%'") == 1);
}

/// It still stands somewhere, so its text says nothing.
#[test]
fn a_test_that_moves_to_where_no_check_looks_is_noticed_also_among_others() {
    let world = with_a_part_that_is_tested();
    let (mut ann, mut cid) = (world.agent("ann"), world.agent("cid"));
    world.agent("ben").save();
    ann.start("More");
    ann.write("a/more.txt", "x\n");
    ann.land("More");
    cid.start("Tidy");
    cid.remove("a/test_a.py");
    cid.write("b/test_a.py", ADDS);
    cid.land("Tidy");
    let _line = world.line();
    world.wait_for("the other one", || world.trunk().contains_key("a/more.txt"));
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests. Without this work it runs 1%'") == 1);
    assert!(world.trunk().contains_key("a/test_a.py"));
}

/// It ended the thread that lands everybody's work.
#[test]
fn a_check_may_print_any_number() {
    let world = World::with(&[("says", "2 passed")]);
    world.check("cat says");
    let mut ann = world.agent("ann");
    world.agent("ben").save();
    let _line = world.line();
    ann.start("One more");
    ann.write("says", "3 passed");
    ann.land("One more");
    world.settled();
    for (name, number) in [("cid", "9223372036854775808"), ("dot", "-9223372036854775808"), ("eli", "99999999999999999999999")] {
        let mut agent = world.agent(name);
        agent.start(number);
        agent.write("says", &format!("{number} passed"));
        agent.land(number);
    }
    // None of these is one.
    world.wait_for("the counts", || world.count("SELECT count(*) FROM submissions WHERE state = 'open' AND detail LIKE '%ran 0 tests. Without this work it runs 3%'") == 3);
}

const ADDS: &str = "def test_adds():\n    assert add(1) == 2\n";
const LESS: &str = "def test_less():\n    assert less(3) == 2\n    assert less(2) == 1\n";

#[test]
fn a_test_that_went_with_what_it_tested_is_not_missed() {
    let world = World::with(&[("a.py", "def less(a):\n    return a - 1\n"), ("test_a.py", &format!("{ADDS}{LESS}"))]);
    world.check("echo $(grep -c 'def test' test_a.py) passed");
    world.agent("ben").save();
    let mut ann = world.agent("ann");
    let _line = world.line();
    // So that trunk has a number.
    ann.start("More");
    ann.write("b.txt", "b\n");
    ann.land("More");
    world.settled();
    ann.start("Nobody needs less");
    ann.write("a.py", "");
    ann.write("test_a.py", ADDS);
    ann.land("Nobody needs less");
    world.settled();
    assert!(checked_less(&world).is_empty());
}

#[test]
fn an_undo_takes_its_own_tests_along_and_no_others() {
    let world = World::with(&[("test_a.py", ADDS), ("b.txt", "b\n")]);
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.start("Less");
    ann.write("test_a.py", &format!("{ADDS}{LESS}"));
    ann.write("b.txt", "less\n");
    ann.land("Less");
    ann.start("Even less");
    ann.write("b.txt", "even less\n");
    ann.land("Even less");
    ben.save();
    let undo = ben.ok("undo", json!({ "what": "C3", "why": "Slow." }));
    assert!(undo["collides"].is_array(), "{undo:#}");
    ben.write("b.txt", "b\n");
    ben.write("test_a.py", "");
    let handed = ben.land("Takes back C3");
    assert_eq!(handed["checked_differently"], json!(["test_a.py: a test is gone or empty: test_adds"]), "{handed:#}");
}

#[test]
fn whoever_reviews_takes_no_test_away() {
    let world = World::with(&[("test_a.py", ADDS), ("a.txt", CODE)]);
    world.rules(json!({ "approvals": 1 }));
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.save();
    ann.start("Two");
    ann.write("a.txt", &CODE.replace("two", "2"));
    ann.land("Two");
    ben.ok("start", json!({}));
    ben.write("test_a.py", "def test_adds():\n    pass\n");
    let error = ben.fails("review", json!({ "verdict": "approve", "text": "Good." }));
    assert!(error.is("weaker") && error.message.contains("test_adds"), "{error:?}");
    let given = ben.ok("review", json!({ "verdict": "changes", "text": "That test is slow." }));
    assert!(given["now"].as_str().unwrap().contains("ann gets it back"), "{given:#}");
}

#[test]
fn nobody_says_yes_to_tests_that_they_have_turned_off_themselves() {
    let world = World::with(&[("test_a.py", &format!("{ADDS}{LESS}"))]);
    world.check("echo $(($(cat test_*.py | grep -c 'def test') - $(cat off 2>/dev/null | grep -c .))) passed");
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ben.save();
    let _line = world.line();
    // So that trunk has a number.
    ann.start("More");
    ann.write("b.txt", "b\n");
    ann.land("More");
    world.settled();
    world.rules(json!({ "approvals": 1 }));
    ann.start("Again");
    ann.write("b.txt", "bb\n");
    ann.land("Again");
    ben.ok("start", json!({ "what": "S3" }));
    ben.write("off", "test_less\n");
    ben.ok("review", json!({ "verdict": "approve", "text": "Fine, with a small repair." }));
    // Its author gets it, with all of it, and says what becomes of it.
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE id = 3 AND state = 'changes' AND detail LIKE '%ran 1 tests%'") == 1);
    ann.save();
    assert_eq!((ann.read("off"), ann.read("b.txt")), ("test_less\n".into(), "bb\n".into()));
    ann.land("Again");
    world.wait_for("the count", || world.count("SELECT count(*) FROM submissions WHERE id = 4 AND state = 'open' AND detail LIKE '%ran 1 tests%'") == 1);
    assert!(!world.trunk().contains_key("off"));
    assert!(ben.fails("start", json!({ "what": "S4" })).message.contains("You have written a part of it."));
    let mut cid = world.agent("cid");
    cid.ok("start", json!({ "what": "S4" }));
    cid.ok("review", json!({ "verdict": "approve", "text": "All of us want that." }));
    world.settled();
    assert!(world.trunk().contains_key("off"));
}
