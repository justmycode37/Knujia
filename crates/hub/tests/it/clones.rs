//! `git clone` of a public project.

use super::mirror::{came, git, repository};
use super::server::{Answer, Running, receive, request, soon};
use super::world::Agent;
use knujia_core::objects::Kind;
use knujia_core::sealed::Keys;
use serde_json::json;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Project "p" of kim, which came from Git and has something sealed, and an agent in it.
fn project(hub: &Running) -> Agent {
    let from = tempfile::tempdir().unwrap();
    repository(from.path());
    hub.agent("ann");
    assert_eq!(hub.call(&hub.person, "import", came(from.path())).reply()["changes"], 3);
    let mut ann = Agent::new(&hub.project(), knujia_hub::Caller { name: "ann".into(), owner: "kim".into(), ..Default::default() });
    let sealed = Keys::new(&[[1; 32]]).seal(true, b"PORT=1\n# public: PORT=1\nKEY=hunter2\n", b"").unwrap();
    ann.ok("start", json!({ "what": "One" }));
    ann.files.insert("app/.env".into(), (Kind::Sealed, sealed.into()));
    ann.write("before.txt", "nobody knows this\n");
    ann.land("Before anybody could see it");
    ann.remove("before.txt");
    ann.land("Gone again");
    ann
}

fn open(hub: &Running, is_open: bool) {
    let people = &hub.server.hub.people;
    let head = hub.project().read(|view| view.head()).unwrap().id;
    people.set_public(&people.find("kim/p", Some("kim")).unwrap(), is_open.then_some(head)).unwrap();
}

