//! Agents and their directories, against a hub that makes trouble.

pub mod elsewhere;
mod hub;
mod waits;

use hub::{Hub, Trouble};
use knujia_client::{Client, Person, Who, local};
use knujia_core::Hash;
use knujia_core::sealed::Keys;
use knujia_core::wire::Read;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read as _, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// One home for all tests in this process, so none of them can see the real one.
pub fn home() -> PathBuf {
    static HOME: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("knujia-client-test-{}", std::process::id()));
    HOME.call_once(|| {
        local::use_home(dir.clone()).unwrap();
        extern "C" fn clean_up() {
            _ = fs::remove_dir_all(home());
        }
        // SAFETY: it only calls a plain function when the process ends.
        unsafe { libc::atexit(clean_up) };
    });
    dir
}

struct World {
    hub: Hub,
    dir: TempDir,
}

impl World {
    fn new() -> World {
        World::on(Hub::new())
    }

    /// Its hub is on another computer, as far as anybody here can tell.
    fn elsewhere() -> World {
        home();
        // This computer has one of its own, which looks after the directories.
        local::save_token(&Hub::new().address, "person").unwrap();
        let mut hub = Hub::new();
        hub.address = hub.address.replace("127.0.0.1", "localhost");
        World::on(hub)
    }

    fn on(hub: Hub) -> World {
        home();
        let world = World { hub, dir: tempfile::tempdir().unwrap() };
        local::save_token(&world.hub.address, "person").unwrap();
        let person = Person::at(&world.hub.address).unwrap();
        person.create_project("p").unwrap();
        person.settle_in("p", world.dir.path()).unwrap();
        world
    }

    fn agent(&self, name: &str) -> Client {
        let client = Client::find(self.dir.path(), Who { name: Some(name.into()), ..Who::default() }).unwrap();
        if client.agent().is_none() {
            // It joins, and has a directory from now on.
            client.call("keep", json!({})).unwrap();
        }
        client
    }

    fn session(&self, session: &str) -> Client {
        Client::find(self.dir.path(), Who { session: Some(session.into()), ..Who::default() }).unwrap()
    }
}

fn write(client: &Client, path: &str, text: &str) {
    let path = client.dir().join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn on_disk(client: &Client) -> BTreeMap<String, String> {
    fn below(at: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(at).unwrap().map(Result::unwrap) {
            let path = format!("{prefix}{}", entry.file_name().to_str().unwrap());
            if path == ".knujia" {
                continue;
            } else if entry.file_type().unwrap().is_dir() {
                below(&entry.path(), &format!("{path}/"), out);
            } else if let Ok(to) = fs::read_link(entry.path()) {
                out.insert(path, to.to_str().unwrap().into());
} else {
                out.insert(path, String::from_utf8_lossy(&fs::read(entry.path()).unwrap()).into_owned());
            }
        }
    }
    let mut out = BTreeMap::new();
    below(client.dir(), "", &mut out);
    out
}

fn wait_for(what: &str, is: impl Fn() -> bool) {
    let start = Instant::now();
    while !is() {
        assert!(start.elapsed() < Duration::from_secs(300), "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_new_agent_joins_with_its_first_call() {
    let w = World::new();
    w.hub.edit("a", Some("1"));
    fs::write(w.dir.path().join("a"), "1").unwrap();
    let (agent, dir) = (w.session("s1"), w.dir.path().canonicalize().unwrap());
    assert_eq!((agent.agent(), agent.dir()), (None, &*dir));
    assert!(agent.hook(json!({}), vec![], None).unwrap_err().is("not_joined"));
    agent.call("save", json!({ "note": "x" })).unwrap();
    assert_eq!(agent.agent(), Some("agent-1"));
    assert_eq!(agent.dir(), dir.join(".knujia/agents/agent-1"));
    assert_eq!(on_disk(&agent), [("a".into(), "1".into())].into());
    if cfg!(target_os = "macos") {
        // A clone of the person's file, so what they have built from it is still good.
        let time = |dir: &Path| fs::metadata(dir.join("a")).unwrap().modified().unwrap();
        assert_eq!(time(agent.dir()), time(w.dir.path()));
    }

    // The same conversation in another process, and from inside its directory.
    assert_eq!(w.session("s1").agent(), Some("agent-1"));
    let deep = agent.dir().join("deep");
    fs::create_dir(&deep).unwrap();
    for who in [Who::default(), Who { session: Some("resumed elsewhere".into()), ..Who::default() }] {
        let found = Client::begin(&deep, who).unwrap();
        assert_eq!((found.agent(), found.project_dir()), (Some("agent-1"), &*dir));
    }
    // Whoever only comes by isn't that agent, and a helper is somebody else too.
    assert_eq!(Client::find(&deep, Who { session: Some("s2".into()), ..Who::default() }).unwrap().agent(), None);
    assert_eq!(Client::find(&deep, Who { session: Some("s1/helper".into()), ..Who::default() }).unwrap().agent(), None);
    assert_eq!(w.hub.state().joined.len(), 1);
}

#[test]
fn a_command_comes_from_whoever_has_the_directory_it_is_typed_in() {
    let w = World::new();
    let conversation = |session: &str| Who { session: Some(session.into()), ..Who::default() };
    let (agent, helper) = (w.session("s1"), w.agent("ben"));
    agent.call("save", json!({})).unwrap();
    // A helper types its commands in the conversation of its agent.
    assert_eq!(Client::here(helper.dir(), conversation("s1")).unwrap().agent(), Some("ben"));
    assert_eq!(Client::here(w.dir.path(), conversation("s1")).unwrap().agent(), agent.agent());
    // But whoever only looks around there still hears its own news.
    assert_eq!(Client::find(helper.dir(), conversation("s1")).unwrap().agent(), agent.agent());
    // Another conversation goes on in there, and then in the project's folder.
    assert_eq!(Client::here(helper.dir(), conversation("s2")).unwrap().agent(), Some("ben"));
    assert_eq!(w.session("s2").agent(), Some("ben"));
}

#[test]
fn many_first_calls_are_one_agent() {
    let w = World::new();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| w.session("s").call("show", json!({})).unwrap());
        }
    });
    assert_eq!(w.hub.state().joined.len(), 1);

    // Those with names are who they say, although they share the conversation of their agent.
    let named = |name: &str| Client::find(w.dir.path(), Who { name: Some(name.into()), session: Some("s".into()), ..Who::default() }).unwrap();
    std::thread::scope(|s| {
        for name in ["ann", "ben", "ann", "ben"] {
            let named = &named;
            s.spawn(move || {
                let agent = named(name);
                agent.call("save", json!({})).unwrap();
                assert_eq!((agent.agent(), agent.dir().file_name().unwrap().to_str()), (Some(name), Some(name)));
            });
        }
    });
    assert_eq!(w.hub.state().joined.len(), 3);
    assert_eq!(w.session("s").agent(), Some("agent-1"));
}

