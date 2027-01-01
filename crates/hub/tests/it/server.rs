//! The hub as a process, over real connections.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::routing::{get, post};
use super::world::{Agent, once_in_three};
use knujia_checks::{Ended, Slots, Stop, run};
use knujia_core::Hash;
use knujia_core::commands::Call;
use knujia_core::ids::TaskId;
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind, MemoryStore};
use knujia_core::policy::Check;
use knujia_core::wire::{Blobs, Desk, Request, Response, pack, unpack};
use knujia_hub::people::{add_person, put_in};
use knujia_hub::{Project, Topic};
use knujia_hub::server::{Person, Server, With, restore};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const SECRET: &str = "0123456789abcdef0123456789abcdef";

pub struct Running {
    pub server: Arc<Server>,
    pub at: SocketAddr,
    pub person: String,
    /// What a hub for others wants to see in each request.
    front: String,
    home: Option<tempfile::TempDir>,
    thread: Option<JoinHandle<()>>,
}

pub struct Answer {
    pub status: u16,
    pub headers: String,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("{} {:?}", self.status, String::from_utf8_lossy(&self.body)))
    }

    /// The reply of a command that went well.
    pub fn reply(&self) -> Value {
        assert_eq!(self.status, 200, "{}", String::from_utf8_lossy(&self.body));
        unpack::<Response>(&self.body).unwrap().0.reply
    }

    pub fn code(&self) -> (u16, String) {
        (self.status, self.json()["code"].as_str().unwrap_or_default().to_string())
    }
}

impl Running {
    pub fn new() -> Running {
        Running::with(With::default())
    }

    pub fn with(with: With) -> Running {
        Running::at(tempfile::tempdir().unwrap(), with)
    }

    pub fn at(home: tempfile::TempDir, with: With) -> Running {
        Running::set_up(home, with, |_| {})
    }

    fn set_up(home: tempfile::TempDir, with: With, how: impl FnOnce(&Server)) -> Running {
        let server = Arc::new(Server::open(home.path()).unwrap());
        how(&server);
        let person = server.person("kim", None).unwrap();
        Running::begin(home, server, person, with)
    }

    /// One that sleeps when nothing happens. However busy the computer is, no time goes by for it until [`Running::later`].
    fn that_sleeps(home: tempfile::TempDir, with: With, how: impl FnOnce(&Server)) -> Running {
        Running::set_up(home, with, |server| {
            server.clock.goes(Duration::ZERO);
            server.lasts(Duration::from_secs(45 * 60));
            how(server);
        })
    }

    fn later(&self, seconds: u64) {
        self.server.clock.goes(Duration::from_secs(seconds));
    }

    fn sleeps(&self) -> bool {
        self.thread.as_ref().unwrap().is_finished()
    }

    /// Whether somebody known has just done something.
    fn has_deed(&self) -> bool {
        self.server.seen.lock().deed == Some(self.server.clock.now())
    }

    /// One on the internet, where nobody has an account yet, and the link for the first one.
    pub fn public(origin: &str) -> (Running, String) {
        let (hub, code) = Running::public_at(tempfile::tempdir().unwrap(), origin);
        (hub, format!("{origin}/join/{}", code.unwrap()))
    }

    /// The same with what one has left there, and a code if still nobody is here.
    pub fn public_at(home: tempfile::TempDir, origin: &str) -> (Running, Option<String>) {
        let server = Arc::new(Server::open(home.path()).unwrap());
        server.publish(origin, SECRET).unwrap();
        let code = server.hub.people.invite_first().unwrap();
        let mut hub = Running::begin(home, server, String::new(), With { site: names(), here: None });
        hub.front = format!("knujia-front: {SECRET}\r\n");
        (hub, code)
    }

    fn begin(home: tempfile::TempDir, server: Arc<Server>, person: String, with: With) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let running = server.clone();
        let thread = Some(std::thread::spawn(move || running.run(vec![listener], with).unwrap()));
        Running { server, at, person, front: String::new(), home: Some(home), thread }
    }

    /// The cookie of the person in a browser, on a hub for others.
    fn in_a_browser(&self) -> String {
        format!("cookie: __Host-knujia={}\r\n", self.server.hub.people.let_in_person("kim", None, "browser: a Mac").unwrap())
    }

    /// Ends it, and waits until it has. The data stay.
    pub fn stop(mut self) -> tempfile::TempDir {
        self.server.end();
        self.thread.take().unwrap().join().unwrap();
        self.home.take().unwrap()
    }

    pub fn home(&self) -> &std::path::Path {
        self.home.as_ref().unwrap().path()
    }

    pub fn project(&self) -> Arc<Project> {
        self.server.hub.project("p").unwrap()
    }

    /// Sends a whole request as it is, and reads the answer.
    pub fn raw(&self, request: &[u8]) -> Option<Answer> {
        let mut stream = self.connect();
        // The hub may have refused it before it has all of it.
        _ = stream.write_all(request);
        receive(&mut BufReader::new(stream))
    }

    pub fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.at).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(300))).unwrap();
        stream
    }

    pub fn send(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> Answer {
        self.raw(&request(method, path, &format!("host: {}\r\n{}{headers}", self.at, self.front), body)).expect("an answer")
    }

    pub fn post(&self, path: &str, token: &str, body: &Value) -> Answer {
        self.send("POST", path, &format!("authorization: Bearer {token}\r\n"), body.to_string().as_bytes())
    }

    pub fn call(&self, token: &str, command: &str, args: Value) -> Answer {
        self.post(&format!("/api/p/p/{command}"), token, &json!({ "args": args }))
    }

    /// A project "p", and the token of an agent in it.
    pub fn agent(&self, name: &str) -> String {
        self.post("/api/projects", &self.person, &json!({ "create": "p" }));
        let joined = self.post("/api/join", &self.person, &json!({ "project": "p", "name": name, "model": "claude-opus-5-6" })).json();
        assert_eq!(joined["agent"], name, "{joined}");
        joined["token"].as_str().unwrap().into()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.server.end();
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

pub fn request(method: &str, path: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("{method} {path} HTTP/1.1\r\n{headers}content-length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

/// `None` if the other side hung up without an answer.
pub fn receive(stream: &mut impl BufRead) -> Option<Answer> {
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        if stream.read_line(&mut headers).ok()? == 0 {
            return None;
        }
    }
    let status = headers.split(' ').nth(1)?.parse().ok()?;
    let length = headers.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).ok()?;
    Some(Answer { status, headers, body })
}

pub fn soon(what: &str, mut is_so: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < Duration::from_secs(300), "{what} never happened");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_agent_joins_and_works() {
    let hub = Running::new();
    let about = hub.send("GET", "/api", "", b"").json();
    assert_eq!((&about["knujia"], &about["pid"]), (&json!(knujia_core::VERSION), &json!(std::process::id())));
    let ann = hub.agent("ann");
    assert_eq!(hub.post("/api/projects", &hub.person, &json!({})).json(), json!({ "projects": ["p"] }));
    assert_eq!(hub.call(&ann, "start", json!({ "what": "Paint it" })).reply()["task"], "T1 Paint it");
    assert!(hub.post("/api/p/kim/p/show", &ann, &json!({ "args": { "what": "team" } })).reply().to_string().contains("ann (you)"), "that is its whole address");
    assert_eq!(hub.project().read(|view| view.task(TaskId(1))).unwrap().agent.as_deref(), Some("ann"));
}

#[test]
fn contents_come_in_and_go_out() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let files: Vec<(Hash, Arc<[u8]>)> = ["one", "two"].iter().map(|text| (Hash::of(text.as_bytes()), text.as_bytes().into())).collect();
    let sent = hub.send("POST", "/api/p/p/blobs", &format!("authorization: Bearer {ann}\r\n"), &pack(&json!({}), &files).unwrap());
    assert_eq!(sent.json(), json!({}));
    let got = hub.post("/api/p/p/fetch", &ann, &json!({ "blobs": [files[1].0] }));
    assert_eq!(&*unpack::<Value>(&got.body).unwrap().1[&files[1].0], b"two");
    assert_eq!(hub.post("/api/p/p/fetch", &ann, &json!({ "blobs": [Hash::of(b"three")] })).status, 404);
}

/// With a key in it that isn't real, nobody in the project could seal anything any more.
#[test]
fn the_keyring_takes_one_name_of_a_key_and_nothing_else() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let send = |line: Value| hub.post("/api/p/p/keyring", &ann, &json!({ "after": 0, "line": line }));
    let (first, second) = ("0123456789abcdef".repeat(2), "a".repeat(32));
    for bad in [json!({ "x": 1 }), json!({ "key": "x" }), json!({ "key": first.to_uppercase() }), json!({ "key": format!("{first}0") }), json!({ "key": 1 }), json!({ "key": first, "x": 1 }), json!([1]), json!("x")] {
        assert_eq!(send(bad.clone()).status, 400, "{bad}");
        assert_eq!(send(json!(null)).json(), json!({ "lines": [] }));
    }
    for key in [&first, &second] {
        assert_eq!(send(json!({ "key": key })).json(), json!({ "lines": [{ "key": first }] }));
    }
    assert_eq!(hub.post("/api/p/p/keyring", &ann, &json!({ "after": 1, "line": { "key": second } })).json(), json!({ "lines": [] }));
    assert_eq!(send(json!(null)).json(), json!({ "lines": [{ "key": first }] }));
}

