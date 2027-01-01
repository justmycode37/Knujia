//! Looks after the directories on this computer, whatever hub they belong to. It saves what agents do
//! while they do it, so that nothing depends on them calling anything. It does the work of their
//! commands: it knows what has changed, so it needn't look at every file. And it runs the checks of their projects.

use crate::checks::{self, Checks};
use crate::connection::{Connection, is_there, new_id};
use crate::desk::Errand;
use crate::program::Program;
use crate::{Answer, Me, agents_dir, local, known_token, project_of};
use knujia_core::objects::Edits;
use knujia_core::{Result, err, fail};
use local::Config;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often it looks.
const LOOK: Duration = Duration::from_millis(if cfg!(debug_assertions) { 100 } else { 500 });
/// Looking at a large directory takes a while. It may use this part of the time, unless edits would
/// wait for longer than a pause.
const SHARE: u32 = 30;
/// How long to wait for a burst of writes to end, before a person's folder asks for the newest
/// trunk again, and before something that failed is tried again.
const PAUSE: Duration = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 5000 });
/// How long nobody asks a hub that sleeps whether there is something new.
pub const SLEEPS: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 300 });

/// How many commands may work on one directory at the same time. Those who wait count too.
const AT_ONCE: usize = 100;

/// Ends when it is dropped.
pub struct Keeper {
    all: Arc<All>,
    /// Who drops this stops it.
    thread: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

/// The directories that it looks after.
struct All {
    home: PathBuf,
    open: Mutex<HashMap<PathBuf, Arc<Me>>>,
}

impl Keeper {
    /// Looks after all projects on this computer.
    pub fn start(home: PathBuf) -> Keeper {
        // If this doesn't work, checks that can't begin try it again.
        _ = checks::have_number(&home);
        let (stop, stopped) = channel();
        _ = crate::guard::ALL.set(home.clone());
        let all = Arc::new(All { home, open: Mutex::default() });
        let shared = all.clone();
        local::is_a_hub();
        let thread = std::thread::spawn(move || run(&shared, &stopped));
        Keeper { all, thread: Mutex::new(Some((stop, thread))) }
    }

    /// Nothing that it has started runs any more when this returns.
    pub fn end(&self) {
        let running = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((stop, thread)) = running {
            drop(stop);
            _ = thread.join();
        }
    }

    /// Does what `POST /api/here/<command>` asks for. It takes as long as the command, and asks the
    /// project's hub itself. Whoever has the token of a directory may do that, and nobody else.
    pub fn answer(&self, command: &str, token: &str, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        let errand: Errand = knujia_core::wire::read(body)?;
        let mut me = self.all.get(&errand.dir)?;
        if me.token != token {
            // It may have a new one since.
            self.all.forget(&errand.dir);
            me = self.all.get(&errand.dir)?;
        }
        // Nobody sends us to a directory that isn't theirs.
        if me.token != token {
            return Err(err!("no_access", "{} belongs to somebody else.", errand.dir.display()).status(403));
        }
        if Arc::strong_count(&me) > AT_ONCE {
            return Err(err!("too_many", "Too much goes on in {} at the same time.", errand.dir.display()).status(429).next("Wait for some of the answers first."));
        }
        // Whoever begins has to hear what the person has just edited, and they say "the thing I have
        // just written". If that doesn't work, the agent begins all the same.
        if ["start", "recall"].contains(&command)
            && let Some(folder) = project_of(&errand.dir)
        {
            _ = self.all.get(folder).and_then(|person| person.desk.trip(Errand { quick: true, ..Errand::keep() }, &new_id()));
        }
        Ok(serde_json::to_vec(&me.call(Errand { command: command.into(), ..errand }, id)?)?)
    }
}

/// Lets the keeper do a command, from another process.
pub fn ask(link: &Connection, dir: &Path, errand: &Errand, id: &str) -> Result<Answer> {
    let body = serde_json::to_vec(&Errand { dir: dir.canonicalize()?, ..errand.clone() })?;
    Ok(serde_json::from_slice(&link.post_within(errand.wait(), &format!("here/{}", errand.command), &format!("x-knujia-call: {id}\r\n"), &body)?)?)
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.end();
    }
}

