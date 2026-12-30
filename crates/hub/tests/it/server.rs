//! The hub as a process, over real connections.

use axum::Router;
use axum::routing::get;
use knujia_core::Hash;
use knujia_core::ids::TaskId;
use knujia_core::wire::{Response, pack, unpack};
use knujia_hub::Project;
use knujia_hub::server::{Person, Server, With};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Running {
    pub server: Arc<Server>,
    pub at: SocketAddr,
    pub person: String,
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
        let server = Arc::new(Server::open(home.path()).unwrap());
        let person = server.person("kim", None).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let running = server.clone();
        let thread = Some(std::thread::spawn(move || running.run(listener, with).unwrap()));
        Running { server, at, person, home: Some(home), thread }
    }

    /// Ends it, and waits until it has. The data stay.
    pub fn stop(mut self) -> tempfile::TempDir {
        self.server.end();
        self.thread.take().unwrap().join().unwrap();
        self.home.take().unwrap()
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
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        stream
    }

    pub fn send(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> Answer {
        self.raw(&request(method, path, &format!("host: {}\r\n{headers}", self.at), body)).expect("an answer")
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

fn soon(what: &str, mut is_so: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < Duration::from_secs(10), "{what} never happened");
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
    assert_eq!(hub.call(&ann, "start", json!({ "title": "Paint it" })).reply()["task"], "T1 Paint it");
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

#[test]
fn a_token_opens_only_its_own_door() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    hub.post("/api/projects", &hub.person, &json!({ "create": "q" }));
    for (path, token, code) in [
        ("/api/p/p/show", "kn_nobody", (401, "no_access")), ("/api/p/q/show", &ann, (403, "no_access")), ("/api/projects", &ann, (403, "only_people")),
        ("/api/join", &ann, (403, "only_people")), ("/api/link", &ann, (403, "only_people")), ("/api/p/p/policy", &ann, (403, "only_people")),
        ("/api/p/r/show", &hub.person, (404, "no_project")), ("/api/p/..%2fhub/show", &hub.person, (404, "no_project")),
        ("/api/p/p/dance", &ann, (404, "unknown_command")), ("/api/dance", &hub.person, (404, "not_found")), ("/api/here/save", &ann, (404, "no_keeper")),
    ] {
        assert_eq!(hub.post(path, token, &json!({})).code(), (code.0, code.1.to_string()), "{path}");
    }
    assert_eq!(hub.send("POST", "/api/p/p/show", "", b"").code().0, 401);
    // An agent can't be the person.
    assert_eq!(hub.post("/api/join", &hub.person, &json!({ "project": "p", "name": "Kim" })).code(), (409, "name_taken".into()));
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
    }
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&ann, "start", json!({ "title": "x" })).status, 200);
    assert_eq!(hub.server.person("kim", Some(&person)).unwrap(), person);
    assert_ne!(hub.server.person("kim", Some(&ann)).unwrap(), ann);
}

#[test]
fn whoever_waits_gets_it_as_soon_as_it_is_there() {
    let hub = Running::new();
    let (ann, ben) = (hub.agent("ann"), hub.agent("ben"));
    std::thread::scope(|scope| {
        let begun = Instant::now();
        let waiting = scope.spawn(|| hub.call(&ann, "start", json!({ "wait_s": 20 })).reply());
        std::thread::sleep(Duration::from_millis(50));
        hub.call(&ben, "task", json!({ "title": "Dig" })).reply();
        assert_eq!(waiting.join().unwrap()["task"], "T1 Dig");
        assert!(begun.elapsed() < Duration::from_secs(15));
    });
    let begun = Instant::now();
    assert!(hub.call(&ben, "start", json!({ "wait_s": 1 })).reply()["nothing"].is_string());
    assert!(begun.elapsed() >= Duration::from_secs(1));
}

