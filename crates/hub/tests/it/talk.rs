//! Agents talk to each other, and to the person they work for.

use super::storm::{Dice, storms};
use super::world::{Agent, HALF_AN_HOUR, World};
use knujia_core::commands::Call;
use knujia_core::ids::MessageId;
use knujia_hub::Topic;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MINUTE: i64 = 60_000;

fn say(who: &mut Agent, to: &str, text: &str) -> Value {
    who.ok("say", json!({ "to": to, "text": text }))
}

/// What comes along with the next thing somebody does.
fn news(who: &mut Agent) -> Vec<String> {
    lines(&who.ok("save", json!({})), "news")
}

fn lines(reply: &Value, field: &str) -> Vec<String> {
    reply[field].as_array().into_iter().flatten().map(|line| line.as_str().unwrap().into()).collect()
}

fn has(lines: &[String], part: &str) -> bool {
    lines.iter().any(|line| line.contains(part))
}

/// A team that is here, with something to read and edit.
fn team<const N: usize>(names: [&str; N]) -> (World, [Agent; N]) {
    let world = World::with(&[("src/a.txt", "a\n"), ("src/b.txt", "b\n"), ("docs/c.txt", "c\n")]);
    let mut team = names.map(|name| world.agent(name));
    team.iter_mut().for_each(|who| _ = who.save());
    (world, team)
}

impl World {
    /// All that was said and given happened this much earlier.
    fn later(&self, ms: i64) {
        self.project
            .write(|tx| {
                tx.run("UPDATE receipts SET at = at - ?1", (ms,))?;
                tx.run("UPDATE messages SET at = at - ?1, due = due - ?1", (ms,))
            })
            .unwrap();
    }

    fn state(&self, id: &Value) -> String {
        let id: MessageId = id.as_str().unwrap().parse().unwrap();
        self.project.read(|view| Ok(view.message(id)?.state.to_string())).unwrap()
    }

    /// What a person says on the website, about something they have in front of them.
    fn on_the_site(&self, person: &Agent, text: &str, about: &str) -> Value {
        self.project.on_the_site(&person.who, &Call::read("say", json!({ "text": text })).unwrap(), about).unwrap().into()
    }
}

// --- Between agents ---

#[test]
fn a_message_comes_with_the_next_call_and_only_once() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let sent = say(&mut ann, "ben", "I made land() async.");
    assert_eq!(sent.as_object().unwrap().len(), 1, "a reply without anything ann knows already: {sent}");
    assert_eq!(news(&mut ben), [format!("{} from ann: I made land() async.", sent["sent"].as_str().unwrap())]);
    assert!(news(&mut ben).is_empty());
}

#[test]
fn an_answer_says_what_it_answers() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let asked = say(&mut ann, "ben", "Which port?");
    assert_eq!(world.state(&asked["sent"]), "open");
    ben.ok("say", json!({ "to": asked["sent"], "text": "7420" }));
    assert_eq!(world.state(&asked["sent"]), "answered");
    assert!(news(&mut ann)[0].ends_with(&format!("from ben to your {} \"Which port?\": 7420", asked["sent"].as_str().unwrap())));
    // And ben isn't asked any more, although he hasn't confirmed that he heard it.
    assert!(news(&mut ben).is_empty());
}

#[test]
fn whoever_waits_for_work_wakes_up_for_what_somebody_says() {
    let (world, [ann, mut ben]) = team(["ann", "ben"]);
    world.person("pat").ok("task", json!({ "title": "a shop" }));
    ben.ok("start", json!({}));
    // The server asks again whenever the bell rings.
    let start = knujia_core::commands::Call::read("start", json!({})).unwrap();
    let ask = || world.project.call(&ann.who, "", &start, None, &Default::default()).unwrap();
    let first = ask();
    assert!(first.until.contains(&Topic::Inbox("ann".into())) && first.reply.get("news").is_none());
    say(&mut ben, "ann", "Can you do the shelves?");
    let last = ask();
    assert!(last.until.is_empty() && has(&lines(&last.reply.into(), "news"), "the shelves?"));
}

#[test]
fn a_message_reaches_everyone_it_concerns() {
    let (_world, [mut ann, mut ben, mut cid]) = team(["ann", "ben", "cid"]);
    ann.ok("start", json!({ "what": "Better a.txt" }));
    ann.write("src/a.txt", "better\n");
    ann.save();
    ben.ok("start", json!({ "what": "Look at docs/c.txt" }));
    let to = |cid: &mut Agent, to: &str| say(cid, to, "Hello.")["to"].as_str().unwrap_or_default().to_string();
    assert_eq!(to(&mut cid, "T2"), "ann, first", "whoever is free may help");
    assert_eq!(to(&mut cid, "src/a.txt"), "ann");
    assert_eq!(to(&mut cid, "./src/"), "ann");
    assert_eq!(to(&mut cid, "src/**/*.txt"), "ann");
    assert_eq!(to(&mut cid, "docs/c.txt:1-3"), "ben", "his task names it");
    assert_eq!(to(&mut cid, "ann, @ben"), "ann, ben");
    assert_eq!(to(&mut cid, "all"), "ann, ben, first");
    assert_eq!(to(&mut cid, "."), "ann, ben, first");
    assert_eq!(news(&mut ann).len(), 7);
    assert_eq!(news(&mut ben).len(), 4);
}