#[test]
fn a_token_opens_only_its_own_door() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    hub.post("/api/projects", &hub.person, &json!({ "create": "q" }));
    for (path, token, code) in [
        ("/api/p/p/show", "kn_nobody", (401, "no_access")), ("/api/p/q/show", &ann, (401, "no_access")), ("/api/projects", &ann, (403, "only_people")),
        ("/api/join", &ann, (403, "only_people")), ("/api/link", &ann, (403, "only_people")), ("/api/p/p/policy", &ann, (403, "only_people")),
        ("/api/p/p/checks", &ann, (403, "only_people")), ("/api/p/p/news", &ann, (403, "only_people")), ("/api/p/p/checks", &hub.person, (400, "bad_input")),
        ("/api/p/r/show", &hub.person, (404, "no_project")), ("/api/p/kim/r/show", &hub.person, (404, "no_project")), ("/api/p/ben/p/show", &ann, (401, "no_access")), ("/api/p/..%2fhub/show", &hub.person, (404, "no_project")),
        ("/api/p/p/dance", &ann, (404, "unknown_command")), ("/api/dance", &hub.person, (404, "not_found")), ("/api/here/save", &ann, (404, "no_keeper")),
    ] {
        assert_eq!(hub.post(path, token, &json!({})).code(), (code.0, code.1.to_string()), "{path}");
    }
    assert_eq!(hub.send("POST", "/api/p/p/show", "", b"").code().0, 401);
    // No website gets to a directory, not even with the right token.
    assert_eq!(hub.send("POST", "/api/here/save", &format!("sec-fetch-site: none\r\nauthorization: Bearer {ann}\r\n"), b"{}").code(), (403, "no_access".into()));
    assert_eq!(hub.send("POST", "/api/here/save", "", b"{}").code().0, 401);
    // An agent can't be the person.
    assert_eq!(hub.post("/api/join", &hub.person, &json!({ "project": "p", "name": "Kim" })).code(), (409, "name_taken".into()));
}

#[test]
fn two_people_work_in_one_project_until_one_of_them_is_sent_away() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let people = &hub.server.hub.people;
    people.write(|db| add_person(db, "ben")).unwrap();
    let ben = people.let_in_person("ben", None, "").unwrap();
    let join = |project: &str, name: Value| hub.post("/api/join", &ben, &json!({ "project": project, "name": name, "session": "s" })).json();
    // Until somebody puts him into it, there is no such project for him.
    assert_eq!(join("kim/p", Value::Null)["code"], "no_project");
    assert_eq!(hub.post("/api/projects", &ben, &json!({ "create": "p" })).json()["created"], "p", "everybody can have one of this name");
    let place = people.find("kim/p", Some("kim")).unwrap();
    people.write(|db| put_in(db, place.id, "ben", Some("kim"))).unwrap();
    assert_eq!(hub.post("/api/projects", &ben, &json!({})).json()["projects"], json!(["p", "kim/p"]));
    assert_eq!(join("kim/p", json!("ann"))["code"], "name_taken", "she is Kim's");
    let bob = join("kim/p", json!("bob"))["token"].as_str().unwrap().to_string();
    let show = |token: &str, project: &str| hub.post(&format!("/api/p/{project}/show"), token, &json!({ "args": {} }));
    assert!(hub.post("/api/p/kim/p/show", &bob, &json!({ "args": { "what": "team" } })).reply().to_string().contains("bob (you)"));
    assert_eq!([show(&bob, "p"), show(&bob, "ben/p"), show(&ann, "ben/p")].map(|answer| answer.code().1), ["no_access"; 3], "nothing tells whether there is one");
    let owners = hub.project().read(|view| view.column::<String>("SELECT owner FROM agents WHERE name IN ('ann', 'bob') ORDER BY name", ())).unwrap();
    assert_eq!((owners, hub.project().people().unwrap()), (vec!["kim".into(), "ben".into()], vec!["kim".into(), "ben".into()]));
    // The hub ends in the middle of it, or the disk is full. Whoever tries again does the rest too.
    hub.call(&hub.person, "policy", json!({ "set": { "approvals": 1 } })).reply();
    paints(&hub, &bob);
    people.send_away(&place, "ben").unwrap();
    assert_eq!(in_line(&hub), 1);
    let kim = people.who(&hub.person).unwrap().who.clone();
    assert!(hub.server.hub.send_away(&place, &kim, "ben").unwrap_err().is("not_found"));
    assert_eq!(in_line(&hub), 0);
    assert_eq!(show(&bob, "kim/p").code(), (401, "no_access".into()));
    assert_eq!([join("kim/p", json!("bob"))["code"].clone(), show(&ben, "kim/p").json()["code"].clone()], ["no_project", "no_project"]);
    assert_eq!(show(&ben, "p").status, 200);
    assert_eq!(show(&ann, "p").status, 200);
}

#[test]
fn tokens_outlive_the_hub_and_only_their_hashes_are_kept() {
    let hub = Running::new();
    let (ann, person) = (hub.agent("ann"), hub.person.clone());
    let home = hub.stop();
    for file in std::fs::read_dir(home.path().join("hub")).unwrap() {
        let file = file.unwrap().path();
        let data = if file.is_file() { std::fs::read(&file).unwrap() } else { vec![] };
        assert!(![&ann, &person].iter().any(|token| data.windows(20).any(|part| part == &token.as_bytes()[3..23])), "{}", file.display());
        // The hash of a token is the cookie of the site, so that isn't there either.
        assert!(![&ann, &person].iter().any(|token| data.windows(32).any(|part| part == Hash::of(token.as_bytes()).0)), "{}", file.display());
    }
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&ann, "start", json!({ "what": "x" })).status, 200);
    assert_eq!(hub.server.person("kim", Some(&person)).unwrap(), person);
    assert_ne!(hub.server.person("kim", Some(&ann)).unwrap(), ann);
}

#[test]
fn whoever_is_sent_away_waits_for_nothing_and_holds_nothing() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let people = &hub.server.hub.people;
    let place = people.find("p", Some("kim")).unwrap();
    people.write(|db| add_person(db, "ben").and_then(|()| put_in(db, place.id, "ben", Some("kim")))).unwrap();
    let ben = people.let_in_person("ben", None, "").unwrap();
    let [bob, bea] = ["bob", "bea"].map(|name| hub.post("/api/join", &ben, &json!({ "project": "kim/p", "name": name })).json()["token"].as_str().unwrap().to_string());
    let call = |who: &str, command: &str, args: Value| hub.post(&format!("/api/p/kim/p/{command}"), who, &json!({ "args": args }));
    // The second one can only begin when his is done, so she waits.
    hub.call(&hub.person, "task", json!({ "title": "Paint it" })).reply();
    hub.call(&hub.person, "task", json!({ "title": "Hang it up", "needs": ["T1"] })).reply();
    assert_eq!(call(&bob, "start", json!({})).reply()["task"], "T1 Paint it");
    let [kims, bens] = ["kim", "ben"].map(|name| people.who(if name == "kim" { &hub.person } else { &ben }).unwrap().who.clone());
    let bens_place = people.find("kim/p", Some("ben")).unwrap();
    assert!(hub.server.hub.send_away(&bens_place, &bens, "kim").unwrap_err().is("only_owner"));
    let begun = Instant::now();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| call(&bea, "start", json!({})));
        while hub.project().read(|view| view.value::<i64>("SELECT 1 FROM agents WHERE name = 'bea' AND seen > at", ())).unwrap().is_none() && begun.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        hub.server.hub.send_away(&place, &kims, "ben").unwrap();
        assert_eq!(waiting.join().unwrap().code(), (401, "no_access".into()));
    });
    hub.project().let_pass(Duration::from_secs(20));
    hub.project().tick().unwrap();
    assert!(hub.call(&ann, "start", json!({})).reply()["task"].as_str().unwrap().contains("Paint it"), "it is free");
}

/// An agent hands something in.
fn paints(hub: &Running, token: &str) {
    let hash = Hash::of(b"red");
    let edits = [("wall.txt".to_string(), Some(FileRef { kind: Kind::File, hash }))].into_iter().collect();
    let desk = Desk { workspace: None, tree: *EMPTY_TREE, stamp: 1, turn: 1, edits, ..Desk::default() };
    let work = Request { args: json!({ "summary": "It is red", "why": "They like red." }), desk: Some(desk), ..Request::default() };
    let handed = hub.send("POST", "/api/p/kim/p/land", &format!("authorization: Bearer {token}\r\n"), &pack(&work, &[(hash, b"red"[..].into())]).unwrap());
    assert_eq!(handed.status, 200);
}

fn in_line(hub: &Running) -> i64 {
    hub.project().read(|view| view.value("SELECT count(*) FROM submissions WHERE state = 'open'", ())).unwrap().unwrap()
}

#[test]
fn sending_somebody_away_that_goes_wrong_can_be_done_again() {
    let hub = Running::new();
    hub.agent("ann");
    let people = &hub.server.hub.people;
    let place = people.find("p", Some("kim")).unwrap();
    people.write(|db| add_person(db, "ben").and_then(|()| put_in(db, place.id, "ben", Some("kim")))).unwrap();
    let ben = people.let_in_person("ben", None, "").unwrap();
    let bob = hub.post("/api/join", &ben, &json!({ "project": "kim/p", "name": "bob" })).json()["token"].as_str().unwrap().to_string();
    let who = |token: &str| people.who(token).unwrap().who.clone();
    let (kim, ben, bobs) = (who(&hub.person), who(&ben), who(&bob));
    // So that it stays in line.
    hub.call(&hub.person, "policy", json!({ "set": { "approvals": 1 } })).reply();
    paints(&hub, &bob);
    assert_eq!(in_line(&hub), 1);
    let project = hub.project();
    project.write(|tx| tx.run("CREATE TRIGGER full BEFORE UPDATE ON submissions BEGIN SELECT RAISE(ABORT, 'the disk is full'); END", ()).map(drop)).unwrap();
    for by in [&kim, &ben] {
        assert!(!hub.server.hub.send_away(&place, by, "ben").unwrap_err().is("not_found"));
        assert_eq!((people.team(place.id).unwrap().len(), in_line(&hub)), (2, 1), "all of it or nothing");
    }
    project.write(|tx| tx.run("DROP TRIGGER full", ()).map(drop)).unwrap();
    hub.server.hub.send_away(&place, &ben, "ben").unwrap();
    assert_eq!((people.team(place.id).unwrap().len(), in_line(&hub)), (1, 0));
    assert_eq!(project.members().unwrap().len(), 1, "nobody stands there as if they were still at work");
    // They had been let through before that, and only now it is their turn to write.
    let say = Call::read("say", json!({ "text": "Pour it away" })).unwrap();
    assert!(project.call(&bobs, "", &say, None, &Blobs::default()).err().unwrap().is("no_access"));
    assert!(project.on_the_site(&ben, &say).unwrap_err().is("no_access"));
    project.on_the_site(&kim, &say).unwrap();
}

