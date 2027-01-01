//! A `.env` in front of people and agents, and what is left of it for everybody else. All values are made up.

use crate::player::wait_for;
use crate::world::{Tunnel, World};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const ENV: &str = "# was hunter1\nKEY=hunter2\nPORT=hunter3\n";

fn with_env() -> World {
    World::with(&[(".gitignore", ".env*\n"), (".env", ENV), (".env.local", "MINE=hunter4\n"), ("a.txt", "a\n")])
}

/// Nothing that Knujia writes down for itself has a value in it: no database, no log, no message.
fn is_nowhere_in(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap().map(Result::unwrap) {
        if entry.file_type().unwrap().is_dir() {
            is_nowhere_in(&entry.path());
        } else if let Ok(data) = fs::read(entry.path()) {
            assert!(!data.windows(6).any(|part| part == b"hunter"), "{}", entry.path().display());
        }
    }
}

#[test]
fn an_env_is_in_every_directory_and_nowhere_in_the_hub() {
    let world = with_env();
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    kim.start("Payments");
    assert_eq!(kim.read(".env"), ENV);
    kim.write(".env", &ENV.replace("hunter2", "hunter5"));
    kim.write("a.txt", "b\n");
    let landed = kim.land("Another key")["landed"].as_str().unwrap().to_string();
    ben.start("Look");
    assert_eq!(ben.read(".env"), ENV.replace("hunter2", "hunter5"));
    for (words, expected) in [(&["show", ".env"][..], "KEY=sealed"), (&["show", &landed, "--path", ".env"], "KEY=sealed anew"), (&["show", "KEY"], ".env")] {
        let said = ben.ok(words).to_string();
        assert!(said.contains(expected) && !said.contains("hunter") && !said.contains("sealed:"), "{words:?}: {said}");
    }
    wait_for("the new key", || world.person().read(".env").contains("hunter5"));
    // The old one comes back, though nobody can read it on the way.
    ben.ok(&["undo", &landed, "--why", "The old key is still good."]);
    wait_for("the old key", || world.person().read(".env") == ENV);
    assert_eq!(world.person().read(".env.local"), "MINE=hunter4\n");
    is_nowhere_in(&world.home());
}

#[test]
fn a_directory_that_is_behind_goes_on_when_what_it_stands_on_was_taken_out_for_good() {
    let world = with_env();
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    ben.start("Look");
    ben.write(".env", &format!("{ENV}MINE=hunter7\n"));
    for n in 1..4 {
        kim.start("Another key");
        kim.write(".env", &format!("KEY=hunter{n}{n}\nPORT=hunter3\n"));
        kim.land("Another key");
    }
    world.ok(&["forget", ".env", "--for_good"]);
    ben.ok(&["save"]);
    // Its own file stays, with what trunk has next to it.
    let both = ben.read(".env");
    assert!(both.contains("MINE=hunter7") && both.contains("KEY=hunter33"), "{both}");
    ben.write(".env", "KEY=hunter33\nPORT=hunter3\nMINE=hunter7\n");
    // The hub hears of this edit only now, and asks all the same.
    assert!(ben.land("One more").to_string().contains("taken something out of .env for good"));
    assert!(ben.land("One more").to_string().contains("landed\":\"C6"));
    wait_for("it in the folder", || world.person().read(".env").contains("MINE=hunter7"));
    is_nowhere_in(&world.home());
}

#[test]
fn another_computer_has_the_env_as_soon_as_it_has_the_key() {
    let world = with_env();
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let ben = far.agent("ben");
    let said = ben.start("Look").to_string();
    assert!(said.contains(".env: ") && said.contains("doesn't have the project's key yet"), "{said}");
    assert!(!ben.dir.join(".env").exists() && !far.dir.join(".env").exists());
    // What it does without the key takes nothing away from anybody.
    ben.write("a.txt", "b\n");
    ben.land("Something else");
    wait_for("what landed", || world.person().read("a.txt") == "b\n");
    assert_eq!(world.person().read(".env"), ENV);

    let read = |path: &Path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
    let hub = read(&far.dir.join(".knujia/config.json"))["hub"].as_str().unwrap().to_string();
    let keys = read(&world.home().join("keys.json"));
    fs::write(far.home().join("keys.json"), json!({ hub: keys[&world.address] }).to_string()).unwrap();
    ben.ok(&["save"]);
    assert_eq!(ben.read(".env"), ENV);
    wait_for("it in the folder", || far.dir.join(".env").exists());
    assert_eq!(far.person().read(".env"), ENV);
    assert_eq!(fs::metadata(far.dir.join(".env")).unwrap().permissions().mode() & 0o777, 0o600);
    is_nowhere_in(&far.home());
}
