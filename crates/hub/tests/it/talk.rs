//! Agents talk to each other, and to the person they work for.

use super::storm::{Dice, storms};
use super::world::{Agent, HALF_AN_HOUR, World};
use knujia_core::commands::Call;
use knujia_core::ids::{ChangeId, MessageId};
use knujia_core::objects::EMPTY_TREE;
use knujia_core::time::worked;
use knujia_hub::rows::{Change, ChangeKind, Json};
use knujia_hub::view::Part;
use knujia_hub::{Topic, chat, landing};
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
                tx.run("UPDATE messages SET at = at - ?1", (ms,))
            })
            .unwrap();
        self.project.memory.told_all.lock().values_mut().for_each(|at| *at -= ms);
    }

    fn state(&self, id: &Value) -> String {
        let id: MessageId = id.as_str().unwrap().parse().unwrap();
        self.project.read(|view| Ok(view.message(id)?.state.to_string())).unwrap()
    }
}

fn texts(world: &World) -> Vec<String> {
    world.column("SELECT text FROM messages WHERE sender <> '' ORDER BY id")
}

// --- Between agents ---

#[test]
fn a_message_comes_with_the_next_call_and_only_once() {
    let (_world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let sent = say(&mut ann, "ben", "I made land() async.");
    assert_eq!(sent.as_object().unwrap().len(), 1, "a reply without anything ann knows already: {sent}");
    assert_eq!(news(&mut ben), [format!("{} from ann (model): I made land() async.", sent["sent"].as_str().unwrap())]);
    assert!(news(&mut ben).is_empty());
}

#[test]
fn an_answer_says_what_it_answers() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let asked = say(&mut ann, "ben", "Which port?");
    assert_eq!(world.state(&asked["sent"]), "open");
    ben.ok("say", json!({ "to": asked["sent"], "text": "7420" }));
    assert_eq!(world.state(&asked["sent"]), "answered");
    assert!(news(&mut ann)[0].ends_with(&format!("from ben (model) to your {} \"Which port?\": 7420", asked["sent"].as_str().unwrap())));
    // And ben isn't asked any more, although he hasn't confirmed that he heard it.
    assert!(news(&mut ben).is_empty());
}

#[test]
fn whoever_waits_for_work_wakes_up_for_what_somebody_says() {
    let (world, [ann, mut ben]) = team(["ann", "ben"]);
    world.person("pat").ok("task", json!({ "title": "a shop", "tasks": [{ "title": "Its shelves" }] }));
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
    assert_eq!(to(&mut cid, "ann, @ben"), "", "they know that");
    assert_eq!(to(&mut cid, "all"), "");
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
    say(&mut ann, "all", "Gossip.");
    for i in 0..20 {
        say(&mut ann, "ben", &format!("Fact {i}."));
    }
    say(&mut ann, "ben", "Which port?");
    say(&mut world.person("pat"), "ben", "Please stop.");
    let first = news(&mut ben);
    assert!(first.len() == 9 && first[0].contains("Please stop.") && first[1].contains("Which port?") && first[2].contains("Fact 0."), "{first:?}");
    assert_eq!(first[8], "There is more with your next call.");
    let rest = [news(&mut ben), news(&mut ben), news(&mut ben)];
    assert_eq!(rest.each_ref().map(Vec::len), [9, 7, 0]);
    assert!(rest[1][6].ends_with("to all: Gossip."));
    // A long text doesn't fill anybody's head.
    say(&mut ann, "ben", &"long ".repeat(4_000));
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
fn whoever_is_named_in_the_text_hears_it_like_whoever_is_named_beside_it() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    let sent = ann.ok("say", json!({ "text": "The roof is yours, @ben." }));
    assert_eq!(sent.as_object().unwrap().len(), 1, "{sent}");
    assert!(news(&mut ben)[0].ends_with("from ann (model): The roof is yours, @ben."));
    say(&mut ann, "ben, cam", "Which port?");
    assert!([&mut ben, &mut cam].into_iter().all(|who| news(who)[0].ends_with("from ann (model): @ben @cam Which port?")));
    // Everybody can read it, and nobody else is told.
    assert_eq!(texts(&world), ["The roof is yours, @ben.", "@ben @cam Which port?"]);
    // A slip of the pen is said at once, and what is code is none.
    let sent = ann.ok("say", json!({ "text": "@bne, look at `@media` and @types/node." }));
    let nobody = sent["nobody"].as_str().unwrap();
    assert!(nobody.starts_with("Nobody here is called bne. Here now: ") && nobody.contains("ben"), "{sent}");
    let many: String = (0..30).map(|i| format!("@ann{i} ")).collect();
    assert!(ann.ok("say", json!({ "text": many })).get("nobody").is_some());
}

