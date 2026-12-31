//! A project comes from Git, and goes there.

use super::server::{Running, soon};
use super::world::World;
use serde_json::json;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Kim", "-c", "user.email=kim@example.org", "-c", "commit.gpgsign=false"];
    let out = Command::new("git").current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").args(who).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// A repository with some history.
pub fn repository(dir: &Path) {
    git(dir, &["init", "--quiet", "--initial-branch=main"]);
    for n in 1..4 {
        std::fs::write(dir.join("a.txt"), format!("{n}\n")).unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", &format!("Count to {n}\n\nBecause.")]);
    }
}

#[test]
fn a_history_comes_in_whole_and_goes_out_the_same() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    let said = kim.ok("import", json!({ "from": from.path() }));
    assert_eq!((&said["changes"], &said["newest"]), (&json!(3), &json!("Count to 3")));
    assert_eq!(world.trunk()["a.txt"], "3\n");
    assert!(kim.fails("import", json!({ "from": from.path() })).is("not_empty"));
    assert!(world.home().join("hub/git/test.past").exists());

    let mut ann = world.agent("ann");
    ann.start("Go on");
    ann.write("a.txt", "4\n");
    ann.land("Count to 4");
    world.project.reflect().unwrap();
    let copy = world.home().join("hub/git/test.git");
    assert_eq!(git(&copy, &["rev-parse", "main~1"]), git(from.path(), &["rev-parse", "main"]));
    assert_eq!(git(&copy, &["show", "main:a.txt"]), "4");
}

#[test]
fn what_was_not_committed_goes_on_top_of_the_history() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    kim.write("a.txt", "3\nand more\n");
    kim.write("new.txt", "new\n");
    kim.ok("import", json!({ "from": from.path() }));
    assert_eq!(world.trunk()["a.txt"], "3\n");
    kim.ok("land", json!({ "summary": "As it was", "why": "Not committed yet." }));
    assert_eq!((&*world.trunk()["a.txt"], &*world.trunk()["new.txt"]), ("3\nand more\n", "new\n"));
}

/// The person's folder still has only what they have themselves, and mustn't get the rest as if it was new.
#[test]
fn what_a_person_deleted_stays_deleted_if_the_answer_to_the_import_gets_lost() {
    for lost in [false, true] {
        let from = tempfile::tempdir().unwrap();
        std::fs::write(from.path().join("gone.txt"), "1\n").unwrap();
        repository(from.path());
        let world = World::new();
        let mut kim = world.person("kim");
        kim.write("a.txt", "3\n");
        if lost {
            kim.lost("1", "import", json!({ "from": from.path() }));
        } else {
            kim.ok("import", json!({ "from": from.path() }));
        }
        kim.ok("keep", json!({}));
        assert!(!kim.files.contains_key("gone.txt"), "{lost}");
        kim.ok("land", json!({ "summary": "As it was", "why": "Not committed yet." }));
        assert_eq!(world.trunk().into_keys().collect::<Vec<_>>(), ["a.txt"], "{lost}");
    }
}

#[test]
fn what_lands_before_the_answer_to_an_import_is_heard_brings_nothing_back() {
    let from = tempfile::tempdir().unwrap();
    ["gone.txt", "same.txt"].iter().for_each(|path| std::fs::write(from.path().join(path), "1\n").unwrap());
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    kim.write("same.txt", "1\n");
    kim.lost("1", "import", json!({ "from": from.path() }));
    let mut ann = world.agent("ann");
    ann.start("More");
    ann.write("a.txt", "4\n");
    ann.write("same.txt", "2\n");
    ann.write("new.txt", "new\n");
    ann.land("More");
    kim.ok("keep", json!({}));
    // She had deleted a.txt too, but nobody knows whether she would have deleted this one.
    assert_eq!(kim.files.keys().collect::<Vec<_>>(), ["a.txt", "new.txt", "same.txt"]);
    assert_eq!(kim.read("same.txt"), "2\n");
}

/// It has never had any of the files, so none of them is deleted there.
#[test]
fn a_second_folder_with_a_file_in_it_empties_nothing() {
    let from = tempfile::tempdir().unwrap();
    ["other.txt", "same.txt"].iter().for_each(|path| std::fs::write(from.path().join(path), "1\n").unwrap());
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    kim.write("a.txt", "3\n");
    kim.write("same.txt", "1\n");
    kim.ok("import", json!({ "from": from.path() }));
    kim.ok("keep", json!({}));
    let mut there = kim.elsewhere();
    there.write("AGENTS.md", "Be kind.\n");
    for _ in 0..2 {
        there.ok("keep", json!({}));
        kim.ok("keep", json!({}));
    }
    assert_eq!(kim.files.keys().collect::<Vec<_>>(), ["AGENTS.md", "a.txt", "same.txt"]);
    assert_eq!(kim.files, there.files);
}

