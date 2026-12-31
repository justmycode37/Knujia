//! Looks after the directories on this computer, where the hub runs. It saves what agents do while
//! they do it, so that nothing depends on them calling anything. And it does the work of their
//! commands: it knows what has changed, so it needn't look at every file.

use crate::connection::{Connection, new_id};
use crate::desk::Pace;
use crate::program::Program;
use crate::{Answer, Me, agents_dir, local, person_token, project_of, wait_of};
use knujia_core::objects::Edits;
use knujia_core::{Hash, Result, err, fail};
use local::Config;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often it looks.
const LOOK: Duration = Duration::from_millis(500);
/// Looking at a large directory takes a while. It may use this part of the time, unless edits would
/// wait for longer than a pause.
const SHARE: u32 = 30;
/// How long to wait for a burst of writes to end, before a person's folder asks for the newest
/// trunk again, and before something that failed is tried again.
const PAUSE: Duration = Duration::from_secs(5);

/// Ends when it is dropped.
pub struct Keeper {
    all: Arc<All>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// The directories that it looks after.
struct All {
    home: PathBuf,
    hub: String,
    open: Mutex<HashMap<PathBuf, Arc<Me>>>,
}

/// A command for a directory.
#[derive(Serialize, Deserialize)]
struct Errand {
    dir: PathBuf,
    args: Value,
    quick: bool,
}

impl Keeper {
    /// Looks after all projects on this computer that belong to this hub.
    pub fn start(home: PathBuf, hub: String) -> Keeper {
        let (stop, stopped) = channel();
        let all = Arc::new(All { home, hub, open: Mutex::default() });
        let shared = all.clone();
        let thread = std::thread::spawn(move || run(&shared, &stopped));
        Keeper { all, stop: Some(stop), thread: Some(thread) }
    }

    /// Does what `POST /api/here/<command>` asks for. It takes as long as the command, and asks the
    /// hub itself.
    pub fn answer(&self, command: &str, token: &str, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        let Errand { dir, args, quick } = serde_json::from_slice(body).map_err(|e| err!("bad_input", "The input is not valid: {e}."))?;
        let me = self.all.get(&dir)?;
        // Nobody sends us to a directory that isn't theirs.
        if me.token != token {
            return Err(err!("no_access", "{} belongs to somebody else.", dir.display()).status(403));
        }
        let answer = if quick { me.desk.trip(command, args, id, Pace::Quick) } else { me.call(command, args, id) };
        Ok(serde_json::to_vec(&answer?)?)
    }
}

/// Lets the keeper do a command, from another process.
pub fn ask(link: &Connection, dir: &Path, command: &str, args: &Value, id: &str, pace: Pace) -> Result<Answer> {
    let path = format!("here/{command}");
    let header = format!("x-knujia-call: {id}\r\n");
    let body = serde_json::to_vec(&Errand { dir: dir.canonicalize()?, args: args.clone(), quick: pace == Pace::Quick })?;
    let answer = match pace {
        Pace::Patient | Pace::Aside => link.post(&path, &header, &body, wait_of(args)),
        Pace::Quick => link.post_quickly(&path, &header, &body),
    };
    Ok(serde_json::from_slice(&answer?)?)
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

impl All {
    fn get(&self, dir: &Path) -> Result<Arc<Me>> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(me) = open.get(dir) {
            return Ok(me.clone());
        }
        if !dirs(&self.home, &self.hub).iter().any(|known| known == dir) {
            fail!("no_keeper", "{} is not looked after here.", dir.display());
        }
        let above = project_of(dir);
        let gone = || err!("no_keeper", "{} is gone.", dir.display());
        let config = Config::read(above.unwrap_or(dir))?.ok_or_else(gone)?;
        let me = Arc::new(match above {
            Some(above) => Me::agent(above, &config, &dir.file_name().unwrap_or_default().to_string_lossy())?.ok_or_else(gone)?,
            None => Me::new(None, dir.into(), &config, &person_token(&config.hub)?)?,
        });
        me.desk.folder.watch();
        open.insert(dir.into(), me.clone());
        Ok(me)
    }
}

/// What the keeper knows about a directory between two looks.
struct Kept {
    me: Arc<Me>,
    next: Instant,
    /// The edits at the last look, and since when they haven't been sent.
    seen: Edits,
    since: Option<Instant>,
    /// The edits that the hub was told of last, and when that was.
    sent: Edits,
    asked: Option<Instant>,
    /// The hub knows that this one has ended.
    gone: Option<Program>,
}

fn run(all: &All, stopped: &Receiver<()>) {
    let mut kept: HashMap<PathBuf, Kept> = HashMap::new();
    while stopped.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
        let dirs = dirs(&all.home, &all.hub);
        kept.retain(|dir, _| dirs.contains(dir));
        all.open.lock().unwrap_or_else(PoisonError::into_inner).retain(|dir, _| dirs.contains(dir));
        for dir in dirs {
            // What goes wrong here goes wrong for the agent's next command too, which can say so.
            if !kept.contains_key(&dir)
                && let Ok(me) = all.get(&dir)
            {
                kept.insert(dir.clone(), Kept { me, next: Instant::now(), seen: Edits::new(), since: None, sent: Edits::new(), asked: None, gone: None });
            }
            if let Some(kept) = kept.get_mut(&dir)
                && kept.next <= Instant::now()
            {
                let start = Instant::now();
                kept.bring();
                let looked = kept.look().and_then(|()| kept.is_anybody_there());
                kept.next = Instant::now() + if looked.is_ok() { PAUSE.min(start.elapsed() * SHARE) } else { PAUSE };
            }
        }
    }
}