#[test]
fn whoever_names_addresses_that_never_answer_stops_nobody_else() {
    let hub = Running::new();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let running = Arc::new(std::sync::Mutex::new(vec![]));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let begin = |who: &'static str| {
        let (server, running, gate) = (hub.server.clone(), running.clone(), gate.clone());
        runtime.spawn(async move {
            let handle = tokio::runtime::Handle::current();
            let work = move || {
                running.lock().unwrap().push(who);
                _ = handle.block_on(gate.acquire()).unwrap();
                Ok(())
            };
            server.far(who.into(), work).await.unwrap();
        })
    };
    let has = |who: &str| running.lock().unwrap().iter().filter(|name| **name == who).count();
    let mut all: Vec<_> = (0..20).map(|_| begin("eve")).collect();
    soon("eve's", || has("eve") == 1);
    all.extend(["ben", "zoe", "kim"].map(&begin));
    soon("that of the others", || ["ben", "zoe", "kim"].iter().all(|who| has(who) == 1));
    assert_eq!(has("eve"), 1);
    hub.call(&hub.agent("ann"), "show", json!({})).reply();
    gate.add_permits(1000);
    all.into_iter().for_each(|one| runtime.block_on(one).unwrap());
    assert_eq!(has("eve"), 20);
}

#[test]
fn what_somebody_who_is_sent_away_has_in_line_or_on_its_way_does_nothing() {
    let hub = Running::new();
    hub.agent("ann");
    let people = &hub.server.hub.people;
    let place = people.find("p", Some("kim")).unwrap();
    people.write(|db| add_person(db, "ben").and_then(|()| put_in(db, place.id, "ben", Some("kim")))).unwrap();
    let ben = people.let_in_person("ben", None, "").unwrap();
    let bob = hub.post("/api/join", &ben, &json!({ "project": "kim/p", "name": "bob" })).json()["token"].as_str().unwrap().to_string();
    let call = |command: &str, args: Value| hub.post(&format!("/api/p/kim/p/{command}"), &bob, &json!({ "args": args }));
    // What he has done waits for a review.
    hub.call(&hub.person, "policy", json!({ "set": { "approvals": 1 } })).reply();
    paints(&hub, &bob);
    assert_eq!(in_line(&hub), 1);
    // Two requests of his that take long to arrive.
    let slow = [("show", json!({})), ("task", json!({ "title": "Pour the coffee away" }))].map(|(command, args)| {
        let whole = request("POST", &format!("/api/p/kim/p/{command}"), &format!("authorization: Bearer {bob}\r\n"), json!({ "args": args }).to_string().as_bytes());
        let mut stream = hub.connect();
        stream.write_all(&whole[..whole.len() - 3]).unwrap();
        (stream, whole[whole.len() - 3..].to_vec())
    });
    // This one began later, so the hub has most likely seen the others too.
    call("show", json!({})).reply();
    // He leaves by himself, as everybody can.
    let himself = people.who(&ben).unwrap().who.clone();
    hub.server.hub.send_away(&people.find("kim/p", Some("ben")).unwrap(), &himself, "ben").unwrap();
    for (mut stream, rest) in slow {
        stream.write_all(&rest).unwrap();
        assert_eq!(receive(&mut BufReader::new(stream)).unwrap().code(), (401, "no_access".into()));
    }
    assert_eq!(in_line(&hub), 0);
    assert_eq!(hub.project().read(|view| view.value::<i64>("SELECT count(*) FROM tasks WHERE title LIKE 'Pour%'", ())).unwrap(), Some(0));
}

/// Somebody is at something that something else waits for.
pub fn others_wait_for(hub: &Running, by: &str) {
    hub.call(&hub.person, "task", json!({ "tasks": ["Make a garden", { "title": "Plant", "needs": "T1" }] })).reply();
    assert_eq!(hub.call(by, "start", json!({})).reply()["task"], "T1 Make a garden");
}

#[test]
fn whoever_waits_gets_it_as_soon_as_it_is_there() {
    // Nobody waits longer than 50 seconds, so whoever wasn't told would find it by then too.
    assert!(once_in_three(|| {
        let begun = Instant::now();
        waits_and_gets_it();
        begun.elapsed() < Duration::from_secs(45)
    }));
}

fn waits_and_gets_it() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    let start = |who: &str| hub.call(who, "start", json!({})).reply();
    assert_eq!(start(&ann)["next"], super::world::DONE, "nobody is at anything");
    others_wait_for(&hub, &ben);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| start(&ann));
        std::thread::sleep(Duration::from_millis(50));
        hub.call(&ben, "task", json!({ "task": "T1", "tasks": [{ "title": "Dig" }] })).reply();
        assert_eq!(waiting.join().unwrap()["task"], "T3 Dig");
    });
    // That nothing more comes is worth knowing too.
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| start(&ben));
        std::thread::sleep(Duration::from_millis(50));
        for task in ["T2", "T1"] {
            hub.call(&hub.person, "task", json!({ "task": task, "state": "cancelled", "note": "It rains." })).reply();
        }
        assert_eq!(waiting.join().unwrap()["next"], super::world::DONE);
    });
}

#[test]
fn whoever_hangs_up_waits_no_longer() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    others_wait_for(&hub, &hub.agent("ben"));
    let project = hub.project();
    let waits = || project.memory.bell.waits(&Topic::Inbox("ann".into()));
    let mut stream = hub.connect();
    stream.write_all(&request("POST", "/api/p/p/start", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), b"{}")).unwrap();
    soon("the wait", waits);
    drop(stream);
    soon("the end of it", || !waits());
    // What comes now is for whoever asks next.
    hub.call(&hub.person, "task", json!({ "title": "Dig" })).reply();
    assert_eq!(hub.call(&ann, "start", json!({})).reply()["task"], "T3 Dig");
}

#[test]
fn the_same_call_again_does_nothing_twice() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let task = || hub.send("POST", "/api/p/p/task", &format!("authorization: Bearer {ann}\r\nx-knujia-call: c1\r\n"), br#"{"args":{"title":"Dig"}}"#).reply();
    assert_eq!(task(), task());
    assert!(hub.project().read(|view| view.task(TaskId(2))).is_err());
}

#[test]
fn news_comes_again_until_its_answer_has_arrived() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    hub.call(&ann, "say", json!({ "to": "ben", "text": "Hi." }));
    let save = |headers: &str| {
        let reply = hub.send("POST", "/api/p/p/save", &format!("authorization: Bearer {ben}\r\n{headers}"), b"").reply();
        // Meanwhile a minute goes by.
        hub.project().write(|tx| tx.run("UPDATE receipts SET at = at - 60000", ())).unwrap();
        reply["news"].as_array().map_or(0, Vec::len)
    };
    assert_eq!(save("x-knujia-call: c1\r\n"), 1);
    assert_eq!(save("x-knujia-call: c2\r\n"), 1, "nobody has said that c1 has arrived");
    assert_eq!(save("x-knujia-call: c3\r\nx-knujia-got: c1,c2\r\n"), 0);
    assert_eq!(save("x-knujia-call: c4\r\n"), 0);
}

#[test]
fn a_hub_that_ends_sends_those_who_wait_to_the_next_one() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let home = hub.home.as_ref().unwrap().path().to_path_buf();
    assert!(Server::open(&home).err().unwrap().is("already_running"));
    assert_eq!(std::fs::read_to_string(home.join("hub/hub.pid")).unwrap().trim(), std::process::id().to_string());
    others_wait_for(&hub, &hub.agent("ben"));
    let mut waiting = hub.connect();
    waiting.write_all(&request("POST", "/api/p/p/start", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), b"{}")).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let idle = hub.connect();
    let begun = Instant::now();
    let home = hub.stop();
    assert!(begun.elapsed() < Duration::from_secs(300), "{:?}", begun.elapsed());
    assert!(receive(&mut BufReader::new(waiting)).is_none());
    assert_eq!(BufReader::new(idle).read(&mut [0]).unwrap_or(0), 0);
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&ann, "start", json!({ "what": "x" })).status, 200);
}

/// Whoever finds the file locked ends the process in it.
#[test]
fn a_number_from_before_a_crash_is_never_in_a_file_that_is_locked() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("hub/hub.pid");
    std::fs::create_dir(home.path().join("hub")).unwrap();
    std::fs::write(&path, "1\n").unwrap();
    let old = std::fs::File::open(&path).unwrap();
    let _hub = Server::open(home.path()).unwrap();
    old.try_lock().unwrap();
    assert!(std::fs::File::open(&path).unwrap().try_lock().is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), std::process::id().to_string());
}

/// What somebody gets who opens a link that signs in: the cookie, and the token.
pub fn signed_in(answer: &Answer) -> (String, String) {
    let cookie = answer.headers.lines().find_map(|line| line.strip_prefix("set-cookie: ")).unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"), "{cookie}");
    let page = String::from_utf8_lossy(&answer.body);
    let token = page.split('"').find(|part| part.starts_with("kn_")).unwrap();
    (format!("cookie: a=b; {}\r\n", cookie.split(';').next().unwrap()), token.into())
}

