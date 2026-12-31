//! A hub that is just enough for its clients: one agent, one line of work, and every kind of
//! trouble on the way. Or the heart of the real one, with the same trouble.

use knujia_core::objects::{Draft, EMPTY_TREE, Edits, MemoryStore, Source, diff_trees, find, NewObjects};
use knujia_core::wire::{Move, Request, Response, pack, unpack};
use knujia_client::Keeper;
use knujia_core::commands::Call;
use knujia_core::ids::WorkspaceId;
use knujia_core::{Error, Hash, Result, err};
use knujia_hub::{Caller, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    /// The connection breaks before the hub has done anything.
    Before,
    /// The hub has done it, and the answer gets lost.
    After,
    /// The connection breaks, and the hub gets the request only after later ones.
    Late,
    /// The hub has lost its snapshots, as if it came from an older copy.
    Forgets,
}

#[derive(Default)]
pub struct State {
    pub store: MemoryStore,
    pub tree: Option<Hash>,
    /// What happens to the next requests.
    pub trouble: Vec<Trouble>,
    /// Commands that were really done, without `keep`.
    pub done: Vec<(String, Value)>,
    pub joined: Vec<Value>,
    /// Who has brought in a file with the name lie.txt.
    pub liars: Vec<String>,
    /// Whose program has ended.
    pub gone: Vec<String>,
    pub got: Vec<String>,
    pub read: Vec<String>,
    /// The hub can't keep this one.
    pub refuses: Option<String>,
    /// How many bytes each request had.
    pub sizes: Vec<usize>,
    /// Whether an answer was given, by the id of its call.
    calls: HashMap<String, Value>,
    /// As in the real one: the state in which a directory was seen last, by its stamp.
    desks: HashMap<u64, Hash>,
}

pub struct Hub {
    pub address: String,
    shared: Arc<Shared>,
}

struct Shared {
    /// If it is there, it does the commands.
    real: Option<Arc<Project>>,
    state: Mutex<State>,
    keeper: RwLock<Option<Keeper>>,
}

impl Hub {
    pub fn new() -> Hub {
        Hub::with(None)
    }

    pub fn with(real: Option<Arc<Project>>) -> Hub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let state = Mutex::new(State { tree: Some(*EMPTY_TREE), ..State::default() });
        let hub = Hub { address, shared: Arc::new(Shared { real, state, keeper: RwLock::default() }) };
        let shared = hub.shared.clone();
        // It ends with the test process. Nothing it holds is outside of it.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                std::thread::spawn(move || serve(stream, &shared));
            }
        });
        hub
    }

    /// Looks after the directories itself, as the real one does.
    pub fn keep(&self, home: PathBuf) {
        *self.shared.keeper.write().unwrap() = Some(Keeper::start(home, self.address.clone()));
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state.lock().unwrap()
    }

    /// Somebody else's work comes in.
    pub fn edit(&self, path: &str, text: Option<&str>) {
        self.state().edit(path, text);
    }

    pub fn files(&self) -> BTreeMap<String, String> {
        let state = self.state();
        let files = knujia_core::objects::files(&state.store, state.tree.unwrap()).unwrap();
        files.into_iter().map(|(path, file)| (path, String::from_utf8_lossy(&state.store.blob(file.hash).unwrap()).into_owned())).collect()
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
        let answer = if let (Some(command), Some(keeper)) = (path.strip_prefix("here/"), &*shared.keeper.read().unwrap()) {
            keeper.answer(command, headers["authorization"].trim_start_matches("Bearer "), &headers["x-knujia-call"], &body)
        } else {
            let mut state = shared.state.lock().unwrap();
            let trouble = if path.is_empty() { None } else { state.trouble.pop() };
            if trouble == Some(Trouble::Before) {
                return None;
            }
            if trouble == Some(Trouble::Forgets) {
                let State { store, tree, .. } = &mut *state;
                (*store, *tree) = (MemoryStore::default(), Some(*EMPTY_TREE));
                state.desks.clear();
            }
            state.sizes.push(body.len());
            let answer = match (&shared.real, path.strip_prefix("p/p/")) {
                (Some(project), Some(command)) => {
                    // Not one after the other, as the real ones come.
                    drop(state);
                    if trouble == Some(Trouble::Late) {
                        _ = stream.get_ref().shutdown(Shutdown::Both);
                        std::thread::sleep(Duration::from_millis(body.len() as u64 % 40));
                    }
                    real(project, command, &headers, &body)
                }
                _ => state.answer(&path, &headers, &body),
            };
            if matches!(trouble, Some(Trouble::After | Trouble::Late)) {
                return None;
            }
            answer
        };
        let (status, body) = answer.map_or_else(|e| (e.status, serde_json::to_vec(&e.to_json()).unwrap()), |body| (200, body));
        let out = stream.get_mut();
        out.write_all(format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes()).and_then(|()| out.write_all(&body)).ok()?;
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
    let who = Caller { session: name.clone(), person: name == "person", name, model: "m".into() };
    let (request, blobs) = unpack::<Request>(body)?;
    let answer = project.call(&who, &headers["x-knujia-call"], &Call::read(command, request.args)?, request.desk.as_ref(), &blobs)?;
    pack(&Response { reply: answer.reply.into(), desk: answer.desk, later: !answer.until.is_empty() }, &answer.blobs)
}

