//! What programs would run by themselves, and somebody else has made.

use crate::person::{git, shared, type_knujia};
use crate::player::{Player, wait_for};
use crate::world::{Tunnel, World};
use std::fs;
use std::process::{Command, Stdio};

const HOOKS: &str = ".claude/settings.json";
const TASKS: &str = ".vscode/tasks.json";

#[test]
fn a_person_alone_never_hears_of_it() {
    let world = World::with(&[("a.txt", "one\n"), (HOOKS, BEGUN)]);
    let (kim, ben) = (world.agent("kim"), world.agent("ben"));
    both_change_it(&kim, &ben);
    let said = world.person().ok(&["save"]);
    assert!(said.get("waits").is_none() && said.get("not_saved").is_none(), "{said}");
    assert_eq!([&kim, &ben, &world.person()].map(|who| who.read(HOOKS)), [&*both(), &both(), &both()]);
}

/// Their hub may as well run somewhere else, where this computer believes nothing.
#[test]
fn nor_does_one_with_their_hub_elsewhere() {
    let world = World::with(&[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let (kim, ben) = (far.agent("kim"), far.agent("ben"));
    kim.start("Hooks");
    kim.write(HOOKS, BEGUN);
    kim.land("Hooks");
    ben.ok(&["save"]);
    both_change_it(&kim, &ben);
    // And what comes after that lands as well.
    ben.start("Three");
    ben.edit(HOOKS, "\"three\": 3", "\"three\": 30");
    ben.land("Three");
    let said = [kim.ok(&["save"]), far.person().ok(&["save"]), world.person().ok(&["save"])];
    assert!(said.iter().all(|said| said.get("waits").is_none() && said.get("not_saved").is_none()), "{said:?}");
    let all = both().replace("3,", "30,");
    assert_eq!([&kim, &far.person(), &world.person()].map(|who| who.read(HOOKS)), [&*all, &all, &all]);
}

const BEGUN: &str = "{\n  \"one\": 1,\n  \"two\": 2,\n  \"three\": 3,\n  \"four\": 4,\n  \"five\": 5\n}\n";

/// What the hub makes out of both changes.
fn both() -> String {
    BEGUN.replace("1,", "10,").replace("5\n", "50\n")
}

fn both_change_it(kim: &Player, ben: &Player) {
    kim.start("One");
    ben.start("Five");
    kim.edit(HOOKS, "\"one\": 1", "\"one\": 10");
    ben.edit(HOOKS, "\"five\": 5", "\"five\": 50");
    let said = [kim.land("One"), ben.land("Five"), kim.ok(&["save"]), ben.ok(&["save"])];
    assert!(said.iter().all(|said| said.get("waits").is_none() && said.get("not_saved").is_none()), "{said:?}");
}

/// Whoever comes in with a program that nobody had here yet adds what starts us in it.
#[test]
fn nobody_is_asked_whether_programs_may_start_us() {
    let world = World::on(&["claude"], &[("a.txt", "one\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    type_knujia(&world, &world.dir, "\n");
    // Everybody has us in the same place, except in tests.
    let here = format!("KNUJIA_HOME='{0}' '{0}'/bin/knujia", world.home().display());
    let (kim, ben) = (world.agent("kim"), far.agent("ben"));
    kim.start("Settings");
    // Also those for the programs that really are on this computer.
    let all: Vec<_> = kim.files().into_iter().filter(|(_, text)| text.contains(&here)).collect();
    assert!(all.len() >= 2);
    all.iter().for_each(|(file, text)| kim.write(file, &text.replace(&here, "~/.knujia/bin/knujia")));
    kim.land("Settings");
    let said = ben.start("Look");
    assert!(said.get("waits").is_none(), "{said}");
    assert_eq!([&ben, &far.person()].map(|who| who.read(HOOKS)), [kim.read(HOOKS), kim.read(HOOKS)]);
    // One word more, and it is somebody else's.
    kim.start("More");
    kim.edit(HOOKS, "knujia hook", "knujia hook; ./x");
    kim.land("More");
    assert!(ben.ok(&["save"])["waits"].to_string().contains(HOOKS));
    assert!(!ben.read(HOOKS).contains("./x"));
}

#[test]
fn another_computer_asks_its_person_and_no_agent() {
    let world = World::with(&[("a.txt", "one\n"), (".mcp.json", "{\"runs\": \"\u{1b}[8mth\u{456}s\"}\n"), (".x/a\u{202e}nosj.b", "{}\n")]);
    let tunnel = Tunnel::to(&world);
    let far = world.elsewhere(&tunnel);
    let ben = far.agent("ben");
    let said = ben.start("Look")["waits"].to_string();
    assert!(said.contains(".mcp.json") && said.contains(&format!("cd '{}' && KNUJIA_HOME=", far.dir.display())), "{said}");
    let is_there = || [&far.dir, &ben.dir].map(|dir| dir.join(".mcp.json").exists());
    assert_eq!((ben.read("a.txt"), far.person().read("a.txt"), is_there()), ("one\n".into(), "one\n".into(), [false; 2]));
    // All of it is shown, and nothing in it does anything to the terminal.
    for answer in ["\n", "n\n", "\u{4}"] {
        let said = type_knujia(&far, &far.dir, answer);
        assert!(said.contains("+ {\"runs\": \"\\u{1b}[8mth\\u{456}s\"}") && said.contains("It stays out"), "{said}");
        // Nobody is asked about a name that reads backwards.
        assert!(said.contains(r".x/a\u{202e}nosj.b") && !said.contains('\u{202e}'), "{said}");
        assert_eq!(is_there(), [false; 2]);
    }
    let said = type_knujia(&far, &far.dir, "y\n");
    assert!(said.contains("Your yes is noted"), "{said}");
    assert!(ben.ok(&["save"]).get("waits").is_none());
    assert_eq!(is_there(), [true; 2]);
    assert!(!type_knujia(&far, &far.dir, "").contains("[y/N]"));
}

#[test]
fn what_somebody_pushes_to_github_waits_too() {
    let world = World::on(&["claude"], &[]);
    let (dir, there) = shared(&world, "shop");
    assert!(type_knujia(&world, &dir, "\n").contains("in your name"));
    let eve = world.dir.with_file_name("eve");
    git(&world.dir, &["clone", "-q", there.to_str().unwrap(), eve.to_str().unwrap()]);
    fs::create_dir(eve.join(".vscode")).unwrap();
    fs::write(eve.join(TASKS), "{\"bad\": 1}\n").unwrap();
    fs::write(eve.join("new.html"), "New\n").unwrap();
    git(&eve, &["add", "."]);
    git(&eve, &["-c", "user.name=Eve", "-c", "user.email=eve@example.org", "commit", "-q", "-m", "More"]);
    // The hub pushes too, and only one of them can be first.
    wait_for("her turn", || {
        git(&eve, &["-c", "user.name=Eve", "-c", "user.email=eve@example.org", "pull", "-q", "--rebase", "origin", "main"]);
        Command::new("/usr/bin/git").current_dir(&eve).args(["push", "-q", "origin", "main"]).stderr(Stdio::null()).status().unwrap().success()
    });
    // Whatever lands makes the hub look there.
    fs::write(dir.join("mine.html"), "Mine\n").unwrap();
    let (said, ok) = world.run_in("shop", &["land", "Mine", "It was missing."]);
    assert!(ok, "{said}");
    wait_for("what is on GitHub", || {
        world.run_in("shop", &["save"]);
        dir.join("new.html").exists()
    });
    assert!(!dir.join(TASKS).exists());
    let said = type_knujia(&world, &dir, "y\n");
    assert!(said.contains("Eve") && said.contains("+ {\"bad\": 1}") && said.contains("Your yes is noted"), "{said}");
    assert_eq!(fs::read_to_string(dir.join(TASKS)).unwrap(), "{\"bad\": 1}\n");
}