fn everything(repo: &Path) -> String {
    let out = Command::new("git").arg("-C").arg(repo).args(["cat-file", "--batch-all-objects", "--batch"]).output().unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_public_project_can_be_cloned_from_the_moment_it_was() {
    let hub = Running::new();
    let mut ann = project(&hub);
    open(&hub, true);
    let dir = tempfile::tempdir().unwrap();
    let from = format!("http://{}/kim/p", hub.at);
    let ways: [(&str, &str, &[&str]); 4] = [("new", "", &[]), ("dot", ".git", &[]), ("old", "", &["-c", "protocol.version=0"]), ("short", "/", &["--depth", "1"])];
    for (name, end, how) in ways {
        git(dir.path(), &[&["clone", "-q"], how, &[&format!("{from}{end}"), name]].concat());
    }
    ann.write("a.txt", "4\n");
    ann.ok("start", json!({ "what": "Two" }));
    ann.land("Count to 4");
    ann.write("app/.env.example", "KEY=ask kim\n");
    ann.land("Say whom to ask");
    for (name, ..) in ways {
        let copy = dir.path().join(name);
        assert_eq!(std::fs::read_to_string(copy.join("a.txt")).unwrap(), "3\n");
        assert_eq!(std::fs::read_to_string(copy.join("app/.env.example")).unwrap(), "PORT=1\n# public: PORT=1\nKEY=\n");
        git(&copy, &["pull", "-q"]);
        assert_eq!(git(&copy, &["log", "--format=%s by %an"]), "Say whom to ask by ann\nCount to 4 by ann\nThe project as it was when it became public by kim", "{name}");
        assert_eq!(std::fs::read_to_string(copy.join("app/.env.example")).unwrap(), "KEY=ask kim\n");
        assert_eq!(git(&copy, &["status", "--short"]) + &git(&copy, &["fsck"]), "");
        assert!(!copy.join("app/.env").exists());
        // What isn't there can't get out.
        for repo in [copy, hub.server.hub.project("p").unwrap().open_to_all()] {
            let all = everything(&repo);
            assert!(all.contains("Count to 4") && !["Count to 3", "example.org", "sealed:", "nobody knows this", "Gone again"].iter().any(|secret| all.contains(secret)), "{all}");
        }
    }
    ann.write("a.txt", "5\n");
    ann.start("Three");
    ann.land("Count to 5");
    // There are four by now, and whoever asks for three gets them all.
    for (ends, how) in [(true, "--depth=1"), (true, "--depth=2"), (false, "--depth=3"), (false, "--unshallow")] {
        let copy = dir.path().join(format!("with{how}"));
        git(dir.path(), &["clone", "-q", if how == "--unshallow" { "--depth=1" } else { how }, &from, copy.to_str().unwrap()]);
        if how == "--unshallow" {
            git(&copy, &["fetch", "-q", how]);
        }
        assert_eq!((copy.join(".git/shallow").exists(), git(&copy, &["fsck"])), (ends, String::new()), "{how}");
        assert_eq!(git(&copy, &["rev-list", "--count", "HEAD"]), match how { "--depth=1" => "1", "--depth=2" => "2", _ => "4" }, "{how}");
    }
    for name in ["new", "old"] {
        let copy = dir.path().join(name);
        // Git packs a question that is as long as this.
        (0..40).for_each(|n| _ = git(&copy, &["commit", "-q", "--allow-empty", "-m", &format!("Mine, {n}")]));
        git(&copy, &["fetch", "-q"]);
        assert_eq!(git(&copy, &["log", "-1", "--format=%s", "origin/HEAD"]), "Count to 5");
    }
    let push = Command::new("git").current_dir(dir.path().join("new")).args(["push", "-q", "origin", "HEAD:refs/heads/mine"]).output().unwrap();
    assert!(!push.status.success() && String::from_utf8_lossy(&push.stderr).contains("403"));
}

#[test]
fn what_is_forgotten_is_in_no_clone_from_then_on() {
    let hub = Running::new();
    let mut ann = project(&hub);
    open(&hub, true);
    for (what, text) in [("Leak", "hunter3\n"), ("Without it", "nothing\n")] {
        ann.ok("start", json!({ "what": what }));
        ann.write("key.txt", text);
        ann.land(what);
    }
    let dir = tempfile::tempdir().unwrap();
    let clone = |name: &str| {
        git(dir.path(), &["clone", "-q", &format!("http://{}/kim/p", hub.at), name]);
        everything(&dir.path().join(name)).contains("hunter3")
    };
    assert!(clone("before"));
    // Somebody is cloning, so what is on the disk goes with the next housekeeping. Nobody gets it even so.
    let place = hub.project().open_to_all();
    let turn = hub.project().clones.turn.clone().try_acquire_owned().unwrap();
    assert!(hub.call(&hub.person, "forget", json!({ "path": "key.txt", "for_good": true })).reply()["gone"].is_string());
    assert!(place.exists());
    drop(turn);
    assert!(!clone("after"));
    hub.project().care(&|| false).unwrap();
    assert!(!place.exists());
    assert!(!clone("later"));
}

#[test]
fn a_clone_says_nothing_about_what_was_before_either() {
    let hub = Running::new();
    project(&hub);
    open(&hub, true);
    let last = hub.project().read(|view| view.head()).unwrap().id;
    hub.call(&hub.person, "undo", json!({ "what": last, "why": "It was needed by nobody else." })).reply();
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["clone", "-q", &format!("http://{}/kim/p", hub.at), "p"]);
    let copy = dir.path().join("p");
    assert_eq!(git(&copy, &["log", "--format=%s by %an, %at", "--max-count=1", "--skip=1"]), "The project as it was when it became public by kim, 0");
    assert_eq!(git(&copy, &["log", "-1", "--format=%s by %an"]), "Takes back an earlier change by kim");
    let all = everything(&copy);
    assert!(!all.contains("Gone again") && !all.contains("nobody else"), "{all}");
}

fn asks(hub: &Running, project: &str) -> [Answer; 4] {
    let post = |what: &str| hub.send("POST", &format!("/{project}/{what}"), "", b"0000");
    let get = |what: &str| hub.send("GET", &format!("/{project}/info/refs?service={what}"), "git-protocol: version=2\r\n", b"");
    [get("git-upload-pack"), get("git-receive-pack"), post("git-upload-pack"), post("git-receive-pack")]
}

