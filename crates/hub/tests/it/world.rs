//! A real hub without a server, and agents whose directories are in memory.

use super::hints;
use knujia_core::commands::{self, Call, Mark, Missing, find};
use knujia_core::ids::WorkspaceId;
use knujia_core::merge::has_markers;
use knujia_core::objects::{self, EMPTY_TREE, Edits, FileRef, Kind};
use knujia_core::time::now;
use knujia_core::wire::{Blobs, Desk, Move, Read};
use knujia_core::{Error, Hash, Result};
use knujia_checks::{Slots, Stop};
use knujia_hub::people::{add_person, put_in};
use knujia_hub::{Answer, Caller, Hub, Project, Topic};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const HOUR: i64 = 3_600_000;
/// What `start` says when there is nothing to do and nothing to wait for.
pub const DONE: &str = "If your person has just asked for something, do it in your directory and land it. Else stop.";

/// Nobody who has been silent for so long counts as here.
/// For what has to be quick: a busy computer is slow now and then, and a mistake is slow every time.
pub fn once_in_three(is_quick: impl FnMut() -> bool) -> bool {
    std::iter::repeat_with(is_quick).take(3).any(|is_quick| is_quick)
}

pub const HALF_AN_HOUR: Duration = Duration::from_secs(30 * 60);

pub struct World {
    pub hub: Hub,
    pub project: Arc<Project>,
    pub home: tempfile::TempDir,
}

/// A check that does what the test says, as a run can't leave a mark for the next one.
pub const ASKS: &str = "touch ~/asks; until mv ~/says ~/said 2> /dev/null; do sleep 0.01; done; . ~/said";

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

    /// The rules of the project, some of them changed.
    pub fn rules(&self, set: Value) {
        self.project.set_policy(self.project.policy().with(set.as_object().unwrap()).unwrap()).unwrap();
    }

    /// Only a check that has passed here before says something when it fails.
    pub fn once_it_passed(&self) {
        let check = &self.project.policy().checks[0];
        let before = knujia_core::Hash::of(b"before");
        self.project.write(|tx| tx.run("INSERT INTO check_runs (tree, name, run, passed, output, ms, at) VALUES (?1, ?2, ?3, 1, '', 1, 0)", (before, &check.name, &check.run)).map(drop)).unwrap();
    }

    /// Every snapshot has to pass this command, with sh.
    pub fn check(&self, run: &str) {
        self.rules(json!({ "checks": [{ "name": "test", "run": run }] }));
    }

    /// The hub brings work onto trunk, until this is dropped.
    pub fn line(&self) -> Line {
        self.line_with(4)
    }

    /// The same with so many checks at once.
    pub fn line_with(&self, checks: usize) -> Line {
        let home = self.home.path();
        let slots = Slots::new(&home.join("slots"), checks, home, &[]).unwrap();
        // A test isn't about the disk of whoever runs it.
        slots.keep_free(0);
        let (stop, project) = (Stop::default(), self.project.clone());
        let thread = std::thread::spawn({
            let (stop, slots) = (stop.clone(), slots.clone());
            move || project.run_line(&slots, &stop).unwrap()
        });
        Line { stop, slots, project: self.project.clone(), thread: Some(thread) }
    }

    /// Waits until nothing is in line any more.
    pub fn settled(&self) {
        self.wait_for("the line", || self.count("SELECT count(*) FROM submissions WHERE state = 'open'") == 0);
    }

    /// The same, in a line with one place, while the check is [`ASKS`]: its first run does the first
    /// of these, and so on, and the last one is for all that come after.
    pub fn settled_with(&self, says: &[&str]) {
        let home = self.home().join("slots/1/home");
        let asked = std::cell::Cell::new(0);
        self.wait_for("the line", || {
            if std::fs::remove_file(home.join("asks")).is_ok() {
                // In one step, so that nobody reads half of it.
                std::fs::write(home.join("new"), says[asked.get().min(says.len() - 1)]).unwrap();
                std::fs::rename(home.join("new"), home.join("says")).unwrap();
                asked.set(asked.get() + 1);
            }
            self.count("SELECT count(*) FROM submissions WHERE state = 'open'") == 0
        });
    }

    pub fn wait_for(&self, what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(300), "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// As if the check had run on what is `who`'s directory, or on trunk, with these results.
    pub fn ran(&self, on: Option<&Agent>, results: &[(bool, Option<f64>)]) {
        self.project.write(|tx| {
            let tree = on.map_or(tx.head()?.tree, |who| who.tree);
            let check = &tx.project.policy().checks[0];
            results.iter().try_for_each(|(passed, number)| {
                tx.run("INSERT INTO check_runs (tree, name, run, passed, number, output, ms, at) VALUES (?1, ?2, ?3, ?4, ?5, 'Broken', 1, 1)", (tree, &check.name, &check.run, passed, number)).map(drop)
            })
        }).unwrap();
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.project.read(|view| view.value(sql, ())).unwrap().unwrap()
    }

    /// The first column of every row.
    pub fn column(&self, sql: &str) -> Vec<String> {
        self.project.read(|view| view.column(sql, ())).unwrap()
    }

    /// What is on the disk if the hub is killed right now, and a new hub that begins from there.
    pub fn killed(&self) -> World {
        let home = copy(&self.project);
        let hub = Hub::open(home.path()).unwrap();
        let project = hub.project("test").unwrap();
        World { hub, project, home }
    }

    /// The hub stops and starts again.
    pub fn restart(self) -> World {
        self.restart_after(|_| {})
    }

    /// The hub stops, something happens to its files, and it starts again.
    pub fn restart_after(self, change: impl FnOnce(&Path)) -> World {
        let World { hub, project, home } = self;
        drop((hub, project));
        change(home.path());
        let hub = Hub::open(home.path()).unwrap();
        let project = hub.project("test").unwrap();
        World { hub, project, home }
    }

    /// An agent with an empty directory.
    pub fn agent(&self, name: &str) -> Agent {
        Agent::new(&self.project, Caller { name: name.into(), model: format!("model-{name}"), session: format!("talk-{name}"), person: false, ..Caller::default() })
    }

    /// These people are in the project, so agents can be theirs.
    pub fn takes_in(&self, people: &[&str]) {
        let place = self.hub.people.home("").and_then(|owner| self.hub.people.find("test", Some(&owner))).unwrap();
        self.hub.people.write(|db| people.iter().try_for_each(|name| add_person(db, name).and_then(|()| put_in(db, place.id, name, None)))).unwrap();
    }

    pub fn person(&self, name: &str) -> Agent {
        Agent::new(&self.project, Caller { name: name.into(), person: true, ..Caller::default() })
    }

    /// Where the hub has its data.
    pub fn home(&self) -> &std::path::Path {
        self.home.path()
    }

    /// The files on trunk.
    pub fn trunk(&self) -> BTreeMap<String, String> {
        self.project.read(|view| texts(view, view.head()?.tree)).unwrap()
    }

    pub fn files_of(&self, tree: Hash) -> BTreeMap<String, String> {
        self.project.read(|view| texts(view, tree)).unwrap()
    }

    /// Two weeks later, when housekeeping has been here.
    pub fn weeks_pass(&self) {
        for table in ["checkpoints", "desks"] {
            self.project.write(|tx| tx.run(&format!("UPDATE {table} SET at = at - ?1"), (15 * 24 * HOUR,)).map(drop)).unwrap();
        }
        self.project.forget(now(), &|| false).unwrap();
    }

    /// Everybody has been silent for too long, and the hub sees it.
    pub fn time_out(&self) {
        self.project.let_pass(HALF_AN_HOUR);
        self.project.tick().unwrap();
    }
}

