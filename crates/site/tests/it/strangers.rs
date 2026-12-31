//! What somebody tries who isn't in a project, or not any more. Who gets through which door is in `doors.rs`. Here
//! is what goes around them: cookies, what takes its time, what is on its way already, and the hub's own disk.

use crate::doors::{Answer, Hub, token};
use knujia_core::Hash;
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind};
use knujia_core::wire::{Desk, Request, pack};
use knujia_hub::Caller;
use knujia_hub::people::{add_person, put_in};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Stands in what is private.
const SECRET: &str = "marzipan";

/// Kim's project with a file in it that is on trunk, Ben and his Bob, who are in it too, and Eve, who isn't.
struct Town {
    hub: Hub,
    kim: String,
    ben: String,
    eve: String,
    ann: String,
    bob: String,
}

impl Town {
    fn new() -> Town {
        let hub = Hub::new();
        let people = &hub.server.hub.people;
        let kim = hub.server.person("kim", None).unwrap();
        people.write(|db| ["ben", "eve"].iter().try_for_each(|name| add_person(db, name))).unwrap();
        let [ben, eve] = ["ben", "eve"].map(|name| people.let_in_person(name, None, "").unwrap());
        hub.server.hub.begin("kim", "p").unwrap();
        people.write(|db| put_in(db, people.find("p", Some("kim"))?.id, "ben", Some("kim"))).unwrap();
        let [ann, bob] = [(&kim, "ann"), (&ben, "bob")].map(|(who, name)| hub.join(who, "kim/p", name));
        let town = Town { hub, kim, ben, eve, ann, bob };
        town.hand_in(&town.ann, "recipe.txt", SECRET);
        town.soon("it lands", || town.has("recipe.txt", SECRET));
        town
    }

    fn command(&self, who: &str, project: &str, name: &str, args: Value) -> Answer {
        self.hub.ask("POST", &format!("/api/p/{project}/{name}"), &token(who), &json!({ "args": args }).to_string())
    }

    /// As every program does it: the hub says what is in the directory, and then something in it is new.
    fn hand_in(&self, who: &str, path: &str, text: &str) {
        let call = |name: &str, args: Value, desk: Desk| {
            let body = pack(&Request { args, desk: Some(desk), model: String::new() }, &[(Hash::of(text.as_bytes()), text.as_bytes().into())]).unwrap();
            let answer = self.hub.send("POST", &format!("/api/p/kim/p/{name}"), &token(who), &body);
            assert_eq!(answer.status, 200, "{}", answer.body);
            answer.json()
        };
        let empty = Desk { workspace: None, tree: *EMPTY_TREE, stamp: 1, turn: 0, edits: BTreeMap::new(), read: vec![], stays: false };
        let has = call("start", json!({ "what": path }), empty.clone())["desk"].take();
        let edits = BTreeMap::from([(path.to_string(), Some(FileRef { kind: Kind::File, hash: Hash::of(text.as_bytes()) }))]);
        let [workspace, tree] = ["workspace", "tree"].map(|name| has[name].clone());
        call("land", json!({ "summary": path, "why": "They asked for it." }), Desk { workspace: serde_json::from_value(workspace).unwrap(), tree: serde_json::from_value(tree).unwrap(), stamp: 2, turn: 1, edits, ..empty });
    }

    /// Everything of a request but its body. They are through the door as soon as the hub wants to have that.
    fn begin(&self, who: &str, path: &str, length: usize) -> TcpStream {
        let mut stream = self.hub.begin("POST", path, &format!("{}expect: 100-continue\r\n", token(who)), length);
        let mut said = [0; 25];
        stream.read_exact(&mut said).unwrap();
        assert_eq!(said, *b"HTTP/1.1 100 Continue\r\n\r\n", "{path}");
        stream
    }