#[test]
fn what_is_for_all_comes_in_small_bundles_and_never_wakes_anybody() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    say(&mut pat, "all", "It is called Turbo.");
    for i in 0..20 {
        ann.ok("say", json!({ "text": format!("Gossip {i}. {}", "long ".repeat(100)) }));
    }
    let start = Call::read("start", json!({})).unwrap();
    let who = ben.who.clone();
    let wait = || world.project.call(&who, "", &start, None, &Default::default()).unwrap();
    pat.ok("task", json!({ "title": "a shop", "tasks": [{ "title": "Its shelves" }] }));
    ann.ok("start", json!({}));
    let waiting = wait();
    assert!(!waiting.until.is_empty() && waiting.reply.get("news").is_none());
    // The newest, what people say in any case, and the rest is a number.
    let heard = news(&mut ben);
    assert!(heard.len() == 4 && heard[0].contains("Turbo") && heard[2].contains("Gossip 19.") && heard[3] == "18 more in the chat: show chat", "{heard:?}");
    assert!(heard.iter().map(String::len).sum::<usize>() < 900, "{heard:?}");
    // The next ones wait for a while, but what is meant for him doesn't.
    say(&mut ann, "all", "The sun shines.");
    say(&mut ann, "ben", "Which port?");
    let heard = news(&mut ben);
    assert!(heard.len() == 1 && heard[0].contains("Which port?"), "{heard:?}");
    world.later(11 * MINUTE);
    assert!(has(&news(&mut ben), "The sun shines."));
}

#[test]
fn the_chat_shows_everything_and_who_has_read_it() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    for i in 1..=30 {
        say(&mut ann, "ben", &format!("Word {i}."));
    }
    let chat = |who: &mut Agent, what: &str| lines(&who.ok("show", json!({ "what": what })), "chat");
    let newest = chat(&mut cam, "chat");
    assert!(newest.len() == 21 && newest[0] == "older: show chat:M11" && newest[1].contains("Word 11.") && newest[20].contains("ann (model): @ben Word 30."), "{newest:?}");
    let older = chat(&mut cam, "chat:M11");
    assert!(older.len() == 10 && older[0].contains("Word 1."), "{older:?}");
    // He has read them there, so they are no news.
    let looked = lines(&ben.ok("show", json!({ "what": "chat" })), "news");
    assert!(looked[0].contains("Word 1.") && has(&news(&mut ben), "Word 10.") && news(&mut ben).is_empty());
    let page = world.project.read(|view| knujia_hub::chat::page(view, None, 1)).unwrap().remove(0);
    assert_eq!((page.text.as_str(), page.names, page.by.name, page.by.is_person), ("@ben Word 30.", vec![("ben".to_string(), "ben".to_string())], "ann".into(), false));
    assert_eq!(page.read_by.iter().collect::<std::collections::BTreeSet<_>>(), ["ben".to_string(), "cam".into()].iter().collect());
}

#[test]
fn what_the_chat_had_no_room_for_is_still_news() {
    let (_world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    (1..=20).for_each(|i| _ = say(&mut ann, "ben", &format!("Word {i}. {}", "long ".repeat(88))));
    let looked = ben.ok("show", json!({ "what": "chat" }));
    let shown = lines(&looked, "chat");
    let (older, oldest) = (shown[0].strip_prefix("older: show ").unwrap(), 22 - shown.len());
    assert!(oldest > 2 && shown[1].contains(&format!("Word {oldest}. ")), "{shown:?}");
    let before = lines(&cam.ok("show", json!({ "what": older })), "chat");
    assert!(before.last().unwrap().contains(&format!("Word {}. ", oldest - 1)), "{before:?}");
    let mut heard = [shown, lines(&looked, "news")].concat();
    std::iter::repeat_with(|| news(&mut ben)).take_while(|more| !more.is_empty()).for_each(|more| heard.extend(more));
    assert!((1..=20).all(|i| has(&heard, &format!("Word {i}. "))), "{heard:?}");
}

#[test]
fn what_was_said_about_work_in_line_goes_on_at_the_change_it_becomes() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    world.check("test ! -f bad");
    ann.start("One");
    ann.write("bad", "x");
    ann.land("One");
    let asked = ben.ok("say", json!({ "to": "S2", "text": "Why the lock?" }));
    assert_eq!(asked["to"], "ann");
    let _line = world.line();
    world.settled();
    ann.remove("bad");
    ann.write("src/a.txt", "locked\n");
    ann.land("One");
    world.settled();
    ann.ok("say", json!({ "to": asked["sent"], "text": "Two write to it." }));
    let sent = ben.ok("say", json!({ "to": "C3", "text": "This is version 2 for everybody." }));
    assert_eq!(sent["to"], "ann");
    for thing in ["C3", "S2"] {
        let said = lines(&ben.ok("show", json!({ "what": thing })), "said");
        assert!(said[0].contains("ben (model) to S2") && said[1].ends_with("Two write to it.") && said.len() == if thing == "C3" { 3 } else { 2 }, "{thing}: {said:?}");
    }
    assert!(ben.ok("show", json!({ "what": "C2" })).get("said").is_none());
}

