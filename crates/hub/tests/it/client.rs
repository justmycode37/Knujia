//! Real client + keeper + hub over HTTP, with dropped and late connections.

use knujia_client::{Client, Keeper, Person, Who, local};
use knujia_core::commands::Call;
use knujia_core::objects::{NewObjects, Source};
use knujia_core::wire::{Request, Response, pack, unpack};
use knujia_core::{Hash, Result};
use knujia_hub::{Caller, Project, back};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, RwLock};
use std::time::Duration;
use tempfile::TempDir;

#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    Before,
    After,
    Late,
}

struct Shared {
    project: Arc<Project>,
    trouble: Mutex<Vec<Trouble>>,
    keeper: RwLock<Option<(Keeper, TempDir)>>,
    /// How many bytes have gone out.
    out: AtomicUsize,
}

struct Bridge {
    address: String,
    shared: Arc<Shared>,
}

impl Bridge {
    fn new(project: Arc<Project>) -> Bridge {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared { project, trouble: Mutex::default(), keeper: RwLock::default(), out: AtomicUsize::new(0) });
        let running = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let running = running.clone();
                std::thread::spawn(move || serve(stream, &running));
            }
        });
        Bridge { address, shared }
    }

    /// Other tests have their folders in the same home, so this keeper knows only of one.
    fn keep(&self, folder: &Path) {
        let home = tempfile::tempdir().unwrap();
        local::write_private(&home.path().join("places/1"), &folder.canonicalize().unwrap()).unwrap();
        *self.shared.keeper.write().unwrap() = Some((Keeper::start(home.path().into()), home));
    }
}

fn serve(stream: TcpStream, shared: &Shared) -> Option<()> {
    let mut stream = BufReader::new(stream);
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).ok().filter(|size| *size > 0)?;
        let path = line.split(' ').nth(1)?.strip_prefix("/api")?.trim_start_matches('/').to_string();
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(": ") else { break };
            headers.insert(name.to_ascii_lowercase(), value.to_string());
        }
        let mut body = vec![0; headers.get("content-length").map_or(0, |n| n.parse().unwrap())];
        stream.read_exact(&mut body).ok()?;
        let answer = if let (Some(command), Some((keeper, _))) = (path.strip_prefix("here/"), &*shared.keeper.read().unwrap()) {
            keeper.answer(command, headers["authorization"].trim_start_matches("Bearer "), &headers["x-knujia-call"], &body)
        } else {
            let trouble = if path.is_empty() { None } else { shared.trouble.lock().unwrap().pop() };
            if trouble == Some(Trouble::Before) {
                return None;
            }
            let answer = match path.as_str() {
                "" => Ok(serde_json::to_vec(&json!({ "knujia": knujia_core::VERSION, "pid": std::process::id() })).unwrap()),
                "projects" => Ok(serde_json::to_vec(&json!({ "created": "p" })).unwrap()),
                "join" => {
                    let args: Value = serde_json::from_slice(&body).unwrap();
                    let name = args["name"].as_str().unwrap().to_string();
                    Ok(serde_json::to_vec(&json!({ "agent": name, "model": "m", "token": format!("token of {name}") })).unwrap())
                }
                _ if let Some(command) = path.strip_prefix("p/p/") => {
                    if trouble == Some(Trouble::Late) {
                        _ = stream.get_ref().shutdown(Shutdown::Both);
                        std::thread::sleep(Duration::from_millis(body.len() as u64 % 40));
                    }
                    real(&shared.project, command, &headers, &body)
                }
                _ => Err(knujia_core::err!("no_keeper", "Do it yourself.").status(404)),
            };
            if matches!(trouble, Some(Trouble::After | Trouble::Late)) {
                return None;
            }
            answer
        };
        let (status, body) = answer.map_or_else(|e| (e.status, serde_json::to_vec(&e.to_json()).unwrap()), |body| (200, body));
        shared.out.fetch_add(body.len(), Ordering::Relaxed);
        let out = stream.get_mut();
        out.write_all(format!("HTTP/1.1 {status} X\r\nX-Knujia-Version: {}\r\nContent-Length: {}\r\n\r\n", knujia_core::VERSION, body.len()).as_bytes()).and_then(|()| out.write_all(&body)).ok()?;
        if headers.get("connection").is_some_and(|c| c.eq_ignore_ascii_case("close")) {
            return None;
        }
    }
}

fn real(project: &Project, command: &str, headers: &HashMap<String, String>, body: &[u8]) -> Result<Vec<u8>> {
    if command == "fetch" {
        let hashes: Vec<Hash> = serde_json::from_value(serde_json::from_slice::<Value>(body)?["blobs"].clone())?;
        let blobs = project.read(|view| hashes.iter().map(|hash| Ok((*hash, view.blob(*hash)?))).collect::<Result<Vec<_>>>())?;
        return pack(&json!({}), &blobs);
    }
    if command == "blobs" {
        let (_, blobs) = unpack::<Value>(body)?;
        let packed = project.read(|view| view.pack(NewObjects { blobs, ..NewObjects::default() }))?;
        project.write(|tx| tx.put(&packed))?;
        return pack(&json!({}), &[]);
    }
    let name = headers["authorization"].strip_prefix("Bearer token of ").unwrap_or("person").to_string();
    let who = Caller { session: name.clone(), person: name == "person", name, model: "m".into(), ..Caller::default() };
    let (request, blobs) = unpack::<Request>(body)?;
    let mut answer = project.call(&who, &headers["x-knujia-call"], &Call::read(command, request.args)?, request.desk.as_ref(), &blobs)?;
    let known: Vec<_> = request.knows.into_iter().chain(request.before).collect();
    let landed = back::along(project, &known, None, request.desk.as_ref(), &mut answer)?;
    pack(&Response { reply: answer.reply.into(), desk: answer.desk, later: !answer.until.is_empty(), landed, ..Response::default() }, &answer.blobs)
}

