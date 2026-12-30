//! A real hub without a server, and agents whose directories are in memory.

use knujia_core::commands::{Call, Mark, find};
use knujia_core::ids::WorkspaceId;
use knujia_core::merge::has_markers;
use knujia_core::objects::{self, EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result};
use knujia_hub::{Answer, Caller, Hub, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct World {
    pub hub: Hub,
    pub project: Arc<Project>,
    home: tempfile::TempDir,
}

impl World {
    pub fn new() -> World {
        World::with(&[])
    }

    /// A project that begins with some files.
    pub fn with(files: &[(&str, &str)]) -> World {
        let home = tempfile::tempdir().unwrap();
        let hub = Hub::open(home.path()).unwrap();
        let project = hub.create("test").unwrap();
        let world = World { hub, project, home };
        if !files.is_empty() {
            let mut first = world.agent("first");
            files.iter().for_each(|(path, text)| first.write(path, text));
            first.land("The first files");
        }
        world
    }

    /// The hub stops and starts again.
    pub fn restart(self) -> World {
        let World { hub, project, home } = self;
        drop((hub, project));
        let hub = Hub::open(home.path()).unwrap();
        let project = hub.project("test").unwrap();
        World { hub, project, home }
    }

    /// An agent with an empty directory.
    pub fn agent(&self, name: &str) -> Agent {
        Agent::new(&self.project, Caller { name: name.into(), model: format!("model-{name}"), session: format!("talk-{name}"), person: false })
    }

    pub fn person(&self, name: &str) -> Agent {
        Agent::new(&self.project, Caller { name: name.into(), person: true, ..Caller::default() })
    }

    /// The files on trunk.
    pub fn trunk(&self) -> BTreeMap<String, String> {
        self.project.read(|view| texts(view, view.head()?.tree)).unwrap()
    }

    /// Everybody has been silent for too long.
    pub fn time_out(&self) {
        let rules = self.project.policy();
        self.project.set_policy(knujia_core::policy::Policy { agent_timeout_min: 0, ..(*rules).clone() }).unwrap();
        self.project.tick().unwrap();
        self.project.set_policy((*rules).clone()).unwrap();
    }
}

fn texts(source: &dyn objects::Source, tree: Hash) -> Result<BTreeMap<String, String>> {
    objects::files(source, tree)?.into_iter().map(|(path, file)| Ok((path, String::from_utf8_lossy(&source.blob(file.hash)?).into_owned()))).collect()
}

/// Whoever has a directory: an agent, or a person.
pub struct Agent {
    project: Arc<Project>,
    pub who: Caller,
    /// What is on its disk.
    pub files: BTreeMap<String, (Kind, Arc<[u8]>)>,
    /// What the snapshot has.
    base: BTreeMap<String, FileRef>,
    pub tree: Hash,
    pub workspace: Option<WorkspaceId>,
    pub stamp: u64,
    pub turn: u64,
}

static COUNT: AtomicU64 = AtomicU64::new(1);

fn count() -> u64 {
    COUNT.fetch_add(1, Ordering::Relaxed)
}

impl Agent {
    fn new(project: &Arc<Project>, who: Caller) -> Agent {
        Agent { project: project.clone(), who, files: BTreeMap::new(), base: BTreeMap::new(), tree: *EMPTY_TREE, workspace: None, stamp: count(), turn: 0 }
    }

    /// Another directory of the same agent.
    pub fn elsewhere(&self) -> Agent {
        Agent::new(&self.project, self.who.clone())
    }

    /// Forgets which snapshot the directory holds, so that every file counts as an edit.
    pub fn start_over(&mut self) {
        self.base.clear();
        (self.tree, self.workspace, self.stamp, self.turn) = (*EMPTY_TREE, None, count(), 0);
    }

    // --- Its files ---

    pub fn write(&mut self, path: &str, text: &str) {
        let kind = self.files.get(path).map_or(Kind::File, |(kind, _)| *kind);
        self.files.insert(path.into(), (kind, text.as_bytes().into()));
    }

    pub fn remove(&mut self, path: &str) {
        assert!(self.files.remove(path).is_some(), "{path} isn't there");
    }

    pub fn read(&self, path: &str) -> String {
        let (_, data) = self.files.get(path).unwrap_or_else(|| panic!("{} has no {path}, only {:?}", self.who.name, self.files.keys()));
        String::from_utf8_lossy(data).into_owned()
    }

    /// Settles all conflicts: everything that either side has stays, once.
    pub fn keep_both(&mut self) {
        for (_, data) in self.files.values_mut().filter(|(_, data)| has_markers(data)) {
            let text = String::from_utf8_lossy(data).into_owned();
            let (mut lines, mut inside, mut before) = (vec![], false, false);
            for line in text.lines() {
                match line {
                    _ if line.starts_with("<<<<<<< yours: ") => (inside, before) = (true, false),
                    _ if line.starts_with(">>>>>>> trunk: ") => (inside, before) = (false, false),
                    "||||||| before" => before = true,
                    "=======" => before = false,
                    _ if before => {}
                    _ => lines.push((inside, line)),
                }
            }
            let mut kept: BTreeSet<&str> = lines.iter().filter(|(inside, _)| !inside).map(|(_, line)| *line).collect();
            lines.retain(|(inside, line)| !inside || kept.insert(line));
            *data = lines.iter().map(|(_, line)| format!("{line}\n")).collect::<String>().into_bytes().into();
        }
    }

    // --- Its calls ---

    /// What its client sends along.
    pub fn desk(&mut self) -> (Desk, Blobs) {
        let now: BTreeMap<String, FileRef> = self.files.iter().map(|(path, (kind, data))| (path.clone(), FileRef { kind: *kind, hash: Hash::of(data) })).collect();
        let mut edits = Edits::new();
        let mut blobs = Blobs::new();
        for (path, file) in &now {
            if self.base.get(path) != Some(file) {
                edits.insert(path.clone(), Some(*file));
                blobs.insert(file.hash, self.files[path].1.clone());
            }
        }
        edits.extend(self.base.keys().filter(|path| !now.contains_key(*path)).map(|path| (path.clone(), None)));
        self.turn += 1;
        (Desk { workspace: self.workspace, tree: self.tree, stamp: self.stamp, turn: self.turn, edits, read: vec![] }, blobs)
    }

    fn send(&mut self, id: &str, command: &str, args: Value) -> Result<Answer> {
        let call = Call::read(command, args)?;
        let (desk, blobs) = self.desk();
        let desk = find(command)?.is(Mark::Desk).then_some(desk);
        self.project.call(&self.who, id, &call, desk.as_ref(), &blobs)
    }

    /// What its client does with the answer.
    fn put(&mut self, to: Move, blobs: Vec<(Hash, Arc<[u8]>)>) {
        let blobs: Blobs = blobs.into_iter().collect();
        for (path, file) in to.files {
            match file {
                None => _ = self.files.remove(&path),
                Some(file) => _ = self.files.insert(path, (file.kind, blobs[&file.hash].clone())),
            }
        }
        self.base = self.files.iter().map(|(path, (kind, data))| (path.clone(), FileRef { kind: *kind, hash: Hash::of(data) })).collect();
        for (path, file) in to.left_out {
            match file {
                None => _ = self.base.remove(&path),
                Some(file) => _ = self.base.insert(path, file),
            }
        }
        let tree = self.project.read(|view| objects::files(view, to.tree)).unwrap();
        assert_eq!(self.base, tree, "the directory of {} isn't what it should be", self.who.name);
        (self.tree, self.workspace, self.stamp, self.turn) = (to.tree, to.workspace, count(), 0);
    }

    /// A command, as its client makes it. Every call in every test checks that the directory then
    /// holds exactly the snapshot it should.
    pub fn call(&mut self, command: &str, args: Value) -> Result<Value> {
        let answer = self.send(&count().to_string(), command, args)?;
        if let Some(to) = answer.desk {
            self.put(to, answer.blobs);
        }
        Ok(answer.reply.into())
    }

    /// A call that must go well.
    pub fn ok(&mut self, command: &str, args: Value) -> Value {
        self.call(command, args).unwrap_or_else(|e| panic!("{} {command}: {e:?}", self.who.name))
    }

    pub fn fails(&mut self, command: &str, args: Value) -> Error {
        match self.call(command, args) {
            Err(error) => error,
            Ok(reply) => panic!("{} {command} should have failed, but: {reply:#}", self.who.name),
        }
    }

    /// The hub does it, but its answer gets lost. Returns what the agent never sees.
    pub fn lost(&mut self, id: &str, command: &str, args: Value) -> Value {
        self.send(id, command, args).unwrap().reply.into()
    }

    /// The same call again, by its id.
    pub fn again(&mut self, id: &str, command: &str, args: Value) -> Value {
        let answer = self.send(id, command, args).unwrap();
        if let Some(to) = answer.desk {
            self.put(to, answer.blobs);
        }
        answer.reply.into()
    }

    // --- What tests do all the time ---

    pub fn start(&mut self, title: &str) -> Value {
        self.ok("start", json!({ "title": title }))
    }

    pub fn save(&mut self) -> Value {
        self.ok("save", json!({}))
    }

    pub fn land(&mut self, summary: &str) -> Value {
        self.ok("land", json!({ "summary": summary, "why": "Because." }))
    }
}