#[test]
fn names_are_close_to_right() {
    let (_world, [mut ann, mut mirror, _]) = team(["ann", "opus-mirror", "opus-land"]);
    assert_eq!(say(&mut ann, "mirror", "Hi.")["to"], "opus-mirror");
    say(&mut ann, "Opus-Mirror", "Hi.");
    assert_eq!(news(&mut mirror).len(), 2);
    mirror.ok("start", json!({ "what": "Copy to GitHub" }));
    let error = ann.fails("say", json!({ "to": "opus-miror", "text": "Hi." }));
    assert!(error.is("not_found") && error.next[0].starts_with("Here now: opus-mirror (T2 Copy to GitHub), opus-land"), "{error:?}");
    assert!(ann.fails("say", json!({ "to": "opus", "text": "Hi." })).is("not_found"), "that could be two");
    // As people write it who have only read the description.
    for (one, other) in [("agents", "all"), ("task:T2", "T2")] {
        assert_eq!(say(&mut ann, one, "Hi.")["to"], say(&mut ann, other, "Hi.")["to"], "{one}");
    }
    let error = ann.fails("say", json!({ "to": "lib/a.txt", "text": "Hi." }));
    assert!(error.is("not_found") && error.next[0].contains("src/a.txt"), "{error:?}");
    assert!(ann.fails("say", json!({ "text": "Hi." })).is("bad_input"));
    assert!(ann.fails("say", json!({ "to": "ben", "text": " " })).is("bad_input"));
}

#[test]
fn whoever_talks_to_somebody_who_is_gone_hears_who_goes_on() {
    let (world, [mut ann, mut ben, mut cid]) = team(["ann", "ben", "cid"]);
    ann.ok("start", json!({ "what": "One" }));
    ann.write("src/a.txt", "half\n");
    ann.save();
    world.time_out();
    ben.ok("start", json!({ "what": "T2" }));
    world.project.let_pass(HALF_AN_HOUR);
    let sent = say(&mut cid, "ann", "Why the lock?");
    assert!(lines(&sent, "away")[0].contains("ben goes on with their T2"), "{sent}");
    assert!(news(&mut ann).len() > 1, "she gets it all the same, should she come back");
}

#[test]
fn a_question_that_was_read_and_forgotten_comes_up_with_start() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let asked = say(&mut ann, "ben", "Which port?");
    news(&mut ben);
    for next in [json!({}), json!({ "what": "One" })] {
        let begun = ben.ok("start", next);
        assert!(has(&lines(&begun, "you_were_asked"), "Which port?"), "{begun}");
    }
    ben.ok("say", json!({ "to": asked["sent"], "text": "7420" }));
    assert!(ben.ok("start", json!({})).get("you_were_asked").is_none());
}

#[test]
fn what_was_said_about_a_task_waits_for_whoever_takes_it() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    ann.ok("task", json!({ "tasks": [{ "title": "One" }] }));
    let sent = say(&mut ann, "T2", "The parser is lazy.");
    assert!(sent["next"].as_str().unwrap().contains("Whoever takes it"), "{sent}");
    let begun = ben.ok("start", json!({ "what": "T2" }));
    assert!(has(&lines(&begun, "messages"), "The parser is lazy."), "{begun}");
    // What comes later is news, and not told twice in one answer.
    say(&mut ann, "T2", "And it is slow.");
    let again = ben.ok("start", json!({}));
    assert!(has(&lines(&again, "news"), "slow") && !has(&lines(&again, "messages"), "slow"), "{again}");
}

// --- What stays at a file ---

#[test]
fn what_is_said_to_a_file_is_there_for_whoever_comes_later() {
    let (_world, [mut ann, mut ben, mut cid]) = team(["ann", "ben", "cid"]);
    let sent = say(&mut ann, "src/a.txt", "It is generated. Edit the template.");
    assert!(sent["next"].as_str().unwrap().contains("later"), "{sent}");
    say(&mut ann, ".", "Tabs, not spaces.");
    say(&mut ann, "src", "Everything here is public.");
    say(&mut ann, "docs", "Written for children.");
    say(&mut ann, "src/a.txt", "Is anybody here?");
    news(&mut ben);
    let known = lines(&ben.ok("start", json!({ "what": "Change src/a.txt" })), "known_here");
    let order = ["generated", "public", "Tabs"];
    assert!(known.len() == 3 && known.iter().zip(order).all(|(line, word)| line.contains(word)), "{known:?}");
    // Somebody corrects it, in one step.
    let new = cid.ok("say", json!({ "to": sent["sent"], "text": "By hand now. The template is gone." }));
    assert_eq!((&new["replaces"], &new["to"]), (&sent["sent"], &json!("ann, ben")));
    let known = lines(&ben.ok("start", json!({})), "known_here");
    assert!(has(&known, "By hand") && !has(&known, "generated"), "{known:?}");
}