/// The hub takes no new ones, but these everybody has already.
#[test]
fn the_answer_to_an_import_says_what_it_could_not_take() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let mut kim = World::new().person("kim");
    kim.write("a.txt", "3\n");
    kim.write("A.txt", "3\n");
    let said = kim.ok("import", json!({ "from": from.path() }));
    assert!(said["not_saved"].to_string().contains("clashes"), "{said}");
}

#[test]
fn a_secret_that_was_in_git_goes_on_like_any_file() {
    let from = tempfile::tempdir().unwrap();
    std::fs::write(from.path().join(".env"), "A=1\n").unwrap();
    repository(from.path());
    let world = World::new();
    world.person("kim").ok("import", json!({ "from": from.path() }));
    let mut ann = world.agent("ann");
    ann.start("Change it");
    ann.write(".env", "A=2\n");
    ann.land("Changed");
    assert_eq!(world.trunk()[".env"], "A=2\n");
}

#[test]
fn an_import_that_fails_leaves_nothing() {
    let world = World::new();
    let mut kim = world.person("kim");
    assert!(kim.call("import", json!({ "from": world.home() })).is_err());
    assert_eq!(world.project.read(|view| view.head()).unwrap().id.0, 1);
    // One whose files are damaged is found out while they come in.
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let name = git(from.path(), &["rev-parse", "HEAD~1:a.txt"]);
    let (dir, rest) = name.split_at(2);
    std::fs::remove_file(from.path().join(".git/objects").join(dir).join(rest)).unwrap();
    assert!(kim.call("import", json!({ "from": from.path() })).is_err());
    assert_eq!(world.project.read(|view| view.head()).unwrap().id.0, 1);
    assert!(!world.home().join("hub/git/test.past").exists());
}

#[test]
fn what_lands_is_soon_where_the_person_wants_it() {
    let there = tempfile::tempdir().unwrap();
    git(there.path(), &["init", "--quiet", "--bare"]);
    let hub = Running::new();
    let ann = hub.agent("ann");
    let rules = hub.call(&hub.person, "policy", json!({ "set": { "mirror": { "remote": there.path() } } })).reply();
    assert_eq!(rules["policy"]["mirror"]["branch"], "main");
    assert_eq!(hub.call(&hub.person, "policy", json!({ "set": { "checks": 5 } })).code().1, "bad_input");
    let project = hub.project();
    let mut world = super::world::Agent::of(&project, "ann");
    world.write("a.txt", "1\n");
    world.land("The first");
    soon("the commit", || Command::new("git").current_dir(there.path()).args(["show", "main:a.txt"]).output().unwrap().stdout == b"1\n");
    assert_eq!(hub.call(&ann, "start", json!({ "what": "x" })).status, 200);
}

#[test]
fn a_lost_mirror_grows_back_with_the_names_that_went_out() {
    let world = World::new();
    let mut ann = world.agent("ann");
    let copy = world.home().join("hub/git/test.git");
    let mirror = |name: Option<&str>, there: &str| world.rules(json!({ "mirror": { "remote": world.home().join(there), "as": name } }));
    let mut land = |text: &str| {
        ann.start(text);
        ann.write("a.txt", text);
        ann.land(text);
    };
    land("one");
    mirror(Some("Pat <pat@example.org>"), "a");
    land("two");
    mirror(Some("Kim <kim@example.org>"), "a");
    // The rules change once more before anything lands.
    mirror(Some("Pat <pat@example.org>"), "a");
    mirror(Some("Kim <kim@example.org>"), "a");
    land("three");
    mirror(None, "a");
    land("four");
    // There is nothing at that address, so only the copy here gets them.
    let log = || {
        world.project.reflect().unwrap_err();
        git(&copy, &["log", "--reverse", "--format=%H %ae", "main"])
    };
    let before = log();
    let names: Vec<&str> = before.lines().map(|line| line.split_once(' ').unwrap().1).collect();
    assert_eq!(names, ["ann@agents.knujia.invalid", "pat@example.org", "kim@example.org", "ann@agents.knujia.invalid"]);
    std::fs::remove_dir_all(&copy).unwrap();
    mirror(None, "b");
    assert_eq!(log(), before);
}

