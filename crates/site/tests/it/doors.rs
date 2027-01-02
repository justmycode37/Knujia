//! Everybody tries every door of a hub with its site, over real connections.

use crate::story::Story;
use knujia_core::commands::COMMANDS;
use knujia_core::ids::ChangeId;
use knujia_core::time::now;
use knujia_hub::Caller;
use knujia_hub::doors::DOORS;
use knujia_hub::people::{add_person, put_in};
use knujia_hub::server::{Server, With};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

/// Who gets through each door. Whoever adds one says it here too, in the words of this test.
const WHO: &[(&str, &str)] = &[
    ("/", "people"),
    ("/live", "people"),
    ("/projects", "people"),
    ("/notifications", "people"),
    ("/new", "people"),
    ("/new/github", "people"),
    ("/new/github/yes", "people"),
    ("/new/github/no", "people"),
    ("/kiwi", "people"),
    ("/kiwi/key", "people"),
    ("/in", "everybody"),
    ("/in/{code}", "everybody"),
    ("/account", "people"),
    ("/join/{code}", "everybody"),
    ("/join/{code}/sh", "everybody"),
    ("/get/{code}", "everybody"),
    ("/program/{kind}", "everybody"),
    // Each of them asks for itself: see `hub/tests/it/door.rs`.
    ("/api/door/{what}", "everybody"),
    ("/assets/{version}/{name}", "everybody"),
    ("/favicon.svg", "everybody"),
    ("/icon.png", "everybody"),
    ("/knujia.png", "everybody"),
    ("/explore", "everybody"),
    ("/{owner}", "everybody"),
    ("/{owner}/{project}/heart", "people who see it"),
    ("/api", "everybody"),
    ("/api/login", "everybody"),
    ("/api/here/{command}", "everybody"),
    ("/api/link", "people"),
    ("/api/code", "people"),
    ("/api/logout", "people"),
    ("/api/projects", "people"),
    ("/api/join", "people"),
    ("/api/p/{project}/{command}", "agents' own"),
    ("/api/p/{owner}/{project}/{command}", "team with agents"),
    ("/{owner}/{project}", "readers"),
    // Git says no name, so whoever asks gets what nobody gets: see `hub/tests/it/clones.rs`.
    ("/{owner}/{project}/info/refs", "everybody"),
    ("/{owner}/{project}/git-upload-pack", "everybody"),
    ("/{owner}/{project}/git-receive-pack", "everybody"),
    ("/{owner}/{project}/live", "team"),
    ("/{owner}/{project}/proof", "team"),
    ("/{owner}/{project}/about/{*path}", "readers"),
    ("/{owner}/{project}/{*place}", "readers"),
    ("/{owner}/{project}/shown", "team"),
    ("/{owner}/{project}/back", "owner"),
    ("/{owner}/{project}/public", "owner"),
    ("/{owner}/{project}/looked", "owner"),
    ("/{owner}/{project}/forget", "owner"),
    ("/{owner}/{project}/private", "owner"),
    ("/{owner}/{project}/rule", "team"),
    // Everybody in it reads them. What the hub enforces only the owner changes.
    ("GET /{owner}/{project}/rules", "team"),
    ("/{owner}/{project}/rules", "owner"),
    ("/{owner}/{project}/rules/ahead", "owner"),
    ("/{owner}/{project}/say", "team"),
    ("/{owner}/{project}/undo", "team"),
    ("/{owner}/{project}/leave", "team"),
    ("/{owner}/{project}/away", "owner"),
    ("/{owner}/{project}/off", "owner"),
    ("/{owner}/{project}/on", "owner"),
    ("/{owner}/{project}/delete", "owner"),
];