#[test]
fn a_question_about_something_at_a_file_does_not_replace_it() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let sent = say(&mut ann, "src/a.txt", "It is generated.");
    let asked = ben.ok("say", json!({ "to": sent["sent"], "text": "By what?" }));
    assert!(asked.get("replaces").is_none() && has(&news(&mut ann), "By what?"));
    assert_eq!(world.state(&sent["sent"]), "said");
    // Nor can an agent replace what a person has said.
    let word = say(&mut pat, "src/a.txt", "Never touch this.");
    let answer = ben.ok("say", json!({ "to": word["sent"], "text": "Alright." }));
    assert!(answer.get("replaces").is_none());
    let known = lines(&ben.ok("start", json!({ "what": "Change src/a.txt" })), "known_here");
    assert!(known[0].contains("Never touch this."), "{known:?}");
}

#[test]
fn only_a_few_things_are_told_about_a_file() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    for i in 0..30 {
        say(&mut ann, if i % 2 == 0 { "src/a.txt" } else { "." }, &format!("Fact {i}."));
    }
    let known = lines(&ben.ok("start", json!({ "what": "Change src/a.txt" })), "known_here");
    assert_eq!(known.iter().map(|line| line.rsplit(' ').next().unwrap()).collect::<Vec<_>>(), ["28.", "26.", "24.", "22.", "20."]);
}

// --- News ---

#[test]
fn news_in_a_lost_answer_comes_again() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    say(&mut ann, "ben", "One.");
    assert!(has(&lines(&ben.lost("1", "save", json!({})), "news"), "One."));
    // It may still be on its way, so another call at the same moment doesn't get it.
    assert!(news(&mut ben).is_empty());
    say(&mut ann, "ben", "Two.");
    // The same call again gets the same news again, and nothing else.
    let again = lines(&ben.again("1", "save", json!({})), "news");
    assert!(again.len() == 1 && again[0].ends_with("One."), "{again:?}");
    let next = news(&mut ben);
    assert!(next.len() == 1 && next[0].ends_with("Two."), "{next:?}");
    // Nobody makes the call again: after a moment it is clear that it was lost.
    say(&mut ann, "ben", "Three.");
    ben.lost("2", "save", json!({}));
    world.later(MINUTE);
    assert!(has(&news(&mut ben), "Three."));
    world.later(MINUTE);
    assert!(news(&mut ben).is_empty());
}

#[test]
fn a_flood_begins_with_what_matters_most() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    for i in 0..20 {
        say(&mut ann, "all", &format!("Gossip {i}."));
    }
    say(&mut ann, "ben", "Which port?");
    say(&mut world.person("pat"), "ben", "Please stop.");
    let first = news(&mut ben);
    assert_eq!(first.len(), 9);
    assert!(first[0].contains("pat (your person): Please stop.") && first[1].contains("Which port?") && first[2].contains("Gossip 0."), "{first:?}");
    assert_eq!(first[8], "There is more with your next call.");
    let rest = [news(&mut ben), news(&mut ben), news(&mut ben)];
    assert_eq!(rest.each_ref().map(Vec::len), [9, 6, 0]);
    // A long text doesn't fill anybody's head.
    say(&mut ann, "ben", &"long ".repeat(100_000));
    let long = news(&mut ben);
    assert!(long[0].len() < 2_200 && long[0].contains("(all of it: show M"), "{}", long[0].len());
}

#[test]
fn a_task_that_changes_three_times_is_news_once() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    ann.ok("task", json!({ "tasks": [{ "title": "One" }] }));
    ben.ok("start", json!({ "what": "T2" }));
    for spec in ["a", "b", "c"] {
        ann.ok("task", json!({ "task": "T2", "spec": spec }));
    }
    assert_eq!(news(&mut ben), ["T2 is different now. Read it again: show T2."]);
}

// --- People ---

#[test]
fn a_persons_message_goes_to_whoever_is_free_first() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    ann.ok("task", json!({ "title": "Something else" }));
    let sent = pat.ok("say", json!({ "text": "Search is slow." }));
    assert_eq!(sent["to"], "whoever is free first");
    let first = ben.ok("start", json!({}));
    let asked = first["answer_first"].as_str().unwrap();
    assert!(asked.contains("pat (your person): Search is slow.") && asked.contains("say --to M"), "{asked}");
    assert!(first.get("news").is_none(), "it isn't told twice");
    // One at a time: ann gets a task, and ben is reminded until he has answered.
    assert!(ann.ok("start", json!({}))["task"].is_string());
    assert_eq!(ben.ok("start", json!({}))["answer_first"], first["answer_first"]);
    ben.ok("say", json!({ "to": sent["sent"], "text": "It will be faster tonight." }));
    assert_eq!(world.state(&sent["sent"]), "answered");
    assert!(ben.ok("start", json!({})).get("answer_first").is_none());
    assert!(has(&news(&mut pat), "It will be faster tonight."));
}

