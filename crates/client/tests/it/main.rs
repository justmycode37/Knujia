//! Agents and their directories, against a hub that makes trouble.

mod hub;

use hub::{Hub, Trouble};
use knujia_client::{Client, Person, Who, local};
use knujia_core::Hash;
use knujia_core::wire::Read;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read as _, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// One home for all tests in this process, so none of them can see the real one.
fn home() -> PathBuf {
    static HOME: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("knujia-client-test-{}", std::process::id()));
    HOME.call_once(|| {
        // SAFETY: every test comes through here first, and nobody reads the environment before.
        unsafe { std::env::set_var("KNUJIA_HOME", &dir) };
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
    agent.call("say", json!({ "text": "hi" })).unwrap();
    assert_eq!(w.hub.files()["mine"], "1");
}

#[test]
fn a_picture_that_proves_something_need_not_be_part_of_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = knujia_hub::Hub::open(dir.path()).unwrap().create("p").unwrap();
    let w = World::on(Hub::with(Some(project.clone())));
    let agent = w.agent("ann");
    let elsewhere = dir.path().join("old.png");
    fs::write(&elsewhere, "old").unwrap();
    write(&agent, ".gitignore", "shots/\n");
    write(&agent, "shots/new.png", "new");
    let land = |proof: &str| agent.call("land", json!({ "summary": "s", "why": "w", "proof": proof }));
    assert!(land("shots/none.png").unwrap_err().is("no_proof"));
    fs::File::create(w.dir.path().join("film.mov")).unwrap().set_len(65 << 20).unwrap();
    assert!(land(w.dir.path().join("film.mov").to_str().unwrap()).unwrap_err().message.contains("at most 64 MB"));
    land(&format!("{} -> shots/new.png", elsewhere.display())).unwrap();
    let proof = project.read(|view| view.column::<String>("SELECT json_extract(detail, '$.proof') FROM changes WHERE id = 2", ())).unwrap().remove(0);
    assert!(["old", "new"].iter().all(|text| proof.contains(&Hash::of(text.as_bytes()).to_string())), "{proof}");
    assert!(!proof.contains('@') && !agent.dir().join("old.png").exists(), "{proof}");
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
            // It isn't from our home, so nobody starts another one.
            let body = r#"{"knujia":"0.0.1","pid":1,"created":"p"}"#;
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
    let answer = agent.call("save", json!({})).unwrap();
    agent.has_read(&[Read { path: "a".into(), hash: Hash::of(b""), lines: None }]);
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
fn what_cannot_be_kept_is_said_and_stays() {
    let w = World::new();
    let agent = w.agent("ann");
    w.hub.state().refuses = Some("secret".into());
    write(&agent, "secret", "x");
    write(&agent, "bad\nname", "x");
    let answer = agent.call("save", json!({})).unwrap();
    assert_eq!(answer.reply.get("not_saved").unwrap()[0], "bad\nname: contains a control character or backslash");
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
    assert!(error.next.iter().any(|next| next.contains("bad\nname: contains a control character")), "{error:?}");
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
    w.hub.keep(home());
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
            w.hub.keep(home());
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

/// Several agents at the same time on one trunk, with the real hub. Everybody loses answers and
/// processes, and everybody's edits end up on trunk and in all directories.
#[test]
fn a_team_loses_nothing() {
    const NAMES: [&str; 3] = ["ann", "bob", "cid"];
    let land = |agent: &Client| agent.call("land", json!({ "summary": "s", "why": "w" }));
    let seeds = std::env::var("KNUJIA_SEEDS").unwrap_or("0-2".into());
    let (from, to) = seeds.split_once('-').unwrap();
    for seed in from.parse::<u64>().unwrap()..to.parse().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        let project = knujia_hub::Hub::open(dir.path()).unwrap().create("p").unwrap();
        let w = World::on(Hub::with(Some(project)));
        let team = NAMES.map(|name| w.agent(name));
        // Everybody has a part of this file, far enough from the others.
        let shared = |values: &[u64]| (0..3).map(|i| format!("{}: {}\n{}", NAMES[i], values[i], "-\n".repeat(9))).collect::<String>();
        write(&team[0], "shared", &shared(&[0; 3]));
        land(&team[0]).unwrap();
        for agent in &team {
            agent.call("save", json!({})).unwrap();
        }
        if seed % 2 == 1 {
            w.hub.keep(home());
        }
        let work = |i: usize| {
            let mut state = seed * 3 + i as u64 + 77;
            let mut below = |n: u64| {
                state = (state ^ 0x9e37_79b9).wrapping_mul(0x5851_f42d_4c95_7f2d).rotate_left(23).wrapping_add(1);
                state % n
            };
            let mut agent = w.agent(NAMES[i]);
            let mut files = BTreeMap::new();
            for step in 1..=9 {
                let mine = format!("{}/{}", NAMES[i], below(3));
                write(&agent, &mine, &format!("{step}\n"));
                files.insert(mine, format!("{step}\n"));
                let text = fs::read_to_string(agent.dir().join("shared")).unwrap();
                let mut lines: Vec<String> = text.lines().map(String::from).collect();
                lines[i * 10] = format!("{}: {step}", NAMES[i]);
                write(&agent, "shared", &(lines.join("\n") + "\n"));
                w.hub.state().trouble = (0..below(4)).map(|_| [Trouble::Before, Trouble::After, Trouble::Late][below(3) as usize]).collect();
                let done = match below(6) {
                    0 => agent.hook(json!({}), vec![], None).or_else(|_| agent.call("save", json!({}))),
                    1 | 2 => land(&agent),
                    3 => {
                        agent = w.agent(NAMES[i]);
                        agent.call("save", json!({}))
                    }
                    _ => agent.call("save", json!({})),
                };
                done.unwrap_or_else(|e| panic!("seed {seed} {} step {step}: {e:?}", NAMES[i]));
            }
            files
        };
        let mut expected = std::thread::scope(|scope| {
            let threads = [0, 1, 2].map(|i| scope.spawn({
                let work = &work;
                move || work(i)
            }));
            threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect::<BTreeMap<_, _>>()
        });
        w.hub.state().trouble.clear();
        for agent in &team {
            if let Err(e) = land(agent) {
                assert!(e.is("nothing_to_land"), "seed {seed}: {e:?}");
            }
        }
        expected.insert("shared".into(), shared(&[9; 3]));
        for agent in &team {
            agent.call("save", json!({})).unwrap();
            assert_eq!(on_disk(agent), expected, "seed {seed} {:?}", agent.agent());
        }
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
    w.hub.keep(home());
    write(&agent, "a", "1");
    wait_for("the agent's edit", || w.hub.files().contains_key("a"));
    wait_for("the person's folder", || person.dir().join("b").exists());
    assert!(agent.dir().join("node_modules").exists());
}

#[test]
fn the_keeper_does_the_work_of_a_command() {
    let w = World::new();
    let (ann, bob) = (w.agent("ann"), w.agent("bob"));
    w.hub.keep(home());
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
fn the_hub_hears_that_an_agents_program_has_ended() {
    let w = World::new();
    let agent = w.agent("ann");
    agent.call("save", json!({})).unwrap();
    agent.lives_in_what_started_us();
    let file = agent.dir().join(".knujia/desk/program");
    let mut program: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    w.hub.keep(home());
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
    w.hub.keep(home());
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