impl Kept {
    /// Gives a new directory what is installed in the person's folder, once.
    fn bring(&self) {
        let done = self.me.dir.join(".knujia/desk/brought");
        // Not before its files are there: that says where things go.
        let is_new = self.me.agent.is_some() && !done.exists() && self.me.desk.folder.lock(Duration::ZERO).is_ok_and(|folder| folder.workspace().is_some());
        if is_new {
            _ = self.me.desk.folder.bring();
        }
    }

    fn look(&mut self) -> Result<()> {
        let desk = &self.me.desk;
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
        // A person's folder without edits follows trunk.
        let pace = if self.me.agent.is_some() { Pace::Aside } else { Pace::Patient };
        desk.trip("keep", json!({}), &new_id(), pace)?;
        (self.sent, self.since, self.asked) = (std::mem::take(&mut self.seen), None, Some(Instant::now()));
        // To the hub, edits are a sign of life. These may be the last ones of somebody who is gone.
        self.gone = None;
        Ok(())
    }

    fn is_anybody_there(&mut self) -> Result<()> {
        if let Some(program) = Program::of(&self.me.dir)
            && self.gone.as_ref() != Some(&program)
            && program.is_gone()
        {
            self.me.desk.say_gone()?;
            self.gone = Some(program);
        }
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

fn list(dir: PathBuf) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// The person's folders on this computer, and the project of this hub that is in each.
pub fn folders(home: &Path, hub: &str) -> Vec<(PathBuf, String)> {
    let folder = |place: PathBuf| {
        let dir: PathBuf = serde_json::from_slice(&std::fs::read(place).ok()?).ok()?;
        let config = Config::read(&dir).ok()??;
        (config.hub == hub).then_some((dir, config.project))
    };
    list(home.join("places")).filter_map(folder).collect()
}

/// The folders of all projects of a hub, and those of their agents.
fn dirs(home: &Path, hub: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    for (dir, _) in folders(home, hub) {
        out.extend(list(agents_dir(&dir)).filter(|dir| dir.join(".knujia/config.json").exists()));
        out.push(dir);
    }
    out
}