#[test]
fn a_link_signs_in_a_browser_once() {
    let hub = Running::with(With { site: names(), here: None });
    let page = |headers: &str| String::from_utf8(hub.send("GET", "/", headers, b"").body).unwrap();
    assert_eq!(page(""), "nobody");
    let link = || hub.post("/api/link", &hub.person, &json!({})).json()["url"].as_str().unwrap().to_string();
    let first = link();
    let (cookie, token) = signed_in(&hub.send("GET", &first, "", b""));
    assert_eq!((page(&cookie).as_str(), page(&format!("authorization: Bearer {token}\r\n")).as_str()), ("kim", "kim"));
    let again = hub.send("GET", &first, "", b"");
    assert!(again.status == 303 && !again.headers.contains("set-cookie"));
    // The next link brings both anew, and those from before are good for nothing any more.
    let (next, _) = signed_in(&hub.send("GET", &link(), &cookie, b""));
    assert_eq!((page(&next).as_str(), page(&cookie).as_str()), ("kim", "nobody"));
    assert_eq!(hub.post("/api/projects", &token, &json!({})).status, 401);
    assert_eq!(hub.post("/api/projects", &hub.person, &json!({})).status, 200);
}

#[test]
fn a_link_of_somebody_else_takes_nobody_out_of_their_browser() {
    let hub = Running::with(With { site: names(), here: None });
    let page = |headers: &str| String::from_utf8(hub.send("GET", "/", headers, b"").body).unwrap();
    let people = &hub.server.hub.people;
    people.write(|db| add_person(db, "eve")).unwrap();
    let eve = people.let_in_person("eve", None, "").unwrap();
    let link = |by: &str| hub.post("/api/link", by, &json!({})).json()["url"].as_str().unwrap().to_string();
    let (kims, _) = signed_in(&hub.send("GET", &link(&hub.person), "", b""));
    let eves = link(&eve);
    for site in ["cross-site", "same-site"] {
        let answer = hub.send("GET", &eves, &format!("{kims}sec-fetch-site: {site}\r\n"), b"");
        assert!(answer.status == 303 && !answer.headers.contains("set-cookie"), "{site}");
    }
    // Eve is at this browser herself. It is hers now, and Kim's token is still good elsewhere.
    let (now, _) = signed_in(&hub.send("GET", &eves, &format!("{kims}sec-fetch-site: none\r\n"), b""));
    assert_eq!((page(&now).as_str(), page(&kims).as_str()), ("eve", "kim"));
}

/// A site that says who somebody is.
pub fn names() -> Router {
    let name = |person: axum::Extension<Person>| async move { person.0.0.map_or("nobody".into(), |who| who.name) };
    Router::new().route("/", get(name).post(name)).route("/ana/{project}/{what}", post(name))
}

#[test]
fn whoever_has_only_the_cookie_can_look_and_nothing_else() {
    let hub = Running::with(With { site: names(), here: None });
    hub.agent("ann");
    let link = hub.post("/api/link", &hub.person, &json!({})).json()["url"].as_str().unwrap().to_string();
    let (cookie, token) = signed_in(&hub.send("GET", &link, "", b""));
    let value = cookie.trim().rsplit('=').next().unwrap();
    assert!(!cookie.contains(&token));
    // A program can say whatever it wants, so it doesn't help to look at where a request comes from.
    let ours = format!("origin: http://{}\r\nsec-fetch-site: same-origin\r\n", hub.at);
    for headers in [cookie.clone(), format!("{cookie}{ours}"), format!("{cookie}{ours}authorization: Bearer {value}\r\n")] {
        assert_eq!(hub.send("POST", "/", &headers, b"").body, b"nobody", "{headers}");
        for path in ["/api/p/p/task", "/api/p/p/show", "/api/projects", "/api/link", "/api/code"] {
            assert_eq!(hub.send("POST", path, &headers, b"{}").status, 401, "{path} {headers}");
        }
    }
    assert_eq!(hub.send("POST", "/", &format!("authorization: Bearer {token}\r\n"), b"").body, b"kim");
    // A name that leads to this computer for a moment.
    let elsewhere = hub.raw(&request("GET", "/", &format!("host: evil.example\r\n{cookie}"), b"")).unwrap();
    assert_eq!(elsewhere.status, 421);
}


#[test]
fn an_open_page_gets_its_news_straight_from_the_hub_with_a_ticket_for_once() {
    let news = async || ([("content-type", "text/event-stream")], "data: 1");
    let hub = Running::with(With { site: names().route("/live", get(news)), here: None });
    hub.server.publish("https://hub.example", SECRET).unwrap();
    let front = format!("knujia-front: {SECRET}\r\nknujia-at: https://straight.example\r\n");
    let cookie = hub.in_a_browser();
    let asks = |headers: &str| hub.send("GET", "/live?since=1", &format!("accept: text/event-stream\r\n{headers}"), b"");
    let to = |answer: &Answer| answer.headers.lines().find_map(|line| line.strip_prefix("location: https://straight.example").map(String::from));
    // Nobody hears that address whom the hub doesn't know, and the front has to say it.
    assert_eq!(to(&asks(&front)), None);
    assert_eq!(asks(&format!("knujia-front: {SECRET}\r\n{cookie}")).body, b"data: 1");
    // A ticket is for news, and for nothing else that somebody could read or take away with it.
    assert_eq!(to(&hub.send("GET", "/", &format!("accept: text/event-stream\r\n{front}{cookie}"), b"")), None);
    let sent = asks(&format!("{front}{cookie}"));
    let there = to(&sent).unwrap();
    assert!(sent.status == 307 && there.starts_with("/live?since=1&ticket="), "{there}");
    let answer = hub.send("GET", &there, "", b"");
    assert_eq!((answer.status, &answer.body[..]), (200, &b"data: 1"[..]));
    assert!(answer.headers.contains("access-control-allow-origin: https://hub.example\r\n"), "{}", answer.headers);
    assert_eq!(hub.send("GET", &there, "", b"").status, 421, "it was good once");
    // It opens what it was given for, wherever somebody takes it.
    let other = to(&asks(&format!("{front}{cookie}"))).unwrap().replace("/live?since=1&", "/?");
    assert_eq!(hub.send("GET", &other, "", b"").body, b"data: 1");
}

#[test]
fn a_hub_for_others_runs_nobodys_checks() {
    let hub = Running::new();
    hub.server.publish("https://hub.example", SECRET).unwrap();
    hub.agent("ann");
    let project = hub.project();
    let (mark, elsewhere) = (hub.home.as_ref().unwrap().path().join("mark"), tempfile::tempdir().unwrap());
    let rules = json!({ "checks": [{ "name": "test", "run": format!("touch '{0}' '{1}/mark'", mark.display(), elsewhere.path().display()) }] });
    project.set_policy(project.policy().with(rules.as_object().unwrap()).unwrap()).unwrap();
    let mut ann = Agent::new(&project, knujia_hub::Caller { name: "ann".into(), ..Default::default() });
    ann.write("a.txt", "a\n");
    ann.land("Something");
    soon("somebody says why it waits", || project.trouble().is_some_and(|says| says.contains("waits for a computer")));
    let said = ann.land("Something")["held_up"].to_string();
    assert!(said.contains("waits for a computer"), "{said}");
    assert!(!mark.exists() && !elsewhere.path().join("mark").exists() && !hub.home.as_ref().unwrap().path().join("hub/slots").exists());
}

#[test]
fn a_stranger_holds_no_place_for_long_and_who_has_a_token_does() {
    let hub = Running::new();
    hub.server.publish("https://hub.example", SECRET).unwrap();
    let ann = hub.agent("ann");
    let ours = request("POST", "/api/p/p/show", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), b"{}");
    let mut agent = BufReader::new(hub.connect());
    agent.get_mut().write_all(&ours).unwrap();
    assert_eq!(receive(&mut agent).unwrap().status, 200);
    let half = |text: String| {
        let mut stream = hub.connect();
        stream.write_all(text.as_bytes()).unwrap();
        let begun = Instant::now();
        // It is over, and not only this read.
        _ = std::io::copy(&mut stream, &mut std::io::sink());
        begun.elapsed()
    };
    let login = |head: &str| format!("POST /api/login HTTP/1.1\r\nhost: x\r\n{head}content-length: 100\r\n\r\n{{");
    std::thread::scope(|s| {
        let all = ["GET / HTTP/1.1\r\nhost: x\r\n".to_string(), login(""), login(&format!("knujia-front: {SECRET}\r\n"))];
        for held in all.map(|text| s.spawn(|| half(text))) {
            assert!(held.join().unwrap() < Duration::from_secs(20), "for others a minute is too long");
        }
    });
    std::thread::sleep(Duration::from_millis(500));
    agent.get_mut().write_all(&ours).unwrap();
    assert_eq!(receive(&mut agent).unwrap().status, 200);
}

#[test]
fn whoever_gets_an_answer_before_all_is_read_still_hears_it() {
    let hub = Running::with(With { site: names(), here: None });
    let large = vec![b'x'; 3 << 20];
    std::thread::scope(|s| {
        for path in ["/", "/nowhere", "/api/p/p/show"] {
            let (hub, large) = (&hub, &large);
            s.spawn(move || (0..10).for_each(|_| assert!([200, 401, 404].contains(&hub.send("POST", path, "", large).status), "{path}")));
        }
    });
}

