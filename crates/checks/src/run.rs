use crate::group::Group;
use crate::output::{last_number, telling};
use crate::{Slot, load};
use knujia_core::policy::Check;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Passed,
    /// The project's own fault, or a flaky check if the same snapshot has passed before.
    Failed,
    TimedOut,
    /// Somebody called [`Stop::stop`].
    Stopped,
    /// Nobody's fault: the command couldn't be started, or the computer ran out of memory. It says
    /// nothing about the snapshot. Run it again.
    NotRun,
}

/// What came out of a command.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub ended: Ended,
    pub seconds: f64,
    /// One sentence on how it ended. Empty if it passed.
    pub detail: String,
    /// The lines that say why it didn't pass, 40 at most. Empty if it passed.
    pub output: String,
    /// What a check with `measure` printed last. It is up to the hub whether it is good enough.
    pub number: Option<f64>,
}

impl Outcome {
    pub fn passed(&self) -> bool {
        self.ended == Ended::Passed
    }
}

/// Ends whatever was started with it, from any thread. Clones are the same switch.
#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Runs one check and waits for it. Nothing that it started is left when this returns.
pub fn run(slot: &Slot, check: &Check, stop: &Stop) -> Outcome {
    run_in(slot, check, stop, true)
}

/// Not `alone`: something else runs in the slot, and goes on.
pub(crate) fn run_in(slot: &Slot, check: &Check, stop: &Stop, alone: bool) -> Outcome {
    let started = Instant::now();
    let end = |ended, detail: String, output, number| Outcome { ended, seconds: started.elapsed().as_secs_f64(), detail, output, number };
    let mut group = match Group::spawn(slot, &check.run, check.offline, alone, &[]) {
        Ok(group) => group,
        Err(error) => return end(Ended::NotRun, format!("It could not be started: {error}"), String::new(), None),
    };
    let limit = Duration::from_secs(check.timeout_s.into());
    let mut short_of_memory = 0;
    let (ended, detail) = loop {
        match group.ended() {
            Ok(Some(status)) if status.success() => break (Ended::Passed, String::new()),
            Ok(Some(status)) => break (Ended::Failed, how(status)),
            Ok(None) => {}
            Err(error) => break (Ended::NotRun, format!("It was lost: {error}")),
        }
        if stop.stopped() {
            break (Ended::Stopped, "Stopped, because nobody needs the result any more.".into());
        }
        if started.elapsed() > limit {
            break (Ended::TimedOut, format!("Stopped after {} s, the limit for this check.", check.timeout_s));
        }
        // A short command is noticed at once, a long one costs nothing.
        let nap = (started.elapsed() / 16).clamp(Duration::from_millis(1), NAP);
        // Only the newest gives way, and never the last one, so there is always one that finishes.
        short_of_memory = if nap >= NAP && slot.is_newest_of_several() && load::out_of_memory() { short_of_memory + 1 } else { 0 };
        if short_of_memory > 50 {
            break (Ended::NotRun, "Stopped, because the computer ran out of memory.".into());
        }
        std::thread::sleep(nap);
    };
    let text = group.finish();
    if ended == Ended::Passed {
        slot.warm.store(true, Ordering::Relaxed);
    }
    match ended {
        Ended::Passed if check.measure.is_some() => match last_number(&text) {
            Some(number) => end(ended, detail, String::new(), Some(number)),
            None => end(Ended::Failed, "It passed, but printed no number to measure.".into(), telling(&text), None),
        },
        Ended::Passed => end(ended, detail, String::new(), None),
        _ => {
            let output = telling(&text);
            // Works for the agent and not here: without a word about the sandbox that is a riddle.
            let hint = ["not permitted", "EPERM"].iter().any(|sign| output.contains(sign));
            let hint = if hint { " Checks can write only below their directory, HOME and TMPDIR, and can't read a person's files." } else { "" };
            end(ended, detail + hint, output, None)
        }
    }
}

const NAP: Duration = Duration::from_millis(20);

/// How a command that didn't pass has ended, for an agent who has to find out why.
fn how(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(127), _) => "Exit code 127: a command was not found. Checks see the PATH of the hub.".into(),
        (Some(code), _) => format!("Exit code {code}."),
        (_, Some(signal)) => format!("Killed by signal {signal}."),
        _ => "It ended in an unknown way.".into(),
    }
}