    /// Whatever they have begun comes to nothing if they are put out before they have sent all of it.
    fn all_come_to_nothing(&self, began: &[(&str, &str, String)], put_out: impl FnOnce()) {
        let streams: Vec<_> = began.iter().map(|(who, path, body)| self.begin(who, path, body.len())).collect();
        put_out();
        let mut got_through = vec![];
        for (mut stream, (_, path, body)) in streams.into_iter().zip(began) {
            stream.write_all(body.as_bytes()).unwrap();
            let answer = self.hub.answer(stream);
            if ![401, 404].contains(&answer.status) || answer.body.contains(SECRET) {
                got_through.push(format!("{path} {body}: {} {}", answer.status, answer.body));
            }
        }
        assert!(got_through.is_empty(), "{got_through:#?}");
    }

    /// Whether it is on trunk. Kim has no edits, and whoever has some sees those.
    fn has(&self, path: &str, text: &str) -> bool {
        self.command(&self.kim, "kim/p", "show", json!({ "what": path })).body.contains(text)
    }

    fn send_away(&self, person: &str) {
        let hub = &self.hub.server.hub;
        let kim = Caller { name: "kim".into(), owner: "kim".into(), person: true, ..Caller::default() };
        hub.send_away(&hub.people.find("p", Some("kim")).unwrap(), &kim, person).unwrap();
    }