#[test]
fn a_persons_message_goes_to_whoever_made_what_it_is_about() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let pat = world.person("pat");
    ann.ok("start", json!({ "what": "One" }));
    ann.write("src/a.txt", "blue\n");
    ann.land("It is blue now");
    ben.save();
    let sent = world.on_the_site(&pat, "I don't like that color.", "C3 \"It is blue now\", at the button");
    assert_eq!(sent["to"], "ann");
    let heard = news(&mut ann);
    assert!(heard[0].contains("about C3 \"It is blue now\", at the button: I don't like") && heard[0].contains("You answer them"), "{heard:?}");
    // Naming somebody is enough too.
    assert_eq!(world.on_the_site(&pat, "Ben, what are you doing?", "")["to"], "ben");
}

#[test]
fn news_waits_while_a_person_only_uses_the_website() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    pat.save();
    ann.ok("say", json!({ "to": "person", "text": "The search is faster now." }));
    world.on_the_site(&pat, "Thank you!", "");
    world.project.on_the_site(&pat.who, &Call::read("task", json!({ "title": "Softer colours" })).unwrap(), "").unwrap();
    assert!(has(&news(&mut pat), "The search is faster now."));
}

#[test]
fn a_persons_message_goes_on_to_the_next_one() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let sent = say(&mut pat, "ann", "Is it done?");
    assert_eq!(sent["to"], "ann");
    // She hasn't made a call since, so she still may answer.
    world.later(20 * MINUTE);
    world.project.tick().unwrap();
    assert!(!has(&news(&mut ben), "done"));
    // She has read it, and does something else.
    assert!(has(&news(&mut ann), "Is it done?"));
    world.later(5 * MINUTE);
    world.project.tick().unwrap();
    assert!(!has(&news(&mut ben), "done"));
    world.later(6 * MINUTE);
    world.project.tick().unwrap();
    assert!(has(&news(&mut ben), "Is it done?"));
    // And if everybody disappears, it waits for whoever comes.
    world.later(20 * MINUTE);
    world.time_out();
    let mut new = world.agent("new");
    assert!(new.ok("start", json!({}))["answer_first"].as_str().unwrap().contains("Is it done?"));
}

#[test]
fn nobody_is_free_so_somebody_is_asked_while_they_work() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    ann.ok("start", json!({ "what": "A long one" }));
    pat.ok("say", json!({ "text": "Hello, anybody there?" }));
    assert!(news(&mut ann).is_empty());
    world.later(2 * MINUTE);
    world.project.tick().unwrap();
    let asked: usize = [&mut ann, &mut world.agent("first")].into_iter().map(|who| news(who).iter().filter(|line| line.contains("anybody there")).count()).sum();
    assert_eq!(asked, 1);
}

#[test]
fn a_wish_becomes_a_goal_in_their_words() {
    let (world, [mut ann]) = team(["ann"]);
    let pat = world.person("pat");
    let sent = world.on_the_site(&pat, "Search is slow.\nEspecially on Mondays.", "the search field, version C2");
    ann.ok("start", json!({}));
    ann.ok("task", json!({ "asked_in": sent["sent"] }));
    assert_eq!(world.state(&sent["sent"]), "answered");
    let begun = ann.ok("start", json!({}));
    assert_eq!((&begun["task"], &begun["wish"]), (&json!("T2 Search is slow."), &json!("Search is slow.\nEspecially on Mondays.")));
    assert!(begun["spec"].as_str().unwrap().contains("the search field, version C2"));
}

#[test]
fn a_question_to_a_person_goes_on_without_them_after_an_hour() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    pat.save();
    let error = ann.fails("say", json!({ "to": "person", "text": "Where should it be stored?" }));
    assert!(error.is("bad_input"), "{error:?}");
    let options = ["Only here: nothing leaves your Mac", "In the cloud: you have it everywhere"];
    let asked = ann.ok("say", json!({ "to": "person", "text": "Where should it be stored?", "options": options }));
    assert!(has(&news(&mut pat), "To choose from: Only here: nothing leaves your Mac | In the cloud"));
    world.later(59 * MINUTE);
    world.project.tick().unwrap();
    assert!(news(&mut ann).is_empty());
    world.later(2 * MINUTE);
    world.project.tick().unwrap();
    world.project.tick().unwrap();
    assert_eq!(world.state(&asked["sent"]), "decided");
    let heard = news(&mut ann);
    assert!(heard.len() == 1 && heard[0].contains("\"Only here: nothing leaves your Mac\". Go on"), "{heard:?}");
    // They wake up and see it differently, and that counts.
    pat.ok("say", json!({ "to": asked["sent"], "text": "In the cloud" }));
    assert_eq!(world.state(&asked["sent"]), "answered");
    let heard = news(&mut ann);
    assert!(heard[0].contains("pat (your person) to your M") && heard[0].contains("This one counts") && heard[0].ends_with(": In the cloud"), "{heard:?}");
    // Nobody has to answer an answer.
    assert!(ann.ok("start", json!({})).get("answer_first").is_none());
}

