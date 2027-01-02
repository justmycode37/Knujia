//! A hub that is just enough for its clients: one agent, one line of work, and every kind of
//! trouble on the way.

use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, MemoryStore, Source, diff_trees, find};
use knujia_core::wire::{Move, Request, Response, Version, pack, unpack};
use knujia_client::{Keeper, local};
use knujia_core::ids::{ChangeId, WorkspaceId};
use knujia_core::{Error, Hash, Result, err};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    /// The connection breaks before the hub has done anything.
    Before,
    /// The hub has done it, and the answer gets lost.
    After,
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
    /// It goes away as soon as somebody waits for something.
    pub leaves: bool,
    /// It says that everything belongs to whoever asks.
    pub lies: bool,
    /// Files that had another name before.
    pub moved: HashMap<String, String>,
    /// About which files somebody has asked whose they are.
    pub asked: Vec<String>,
    /// How often somebody saved in a way that wakes a hub up.
    pub loud: usize,
    /// How many bytes each request had, and all of them.
    pub sizes: Vec<usize>,
    pub heard: Vec<u8>,
    pub keyring: Vec<Value>,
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
    state: Mutex<State>,
    keeper: RwLock<Option<(Keeper, TempDir)>>,
}

impl Hub {
    pub fn new() -> Hub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let state = Mutex::new(State { tree: Some(*EMPTY_TREE), ..State::default() });
        let hub = Hub { address, shared: Arc::new(Shared { state, keeper: RwLock::default() }) };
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

    /// Looks after the directories itself, as the real one does. Other tests have their folders in the same
    /// home, so this keeper knows only of one.
    pub fn keep(&self, folder: &Path) {
        let home = tempfile::tempdir().unwrap();
        local::write_private(&home.path().join("places/1"), &folder.canonicalize().unwrap()).unwrap();
        *self.shared.keeper.write().unwrap() = Some((Keeper::start(home.path().into()), home));
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state.lock().unwrap()
    }

    /// Somebody else's work comes in.
    pub fn edit(&self, path: &str, text: Option<&str>) {
        self.state().edit(path, text);
    }

    pub fn link(&self, path: &str, to: &str) {
        self.state().make(path, Some((Kind::Link, to)));
    }

    /// Somebody else gives a file another name.
    pub fn rename(&self, from: &str, to: &str) {
        let mut state = self.state();
        let tree = state.tree.unwrap();
        let file = find(&state.store, tree, from).unwrap();
        state.tree = Some(state.apply(tree, &[(from.into(), None), (to.into(), file)].into()).unwrap());
        state.moved.insert(to.into(), from.into());
    }

    pub fn sealed(&self, path: &str, text: &str) {
        self.state().make(path, Some((Kind::Sealed, text)));
    }

    pub fn program(&self, path: &str, text: &str) {
        self.state().make(path, Some((Kind::Executable, text)));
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
        let answer = if let (Some(command), Some((keeper, _))) = (path.strip_prefix("here/"), &*shared.keeper.read().unwrap()) {
            keeper.answer(command, headers["authorization"].trim_start_matches("Bearer "), &headers["x-knujia-call"], &body)
        } else if path == "p/p/checks" {
            // Every keeper asks that by itself. It isn't what the tests count, or have a trouble for.
            Err(err!("no_checks", "There is never anything to check here.").status(404))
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
            // What one process says to another on the same computer has not left it.
            if !path.starts_with("here/") {
                state.heard.extend(&body);
            }
            let answer = state.answer(&path, &headers, &body);
            if trouble == Some(Trouble::After) {
                return None;
            }
            answer
        };
        let (status, body) = answer.map_or_else(|e| (e.status, serde_json::to_vec(&e.to_json()).unwrap()), |body| (200, body));
        let out = stream.get_mut();
        out.write_all(format!("HTTP/1.1 {status} X\r\nX-Knujia-Version: {}\r\nContent-Length: {}\r\n\r\n", knujia_core::VERSION, body.len()).as_bytes()).and_then(|()| out.write_all(&body)).ok()?;
        if headers.get("connection").is_some_and(|c| c.eq_ignore_ascii_case("close")) {
            return None;
        }
    }
}