impl All {
    fn forget(&self, dir: &Path) {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).remove(dir);
    }

    fn get(&self, dir: &Path) -> Result<Arc<Me>> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let above = project_of(dir);
        let gone = || err!("no_keeper", "{} is gone.", dir.display());
        let config = Config::read(above.unwrap_or(dir))?.ok_or_else(gone)?;
        // Somebody may have set up the same folder for another project.
        if let Some(me) = open.get(dir).filter(|me| me.config == config) {
            return Ok(me.clone());
        }
        if !folders(&self.home).iter().any(|(folder, _)| folder == above.unwrap_or(dir)) {
            fail!("no_keeper", "{} is not looked after here.", dir.display());
        }
        let me = Arc::new(match above {
            Some(above) => Me::agent(above, &config, &dir.file_name().unwrap_or_default().to_string_lossy())?.ok_or_else(gone)?,
            None => Me::new(None, dir.into(), &config, &known_token(&config.hub)?)?,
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
    /// The last look has left nothing to do, so the next one can wait until something happens.
    done: bool,
    /// The edits at the last look, and since when they haven't been sent.
    seen: Edits,
    since: Option<Instant>,
    /// The edits that the hub was told of last, and when that was.
    sent: Edits,
    asked: Option<Instant>,
    program: Option<Program>,
    /// The hub knows that this one has ended.
    gone: Option<Program>,
    /// It has got, or is getting, what is installed in the person's folder.
    brought: bool,
}

/// Each hub has a thread of its own: one that is slow or away doesn't hold up the folders of the others.
fn run(all: &Arc<All>, stopped: &Receiver<()>) {
    let mut hubs: HashMap<String, SyncSender<Vec<PathBuf>>> = HashMap::new();
    let (busy, done) = channel::<()>();
    let mut checks = Checks::default();
    while stopped.recv_timeout(LOOK) == Err(RecvTimeoutError::Timeout) {
        let mut there: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let folders = folders(&all.home);
        checks.follow(&all.home, &folders);
        for (dir, config) in folders {
            let agents = agents(&dir);
            there.entry(config.hub).or_default().extend(agents.chain([dir]));
        }
        all.open.lock().unwrap_or_else(PoisonError::into_inner).retain(|dir, _| there.values().any(|dirs| dirs.contains(dir)));
        hubs.retain(|hub, _| there.contains_key(hub));
        for (hub, dirs) in there {
            let to = hubs.entry(hub.clone()).or_insert_with(|| {
                let (to, from) = sync_channel(1);
                let (all, hub, busy) = (all.clone(), hub.clone(), busy.clone());
                std::thread::spawn(move || {
                    let _busy = busy;
                    look_after(&all, &hub, &from);
                });
                to
            });
            // If it is still busy it gets the next ones, and if it broke another one begins.
            if let Err(TrySendError::Disconnected(_)) = to.try_send(dirs) {
                hubs.remove(&hub);
            }
        }
    }
    drop((hubs, busy, checks));
    // Not for ever: a hub elsewhere may never answer. Whatever is cut off is as after a crash.
    _ = done.recv_timeout(PAUSE);
}

fn look_after(all: &All, hub: &str, turns: &Receiver<Vec<PathBuf>>) {
    let mut kept: HashMap<PathBuf, Kept> = HashMap::new();
    // Since when there is no hub, or when it was asked last.
    let mut away: Option<Instant> = None;
    for dirs in turns {
        // Only that is asked meanwhile, so that nobody finds their directory locked for nothing.
        if let Some(at) = away {
            if at.elapsed() < PAUSE {
                continue;
            }
            away = (!is_there(hub)).then(Instant::now);
            if away.is_some() {
                continue;
            }
        }
        {
            let open = all.open.lock().unwrap_or_else(PoisonError::into_inner);
            kept.retain(|dir, kept| open.get(dir).is_some_and(|me| Arc::ptr_eq(me, &kept.me)));
        }
        for dir in dirs {
            // What goes wrong here goes wrong for the agent's next command too, which can say so.
            if !kept.contains_key(&dir)
                && let Ok(me) = all.get(&dir)
            {
                kept.insert(dir.clone(), Kept { me, next: Instant::now(), done: false, seen: Edits::new(), since: None, sent: Edits::new(), asked: None, program: None, gone: None, brought: false });
            }
            let Some(kept) = kept.get_mut(&dir).filter(|kept| kept.next <= Instant::now()) else { continue };
            let start = Instant::now();
            let looked = kept.look().and_then(|()| kept.is_anybody_there());
            kept.next = Instant::now() + if looked.is_ok() { PAUSE.min(start.elapsed() * SHARE) } else { PAUSE };
            let Err(error) = looked else { continue };
            // Trunk stands still meanwhile, and every question costs the hub something.
            if ["asleep", "used_up", "broken", "too_often", "taken_off", "another_project"].iter().any(|code| error.is(code)) {
                kept.next = Instant::now() + SLEEPS;
                continue;
            }
            if error.is("hub_down") {
                (away, kept.next) = (Some(Instant::now()), Instant::now());
                break;
            }
            // The person may have come in again, with another token.
            if error.status == 401 {
                all.forget(&dir);
                kept.me = all.get(&dir).unwrap_or_else(|_| kept.me.clone());
                // Elsewhere every question costs something, and most often nothing has changed.
                if !local::is_local(hub) {
                    kept.next = Instant::now() + SLEEPS;
                }
            }
        }
    }
}

impl Kept {
    fn look(&mut self) -> Result<()> {
        let desk = &self.me.desk;
        let recently = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < PAUSE);
        // A person's folder follows trunk.
        let follows = self.me.agent.is_none() && !recently(self.asked);
        if !desk.folder.take_news() && self.done && !follows {
            return Ok(());
        }
        self.done = false;
        self.program = Program::of(&self.me.dir);
        let (edits, left_out, has_files) = {
            // If somebody has the directory, a command is about to save it.
            let Ok(mut folder) = desk.folder.lock(Duration::ZERO) else { return Ok(()) };
            let found = folder.scan(None)?;
            (found.edits, found.left_out, folder.workspace().is_some())
        };
        // Its files say where things go. This can take minutes, and the others can't wait for it.
        if has_files
            && self.me.agent.is_some()
            && !std::mem::replace(&mut self.brought, true)
        {
            let me = self.me.clone();
            std::thread::spawn(move || me.desk.folder.bring());
        }
        if edits == self.sent && !follows && desk.later.is_empty() {
            // What can't leave may only wait for a key, and nothing happens here when that comes.
            self.done = left_out.is_empty();
            return Ok(());
        }
        let settled = edits == self.seen;
        self.since.get_or_insert_with(Instant::now);
        self.seen = edits;
        if !settled && recently(self.since) {
            return Ok(());
        }
        desk.trip(Errand { aside: true, ..Errand::keep() }, &new_id())?;
        (self.sent, self.since, self.asked) = (std::mem::take(&mut self.seen), None, Some(Instant::now()));
        // To the hub, edits are a sign of life. These may be the last ones of somebody who is gone.
        self.gone = None;
        Ok(())
    }

    fn is_anybody_there(&mut self) -> Result<()> {
        if let Some(program) = &self.program
            && self.gone.as_ref() != Some(program)
            && program.is_gone()
        {
            self.me.desk.say_gone()?;
            self.gone = Some(program.clone());
        }
        Ok(())
    }
}

// --- Which directories ---

/// Writes down where a project is, for the keeper on this computer.
pub fn remember(project_dir: &Path) -> Result<()> {
    let file = local::note("places", project_dir)?;
    if file.exists() { Ok(()) } else { local::write_private(&file, &project_dir) }
}

fn list(dir: PathBuf) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// The person's folders on this computer, and the project that is in each.
pub fn folders(home: &Path) -> Vec<(PathBuf, Config)> {
    local::places(home).into_iter().filter_map(|dir| Config::read(&dir).ok()?.map(|config| (dir, config))).collect()
}

/// The directories of the agents of a person's folder.
pub fn agents(folder: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    list(agents_dir(folder)).filter(|dir| dir.join(".knujia/config.json").exists())
}