#[test]
fn whoever_hangs_up_waits_no_longer() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let project = hub.project();
    let before = Arc::strong_count(&project);
    let mut stream = hub.connect();
    let body = json!({ "args": { "wait_s": 200 } }).to_string();
    stream.write_all(&request("POST", "/api/p/p/start", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), body.as_bytes())).unwrap();
    soon("the wait", || Arc::strong_count(&project) > before);
    drop(stream);
    soon("the end of it", || Arc::strong_count(&project) == before);
    // What comes now is for whoever asks next.
    hub.call(&hub.person, "task", json!({ "title": "Dig" })).reply();
    assert_eq!(hub.call(&ann, "start", json!({})).reply()["task"], "T1 Dig");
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
fn a_hub_that_ends_sends_those_who_wait_to_the_next_one() {
    let hub = Running::new();
    let ann = hub.agent("ann");
    let home = hub.home.as_ref().unwrap().path().to_path_buf();
    assert!(Server::open(&home).err().unwrap().is("already_running"));
    assert_eq!(std::fs::read_to_string(home.join("hub/hub.pid")).unwrap().trim(), std::process::id().to_string());
    let mut waiting = hub.connect();
    let body = json!({ "args": { "wait_s": 200 } }).to_string();
    waiting.write_all(&request("POST", "/api/p/p/start", &format!("host: x\r\nauthorization: Bearer {ann}\r\n"), body.as_bytes())).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let idle = hub.connect();
    let begun = Instant::now();
    let home = hub.stop();
    assert!(begun.elapsed() < Duration::from_secs(30), "{:?}", begun.elapsed());
    assert!(receive(&mut BufReader::new(waiting)).is_none());
    assert_eq!(BufReader::new(idle).read(&mut [0]).unwrap_or(0), 0);
    assert_eq!(std::fs::read_to_string(home.path().join("hub/hub.pid")).unwrap(), "");
    let hub = Running::at(home, With::default());
    assert_eq!(hub.call(&ann, "start", json!({ "title": "x" })).status, 200);
}

#[test]
fn a_link_signs_in_a_browser_once() {
    let site = Router::new().route("/", get(|person: axum::Extension<Person>| async move { person.name().unwrap_or("nobody").to_string() }));
    let hub = Running::with(With { site, here: None });
    let page = |headers: &str| String::from_utf8(hub.send("GET", "/", headers, b"").body).unwrap();
    assert_eq!(page(""), "nobody");
    let link = hub.post("/api/link", &hub.person, &json!({})).json()["url"].as_str().unwrap().to_string();
    let answer = hub.send("GET", &link, "", b"");
    assert_eq!(answer.status, 303);
    let cookie = answer.headers.lines().find_map(|line| line.strip_prefix("set-cookie: ")).unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"), "{cookie}");
    let cookie = format!("cookie: a=b; {}\r\n", cookie.split(';').next().unwrap());
    assert_eq!(page(&cookie), "kim");
    assert!(!hub.send("GET", &link, "", b"").headers.contains("set-cookie"));

    // The cookie comes along with whatever a page does, so it only counts for our own pages.
    hub.agent("ann");
    let show = |headers: &str| hub.send("POST", "/api/p/p/task", &format!("{cookie}{headers}"), br#"{"args":{"title":"x"}}"#).status;
    assert_eq!(show(&format!("origin: http://{}\r\n", hub.at)), 200);
    assert_eq!([show("origin: http://evil.example\r\n"), show("origin: null\r\n"), show("")], [403; 3]);
    let elsewhere = hub.raw(&request("GET", "/", &format!("host: evil.example\r\n{cookie}"), b"")).unwrap();
    assert_eq!(elsewhere.body, b"nobody");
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
    assert_eq!(head("content-length: 99999999999\r\n"), (413, "too_large".into()));
    assert_eq!(head("transfer-encoding: chunked\r\n"), (411, "bad_input".into()));
    for body in [&b"{nope"[..], b"\0\0\0", b"\xff\xff\xff\xff{}", b"[1]", b"{\"args\":5}", br#"{"desk":{"tree":"x"}}"#] {
        assert_eq!(hub.send("POST", "/api/p/p/show", &token, body).code().0, 400, "{body:?}");
    }
    // Without a token nobody gets that far.
    assert_eq!(hub.raw(b"POST /api/p/p/show HTTP/1.1\r\nhost: x\r\ncontent-length: 99999999999\r\n\r\n").unwrap().code().0, 401);
    // Whoever is refused in the middle of sending still hears why.
    for _ in 0..20 {
        assert_eq!(hub.send("POST", "/api/p/p/show", "", &[b'x'; 3 << 20]).code().0, 401);
    }
    for noise in [&b"\0\0\0\0\r\n\r\n"[..], b"GET\r\n\r\n", &[b'x'; 200_000]] {
        assert!(hub.raw(noise).is_none_or(|answer| answer.status >= 400));
    }
    assert_eq!(hub.send("GET", "/api", "", b"").status, 200);
}
