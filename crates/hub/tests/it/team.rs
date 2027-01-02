//! Who is who, and who is here.

use super::world::World;
use knujia_hub::Newcomer;
use serde_json::json;

fn new(model: &str, session: &str) -> Newcomer {
    Newcomer { model: model.into(), session: session.into(), ..Newcomer::default() }
}

#[test]
fn whoever_says_no_name_is_called_after_a_thing_to_eat() {
    let world = World::new();
    let join = |new: &Newcomer| world.project.join(new).map(|who| who.name);
    assert_eq!(join(&new("claude-opus-5-6", "1")).unwrap(), "Chili");
    assert_eq!(join(&new("claude-opus-5-6", "2")).unwrap(), "Fig");
    assert_eq!(join(&new("", "")).unwrap(), "Nacho");
    // The same conversation goes on, perhaps on another model, and is still the same agent.
    assert_eq!(join(&new("claude-fable-5-2", "2")).unwrap(), "Fig");
    let named = |name: &str, person| join(&Newcomer { name: Some(name.into()), person, ..new("m", "9") });
    assert_eq!(named("painter", false).unwrap(), "painter");
    assert_eq!(named("Painter", false).unwrap(), "painter");
    assert!(named("T4", false).unwrap_err().is("bad_name"));
    // Mochi would be next, but that is a person.
    assert_eq!(named("mochi", true).unwrap(), "mochi");
    assert!(named("Mochi", false).unwrap_err().is("name_taken"));
    assert_eq!(join(&new("", "")).unwrap(), "Jelly");
}

#[test]
fn nobody_new_is_called_kiwi_and_who_is_stays_it() {
    let world = World::new();
    let named = |name: &str| world.project.join(&Newcomer { name: Some(name.into()), model: "m".into(), session: name.into(), ..Newcomer::default() });
    for name in ["Kiwi", "kiwi"] {
        let error = named(name).unwrap_err();
        assert!(error.is("name_taken") && error.next[0].contains("Basil"), "{error:?}");
    }
    assert_eq!(named("Basil").unwrap().name, "Basil");
    // One from before that.
    world.agent("Kiwi").save();
    assert_eq!(world.project.join(&Newcomer { name: Some("Kiwi".into()), model: "model-Kiwi".into(), session: "talk-Kiwi".into(), ..Newcomer::default() }).unwrap().name, "Kiwi");
}

#[test]
fn next_to_a_name_stands_what_it_is_and_what_it_is_on_and_that_finds_it_too() {
    let world = World::new();
    let (mut kiwi, mut fig) = (world.agent("Kiwi"), world.agent("Fig"));
    (kiwi.who.model, fig.who.model) = ("claude-opus-5-6".into(), "gemini-4-neon".into());
    kiwi.start("Fix trunk, which is red");
    fig.save();
    kiwi.ok("say", json!({ "to": "fig", "text": "It was the clock." }));
    let heard = fig.news();
    assert!(heard.contains("from Kiwi (opus_fix_trunk_red): It was the clock."), "{heard}");
    // Whoever reads that later, or is a person, reads the name.
    fig.ok("say", json!({ "text": "Is it green, @opus_fix_trunk_red? Tell me, @Opus_fix_trunk_red." }));
    let heard = kiwi.news();
    assert!(heard.contains("from Fig (neon): Is it green, @Kiwi? Tell me, @Kiwi."), "{heard}");
    let shown = fig.ok("show", json!({}));
    assert!(shown["team"][0].as_str().unwrap().starts_with("Kiwi (opus): T1 Fix trunk"), "{shown}");
    assert_eq!(fig.ok("show", json!({ "what": "opus_fix_trunk_red" }))["agent"], "Kiwi (opus)");
    // It says what is so now, and the name stays.
    kiwi.start("The login page");
    fig.fails("say", json!({ "to": "opus_fix_trunk_red", "text": "Still there?" }));
    fig.ok("say", json!({ "to": "opus_login_page", "text": "A blue one, please." }));
    assert!(kiwi.news().contains("A blue one"));
    // Two who are on the same are told apart by their names.
    let mut plum = world.agent("Plum");
    plum.who.model = "claude-opus-5-6".into();
    plum.start("Login page!");
    fig.fails("say", json!({ "to": "opus_login_page", "text": "Which of you?" }));
}

#[test]
fn whoever_is_called_like_somebody_else_keeps_that_only_until_the_conversation_is_over() {
    let world = World::new();
    // It got its name before that was forbidden.
    world.agent("user").start("Paint it blue");
    let join = |session: &str| world.project.join(&Newcomer { name: Some("user".into()), ..new("m", session) });
    assert_eq!(join("talk-user").unwrap().name, "user");
    assert!(join("another").unwrap_err().is("bad_name"));
}

#[test]
fn whoever_calls_right_now_is_here() {
    let world = World::new();
    let who = world.agent("ann").who;
    std::thread::scope(|scope| {
        scope.spawn(|| (0..50_000).for_each(|_| drop(world.project.meet(&who, true).unwrap())));
        (0..50_000).for_each(|_| assert!(world.project.is_here("ann")));
    });
}

#[test]
fn whoever_is_silent_is_gone_and_the_keeper_does_not_count() {
    let world = World::new();
    let mut ann = world.agent("ann");
    ann.start("One");
    let heard = |agent: &str| world.project.silence(agent);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = heard("ann");
    ann.ok("keep", json!({}));
    assert!(heard("ann") >= before, "the keeper isn't her");
    let edited = std::time::Instant::now();
    ann.write("a.txt", "a\n");
    ann.ok("keep", json!({}));
    assert!(heard("ann") <= edited.elapsed(), "but somebody has edited this");
}

#[test]
fn whoever_was_gone_before_the_hub_started_is_still_gone() {
    let world = World::new();
    let (mut ann, mut bob) = (world.agent("ann"), world.agent("bob"));
    ann.start("One");
    world.time_out();
    bob.ok("show", json!({}));
    world.project.tick().unwrap();
    let world = world.restart();
    assert!(!world.project.is_here("ann") && world.project.is_here("bob"));
    ann.follow(&world);
    ann.ok("show", json!({}));
    assert!(world.project.is_here("ann"), "she has come back");
}

#[test]
fn a_hub_that_was_gone_twice_makes_nobody_silent() {
    let world = World::new();
    let (mut ann, mut bob) = (world.agent("ann"), world.agent("bob"));
    ann.start("One");
    bob.ok("show", json!({}));
    world.project.tick().unwrap();
    // Two hours without a hub: what the database knows is that much older by then.
    world.project.write(|tx| tx.run("UPDATE agents SET seen = seen - 7200000", ()).map(drop)).unwrap();
    let world = world.restart();
    bob.follow(&world);
    bob.ok("show", json!({}));
    world.project.tick().unwrap();
    let world = world.restart();
    assert!(world.project.is_here("ann") && world.project.is_here("bob"), "{:?}", world.project.silence("ann"));
    // Who falls silent now is still seen to be gone after the next one.
    world.project.let_pass(knujia_hub::team::PATIENCE);
    bob.follow(&world);
    bob.ok("show", json!({}));
    world.project.tick().unwrap();
    let world = world.restart();
    assert!(!world.project.is_here("ann") && world.project.is_here("bob"));
}