#[test]
fn every_person_stays_in_what_goes_out_in_the_name_of_one() {
    let world = World::new();
    let (mut pat, mut kim) = (world.person("pat"), world.person("kim"));
    pat.ok("policy", json!({ "set": { "mirror": { "remote": world.home().join("nowhere"), "as": "Pat Doe <pat@example.org>" } } }));
    pat.write("a.txt", "1\n");
    pat.ok("land", json!({ "summary": "Pat's", "why": "-" }));
    kim.write("b.txt", "1\n");
    kim.ok("land", json!({ "summary": "Kim's", "why": "-" }));
    world.project.reflect().unwrap_err();
    let log = git(&world.home().join("hub/git/test.git"), &["log", "--reverse", "--format=%an: %(trailers:key=Co-authored-by,valueonly,separator=%x2C)", "main"]);
    assert_eq!(log, "Pat Doe: \nPat Doe: kim <kim@people.knujia.invalid>");
}

/// A project that has a repository somewhere else, and Kim's clone of it.
fn shared() -> (World, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let there = dir.path().join("there.git");
    git(dir.path(), &["init", "--quiet", "--bare", "--initial-branch=main", "there.git"]);
    let world = World::new();
    world.rules(json!({ "mirror": { "remote": there } }));
    let mut ann = world.agent("ann");
    ann.start("Begin");
    ann.write("a.txt", "1\n2\n3\n4\n5\n");
    ann.land("Begin");
    world.project.reflect().unwrap();
    git(dir.path(), &["clone", "--quiet", "there.git", "kim"]);
    (world, dir)
}

fn push(dir: &Path, text: &str, message: &str) -> String {
    let kim = dir.join("kim");
    std::fs::write(kim.join("a.txt"), text).unwrap();
    git(&kim, &["commit", "--quiet", "-am", message]);
    git(&kim, &["push", "--quiet"]);
    git(&kim, &["rev-parse", "HEAD"])
}

#[test]
fn what_people_push_lands_like_any_other_work() {
    let (world, dir) = shared();
    let _line = world.line();
    let there = dir.path().join("there.git");
    let first = push(dir.path(), "one\n2\n3\n4\n5\n", "Say one");
    world.project.reflect().unwrap();
    // Another one, before the first is through.
    let second = push(dir.path(), "one\ntwo\n3\n4\n5\n", "Say two");
    world.project.reflect().unwrap();
    for _ in 0..2 {
        world.settled();
        world.project.reflect().unwrap();
    }
    assert_eq!(world.trunk()["a.txt"], "one\ntwo\n3\n4\n5\n");
    // Nothing else was there meanwhile, so the commits stay what they are.
    assert_eq!(git(&there, &["rev-parse", "main", "main~1"]), format!("{second}\n{first}"));
    let mut ann = world.agent("ann");
    ann.start("Go on");
    ann.write("a.txt", "one\ntwo\n3\n4\nfive\n");
    ann.land("Say five");
    world.project.reflect().unwrap();
    assert_eq!(git(&there, &["rev-parse", "main~1"]), second);
}

#[test]
fn a_push_that_nobody_wants_does_not_come_again() {
    let (world, dir) = shared();
    let _line = world.line();
    let there = dir.path().join("there.git");
    let mut ann = world.agent("ann");
    ann.start("Say uno");
    ann.write("a.txt", "uno\n2\n3\n4\n5\n");
    ann.land("Say uno");
    world.settled();
    let commit = push(dir.path(), "one\n2\n3\n4\n5\n", "Say one");
    world.project.reflect().unwrap();
    world.settled();
    // It collides, and as long as that is somebody's task it waits.
    world.project.reflect().unwrap();
    assert_eq!(world.column("SELECT state FROM submissions ORDER BY id DESC LIMIT 1"), ["collided"]);
    let task = world.column("SELECT 'T' || max(id) FROM tasks").remove(0);
    world.person("kim").ok("task", json!({ "task": task, "state": "cancelled", "note": "uno is better" }));
    for _ in 0..3 {
        world.project.reflect().unwrap();
        world.settled();
    }
    assert_eq!(world.trunk()["a.txt"], "uno\n2\n3\n4\n5\n");
    assert_eq!(git(&there, &["show", "main:a.txt"]), "uno\n2\n3\n4\n5");
    git(&there, &["merge-base", "--is-ancestor", &commit, "main"]);
    let changes = world.count("SELECT count(*) FROM changes");
    world.project.reflect().unwrap();
    world.settled();
    assert_eq!(world.count("SELECT count(*) FROM changes"), changes);
}