#[test]
fn a_hub_for_others_opens_only_to_what_stands_in_front_of_it() {
    let hub = Running::with(With { site: names(), here: None });
    for (origin, front) in [("http://hub.example", SECRET), ("https://hub.example/", SECRET), ("https://", SECRET), ("https://a\"b", SECRET), ("https://[::1]", SECRET), ("https://hub.example", "short")] {
        assert!(hub.server.publish(origin, front).is_err(), "{origin} {front}");
    }
    assert_eq!(hub.server.hub.origin(), None);
    hub.server.publish("https://hub.example", SECRET).unwrap();
    assert_eq!(hub.server.hub.origin(), Some("https://hub.example"));

    let ann = hub.agent("ann");
    // What stands in front sees by itself that we have given this out.
    let (begin, seal) = ann.rsplit_once('_').unwrap().1.split_at(8);
    assert!(Hash::of(format!("wakes {SECRET} {begin}").as_bytes()).to_string().starts_with(seal) && seal.len() == 24, "{ann}");
    let link = || hub.post("/api/link", &hub.person, &json!({})).json()["url"].as_str().unwrap().to_string();
    let front = format!("knujia-front: {SECRET}\r\n");
    let knows = |pass: &str| hub.send("GET", "/api", &format!("{front}knujia-wakes: {pass}\r\n"), b"").json();
    assert_eq!(knows(&format!("{begin}{seal}")), json!({ "knujia": knujia_core::VERSION, "strangers": true, "known": true }));
    assert_eq!([knows(""), knows(&format!("{begin}{}", seal.replace(|c| c != '0', "0")))].map(|said| said["known"].clone()), [false, false], "nobody who is in has that");
    // Without the secret only a token opens something, and nothing says that somebody is near or that it is ours.
    for past in ["", "knujia-front: \r\n", "knujia-front: 1123456789abcdef0123456789abcdef\r\n", "x-forwarded-host: hub.example\r\nx-forwarded-for: 127.0.0.1\r\n"] {
        assert_eq!(["/", &link(), "/api"].map(|path| hub.send("GET", path, past, b"").status), [421, 421, 401], "{past}");
        assert_eq!(hub.send("POST", "/api/login", past, json!({ "code": "123456" }).to_string().as_bytes()).status, 401);
        let with_token = format!("{past}authorization: Bearer {ann}\r\n");
        assert_eq!(hub.send("POST", "/api/here/save", &with_token, b"{}").status, 403);
        assert_eq!(hub.send("GET", "/", &with_token, b"").status, 421);
        assert_eq!(hub.send("POST", "/api/p/p/show", &with_token, b"{}").status, 200);
    }
    let code = link().strip_prefix("/in/").unwrap().to_string();
    let answer = hub.send("POST", "/api/door/in", &format!("{front}origin: https://hub.example\r\n"), json!({ "code": code }).to_string().as_bytes());
    assert!(hub.send("GET", "/", &front, b"").headers.contains("strict-transport-security: max-age=31536000"));
    assert!(answer.headers.contains("set-cookie: __Host-knujia=") && answer.headers.contains("; Secure"), "{}", answer.headers);
    let cookie = answer.headers.lines().find_map(|line| line.strip_prefix("set-cookie: ")?.split_once(';')).map(|(cookie, _)| format!("cookie: {cookie}\r\n")).unwrap();
    // However often somebody comes in, they are one.
    assert!(answer.headers.contains(&format!("set-cookie: __Host-knujia-wakes={begin}{seal}; ")), "{}", answer.headers);
    assert_eq!(hub.send("GET", "/", &format!("{front}{cookie}"), b"").body, b"kim");
    // One that another website with the same ending could have set.
    assert_eq!(hub.send("GET", "/", &format!("{front}{}", cookie.replace("__Host-", "")), b"").body, b"nobody");
    assert_eq!(hub.send("POST", "/api/login", &front, json!({ "code": "123456" }).to_string().as_bytes()).status, 403, "everybody could guess them");
}

#[test]
fn a_new_secret_in_front_puts_everybody_out() {
    let hub = Running::with(With { site: names(), here: None });
    hub.server.publish("https://hub.example", SECRET).unwrap();
    let (ann, cookie) = (hub.agent("ann"), hub.in_a_browser());
    // Nobody has used these yet.
    let [line, invitation] = ["computer", "invite"].map(|what| {
        let said = hub.send("POST", &format!("/api/door/{what}"), &format!("knujia-front: {SECRET}\r\nauthorization: Bearer {}\r\n", hub.person), br#"{"project":"p"}"#);
        said.json().to_string().split(['/', ' ', '"']).find(|word| word.len() > 48).unwrap().to_string()
    });
    let mut home = hub.stop();
    for (secret, who, statuses) in [(SECRET.replace('0', "f"), "nobody", [401, 403, 410]), (SECRET.into(), "kim", [200; 3])] {
        let server = Arc::new(Server::open(home.path()).unwrap());
        server.publish("https://hub.example", &secret).unwrap();
        let mut hub = Running::begin(home, server, String::new(), With { site: names(), here: None });
        // Programs go past what stands in front of the hub.
        let works = hub.call(&ann, "show", json!({})).status;
        hub.front = format!("knujia-front: {secret}\r\n");
        assert_eq!(String::from_utf8_lossy(&hub.send("GET", "/", &cookie, b"").body), who);
        let comes_in = [("/api/login", json!({ "code": line })), ("/api/door/in", json!({ "invitation": invitation, "name": "eve" }))].map(|(path, what)| hub.post(path, "", &what).status);
        assert_eq!([works, comes_in[0], comes_in[1]], statuses);
        home = hub.stop();
    }
}

#[test]
fn a_hub_sleeps_when_nothing_happens_and_whoever_waits_hears_that_there_is_nothing() {
    let hub = Running::that_sleeps(tempfile::tempdir().unwrap(), With::default(), |_| {});
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    // The second one can only begin when his is done, so she waits.
    hub.call(&hub.person, "task", json!({ "title": "Paint it" })).reply();
    hub.call(&hub.person, "task", json!({ "title": "Hang it up", "needs": ["T1"] })).reply();
    assert_eq!(hub.call(&ben, "start", json!({})).reply()["task"], "T1 Paint it");
    std::thread::scope(|s| {
        let waits = s.spawn(|| hub.call(&ann, "start", json!({})).reply());
        soon("she waits", || hub.project().memory.bell.waits(&Topic::Tasks));
        // As long as somebody does something it stays, although this is longer than it needs to fall asleep.
        for _ in 0..3 {
            hub.later(100);
            assert_eq!(hub.call(&ann, "show", json!({})).status, 200);
        }
        assert!(hub.server.stays().is_some() && !hub.sleeps() && !waits.is_finished());
        // Whoever only looks by itself doesn't keep it awake.
        hub.later(100);
        let look = format!("host: x\r\nknujia-quiet: 1\r\nauthorization: Bearer {ann}\r\n");
        assert_eq!(hub.send("POST", "/api/p/p/show", &look, b"{}").status, 200);
        hub.later(30);
        soon("it sleeps", || hub.sleeps());
        let heard = waits.join().unwrap();
        assert!(heard["nothing"].is_string() && heard["next"].as_str().unwrap().starts_with("Stop here."), "{heard}");
    });
}

#[test]
fn an_agent_that_only_waits_is_no_stranger_and_no_reason_to_stay_awake() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    hub.call(&hub.person, "task", json!({ "title": "Paint it" })).reply();
    hub.call(&hub.person, "task", json!({ "title": "Hang it up", "needs": ["T1"] })).reply();
    hub.call(&ben, "start", json!({})).reply();
    let hub = Running::that_sleeps(hub.stop(), With::default(), |_| {});
    std::thread::scope(|s| {
        let waits = s.spawn(|| hub.call(&ann, "start", json!({})).reply());
        soon("she waits", || hub.server.hub.open.memory("p").bell.waits(&Topic::Tasks));
        hub.later(31);
        soon("it sleeps", || hub.sleeps());
        assert!(waits.join().unwrap()["next"].as_str().unwrap().starts_with("Stop here."));
    });
    assert!(!hub.stop().path().join("hub/visits.json").exists());
}

#[test]
fn nothing_sleeps_over_what_takes_long_to_arrive() {
    let hub = Running::that_sleeps(tempfile::tempdir().unwrap(), With::default(), |_| {});
    let ann = hub.agent("ann");
    let (mut stream, all) = (hub.connect(), hub.server.room.available_permits());
    stream.write_all(format!("POST /api/p/p/blobs HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {ann}\r\ncontent-length: 100000\r\n\r\n").as_bytes()).unwrap();
    soon("it listens", || hub.server.room.available_permits() < all);
    let mut sent = 0;
    for _ in 0..3 {
        hub.later(100);
        soon("it is a deed", || {
            stream.write_all(b"x").unwrap();
            sent += 1;
            hub.has_deed()
        });
    }
    assert!(hub.server.stays().is_some());
    stream.write_all(&vec![b'x'; 100_000 - sent]).unwrap();
    assert_eq!(receive(&mut BufReader::new(stream)).unwrap().status, 400);
}

#[test]
fn nothing_sleeps_over_what_somebody_takes_away_slowly() {
    const SIZE: usize = 24 << 20;
    let site = Router::new().route("/file", get(async || vec![b'x'; SIZE]));
    let hub = Running::that_sleeps(tempfile::tempdir().unwrap(), With { site, here: None }, |server| server.publish("https://hub.example", SECRET).unwrap());
    let front = format!("knujia-front: {SECRET}\r\n");
    let begins = |who: &str| {
        let mut stream = hub.connect();
        stream.write_all(&request("GET", "/file", &format!("host: x\r\n{front}{who}"), b"")).unwrap();
        stream.read_exact(&mut [0; 64 << 10]).unwrap();
        stream
    };
    // A stranger takes what they want, and that is no deed.
    let mut stream = begins("");
    stream.read_exact(&mut vec![0; SIZE / 2]).unwrap();
    assert!(hub.server.seen.lock().deed.is_none());
    drop(stream);
    let mut stream = begins(&hub.in_a_browser());
    soon("it is on its way", || hub.has_deed());
    for _ in 0..3 {
        hub.later(100);
        soon("it is a deed", || stream.read_exact(&mut [0; 64 << 10]).is_ok() && hub.has_deed());
    }
    assert!(hub.server.stays().is_some());
}