pub struct Hub {
    pub server: Arc<Server>,
    pub home: tempfile::TempDir,
    at: SocketAddr,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.server.end();
        _ = self.thread.take().map(std::thread::JoinHandle::join);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

impl Answer {
    /// Contents may follow it. Then its length stands before it, and one in 256 has a byte that is a bracket too.
    pub fn json(&self) -> Value {
        let mut from = self.body.match_indices('{').map(|(at, _)| &self.body[at..]);
        from.find_map(|json| serde_json::Deserializer::from_str(json).into_iter().next()?.ok()).unwrap_or_else(|| panic!("{self:?}"))
    }
}

pub fn token(token: &str) -> String {
    format!("authorization: Bearer {token}\r\n")
}

impl Hub {
    pub fn new() -> Hub {
        let home = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::open(home.path()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let (running, site) = (server.clone(), knujia_site::router(server.hub.clone()));
        let thread = std::thread::spawn(move || running.run(vec![listener], With { site, here: None }).unwrap());
        Hub { server, home, at, thread: Some(thread) }
    }

    pub fn ask(&self, method: &str, path: &str, headers: &str, body: &str) -> Answer {
        self.send(method, path, headers, body.as_bytes())
    }

    pub fn send(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> Answer {
        let mut stream = self.begin(method, path, headers, body.len());
        stream.write_all(body).unwrap();
        self.answer(stream)
    }

    /// Everything before the body.
    pub fn begin(&self, method: &str, path: &str, headers: &str, length: usize) -> TcpStream {
        let kind = if path.starts_with("/api") { "application/json" } else { "application/x-www-form-urlencoded" };
        let mut stream = TcpStream::connect(self.at).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(300))).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nhost: {}\r\n{headers}content-type: {kind}\r\ncontent-length: {length}\r\n\r\n", self.at).unwrap();
        stream
    }

    pub fn answer(&self, stream: TcpStream) -> Answer {
        let (mut stream, mut head) = (BufReader::new(stream), String::new());
        while !head.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut head).unwrap() > 0, "there was no answer");
        }
        // What is live has no end, and says no length.
        let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        Answer { status: head.split(' ').nth(1).unwrap().parse().unwrap(), body: String::from_utf8_lossy(&body).into_owned() }
    }

    /// Lets an agent of somebody in, and gives its token.
    pub fn join(&self, person: &str, project: &str, name: &str) -> String {
        let joined = self.ask("POST", "/api/join", &token(person), &json!({ "project": project, "name": name }).to_string());
        joined.json()["token"].as_str().unwrap_or_else(|| panic!("{name}: {joined:?}")).into()
    }
}

/// Somebody, their token, and what they are to Kim's projects.
struct One {
    name: &'static str,
    token: Option<String>,
    is_agent: bool,
    is_in: bool,
}

impl One {
    fn headers(&self) -> String {
        self.token.as_deref().map(token).unwrap_or_default()
    }
}