/// The thread that brings work onto trunk.
pub struct Line {
    stop: Stop,
    pub slots: Slots,
    project: Arc<Project>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.stop.stop();
        self.project.bell.ring([Topic::Landing]);
        let ended = self.thread.take().unwrap().join();
        assert!(ended.is_ok() || std::thread::panicking(), "the line broke down");
    }
}

/// The first call that an error advises, with something wherever words have to be filled in. `None` if
/// a place has to be chosen.
fn first_call(text: &str) -> Option<(&'static str, Value)> {
    let (name, mut args) = hints::calls(text).unwrap().into_iter().next()?;
    let command = find(name).ok()?;
    for field in command.fields {
        let is_open = args.get(field.name()).map_or(field.missing == Missing::Fails, |said| said.as_str().is_some_and(|said| said.starts_with('<')));
        match (field.name(), &field.kind) {
            _ if !is_open => {}
            (name, commands::Kind::Word(words)) => _ = args.insert(name.into(), words[0].into()),
            (name @ ("text" | "why" | "summary" | "note" | "options"), _) => _ = args.insert(name.into(), "The parcel is heavy".into()),
            _ => return None,
        }
    }
    Some((command.name, args.into()))
}

/// What a hub that begins with everything that is on the disk now has.
fn copy(project: &Project) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let to = home.path().join("hub/projects/test.db");
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    // Nobody else writes meanwhile, so this is exactly what the last transaction left.
    let copied = project.write(|tx| {
        let from: String = tx.value("SELECT file FROM pragma_database_list WHERE name = 'main'", ())?.unwrap();
        for (from, to) in [(from.clone(), to.clone()), (from + "-wal", to.with_extension("db-wal"))] {
            if Path::new(&from).exists() {
                std::fs::copy(from, to)?;
            }
        }
        Ok(())
    });
    copied.unwrap();
    home
}