#[test]
fn a_project_that_is_not_public_looks_like_none() {
    let hub = Running::new();
    project(&hub);
    let is_like_none = || {
        for end in ["", ".git"] {
            for (ours, none) in asks(&hub, &format!("kim/p{end}")).into_iter().zip(asks(&hub, &format!("kim/x{end}"))) {
                let [with, without] = [ours.headers, none.headers].map(|headers| headers.lines().filter(|line| !line.starts_with("date:")).map(String::from).collect::<Vec<_>>());
                assert_eq!((ours.status, with), (404, without));
                assert_eq!(String::from_utf8(ours.body).unwrap().replace("kim/p", "kim/x"), String::from_utf8(none.body).unwrap());
            }
        }
    };
    is_like_none();
    open(&hub, true);
    assert_eq!(asks(&hub, "kim/p").map(|answer| answer.status), [200, 403, 200, 403]);
    open(&hub, false);
    is_like_none();
    let place = hub.project().open_to_all();
    assert!(place.exists());
    hub.project().care(&|| false).unwrap();
    assert!(!place.exists());
}

/// A question of the new version, without what it says about who asks.
fn question(lines: &[&str]) -> Vec<u8> {
    let line = |text: &&str| format!("{:04x}{text}\n", text.len() + 5);
    let (first, rest) = lines.split_at(1);
    format!("{}0001{}0000", line(&first[0]), rest.iter().map(line).collect::<String>()).into_bytes()
}

const NEW: &str = "git-protocol: version=2\r\n";

#[test]
fn whoever_asked_while_it_was_public_gets_nothing_that_has_landed_since() {
    let hub = Running::new();
    let mut ann = project(&hub);
    open(&hub, true);
    let project = hub.project();
    let asks = |also: &str| request("POST", "/kim/p/git-upload-pack", &format!("host: {}\r\n{NEW}{also}", hub.at), &question(&["command=ls-refs"]));
    let [mut waits, mut slow] = [hub.connect(), hub.connect()];
    // One has said what it wants, and waits for its turn.
    let turn = project.clones.turn.clone().try_acquire_owned().unwrap();
    waits.write_all(&asks("")).unwrap();
    soon("it waits", || Arc::strong_count(&project.clones.turn) > 2);
    // Of the other one nothing has come but the beginning. It is in once the hub wants to hear the rest.
    let asked = asks("expect: 100-continue\r\n");
    let (begin, rest) = asked.split_at(asked.len() - 5);
    slow.write_all(begin).unwrap();
    let mut go_on = [0; 25];
    slow.read_exact(&mut go_on).unwrap();
    assert_eq!(&go_on, b"HTTP/1.1 100 Continue\r\n\r\n");
    open(&hub, false);
    ann.ok("start", json!({ "what": "Two" }));
    ann.write("new.txt", "for us only\n");
    ann.land("Only for us");
    drop(turn);
    slow.write_all(rest).unwrap();
    for stream in [waits, slow] {
        let answer = receive(&mut BufReader::new(stream)).unwrap();
        assert_eq!(answer.status, 404, "{}", String::from_utf8_lossy(&answer.body));
    }
    let place = project.dir.join("open");
    assert!(!place.exists() || !everything(&project.open_to_all()).contains("Only for us"));
}

#[test]
fn many_who_clone_at_once_get_the_same_files() {
    let hub = Running::new();
    project(&hub);
    open(&hub, true);
    let dir = tempfile::tempdir().unwrap();
    std::thread::scope(|s| {
        for n in 0..12 {
            let (hub, dir) = (&hub, dir.path());
            s.spawn(move || git(dir, &["-c", "protocol.version=2", "clone", "-q", &format!("http://{}/kim/p", hub.at), &n.to_string()]));
        }
    });
    let repo = hub.project().open_to_all();
    let answers = std::fs::read_dir(repo.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path()).find(|path| *path != repo).unwrap();
    assert_eq!(std::fs::read_dir(answers).unwrap().count(), 3, "what a Git can do here, what there is, and all of it");
}