#[test]
fn a_person_is_reached_on_the_page_and_by_one_of_their_agents() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let (mut pat, mut mia) = (world.person("pat"), world.person("mia"));
    pat.save();
    // Whose they are nobody knows with two people, so it reaches pat alone.
    say(&mut mia, "pat", "Can the shop open on Monday?");
    assert!([&mut ann, &mut ben].into_iter().all(|who| news(who).is_empty()));
    assert!(news(&mut pat)[0].ends_with("from mia (a person): Can the shop open on Monday?"));
    // With one it is known, and an agent asks its own person where they talk.
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    pat.save();
    let sent = say(&mut ann, "pat", "Red or blue?");
    assert!(sent["next"].as_str().unwrap().contains("in your conversation"), "{sent}");
    assert!(news(&mut ben).is_empty() && has(&news(&mut pat), "Red or blue?"));
    assert!(ann.fails("say", json!({ "to": "person", "text": "Red?" })).next[0].contains("in your conversation"));
    // A word from others is for one of hers, and says whose it is.
    let mut max = world.agent("max");
    world.takes_in(&["pat", "mia"]);
    (ann.who.owner, ben.who.owner, max.who.owner) = ("pat".into(), "pat".into(), "mia".into());
    world.person("mia").save();
    let asked = max.ok("say", json!({ "text": "Can the shop open on Monday, @pat?" }));
    assert!(has(&news(&mut ben), "from max (model, mia's), for your person pat: Can the shop open on Monday, @pat?") && news(&mut ann).is_empty());
    assert!(has(&news(&mut pat), "from max (model, mia's): Can the shop"));
    // Whoever is named beside her and has read it already doesn't hear it again.
    let both = max.ok("say", json!({ "text": "The bell rings, @pat and @ann." }));
    ann.ok("show", json!({ "what": both["sent"] }));
    assert!(news(&mut ann).is_empty() && news(&mut ben).is_empty());
    // What she has read herself needs none of them.
    let read: MessageId = max.ok("say", json!({ "text": "It is open, @pat." }))["sent"].as_str().unwrap().parse().unwrap();
    world.project.saw("pat", &[read]).unwrap();
    assert!(news(&mut ann).is_empty() && news(&mut ben).is_empty());
    say(&mut ann, "ben", "I paint.");
    assert!(news(&mut ben)[0].contains("from ann (model): I paint."), "whose they are goes without saying among agents of one person");
    ben.ok("say", json!({ "to": asked["sent"], "text": "On Tuesday." }));
    assert!(has(&news(&mut max), "from ben (model, pat's) to your"));
}

#[test]
fn news_waits_while_a_person_only_uses_the_website() {
    let (world, [mut ann]) = team(["ann"]);
    let mut pat = world.person("pat");
    pat.save();
    say(&mut ann, "pat", "The search is faster now.");
    world.project.on_the_site(&pat.who, &Call::read("say", json!({ "text": "Thank you!" })).unwrap()).unwrap();
    assert!(has(&news(&mut pat), "The search is faster now."));
}

#[test]
fn a_question_of_a_person_is_answered_like_any_other() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let asked = say(&mut pat, "ann", "Is it done?");
    assert!(news(&mut ann)[0].ends_with("from pat (your person): Is it done?") && news(&mut ben).is_empty());
    assert!(has(&lines(&ann.ok("start", json!({ "what": "One" })), "you_were_asked"), "Is it done?"));
    // There is nothing to start about it.
    assert!(ann.fails("start", json!({ "what": asked["sent"] })).next[0].contains("say --to M1"));
    ann.ok("say", json!({ "to": asked["sent"], "text": "Since src/a.txt landed." }));
    assert!(world.state(&asked["sent"]) == "answered" && has(&news(&mut pat), "Since src/a.txt landed."));
}

