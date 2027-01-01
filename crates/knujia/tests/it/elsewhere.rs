//! A computer that isn't the hub's: a home of its own, and a tunnel to the hub that opens and closes.

use crate::person::type_knujia;

use crate::person::{git, shared};
use crate::player::{is_alive, wait_for};
use crate::truth;
use crate::world::{Tunnel, World, listen};
use serde_json::json;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn token(world: &World, agent: &str) -> String {
    let config: serde_json::Value = serde_json::from_slice(&fs::read(world.desk(agent).join(".knujia/config.json")).unwrap()).unwrap();
    config["token"].as_str().unwrap().into()
}

#[test]
fn both_computers_are_as_good() {
    let world = World::with(&[("a.txt", "one\n"), ("b.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let first = far.hub_process().expect("it began by itself");
    fs::write(far.dir.join("b.txt"), "The person was here.\n").unwrap();
    let (kim, ben) = (world.agent("kim"), far.agent("ben"));
    kim.start("Two");
    kim.write("a.txt", "two\n");
    kim.land("Two");
    // Nobody types anything in either folder.
    wait_for("what has landed", || far.person().read("a.txt") == "two\n");
    assert_eq!(far.person().read("b.txt"), "The person was here.\n");

    ben.start("Three");
    ben.write("a.txt", "half\n");
    // Nor does the agent.
    wait_for("the agent's edit", || truth::holds(&world, &ben)["a.txt"] == "half\n");
    ben.write("a.txt", "three\n");
    ben.land("Three");
    wait_for("what has landed there", || world.person().read("a.txt") == "three\n");

    // After a restart of the computer the first command is enough.
    far.kill_hub();
    ben.ok(&["show"]);
    assert_ne!(far.hub_process().expect("it is there again"), first);
    kim.start("Four");
    kim.write("a.txt", "four\n");
    kim.land("Four");
    wait_for("what has landed since", || far.person().read("a.txt") == "four\n");
    assert!(far.ok(&["stop"]).contains("stopped"));
    assert!(far.hub_process().is_none() && is_alive(world.hub_process().unwrap()));
}

/// The hub can't look into a folder there.
#[test]
fn a_project_from_another_computer_brings_its_history_along() {
    let world = World::with(&[]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (dir, _) = shared(&far, "shop");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "Second"]);
    let (said, ok) = far.run_in("shop", &["init", "--hub", &tunnel.address]);
    assert!(ok && said.contains("from Git, which stays as it is"), "{said}");
    for (change, what) in [("C2", "Begin"), ("C3", "Second"), ("C4", "as it was when it came")] {
        let (said, _) = far.run_in("shop", &["show", change]);
        assert!(said.contains(what), "{said}");
    }
    assert!(!dir.join(".knujia/unfinished").exists());
}

/// Git has the history of such a folder in another one, where the hub doesn't look for it.
#[test]
fn a_linked_worktree_brings_its_history_along() {
    let world = World::with(&[]);
    let (shop, _) = shared(&world, "shop");
    git(&shop, &["worktree", "add", "-q", "../beside"]);
    let (said, ok) = world.run_in("beside", &["init"]);
    assert!(ok && said.contains("from Git, which stays as it is"), "{said}");
    assert!(world.run_in("beside", &["show", "C2"]).0.contains("Begin"));
}

#[test]
fn what_a_partial_clone_lacks_is_fetched_by_its_person_and_not_by_us() {
    let world = World::with(&[]);
    let (whole, _) = shared(&world, "whole");
    fs::write(whole.join("index.html"), "Two\n").unwrap();
    git(&whole, &["commit", "-q", "-a", "-m", "Second"]);
    git(&whole, &["config", "uploadpack.allowFilter", "true"]);
    git(&whole, &["clone", "-q", "--filter=blob:none", &format!("file://{}", whole.display()), "../shop"]);
    let (said, ok) = world.run_in("shop", &["init"]);
    assert!(!ok && said.contains("Only a part of the history is in"), "{said}");
    let (_, does) = said.split_once("try again: git ").unwrap();
    git(&whole.with_file_name("shop"), &does.lines().next().unwrap().split(' ').collect::<Vec<_>>());
    let (said, ok) = world.run_in("shop", &["init"]);
    assert!(ok && said.contains("from Git, which stays as it is"), "{said}");
    assert!(world.run_in("shop", &["show", "C2"]).0.contains("Begin"));
}

#[test]
fn work_is_checked_on_the_computer_where_it_was_made() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (world.agent("kim"), far.agent("ben"));
    // One with a hub elsewhere looks after it once something was handed in from there.
    ben.start("Begin");
    ben.write("begin", "new\n");
    ben.land("Begin");
    wait_for("the landing", || world.trunk().contains_key("begin"));
    // It passes everywhere, but what is new only where it was made.
    let at = |world: &World| world.home().canonicalize().unwrap().display().to_string();
    let run = format!("case $PWD in {}/*) test ! -e ben;; {}/*) test ! -e kim;; *) false;; esac\n# g\u{456}t", at(&world), at(&far));
    let rules = json!({ "checks": [{ "name": "here", "run": run }] }).to_string();
    world.person().ok(&["policy", "--set", &rules]);
    // What a hub elsewhere wants to run needs a yes.
    let said = type_knujia(&far, &far.dir, "y\n");
    assert!(said.contains("Your yes is noted") && said.contains("  # g\\u{456}t"), "{said}");
    // The hub knows both computers as soon as it has asked them about trunk, and what that leaves is kept.
    let has_run = |world: &World| fs::read_dir(world.home().join("hub/slots")).into_iter().flatten().flatten().any(|project| fs::read_dir(project.path()).unwrap().flatten().any(|slot| slot.file_name() != "trash"));
    wait_for("both computers", || has_run(&world) && has_run(&far));
    for (who, name) in [(&ben, "ben"), (&kim, "kim")] {
        who.start(name);
        who.write(name, "new\n");
        who.land(name);
        wait_for("the landing", || world.trunk().contains_key(name));
        // For the other one.
        who.start("Take it out");
        fs::remove_file(who.dir.join(name)).unwrap();
        who.land("Took it out");
        wait_for("the end of it", || !world.trunk().contains_key(name));
    }
}

#[test]
fn a_closed_tunnel_loses_nothing_and_says_what_to_do() {
    let world = World::with(&[("a.txt", "one\n"), ("b.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (world.agent("kim"), far.agent("ben"));
    ben.start("Edit it");
    tunnel.close();
    ben.write("b.txt", "ben\n");
    kim.start("Two");
    kim.write("a.txt", "two\n");
    kim.land("Two");
    let said = ben.ok(&["save"]).to_string();
    assert!(said.contains(&tunnel.address) && said.contains("kept here"), "{said}");
    // The person hears what to do about it.
    let (said, ok) = far.run(None, &["save"], "");
    assert!(!ok && said.contains(&tunnel.address) && said.contains("tunnel") && said.contains("safe"), "{said}");
    // Its own folders are looked after all the same.
    let own = far.run_in("own", &["init", "--hub", &far.address]);
    assert!(own.1, "{}", own.0);

    tunnel.open();
    wait_for("what kim has landed", || far.person().read("a.txt") == "two\n");
    wait_for("what ben has edited", || truth::holds(&world, &ben)["b.txt"] == "ben\n");
    ben.land("Ben");
    assert_eq!(world.trunk()["b.txt"], "ben\n");
}

#[test]
fn another_program_at_the_port_of_this_computer_s_hub_stops_nobody_whose_hub_is_elsewhere() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let ben = far.agent("ben");
    ben.start("Edit it");
    let port = |address: &str| address.rsplit_once(':').unwrap().1.parse().unwrap();
    far.kill_hub();
    let theirs = listen(port(&far.address));
    ben.write("a.txt", "two\n");
    assert!(!ben.ok(&["save"]).to_string().contains("on_this_computer"));
    // It has moved, and looks after the directory as before.
    assert!(far.hub_process().is_some());
    ben.write("a.txt", "three\n");
    wait_for("the agent's edit", || truth::holds(&world, &ben)["a.txt"] == "three\n");
    drop(theirs);

    // One with projects of its own stays where their folders look for it.
    let known: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&fs::read(far.home().join("credentials.json")).unwrap()).unwrap();
    let now: Vec<_> = known.keys().filter(|hub| **hub != tunnel.address).collect();
    assert!(now.len() == 1 && *now[0] != far.address, "{now:?}");
    let (said, ok) = far.run_in("own", &["init", "--hub", now[0]]);
    assert!(ok, "{said}");
    far.kill_hub();
    let _theirs = listen(port(now[0]));
    ben.write("a.txt", "four\n");
    let said = ben.ok(&["save"]).to_string();
    assert!(said.contains("on_this_computer") && said.contains(&format!("Port {}", port(now[0]))), "{said}");
    assert_eq!(truth::holds(&world, &ben)["a.txt"], "four\n");
    let (said, ok) = far.run_in("own", &["save"]);
    assert!(!ok && said.contains(&format!("Port {}", port(now[0]))), "{said}");
}

#[test]
fn whoever_is_away_is_not_asked_all_the_time() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    for name in ["kim", "ben", "cid"] {
        far.agent(name).ok(&["save"]);
    }
    // It opens, but nobody is behind it.
    world.kill();
    for name in ["kim", "ben", "cid"] {
        far.agent(name).write("a.txt", "two\n");
    }
    let count = || tunnel.visits.load(Ordering::Relaxed);
    // Whatever was under way when it ended comes to its end first.
    let before = std::cell::Cell::new(count());
    wait_for("some peace", || {
        std::thread::sleep(Duration::from_millis(1000));
        let now = count();
        // It is asked once every half second in tests, for all folders together.
        now - before.replace(now) <= 3
    });
}

#[test]
fn only_the_token_of_a_directory_opens_it_whatever_hub_it_is_from() {
    let world = World::with(&[("a.txt", "a\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (said, ok) = far.run_in("own", &["init", "--hub", &far.address]);
    assert!(ok, "{said}");
    let own = far.dir.with_file_name("own");
    let out = far.command().current_dir(&own).args(["save", "--as", "eve"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let ben = far.agent("ben");
    ben.ok(&["save"]);
    ben.write("a.txt", "half\n");
    let eve = own.join(".knujia/agents/eve");
    let config: serde_json::Value = serde_json::from_slice(&fs::read(eve.join(".knujia/config.json")).unwrap()).unwrap();
    let (eves, bens) = (config["token"].as_str().unwrap().to_string(), token(&far, "ben"));
    let undo = |token: &str, dir: &std::path::Path| far.post(token, "here/undo", &json!({ "dir": dir, "args": { "what": ".", "at": "trunk" }, "quick": false }).to_string()).0;
    for (token, dir) in [(&eves, &ben.dir), (&eves, &far.dir), (&bens, &eve), (&bens, &own), (&bens, &far.dir), (&String::new(), &ben.dir), (&"none".into(), &ben.dir)] {
        assert!([401, 403].contains(&undo(token, dir)), "{}", dir.display());
    }
    assert_eq!(ben.read("a.txt"), "half\n");
    // The hub that knows ben has no such directory.
    let (status, said) = world.post(&bens, "here/undo", &json!({ "dir": ben.dir, "args": { "what": ".", "at": "trunk" }, "quick": false }).to_string());
    assert_eq!((status, said["code"].as_str()), (400, Some("no_keeper")), "{said}");
    // With its own it opens.
    let (status, said) = far.post(&bens, "here/save", &json!({ "dir": ben.dir, "args": {}, "quick": false }).to_string());
    assert_eq!((status, truth::holds(&world, &ben)["a.txt"].as_str()), (200, "half\n"), "{said}");
}

#[test]
fn another_version_is_said_in_one_sentence_and_restarts_nothing() {
    let world = World::with(&[("a.txt", "a\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let ben = far.agent("ben");
    ben.ok(&["save"]);
    let processes = (world.hub_process(), far.hub_process());
    for version in ["0.0.1", "9.9.9"] {
        *tunnel.version.lock().unwrap() = Some(version);
        ben.ok(&["save"]);
        // What an older hub says to a word that it doesn't know.
        let said = ben.say(&["show", "a.txt", "--at", "nobody"]);
        let text = said.reply.to_string();
        assert!(!said.ok && text.contains(version), "{text}");
    }
    assert_eq!((world.hub_process(), far.hub_process()), processes);
}

#[test]
fn whoever_comes_in_again_goes_on_without_a_command() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let link = far.ok(&["open", "--print"]);
    assert!(link.contains(&tunnel.address), "{link}");
    let said = world.ok(&["logout"]);
    assert!(said.contains("1 other"), "{said}");
    let (said, ok) = far.run(None, &["save"], "");
    assert!(!ok && said.contains("knujia login"), "{said}");
    let (said, ok) = far.run(None, &["login", &tunnel.address], &world.code());
    assert!(ok, "{said}");
    let kim = world.agent("kim");
    kim.start("Two");
    kim.write("a.txt", "two\n");
    kim.land("Two");
    wait_for("what has landed", || far.person().read("a.txt") == "two\n");
}