#[test]
fn a_name_is_only_a_name() {
    let w = World::new();
    for name in ["../x", "a/b", "", ".", "..", ".git", "a\nb"] {
        let who = Who { name: Some(name.into()), ..Who::default() };
        assert!(Client::find(w.dir.path(), who).is_err(), "{name:?}");
    }
}

#[test]
fn a_directory_without_a_project_says_what_to_do() {
    home();
    let dir = tempfile::tempdir().unwrap();
    let error = Client::find(dir.path(), Who::default()).err().unwrap();
    assert!(error.is("no_project") && error.next[0].contains("your directory") && error.next[1].contains("knujia init"));
}

#[test]
fn edits_go_and_come_with_every_command() {
    let w = World::new();
    let agent = w.agent("ann");
    w.hub.edit("theirs", Some("1"));
    agent.call("save", json!({})).unwrap();
    write(&agent, "mine", "1");
    w.hub.edit("theirs", Some("2"));
    let answer = agent.call("land", json!({ "summary": "s", "why": "w" })).unwrap();
    assert_eq!(answer.reply, knujia_core::reply! { "n": 2 });
    assert_eq!(on_disk(&agent), w.hub.files());
    assert_eq!(w.hub.files(), [("mine".into(), "1".into()), ("theirs".into(), "2".into())].into());
    // What isn't about the directory leaves it alone.
    write(&agent, "mine", "2");
    agent.call("policy", json!({})).unwrap();
    assert_eq!(w.hub.files()["mine"], "1");
}

#[test]
fn a_command_is_done_once_whatever_happens_on_the_way() {
    let w = World::new();
    let agent = w.agent("ann");
    for (i, trouble) in [vec![Trouble::Before], vec![Trouble::After], vec![Trouble::After, Trouble::Before, Trouble::After]].into_iter().enumerate() {
        write(&agent, "a", &i.to_string());
        w.hub.state().trouble = trouble;
        agent.call("save", json!({ "note": i })).unwrap();
        w.hub.state().trouble = vec![Trouble::After];
        agent.call("say", json!({ "text": i })).unwrap();
        assert_eq!(w.hub.state().done.len(), 2 * i + 2);
        assert_eq!(w.hub.files()["a"], i.to_string());
    }
}

#[test]
fn a_hub_that_lost_its_memory_gets_everything_again() {
    let w = World::new();
    let agent = w.agent("ann");
    write(&agent, "a", "1");
    write(&agent, "b/c", "2");
    agent.call("save", json!({})).unwrap();
    write(&agent, "a", "3");
    w.hub.state().trouble = vec![Trouble::Forgets];
    agent.call("save", json!({})).unwrap();
    assert_eq!(w.hub.files(), on_disk(&agent));
    assert_eq!(w.hub.files(), [("a".into(), "3".into()), ("b/c".into(), "2".into())].into());
}