/// It was dropped for good, and the next exchange took it back on the other side, too.
#[test]
fn a_push_that_somebody_takes_out_of_the_line_waits_for_somebody() {
    let (world, dir) = shared();
    let there = dir.path().join("there.git");
    let commit = push(dir.path(), "one\n2\n3\n4\n5\n", "Say one");
    world.project.reflect().unwrap();
    let mut ann = world.agent("ann");
    let said = ann.ok("undo", json!({ "what": "S2", "why": "not yet" }));
    assert_eq!(said["next"], "It is T2 now, for whoever takes it. If nobody wants it: task T2 --state cancelled takes it back in Git, too.");
    for _ in 0..2 {
        world.project.reflect().unwrap();
        assert_eq!(git(&there, &["rev-parse", "main"]), commit);
    }
    ann.ok("start", json!({ "what": "T2" }));
    assert_eq!(ann.read("a.txt"), "one\n2\n3\n4\n5\n");
    let _line = world.line();
    ann.land("Say one");
    world.settled();
    world.project.reflect().unwrap();
    assert_eq!(git(&there, &["show", "main:a.txt"]), "one\n2\n3\n4\n5");
    git(&there, &["merge-base", "--is-ancestor", &commit, "main"]);
}

#[test]
fn a_push_that_did_not_get_through_can_be_repaired_with_the_next() {
    let (world, dir) = shared();
    let _line = world.line();
    // Somebody here has the same name, but it is Git that they use now.
    world.person("Kim");
    let mut ann = world.agent("ann");
    ann.start("Say uno");
    ann.write("a.txt", "uno\n2\n3\n4\n5\n");
    ann.land("Say uno");
    world.settled();
    push(dir.path(), "one\n2\n3\n4\n5\n", "Say one");
    world.project.reflect().unwrap();
    world.settled();
    assert_eq!(world.column("SELECT state FROM tasks ORDER BY id DESC LIMIT 1"), ["open"]);
    let commit = push(dir.path(), "1\n2\n3\n4\nfive\n", "Say five, and one as it was");
    world.project.reflect().unwrap();
    world.settled();
    world.project.reflect().unwrap();
    assert_eq!(world.trunk()["a.txt"], "uno\n2\n3\n4\nfive\n");
    assert_eq!(world.column("SELECT state FROM tasks ORDER BY id DESC LIMIT 1"), ["cancelled"]);
    git(&dir.path().join("there.git"), &["merge-base", "--is-ancestor", &commit, "main"]);
}

#[test]
fn what_only_the_history_has_stays_readable_and_costs_no_room() {
    let from = tempfile::tempdir().unwrap();
    git(from.path(), &["init", "--quiet", "--initial-branch=main"]);
    // Films don't get smaller, and there are three of them, but only the last is in front of anybody.
    let mut seed = 7u64;
    let mut film = || (0..1_000_000).map(|_| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as u8 }).collect::<Vec<u8>>();
    let films = [film(), film(), film()];
    for (n, film) in films.iter().enumerate() {
        std::fs::write(from.path().join("film.mov"), film).unwrap();
        git(from.path(), &["add", "."]);
        git(from.path(), &["commit", "--quiet", "-m", &format!("Cut {n}")]);
    }
    let world = World::new();
    let mut kim = world.person("kim");
    kim.ok("import", json!({ "from": from.path() }));
    std::fs::remove_dir_all(from.path().join(".git")).unwrap();
    let read = |change: i64| {
        world.project.read(|view| {
            let tree = view.get_change(knujia_core::ids::ChangeId(change))?.tree;
            let file = knujia_core::objects::find(view, tree, "film.mov")?.unwrap();
            knujia_core::objects::Source::blob(view, file.hash)
        })
    };
    for (n, film) in films.iter().enumerate() {
        assert!(*read(n as i64 + 2).unwrap() == **film, "cut {n}");
    }
    let data = std::fs::metadata(world.home().join("hub/projects/test.db")).unwrap().len();
    assert!(data < 2_000_000, "{data}");
}