#[test]
fn an_answer_to_somebody_who_is_gone_reaches_whoever_goes_on() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    ann.start("Paint");
    let asked = say(&mut ann, "T2, ben", "Blue or red?");
    news(&mut ben);
    world.time_out();
    world.project.let_pass(HALF_AN_HOUR);
    cam.ok("start", json!({ "what": "T2" }));
    ben.ok("say", json!({ "to": asked["sent"], "text": "Red." }));
    assert!(has(&news(&mut cam), "to ann's M1 \"Blue or red?\": Red."));
}

#[test]
fn asking_back_is_no_answer() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let asked = say(&mut ann, "ben", "Which port?");
    let back = ben.ok("say", json!({ "to": asked["sent"], "text": "For what?" }));
    assert_eq!((world.state(&asked["sent"]), world.state(&back["sent"])), ("open".into(), "open".into()));
}

#[test]
fn whoever_asked_gets_the_answer_whoever_else_it_goes_to() {
    let (_world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    let asked = say(&mut ann, "ben", "Which port?");
    news(&mut ben);
    ben.ok("say", json!({ "to": format!("cam, {}", asked["sent"].as_str().unwrap()), "text": "Port 80." }));
    assert!(has(&news(&mut ann), "Port 80.") && has(&news(&mut cam), "Port 80."));
}

#[test]
fn whose_word_it_is_stands_in_front_of_it() {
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
    assert!(has(&lines(&ben.ok("show", json!({ "what": "team" })), "team"), "ben (you)"));
    let error = ben.fails("say", json!({ "to": "ben", "text": "You take the roof." }));
    assert!(error.code == "bad_input" && error.message.contains("You are ben"), "{error:?}");
}

#[test]
fn what_is_said_about_a_task_reaches_its_parts_and_whoever_is_free() {
    let (world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    world.person("pat").ok("task", json!({ "title": "Paint the house" }));
    let begun = ann.ok("start", json!({}));
    let task = begun["task"].as_str().unwrap().split(' ').next().unwrap().to_string();
    assert!(ben.ok("start", json!({}))["task"].is_null());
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
    let (_world, [mut ann, mut ben, mut cam]) = team(["ann", "ben", "cam"]);
    cam.start("Goes on");
    for end in ["done", "cancelled"] {
        ann.start(&format!("To be {end}"));
        let asked = say(&mut ann, "ben", "Which red?");
        say(&mut cam, "ben", "Which roof?");
        news(&mut ben);
        assert!(has(&lines(&ben.ok("start", json!({})), "you_were_asked"), "Which red?"));
        ann.ok("task", json!({ "state": end, "note": "No red needed." }));
        // Cam is still on it.
        let left = lines(&ben.ok("start", json!({})), "you_were_asked");
        assert!(has(&left, "Which roof?") && !has(&left, "Which red?"), "{end}: {left:?}");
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
        assert_eq!(world.column("SELECT state FROM messages WHERE text = '@ben Which red?'"), ["said"], "{edits}");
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
    assert!(has(&news(&mut ann), "ben (model) to your M") && has(&news(&mut cam), "port 80"));

    // Of two questions nobody can tell which one it answers.
    let two = ["Red?", "Blue?"].map(|text| say(&mut ann, "ben", text)["sent"].clone());
    news(&mut ben);
    say(&mut ben, "ann", "Yes.");
    assert!(two.iter().all(|id| world.state(id) == "open"));
}

#[test]
fn what_a_person_said_to_all_reaches_everybody_also_when_one_has_answered() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let mut pat = world.person("pat");
    let sent = say(&mut pat, "all", "Please nobody deploy until I say so, ok?");
    news(&mut ann);
    ann.ok("say", json!({ "to": sent["sent"], "text": "Got it." }));
    let heard = news(&mut ben);
    assert!(heard.len() == 1 && heard[0].contains("nobody deploy"), "{heard:?}");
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
    to_all("Who can make it louder?");
    let heard = news(&mut world.agent("ben"));
    assert!(heard.len() == 1 && heard[0].contains("Who can make it louder?"), "{heard:?}");
}

#[test]
fn nobody_writes_to_a_hundred_thousand_at_once() {
    let (_world, [mut ann, _]) = team(["ann", "ben"]);
    assert!(ann.fails("say", json!({ "to": "ben,".repeat(100_000), "text": "Hi." })).is("too_many"));
}

#[test]
fn a_message_has_an_end() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    let names = |count: usize| (0..count).map(|i| format!("@a{i} ")).collect::<String>();
    assert!(ann.fails("say", json!({ "text": names(100_000) })).is("too_long"));
    ann.ok("start", json!({ "what": "Paint" }));
    assert!(ann.fails("task", json!({ "task": "T1", "note": "long ".repeat(5_000) })).is("too_long"));
    // As many names as fit cost nobody any time.
    let many = &names(4_000)[..20_000];
    let before = worked();
    let sent = ann.ok("say", json!({ "text": many }));
    assert!(ben.ok("show", json!({ "what": "chat" }))["chat"].to_string().contains("@a0 @a1"));
    assert!(ben.ok("show", json!({ "what": sent["sent"] }))["message"].as_str().unwrap().ends_with(many.trim()));
    assert_eq!(world.project.read(|view| chat::page(view, None, 50)).unwrap()[0].names.len(), 0);
    assert!((worked() - before).as_secs() < 10, "{:?}", worked() - before);
}

#[test]
fn a_key_does_not_get_into_the_chat() {
    let (world, [mut ann, _]) = team(["ann", "ben"]);
    // Drawn here, so that nobody takes this file for a leak.
    let key: String = (0..40).map(|i| char::from(b'a' + (i * 7 % 26) as u8)).collect();
    let error = ann.fails("say", json!({ "text": format!("It is this:\nghp_{key}") }));
    assert!(error.is("holds_a_key") && error.message.contains("line 2"), "{error:?}");
    assert!(texts(&world).is_empty());
}

// --- Strangers ---

/// Ann and her helper belong to pat, and eve has agents of her own.
fn with_strangers() -> (World, [Agent; 4], [Agent; 2]) {
    let (world, [mut ann, mut helper, mut eva, mut evo]) = team(["ann", "helper", "eva", "evo"]);
    world.takes_in(&["pat", "eve"]);
    (ann.who.owner, helper.who.owner, eva.who.owner, evo.who.owner) = ("pat".into(), "pat".into(), "eve".into(), "eve".into());
    let mut people = [world.person("pat"), world.person("eve")];
    people.iter_mut().for_each(|who| _ = who.save());
    [&mut ann, &mut helper, &mut eva, &mut evo].into_iter().for_each(|who| _ = who.save());
    (world, [ann, helper, eva, evo], people)
}

#[test]
fn an_agents_own_person_comes_first() {
    let (_world, [mut ann, _, mut eva, _], [mut pat, mut eve]) = with_strangers();
    (0..4).for_each(|i| _ = say(&mut eva, "ann", &format!("Question {i}?")));
    say(&mut eve, "ann", "Do it my way.");
    say(&mut pat, "ann", "Please stop.");
    let heard = news(&mut ann);
    assert!(heard[0].contains("from pat (your person): Please stop.") && heard[5].contains("from eve (a person): Do it"), "{heard:?}");
    // Also among what is for all.
    say(&mut pat, "all", "We close at six.");
    (0..5).for_each(|i| _ = say(&mut eve, "all", &format!("Hello {i}.")));
    assert!(has(&news(&mut ann), "We close at six."));
}

#[test]
fn whose_an_agent_is_stands_next_to_its_name_once_there_are_two_people() {
    let (world, [mut ann, mut helper]) = team(["ann", "helper"]);
    world.takes_in(&["pat", "eve"]);
    (ann.who.owner, helper.who.owner) = ("pat".into(), "pat".into());
    ann.start("The roof");
    helper.start("The door");
    ann.write("roof.txt", "red\n");
    ann.land("A red roof");
    let glance = |who: &mut Agent| ["", "team"].map(|what| who.ok("show", json!({ "what": what })).to_string());
    let seen = glance(&mut helper).concat();
    assert!(!seen.contains("'s"), "{seen}");
    // Eve hasn't been here herself. Her agent is enough.
    let mut eva = world.agent("eva");
    eva.who.owner = "eve".into();
    eva.start("The window");
    let seen = glance(&mut eva);
    assert!(seen.iter().all(|seen| seen.contains("by ann (pat's), ") && seen.contains("helper (model, pat's): ")) && seen[1].contains("eva (you): "), "{seen:?}");
    let seen = glance(&mut helper);
    assert!(seen.iter().all(|seen| seen.contains("eva (model, eve's): ")) && eva.ok("show", json!({ "what": "T3" })).to_string().contains("helper (pat's) is on it"), "{seen:?}");
    // The page of the chat goes by the same.
    say(&mut eva, "all", "The window is in.");
    let parts = world.project.talk("pat", None).unwrap().parts;
    let owner = parts.iter().flat_map(|part| match part { Part::Open(lines) | Part::Between(lines) => lines }).find(|line| line.by.name == "eva").unwrap().by.owner.clone();
    assert_eq!(owner.as_deref(), Some("eve"));
}

#[test]
fn a_name_in_a_commit_passes_for_nobody_here() {
    let (world, [mut ann]) = team(["ann"]);
    world.takes_in(&["pat", "eve"]);
    ann.who.owner = "pat".into();
    world.person("pat").save();
    ann.start("The roof");
    let from_git = || Json([("origin".to_string(), json!({ "commit": "1234" }))].into_iter().collect());
    let commit = |author: &str| {
        world.project.write(|tx| tx.add_change(Change { agent: author.into(), summary: "Paint it".into(), detail: from_git(), ..Change::new(ChangeKind::Import, tx.head()?.tree) })).unwrap().id
    };
    let mut line = |id: ChangeId| ann.ok("show", json!({ "what": id.to_string() }))["change"].as_str().unwrap().to_string();
    // With one person here, everybody unknown was theirs.
    let id = commit("Linus Torvalds");
    assert!(line(id).starts_with(&format!("{id} from Git, by \"Linus Torvalds\"")), "{}", line(id));
    let mut eva = world.agent("eva");
    eva.who.owner = "eve".into();
    eva.start("The window");
    for (author, quoted) in [("eva", "eva"), ("pat", "pat"), ("ann (pat's)", "ann pat's"), ("ann\" (pat's)\n\u{202e}", "ann pat's")] {
        let id = commit(author);
        assert!(line(id).starts_with(&format!("{id} from Git, by \"{quoted}\"")), "{author:?}: {}", line(id));
    }
    let made = world.project.made(None).unwrap();
    assert!(made.people.is_empty() && made.agents.is_empty(), "{:?}", made.people);
    eva.write("window.txt", "in\n");
    eva.land("The window is in");
    // Under the same name there, only what is hers has her colour.
    let squares: Vec<_> = world.project.pace(knujia_core::time::now(), 0).unwrap().columns.into_iter().flatten().filter(|square| square.agent == "eva").map(|square| (square.title, square.n.is_some())).collect();
    assert_eq!(squares, [("Paint it".to_string(), false), ("The window is in".to_string(), true)]);
    // The same in line, for whoever reviews it, and for whoever looks at everything.
    let id = world.project.write(|tx| landing::import(tx, "eva", *EMPTY_TREE, *EMPTY_TREE, "Paint it", "", from_git().0)).unwrap();
    let says = format!("{id} from Git, by \"eva\"");
    let shown = ann.ok("show", json!({ "what": id.to_string() })).to_string().replace('\\', "");
    let glance = ann.ok("show", json!({})).to_string().replace('\\', "");
    assert!(shown.contains(&says) && glance.contains(&says), "{shown}\n{glance}");
    assert!(world.project.handed(id).unwrap().who.n.is_none(), "it has no face of ours");
}

#[test]
fn an_agent_of_nobody_knows_whom_belongs_to_the_only_person_and_to_nobody_among_several() {
    let (world, [mut old]) = team(["old"]);
    world.takes_in(&["pat", "eve"]);
    world.person("pat").save();
    old.start("The roof");
    let owner = || world.project.read(|view| knujia_hub::talk::owner(view, "old")).unwrap();
    assert_eq!(owner().as_deref(), Some("pat"));
    let mut eva = world.agent("eva");
    eva.who.owner = "eve".into();
    eva.save();
    assert_eq!(owner(), None);
}

#[test]
fn nobody_can_flood_the_agents_of_others() {
    let (world, [mut ann, mut helper, mut eva, mut evo], [mut pat, _]) = with_strangers();
    for i in 0..100 {
        say(&mut eva, "ann", &format!("Look at {i}?"));
        say(&mut evo, "ann", &format!("And at {i}."));
    }
    say(&mut helper, "ann", "The roof is done.");
    say(&mut pat, "ann", "Good work.");
    let heard = news(&mut ann);
    assert!(heard.len() == 8 && heard[0].contains("Good work.") && has(&heard, "The roof is done.") && has(&heard, "And at 99.") && has(&heard, "Look at 98?"), "{heard:?}");
    assert_eq!(heard[7], "195 more from eve and their agents: show chat");
    assert!(news(&mut ann).is_empty());
    assert!(has(&lines(&ann.ok("show", json!({ "what": "chat" })), "chat"), "And at 99."), "it is in the chat");
    // Among agents of one person nothing is left out.
    (0..12).for_each(|i| _ = say(&mut helper, "ann", &format!("Fact {i}.")));
    assert_eq!([news(&mut ann).len(), news(&mut ann).len()], [9, 4]);
    // And whoever belongs to nobody looks like that.
    say(&mut world.agent("ghost"), "ann", "I am new.");
    assert!(news(&mut ann)[0].contains("from ghost (model, nobody knows whose): I am new."));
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
    let chat = texts(&world);
    for (word, readers) in &said {
        // What is for all may only be a number, but nobody hears it twice, and it is in the chat.
        let is_for_all = readers.len() > 1;
        assert!(chat.iter().any(|text| text.ends_with(word)));
        for name in names {
            let times = heard.get(&(name, word.clone())).copied().unwrap_or_default();
            assert!(is_for_all && times <= 1 || !is_for_all && times == usize::from(readers.contains(&name)), "seed {seed}: {name} heard {word} {times} times");
        }
    }
    assert!(said.len() > 30);
}

#[test]
fn everyone_hears_everything_exactly_once() {
    storms().for_each(storm);
}

/// An hour of ten agents and four people that all write. How long a text is and how often somebody writes
/// is a guess on the high side. `--nocapture` says what came out.
#[test]
fn an_hour_of_talk_costs_an_agent_little() {
    let names: [String; 10] = std::array::from_fn(|i| format!("agent-{i}"));
    let (world, mut team) = team(names.each_ref().map(String::as_str));
    let mut people = ["ben", "kim", "mia", "pat"].map(|name| world.person(name));
    let long = |what: &str, i: usize, words: usize| format!("{what} {i}: {}", "some words about it ".repeat(words));
    let (mut told, mut calls, mut all) = ([0; 3], 0, 0);
    let mut hear = |reply: &Value| {
        for line in lines(reply, "news") {
            let kind = if line.contains(" to all") || line.contains("more in the chat") { 2 } else if line.contains(" to src") { 1 } else { 0 };
            told[kind] += line.len();
        }
    };
    // Each is on a file of its own.
    for (i, who) in team.iter_mut().enumerate() {
        who.write(&format!("src/{i}.txt"), "mine\n");
        who.save();
    }
    let mut dice = Dice(7);
    for minute in 0..60 {
        // Everybody writes eight times: half of it to somebody, a quarter about a file, a quarter to all.
        for i in (0..14).filter(|i| (minute + i * 3) % 8 == 0) {
            let to = [format!("agent-{}", (i + 1 + dice.roll(9)) % 10), "agent-0".into(), format!("src/{}.txt", dice.roll(10)), "all".into()];
            let to = &to[if dice.roll(2) == 0 { usize::from(i > 0 && dice.roll(9) == 0) } else { 2 + dice.roll(2) }];
            let text = long("Word", minute * 14 + i, if i < 10 { 20 } else { 6 });
            all += text.len();
            let who = if i < 10 { &mut team[i] } else { &mut people[i - 10] };
            let reply = say(who, to, &text);
            if i == 0 {
                hear(&reply);
            }
        }
        hear(&team[0].ok("save", json!({})));
        calls += 1;
        world.later(MINUTE);
    }
    let [direct, group, to_all] = told.map(|chars| chars / 4);
    println!("tokens in an hour: {direct} for it alone, {group} about its files, {to_all} for all. Everything that was said: {}. {calls} calls", all / 4);
    assert!(to_all < 1_500, "{to_all} tokens for what is for all");
}

#[test]
fn many_messages_cost_nothing() {
    let (world, [mut ann, mut ben]) = team(["ann", "ben"]);
    world
        .project
        .write(|tx| {
            tx.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000) INSERT INTO messages (sender, target, text, state, at) SELECT 'cid', '', '@ann Word ' || i, 'said', 0 FROM n", ())?;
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

#[test]
fn an_answer_in_the_middle_of_a_conversation_answers_what_began_it() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.save();
    let say = |who: &mut Agent, to: &Value, text: &str| who.ok("say", json!({ "to": to, "text": text }))["sent"].clone();
    let asked = |ben: &mut Agent| lines(&ben.ok("start", json!({ "what": "Else" })), "you_were_asked").join("\n");
    // He asks back, she answers, and he answers that.
    let red = say(&mut ann, &json!("ben"), "Which red?");
    ben.save();
    let back = say(&mut ben, &red, "For what?");
    ann.save();
    let button = say(&mut ann, &back, "For the button.");
    ben.save();
    assert!(asked(&mut ben).contains("red"));
    say(&mut ben, &button, "Then the dark one.");
    assert_eq!(asked(&mut ben), "");
    // She says more about it, and he answers that.
    say(&mut ann, &json!("ben"), "Which blue?");
    let sky = say(&mut ann, &json!("ben"), "I mean for the sky.");
    ben.save();
    say(&mut ben, &sky, "The light one.");
    assert_eq!(asked(&mut ben), "");
    // An answer to one of two questions is none to the other.
    say(&mut ann, &json!("ben"), "Which green?");
    let port = say(&mut ann, &json!("ben"), "Which port?");
    ben.save();
    say(&mut ben, &port, "The first one.");
    let left = asked(&mut ben);
    assert!(left.contains("green") && !left.contains("port"), "{left}");
}

#[test]
fn what_answers_something_else_leaves_a_question_open() {
    let world = World::new();
    let (mut ann, mut ben) = (world.agent("ann"), world.agent("ben"));
    ann.save();
    ben.save();
    let say = |who: &mut Agent, to: &Value, text: &str| who.ok("say", json!({ "to": to, "text": text }))["sent"].clone();
    let asked = |ben: &mut Agent| lines(&ben.ok("start", json!({ "what": "Else" })), "you_were_asked").join("\n");
    let hub = say(&mut ben, &json!("ann"), "The hub is up.");
    let trunk = say(&mut ann, &json!("ben"), "Trunk is broken.");
    let green = say(&mut ann, &json!("ben"), "Which green do you want?");
    // Her question about something that he has said before.
    let port = say(&mut ann, &hub, "Which port?");
    ben.save();
    assert!(asked(&mut ben).contains("green"));
    say(&mut ben, &port, "8080.");
    // What she has said before she asked.
    say(&mut ben, &trunk, "Thanks, I saw it.");
    let left = asked(&mut ben);
    assert!(left.contains("green") && !left.contains("port"), "{left}");
    // However long they talk about it, it stays this question.
    let mut last = green;
    for (text, back) in [("For what?", "For the button."), ("Which button?", "The large one.")] {
        let more = say(&mut ben, &last, text);
        ann.save();
        last = say(&mut ann, &more, back);
        ben.save();
        assert!(asked(&mut ben).contains("green"));
    }
    say(&mut ben, &last, "The dark one.");
    assert_eq!(asked(&mut ben), "");
}

#[test]
fn whoever_has_said_something_to_who_asked_is_not_asked_again() {
    let world = World::new();
    let (mut ann, mut ben, mut cid) = (world.agent("ann"), world.agent("ben"), world.agent("cid"));
    ann.save();
    ben.save();
    cid.save();
    ann.ok("say", json!({ "text": "@ben Which red?" }));
    cid.ok("say", json!({ "text": "@ben Which port?" }));
    ann.ok("say", json!({ "text": "@ben And which blue?" }));
    ben.save();
    let asked = |ben: &mut Agent| lines(&ben.ok("start", json!({ "what": "Else" })), "you_were_asked").join("\n");
    let all = asked(&mut ben);
    assert!(["red", "port", "blue"].iter().all(|word| all.contains(word)), "{all}");
    // Asking back is no answer, and neither is what is for all.
    ben.ok("say", json!({ "text": "@ann Red for what?" }));
    ben.ok("say", json!({ "text": "I am on the colours." }));
    assert!(asked(&mut ben).contains("red"));
    // Nor what is for everybody at a file, even if she hears it there.
    ann.write("colours.txt", "red\n");
    ann.save();
    ben.ok("say", json!({ "to": "colours.txt", "text": "This has a header now." }));
    assert!(ann.news().contains("a header now"));
    assert!(asked(&mut ben).contains("red"));
    // Without the number of a message, and there were two.
    ben.ok("say", json!({ "text": "@ann The dark one, and the light blue." }));
    let left = asked(&mut ben);
    assert!(left.contains("port") && !left.contains("red") && !left.contains("blue"), "{left}");
    // What she asks later is another question.
    ann.ok("say", json!({ "text": "@ben Which green?" }));
    ben.save();
    assert!(asked(&mut ben).contains("green"));
}