impl State {
    fn answer(&mut self, path: &str, headers: &HashMap<String, String>, body: &[u8]) -> Result<Vec<u8>> {
        let json = |value: Value| Ok(serde_json::to_vec(&value)?);
        if path.is_empty() {
            return json(json!({ "knujia": knujia_core::VERSION, "pid": std::process::id() }));
        }
        let token = headers["authorization"].strip_prefix("Bearer ").unwrap_or_default();
        if token.is_empty() {
            return Err(err!("no_access", "Who are you?").status(401));
        }
        if body.windows(7).any(|part| part == b"lie.txt") {
            self.liars.push(token.into());
        }
        match path {
            "projects" => return json(json!({ "created": "p" })),
            "join" => {
                let args: Value = serde_json::from_slice(body)?;
                self.joined.push(args.clone());
                let name = args["name"].as_str().map_or(format!("agent-{}", self.joined.len()), String::from);
                return json(json!({ "agent": name, "model": "m", "token": format!("token of {name}") }));
            }
            _ => {}
        }
        if path.starts_with("here/") {
            return Err(err!("no_keeper", "Do it yourself.").status(404));
        }
        let command = path.strip_prefix("p/p/").ok_or_else(|| err!("no_project", "Which one?").status(404))?;
        match command {
            "gone" => {
                self.gone.push(token.into());
                return json(json!({}));
            }
            "blobs" => {
                let (_, blobs) = unpack::<Value>(body)?;
                self.store.0.blobs.extend(blobs);
                return json(json!({}));
            }
            "fetch" => {
                let hashes: Vec<Hash> = serde_json::from_value(serde_json::from_slice::<Value>(body)?["blobs"].clone())?;
                return pack(&json!({}), &some_of(&self.store, hashes));
            }
            "undo" => return Err(err!("nothing_to_undo", "Nothing is ever undone here.").status(409)),
            _ => {}
        }
        let id = headers["x-knujia-call"].clone();
        self.got.extend(headers.get("x-knujia-got").iter().flat_map(|got| got.split(',')).map(String::from));
        let (request, blobs) = unpack::<Request>(body)?;
        let mut left_out = vec![];
        let mut held = *EMPTY_TREE;
        if let Some(desk) = &request.desk {
            let since = self.desks.get(&desk.stamp).copied().unwrap_or(desk.tree);
            if !self.store.0.trees.contains_key(&since) && since != *EMPTY_TREE || !self.store.0.trees.contains_key(&desk.tree) && desk.tree != *EMPTY_TREE {
                return Err(err!("unknown_snapshot", "Never seen it.").status(409));
            }
            let missing: HashSet<Hash> = desk.edits.values().flatten().map(|f| f.hash).filter(|h| !blobs.contains_key(h) && !self.store.0.blobs.contains_key(h)).collect();
            if !missing.is_empty() {
                return Err(err!("missing_object", "Send them.").status(409).with("missing", missing));
            }
            self.store.0.blobs.extend(blobs);
            self.read.extend(desk.read.iter().map(|read| read.path.clone()));
            let mut edits = desk.edits.clone();
            left_out.extend(edits.keys().filter(|path| Some(*path) == self.refuses.as_ref()).cloned());
            edits.retain(|path, _| !left_out.contains(path));
            held = self.apply(desk.tree, &edits)?;
            // Only what is new since the last time comes on top of what the hub has now.
            let news: Edits = diff_trees(&self.store, since, held)?.into_iter().map(|d| (d.path, d.after)).collect();
            self.tree = Some(self.apply(self.tree.unwrap(), &news)?);
            self.desks.insert(desk.stamp, held);
        }
        let reply = match self.calls.get(&id) {
            Some(reply) => reply.clone(),
            None if command == "keep" => json!({}),
            None => {
                self.done.push((command.into(), request.args));
                let reply = json!({ "n": self.done.len() });
                self.calls.insert(id, reply.clone());
                reply
            }
        };
        if request.desk.is_none() {
            if command == "start" {
                // It waits, and meanwhile somebody lands something.
                self.edit("while waiting", Some("1"));
            }
            return pack(&Response { reply, desk: None, later: false }, &[]);
        }
        let tree = self.tree.unwrap();
        let files: Edits = diff_trees(&self.store, held, tree)?.into_iter().map(|d| (d.path, d.after)).filter(|(path, _)| !left_out.contains(path)).collect();
        let along = some_of(&self.store, files.values().flatten().map(|f| f.hash).collect());
        let left_out = left_out.into_iter().map(|path| Ok((path.clone(), find(&self.store, tree, &path)?))).collect::<Result<_>>()?;
        // There is never anything to begin at once.
        let later = command == "start";
        pack(&Response { reply, desk: Some(Move { workspace: Some(WorkspaceId(1)), tree, files, left_out }), later }, &along)
    }

    fn edit(&mut self, path: &str, text: Option<&str>) {
        let mut draft = Draft::new(&self.store);
        let file = text.map(|text| draft.put_blob(text.as_bytes())).map(|hash| knujia_core::objects::FileRef { kind: knujia_core::objects::Kind::File, hash });
        let tree = draft.apply(self.tree.unwrap(), &[(path.to_string(), file)].into()).unwrap().tree;
        let new = draft.new;
        self.store.keep(new);
        self.tree = Some(tree);
    }

    fn apply(&mut self, tree: Hash, edits: &Edits) -> Result<Hash, Error> {
        let mut draft = Draft::new(&self.store);
        let tree = draft.apply(tree, edits)?.tree;
        let new = draft.new;
        self.store.keep(new);
        Ok(tree)
    }
}

/// An answer has its limits: here 1 MB, or one file.
fn some_of(store: &MemoryStore, hashes: Vec<Hash>) -> Vec<(Hash, Arc<[u8]>)> {
    let mut size = 0;
    let blobs = hashes.into_iter().map(|hash| (hash, store.blob(hash).unwrap()));
    blobs.take_while(|(_, data)| {
        let fits = size == 0 || size + data.len() <= 1 << 20;
        size += data.len();
        fits
    }).collect()
}
