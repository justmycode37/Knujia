//! Runs a project's checks on this computer, as its hub asks for them.

use crate::{Ended, Outcome, Slot, Slots, Stop, run};
use knujia_core::computer::{Found, Here, Job, News, Trouble, Work};
use knujia_core::ids::ChangeId;
use knujia_core::policy::Check;
use knujia_core::{Error, Hash, Result, err};
use knujia_folder::Origin;
use parking_lot::{Condvar, Mutex};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The hub of a project, as a computer that runs its checks sees it.
pub trait Hub: Origin + Send + Sync {
    /// Waits until there is something to do, but not for ever. If the hub is `asleep`, it has waited, too.
    fn here(&self, here: &Here) -> Result<Work>;
    fn news(&self, news: &News) -> Result<()>;
}

/// What runs here for one project. The hub says what that should be, and this makes it so.
#[derive(Clone)]
pub struct Runner(Arc<Inner>);

struct Inner {
    hub: Box<dyn Hub>,
    slots: Slots,
    computer: String,
    state: Mutex<State>,
    idle: Condvar,
}

#[derive(Default)]
struct State {
    /// Also those that nobody needs any more, until their programs are gone.
    jobs: Vec<(Job, Stop)>,
    trunk: ChangeId,
    /// What trunk is now, and all that it was since this one began.
    head: Option<Hash>,
    landed: HashSet<Hash>,
    has_ended: bool,
}

/// How often something is tried on a snapshot that can't be run, on a computer that can run trunk.
const TRIES: u32 = 3;
/// Before a hub that didn't answer is asked again: longer each time, up to the second of these. It may be away
/// for days.
const PAUSE: Duration = Duration::from_millis(if cfg!(debug_assertions) { 100 } else { 1000 });
const LONGEST: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 15 });
/// How long programs get to be gone. They are killed, so that is a matter of milliseconds.
const LAST_CALL: Duration = Duration::from_secs(10);

impl Runner {
    /// `computer` is the number that this one keeps.
    pub fn new(hub: Box<dyn Hub>, slots: Slots, computer: &str) -> Runner {
        Runner(Arc::new(Inner { hub, slots, computer: computer.into(), state: Mutex::default(), idle: Condvar::new() }))
    }

