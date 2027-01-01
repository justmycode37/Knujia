//! Which projects are open. One that nobody asks for is closed after a while, with its threads, its files and what
//! it has in memory, so it costs nothing but its data. Whoever asks next opens it again and notices nothing.

use crate::bell::{Bell, Topic};
use crate::computers::Computers;
use crate::project::Project;
use crate::public::Ahead;
use crate::team::Presence;
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::time::Millis;
use knujia_core::{Error, Hash, Result, err};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// How long a project stays open after somebody has asked for it.
pub const QUIET: Duration = Duration::from_secs(10 * 60);

/// How many are open at once, or a little more. Each takes a thread and fifteen files, and whoever walks through all
/// public projects asks for every one of them.
pub const MOST_OPEN: usize = if cfg!(test) { 10 } else { 100 };

/// What the hub knows about a project and none of its files does. It stays when the project is closed, so whoever
/// only listens needs nothing else.
#[derive(Default)]
pub struct Memory {
    pub bell: Bell,
    pub(crate) presence: Presence,
    /// What goes on by itself and fails, since when and why.
    pub(crate) failing: Mutex<HashMap<&'static str, (Instant, Error)>>,
    /// Everybody has heard since the hub started that it had gone back in time.
    pub(crate) went_back: AtomicBool,
    /// The call with which an agent has heard the rules of a team, since this hub runs.
    pub(crate) team_told: Mutex<HashMap<String, String>>,
    /// When an agent last heard what is for all.
    pub(crate) told_all: Mutex<HashMap<String, Millis>>,
    /// What their authors last saw that their work waits for.
    pub(crate) looked_at: Mutex<HashMap<SubmissionId, Vec<String>>>,
    /// Whose computers are there to run its checks.
    pub computers: Computers,
    /// How much room it takes on the disk, and what has come in since that was measured. 0: nobody has.
    pub(crate) bytes: AtomicU64,
    /// The hub itself is bringing something onto trunk right now.
    pub(crate) lands: AtomicBool,
    /// How much more may come from another repository at once, if there is a limit.
    pub(crate) left: Mutex<Option<u64>>,
    /// Which project it is, also if another one had its name: the hash of its first change.
    pub(crate) first: OnceLock<Hash>,
    /// Its owner has taken it off the hub, so what goes on by itself ends.
    pub(crate) off: AtomicBool,
    /// When somebody last asked for it.
    pub(crate) asked: Mutex<Option<Instant>>,
    /// Its history comes in right now.
    pub(crate) comes_in: AtomicBool,
    /// Objects up to this one may go, up to which one tomorrow, and since when that holds.
    pub(crate) old: Mutex<Option<(i64, i64, Instant)>>,
    /// Up to which change the hub knows the numbers, see [`People::turns`].
    pub(crate) told: Mutex<Option<(ChangeId, u64)>>,
    /// When something in line may no longer have to wait for somebody, because they are gone.
    pub(crate) look_again: Mutex<Option<Instant>>,
    /// Whether somebody has words here that are meant for them and that they haven't read, and up to which ring of the bell that holds.
    pub(crate) has_words: Mutex<HashMap<String, (u64, bool)>>,
    answered: Mutex<Answered>,
    /// What everybody would see, without the past and with it, and at which change that was.
    pub(crate) ahead: Mutex<[Option<Arc<Ahead>>; 2]>,
}

/// What was answered to whom and to what, since something was written the last time.
#[derive(Default)]
struct Answered {
    writes: u64,
    answers: HashMap<(String, Hash), Vec<u8>>,
}

/// So many answers are kept, of up to 10 KB each.
const ANSWERS: usize = 100;

impl Memory {
    /// Somebody wants something of the project, and doesn't only listen.
    pub fn is_asked(&self) {
        *self.asked.lock() = Some(Instant::now());
    }

    /// Nobody can do anything with a project while its history comes in, and waiting would keep others out.
    pub fn is_ready(&self) -> Result<()> {
        match self.comes_in.load(Ordering::Relaxed) {
            true => Err(err!("comes_in", "This project is coming in right now, with its history.").status(503).next("Try again in a moment.")),
            false => Ok(()),
        }
    }

    /// Whether nobody has asked for this long.
    pub fn is_quiet(&self, time: Duration) -> bool {
        self.asked.lock().is_none_or(|at| at.elapsed() >= time)
    }

    /// The folders of people ask again every few seconds, on every computer. As long as nothing was written, the same
    /// question has the same answer, and no project has to be open for it.
    pub fn same(&self, who: &str, question: Hash) -> Option<Vec<u8>> {
        let answered = self.answered.lock();
        answered.answers.get(&(who.into(), question)).filter(|_| answered.writes == self.bell.news()).cloned()
    }