#[test]
fn nothing_sleeps_while_the_hub_brings_something_onto_trunk() {
    let hub = Running::that_sleeps(tempfile::tempdir().unwrap(), With::default(), |_| {});
    hub.agent("ann");
    // No line of a project says here in between that it is done.
    let memory = hub.server.hub.open.memory("q");
    let lands = |is_so| memory.lands.store(is_so, std::sync::atomic::Ordering::Relaxed);
    lands(true);
    hub.later(600);
    assert!(hub.server.stays().is_some());
    lands(false);
    soon("it sleeps", || hub.sleeps());
}

#[test]
fn strangers_have_a_hub_awake_only_so_long_on_a_day() {
    let begin = |home| Running::that_sleeps(home, With::default(), |server| server.publish("https://hub.example", SECRET).unwrap());
    let may_come = |hub: &Running| hub.send("GET", "/api", &format!("knujia-front: {SECRET}\r\n"), b"").json()["strangers"].clone();
    let sleeps = |hub: Running, after: u64| {
        hub.later(after);
        soon("it sleeps", || hub.sleeps());
        hub.stop()
    };
    let hub = begin(tempfile::tempdir().unwrap());
    assert_eq!(may_come(&hub), true);
    let home = sleeps(hub, 31);
    let file = home.path().join("hub/visits.json");
    let awake = || serde_json::from_slice(&std::fs::read(&file).unwrap()).map(|(day, seconds, ..): (i64, u64, u64, u64)| (day, seconds)).unwrap();
    let (day, seconds) = awake();
    assert!(seconds > 0);
    std::fs::write(&file, json!([day, 1800, 0, 0]).to_string()).unwrap();
    let hub = begin(home);
    assert_eq!(may_come(&hub), false);
    // Somebody known comes all the same, and that is nobody's visit.
    hub.agent("ann");
    let people = &hub.server.hub.people;
    let code = people.invite(&people.find("p", Some("kim")).unwrap(), "kim", None).unwrap();
    let home = sleeps(hub, 121);
    assert_eq!(awake(), (day, 1800));
    // Nor is it when somebody opens an invitation.
    let hub = begin(home);
    hub.send("GET", &format!("/join/{code}"), &format!("knujia-front: {SECRET}\r\n"), b"");
    // But it isn't a deed, or they could keep it awake for all the days that it is good for.
    assert!(hub.server.seen.lock().deed.is_none());
    let home = sleeps(hub, 31);
    assert_eq!(awake(), (day, 1800));
    // Yesterday is over.
    std::fs::write(&file, json!([day - 1, 1800, 0, 0]).to_string()).unwrap();
    assert_eq!(may_come(&begin(home)), true);
}

#[test]
fn whoever_was_sent_away_from_everything_is_a_stranger_and_keeps_nothing_awake() {
    let hub = Running::that_sleeps(tempfile::tempdir().unwrap(), With { site: names(), here: None }, |server| server.publish("https://hub.example", SECRET).unwrap());
    hub.agent("ann");
    let people = &hub.server.hub.people;
    people.write(|db| add_person(db, "eve")).unwrap();
    let (eve, place) = (people.let_in_person("eve", None, "").unwrap(), people.find("p", Some("kim")).unwrap());
    people.write(|db| put_in(db, place.id, "eve", Some("kim"))).unwrap();
    // What she and her browser do all the time, and whether that is a deed for the hub and she is somebody for the front.
    let comes = || {
        {
            let mut seen = hub.server.seen.lock();
            (seen.is_known, seen.deed) = (false, None);
        }
        let pass = eve.rsplit_once('_').unwrap().1;
        let said = hub.send("GET", "/api", &format!("knujia-front: {SECRET}\r\nknujia-wakes: {pass}\r\n"), b"").json()["known"].clone();
        for (method, path) in [("GET", "/"), ("POST", "/api/projects")] {
            assert_eq!(hub.send(method, path, &format!("knujia-front: {SECRET}\r\nauthorization: Bearer {eve}\r\n"), b"{}").status, 200, "{path}");
        }
        let seen = hub.server.seen.lock();
        (said, seen.is_known, seen.deed.is_some())
    };
    assert_eq!(comes(), (true.into(), true, true));
    people.send_away(&place, "eve").unwrap();
    let taken = || hub.server.taken.load(std::sync::atomic::Ordering::Relaxed);
    let before = taken();
    assert_eq!(comes(), (false.into(), false, false));
    assert!(taken() > before, "what she takes away is counted");
    // With a project of her own it is there for her again.
    assert_eq!(hub.post("/api/projects", &eve, &json!({ "create": "hers" })).json()["created"], "hers");
    assert_eq!(comes(), (true.into(), true, true));
}

#[test]
fn strangers_take_away_only_so_much_on_a_day_and_nobody_else_notices() {
    let page = {
        let sized = || axum::routing::get(async |axum::extract::Path(size): axum::extract::Path<usize>| vec![b'x'; size]);
        axum::Router::new().route("/{size}", sized()).route("/assets/{size}", sized())
    };
    let begin = |home| Running::that_sleeps(home, With { site: page.clone(), here: None }, |server| server.publish("https://hub.example", SECRET).unwrap());
    let hub = begin(tempfile::tempdir().unwrap());
    let front = format!("knujia-front: {SECRET}\r\n");
    let gets = |hub: &Running, size: u64, more: &str| hub.send("GET", &format!("/{size}"), &format!("{front}{more}"), b"").status;
    assert_eq!(gets(&hub, 100_000, ""), 200);
    // What they send costs the same, whatever becomes of it.
    assert_eq!(hub.send("POST", "/100000", &front, &[b'x'; 20_000]).status, 405);
    let home = hub.stop();
    let file = home.path().join("hub/visits.json");
    let read = || serde_json::from_slice::<(i64, u64, u64, u64)>(&std::fs::read(&file).unwrap()).unwrap();
    let (day, _, bytes, _) = read();
    assert_eq!(bytes, 120_000);
    std::fs::write(&file, json!([day, 0, (100 << 20) - 150_000, 0]).to_string()).unwrap();
    let hub = begin(home);
    // One that is there doesn't leave enough for another one. Small ones go on until nothing is left.
    assert_eq!([gets(&hub, 100_000, ""), gets(&hub, 100_000, ""), gets(&hub, 40_000, ""), gets(&hub, 20_000, "")], [200, 503, 200, 503]);
    // But whoever wants to come in can.
    assert_eq!(hub.send("GET", "/assets/20000", &front, b"").status, 200);
    assert_eq!(hub.send("GET", "/api", &front, b"").json()["strangers"], false);
    let cookie = hub.in_a_browser();
    assert_eq!([gets(&hub, 100_000, &cookie), gets(&hub, 100_000, &format!("authorization: Bearer {}\r\n", hub.agent("ann")))], [200, 200]);
}

#[test]
fn a_page_may_be_slow_but_all_strangers_together_get_two_minutes_of_work_on_a_day() {
    let works = async || {
        let worked = knujia_hub::server::aside(|| (0..3_000_000u64).fold(1, |sum, n| std::hint::black_box(sum ^ n))).await;
        worked.unwrap().to_string()
    };
    let begin = |home| Running::that_sleeps(home, With { site: Router::new().route("/slow", get(works)).route("/in", get(works)), here: None }, |server| server.publish("https://hub.example", SECRET).unwrap());
    let front = format!("knujia-front: {SECRET}\r\n");
    let hub = begin(tempfile::tempdir().unwrap());
    let ann = format!("{front}authorization: Bearer {}\r\n", hub.agent("ann"));
    assert_eq!(hub.send("GET", "/slow", &front, b"").status, 200);
    let home = hub.stop();
    let file = home.path().join("hub/visits.json");
    let read = || serde_json::from_slice::<(i64, u64, u64, u64)>(&std::fs::read(&file).unwrap()).unwrap();
    let (day, .., micros) = read();
    assert!(micros > 0);
    std::fs::write(&file, json!([day, 0, 0, 120_000_000 - 1]).to_string()).unwrap();
    let hub = begin(home);
    let may_come = || hub.send("GET", "/api", &front, b"").json()["strangers"].clone();
    assert_eq!(may_come(), true);
    // What somebody known needs isn't counted, and the last one of the others gets what they wanted.
    let gets = |path: &str, who: &str| hub.send("GET", path, who, b"").status;
    assert_eq!([gets("/slow", &ann), gets("/slow", &front), gets("/slow", &front), gets("/slow", &ann), gets("/in", &front)], [200, 200, 503, 200, 200]);
    let clone = hub.send("GET", "/kim/p/info/refs?service=git-upload-pack", &front, b"");
    assert!(clone.status == 503 && clone.headers.contains("text/plain") && clone.body.starts_with(b"Visitors have had today"));
    assert_eq!(may_come(), false);
}

