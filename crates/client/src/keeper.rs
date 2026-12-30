//! Saves what agents do while they do it, so that nothing depends on them calling anything. It
//! runs where the hub runs, for the directories on this computer.

use crate::desk::{Desk, Pace};
use crate::{Me, agents_dir, local, person_token};
use knujia_core::objects::Edits;
use knujia_core::{Hash, Result};
use local::Config;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often it looks.
const LOOK: Duration = Duration::from_millis(500);
/// Looking at a large directory takes a while. It may use this part of the time.
const SHARE: u32 = 30;
/// How long to wait for a burst of writes to end, before a person's folder asks for the newest
/// trunk again, and before something that failed is tried again.
const PAUSE: Duration = Duration::from_secs(5);

/// Ends when it is dropped.
pub struct Keeper {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Keeper {
    /// Looks after all projects on this computer that belong to this hub.
    pub fn start(home: PathBuf, hub: String) -> Keeper {
        let (stop, stopped) = channel();
        let thread = std::thread::spawn(move || run(&home, &hub, &stopped));
        Keeper { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

/// A directory that is looked after.
struct Kept {
    me: Me,
    next: Instant,
    /// The edits at the last look, and since when they haven't been sent.
    seen: Edits,
    since: Option<Instant>,
    /// The edits that the hub was told of last, and when that was.
    sent: Edits,
    asked: Option<Instant>,
}

fn run(home: &Path, hub: &str, stopped: &Receiver<()>) {
    let mut all: HashMap<PathBuf, Kept> = HashMap::new();
    while stopped.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
        let dirs = dirs(home, hub);
        all.retain(|dir, _| dirs.contains(dir));
        for dir in dirs {
            // What goes wrong here goes wrong for the agent's next command too, which can say so.
            if !all.contains_key(&dir)
                && let Ok(me) = open(&dir)
            {
                all.insert(dir.clone(), Kept { me, next: Instant::now(), seen: Edits::new(), since: None, sent: Edits::new(), asked: None });
            }
            if let Some(kept) = all.get_mut(&dir)
                && kept.next <= Instant::now()
            {
                let start = Instant::now();
                kept.bring();
                let pause = if kept.look().is_ok() { Duration::ZERO } else { PAUSE };
                kept.next = Instant::now() + pause.max(start.elapsed() * SHARE);
            }
        }
    }
}

fn open(dir: &Path) -> Result<Me> {
    let config = Config::read(dir)?.ok_or_else(|| knujia_core::err!("no_project", "It is gone."))?;
    match config.agent {
        Some(_) => Me::agent(dir.into(), config),
        None => Me::new(None, dir.into(), &config, &person_token(&config.hub)?),
    }
}

impl Kept {
    /// Gives a new directory what is installed in the person's folder, once.
    fn bring(&self) {
        let done = self.me.dir.join(".knujia/desk/brought");
        // Not before its files are there: that says where things go.
        let is_new = self.me.agent.is_some() && !done.exists() && self.me.desk.folder.lock(Duration::ZERO).is_ok_and(|folder| folder.workspace().is_some());
        if is_new && let Some(main) = self.me.dir.ancestors().nth(3) {
            _ = self.me.desk.folder.bring(main);
            _ = std::fs::write(done, "");
        }
    }

    fn look(&mut self) -> Result<()> {
        let desk: &Desk = &self.me.desk;
        let edits = {
            // If somebody has the directory, a command is about to save it.
            let Ok(mut folder) = desk.folder.lock(Duration::ZERO) else { return Ok(()) };
            folder.scan()?.edits
        };
        let recently = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < PAUSE);
        if edits == self.sent && (self.me.agent.is_some() || recently(self.asked)) {
            return Ok(());
        }
        let settled = edits == self.seen;
        self.since.get_or_insert_with(Instant::now);
        self.seen = edits;
        if !settled && recently(self.since) {
            return Ok(());
        }
        desk.trip("keep", json!({}), Pace::Patient)?;
        (self.sent, self.since, self.asked) = (std::mem::take(&mut self.seen), None, Some(Instant::now()));
        Ok(())
    }
}

// --- Which directories ---

/// Writes down where a project is, for the keeper of the hub.
pub fn remember(project_dir: &Path, hub: &str) -> Result<()> {
    if !local::is_local(hub) {
        return Ok(());
    }
    let dir = project_dir.canonicalize()?;
    let file = local::home()?.join("places").join(&Hash::of(dir.as_os_str().as_encoded_bytes()).to_string()[..16]);
    if file.exists() { Ok(()) } else { local::write_private(&file, &dir) }
}

/// The folders of all projects of a hub, and those of their agents.
fn dirs(home: &Path, hub: &str) -> Vec<PathBuf> {
    let list = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut out = vec![];
    for place in list(home.join("places")) {
        let Some(dir) = std::fs::read(&place).ok().and_then(|text| serde_json::from_slice::<PathBuf>(&text).ok()) else { continue };
        if Config::read(&dir).is_ok_and(|config| config.is_some_and(|c| c.hub == hub)) {
            out.extend(list(agents_dir(&dir)).filter(|dir| dir.join(".knujia/config.json").exists()));
            out.push(dir);
        }
    }
    out
}
