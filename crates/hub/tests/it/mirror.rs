//! A project comes from Git, and goes there.

use super::storm::Dice;
use super::server::{Running, request, soon};
use super::world::{Agent, World};
use knujia_hub::Caller;
use knujia_hub::rows::Change;
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Kim", "-c", "user.email=kim@example.org", "-c", "commit.gpgsign=false"];
    let out = Command::new("git").current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").args(who).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// How a program on this computer asks for the history of a folder that it can write into.
pub fn came(from: &Path) -> Value {
    let slip = "nobody else knows this one";
    std::fs::create_dir_all(from.join(".knujia")).unwrap();
    std::fs::write(from.join(".knujia/slip"), slip).unwrap();
    json!({ "from": from, "slip": slip })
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
    let said = kim.ok("import", came(from.path()));
    assert_eq!((&said["changes"], &said["newest"]), (&json!(3), &json!("Count to 3")));
    assert_eq!(world.trunk()["a.txt"], "3\n");
    assert!(kim.fails("import", came(from.path())).is("not_empty"));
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

/// The hub reads whatever its person may read. Whoever is somewhere else gets nothing of that.
#[test]
fn a_folder_opens_only_to_whoever_can_write_into_it() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    let right = came(from.path());
    let slip = from.path().join(".knujia/slip");
    let mut refused = |args: Value| assert!(kim.fails("import", args.clone()).is("elsewhere"), "{args}");
    refused(json!({ "from": from.path() }));
    refused(json!({ "from": from.path(), "slip": "test" }));
    refused(json!({ "from": from.path(), "slip": "nobody else knows this two" }));
    refused(json!({ "from": "/", "slip": right["slip"] }));
    refused(json!({ "from": ".", "slip": right["slip"] }));
    // Two words in a file lead to another repository.
    std::fs::rename(from.path().join(".git"), from.path().with_extension("git")).unwrap();
    std::fs::write(from.path().join(".git"), format!("gitdir: {}", from.path().with_extension("git").display())).unwrap();
    refused(right.clone());
    std::fs::remove_file(from.path().join(".git")).unwrap();
    std::fs::rename(from.path().with_extension("git"), from.path().join(".git")).unwrap();
    // A link to one that is somewhere else.
    std::fs::rename(&slip, from.path().join("there")).unwrap();
    std::os::unix::fs::symlink(from.path().join("there"), &slip).unwrap();
    refused(right);
    assert!(kim.fails("import", json!({})).is("bad_input"));
}

/// As from another computer.
#[test]
fn a_history_that_was_sent_says_what_its_person_did_on_which_day() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let others = ["-c", "user.name=kim", "-c", "user.email=eve@example.org", "commit", "--quiet", "--allow-empty", "-m", "Not hers", "--date=2020-03-01T23:30:00-0500"];
    git(from.path(), &others);
    git(from.path(), &["commit", "--quiet", "--allow-empty", "-m", "Hers", "--date=2020-03-01T23:30:00-0500"]);
    let hub = Running::new();
    let ann = hub.agent("ann");
    let mut packed = knujia_git::pack(from.path()).unwrap();
    let head = packed.head.clone();
    let send = |token: &str, at: u64, piece: Vec<u8>| {
        let body = knujia_core::wire::pack(&json!({ "head": head, "at": at }), &[(knujia_core::Hash::of(&piece), piece.into())]).unwrap();
        hub.send("POST", "/api/p/p/history", &format!("authorization: Bearer {token}\r\n"), &body)
    };
    assert_ne!(send(&ann, 0, b"x".to_vec()).status, 200, "she is no person");
    assert_eq!(send(&hub.person, 5, b"x".to_vec()).code().1, "bad_input");
    packed
        .each(300, |at, piece| {
            assert_eq!(send(&hub.person, at, piece).status, 200);
            Ok(())
        })
        .unwrap();
    let args = json!({ "head": packed.head, "shallow": packed.shallow, "addresses": ["kim@example.org"] });
    assert_eq!(hub.call(&hub.person, "import", args).reply()["changes"], 5);
    assert_eq!(send(&hub.person, 0, b"x".to_vec()).code().1, "not_empty");
    let all: Vec<_> = hub.project().read(|view| view.all::<Change>("WHERE id > 1 ORDER BY id", ())).unwrap();
    // Somebody else can call themselves the same.
    assert_eq!(all.iter().map(|c| c.person.as_deref()).collect::<Vec<_>>(), [Some("kim"), Some("kim"), Some("kim"), None, Some("kim")]);
    let first_of_march = 18_322;
    assert_eq!(all[4].day, Some(first_of_march), "where she was it was still that day");
    let has = || hub.server.hub.people.contributed("kim", Some("kim")).unwrap().0;
    soon("her day", || has().first().map(|(day, sum)| (*day, sum.changes)) == Some((first_of_march, 1)));
}