#[test]
fn large_files_travel_on_their_own() {
    let w = World::new();
    let agent = w.agent("ann");
    let big = |c: &str| c.repeat(3 << 20);
    for name in ["a", "b", "c", "d"] {
        write(&agent, name, &big(name));
        w.hub.edit(&format!("theirs/{name}"), Some(&big(&name.to_uppercase())));
    }
    agent.call("save", json!({})).unwrap();
    assert_eq!(w.hub.files().len(), 8);
    assert!(on_disk(&agent) == w.hub.files());
    let sizes = std::mem::take(&mut w.hub.state().sizes);
    assert!(sizes.iter().all(|size| *size < 13 << 20), "{sizes:?}");
}

#[test]
fn the_largest_file_travels_alone() {
    let w = World::new();
    let agent = w.agent("ann");
    let largest = 64 << 20;
    // Whichever of them comes first.
    for (i, name) in ["a", "b", "c", "d"].iter().enumerate() {
        write(&agent, name, &name.repeat(if i == 1 { largest } else { 2 << 20 }));
    }
    w.hub.state().sizes.clear();
    agent.call("save", json!({})).unwrap();
    assert_eq!(w.hub.files().len(), 4);
    let sizes = std::mem::take(&mut w.hub.state().sizes);
    assert!(sizes.iter().all(|size| *size < largest + (1 << 20)), "{sizes:?}");
}