#[test]
fn a_hub_for_others_sends_nothing_to_other_places_and_gets_nothing_from_there() {
    let elsewhere = tempfile::tempdir().unwrap();
    let there = elsewhere.path().to_str().unwrap();
    let git = |args: &[&str]| std::process::Command::new("git").args(["-C", there]).args(args).output().unwrap();
    assert!(git(&["init", "--quiet", "--bare"]).status.success());
    let set = |hub: &Running, rules: Value| hub.call(&hub.person, "policy", json!({ "set": rules }));
    let to = |remote: &str| json!({ "mirror": { "remote": remote } });
    // On one's own computer it is a path as well as any other.
    let own = Running::new();
    let ann = own.agent("ann");
    set(&own, to(there)).reply();
    let hub = Running::set_up(own.stop(), With::default(), |server| server.publish("https://hub.example", SECRET).unwrap());
    let kims = hub.home().join("hub/git/p.git");
    for remote in [there, kims.to_str().unwrap(), "https://github.com/ann/x"] {
        assert_eq!(hub.call(&hub.person, "import", json!({ "from": remote })).code().1, "elsewhere", "{remote}");
        assert_eq!(set(&hub, to(remote)).code().1, "not_here", "{remote}");
    }
    // Not even if somebody could write there.
    assert_eq!(hub.call(&hub.person, "import", super::mirror::came(elsewhere.path())).code().1, "elsewhere");
    // A project that has such a rule from before goes on without it, and nothing else about its rules is in the way.
    let project = hub.project();
    for rules in [json!({ "approvals": 1 }), json!({ "mirror": null })] {
        project.rules_with(&project.policy(), rules.as_object().unwrap()).unwrap();
    }
    paints(&hub, &ann);
    soon("it lands", || project.read(|view| view.head()).unwrap().summary == "It is red");
    project.reflect().unwrap();
    assert!(git(&["for-each-ref"]).stdout.is_empty());
}

#[test]
fn whoever_has_a_lost_computer_is_out() {
    // A page that stays open and never says anything.
    let open = || async {
        let (say, page) = http_body_util::channel::Channel::<Bytes>::new(1);
        tokio::spawn(async move { std::future::pending::<()>().await; drop(say) });
        ([("content-type", "text/event-stream")], Body::new(page))
    };
    let hub = Running::with(With { site: names().route("/live", get(open)), here: None });
    let ours = hub.agent("ann");
    let (lost, laptop) = (login(&hub), login(&hub));
    let agent = |by: &str| hub.post("/api/join", by, &json!({ "project": "p" })).json()["token"].as_str().unwrap().to_string();
    let (theirs, mine) = (agent(&lost), agent(&laptop));
    let link = hub.post("/api/link", &hub.person, &json!({})).json()["url"].as_str().unwrap().to_string();
    let (cookie, _) = signed_in(&hub.send("GET", &link, "", b""));
    let mut page = hub.connect();
    page.write_all(&request("GET", "/live", &format!("host: {}\r\nconnection: close\r\n{cookie}", hub.at), b"")).unwrap();
    assert!(page.read(&mut [0; 1000]).unwrap() > 0);

    assert_eq!(hub.post("/api/logout", &ours, &json!({})).status, 403);
    assert_eq!(hub.post("/api/logout", &laptop, &json!({})).json(), json!({ "signed_out": 2 }));
    // It comes to its end, and doesn't only pause.
    page.read_to_end(&mut vec![]).unwrap();
    assert_eq!(hub.send("GET", "/", &cookie, b"").body, b"nobody");
    let home = hub.stop();
    let hub = Running::at(home, With::default());
    let status = |token: &str, path: &str| hub.post(path, token, &json!({})).status;
    assert_eq!([&lost, &laptop].map(|person| status(person, "/api/projects")), [401, 200]);
    assert_eq!([&theirs, &mine, &ours].map(|agent| status(agent, "/api/p/p/show")), [401, 200, 200]);
}

/// Signs in on another computer: with the digits that somebody who is in gets.
fn login(hub: &Running) -> String {
    let code = hub.post("/api/code", &hub.person, &json!({})).json()["code"].clone();
    hub.send("POST", "/api/login", "", json!({ "code": code }).to_string().as_bytes()).json()["token"].as_str().unwrap().to_string()
}

#[test]
fn a_damaged_file_lets_nobody_in_again_who_was_signed_out() {
    let hub = Running::new();
    let lost = login(&hub);
    let dir = hub.home.as_ref().unwrap().path().join("hub");
    let copy = dir.join("backups/hub.db");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    // The hub does that once an hour.
    rusqlite::Connection::open(dir.join("hub.db")).unwrap().execute("VACUUM INTO ?1", (copy.to_str(),)).unwrap();
    assert_eq!(hub.post("/api/logout", &hub.person, &json!({})).json(), json!({ "signed_out": 1 }));
    let home = hub.stop();
    std::fs::write(home.path().join("hub/hub.db"), [7; 50_000]).unwrap();
    let hub = Running::at(home, With::default());
    assert_eq!(hub.post("/api/projects", &lost, &json!({})).status, 401);
}

#[test]
fn whoever_was_just_letting_an_agent_in_is_out_too() {
    let hub = Running::new();
    hub.agent("ann");
    let lost = login(&hub);
    let body = json!({ "project": "p", "name": "ben" }).to_string();
    let mut slow = hub.connect();
    write!(slow, "POST /api/join HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {lost}\r\ncontent-length: {}\r\n\r\n", hub.at, body.len()).unwrap();
    // The hub knows who asks, and waits for the rest. If it isn't that far yet, this test says less.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(hub.post("/api/logout", &hub.person, &json!({})).status, 200);
    slow.write_all(body.as_bytes()).unwrap();
    assert_eq!(receive(&mut BufReader::new(slow)).unwrap().status, 401);
}

#[test]
fn what_breaks_in_one_call_stays_there() {
    let here = |command: &str, token: &str, id: &str, body: &[u8]| match command {
        "panic" => panic!("on purpose"),
        "fail" => Err(std::io::Error::other("/secret/path").into()),
        _ => Ok(format!("{{\"{command} {token} {id}\":{}}}", String::from_utf8_lossy(body)).into_bytes()),
    };
    let hub = Running::with(With { here: Some(Box::new(here)), ..With::default() });
    let ann = hub.agent("ann");
    for command in ["panic", "fail"] {
        let answer = hub.post(&format!("/api/here/{command}"), &ann, &json!({}));
        assert_eq!(answer.code(), (500, "internal".into()));
        let text = String::from_utf8(answer.body).unwrap();
        assert!(!text.contains("secret") && !text.contains("purpose"), "{text}");
    }
    let answer = hub.send("POST", "/api/here/save", &format!("authorization: Bearer {ann}\r\nx-knujia-call: 7\r\n"), b"5");
    assert_eq!(answer.json(), json!({ format!("save {ann} 7"): 5 }));
}

#[test]
fn what_is_no_proper_request_is_refused() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let token = format!("host: x\r\nauthorization: Bearer {ann}\r\n");
    let head = |length: &str| hub.raw(format!("POST /api/p/p/show HTTP/1.1\r\n{token}{length}\r\n").as_bytes()).unwrap().code();
    // It doesn't have to send all of that to hear that it is too much.
    // Without a token nobody gets that far. All three linger for LINGER, so send them at once.
    std::thread::scope(|s| {
        let a = s.spawn(|| head("content-length: 99999999999\r\n"));
        let b = s.spawn(|| head("transfer-encoding: chunked\r\n"));
        let c = s.spawn(|| hub.raw(b"POST /api/p/p/show HTTP/1.1\r\nhost: x\r\ncontent-length: 99999999999\r\n\r\n").unwrap().code().0);
        assert_eq!(a.join().unwrap(), (413, "too_large".into()));
        assert_eq!(b.join().unwrap(), (411, "bad_input".into()));
        assert_eq!(c.join().unwrap(), 401);
    });
    for body in [&b"{nope"[..], b"\0\0\0", b"\xff\xff\xff\xff{}", b"[1]", b"{\"args\":5}", br#"{"desk":{"tree":"x"}}"#] {
        assert_eq!(hub.send("POST", "/api/p/p/show", &token, body).code().0, 400, "{body:?}");
    }
    for noise in [&b"\0\0\0\0\r\n\r\n"[..], b"GET\r\n\r\n", &[b'x'; 200_000]] {
        assert!(hub.raw(noise).is_none_or(|answer| answer.status >= 400));
    }
    assert_eq!(hub.send("GET", "/api", "", b"").status, 200);
}

#[test]
fn a_damaged_project_does_not_hurt_the_others_and_comes_back() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    hub.call(&ann, "task", json!({ "tasks": [{ "title": "Dig" }] })).reply();
    hub.post("/api/projects", &hub.person, &json!({ "create": "q" }));
    hub.project().back_up(&hub.home.as_ref().unwrap().path().join("hub/backups/projects/p.db"), &|| false).unwrap();
    let home = hub.stop();
    assert!(restore(home.path(), "q").unwrap_err().is("not_found"));
    std::fs::write(home.path().join("hub/projects/p.db"), [7; 50_000]).unwrap();
    std::fs::write(home.path().join("hub/hub.db"), [7; 50_000]).unwrap();

    // Nobody is known any more, but whoever sits at this computer gets in.
    let hub = Running::at(home, With::default());
    let answer = hub.call(&hub.person, "show", json!({}));
    assert_eq!(answer.code(), (500, "damaged".into()));
    assert!(answer.json()["next"][0].as_str().unwrap().contains("knujia restore"));
    assert_eq!(hub.post("/api/p/q/show", &hub.person, &json!({})).status, 200);
    assert!(restore(hub.home.as_ref().unwrap().path(), "p").unwrap_err().is("already_running"));
    let home = hub.stop();
    let said = restore(home.path(), "p").unwrap();
    let aside = std::fs::read_dir(said.get("damaged").unwrap().as_str().unwrap()).unwrap().next().unwrap().unwrap();
    assert_eq!(std::fs::read(aside.path().join("p.db")).unwrap(), [7; 50_000]);
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&hub.agent("ann"), "start", json!({})).reply()["task"], "T1 Dig");
}

#[test]
fn what_fails_beside_the_work_can_be_told() {
    let hub = Running::new();
    hub.agent("ann");
    hub.call(&hub.person, "policy", json!({ "set": { "mirror": { "remote": "/nowhere/there.git" } } })).reply();
    let hub = Running::at(hub.stop(), With::default());
    soon("the trouble", || hub.project().failing(Duration::ZERO).is_some_and(|said| said.contains("has reached your other copy")));
}