    /// `writes` is what [`Bell::news`] said before the question was answered.
    pub fn answers(&self, who: &str, question: Hash, writes: u64, answer: &[u8]) {
        if writes != self.bell.news() || answer.len() >= 10_000 {
            return;
        }
        let mut answered = self.answered.lock();
        if answered.writes != writes || answered.answers.len() >= ANSWERS {
            *answered = Answered { writes, answers: HashMap::new() };
        }
        answered.answers.insert((who.into(), question), answer.into());
    }
}

#[derive(Default)]
struct Slot {
    memory: Arc<Memory>,
    /// Whoever opens or closes it has the lock meanwhile, so it is never open twice.
    project: Mutex<Option<Arc<Project>>>,
    is_new: AtomicBool,
}

/// All that somebody has asked for since the hub started, by what their data are called.
#[derive(Default)]
pub(crate) struct Open {
    slots: Mutex<BTreeMap<String, Arc<Slot>>>,
    /// Rings when one was opened.
    pub opened: Notify,
}

impl Open {
    fn slot(&self, file: &str) -> Arc<Slot> {
        let mut slots = self.slots.lock();
        if let Some(slot) = slots.get(file) {
            return slot.clone();
        }
        slots.entry(file.into()).or_default().clone()
    }

    fn slots(&self) -> Vec<Arc<Slot>> {
        self.slots.lock().values().cloned().collect()
    }

    /// Whether something is on its way onto trunk that nobody has to do anything for.
    pub fn lands(&self) -> bool {
        self.slots().iter().any(|slot| slot.memory.lands.load(Ordering::Relaxed))
    }

    /// Only for projects that there are.
    pub fn memory(&self, file: &str) -> Arc<Memory> {
        self.slot(file).memory.clone()
    }

    /// The project if it is open. Never waits, so one that is just being opened isn't.
    pub fn there(&self, file: &str) -> Option<Arc<Project>> {
        let slot = self.slots.lock().get(file)?.clone();
        slot.project.try_lock()?.clone()
    }

    pub fn reach(&self, file: &str, open: impl FnOnce(Arc<Memory>) -> Result<Arc<Project>>) -> Result<Arc<Project>> {
        let slot = self.slot(file);
        let mut place = slot.project.lock();
        if let Some(project) = &*place {
            return Ok(project.clone());
        }
        let project = open(slot.memory.clone())?;
        *place = Some(project.clone());
        slot.is_new.store(true, Ordering::Relaxed);
        self.opened.notify_one();
        Ok(project)
    }

    /// Whether a computer runs something for one of them.
    pub fn is_busy(&self) -> bool {
        self.slots().iter().any(|slot| slot.memory.computers.is_busy())
    }

    /// Does something with the files of a project that nobody has in their hands, and forgets what the hub knew about
    /// it. Says no if somebody has it.
    pub fn without(&self, file: &str, work: impl FnOnce() -> Result<()>) -> Result<bool> {
        let slot = self.slot(file);
        let Some(mut place) = slot.project.try_lock() else { return Ok(false) };
        *place = place.take().and_then(|project| Arc::try_unwrap(project).err());
        if place.is_some() {
            return Ok(false);
        }
        work()?;
        self.slots.lock().remove(file);
        Ok(true)
    }

    pub fn all(&self) -> Vec<Arc<Project>> {
        self.slots().iter().filter_map(|slot| slot.project.lock().clone()).collect()
    }

    /// Those that were opened since this was asked last.
    pub fn new_ones(&self) -> Vec<Arc<Project>> {
        // Whoever opens one this moment has the lock, and rings when they are done.
        let new = |slot: &Arc<Slot>| slot.project.try_lock()?.clone().filter(|_| slot.is_new.swap(false, Ordering::Relaxed));
        self.slots().iter().filter_map(new).collect()
    }

    /// Closes what nobody has asked for in this time, if nobody has it in their hands and it `may` go.
    /// When too many are open, those that were quiet longest count as quiet.
    pub fn close(&self, quiet: Duration, may: impl Fn(&Project) -> bool) {
        let mut open = self.slots();
        open.retain(|slot| slot.project.try_lock().is_none_or(|place| place.is_some()));
        if let Some(more) = open.len().checked_sub(MOST_OPEN + 1) {
            open.sort_by_cached_key(|slot| *slot.memory.asked.lock());
            for slot in open[..=more].iter().filter(|slot| slot.memory.asked.lock().take().is_some()) {
                // The thread of its way to trunk has it too, and lets go of it when there is nothing to do.
                slot.memory.bell.ring([Topic::Landing]);
            }
        }
        // One that is new still has to be looked after once.
        for slot in open.iter().filter(|slot| slot.memory.is_quiet(quiet) && !slot.is_new.load(Ordering::Relaxed)) {
            let Some(mut place) = slot.project.try_lock() else { continue };
            if let Some(project) = place.take_if(|project| may(project)) {
                // From here on nobody gets it any more, or somebody has it and it stays. Its files are closed before
                // the next one can open them.
                *place = Arc::try_unwrap(project).err();
            }
        }
    }
}