#[test]
fn many_questions_do_not_fill_the_disk() {
    let hub = Running::new();
    project(&hub);
    open(&hub, true);
    let tip = git(Path::new("/"), &["ls-remote", &format!("http://{}/kim/p", hub.at), "HEAD"])[..40].to_string();
    let want = format!("want {tip}");
    let ask = |rest: &[&str]| {
        let answer = hub.send("POST", "/kim/p/git-upload-pack", NEW, &question(&[&["command=fetch", &*want], rest, &["done"]].concat()));
        assert!(answer.status == 200 && answer.body.windows(4).any(|part| part == b"PACK"), "{}", String::from_utf8_lossy(&answer.body));
    };
    ask(&["deepen 1"]);
    let turn = hub.project().clones.turn.clone().try_acquire_owned().unwrap();
    // It has one commit, so each of these asks the same, and nobody has to work for it.
    (1..60).chain([i32::MAX]).for_each(|depth| ask(&[&format!("deepen {depth}")]));
    drop(turn);
    for some in 0..32 {
        let words = ["thin-pack", "no-progress", "include-tag", "ofs-delta", "deepen 1"];
        ask(&words.iter().enumerate().filter(|(n, _)| some >> n & 1 == 1).map(|(_, word)| *word).collect::<Vec<_>>());
    }
    let repo = hub.project().open_to_all();
    let size = |dir: &Path| std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().metadata().unwrap().len()).sum::<u64>();
    let answers = std::fs::read_dir(repo.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path()).find(|path| *path != repo).unwrap();
    assert!(size(&answers) <= 3 * size(&repo.join("objects/pack")) + (10 << 10));
}

#[test]
fn whoever_asks_for_nonsense_gets_an_answer_and_nobody_waits_for_them() {
    let hub = Running::new();
    project(&hub);
    open(&hub, true);
    let tip = git(Path::new("/"), &["ls-remote", &format!("http://{}/kim/p", hub.at), "HEAD"])[..40].to_string();
    let line = |text: &str| format!("{:04x}{text}", text.len() + 4);
    let nobody = "1".repeat(40);
    let zeros = miniz_oxide::deflate::compress_to_vec(&vec![b'0'; 50 << 20], 6);
    let bomb = [&b"\x1f\x8b\x08\0\0\0\0\0\0\0"[..], &zeros].concat();
    let many = (0..20_000).map(|n| line(&format!("have {n:040x}\n"))).collect::<String>();
    let new = |rest: &str| format!("{}0001{rest}0000", line("command=fetch")).into_bytes();
    let questions: Vec<(&str, Vec<u8>)> = vec![
        ("", vec![]),
        ("", b"0000".to_vec()),
        ("", b"zzzz".to_vec()),
        ("", b"ffffwant".to_vec()),
        ("", b"0004".repeat(1000)),
        ("", b"0000".repeat(100_000)),
        ("", vec![0xff; 100_000]),
        ("", new("")),
        ("", new(&line(&format!("want {nobody}\n")))),
        ("", new(&line("want ä\n"))),
        ("", new(&line("deepen -1\n"))),
        ("", new(&(line(&format!("want {tip}\n")) + &line("deepen 0\n")))),
        ("", new(&(line(&format!("want {tip}\n")) + &line("deepen 2147483648\n")))),
        ("", new(&line("deepen-since 1\n"))),
        ("", format!("{}0001{}0000", line("command=ls-refs"), line("peel 1")).into_bytes()),
        ("", new(&line("filter blob:none\n"))),
        ("", new(&(line(&format!("want {nobody}")) + &many))),
        ("", format!("{}0001{}0000", line("command=object-info"), line("size")).into_bytes()),
        ("content-encoding: gzip\r\n", bomb),
        ("content-encoding: gzip\r\n", b"\x1f\x8b\x08\xff\0\0\0\0\0\0\xff\xff".to_vec()),
        ("content-encoding: gzip\r\n", vec![]),
    ];
    // None of them costs the hub anything.
    let _turn = hub.project().clones.turn.clone().try_acquire_owned().unwrap();
    let begun = Instant::now();
    for (headers, body) in &questions {
        for version in ["", "git-protocol: version=2\r\n"] {
            let answer = hub.send("POST", "/kim/p/git-upload-pack", &format!("{headers}{version}"), body);
            let said = String::from_utf8_lossy(&answer.body);
            assert!(answer.status == 200 && said[4..].starts_with("ERR "), "{} {said} to {:?}", answer.status, String::from_utf8_lossy(&body[..body.len().min(200)]));
        }
    }
    assert_eq!(hub.send("POST", "/kim/p/git-upload-pack", "", &vec![b'0'; 2 << 20]).status, 413);
    assert_eq!(hub.send("GET", "/kim/p/info/refs?service=git-anything", "", b"").status, 403);
    assert!(begun.elapsed() < Duration::from_secs(60));
    assert_eq!(hub.send("GET", "/api", "", b"").status, 200);
}