#[test]
fn whoever_waits_for_a_silent_mirror_keeps_nobody_from_their_turn() {
    let hub = Running::new();
    hub.agent("ann");
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut kim = Agent::new(&hub.project(), Caller { name: "kim".into(), owner: "kim".into(), person: true, ..Caller::default() });
    for text in ["secret", "nothing"] {
        kim.write("a.txt", text);
        kim.land(text);
    }
    hub.call(&hub.person, "policy", json!({ "set": { "mirror": { "remote": format!("git://{}/there.git", silent.local_addr().unwrap()) } } })).reply();
    let line = silent.accept().unwrap();
    // As many as the hub has turns, and some more.
    let body = json!({ "args": { "path": "a.txt", "for_good": true } }).to_string();
    let wait: Vec<_> = (0..30)
        .map(|n| {
            let mut stream = hub.connect();
            stream.write_all(&request("POST", "/api/p/p/forget", &format!("host: {}\r\nauthorization: Bearer {}\r\nx-knujia-call: f{n}\r\n", hub.at, hub.person), body.as_bytes())).unwrap();
            stream
        })
        .collect();
    assert_eq!(hub.call(&hub.person, "show", json!({})).status, 200);
    drop((line, silent, wait));
}

/// It can take ten minutes, and whoever wants to write has asked before it began.
#[test]
fn nobody_waits_until_a_history_has_come_in() {
    let world = World::new();
    let (says, hears) = std::sync::mpsc::channel();
    assert!(world.hub.is_due("test"));
    std::thread::scope(|scope| {
        let project = &world.project;
        scope.spawn(move || {
            project.write(|_| {
                project.memory.comes_in.store(true, Ordering::Relaxed);
                // Until the other one has its answer.
                hears.recv_timeout(Duration::from_secs(60)).unwrap();
                Ok(())
            })
        });
        world.wait_for("the history", || project.memory.comes_in.load(Ordering::Relaxed));
        assert!(project.write(|_| Ok(())).unwrap_err().is("comes_in"));
        assert!(!world.hub.is_due("test"), "the daily work of all others would wait for it");
        says.send(()).unwrap();
    });
}

#[test]
fn what_was_not_committed_goes_on_top_of_the_history() {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let world = World::new();
    let mut kim = world.person("kim");
    kim.write("a.txt", "3\nand more\n");
    kim.write("new.txt", "new\n");
    kim.ok("import", came(from.path()));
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
            kim.lost("1", "import", came(from.path()));
        } else {
            kim.ok("import", came(from.path()));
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
    kim.lost("1", "import", came(from.path()));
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
    kim.ok("import", came(from.path()));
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
    let said = kim.ok("import", came(from.path()));
    assert!(said["not_saved"].to_string().contains("clashes"), "{said}");
}

#[test]
fn a_secret_that_was_in_git_goes_on_like_any_file() {
    let from = tempfile::tempdir().unwrap();
    std::fs::write(from.path().join(".env"), "A=1\n").unwrap();
    repository(from.path());
    let world = World::new();
    world.person("kim").ok("import", came(from.path()));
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
    assert!(kim.call("import", came(world.home())).is_err());
    assert_eq!(world.project.read(|view| view.head()).unwrap().id.0, 1);
    // One whose files are damaged is found out while they come in.
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let name = git(from.path(), &["rev-parse", "HEAD~1:a.txt"]);
    let (dir, rest) = name.split_at(2);
    std::fs::remove_file(from.path().join(".git/objects").join(dir).join(rest)).unwrap();
    assert!(kim.call("import", came(from.path())).is_err());
    assert_eq!(world.project.read(|view| view.head()).unwrap().id.0, 1);
    assert!(!world.home().join("hub/git/test.past").exists());
}

#[test]
fn what_gets_too_large_when_it_is_unpacked_does_not_come_in() {
    let world = World::new();
    let mut kim = world.person("kim");
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    let mut dice = Dice(7);
    let mut film: Vec<u8> = (0..300_000).map(|_| dice.roll(256) as u8).collect();
    for name in ["film", "nearly-the-same"] {
        std::fs::write(from.path().join(name), &film).unwrap();
        film.push(0);
    }
    git(from.path(), &["add", "."]);
    git(from.path(), &["commit", "--quiet", "-m", "Films"]);
    git(from.path(), &["gc", "--quiet"]);
    *world.project.memory.left.lock() = Some(500_000);
    assert!(kim.call("import", came(from.path())).unwrap_err().is("no_room"));
    assert!(!world.home().join("hub/git/test.past").exists());
    *world.project.memory.left.lock() = Some(2_000_000);
    kim.ok("import", came(from.path()));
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
    kim.ok("import", came(from.path()));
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
