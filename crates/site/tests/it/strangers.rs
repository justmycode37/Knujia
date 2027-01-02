//! What somebody tries who isn't in a project, or not any more. Who gets through which door is in `doors.rs`. Here
//! is what goes around them: cookies, what takes its time, what is on its way already, and the hub's own disk.

use crate::doors::{Answer, Hub, token};
use knujia_core::Hash;
use knujia_core::computer::{Found, Here, Job, News, Work};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind};
use knujia_core::wire::{Desk, Request, pack};
use knujia_hub::Caller;
use knujia_hub::people::{add_person, put_in};
use serde_json::{Value, json};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Stands in what is private.
const SECRET: &str = "marzipan";

/// Kim's project with a file in it that is on trunk, Ben and his Bob, who are in it too, and Eve, who isn't.
pub struct Town {
    pub hub: Hub,
    pub kim: String,
    pub ben: String,
    pub eve: String,
    pub ann: String,
    pub bob: String,
}

impl Town {
    pub fn new() -> Town {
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

    pub fn command(&self, who: &str, project: &str, name: &str, args: Value) -> Answer {
        self.hub.ask("POST", &format!("/api/p/{project}/{name}"), &token(who), &json!({ "args": args }).to_string())
    }

    /// As every program does it: the hub says what is in the directory, and then something in it is new.
    fn hand_in(&self, who: &str, path: &str, text: &str) {
        self.edit(who, path, path, text, ("land", json!({ "summary": path, "why": "They asked for it." })));
    }

    /// Edits a file for a task, and does this with it.
    fn edit(&self, who: &str, task: &str, path: &str, text: &str, (does, with): (&str, Value)) {
        let call = |name: &str, args: Value, desk: Desk| {
            let body = pack(&Request { args, desk: Some(desk), ..Request::default() }, &[(Hash::of(text.as_bytes()), text.as_bytes().into())]).unwrap();
            let answer = self.hub.send("POST", &format!("/api/p/kim/p/{name}"), &token(who), &body);
            assert_eq!(answer.status, 200, "{}", answer.body);
            answer.json()
        };
        // Each answer that is put in place gets another one.
        static STAMP: AtomicU64 = AtomicU64::new(1);
        let stamp = STAMP.fetch_add(2, Ordering::Relaxed);
        let empty = Desk { workspace: None, tree: *EMPTY_TREE, stamp, turn: 0, ..Desk::default() };
        let has = call("start", json!({ "what": task }), empty.clone())["desk"].take();
        let edits = BTreeMap::from([(path.to_string(), Some(FileRef { kind: Kind::File, hash: Hash::of(text.as_bytes()) }))]);
        let [workspace, tree] = ["workspace", "tree"].map(|name| has[name].clone());
        call(does, with, Desk { workspace: serde_json::from_value(workspace).unwrap(), tree: serde_json::from_value(tree).unwrap(), stamp: stamp + 1, turn: 1, edits, ..empty });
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
        hub.send_away(&hub.people.find("p", Some("kim")).unwrap(), &kim(), person).unwrap();
    }

    pub fn soon(&self, what: &str, is_there: impl Fn() -> bool) {
        let begun = Instant::now();
        while !is_there() {
            assert!(begun.elapsed() < Duration::from_secs(60), "{what}: not within a minute");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Kim at the site.
pub fn kim() -> Caller {
    Caller { name: "kim".into(), owner: "kim".into(), person: true, ..Caller::default() }
}

/// What the site gives a browser for this token.
pub fn cookie(token: &str) -> String {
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
fn an_open_page_ends_with_whoever_is_sent_away_and_with_nobody_else() {
    let town = Town::new();
    let open = |who: &str| {
        let mut page = town.hub.begin("GET", "/kim/p/live?place=chat&since=0", &format!("{}connection: close\r\n", cookie(who)), 0);
        assert!(page.read(&mut [0; 4096]).unwrap() > 0);
        page
    };
    let [mut kims, mut bens] = [&town.kim, &town.ben].map(|who| open(who));
    town.send_away("ben");
    let mut rest = vec![];
    bens.read_to_end(&mut rest).unwrap();
    assert!(!String::from_utf8_lossy(&rest).contains("Good morning"));
    assert_eq!(town.hub.ask("GET", "/kim/p/live?place=chat&since=0", &cookie(&town.ben), "").status, 404);
    town.command(&town.ann, "kim/p", "say", json!({ "text": "Good morning" }));
    let (mut said, mut some) = (String::new(), [0; 4096]);
    while !said.contains("Good morning") {
        let n = kims.read(&mut some).unwrap();
        assert!(n > 0, "Kim's page ended as well");
        said += &String::from_utf8_lossy(&some[..n]);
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
fn a_page_does_nothing_for_a_computer_that_is_thrown_out_in_the_same_moment() {
    let town = Town::new();
    let people = &town.hub.server.hub.people;
    let lost = people.let_in_person("kim", None, "").unwrap();
    // It was let through already, and only the file knows.
    let kept = Hash::of(&Hash::of(lost.as_bytes()).0);
    people.write(|db| Ok(db.execute("DELETE FROM tokens WHERE hash = ?1", (kept,))?)).unwrap();
    for (path, body) in [("/kim/p/away", "person=ben"), ("/kim/p/heart", "likes=true")] {
        assert_eq!(town.hub.ask("POST", path, &token(&lost), body).status, 401, "{path}");
    }
    assert!(people.team(people.find("kim/p", Some("kim")).unwrap().id).unwrap().contains(&"ben".to_string()));
}

#[test]
fn what_is_in_line_is_out_with_whoever_handed_it_in() {
    let town = Town::new();
    assert_eq!(town.command(&town.kim, "kim/p", "policy", json!({ "set": { "checks": [{ "name": "gate", "run": "true" }] } })).status, 200);
    town.hand_in(&town.bob, "bob.txt", "coffee");
    let tell = |who: &str, what: &str, body: Value| town.hub.ask("POST", &format!("/api/p/kim/p/{what}"), &token(who), &body.to_string());
    // Somebody's computer hears what to check, and `passes` says that it is all fine.
    let begins = |who: &str| {
        let here = Here { computer: "1".into(), system: "Mac".into(), places: 1, ..Here::default() };
        let answer = tell(who, "checks", json!(here));
        assert_eq!(answer.status, 200, "{}", answer.body);
        serde_json::from_value::<Work>(answer.json()).unwrap().begin
    };
    let passes = |who: &str, job: &Job| {
        let check = &job.checks[0];
        let found = Found { tree: job.tree, name: check.name.clone(), run: check.run.clone(), passed: true, seconds: 0.1, output: String::new(), number: None, ran: None };
        tell(who, "news", json!(News { computer: "1".into(), job: job.id, found: Some(found), trouble: None, is_over: true })).status
    };
    let bens = std::cell::RefCell::new(vec![]);
    town.soon("the check begins", || {
        bens.replace(begins(&town.ben));
        !bens.borrow().is_empty()
    });
    town.send_away("ben");
    // What it found out comes too late.
    assert!([401, 404].contains(&passes(&town.ben, &bens.borrow()[0])));
    // What comes after it lands, so the line has gone past it.
    town.hand_in(&town.ann, "ann.txt", "tea");
    town.soon("hers lands", || {
        begins(&town.kim).iter().for_each(|job| _ = passes(&town.kim, job));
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
        assert_eq!((import.status, &import.json()["code"]), (404, &json!("elsewhere")), "import {from}: {}", import.body);
        assert_eq!(mirror.json()["code"], "not_here", "mirror {from}: {}", mirror.body);
    }
    assert!(!town.command(&town.eve, "own", "show", json!({ "what": "recipe.txt" })).body.contains(SECRET));
}

/// Where an answer leads on to, on a page and in a text.
fn leads_to(answer: &str) -> impl Iterator<Item = String> {
    let words = answer.split(|c: char| c.is_whitespace() || "\"'`(),;<>".contains(c)).map(|word| word.trim_end_matches(['.', ':']));
    words.filter(|word| ["/kim", "/ben", "/explore"].iter().any(|begin| word.starts_with(begin))).map(|word| word.replace("&amp;", "&"))
}

/// The changes that an answer names or leads to. What else is in the tags of a page are drawings.
fn changes(answer: &str) -> BTreeSet<i64> {
    let words = answer.split('<').filter_map(|part| part.rsplit('>').next()).flat_map(|text| text.split(|c: char| !c.is_alphanumeric()));
    let links = answer.split('/').filter_map(|link| link.split(|c: char| !c.is_alphanumeric()).next());
    words.chain(links).filter_map(|word| word.strip_prefix('C')?.parse().ok()).collect()
}

/// Goes everywhere from these addresses on, as a browser and as a program does it, and gives all that they read.
fn walk(town: &Town, who: &str, from: &[String]) -> BTreeMap<String, String> {
    std::thread::scope(|threads| {
        let ways = ["text/html", "*/*"].map(|accept| {
            threads.spawn(move || {
                let (mut read, mut next) = (BTreeMap::new(), from.to_vec());
                while let Some(path) = next.pop() {
                    if let Entry::Vacant(place) = read.entry(path) {
                        let answer = town.hub.ask("GET", place.key(), &format!("{who}accept: {accept}\r\n"), "").body;
                        next.extend(leads_to(&answer));
                        place.insert(answer);
                    }
                }
                read.into_iter().map(|(path, answer)| (format!("{path} as {accept}"), answer)).collect::<Vec<_>>()
            })
        });
        ways.into_iter().flat_map(|way| way.join().unwrap()).collect()
    })
}

#[test]
fn whoever_walks_through_a_public_project_from_outside_finds_nothing_that_is_the_teams() {
    let town = Town::new();
    let kims = &town.hub.server.hub;
    let project = kims.people.find("p", Some("kim")).unwrap();
    let last = || kims.enter(&project).unwrap().read(|view| view.head()).unwrap();
    let land = |task: &str, path: &str, text: &str, summary: &str, why: &str| town.edit(&town.ann, task, path, text, ("land", json!({ "summary": summary, "why": why })));
    let landed = |summary: &str| town.soon(summary, || last().summary == summary);
    // What was, up to the change with which it becomes public: its files are everybody's from then on, and nothing
    // that was said about them.
    land("marzipan 1", "recipe.txt", "Flour and water.", "marzipan 2", "marzipan 3");
    landed("marzipan 2");
    land("marzipan 18", "salt.txt", "A pinch.", "marzipan 19", "marzipan 20");
    landed("marzipan 19");
    let salt = last().id;
    land("Say what it is", "README.md", "# Bread\n\nHow we bake.\n", "marzipan 4", "marzipan 5");
    landed("marzipan 4");
    let begins = last().id;
    kims.people.set_public(&project, Some(begins)).unwrap();
    land("Write the oven down", "oven.rs", "/// How hot.\npub fn heat() -> u32 {\n    250\n}\n", "The oven is hot", "They asked for it.");
    landed("The oven is hot");
    // Whoever takes back what was before, and that again, does it in public, in words about what nobody else has read.
    for id in [salt, ChangeId(last().id.0 + 1)] {
        kims.enter(&project).unwrap().take_back(&kim(), id, "marzipan 21").unwrap();
        town.soon("it is taken back", || last().id > id && last().why == "marzipan 21");
    }
    // What is said, planned and edited in the team.
    let does = |who: &str, name: &str, args: Value| {
        let answer = town.command(who, "kim/p", name, args);
        assert_eq!(answer.status, 200, "{name}: {}", answer.body);
    };
    does(&town.ann, "say", json!({ "text": "marzipan 6, @bob" }));
    does(&town.ann, "say", json!({ "to": "oven.rs", "text": "marzipan 7" }));
    does(&town.kim, "task", json!({ "title": "marzipan 8", "spec": "marzipan 9" }));
    does(&town.kim, "policy", json!({ "set": { "approvals": 1 } }));
    town.edit(&town.bob, "marzipan 10", "oven.rs", "// marzipan 11\n", ("save", json!({ "note": "marzipan 12" })));
    land("marzipan 13", "sugar.txt", "marzipan 14", "marzipan 15", "marzipan 16");
    kims.begin("kim", "marzipan-17").unwrap();

    let from: Vec<String> = ["/", "/explore", "/kim", "/ben", "/kim/marzipan-17"].map(String::from).into_iter()
        .chain(["", "/chat", "/team", "/tasks", "/today", "/about", "/numbers", "/public", "/heart", "/back", "/undo", "/live?place=&since=0", "/live?place=chat&since=0", "/@ann", "/@bob", "/recipe.txt", "/salt.txt", "/sugar.txt", "/oven.rs", "/oven.rs:heat", "/oven.rs:1-9", "/heat", "/C1..", "/C1..C4", "/C2/recipe.txt", "/C5..", "/C5..C8", "/C7/salt.txt", "/proof?of=2&which=now", "/proof?of=2&which=before", "/about/README.md", "/about/recipe.txt"].map(|path| format!("/kim/p{path}")))
        .chain(["C", "T", "S", "M", "K", "W", "chat:M", "chat/M", "change/C", "proof?which=now&of="].iter().flat_map(|kind| (1..=9).map(move |n| format!("/kim/p/{kind}{n}"))))
        .collect();
    // As an agent asks for it. What isn't on trunk is read where somebody has it.
    let asked = |who: &str| {
        let ids = ["C", "T", "S", "M", "K"].iter().flat_map(|kind| (1..=9).map(move |n| json!({ "what": format!("{kind}{n}") })));
        let others = [json!({}), json!({ "what": "me" }), json!({ "what": "ann" }), json!({ "what": SECRET }), json!({ "what": "sugar.txt", "at": "ann" }), json!({ "what": "oven.rs", "at": "bob" }), json!({ "what": "recipe.txt", "at": "C2" })];
        ids.chain(others).map(|args| (format!("show {args}"), town.command(who, "kim/p", "show", args).body)).collect::<Vec<_>>()
    };
    // Otherwise the walk doesn't get to where these stand.
    let mut all = walk(&town, &cookie(&town.kim), &from);
    all.extend(asked(&town.kim));
    let numbers = |answer: &String| answer.split(SECRET).skip(1).filter_map(|rest| rest.trim_start_matches([' ', '-']).split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok()).collect::<Vec<_>>();
    let found: BTreeSet<u32> = all.values().flat_map(numbers).collect();
    let missed: Vec<_> = (1..=21).filter(|n| !found.contains(n)).collect();
    assert!(missed.is_empty(), "Kim doesn't find {missed:?}");
    let mut leaks = vec![];
    for (whose, who) in [("nobody", String::new()), ("Eve", cookie(&town.eve))] {
        let mut read = walk(&town, &who, &from);
        if whose == "Eve" {
            read.extend(asked(&town.eve));
        }
        for says in ["The oven is hot", "Takes back an earlier change", "Brings back an earlier change"] {
            assert!(read.iter().any(|(path, answer)| path.starts_with("/kim?day=") && answer.contains(says)), "{whose} doesn't read \"{says}\" on its day");
        }
        for (path, answer) in &read {
            // An error says the name back that somebody has asked for.
            let at = answer.match_indices(SECRET).map(|(at, _)| at).filter(|_| !path.contains(SECRET));
            leaks.extend(at.map(|at| format!("{whose} at {path}: {}", &answer[answer.floor_char_boundary(at.saturating_sub(60))..answer.ceil_char_boundary(at + 40)])));
            // A change has no page for them. A text names it, as that is its address, but none from before.
            let first = if path.ends_with("text/html") { i64::MAX } else { begins.0 };
            leaks.extend(changes(answer).into_iter().filter(|id| *id < first).map(|id| format!("{whose} at {path}: C{id}")));
        }
    }
    assert!(leaks.is_empty(), "{leaks:#?}");
}

#[test]
fn the_owner_reads_what_goes_for_good_and_on_a_hub_for_others_no_token_is_enough_for_that() {
    let town = Town::new();
    town.hand_in(&town.ann, "recipe.txt", "flour, water");
    town.soon("it lands", || town.has("recipe.txt", "flour"));
    let (path, kim) = ("/kim/p/forget?path=recipe.txt&also=a%20copy.txt", token(&town.kim));
    let page = town.hub.ask("GET", path, &kim, "");
    for part in ["one content of a copy.txt, recipe.txt, as of C2", "data-touch", "name=\"path\" value=\"recipe.txt\"", "name=\"also\" value=\"a copy.txt\"", "What nobody here can reach"] {
        assert!(page.body.contains(part), "{part}: {}", page.body);
    }
    assert!(town.hub.ask("GET", "/kim/p/forget?path=nothing.txt", &kim, "").body.contains("Nothing to take out."));

    town.hub.server.hub.set_origin("https://hub.example");
    let forget = |for_good: bool| town.command(&town.kim, "kim/p", "forget", json!({ "path": "recipe.txt", "also": ["a copy.txt"], "for_good": for_good }));
    assert_eq!(forget(false).status, 200);
    let no = forget(true);
    assert!(no.status == 403 && no.body.contains("https://hub.example/kim/p/forget?path=recipe%2Etxt&also=a%20copy%2Etxt"), "{no:?}");
    // Whoever makes the link can't hide a file behind others.
    let many: String = (1..8).map(|n| format!("&also=a{n}.txt")).collect();
    let page = town.hub.ask("GET", &format!("/kim/p/forget?path=recipe.txt{many}"), &token(&town.kim), "").body;
    assert!((1..8).all(|n| page.contains(&format!("<li>a{n}.txt</li>"))) && page.contains("<li>recipe.txt</li>"), "{page}");
    // Her agent is the one who finds it, and has something to pass on.
    let no = town.command(&town.ann, "kim/p", "forget", json!({ "path": "recipe.txt" }));
    assert!(no.status == 403 && no.body.contains("Give kim this link") && no.body.contains("/kim/p/forget?path=recipe%2Etxt"), "{no:?}");
    assert!(town.command(&town.kim, "kim/p", "show", json!({ "what": "recipe.txt", "at": "C2" })).body.contains(SECRET));
}

#[test]
fn what_the_owner_takes_out_on_the_page_is_gone() {
    let town = Town::new();
    town.hand_in(&town.ann, "recipe.txt", "flour, water");
    town.soon("it lands", || town.has("recipe.txt", "flour"));
    assert!(town.command(&town.kim, "kim/p", "show", json!({ "what": "recipe.txt", "at": "C2" })).body.contains(SECRET));
    let page = town.hub.ask("GET", "/kim/p/forget?path=recipe.txt", &token(&town.kim), "").body;
    let seen = page.split_once("name=\"seen\" value=\"").unwrap().1.split_once('"').unwrap().0;
    assert_eq!(town.hub.ask("POST", "/kim/p/forget", &token(&town.kim), "path=recipe.txt").status, 409, "it doesn't say what it has read");
    assert_eq!(town.hub.ask("POST", "/kim/p/forget", &token(&town.kim), &format!("path=recipe.txt&seen={seen}")).status, 204);
    assert!(!town.command(&town.kim, "kim/p", "show", json!({ "what": "recipe.txt", "at": "C2" })).body.contains(SECRET));
    assert!(town.hub.ask("GET", "/kim/p/forget?path=recipe.txt", &token(&town.kim), "").body.contains("Nothing to take out."));
}