#[test]
fn an_answer_to_somebody_who_is_gone_reaches_somebody_else() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    pat.save();
    let asked = ann.ok("say", json!({ "to": "person", "text": "Blue or red?", "options": ["Blue", "Red"] }));
    world.project.let_pass(HALF_AN_HOUR);
    pat.ok("say", json!({ "to": asked["sent"], "text": "Red" }));
    let first = world.agent("new").ok("start", json!({}));
    assert!(first["answer_first"].as_str().unwrap().contains("to ann's M1 \"Blue or red?\": Red"), "{first}");
}

#[test]
fn asking_back_is_no_answer() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    pat.save();
    let asked = say(&mut ann, "ben", "Which port?");
    let back = ben.ok("say", json!({ "to": asked["sent"], "text": "For what?" }));
    assert_eq!((world.state(&asked["sent"]), world.state(&back["sent"])), ("open".into(), "open".into()));
    // A person may ask back too, and gets an answer. Their silence still means the first option.
    let asked = ann.ok("say", json!({ "to": "person", "text": "In the cloud?", "options": ["No", "Yes"] }));
    let back = pat.ok("say", json!({ "to": asked["sent"], "text": "What is that?" }));
    assert_eq!(back["to"], "ann");
    assert_eq!((world.state(&asked["sent"]), world.state(&back["sent"])), ("open".into(), "open".into()));
}

#[test]
fn an_answer_in_time_decides_nothing_by_itself() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    pat.save();
    let asked = ann.ok("say", json!({ "to": "pat", "text": "Blue or red?", "options": ["Blue", "Red"] }));
    pat.ok("say", json!({ "to": asked["sent"], "text": "Red" }));
    world.later(120 * MINUTE);
    world.project.tick().unwrap();
    let heard = news(&mut ann);
    assert!(heard.len() == 1 && heard[0].ends_with(": Red") && !heard[0].contains("counts"), "{heard:?}");
}

#[test]
fn whoever_asked_gets_the_answer_whoever_else_it_goes_to() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    let asked = say(&mut ann, "ben", "Which port?");
    news(&mut ben);
    let sent = ben.ok("say", json!({ "to": format!("cam, {}", asked["sent"].as_str().unwrap()), "text": "Port 80." }));
    assert_eq!(sent["to"], "ann, cam");
    assert!(has(&news(&mut ann), "Port 80.") && has(&news(&mut cam), "Port 80."));

    // Passing a question on to a person doesn't answer it.
    let asked = say(&mut ann, "ben", "Red or blue?");
    ben.ok("say", json!({ "to": format!("person, {}", asked["sent"].as_str().unwrap()), "text": "Red or blue?", "options": ["Red", "Blue"] }));
    assert_eq!(world.state(&asked["sent"]), "open");

    // A person hears it too, so it has to be in their words.
    let mut pat = world.person("pat");
    say(&mut pat, "ann", "Is it quick now?");
    let asked = news(&mut ann).remove(0);
    let id = asked.split(' ').next().unwrap();
    assert_eq!(ann.fails("say", json!({ "to": format!("ben, {id}"), "text": "See src/a.txt." })).code, "not_plain");
    ann.ok("say", json!({ "to": format!("ben, {id}"), "text": "Yes, since today." }));
    assert!(has(&news(&mut pat), "Yes, since today.") && has(&news(&mut ben), "Yes, since today."));
}

#[test]
fn a_persons_message_is_a_job_for_one() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let asked = say(&mut pat, "ann", "Can you help?");
    // She is there, so nobody takes it from her.
    let error = ben.fails("start", json!({ "what": asked["sent"] }));
    assert!(error.code == "taken" && error.message.contains("ann answers"), "{error:?}");
    // She is gone for a while. What she hasn't read yet then isn't her job any more.
    world.project.let_pass(HALF_AN_HOUR);
    ben.ok("start", json!({ "what": asked["sent"] }));
    let late = news(&mut ann);
    assert!(late[0].ends_with("Can you help?\nben answers them.") && !has(&late, "You answer"), "{late:?}");

    // Whoever has read it and is thinking it over hears it as well.
    let asked = say(&mut pat, "ann", "And with this?");
    assert!(has(&news(&mut ann), "You answer them"));
    world.project.let_pass(HALF_AN_HOUR);
    ben.ok("start", json!({ "what": asked["sent"] }));
    assert!(news(&mut ann)[0].ends_with("ben answers them."));

    // Nor do two answer who are asked at the same time.
    say(&mut pat, "ann, ben", "Who is there?");
    let (ann, ben) = (news(&mut ann), news(&mut ben));
    assert!(has(&ann, "You answer them") && ben[0].ends_with("ann answers them."), "{ann:?} {ben:?}");
}

#[test]
fn the_only_person_is_the_agents_own_and_of_two_nobody_knows() {
    let (world, [mut ann]) = team(["ann"]);
    say(&mut world.person("pat"), "ann", "We call it Turbo.");
    assert!(news(&mut ann)[0].contains("from pat (your person): We call"));
    say(&mut world.person("mia"), "ann", "Express is better.");
    assert!(news(&mut ann)[0].contains("from mia (a person): Express"));
}

