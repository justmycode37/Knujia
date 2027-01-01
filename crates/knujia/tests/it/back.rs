//! A hub that has gone back in time, with real programs on both sides.

use crate::player::wait_for;
use crate::world::{Tunnel, World};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Puts a copy of these files there, and nothing else.
fn copy(from: &Path, to: &Path) {
    _ = fs::remove_dir_all(to);
    fs::create_dir_all(to).unwrap();
    for file in fs::read_dir(from).unwrap().map(|file| file.unwrap().path()) {
        fs::copy(&file, to.join(file.file_name().unwrap())).unwrap();
    }
}

fn is_in(dir: &Path, word: &str) -> bool {
    fs::read_dir(dir).into_iter().flatten().map(|file| file.unwrap().path()).any(|file| match file.is_dir() {
        true => is_in(&file, word),
        false => fs::read(&file).is_ok_and(|data| data.windows(word.len()).any(|part| part == word.as_bytes())),
    })
}

#[test]
fn what_was_taken_out_for_good_stays_out_when_the_hub_goes_back() {
    // It doesn't get smaller when it is packed.
    let word = "wq7Zk2Vn9Tb4Lx8RpY3sHd6JfC5mGa1EuQoWiKtBzXrNvMcPlDyShFgUjA0eIqOw";
    let world = World::with(&[("a.txt", "one\n")]);
    let (ben, hub, landed) = (world.agent("ben"), world.home().join("hub"), world.home().join("landed"));
    for text in [word, "nothing here\n"] {
        ben.start("The key");
        ben.write("key.txt", text);
        ben.land("The key");
    }
    world.kill();
    let old = world.home().join("old");
    copy(&hub.join("projects"), &old);
    world.serve("");
    assert!(is_in(&hub, word) && is_in(&landed, word));
    let said = world.ok(&["forget", "key.txt", "--for_good"]);
    assert!(said.contains("gone: one content of key.txt"), "{said}");
    ben.ok(&["save"]);
    assert!(!is_in(&hub, word) && !is_in(&landed, word));

    world.kill();
    copy(&old, &hub.join("projects"));
    assert!(is_in(&hub, word));
    world.serve("");
    ben.ok(&["save"]);
    assert!(!is_in(&hub, word) && !is_in(&landed, word));
    ben.start("Go on");
    ben.write("b.txt", "b\n");
    ben.land("Go on");
}

#[test]
fn a_hub_that_has_gone_back_gets_from_the_computer_what_it_has_forgotten() {
    let world = World::with(&[("a.txt", "one\n"), ("b.txt", "one\n")]);
    let land = |session: &str, file: &str, text: &str| {
        let (said, ok) = world.tool(session, "start", json!({ "what": format!("Change {file}") }));
        assert!(ok, "{said}");
        let name = said.split_once("you: ").unwrap().1.split_whitespace().next().unwrap().to_string();
        fs::write(world.desk(&name).join(file), text).unwrap();
        let (said, ok) = world.tool(session, "land", json!({ "summary": format!("{file} has {}", &text[..3]), "why": "Because." }));
        assert!(ok && said.contains("landed"), "{said}");
        name
    };
    let follows = |file: &str, text: &str| wait_for(file, || fs::read_to_string(world.dir.join(file)).is_ok_and(|now| now == text));
    land("s1", "a.txt", "two\n");
    follows("a.txt", "two\n");
    world.kill();
    let (projects, old) = (world.home().join("hub/projects"), world.home().join("old"));
    copy(&projects, &old);
    world.serve("");
    let name = land("s1", "a.txt", "three\n");
    // Too much for a receipt, so the computer has to find it in its directories.
    let much = "two\n".repeat(2_200_000);
    land("s2", "b.txt", &much);
    follows("a.txt", "three\n");
    follows("b.txt", &much);
    let trunk = || (world.ok(&["show", "C4"]) + &world.ok(&["show", "C5"])).lines().map(|line| line.split_once(" ago: ").map_or(line, |(_, rest)| rest).to_string()).collect::<Vec<_>>();
    let before = trunk();
    world.kill();
    copy(&old, &projects);
    // Nobody has saved this, and no hub was there to hear of it.
    fs::write(world.desk(&name).join("new.txt"), "new\n").unwrap();
    world.serve("");
    let (said, ok) = world.tool("s1", "land", json!({ "summary": "Something new", "why": "Because." }));
    assert!(ok && said.contains("landed: C6"), "{said}");
    follows("new.txt", "new\n");
    assert_eq!(fs::read_to_string(world.dir.join("a.txt")).unwrap(), "three\n");
    assert!(fs::read_to_string(world.dir.join("b.txt")).unwrap() == much);
    assert_eq!(trunk(), before);
}

/// Another computer doesn't have the key of the project, and its person hasn't said yes to what runs by itself.
#[test]
fn a_hub_that_has_gone_back_hears_of_nothing_that_nobody_has_deleted() {
    let world = World::with(&[("a.txt", "one\n"), ("dark.txt", "one\n"), ("gone.txt", "one\n")]);
    let (kim, tunnel) = (world.agent("kim"), Tunnel::to(&world));
    let others = [(".claude/settings.json", "{}\n"), (".env", "KEY=hunter2\n"), ("dark.txt", "one\n")];
    kim.start("Settings");
    others.iter().for_each(|(path, text)| kim.write(path, text));
    kim.land("Settings");
    let far = world.elsewhere(&tunnel);
    let ben = far.agent("ben");
    ben.start("One");
    assert!(!ben.dir.join(".claude").exists() && !ben.dir.join(".env").exists());
    let (projects, old) = (world.home().join("hub/projects"), world.home().join("old"));
    world.kill();
    copy(&projects, &old);
    world.serve("");
    ben.write("one.txt", "one\n");
    ben.land("One");
    ben.write("more.txt", "more\n");
    ben.ok(&["save"]);
    let may = |mode| fs::set_permissions(ben.dir.join("dark.txt"), fs::Permissions::from_mode(mode)).unwrap();
    may(0);
    fs::remove_file(ben.dir.join("gone.txt")).unwrap();
    world.kill();
    copy(&old, &projects);
    world.serve("");
    ben.start("More");
    ben.land("More");
    may(0o644);
    ben.start("And on");
    ben.write("a.txt", "two\n");
    ben.land("And on");
    kim.start("Look");
    for (path, text) in others.into_iter().chain([("a.txt", "two\n"), ("one.txt", "one\n"), ("more.txt", "more\n")]) {
        assert_eq!(kim.read(path), text, "{path}");
    }
    assert!(!kim.dir.join("gone.txt").exists());
}
