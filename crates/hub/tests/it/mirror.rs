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
fn repository(dir: &Path) {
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

#[test]
fn an_import_that_fails_leaves_nothing() {
    let world = World::new();
    let mut kim = world.person("kim");
    assert!(kim.call("import", json!({ "from": world.home() })).is_err());
    assert_eq!(world.project.read(|view| view.head()).unwrap().id.0, 1);
}

#[test]
fn what_lands_is_soon_where_the_person_wants_it() {
    let there = tempfile::tempdir().unwrap();
    git(there.path(), &["init", "--quiet", "--bare"]);
    let hub = Running::new();
    let ann = hub.agent("ann");
    let rules = hub.call(&hub.person, "policy", json!({ "set": { "mirror": { "remote": there.path() } } })).reply();
    assert_eq!(rules["policy"]["mirror"]["branch"], "main");
    assert_eq!(hub.call(&hub.person, "policy", json!({ "set": { "checks": 5 } })).code().1, "bad_policy");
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
