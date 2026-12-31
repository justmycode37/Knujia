use crate::group::Line;
use crate::output::{last_number, ran, telling};
use crate::{Slot, load};
use knujia_core::policy::Check;
use std::os::unix::process::ExitStatusExt;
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
    /// It says nothing about the snapshot: it couldn't be started, or somebody killed it. Run it
    /// again.
    NotRun,
    /// The same, and the reason is known: no room on the disk, or no memory. Before there is more,
    /// it makes no sense to try again.
    NoDisk,
    NoMemory,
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
    /// How many tests its runner says it ran, if it passed and says so.
    pub ran: Option<i64>,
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
    let started = Instant::now();
    let end = |ended, detail: String, output, number| Outcome { ended, seconds: started.elapsed().as_secs_f64(), detail, output, number, ran: None };
    let mut line = match Line::start(slot, &check.run, &[("CI", "1"), ("TZ", "UTC")]) {
        Ok(line) => line,
        Err(error) => return end(Ended::NotRun, format!("It could not be started: {error}"), String::new(), None),
    };
    let limit = Duration::from_secs(check.timeout_s.into());
    let mut short_of_memory = 0;
    let (ended, detail) = loop {
        match line.group.ended() {
            Ok(Some(status)) if status.success() => break (Ended::Passed, String::new()),
            // The kernel does that when there is no memory, and a shell passes it on as 137.
            Ok(Some(status)) if status.signal() == Some(9) || status.code() == Some(137) => break (Ended::NotRun, "Something killed it.".into()),
            Ok(Some(status)) => break (Ended::Failed, how(status)),
            Ok(None) => {}
            Err(error) => break (Ended::NotRun, format!("It was lost: {error}")),
        }
        if stop.stopped() {
            break (Ended::Stopped, "Stopped, because nobody needs the result any more.".into());
        }
        if started.elapsed() > limit {
            break (Ended::TimedOut, format!("Stopped after {} s, the limit for this check. If it is usually quicker, something in it never ends, such as a server that a test leaves open when it fails.", check.timeout_s));
        }
        // A short command is noticed at once, a long one costs nothing.
        let nap = (started.elapsed() / 16).clamp(Duration::from_millis(1), NAP);
        // Only the newest gives way, and never the last one, so there is always one that finishes.
        short_of_memory = if nap >= NAP && slot.is_newest_of_several() && load::out_of_memory() { short_of_memory + 1 } else { 0 };
        if short_of_memory > 50 {
            break (Ended::NoMemory, "Stopped, because the computer ran out of memory.".into());
        }
        if slot.slots.is_full() {
            break (Ended::NoDisk, FULL.into());
        }
        std::thread::sleep(nap);
    };
    // A full disk explains any failure, whatever the command says itself. Before anything is cleaned up.
    let full = matches!(ended, Ended::Failed | Ended::TimedOut | Ended::NotRun) && slot.slots.is_full();
    let (ended, detail) = if full { (Ended::NoDisk, FULL.into()) } else { (ended, detail) };
    let text = line.finish();
    let telling = || telling(&text, &slot.files());
    let outcome = match ended {
        Ended::Passed if check.measure.is_some() => match last_number(&text) {
            Some(number) => Outcome { ran: ran(&text), ..end(ended, detail, String::new(), Some(number)) },
            None => end(Ended::Failed, "It passed, but printed no number to measure.".into(), telling(), None),
        },
        Ended::Passed => Outcome { ran: ran(&text), ..end(ended, detail, String::new(), None) },
        _ => {
            let output = telling();
            let hint = HINTS.iter().find(|(signs, _)| signs.iter().any(|sign| output.contains(sign)));
            end(ended, detail + if slot.is_fresh { FRESH } else { "" } + hint.map_or("", |(_, hint)| hint), output, None)
        }
    };
    slot.warm.store(outcome.passed(), Ordering::Relaxed);
    outcome
}

const FRESH: &str = " It began with nothing that earlier ones have installed or built, as one does every day. So it takes longer, and what is missing below, a fresh copy of the project lacks too.";

/// What works for the agent and not here is a riddle without a word about the walls.
const HINTS: [(&[&str], &str); 5] = [
    (&["sandbox_apply: ", "Failed to initialize sandbox"], " No sandbox starts inside the walls of a check. Swift packages build with --disable-sandbox, and Chrome runs with --no-sandbox."),
    (&["openpty", "forkpty", "posix_openpt", "/dev/ptmx", "pty devices"], " On Linux there are no terminals behind the walls of a check, because the person's lie in the same place. Let it run without one."),
    (&["CoreSimulator"], " There is no simulator behind the walls of a check. Let it only build for one, run that in the simulator from your own directory, and bring a picture as proof."),
    (&["ms-playwright/webkit", "webkit.launch", "projects=webkit", "[webkit]"], " WebKit doesn't run behind the walls of a check, because the system starts its parts outside of them. Chromium and Firefox do."),
    (&["not permitted", "EPERM"], " Checks can write only below their directory, HOME and TMPDIR, and can't read a person's files."),
];

/// The fastest disks take about 100 MB meanwhile, and [`crate::spare`] leaves room for more.
const NAP: Duration = Duration::from_millis(20);
const FULL: &str = "The disk was full.";

/// How a command that didn't pass has ended, for an agent who has to find out why.
fn how(status: std::process::ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(127), _) => "Exit code 127: a command was not found. Checks see the PATH of the hub.".into(),
        (Some(code), _) => format!("Exit code {code}."),
        (_, Some(signal)) => format!("Killed by signal {signal}."),
        _ => "It ended in an unknown way.".into(),
    }
}