#[test]
fn everybody_gets_through_the_doors_that_are_for_them_and_no_other() {
    let hub = Hub::new();
    let kim = hub.server.person("kim", None).unwrap();
    let people = &hub.server.hub.people;
    people.write(|db| ["ben", "eve", "zoe"].iter().try_for_each(|name| add_person(db, name))).unwrap();
    let [ben, eve, zoe] = ["ben", "eve", "zoe"].map(|name| people.let_in_person(name, None, "").unwrap());
    hub.server.hub.begin("eve", "own").unwrap();
    let elf = hub.join(&eve, "own", "elf");
    for (name, public) in [("shut", false), ("open", true)] {
        let story = Story::new(&hub.server.hub, name, &[]);
        let change = story.made("ann", "It works", story.blob(b"<main>hi</main>", "text/html"), now());
        story.holds(&[("README.md", b"# It")]);
        let place = people.find(name, Some("kim")).unwrap();
        people.write(|db| ["ben", "zoe"].iter().try_for_each(|name| put_in(db, place.id, name, Some("kim")))).unwrap();
        let address = format!("kim/{name}");
        let [ann, bob, zed] = [(&kim, "ann-1"), (&ben, "bob"), (&zoe, "zed")].map(|(person, agent)| hub.join(person, &address, agent));
        let kims = Caller { name: "kim".into(), owner: "kim".into(), person: true, ..Caller::default() };
        hub.server.hub.send_away(&place, &kims, "zoe").unwrap();
        if public {
            people.set_public(&place, Some(ChangeId(1))).unwrap();
        }
        let all = [
            ("nobody", None, false, false), ("kim, the owner", Some(kim.clone()), false, true), ("kim's agent", Some(ann), true, true), ("ben, in the team", Some(ben.clone()), false, true),
            ("ben's agent", Some(bob), true, true), ("eve, from outside", Some(eve.clone()), false, false), ("eve's agent", Some(elf.clone()), true, false), ("zoe, sent away", Some(zoe.clone()), false, false),
            ("zoe's agent", Some(zed), true, false), ("a token nobody has", Some("kn_0".into()), true, false),
        ]
        .map(|(name, token, is_agent, is_in)| One { name, token, is_agent, is_in });
        for door in DOORS {
            let (_, whose) = WHO.iter().find(|(path, _)| path.strip_prefix("GET ").map_or(*path == door.path, |path| path == door.path && door.method == "GET")).unwrap_or_else(|| panic!("{} is new: say in WHO who gets through", door.path));
            let commands: Vec<&str> = if door.path.contains("{command}") { COMMANDS.iter().map(|c| c.name).chain(["blobs", "fetch", "gone"]).collect() } else { vec![""] };
            for (command, one) in commands.iter().flat_map(|command| all.iter().map(move |one| (command, one))) {
                let is_person = !one.is_agent && one.token.is_some();
                let gets_in = match *whose {
                    "everybody" => continue,
                    "people" => is_person,
                    // By its name alone it is one's own, so for others it is a name that nobody has.
                    "agents' own" => one.is_in && one.name.starts_with("kim"),
                    "team with agents" => one.is_in,
                    "team" => one.is_in && is_person,
                    "people who see it" => is_person && (one.is_in || public),
                    // Nobody here asks for HTML, so they get a text.
                    "readers" => public || one.is_in && is_person,
                    "owner" => one.name == "kim, the owner",
                    other => panic!("{other}?"),
                };
                // Some of them wait, and one is enough to see that it opens. Whoever leaves or hides it changes who gets through the others.
                // And on one's own hub there is nobody to show a project to.
                if gets_in && (door.path.ends_with("/public") && !public || !["", "show", "fetch"].contains(command) || ["/leave", "/private", "/off"].iter().any(|end| door.path.ends_with(end))) {
                    continue;
                }
                let ask = |project: &str| {
                    let fill = [("{owner}", "kim"), ("{project}", project), ("{command}", command), ("{change}", &change.0.to_string()), ("{which}", "now"), ("{*place}", "README.md"), ("{*path}", "README.md")];
                    let path = fill.iter().fold(door.path.to_string(), |path, (what, with)| path.replace(what, with)) + if door.path.ends_with("/live") { "?place=&since=0" } else if door.path.ends_with("/shown") { "?of=1&n=0" } else { "" };
                    hub.ask(door.method, &path, &one.headers(), if door.path.ends_with("/away") { "person=nobody" } else if door.path.ends_with("/heart") { "likes=true" } else if door.path.ends_with("/public") { "past=x" } else { "{}" })
                };
                let (answer, unknown) = (ask(name), ask("nowhere"));
                let unknown = Answer { body: unknown.body.replace("nowhere", name), ..unknown };
                let what = format!("{} {} {command} of {address} for {}: {} {}", door.method, door.path, one.name, answer.status, &answer.body[..answer.body.len().min(200)]);
                let is_refused = [401, 403].contains(&answer.status) || door.path.contains("{project}") && answer == unknown;
                assert_eq!(!is_refused, gets_in, "{what}");
                // What isn't public can't be told from what isn't there. The team knows that it is.
                assert!(gets_in || one.is_in || public || answer == unknown || *whose == "people", "{what}, but {unknown:?}");
            }
        }

        // What is in the body decides too.
        for one in &all {
            let join = |project: &str| hub.ask("POST", "/api/join", &one.headers(), &json!({ "project": project, "name": "new" }).to_string());
            let is_person = !one.is_agent && one.token.is_some();
            if is_person && !one.is_in {
                let (answer, unknown) = (join(&address), join("kim/none"));
                assert!(if public { answer.status == 403 } else { answer.body == unknown.body.replace("none", name) }, "{}: {answer:?}", one.name);
            }
            let rules = |args: Value| hub.ask("POST", &format!("/api/p/{address}/policy"), &one.headers(), &json!({ "args": args }).to_string()).status;
            assert_eq!(rules(json!({ "set": { "approvals": 0 } })) == 200, one.name == "kim, the owner", "{}", one.name);
            assert_eq!(rules(json!({})) == 200, one.is_in && is_person, "{}", one.name);
        }
    }
    // What is in no list opens nothing.
    for (path, status) in [("/kim/", 404), ("/kim/shut/../open", 404), ("/api/dance", 404), ("/api/p/kim/shut/show/x", 404), ("//kim/shut", 404)] {
        assert_eq!([hub.ask("GET", path, &token(&eve), "").status, hub.ask("GET", path, "", "").status], [status, 401], "{path}");
    }
}