#[test]
fn an_older_hub_is_not_asked_twice_for_what_it_has_done() {
    home();
    let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", hub.local_addr().unwrap());
    local::save_token(&address, "person").unwrap();
    let posts = std::thread::spawn(move || {
        let mut posts = 0;
        loop {
            let (mut stream, _) = hub.accept().unwrap();
            let mut said = BufReader::new(&stream);
            let head: Vec<String> = said.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            // Closing before all of it was read takes the answer away from them.
            let size = head.iter().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |size| size.parse().unwrap());
            said.read_exact(&mut vec![0; size]).unwrap();
            // It is this very process, so nobody starts another one.
            let body = format!(r#"{{"knujia":"0.0.1","pid":{},"created":"p"}}"#, std::process::id());
            // In one piece: who only wants the head hangs up after it.
            let answer = format!("HTTP/1.1 200 OK\r\nx-knujia-version: 0.0.1\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            stream.write_all(answer.as_bytes()).unwrap();
            match head[0].split(' ').nth(1).unwrap() {
                "/api/projects" => posts += 1,
                "/api/end" => return posts,
                _ => {}
            }
        }
    });
    Person::at(&address).unwrap().create_project("p").unwrap();
    std::net::TcpStream::connect(address.strip_prefix("http://").unwrap()).unwrap().write_all(b"GET /api/end HTTP/1.1\r\n\r\n").unwrap();
    assert_eq!(posts.join().unwrap(), 1);
}

#[test]
fn what_was_handed_over_and_read_goes_along_once() {
    let w = World::new();
    let agent = w.agent("ann");
    write(&agent, "a", "1");
    let answer = agent.call("save", json!({})).unwrap();
    // Also what nobody else may know, not even by its hash.
    write(&agent, ".env.local", "PIN=1234");
    let read = |path: &str, text: &str| Read { path: path.into(), hash: Hash::of(text.as_bytes()), lines: None };
    agent.has_read(&[read("a", "1"), read(".env.local", "PIN=1234"), read("a", "PIN=1234")]);
    agent.handed_over(&answer.id);
    // Also from another process.
    let agent = w.agent("ann");
    w.hub.state().trouble = vec![Trouble::Before];
    agent.hook(json!({ "moment": "after" }), vec![], None).unwrap_err();
    agent.hook(json!({ "moment": "after" }), vec![], None).unwrap();
    agent.call("save", json!({})).unwrap();
    let state = w.hub.state();
    assert_eq!((&state.got, &state.read), (&vec![answer.id], &vec!["a".to_string()]));
}

#[test]
fn of_what_may_not_be_shown_nothing_stays() {
    let w = World::new();
    let agent = w.agent("ann");
    write(&agent, "ok.txt", "1");
    write(&agent, ".env", "PIN=1234");
    let error = agent.call("land", json!({ "summary": "One", "why": "Because.", "proof": ["ok.txt", ".env"] })).unwrap_err();
    assert!(error.is("private"), "{error:?}");
    let left = fs::read_dir(agent.dir().join(".knujia/desk/later")).map_or(0, Iterator::count);
    assert_eq!(left, 0);
}

#[test]
fn nobody_confirms_the_outcome_of_a_landing_that_got_lost() {
    let w = World::elsewhere();
    let agent = w.agent("ann");
    write(&agent, "a", "1");
    w.hub.state().leaves = true;
    let answer = agent.call("land", json!({ "summary": "One", "why": "Because." })).unwrap();
    assert_eq!(answer.reply.get("n"), Some(&json!(1)));
    agent.handed_over(&answer.id);
    w.hub.state().leaves = false;
    agent.call("save", json!({})).unwrap();
    let state = w.hub.state();
    assert!(state.got == [answer.id.clone()] && !state.has_answered(&answer.id), "{:?}", state.got);
}

#[test]
fn what_cannot_be_kept_is_said_and_stays() {
    let w = World::new();
    let agent = w.agent("ann");
    w.hub.state().refuses = Some("secret".into());
    write(&agent, "secret", "x");
    write(&agent, "bad\nname", "x");
    let answer = agent.call("save", json!({})).unwrap();
    assert_eq!(answer.reply.get("not_saved").unwrap()[0], "bad\\u{a}name: contains a control character or backslash");
    assert_eq!(on_disk(&agent).len(), 2);
    w.hub.state().refuses = None;
    agent.call("save", json!({})).unwrap();
    assert_eq!(w.hub.files(), [("secret".into(), "x".into())].into());
}

#[test]
fn an_error_says_too_what_cannot_be_kept() {
    let w = World::new();
    let agent = w.agent("ann");
    write(&agent, "bad\nname", "x");
    let error = agent.call("undo", json!({ "what": "K99" })).unwrap_err();
    assert!(error.next.iter().any(|next| next.contains("bad\\u{a}name: contains a control character")), "{error:?}");
}

#[test]
fn a_large_file_that_is_refused_is_sent_and_said_once() {
    let w = World::new();
    let agent = w.agent("ann");
    w.hub.state().refuses = Some("big".into());
    write(&agent, "big", &"x".repeat(10 << 20));
    write(&agent, "bad\nname", "x");
    w.hub.state().sizes.clear();
    assert!(agent.call("save", json!({})).unwrap().reply.get("not_saved").is_some());
    write(&agent, "small", "x");
    assert!(agent.call("save", json!({})).unwrap().reply.get("not_saved").is_none());
    assert_eq!(w.hub.state().sizes.iter().filter(|size| **size > 1 << 20).count(), 1);
    // Somebody else has one with this name. Ours is still there.
    w.hub.edit("big", Some("theirs"));
    agent.call("save", json!({})).unwrap();
    assert_eq!(on_disk(&agent)["big"].len(), 10 << 20);
    assert_eq!(w.hub.files()["big"], "theirs");
}

#[test]
fn waiting_leaves_the_directory_to_others() {
    let w = World::new();
    let agent = w.agent("ann");
    write(&agent, "a", "1");
    agent.call("start", json!({})).unwrap();
    // What came while it waited is there, too.
    assert_eq!(on_disk(&agent), w.hub.files());
    assert_eq!(w.hub.files().keys().collect::<Vec<_>>(), ["a", "while waiting"]);
}

#[test]
fn a_directory_that_cannot_be_written_does_not_hide_the_answer() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let agent = w.agent("ann");
    w.hub.edit("d/a", Some("1"));
    agent.call("save", json!({})).unwrap();
    let mode = |mode| fs::set_permissions(agent.dir().join("d"), fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    w.hub.edit("d/a", Some("2"));
    let answer = agent.call("save", json!({})).unwrap();
    mode(0o755);
    assert!(answer.reply.get("n").is_some() && answer.reply.get("directory").unwrap().as_str().unwrap().contains("denied"));
    agent.call("save", json!({})).unwrap();
    assert_eq!(on_disk(&agent), w.hub.files());
}

/// Whatever goes wrong, in the end everybody's files are on both sides.
#[test]
fn the_keeper_takes_a_new_token_when_the_directory_has_one() {
    let w = World::new();
    w.hub.keep(w.dir.path());
    let old = w.agent("ann");
    old.call("save", json!({})).unwrap();
    let file = old.dir().join(".knujia/config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    config["token"] = "another".into();
    fs::write(&file, config.to_string()).unwrap();
    w.agent("ann").call("save", json!({})).unwrap();
    assert_eq!(old.call("save", json!({})).unwrap_err().status, 403);
}

#[test]
fn nothing_is_lost_on_the_way() {
    for seed in 0..4u64 {
        let mut state = seed;
        let mut below = |n: u64| {
            state = (state ^ 0x9e37_79b9).wrapping_mul(0x5851_f42d_4c95_7f2d).rotate_left(23).wrapping_add(1);
            state % n
        };
        let w = World::new();
        let mut agent = w.agent("ann");
        if seed % 2 == 1 {
            // Now it isn't the client that does the work, and the keeper saves in between.
            w.hub.keep(w.dir.path());
        }
        agent.call("save", json!({})).unwrap();
        let mut expected = BTreeMap::new();
        for step in 0..40 {
            let text = format!("{step}");
            // Each writes only its own files, so nobody can say that a merge was to blame.
            let mine = format!("mine/{}", below(5));
            let theirs = format!("theirs/{}", below(5));
            if below(4) == 0 {
                _ = fs::remove_file(agent.dir().join(&mine));
                expected.remove(&mine);
            } else {
                write(&agent, &mine, &text);
                expected.insert(mine, text.clone());
            }
            w.hub.edit(&theirs, Some(&text));
            expected.insert(theirs, text);
            let trouble = (0..below(4)).map(|_| [Trouble::Before, Trouble::After][below(2) as usize]).collect();
            w.hub.state().trouble = trouble;
            match below(4) {
                0 => _ = agent.hook(json!({}), vec![], None),
                1 => agent = w.agent("ann"),
                _ => _ = agent.call("save", json!({})).unwrap(),
            }
        }
        w.hub.state().trouble.clear();
        agent.call("save", json!({})).unwrap();
        assert_eq!(w.hub.files(), expected, "seed {seed}");
        assert_eq!(on_disk(&agent), expected, "seed {seed}");
    }
}

#[test]
fn a_project_can_be_reached_through_a_link() {
    let w = World::new();
    let link = w.dir.path().with_extension("link");
    std::os::unix::fs::symlink(w.dir.path(), &link).unwrap();
    let person = Client::find(&link, Who::default());
    let agent = Client::find(&link, Who { name: Some("ann".into()), ..Who::default() });
    fs::remove_file(&link).unwrap();
    person.unwrap().call("save", json!({})).unwrap();
    agent.unwrap().call("save", json!({})).unwrap();
    assert!(!link.exists(), "both are where the link led to");
}

#[test]
fn the_keeper_saves_without_being_asked() {
    let w = World::new();
    let agent = w.agent("ann");
    agent.call("save", json!({})).unwrap();
    let person = Client::find(w.dir.path(), Who::default()).unwrap();
    w.hub.edit("b", Some("1"));
    fs::create_dir(w.dir.path().join("node_modules")).unwrap();
    w.hub.keep(w.dir.path());
    write(&agent, "a", "1");
    wait_for("the agent's edit", || w.hub.files().contains_key("a"));
    wait_for("the person's folder", || person.dir().join("b").exists());
    assert!(agent.dir().join("node_modules").exists());
}

#[test]
fn whatever_happens_in_a_directory_the_keeper_has_it_in_the_end() {
    // Side by side, because most of the time it waits until nothing happens any more.
    std::thread::scope(|scope| (0..4).for_each(|seed| _ = scope.spawn(move || {
        let mut state = seed;
        let mut below = |n: usize| {
            state = (state ^ 0x9e37_79b9u64).wrapping_mul(0x5851_f42d_4c95_7f2d).rotate_left(23).wrapping_add(1);
            (state % n as u64) as usize
        };
        let (w, away) = (World::new(), tempfile::tempdir().unwrap());
        let agent = w.agent("ann");
        w.hub.keep(w.dir.path());
        let mut log = vec![];
        for _ in 0..60 {
            let mut path = || (0..1 + below(3)).map(|_| ["a", "b", "c", "d"][below(4)]).collect::<Vec<_>>().join("/");
            let (one, other) = (path(), path());
            let (from, to, outside) = (agent.dir().join(&one), agent.dir().join(&other), away.path().join(["1", "2"][below(2)]));
            let what = below(9);
            log.push(format!("{what} {one} {other}"));
            _ = match what {
                0..=2 => fs::write(&from, below(1000).to_string()),
                3 => fs::create_dir_all(&from).and_then(|()| fs::write(from.join("a"), "deep")),
                4 => fs::remove_file(&from).or_else(|_| fs::remove_dir_all(&from)),
                5 | 6 => fs::rename(&from, &to),
                // Whole directories go and come.
                7 => fs::rename(&from, &outside),
                _ => fs::rename(&outside, &to),
            };
            std::thread::sleep(Duration::from_millis([0, 0, 1, 10][below(4)]));
        }
        // Here a command may have looked, and failed before it said what it found.
        w.hub.state().trouble = vec![Trouble::Before; below(3)];
        _ = agent.hook(json!({ "moment": "after" }), vec![], None);
        let begun = Instant::now();
        while w.hub.files() != on_disk(&agent) {
            assert!(begun.elapsed() < Duration::from_secs(20), "seed {seed}: {:#?}\nis on the disk, and the hub has\n{:#?}\nafter {log:#?}", on_disk(&agent), w.hub.files());
            std::thread::sleep(Duration::from_millis(20));
        }
    })));
}

/// The next hub has the lock already, and will never hear of a connection that went to the last one.
#[test]
fn a_connection_that_ended_with_the_last_hub_is_not_waited_for() {
    // This process is the hub, as far as its file says.
    home();
    for is_taken in [false, true] {
        let last = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(last.local_addr().unwrap()).unwrap();
        if is_taken {
            last.accept().unwrap();
        }
        drop(last);
        let begun = Instant::now();
        assert_eq!(local::is_with_hub(&stream).unwrap_err().kind(), ErrorKind::ConnectionReset);
        assert!(begun.elapsed() < Duration::from_secs(10), "{is_taken}: {:?}", begun.elapsed());
    }
}

#[test]
fn the_keeper_does_the_work_of_a_command() {
    let w = World::new();
    let (ann, bob) = (w.agent("ann"), w.agent("bob"));
    w.hub.keep(w.dir.path());
    write(&ann, "a", "1");
    let answer = ann.call("save", json!({ "note": "x" })).unwrap();
    assert_eq!((answer.reply.get("n"), w.hub.files()["a"].as_str()), (Some(&json!(1)), "1"));
    ann.hook(json!({ "moment": "after" }), vec![], None).unwrap();
    assert!(w.hub.state().sizes.len() > 2);
    // Only for those who the directory belongs to.
    let config = local::Config::read(ann.dir()).unwrap().unwrap();
    let with = |token: Option<String>| local::Config { token, ..config.clone() }.write(ann.dir()).unwrap();
    with(Some("token of bob".into()));
    let thief = w.agent("ann");
    with(config.token.clone());
    assert!(thief.call("save", json!({})).unwrap_err().is("no_access"));
    bob.call("save", json!({})).unwrap();
}

#[test]
fn whoever_asks_again_and_again_saves_nothing_loudly_for_their_person() {
    let w = World::new();
    let ann = w.agent("ann");
    w.hub.keep(w.dir.path());
    fs::write(w.dir.path().join("mine"), "1").unwrap();
    let ask = || (0..3).for_each(|_| _ = ann.call("recall", json!({})).unwrap());
    ask();
    let loud = w.hub.state().loud;
    assert!(loud > 0 && w.hub.files().contains_key("mine"));
    ask();
    assert_eq!(w.hub.state().loud, loud);
}

#[test]
fn the_hub_hears_that_an_agents_program_has_ended() {
    let w = World::new();
    let agent = w.agent("ann");
    agent.call("save", json!({})).unwrap();
    agent.lives_in_what_started_us();
    let file = agent.dir().join(".knujia/desk/program");
    let mut program: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    w.hub.keep(w.dir.path());
    // It has looked, and whoever started this test is still there.
    write(&agent, "a", "1");
    wait_for("the edit", || w.hub.files().contains_key("a"));
    assert!(w.hub.state().gone.is_empty());
    // As if that number had belonged to another process then.
    program["began"] = 1.into();
    fs::write(&file, program.to_string()).unwrap();
    wait_for("the news", || w.hub.state().gone == ["token of ann"]);
    // What it wrote last looks like a sign of life, so the hub has to hear it again.
    write(&agent, "a", "2");
    wait_for("the news after the last edit", || w.hub.state().gone.len() == 2);
}

#[test]
fn an_agent_becomes_nobody_else_whatever_it_writes_into_its_directory() {
    use std::os::unix::fs::symlink;
    let w = World::new();
    let (ann, bob) = (w.agent("ann"), w.agent("bob"));
    let config = local::Config::read(ann.dir()).unwrap().unwrap();
    let own = ann.dir().join(".knujia");
    let person = local::Config { agent: None, token: None, ..config.clone() };
    let lies: [(&str, &dyn Fn()); 6] = [
        ("the person", &|| person.write(ann.dir()).unwrap()),
        ("another project", &|| local::Config { project: "q".into(), ..config.clone() }.write(ann.dir()).unwrap()),
        ("another hub", &|| local::Config { hub: "http://127.0.0.1:1".into(), ..config.clone() }.write(ann.dir()).unwrap()),
        ("another name", &|| local::Config { agent: Some("bob".into()), ..config.clone() }.write(ann.dir()).unwrap()),
        ("a link to a file", &|| {
            fs::remove_file(own.join("config.json")).unwrap();
            symlink(bob.dir().join(".knujia/config.json"), own.join("config.json")).unwrap();
        }),
        ("a link to a directory", &|| {
            fs::rename(&own, ann.dir().join("before")).unwrap();
            symlink(bob.dir().join(".knujia"), &own).unwrap();
        }),
    ];
    w.hub.keep(w.dir.path());
    for (lie, tell) in lies {
        config.write(ann.dir()).unwrap();
        tell();
        w.hub.state().liars.clear();
        // Nobody says who they are, as when the hub saves what somebody has left behind.
        for dir in [ann.dir().to_path_buf(), ann.dir().join("deep/er")] {
            if let Ok(client) = Client::find(&dir, Who::default()) {
                assert_eq!(client.agent(), Some("ann"), "{lie}");
                write(&ann, "lie.txt", &format!("{lie} {}", dir.display()));
                _ = client.call("save", json!({}));
            }
        }
        let liars = w.hub.state().liars.clone();
        assert!(liars.iter().all(|token| token == "token of ann"), "{lie}: {liars:?}");
        // With its own token it goes on as itself. With a link to somebody else's it can't go on at all.
        assert_eq!(liars.is_empty(), lie == "the person" || lie.starts_with("a link"), "{lie}: {liars:?}");
    }
    // A project of its own in there is part of its work.
    fs::remove_file(&own).unwrap();
    fs::rename(ann.dir().join("before"), &own).unwrap();
    config.write(ann.dir()).unwrap();
    person.write(&ann.dir().join("toy")).unwrap();
    assert_eq!(Client::find(&ann.dir().join("toy"), Who::default()).unwrap().agent(), Some("ann"));
}

#[test]
fn a_secret_is_open_in_every_directory_and_leaves_none_of_them() {
    let w = World::new();
    let (ann, bob) = (w.agent("ann"), w.agent("bob"));
    let read = |path: &str, text: &str| Read { path: path.into(), hash: Hash::of(text.as_bytes()), lines: None };
    write(&ann, ".env", "PIN=hunter2\n");
    write(&ann, ".env.local", "PIN=hunter3\n");
    ann.has_read(&[read(".env", "PIN=hunter2\n"), read(".env.local", "PIN=hunter3\n")]);
    let text = |agent: &Client, path: &str| on_disk(agent).get(path).cloned();
    for forgets in [false, true] {
        if forgets {
            // The hub has lost everything, and gets it again.
            w.hub.state().trouble = vec![Trouble::Forgets];
        }
        ann.call("save", json!({})).unwrap();
        bob.call("save", json!({})).unwrap();
        assert_eq!((text(&bob, ".env").unwrap(), text(&bob, ".env.local")), ("PIN=hunter2\n".into(), None));
        assert!(w.hub.files()[".env"].starts_with("PIN=sealed:"));
    }
    bob.has_read(&[read(".env", "PIN=hunter2\n")]);
    write(&bob, ".env", "PIN=hunter4\n");
    bob.call("save", json!({})).unwrap();
    ann.call("save", json!({})).unwrap();
    assert_eq!(text(&ann, ".env").unwrap(), "PIN=hunter4\n");
    let state = w.hub.state();
    assert_eq!(state.read, [".env", ".env"]);
    assert_eq!(state.keyring.len(), 1);
    for secret in ["hunter".into(), Hash::of(b"PIN=hunter2\n").to_string(), Hash::of(b"PIN=hunter3\n").to_string()] {
        assert!(!state.heard.windows(secret.len()).any(|part| part == secret.as_bytes()), "{secret}");
    }
    assert_eq!(fs::metadata(home().join("keys.json")).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_hub_that_calls_an_old_key_the_newest_gets_nothing_sealed_with_it() {
    let w = World::new();
    let ann = w.agent("ann");
    write(&ann, ".env", "PIN=hunter2\n");
    ann.call("save", json!({})).unwrap();
    knujia_client::local::change(&home().join("keys.json"), |all| all[&w.hub.address]["p"].as_array_mut().unwrap().push(json!(Hash([2; 32])))).unwrap();
    let first = w.hub.state().keyring[0].clone();
    let second = json!({ "key": Keys::new(&[[2; 32]]).newest().unwrap() });
    for (ring, is_kept) in [(vec![second.clone(), first.clone()], false), (vec![first, second.clone()], true)] {
        w.hub.state().keyring = ring;
        write(&ann, ".env", "PIN=hunter3\n");
        let reply = ann.call("save", json!({})).unwrap().reply;
        let said = reply.get("not_saved").map(|all| all.to_string()).unwrap_or_default();
        assert_eq!(said.contains("an older key"), !is_kept, "{said}");
        assert_eq!(w.hub.files()[".env"].contains(second["key"].as_str().unwrap()), is_kept);
    }
    assert!(!w.hub.state().heard.windows(6).any(|part| part == b"hunter"));
}

#[test]
fn a_computer_without_the_projects_key_makes_no_second_one() {
    let w = World::new();
    // Also one that knows less than the others do.
    w.hub.state().keyring = vec![json!({ "key": "0123456789abcdef0123456789abcdef" }), json!({ "computer": "x" }), json!(1)];
    let ann = w.agent("ann");
    write(&ann, ".env", "PIN=hunter2\n");
    write(&ann, "a", "1");
    // Somebody elsewhere waits for it, so it isn't only said once.
    for _ in 0..2 {
        let answer = ann.call("save", json!({})).unwrap();
        assert_eq!(answer.reply.get("not_saved"), Some(&json!([".env: stays on this computer. It doesn't have the project's key yet"])));
    }
    assert_eq!((w.hub.files(), w.hub.state().keyring.len()), ([("a".into(), "1".into())].into(), 3));
    assert_eq!(on_disk(&ann)[".env"], "PIN=hunter2\n");
}

/// Drawn here, so that nobody takes this file for a leak.
fn drawn(mut state: u64) -> String {
    let mut letter = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        b"ABCDEFGHijklmnopqrSTUVWXyz0123456789+/abcdefghIJKLMNOPQRstuvwxYZ"[(state >> 58) as usize] as char
    };
    (0..40).map(|_| letter()).collect()
}

#[test]
fn nothing_with_a_secret_in_it_leaves_the_computer() {
    let w = World::new();
    let (ann, bob) = (w.agent("ann"), w.agent("bob"));
    let (key, mine) = (drawn(1), drawn(2));
    write(&ann, ".env", &format!("KEY={key}\n"));
    write(&ann, ".env.local", &format!("MINE={mine}\n"));
    ann.call("save", json!({})).unwrap();
    bob.call("save", json!({})).unwrap();

    // A file with one stays, and the others go.
    write(&bob, "a.js", &format!("// a\nconst key = \"{key}\";\n"));
    write(&bob, "b.js", "1");
    let not_saved = |answer: knujia_client::Answer| answer.reply.get("not_saved").map(|all| all[0].as_str().unwrap().to_string());
    let said = not_saved(bob.call("save", json!({})).unwrap()).unwrap();
    assert!(said.starts_with("a.js:2 has the value of KEY in it") && said.contains("Write KEY instead") && said.contains("\"# public: KEY=value\" into .env"), "{said}");
    assert!(w.hub.files().contains_key("b.js") && !w.hub.files().contains_key("a.js"));
    let error = bob.call("land", json!({ "summary": "s", "why": "w" })).unwrap_err();
    assert!(error.is("gives_away") && error.message.starts_with("a.js:2 "), "{error:?}");

    // Nor does anybody say one, in whatever form.
    let encoded = std::process::Command::new("/usr/bin/base64").stdin(fs::File::open(ann.dir().join(".env")).unwrap()).output().unwrap().stdout;
    for text in [format!("it is {key}!"), format!("http://a/?k={}", key.replace('+', "%2B").replace('/', "%2F")), String::from_utf8(encoded).unwrap()] {
        for (command, args) in [("say", json!({ "text": text })), ("save", json!({ "note": text }))] {
            let error = bob.call(command, args).unwrap_err();
            assert!(error.is("gives_away") && error.message.contains("KEY"), "{error:?}");
        }
    }
    assert!(ann.call("say", json!({ "text": mine })).unwrap_err().next[0].contains(".env.local"));
    fs::write(bob.dir().join("proof.txt"), format!("KEY={key}")).unwrap();
    assert!(bob.call("land", json!({ "summary": "s", "why": "w", "proof": "proof.txt" })).unwrap_err().is("gives_away"));
    fs::remove_file(bob.dir().join("proof.txt")).unwrap();
    for part in key.split(['+', '/']).chain(mine.split(['+', '/'])).filter(|part| part.len() > 7) {
        assert!(!w.hub.state().heard.windows(part.len()).any(|there| there == part.as_bytes()), "{part}");
    }

    // It goes as soon as it can, and so does a value that everybody may read.
    write(&bob, "a.js", "const key = process.env.KEY;");
    write(&bob, ".env", &format!("KEY={key}\n# public: SITE={0}\nSITE={0}\n", drawn(3)));
    write(&bob, "c.js", &drawn(3));
    assert_eq!(not_saved(bob.call("land", json!({ "summary": "s", "why": "w" })).unwrap()), None);
    assert!(w.hub.files()["a.js"].contains("process.env.KEY") && w.hub.files()["c.js"] == drawn(3));
}

#[test]
fn a_value_that_the_project_has_in_the_open_may_stay_where_it_is() {
    let w = World::new();
    let key = drawn(4);
    w.hub.edit("a.js", Some(&format!("\"{key}\"")));
    let ann = w.agent("ann");
    ann.call("save", json!({})).unwrap();
    write(&ann, ".env", &format!("KEY={key}\n"));
    write(&ann, "a.js", &format!("// so\n\"{key}\""));
    assert_eq!(ann.call("save", json!({})).unwrap().reply.get("not_saved"), None);
    assert_eq!(w.hub.files()["a.js"], format!("// so\n\"{key}\""));
    assert!(w.hub.files()[".env"].starts_with("KEY=sealed:"));
}

#[test]
fn a_secret_that_has_gone_to_another_file_with_other_lines_is_still_one() {
    let w = World::new();
    let (ann, key) = (w.agent("ann"), drawn(5));
    write(&ann, ".env", &format!("KEY={key}\n"));
    ann.call("save", json!({})).unwrap();
    fs::remove_file(ann.dir().join(".env")).unwrap();
    write(&ann, "config.txt", &format!("key: {key}\n"));
    write(&ann, &format!("{key}.txt"), "1");
    let reply = ann.call("save", json!({})).unwrap().reply;
    let said = reply.get("not_saved").unwrap().to_string();
    assert!(said.contains("config.txt:1 has the value of KEY") && said.contains("The name of a file has the value of KEY"), "{said}");
    assert!(!w.hub.state().heard.windows(key.len()).any(|there| there == key.as_bytes()));
    assert!(!w.hub.files().contains_key(".env"));
}