#[test]
fn everybody_knows_who_they_are() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    assert_eq!(ann.ok("start", json!({ "what": "Paint" }))["you"], "ann");
    assert_eq!(ben.ok("start", json!({}))["you"], "ben");
    assert!(has(&lines(&ben.ok("show", json!({})), "team"), "ben (you)"));
    let error = ben.fails("say", json!({ "to": "ben", "text": "You take the roof." }));
    assert!(error.code == "bad_input" && error.message.contains("You are ben"), "{error:?}");
}

#[test]
fn what_is_said_about_a_task_reaches_its_parts_and_whoever_is_free() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    world.person("pat").ok("task", json!({ "title": "Paint the house" }));
    let begun = ann.ok("start", json!({}));
    let task = begun["task"].as_str().unwrap().split(' ').next().unwrap().to_string();
    // Only one of them plans, and it knows for whom.
    assert!(begun["free"].as_str().unwrap().contains("ben") && ben.ok("start", json!({}))["task"].is_null());
    say(&mut ann, &task, "I paint the walls, ben the roof.");
    assert!(has(&news(&mut ben), "ben the roof") && has(&news(&mut cam), "ben the roof"));
    // Whoever is on a part of it is in it, and whoever does something else isn't.
    ann.ok("task", json!({ "task": &task, "tasks": [{ "title": "The roof" }] }));
    ben.ok("start", json!({}));
    cam.start("Plant a tree");
    news(&mut cam);
    say(&mut ann, &task, "The roof is red.");
    assert!(has(&news(&mut ben), "red") && news(&mut cam).is_empty());
}

#[test]
fn a_question_is_over_with_the_work_it_was_asked_for() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    cam.start("Goes on");
    for end in ["done", "cancelled"] {
        ann.start(&format!("To be {end}"));
        let asked = say(&mut ann, "ben", "Which red?");
        say(&mut cam, "ben", "Which roof?");
        let person = ann.ok("say", json!({ "to": "person", "text": "Red or blue?", "options": ["red"] }));
        news(&mut ben);
        assert!(has(&lines(&ben.ok("start", json!({})), "you_were_asked"), "Which red?"));
        ann.ok("task", json!({ "state": end, "note": "No red needed." }));
        // Cam is still on it, and a person hasn't answered yet.
        let left = lines(&ben.ok("start", json!({})), "you_were_asked");
        assert!(has(&left, "Which roof?") && !has(&left, "Which red?"), "{end}: {left:?}");
        assert_eq!(world.count(&format!("SELECT count(*) FROM messages WHERE state = 'open' AND 'M' || id = '{}'", person["sent"].as_str().unwrap())), 1);
        // Whoever answers all the same is heard.
        ben.ok("say", json!({ "to": asked["sent"], "text": "The dark one." }));
        assert!(has(&news(&mut ann), "The dark one."));
    }
}

#[test]
fn a_question_belongs_to_the_work_its_asker_was_on_and_not_to_the_newest() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let roof = ann.start("Roof")["task"].as_str().unwrap().split(' ').next().unwrap().to_string();
    ann.write("roof.txt", "red\n");
    ann.start("Door");
    ann.write("door.txt", "blue\n");
    ann.ok("start", json!({ "what": roof }));
    say(&mut ann, "ben", "Which red?");
    news(&mut ben);
    assert!(has(&lines(&ben.start("Tree"), "you_were_asked"), "Which red?"));
    ann.land("Roof");
    assert!(!ben.ok("start", json!({})).to_string().contains("Which red?"));
}

#[test]
fn a_question_ends_with_its_task_also_if_something_else_was_edited_since() {
    for edits in [false, true] {
        let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
        world.check("true");
        ann.start("Roof");
        say(&mut ann, "ben", "Which red?");
        news(&mut ben);
        ann.write("roof.txt", "red\n");
        ann.land("Roof");
        if edits {
            ann.write("door.txt", "blue\n");
            ann.save();
        }
        let _line = world.line();
        world.settled();
        assert_eq!(world.column("SELECT state FROM messages WHERE text = 'Which red?'"), ["said"], "{edits}");
    }
}

#[test]
fn when_everything_is_done_nobody_is_reminded_of_a_question() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    // It belongs to no work of hers, so it isn't over with any.
    say(&mut ann, "ben", "Which red?");
    news(&mut ben);
    assert!(has(&lines(&ben.start("Plant a tree"), "you_were_asked"), "Which red?"));
    ben.ok("task", json!({ "state": "done", "note": "Done." }));
    assert!(ben.ok("start", json!({ "what": "Something else" }))["you_were_asked"].is_array(), "work goes on");
    ben.ok("task", json!({ "state": "done", "note": "Done." }));
    assert!(!ben.ok("start", json!({})).to_string().contains("Which red?"));
}