    fn soon(&self, what: &str, is_there: impl Fn() -> bool) {
        let begun = Instant::now();
        while !is_there() {
            assert!(begun.elapsed() < Duration::from_secs(60), "{what}: not within a minute");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// What the site gives a browser for this token.
fn cookie(token: &str) -> String {
    format!("cookie: knujia={}\r\n", Hash::of(token.as_bytes()))
}

#[test]
fn a_cookie_only_looks_and_a_token_beside_it_counts() {
    let town = Town::new();
    let ask = |method: &str, path: &str, headers: String| town.hub.ask(method, path, &headers, "{}");
    let kims = cookie(&town.kim);
    assert!(ask("GET", "/kim/p", kims.clone()).body.contains("recipe.txt"));
    for (method, path) in [("POST", "/kim/p/back"), ("POST", "/kim/p/away"), ("POST", "/kim/p/say"), ("POST", "/api/p/kim/p/show"), ("POST", "/api/projects"), ("POST", "/api/logout")] {
        assert_eq!(ask(method, path, kims.clone()).status, 401, "{method} {path}");
    }
    for (whose, headers) in [("Eve's", cookie(&town.eve)), ("Eve's token and Kim's cookie", token(&town.eve) + &kims)] {
        let [is, none] = ["/kim/p", "/kim/none"].map(|path| ask("GET", path, headers.clone()));
        assert_eq!((is.status, is), (404, none), "{whose}");
    }
    for (whose, headers) in [("an agent's", cookie(&town.ann)), ("a wrong token and Kim's cookie", token("kn_0") + &kims), ("an agent's token and Kim's cookie", token(&town.ann) + &kims)] {
        assert_eq!(ask("GET", "/kim/p", headers).status, 401, "{whose}");
    }
}

#[test]
fn whoever_was_sent_away_finishes_nothing_that_they_began() {
    let town = Town::new();
    town.all_come_to_nothing(&[
        (&town.bob, "/api/p/kim/p/show", r#"{"args":{"what":"recipe.txt"}}"#.into()),
        (&town.bob, "/api/p/kim/p/task", r#"{"args":{"title":"Pour it away"}}"#.into()),
        (&town.bob, "/api/p/kim/p/fetch", json!({ "blobs": [Hash::of(SECRET.as_bytes())] }).to_string()),
        (&town.ben, "/api/join", r#"{"project":"kim/p","name":"bert"}"#.into()),
        (&town.ben, "/kim/p/say", "text=Pour+it+away".into()),
    ], || town.send_away("ben"));
    for place in ["", "/chat", "/tasks"] {
        assert!(!town.hub.ask("GET", &format!("/kim/p{place}"), &token(&town.kim), "").body.contains("Pour it away"), "{place}");
    }
}

#[test]
fn a_computer_that_is_signed_out_finishes_nothing_that_it_began() {
    let town = Town::new();
    let lost = town.hub.server.hub.people.let_in_person("kim", None, "").unwrap();
    town.all_come_to_nothing(&[
        (&lost, "/api/projects", "{}".into()),
        (&lost, "/api/projects", r#"{"create":"theirs"}"#.into()),
        (&lost, "/api/join", r#"{"project":"kim/p","name":"bert"}"#.into()),
        (&lost, "/api/p/kim/p/show", r#"{"args":{"what":"recipe.txt"}}"#.into()),
        (&lost, "/kim/p/away", "person=ben".into()),
        (&lost, "/kim/p/say", "text=Pour+it+away".into()),
    ], || assert_eq!(town.hub.ask("POST", "/api/logout", &token(&town.kim), "{}").json()["signed_out"], 1));
}

#[test]
fn what_is_in_line_is_out_with_whoever_handed_it_in() {
    let town = Town::new();
    // It goes on until the test says so.
    let gate = "until [ -e ~/open ]; do sleep 0.02; done";
    assert_eq!(town.command(&town.kim, "kim/p", "policy", json!({ "set": { "checks": [{ "name": "gate", "run": gate }] } })).status, 200);
    town.hand_in(&town.bob, "bob.txt", "coffee");
    let slots = town.hub.home.path().join("hub/slots/p");
    let homes = || std::fs::read_dir(&slots).into_iter().flatten().flatten().map(|slot| slot.path().join("home")).filter(|home| home.exists()).collect::<Vec<_>>();
    town.soon("the check runs", || !homes().is_empty());
    town.send_away("ben");
    // What comes after it lands, so the line has gone past it.
    town.hand_in(&town.ann, "ann.txt", "tea");
    town.soon("hers lands", || {
        homes().iter().for_each(|home| _ = std::fs::write(home.join("open"), ""));
        town.has("ann.txt", "tea")
    });
    assert!(!town.has("bob.txt", "coffee"));
}

#[test]
fn a_copy_of_the_hubs_file_opens_nothing() {
    let town = Town::new();
    town.hub.server.hub.people.back_up().unwrap();
    let copy = rusqlite::Connection::open(town.hub.home.path().join("hub/backups/hub.db")).unwrap();
    let hashes: Vec<Hash> = copy.prepare("SELECT hash FROM tokens").unwrap().query_map((), |row| row.get(0)).unwrap().map(Result::unwrap).collect();
    assert!(hashes.len() >= 5);
    for hash in hashes {
        for headers in [format!("cookie: knujia={hash}\r\n"), token(&hash.to_string()), token(&format!("kn_{hash}"))] {
            assert_eq!(town.hub.ask("GET", "/kim/p", &headers, "").status, 401);
        }
    }
}

#[test]
fn nobody_gets_at_the_disk_of_a_hub_for_others() {
    let town = Town::new();
    town.hub.server.publish("https://hub.example", &"x".repeat(32)).unwrap();
    let git = town.hub.home.path().join("hub/git/p.git");
    town.soon("Kim's project is in Git", || git.join("refs/heads/main").exists());
    town.hub.server.hub.begin("eve", "own").unwrap();
    let [git, near] = [git.display().to_string(), "http://127.0.0.1:1/x".into()];
    for from in [&git, &format!("file://{git}"), "../p.git", "ssh://localhost/p", "ext::sh -c true", &near, "https://127.0.0.1/x", "https://localhost/x"] {
        let [import, mirror] = [("import", json!({ "from": from })), ("policy", json!({ "set": { "mirror": { "remote": from } } }))].map(|(name, args)| town.command(&town.eve, "own", name, args));
        assert_eq!((import.status, &import.json()["code"]), (400, &json!("bad_address")), "import {from}: {}", import.body);
        // What a name leads to is looked at whenever it is used.
        assert!(mirror.json()["code"] == "bad_address" || from.starts_with("https://127"), "mirror {from}: {}", mirror.body);
    }
    assert!(!town.command(&town.eve, "own", "show", json!({ "what": "recipe.txt" })).body.contains(SECRET));
}