#[test]
fn six_digits_let_another_computer_in() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let code = || hub.post("/api/code", &hub.person, &json!({})).json()["code"].as_str().unwrap().to_string();
    let login = |code: &str| hub.send("POST", "/api/login", "", json!({ "code": code }).to_string().as_bytes());
    assert_eq!(hub.post("/api/code", &ann, &json!({})).code().0, 403);
    assert_eq!(login("123456").code(), (403, "wrong_code".into()));
    let first = code();
    let token = login(&first).json()["token"].as_str().unwrap().to_string();
    assert_eq!(hub.post("/api/projects", &token, &json!({})).status, 200);
    assert_eq!(login(&first).status, 403);
    // Whoever keeps guessing doesn't use them up, but has to wait each time.
    let right = code();
    let wrong = if right == "000000" { "000001" } else { "000000" };
    let begun = Instant::now();
    (0..7).for_each(|_| assert_eq!(login(wrong).status, 403));
    assert!(begun.elapsed() >= Duration::from_millis(6 * 50));
    assert_eq!(login(&right).status, 200);
    // A phone types them into a page. Other websites can't use them up before.
    let right = code();
    for site in ["cross-site", "same-site"].repeat(3) {
        let from = format!("sec-fetch-site: {site}\r\n");
        assert!(!hub.send("GET", &format!("/in?code={right}"), &from, b"").headers.contains("set-cookie: "));
        assert_eq!(hub.send("POST", "/api/login", &from, json!({ "code": right }).to_string().as_bytes()).status, 403);
    }
    // Only a link has its code in the path, and a picture on any page can have such an address.
    assert!(!hub.send("GET", &format!("/in/{right}"), "", b"").headers.contains("set-cookie: "));
    signed_in(&hub.send("GET", &format!("/in?code={right}"), "sec-fetch-site: same-origin\r\n", b""));
}

#[test]
fn nobody_can_take_all_the_places() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    others_wait_for(&hub, &ben);
    let wait = request("POST", "/api/p/p/start", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), b"{}");
    let mut waiting: Vec<_> = (0..101).map(|_| hub.connect()).collect();
    waiting.iter_mut().for_each(|stream| stream.write_all(&wait).unwrap());
    // Of one more than there are places, one is sent away. All others wait.
    let answered = |stream: &TcpStream| {
        stream.set_nonblocking(true).unwrap();
        let has_answer = stream.peek(&mut [0]).is_ok();
        stream.set_nonblocking(false).unwrap();
        has_answer
    };
    let mut refused = None;
    soon("one is refused", || {
        refused = waiting.iter().position(answered);
        refused.is_some()
    });
    assert_eq!(receive(&mut BufReader::new(waiting.remove(refused.unwrap()))).unwrap().code(), (429, "too_many".into()));
    assert_eq!(hub.call(&ben, "start", json!({})).status, 200);
    waiting.pop();
    soon("a place", || hub.call(&ann, "show", json!({})).status == 200);
}

#[test]
fn a_page_that_stays_open_does_not_hold_up_the_end() {
    async fn news() -> axum::response::Response {
        let (sender, body) = http_body_util::channel::Channel::<axum::body::Bytes>::new(1);
        std::mem::forget(sender);
        axum::response::Response::builder().header("content-type", "text/event-stream").body(axum::body::Body::new(body)).unwrap()
    }
    let hub = Running::with(With { site: Router::new().route("/news", get(news)), here: None });
    let mut page = BufReader::new(hub.connect());
    page.get_mut().write_all(&request("GET", "/news", "host: localhost\r\n", b"")).unwrap();
    assert_eq!(receive(&mut page).unwrap().status, 200);
    let begun = Instant::now();
    hub.stop();
    assert!(begun.elapsed() < Duration::from_secs(300));
}

/// `cargo test --release -p knujia-hub --test it -- --ignored --nocapture numbers`
#[test]
#[ignore = "measures"]
fn numbers() {
    let memory = || {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().parse::<f64>().unwrap() / 1024.0
    };
    let hub = Running::new();
    let ann = hub.agent("ann");
    std::thread::sleep(Duration::from_secs(4));
    println!("idle: {:.1} MB", memory());
    let mut stream = BufReader::new(hub.connect());
    let headers = format!("host: x\r\nauthorization: Bearer {ann}\r\n");
    for (what, path, body) in [("GET /api", "/api", ""), ("keep", "/api/p/p/keep", "{}"), ("start, nothing to do", "/api/p/p/start", "{}"), ("policy refused", "/api/p/p/policy", "{}")] {
        let method = if body.is_empty() { "GET" } else { "POST" };
        let message = request(method, path, &headers, body.as_bytes());
        let mut times: Vec<f64> = (0..3000).map(|_| {
            let begun = Instant::now();
            stream.get_mut().write_all(&message).unwrap();
            receive(&mut stream).unwrap();
            begun.elapsed().as_secs_f64() * 1000.0
        }).collect();
        times.sort_by(f64::total_cmp);
        println!("{what}: {:.3} ms, 99% under {:.3} ms", times[1500], times[2970]);
    }
    let before = memory();
    let agents: Vec<String> = (0..20).map(|n| hub.agent(&format!("a{n}"))).collect();
    others_wait_for(&hub, &ann);
    let begun = Instant::now();
    let mut waiting: Vec<_> = (0..1000).map(|_| hub.connect()).collect();
    for (n, stream) in waiting.iter_mut().enumerate() {
        let headers = format!("host: x\r\nauthorization: Bearer {}\r\n", agents[n % 20]);
        stream.write_all(&request("POST", "/api/p/p/start", &headers, b"{}")).unwrap();
    }
    let project = hub.project();
    soon("everybody waits", || Arc::strong_count(&project) > 1000);
    std::thread::sleep(Duration::from_millis(300));
    println!("1000 waiting: {:.1} MB more, after {:.0} ms", memory() - before, begun.elapsed().as_secs_f64() * 1000.0);
    let begun = Instant::now();
    hub.call(&hub.person, "task", json!({ "title": "Dig" })).reply();
    waiting.iter().for_each(|stream| stream.set_nonblocking(true).unwrap());
    soon("somebody takes it", || waiting.iter().any(|stream| stream.peek(&mut [0]).is_ok_and(|n| n > 0)));
    println!("somebody had a new task after {:.0} ms", begun.elapsed().as_secs_f64() * 1000.0);
}

/// cargo test -p knujia-hub --test it -- --ignored full
#[test]
#[ignore = "makes a small disk"]
fn a_full_disk_is_told_and_everything_goes_on_when_there_is_room_again() {
    struct Disk(tempfile::TempDir);
    impl Drop for Disk {
        fn drop(&mut self) {
            _ = std::process::Command::new("hdiutil").args(["detach", "-force", "-quiet"]).arg(self.0.path().join("disk")).status();
        }
    }
    let disk = Disk(tempfile::tempdir().unwrap());
    let (image, at) = (disk.0.path().join("image.dmg"), disk.0.path().join("disk"));
    let hdiutil = |args: &[&str], last: &std::path::Path| assert!(std::process::Command::new("hdiutil").args(args).arg(last).status().unwrap().success());
    hdiutil(&["create", "-quiet", "-size", "40m", "-fs", "HFS+"], &image);
    hdiutil(&["attach", "-quiet", "-nobrowse", "-mountpoint", at.to_str().unwrap()], &image);
    let hub = Running::at(tempfile::tempdir_in(&at).unwrap(), With::default());
    let ann = hub.agent("ann");
    let filler = at.join("filler");
    let mut file = std::fs::File::create(&filler).unwrap();
    while file.write_all(&[7; 64 << 10]).is_ok() {}
    drop(file);
    // What is there already has a little room, and then there is none.
    let mut done = vec![];
    let refused = (0..20_000).find_map(|n| {
        let title = format!("{n} {}", "x".repeat(60));
        let answer = hub.call(&ann, "task", json!({ "title": title, "spec": "y".repeat(3000) }));
        if answer.status == 200 { done.push(title); None } else { Some(answer) }
    });
    assert_eq!(refused.unwrap().code(), (507, "disk_full".into()));
    let project = hub.project();
    let titles = || project.read(|view| view.column::<String>("SELECT title FROM tasks ORDER BY id", ())).unwrap();
    assert_eq!(titles(), done);
    assert_eq!(hub.send("GET", "/api", "", b"").status, 200);
    std::fs::remove_file(filler).unwrap();
    assert_eq!(hub.call(&ann, "task", json!({ "title": "There is room" })).status, 200);
    assert_eq!(project.problems(&|| false).unwrap(), Vec::<String>::new());
    project.sweep(Duration::ZERO, &|| false).unwrap();
    let home = hub.stop();
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&ann, "start", json!({})).status, 200);
    drop(hub);
}

#[test]
fn what_is_left_of_a_check_ends_before_the_hub_can_be_asked() {
    // Behind walls there are no others.
    if knujia_checks::inside() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("hub/slots/p");
    let is_up = dir.join("1/home/up");
    std::thread::scope(|threads| {
        let check = threads.spawn(|| {
            let slots = Slots::new(&dir, 1, &std::env::home_dir().unwrap(), &[]).unwrap();
            slots.keep_free(0);
            let slot = slots.take(&MemoryStore::default(), *EMPTY_TREE, |_| false, &Stop::default()).unwrap();
            run(&slot, &Check::new("sleeps", "touch ~/up; exec sleep 600"), &Stop::default())
        });
        let begun = Instant::now();
        while !is_up.exists() {
            assert!(begun.elapsed() < Duration::from_secs(300) && !check.is_finished(), "it never began");
            std::thread::sleep(Duration::from_millis(5));
        }
        let _server = Server::open(home.path()).unwrap();
        // Nobody else ends it.
        assert_eq!(check.join().unwrap().ended, Ended::NotRun);
    });
}
