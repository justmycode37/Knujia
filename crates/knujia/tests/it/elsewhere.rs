//! A computer that isn't the hub's: a home of its own, and a tunnel to the hub that opens and closes.

use crate::player::{is_alive, wait_for};
use crate::truth;
use crate::world::{Tunnel, World};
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
    let said = ben.say(&["save"]);
    let text = said.reply.to_string();
    assert!(!said.ok && text.contains(&tunnel.address) && text.contains("tunnel") && text.contains("safe"), "{text}");
    // Its own folders are looked after all the same.
    let own = far.run_in("own", &["init"]);
    assert!(own.1, "{}", own.0);

    tunnel.open();
    wait_for("what kim has landed", || far.person().read("a.txt") == "two\n");
    wait_for("what ben has edited", || truth::holds(&world, &ben)["b.txt"] == "ben\n");
    ben.land("Ben");
    assert_eq!(world.trunk()["b.txt"], "ben\n");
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
    let (said, ok) = far.run_in("own", &["init"]);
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