fn home() -> PathBuf {
    static HOME: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("knujia-hub-client-test-{}", std::process::id()));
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

struct DeskWorld {
    hub: Bridge,
    dir: TempDir,
}

impl DeskWorld {
    fn on(project: Arc<Project>) -> DeskWorld {
        home();
        let hub = Bridge::new(project);
        let dir = tempfile::tempdir().unwrap();
        local::save_token(&hub.address, "person").unwrap();
        let person = Person::at(&hub.address).unwrap();
        person.create_project("p").unwrap();
        person.settle_in("p", dir.path()).unwrap();
        DeskWorld { hub, dir }
    }

    fn agent(&self, name: &str) -> Client {
        let client = Client::find(self.dir.path(), Who { name: Some(name.into()), ..Who::default() }).unwrap();
        if client.agent().is_none() {
            client.call("keep", json!({})).unwrap();
        }
        client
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

#[test]
fn a_picture_that_proves_something_need_not_be_part_of_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = knujia_hub::Hub::open(dir.path()).unwrap().create("p").unwrap();
    let w = DeskWorld::on(project.clone());
    let agent = w.agent("ann");
    let elsewhere = dir.path().join("old.png");
    fs::write(&elsewhere, "old").unwrap();
    write(&agent, ".gitignore", "shots/\n");
    write(&agent, "shots/new.png", "new");
    let land = |proof: &str| agent.call("land", json!({ "summary": "s", "why": "w", "proof": proof }));
    assert!(land("shots/none.png").unwrap_err().is("bad_proof"));
    fs::File::create(w.dir.path().join("film.mov")).unwrap().set_len(65 << 20).unwrap();
    assert!(land(w.dir.path().join("film.mov").to_str().unwrap()).unwrap_err().message.contains("at most 64 MB"));
    land(&format!("{} -> shots/new.png", elsewhere.display())).unwrap();
    let proof = project.read(|view| view.column::<String>("SELECT json_extract(detail, '$.proof') FROM changes WHERE id = 2", ())).unwrap().remove(0);
    assert!(["old", "new"].iter().all(|text| proof.contains(&Hash::of(text.as_bytes()).to_string())), "{proof}");
    assert!(!proof.contains('@') && !agent.dir().join("old.png").exists(), "{proof}");
}

#[test]
fn what_lands_travels_once_to_all_directories_of_a_computer() {
    let dir = tempfile::tempdir().unwrap();
    let project = knujia_hub::Hub::open(dir.path()).unwrap().create("p").unwrap();
    let w = DeskWorld::on(project.clone());
    let team = ["ann", "bob", "cid", "dan", "eva"].map(|name| w.agent(name));
    let land = |text: &str| {
        write(&team[0], "large.txt", text);
        write(&team[0], "small.txt", &text[..9]);
        team[0].call("land", json!({ "summary": "s", "why": "w" })).unwrap();
    };
    let save = || team.iter().for_each(|agent| _ = agent.call("save", json!({})).unwrap());
    land(&"one line\n".repeat(25_000));
    save();
    let out = || w.hub.shared.out.swap(0, Ordering::Relaxed);
    out();
    let mut text = String::new();
    // Some directories are behind by one change, and some by more.
    for n in 0..3 {
        text = format!("{n} is new\n").repeat(25_000);
        land(&text);
        team[1].call("save", json!({})).unwrap();
    }
    save();
    assert!(team.iter().all(|agent| on_disk(agent)["large.txt"] == text));
    let sent = out();
    assert!(sent < 3 * text.len() * 11 / 10, "{sent} bytes for 3 changes of {} in 5 directories", text.len());

    // Without the receipts it comes from the hub as before.
    land(&"the last\n".repeat(25_000));
    let receipts = &Hash::of(format!("{}\np", w.hub.address).as_bytes()).to_string()[..16];
    fs::remove_dir_all(home().join("landed").join(receipts)).unwrap();
    save();
    assert!(team.iter().all(|agent| on_disk(agent)["large.txt"].starts_with("the last")));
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
        let w = DeskWorld::on(project);
        let team = NAMES.map(|name| w.agent(name));
        // Everybody has a part of this file, far enough from the others.
        let shared = |values: &[u64]| (0..3).map(|i| format!("{}: {}\n{}", NAMES[i], values[i], "-\n".repeat(9))).collect::<String>();
        write(&team[0], "shared", &shared(&[0; 3]));
        land(&team[0]).unwrap();
        for agent in &team {
            agent.call("save", json!({})).unwrap();
        }
        if seed % 2 == 1 {
            w.hub.keep(w.dir.path());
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
                *w.hub.shared.trouble.lock().unwrap() = (0..below(4)).map(|_| [Trouble::Before, Trouble::After, Trouble::Late][below(3) as usize]).collect();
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
        w.hub.shared.trouble.lock().unwrap().clear();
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