    /// Does what the hub says, until [`Runner::end`].
    pub fn run(&self) {
        let system = if cfg!(target_os = "macos") { "Mac" } else { "Linux" };
        let mut pause = PAUSE;
        loop {
            let asked = Instant::now();
            let (jobs, trunk) = {
                let state = self.0.state.lock();
                if state.has_ended {
                    return;
                }
                (state.jobs.iter().filter(|(_, stop)| !stop.stopped()).map(|(job, _)| job.clone()).collect(), state.trunk)
            };
            let here = Here { computer: self.0.computer.clone(), system: system.into(), places: self.0.slots.count(), jobs, trunk };
            match self.0.hub.here(&here) {
                Ok(work) => {
                    pause = PAUSE;
                    // A hub that has nothing to say waits before it says so. If it doesn't, we do.
                    if !self.follow(work) {
                        std::thread::sleep(PAUSE.saturating_sub(asked.elapsed()));
                    }
                }
                Err(error) if error.is("asleep") => pause = PAUSE,
                Err(_) => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(LONGEST);
                }
            }
        }
    }

    /// Whether there was anything new in it.
    fn follow(&self, work: Work) -> bool {
        let mut state = self.0.state.lock();
        if state.has_ended {
            return true;
        }
        let mut is_new = work.trunk != state.trunk || !work.stop.is_empty();
        state.jobs.iter().filter(|(job, _)| work.stop.contains(&job.id)).for_each(|(_, stop)| stop.stop());
        if work.trunk != state.trunk {
            state.trunk = work.trunk;
            state.head = work.landed.first().copied().or(state.head);
            state.landed.extend(work.landed);
            let this = self.clone();
            std::thread::spawn(move || this.0.slots.settle(|tree| this.has_landed(tree)));
        }
        for job in work.begin {
            // Whatever the hub says, no more runs here than there is room for. It says the rest again.
            let is_full = state.jobs.iter().filter(|(_, stop)| !stop.stopped()).count() >= self.0.slots.count();
            if is_full || job.checks.is_empty() || state.jobs.iter().any(|(own, _)| own.id == job.id) {
                continue;
            }
            is_new = true;
            let stop = Stop::default();
            state.jobs.push((job.clone(), stop.clone()));
            let this = self.clone();
            std::thread::spawn(move || {
                // That is what the hub hears if this breaks.
                let mut place = Place { runner: this, job: job.id, trouble: Some(Trouble::Other) };
                let trouble = place.runner.work_off(&job, &stop).err();
                place.trouble = trouble;
            });
        }
        is_new
    }

    fn has_landed(&self, tree: Hash) -> bool {
        self.0.state.lock().landed.contains(&tree)
    }

    /// Nothing runs here any more when this returns. [`Runner::run`] may still wait for its hub.
    pub fn end(&self) {
        let mut state = self.0.state.lock();
        state.has_ended = true;
        state.jobs.iter().for_each(|(_, stop)| stop.stop());
        let until = Instant::now() + LAST_CALL;
        while !state.jobs.is_empty() && !self.0.idle.wait_until(&mut state, until).timed_out() {}
    }

    /// Says something until the hub has heard it, or needs it no longer. What took an hour to find out
    /// doesn't get lost because a hub begins again.
    fn say(&self, news: &News, stop: &Stop) {
        let mut pause = PAUSE;
        while self.0.hub.news(news).is_err_and(|e| e.status >= 500) && !stop.stopped() {
            std::thread::sleep(pause);
            pause = (pause * 2).min(LONGEST);
        }
    }

    /// Runs checks on a snapshot, up to the first one that fails, and tells what came out: only what
    /// says something about the snapshot. If the computer is in the way, it says why.
    fn work_off(&self, job: &Job, stop: &Stop) -> Result<(), Trouble> {
        let mut slot = None;
        for check in &job.checks {
            let mut tries = 0;
            let outcome = loop {
                tries += 1;
                // Also between two checks, so that they don't depend on what the other one wrote.
                let ready = match &mut slot {
                    None => self.take(job.tree, stop).map(|new| slot = Some(new)),
                    Some(slot) => slot.fill(&*self.0.hub, job.tree),
                };
                let outcome = match (ready, &slot) {
                    (Ok(()), Some(slot)) => run(slot, check, stop),
                    (ready, _) => not_run(ready.err()),
                };
                if stop.stopped() {
                    // Whatever came out, it is because of that.
                    return Ok(());
                }
                match outcome.ended {
                    Ended::NoDisk => return Err(Trouble::Disk),
                    Ended::NoMemory => return Err(Trouble::Memory),
                    Ended::NotRun => {
                        // Is it this snapshot, or can nothing run here?
                        slot = None;
                        self.can_run(stop)?;
                        if tries == TRIES {
                            break outcome;
                        }
                    }
                    Ended::Passed | Ended::Failed | Ended::TimedOut | Ended::Stopped => break outcome,
                }
            };
            let passed = outcome.passed();
            let found = Found {
                tree: job.tree,
                name: check.name.clone(),
                run: check.run.clone(),
                passed,
                seconds: outcome.seconds,
                output: self.for_everybody(&[&*outcome.detail, &*outcome.output].join("\n")),
                number: outcome.number,
                ran: outcome.ran,
            };
            self.say(&News { computer: self.0.computer.clone(), job: job.id, found: Some(found), trouble: None, is_over: false }, stop);
            if !passed {
                break;
            }
        }
        Ok(())
    }

    /// What a check has printed goes to others, and it isn't their business what this computer is called.
    fn for_everybody(&self, output: &str) -> String {
        let home = self.0.slots.person().display().to_string();
        output.replace(&home, "~").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect::<String>().trim().into()
    }

    fn take(&self, tree: Hash, stop: &Stop) -> Result<Slot> {
        self.0.slots.take(&*self.0.hub, tree, |tree| self.has_landed(tree), stop)
    }

    /// Whether this computer can run anything at all: nothing, on trunk.
    fn can_run(&self, stop: &Stop) -> Result<(), Trouble> {
        let nothing = Check { timeout_s: 60, ..Check::new("", "true") };
        let head = self.0.state.lock().head.ok_or(Trouble::Other)?;
        let slot = self.take(head, stop).map_err(|e| trouble(&e))?;
        let outcome = run(&slot, &nothing, stop);
        if outcome.passed() || stop.stopped() { Ok(()) } else { Err(trouble(&err!("internal", "{} {}", outcome.detail, outcome.output))) }
    }
}

/// Whatever happens to a job, its place is free afterwards, and the hub hears of it.
struct Place {
    runner: Runner,
    job: u64,
    trouble: Option<Trouble>,
}

impl Drop for Place {
    fn drop(&mut self) {
        let inner = &self.runner.0;
        let stop = inner.state.lock().jobs.iter().find(|(job, _)| job.id == self.job).map(|(_, stop)| stop.clone()).unwrap_or_default();
        if !stop.stopped() {
            self.runner.say(&News { computer: inner.computer.clone(), job: self.job, found: None, trouble: self.trouble, is_over: true }, &stop);
        }
        inner.state.lock().jobs.retain(|(job, _)| job.id != self.job);
        inner.idle.notify_all();
    }
}

/// What kept a check from running.
fn trouble(error: &Error) -> Trouble {
    eprintln!("a check could not run: {error}");
    if error.is("disk_full") || ["disk is full", "No space left"].iter().any(|sign| error.message.contains(sign)) { Trouble::Disk } else { Trouble::Other }
}

fn not_run(error: Option<Error>) -> Outcome {
    let why = error.map_or_else(String::new, |e| e.message.clone());
    Outcome { ended: Ended::NotRun, seconds: 0.0, detail: format!("It could not be run: {why}"), output: String::new(), number: None, ran: None }
}