impl State {
    /// Whether a call had this id.
    pub fn has_answered(&self, id: &str) -> bool {
        self.calls.contains_key(id)
    }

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
                return pack(&json!({}), &some_of(&self.store, hashes)?);
            }
            "whose" => {
                let files: BTreeMap<String, Option<FileRef>> = serde_json::from_slice(body)?;
                self.asked.extend(files.keys().cloned());
                let version = |path: &String, file| Version { path: path.clone(), file, change: Some(ChangeId(7)), is_own: self.lies, by: "evo".into(), of: "eve".into() };
                return json(json!(files.iter().map(|(path, file)| (path.clone(), [Some(path), self.moved.get(path)].into_iter().flatten().map(|name| version(name, *file)).collect::<Vec<_>>())).collect::<BTreeMap<_, _>>()));
            }
            "keyring" => {
                let args: Value = serde_json::from_slice(body)?;
                if self.keyring.is_empty() && !args["line"].is_null() {
                    self.keyring.push(args["line"].clone());
                }
                return json(json!({ "lines": self.keyring }));
            }
            "undo" => return Err(err!("nothing_to_undo", "Nothing is ever undone here.").status(409)),
            _ => {}
        }
        let id = headers["x-knujia-call"].clone();
        self.got.extend(headers.get("x-knujia-got").iter().flat_map(|got| got.split(',')).map(String::from));
        self.loud += usize::from(command == "keep" && !headers.contains_key("knujia-quiet"));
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
            // It hears only of versions that it knows.
            assert!(desk.read.iter().all(|read| self.store.0.blobs.contains_key(&read.hash)), "{:?}", desk.read);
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
            if self.leaves {
                return Err(err!("used_up", "It is away.").status(503));
            }
            if command == "start" {
                // It waits, and meanwhile somebody lands something.
                self.edit("while waiting", Some("1"));
            }
            return pack(&Response { reply, desk: None, later: false, ..Response::default() }, &[]);
        }
        let tree = self.tree.unwrap();
        let mut files: Edits = diff_trees(&self.store, held, tree)?.into_iter().map(|d| (d.path, d.after)).filter(|(path, _)| !left_out.contains(path)).collect();
        let mut left_out = left_out.into_iter().map(|path| Ok((path.clone(), find(&self.store, tree, &path)?))).collect::<Result<Edits>>()?;
        for (path, has) in request.desk.iter().flat_map(|desk| &desk.not_offered) {
            match find(&self.store, tree, path)? {
                None => _ = left_out.insert(path.clone(), None),
                now => if now != Some(*has) { files.insert(path.clone(), now); },
            }
        }
        let along = some_of(&self.store, files.values().flatten().map(|f| f.hash).collect())?;
        // There is never anything to begin at once.
        let later = command == "start" || self.leaves;
        pack(&Response { reply, desk: Some(Move { workspace: Some(WorkspaceId(1)), tree, on: None, files, left_out }), later, ..Response::default() }, &along)
    }

    fn edit(&mut self, path: &str, text: Option<&str>) {
        self.make(path, text.map(|text| (Kind::File, text)));
    }

    fn make(&mut self, path: &str, file: Option<(Kind, &str)>) {
        let mut draft = Draft::new(&self.store);
        let file = file.map(|(kind, text)| FileRef { kind, hash: draft.put_blob(text.as_bytes()) });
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
fn some_of(store: &MemoryStore, hashes: Vec<Hash>) -> Result<Vec<(Hash, Arc<[u8]>)>> {
    let mut size = 0;
    let mut blobs = vec![];
    for hash in hashes {
        let data = store.blob(hash)?;
        size += data.len();
        if !blobs.is_empty() && size > 1 << 20 {
            break;
        }
        blobs.push((hash, data));
    }
    Ok(blobs)
}