fn texts(source: &dyn objects::Source, tree: Hash) -> Result<BTreeMap<String, String>> {
    objects::files(source, tree)?.into_iter().map(|(path, file)| Ok((path, String::from_utf8_lossy(&source.blob(file.hash)?).into_owned()))).collect()
}

fn news_in(reply: &Value) -> String {
    reply["news"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
}

/// Whoever has a directory: an agent, or a person.
#[derive(Clone)]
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
    /// What its client has seen in it last.
    seen: Option<BTreeMap<String, (Kind, Arc<[u8]>)>>,
    /// What its program has read since the last call.
    pub has_read: Vec<Read>,
    /// Calls whose answers have arrived since the last one.
    got: Vec<String>,
    /// Every line that was in a conflict here.
    pub disputed: BTreeSet<String>,
}

static COUNT: AtomicU64 = AtomicU64::new(1);

fn count() -> u64 {
    COUNT.fetch_add(1, Ordering::Relaxed)
}

impl Agent {
    pub fn new(project: &Arc<Project>, who: Caller) -> Agent {
        Agent { project: project.clone(), who, files: BTreeMap::new(), base: BTreeMap::new(), tree: *EMPTY_TREE, workspace: None, stamp: count(), turn: 0, seen: None, has_read: vec![], got: vec![], disputed: BTreeSet::new() }
    }

    /// An agent of a project that is served by somebody else.
    pub fn of(project: &Arc<Project>, name: &str) -> Agent {
        Agent::new(project, Caller { name: name.into(), ..Caller::default() })
    }

    /// From now on it talks to another hub.
    pub fn follow(&mut self, world: &World) {
        self.project = world.project.clone();
    }

    /// Another directory of the same agent.
    pub fn elsewhere(&self) -> Agent {
        Agent::new(&self.project, self.who.clone())
    }

    /// The same agent, after the hub has started again.
    pub fn moved_to(self, world: &World) -> Agent {
        Agent { project: world.project.clone(), ..self }
    }

