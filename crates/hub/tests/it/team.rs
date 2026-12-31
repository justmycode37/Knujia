//! Who is who, and who is here.

use crate::world::World;
use knujia_hub::Newcomer;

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
fn whoever_calls_right_now_is_here() {
    let world = World::new();
    let who = world.agent("ann").who;
    std::thread::scope(|scope| {
        scope.spawn(|| (0..50_000).for_each(|_| world.project.meet(&who, true).unwrap()));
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
    ann.ok("keep", serde_json::json!({}));
    assert!(heard("ann") >= before, "the keeper isn't her");
    let edited = std::time::Instant::now();
    ann.write("a.txt", "a\n");
    ann.ok("keep", serde_json::json!({}));
    assert!(heard("ann") <= edited.elapsed(), "but somebody has edited this");
}