#[test]
fn an_answer_is_one_also_without_naming_the_question() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    let first = say(&mut ann, "ben", "Which port?");
    // Before he has heard it, nothing he says is an answer.
    say(&mut ben, "ann", "Hello.");
    assert_eq!(world.state(&first["sent"]), "open");
    news(&mut ben);
    say(&mut ben, "cam", "I go on with the roof.");
    say(&mut ben, "ann", "Why do you ask?");
    assert_eq!(world.state(&first["sent"]), "open");
    say(&mut ben, "all", "Everything is on port 80.");
    assert_eq!(world.state(&first["sent"]), "answered");
    assert!(has(&news(&mut ann), "ben to your M") && has(&news(&mut cam), "port 80"));

    // Of two questions nobody can tell which one it answers.
    let two = ["Red?", "Blue?"].map(|text| say(&mut ann, "ben", text)["sent"].clone());
    news(&mut ben);
    say(&mut ben, "ann", "Yes.");
    assert!(two.iter().all(|id| world.state(id) == "open"));
}

#[test]
fn a_word_that_people_use_themselves_is_plain() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    ann.fails("say", json!({ "to": "person", "text": "It is a commit already." }));
    say(&mut pat, "ann", "Make it a commit, and call it list.json.");
    ann.ok("say", json!({ "to": "person", "text": "It is a commit already, in list.json." }));
    assert_eq!(ann.fails("say", json!({ "to": "person", "text": "It is on trunk." })).code, "not_plain");
}

#[test]
fn what_one_types_to_use_a_product_is_not_code() {
    let (world, [mut ann]) = team(["ann"]);
    ann.start("Take tasks off the list");
    ann.write("todo.py", "remove\n");
    // Without the ticks it looks like the rest of the sentence.
    ann.ok("land", json!({ "summary": "Remove", "why": "They asked.", "people": "You can take a task off the list: `python3 -m todo remove 2`." }));
    assert_eq!(world.column("SELECT people FROM changes WHERE people <> ''"), ["You can take a task off the list: python3 -m todo remove 2."]);
    for code in ["Give a parcel `\"express\": true`.", "Type `git commit` for it.", "Call `remove(2)()` for it.", "Set `max_age` to 3.", "Try `python3 src/todo.py`."] {
        assert!(ann.fails("say", json!({ "to": "person", "text": code })).is("not_plain"), "{code}");
    }
}

#[test]
fn what_a_person_said_to_all_reaches_everybody_also_when_one_has_answered() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let sent = pat.ok("say", json!({ "to": "all", "text": "It is called Turbo." }));
    news(&mut ann);
    ann.ok("say", json!({ "to": sent["sent"], "text": "Got it." }));
    let heard = news(&mut ben);
    assert!(heard.len() == 1 && heard[0].contains("It is called Turbo."), "{heard:?}");
}

#[test]
fn whoever_joins_later_hears_once_what_a_person_said_to_all() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    say(&mut pat, "all", "It is called Turbo.");
    say(&mut pat, "ann", "Only for you.");
    say(&mut ann, "all", "I am having lunch.");
    let mut ben = world.agent("ben");
    let heard = news(&mut ben);
    assert!(heard.len() == 1 && heard[0].contains("It is called Turbo."), "{heard:?}");
    assert!(news(&mut ben).is_empty());
    ben.who.session = "another talk".into();
    assert!(news(&mut ben).is_empty());
    // What was said the day before yesterday is history.
    world.later(48 * 3_600_000);
    assert!(news(&mut world.agent("cleo")).is_empty());
}

#[test]
fn whoever_joins_later_hears_nothing_of_what_is_over() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    let mut to_all = |text: &str| pat.ok("say", json!({ "to": "all", "text": text }))["sent"].clone();
    ann.ok("say", json!({ "to": to_all("Is it fast now?"), "text": "Twice as fast." }));
    ann.ok("task", json!({ "asked_in": to_all("Make it blue.") }));
    ann.ok("task", json!({ "asked_in": to_all("The sky too."), "title": "Make it blue." }));
    to_all("Who can make it louder?");
    let heard = news(&mut world.agent("ben"));
    assert!(heard.len() == 1 && heard[0].contains("Who can make it louder?"), "{heard:?}");
}

#[test]
fn people_get_plain_words() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    let sent = pat.ok("say", json!({ "text": "Is it done?" }));
    for args in [
        json!({ "to": "person", "text": "I merged T4." }),
        json!({ "to": "pat", "text": "See src/a.txt." }),
        json!({ "to": sent["sent"], "text": "The refactoring is done." }),
        json!({ "to": "person", "text": "Which one?", "options": ["Fast", "The one in src/a.txt"] }),
    ] {
        assert!(ann.fails("say", args.clone()).is("not_plain"), "{args}");
    }
    ann.write("src/a.txt", "blue\n");
    assert!(ann.fails("land", json!({ "summary": "Blue", "why": "They asked.", "people": "src/a.txt is blue now" })).is("not_plain"));
    assert!(ann.fails("task", json!({ "title": "Red", "people": "The backend is red" })).is("not_plain"));
    // Nothing of that went out, and the question is still open.
    assert!(news(&mut pat).is_empty());
    assert_eq!(world.state(&sent["sent"]), "open");
    // What only looks like ours is no reason to refuse it.
    ann.start("Paint it blue");
    ann.ok("say", json!({ "to": "person", "text": "T2 is next, and `export` gives you JSON." }));
    assert!(news(&mut pat)[0].ends_with(": \"Paint it blue\" is next, and export gives you JSON."));
}

