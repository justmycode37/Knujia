//! What agents live through on an ordinary day.

use crate::player::{Mcp, wait_for};
use crate::truth;
use crate::world::World;
use serde_json::json;
use std::fs;

const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

/// The directory that an agent was told to work in.
fn work_in(said: &str) -> &std::path::Path {
    said.lines().find_map(|line| line.strip_prefix("work in: ")).unwrap_or_else(|| panic!("{said}")).as_ref()
}

#[test]
fn two_agents_work_in_one_file() {
    let world = World::with(&[("a.txt", LINES)]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.start("The first line");
    ben.start("The last line");
    kim.edit("a.txt", "one", "1");
    ben.edit("a.txt", "seven", "7");
    kim.land("One is a number");
    ben.land("Seven is a number");
    assert_eq!(world.trunk()["a.txt"], LINES.replace("one", "1").replace("seven", "7"));
}

#[test]
fn agents_on_one_connection_are_told_apart_by_their_threads() {
    let world = World::with(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let thread = |id: &str| json!({ "x-codex-turn-metadata": { "thread_id": id, "model": "gpt-6.3-astra" } });
    let mut codex = Mcp::new(&world, "codex-mcp-client");
    let (one, ok) = codex.tool("start", json!({ "title": "One" }), thread("t1"));
    assert!(ok, "{one}");
    let (two, _) = codex.tool("start", json!({ "title": "Two" }), thread("t2"));
    assert_ne!(work_in(&one), work_in(&two));
    fs::write(work_in(&two).join("b.txt"), "B\n").unwrap();
    // The program ends, and another one goes on with the same conversation.
    drop(codex);
    let (again, _) = Mcp::new(&world, "codex-mcp-client").tool("start", json!({}), thread("t2"));
    assert_eq!(work_in(&again), work_in(&two));
    assert!(again.contains("Two") && again.contains("b.txt"), "{again}");
}

/// After a crash its number is left over, and the system may have given it to anybody since.
#[test]
fn stopping_the_hub_never_ends_a_program_of_somebody_else() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.kill();
    let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::write(world.home().join("hub/hub.pid"), format!("{}\n", other.id())).unwrap();
    let (said, _) = world.run(None, &["stop"], "");
    let ended = other.try_wait().unwrap();
    _ = other.kill().and_then(|()| other.wait());
    assert!(ended.is_none() && said.contains("wasn't running"), "{ended:?} {said}");
}

/// Somebody deletes the home to start over.
#[test]
fn a_hub_whose_home_is_gone_ends_and_the_next_one_has_the_new_home_for_itself() {
    let world = World::with(&[("a.txt", "a\n")]);
    fs::rename(world.home(), world.dir.with_file_name("trash")).unwrap();
    // Another hub is in its place before the old one has noticed.
    let new = ["hub.pid", "hub.db-wal", "projects/p.db", "projects/p.db-wal"].map(|file| world.home().join("hub").join(file));
    fs::create_dir_all(world.home().join("hub/projects")).unwrap();
    new.iter().for_each(|file| fs::write(file, "new").unwrap());
    wait_for("the end of the old hub", || world.has_ended().is_some());
    assert!(new.iter().all(|file| fs::read_to_string(file).unwrap() == "new"));
    fs::remove_dir_all(world.home()).unwrap();
    assert!(world.ok(&["open", "--print"]).contains("/in/"));
}

#[test]
fn a_command_finds_the_hub_running_again() {
    let world = World::with(&[("a.txt", "a\n")]);
    // This one belongs to the test. From now on it is one that a command has started.
    world.kill();
    world.ok(&["save"]);
    assert!(world.ok(&["stop"]).contains("stopped"));
    assert!(world.ok(&["stop"]).contains("wasn't running"));
    let kim = world.agent("kim");
    kim.start("Go on");
    kim.write("a.txt", "b\n");
    // Nobody hears of it, and nothing happens to it.
    world.kill_hub();
    kim.land("Went on");
    assert_eq!(world.trunk()["a.txt"], "b\n");
}

#[test]
fn whatever_is_installed_is_there_for_agents_too() {
    let world = World::with(&[("a.txt", "a\n"), (".gitignore", "node_modules\n")]);
    world.person().write("node_modules/left-pad/index.js", "1\n");
    let kim = world.agent("kim");
    kim.start("Use it");
    let file = kim.dir.join("node_modules/left-pad/index.js");
    wait_for("the package", || file.exists());
    kim.write("a.txt", "b\n");
    kim.land("Used it");
    assert_eq!(world.trunk()["a.txt"], "b\n");
}

#[test]
fn edits_are_saved_without_a_word() {
    let world = World::with(&[("a.txt", "a\n")]);
    let kim = world.agent("kim");
    kim.start("Half done");
    kim.write("a.txt", "half\n");
    wait_for("the keeper", || truth::holds(&world, &kim)["a.txt"] == "half\n");
}

#[test]
fn a_check_decides_what_lands() {
    let world = World::with(&[("a.txt", "a\n")]);
    world.person().ok(&["policy", "--set", r#"{"checks":[{"name":"whole","run":"! grep -q broken a.txt"}]}"#]);
    let kim = world.agent("kim");
    kim.start("Change it");
    kim.write("a.txt", "broken\n");
    kim.land("Broke it");
    wait_for("the check", || kim.ok(&["save"])["news"].to_string().contains("didn't land"));
    assert_eq!(world.trunk()["a.txt"], "a\n");
    kim.write("a.txt", "b\n");
    kim.land("Repaired it");
    wait_for("the landing", || world.trunk()["a.txt"] == "b\n");
}

#[test]
fn whoever_waits_wakes_up_when_what_a_task_needs_has_landed() {
    let world = World::with(&[("a.txt", "a\n")]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.ok(&["task", "--tasks", r#"[{"title":"First","key":"first"},{"title":"Second","needs":["first"]}]"#]);
    assert!(kim.start("First")["task"].as_str().unwrap().ends_with("First"));
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| ben.ok(&["start", "--wait_s", "50"]));
        kim.write("a.txt", "b\n");
        kim.land("The first part");
        let begun = waiting.join().unwrap();
        assert!(begun["task"].as_str().unwrap().ends_with("Second"), "{begun}");
    });
    assert_eq!(ben.read("a.txt"), "b\n");
}
