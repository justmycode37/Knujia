//! Whoever hears an error does what it says first, word by word, and that leads out of it. For what the
//! hub says every one of its tests does so (crates/hub/tests/it/world.rs), here it is the program.

use crate::world::World;
use std::fs;

/// Types something that fails, then the first thing that the error says to type, then the same again.
/// `name` is what stands wherever a name has to be chosen.
fn leads_out(world: &World, dir: &str, words: &[&str], name: &str) -> (String, bool) {
    let (said, ok) = world.run_in(dir, words);
    let advice = said.lines().filter_map(|line| line.strip_prefix("- ")?.split_once("knujia ")).map(|(_, call)| call.split(['.', ',', ':']).next().unwrap().replace("<name>", name)).next();
    let advice = advice.filter(|_| !ok).unwrap_or_else(|| panic!("{words:?}: {said}"));
    // What comes behind the command is a sentence, unless it is a value.
    let typed: Vec<&str> = advice.split(' ').take_while(|word| ["init", "connect", "stop", "login", "help", name].contains(word)).collect();
    let (done, ok) = world.run_in(dir, &typed);
    assert!(ok, "{words:?}: {said}\n{typed:?}: {done}");
    world.run_in(dir, words)
}

#[test]
fn whoever_lost_their_access_on_this_computer_gets_it_back() {
    let world = World::with(&[("a.txt", "one\n")]);
    let file = world.home().join("credentials.json");
    let good = fs::read_to_string(&file).unwrap();
    // Nothing is known, or what the hub has never heard of.
    let token = good.split('"').find(|text| text.starts_with("kn_")).unwrap();
    for lost in ["{}", &good.replace(token, "kn_1")] {
        fs::write(&file, lost).unwrap();
        let (said, ok) = leads_out(&world, "p", &["show"], "");
        assert!(ok && said.contains("C1"), "{said}");
    }
    fs::write(&file, "{").unwrap();
    let (said, ok) = world.run_in("p", &["show"]);
    assert!(!ok && said.contains("delete it"), "{said}");
    fs::remove_file(&file).unwrap();
    assert!(leads_out(&world, "p", &["show"], "").1);
}

#[test]
fn an_error_of_the_program_says_what_to_type() {
    let world = World::with(&[("a.txt", "one\n")]);
    assert!(leads_out(&world, "shop", &["show"], "").1, "it is a project now");
    // The rest stays an error, but whoever typed it is where they wanted to be.
    for (dir, words) in [("p", &["init"][..]), ("p", &["shw"]), ("p", &["login", &world.address, "12"]), ("p", &["login", &world.address]), ("chairs", &["init", "p", "--hub", &world.address])] {
        leads_out(&world, dir, words, "oak");
    }
    assert!(world.run_in("chairs", &["show"]).0.contains("oak as it was"));
    // No address is no question of access.
    let (said, _) = world.run_in("p", &["login", "http://hub.example"]);
    assert!(said.contains("is no address") && world.run_in("lamps", &["init", "--hub", "http://hub.example"]).0.contains(&said), "{said}");
}

#[test]
fn a_folder_whose_project_is_gone_can_begin_again() {
    let world = World::with(&[("a.txt", "one\n")]);
    let file = world.dir.join(".knujia/config.json");
    // The hub looks after both directories, and has to notice.
    world.ok(&["show"]);
    assert!(world.run(Some("s1"), &["start", "Two"], "").1);
    fs::write(&file, fs::read_to_string(&file).unwrap().replace("\"p\"", "\"gone\"")).unwrap();
    // Without the key it is a folder from before there were marks, and not from somewhere else.
    fs::remove_file(world.home().join("mark.json")).unwrap();
    let (said, ok) = world.run_in("p", &["show"]);
    assert!(!ok && said.contains("no project \"gone\"") && said.contains("delete .knujia/config.json"), "{said}");
    fs::remove_file(&file).unwrap();
    world.ok(&["init", "--hub", &world.address]);
    assert!(world.ok(&["show", "a.txt"]).contains("one"));
    // It would be T3 in the old one.
    let (said, ok) = world.run(Some("s1"), &["start", "Three"], "");
    assert!(ok && said.contains("task: T2 Three"), "{said}");
}

#[test]
fn an_agent_whose_directory_lost_its_token_goes_on_as_itself() {
    let world = World::with(&[("a.txt", "one\n")]);
    let (said, ok) = world.run(Some("s1"), &["start", "Two"], "");
    assert!(ok, "{said}");
    fs::write(world.desk("Chili").join("a.txt"), "two\n").unwrap();
    for damaged in ["{", "{}"] {
        fs::write(world.desk("Chili").join(".knujia/config.json"), damaged).unwrap();
        let (said, ok) = world.run(Some("s1"), &["show", "me"], "");
        assert!(ok && said.contains("Two") && said.contains("a.txt"), "{said}");
    }
}

/// Edits in one directory and a command in another look like "No edits to land".
#[test]
fn whoever_becomes_a_new_agent_by_accident_hears_it() {
    let world = World::with(&[("a.txt", "one\n")]);
    for (words, session) in [(&["land", "One", "Because."][..], "s1"), (&["save"], "s2")] {
        let is_told = || world.run(Some(session), words, "").0.contains("who is new here");
        assert!(is_told() && !is_told(), "{words:?}");
    }
}