#[test]
fn nobody_writes_to_a_hundred_thousand_at_once() {
    let (_world, [mut ann, _]) = team(["ann", "ben"]);
    assert!(ann.fails("say", json!({ "to": "ben,".repeat(100_000), "text": "Hi." })).is("too_many"));
}

// --- Everything at once ---

/// Agents talk, answers get lost, calls are made again, and the hub restarts.
fn storm(seed: u64) {
    let mut world = World::with(&[("a.txt", "1\n")]);
    let mut dice = Dice(seed);
    let names = ["ann", "ben", "cid"];
    // Whom each text was for, and what everybody has heard.
    let mut said: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut heard: BTreeMap<(&str, String), usize> = BTreeMap::new();
    let mut lost: Vec<Option<(String, &str, Value)>> = vec![None, None, None];
    let mut team: Vec<Agent> = names.iter().map(|name| world.agent(name)).collect();
    team.iter_mut().for_each(|who| _ = who.save());
    let mut hear = |name: &'static str, reply: &Value| {
        for line in lines(reply, "news") {
            if let Some((_, word)) = line.rsplit_once(": ") {
                *heard.entry((name, word.into())).or_default() += 1;
            }
        }
    };
    let steps = 120;
    for step in 0..steps + 40 {
        let at = if step < steps { dice.roll(3) } else { step % 3 };
        let (name, who) = (names[at], &mut team[at]);
        let talks = step < steps && dice.roll(3) > 0;
        let (command, args) = if talks {
            let word = format!("word-{step}");
            let to = dice.roll(4);
            let readers: Vec<&str> = names.iter().copied().filter(|reader| *reader != name && (to == 3 || names[to] == *reader)).collect();
            if readers.is_empty() {
                continue;
            }
            said.insert(word.clone(), readers);
            ("say", json!({ "to": names.get(to).unwrap_or(&"all"), "text": word }))
        } else {
            ("save", json!({}))
        };
        // Usually the client tries again, with the same id. Sometimes it is gone for good, and
        // sometimes the agent makes another call meanwhile.
        let meanwhile = step < steps && dice.roll(3) == 0;
        if !meanwhile && let Some((id, command, args)) = lost[at].take() {
            if dice.roll(2) == 0 {
                let reply = who.again(&id, command, args);
                hear(name, &reply);
            } else {
                world.later(MINUTE);
            }
        }
        if step < steps && lost[at].is_none() && dice.roll(4) == 0 {
            let id = format!("{name}-{step}");
            who.lost(&id, command, args.clone());
            lost[at] = Some((id, command, args));
        } else {
            let reply = who.ok(command, args);
            hear(name, &reply);
        }
        if dice.roll(50) == 0 {
            let who = std::mem::take(&mut team);
            world = world.restart();
            team = who.into_iter().map(|who| who.moved_to(&world)).collect();
        }
    }
    for (word, readers) in &said {
        for name in names {
            let times = heard.get(&(name, word.clone())).copied().unwrap_or_default();
            assert_eq!(times, usize::from(readers.contains(&name)), "seed {seed}: {name} heard {word} {times} times");
        }
    }
    assert!(said.len() > 30);
}

#[test]
fn everyone_hears_everything_exactly_once() {
    storms().for_each(storm);
}

#[test]
fn many_messages_cost_nothing() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    world
        .project
        .write(|tx| {
            tx.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000) INSERT INTO messages (sender, target, text, options, about, state, at) SELECT 'cid', 'ann', 'Word ' || i, '[]', '', 'said', 0 FROM n", ())?;
            // She was away for long, and has read nine out of ten.
            tx.run("INSERT INTO receipts (agent, message, rank, read) SELECT 'ann', id, 2, CASE WHEN id % 10 = 0 THEN NULL ELSE 1 END FROM messages", ())?;
            tx.run("INSERT INTO receipts (agent, message, rank, read) SELECT 'ben', id, 2, NULL FROM messages WHERE id <= 1000", ())
        })
        .unwrap();
    let time = |who: &mut Agent, lines: usize| {
        let started = std::time::Instant::now();
        assert_eq!(news(who).len(), lines);
        started.elapsed().as_secs_f64() * 1000.0
    };
    // The fastest of many, side by side: other work on this computer only ever makes a call slower.
    // Both write down what was read, because a busy disk takes longer for that than everything else.
    let fastest = (0..30).map(|_| (time(&mut ann, 9), time(&mut ben, 9)));
    let (many, few) = fastest.fold((f64::MAX, f64::MAX), |best, t| (best.0.min(t.0), best.1.min(t.1)));
    println!("with 100,000 messages a call takes {many:.2} ms, with 1,000 {few:.2} ms");
    assert!(many < 5.0 * few + 5.0, "{many} ms instead of {few} ms");
}