    /// Forgets which snapshot the directory holds, so that every file counts as an edit.
    pub fn start_over(&mut self) {
        self.base.clear();
        (self.tree, self.workspace, self.stamp, self.turn, self.seen) = (*EMPTY_TREE, None, count(), 0, None);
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

    /// Its program reads a file, or some lines of it, and says so with the next call.
    pub fn look(&mut self, path: &str, lines: Option<(u32, u32)>) {
        self.has_read.push(Read { path: path.into(), hash: Hash::of(&self.files[path].1), lines });
    }

    /// Settles all conflicts: everything that either side has stays, once.
    pub fn keep_both(&mut self) {
        for (_, data) in self.files.values_mut().filter(|(_, data)| has_markers(data)) {
            let text = String::from_utf8_lossy(data).into_owned();
            let (mut lines, mut inside, mut before) = (vec![], false, false);
            for line in text.lines() {
                match line {
                    _ if line.starts_with("<<<<<<< yours: ") => (inside, before) = (true, false),
                    _ if line.starts_with(">>>>>>> theirs: ") => (inside, before) = (false, false),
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
        // Only something new is later than the last time.
        if self.seen.as_ref() != Some(&self.files) {
            self.turn += 1;
            self.seen = Some(self.files.clone());
        }
        (Desk { workspace: self.workspace, tree: self.tree, stamp: self.stamp, turn: self.turn, edits, read: std::mem::take(&mut self.has_read), stays: false }, blobs)
    }

    pub fn send(&mut self, id: &str, command: &str, args: Value) -> Result<Answer> {
        let call = Call::read(command, args)?;
        let (desk, blobs) = self.desk();
        let desk = find(command)?.is(Mark::Desk).then_some(desk);
        self.project.heard(&self.who.name, &self.got.iter().map(String::as_str).collect::<Vec<_>>())?;
        self.got.clear();
        let answer = self.project.call(&self.who, id, &call, desk.as_ref(), &blobs);
        // Whatever an agent is told to call has to work.
        hints::check(&answer.as_ref().map_or_else(Error::to_json, |answer| answer.reply.clone().into()));
        answer
    }

    /// A call that no client makes.
    pub fn raw(&mut self, command: &str, args: Value, desk: &Desk) -> Result<Answer> {
        self.project.call(&self.who, "", &Call::read(command, args)?, Some(desk), &Blobs::new())
    }

    /// What its client does with the answer.
    fn put(&mut self, to: Move, blobs: Vec<(Hash, Arc<[u8]>)>) {
        let blobs: Blobs = blobs.into_iter().collect();
        for (path, file) in to.files {
            match file {
                None => _ = self.files.remove(&path),
                Some(file) => {
                    let data = &blobs[&file.hash];
                    if has_markers(data) {
                        let text = String::from_utf8_lossy(data);
                        let sides = text.split("<<<<<<< yours: ").skip(1).filter_map(|rest| rest.split(">>>>>>> theirs: ").next());
                        self.disputed.extend(sides.flat_map(str::lines).map(String::from));
                    }
                    self.files.insert(path, (file.kind, data.clone()));
                }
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
        (self.tree, self.workspace, self.stamp, self.turn, self.seen) = (to.tree, to.workspace, count(), 0, Some(self.files.clone()));
    }

    /// A command, as its client makes it. Every call in every test checks that the directory then
    /// holds exactly the snapshot it should.
    pub fn call(&mut self, command: &str, args: Value) -> Result<Value> {
        let id = count().to_string();
        let answer = self.send(&id, command, args)?;
        self.got.push(id);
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
        match self.call(command, args.clone()) {
            Err(error) => {
                self.obey(command, &args, &error);
                error
            }
            Ok(reply) => panic!("{} {command} should have failed, but: {reply:#}", self.who.name),
        }
    }

    /// Whoever hears an error does what it says first, word by word, and asks nobody. So every test that
    /// runs into one does the same, on a copy of everything. It has to work, or to say something new,
    /// and to come to an end soon. Only the reader knows what to do if there is no call in it, or one
    /// with a place that they have to choose.
    pub fn obey(&self, command: &str, args: &Value, error: &Error) {
        let home = copy(&self.project);
        let project = Project::open("test", &home.path().join("hub/projects/test.db")).unwrap();
        let mut me = Agent { project, ..self.clone() };
        let mut heard = vec![error.clone()];
        loop {
            let said = heard.last().unwrap().next.first().cloned().unwrap_or_default();
            let next = if said.starts_with("Try again") { Some((command, args.clone())) } else { first_call(&said) };
            let Some((command, args)) = next else { return };
            assert!(heard.len() < 3, "this goes on and on: {heard:#?}");
            if said.contains("--model <") {
                me.who.model = "a-model-of-its-own".into();
            }
            let Err(error) = me.call(command, args) else { return };
            assert!(heard.iter().all(|before| before.message != error.message), "{} is sent in a circle: {error:?}\n{heard:#?}", self.who.name);
            heard.push(error);
        }
    }

    /// What its keeper does while it works.
    pub fn keep(&mut self) {
        let before = self.files.clone();
        let (mut desk, blobs) = self.desk();
        desk.stays = true;
        let answer = self.project.call(&self.who, "", &Call::read("keep", json!({})).unwrap(), Some(&desk), &blobs).unwrap();
        self.put(answer.desk.unwrap(), answer.blobs);
        assert_eq!(self.files, before, "nobody has asked for anything");
    }

    /// The hub does it, but its answer gets lost. Returns what the agent never sees.
    pub fn lost(&mut self, id: &str, command: &str, args: Value) -> Value {
        self.send(id, command, args).unwrap().reply.into()
    }

    /// The same call again, by its id.
    pub fn again(&mut self, id: &str, command: &str, args: Value) -> Value {
        let answer = self.send(id, command, args).unwrap();
        self.got.push(id.into());
        if let Some(to) = answer.desk {
            self.put(to, answer.blobs);
        }
        answer.reply.into()
    }

    // --- What tests do all the time ---

    pub fn start(&mut self, title: &str) -> Value {
        self.ok("start", json!({ "what": title }))
    }

    pub fn save(&mut self) -> Value {
        self.ok("save", json!({}))
    }

    /// What the hub tells it with its next call.
    pub fn news(&mut self) -> String {
        news_in(&self.ok("save", json!({})))
    }

    /// Hears that a reviewer has changed something in its work, and says yes to that.
    /// Returns what it hears with the answer: it may have landed by then.
    pub fn agrees(&mut self) -> String {
        assert!(self.news().contains("has changed something in it"));
        let said = self.ok("review", json!({ "verdict": "approve", "text": "Fine." }));
        assert_eq!(said["now"], "It goes on to trunk.");
        news_in(&said)
    }

    pub fn land(&mut self, summary: &str) -> Value {
        self.ok("land", json!({ "summary": summary, "why": "Because." }))
    }
}
