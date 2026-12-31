//! Who is who, and who is here.

use super::world::World;
use knujia_hub::Newcomer;
use serde_json::json;

fn new(model: &str, session: &str) -> Newcomer {
    Newcomer { model: model.into(), session: session.into(), ..Newcomer::default() }
}

#[test]
fn everybody_gets_a_name_that_says_what_they_are() {
    let world = World::new();
    let join = |new: &Newcomer| world.project.join(new).map(|who| who.name);
    assert_eq!(join(&new("claude-opus-5-6", "1")).unwrap(), "opus");
    assert_eq!(join(&new("claude-opus-5-6", "2")).unwrap(), "opus-2");
    assert_eq!(join(&new("gemini-4-neon", "3")).unwrap(), "neon");
    assert_eq!(join(&Newcomer { program: "claude".into(), ..new("", "") }).unwrap(), "claude");
    assert_eq!(join(&new("", "")).unwrap(), "agent");
    // The same conversation goes on, perhaps on another model, and is still the same agent.
    assert_eq!(join(&new("claude-fable-5-2", "2")).unwrap(), "opus-2");
    let named = |name: &str, person| join(&Newcomer { name: Some(name.into()), person, ..new("m", "9") });
    assert_eq!(named("opus-merge", false).unwrap(), "opus-merge");
    assert_eq!(named("Opus-Merge", false).unwrap(), "opus-merge");
    assert!(named("T4", false).unwrap_err().is("bad_name"));
    assert_eq!(named("pat", true).unwrap(), "pat");
    assert!(named("pat", false).unwrap_err().is("name_taken"));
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
