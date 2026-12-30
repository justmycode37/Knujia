//! What is known about snapshots. A check runs on what trunk would be, and what came out is kept
//! for exactly that snapshot, so nothing is ever tested twice without a reason.

use crate::hub::Caller;
use crate::project::{Project, Tx, View};
use crate::rows::CheckRun;
use crate::{Topic, tasks};
use knujia_checks::{Ended, Outcome, Slots, Stop, run};
use knujia_core::objects::{EMPTY_TREE, Source, diff_trees};
use knujia_core::paths::Pattern;
use knujia_core::policy::{Check, Measure};
use knujia_core::reply::Reply;
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, reply};
use std::time::{Duration, Instant};

/// Checks that have to run on a snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub tree: Hash,
    pub checks: Vec<Check>,
}

/// What the checks say about a snapshot that would come after trunk.
#[derive(Debug)]
pub enum Verdict {
    Passed,
    /// Nobody knows yet. These have to run first.
    Open(Vec<Job>),
    Failed(Box<Failure>),
}

#[derive(Debug)]
pub struct Failure {
    pub check: Check,
    pub run: CheckRun,
    /// What trunk measures, if the number got worse.
    pub trunk_number: Option<f64>,
    /// Trunk fails it too, so this isn't the fault of what is new.
    pub red: bool,
    /// What has to run before anybody is blamed: the same once more, as the check may be flaky, and
    /// trunk itself.
    pub doubts: Vec<Job>,
}

/// Numbers are never twice the same. Until its goal is reached, a measurement may be worse than
/// trunk by this much.
const NOISE: f64 = 0.05;

pub fn runs(view: &View, check: &Check, tree: Hash) -> Result<Vec<CheckRun>> {
    view.all("WHERE tree = ?1 AND name = ?2 AND run = ?3 AND NOT forgotten ORDER BY id", (tree, &check.name, &check.run))
}

/// The checks that a snapshot has to pass after another one: those that care about what differs.
pub fn needed(view: &View, source: &dyn Source, trunk: Hash, tree: Hash) -> Result<Vec<Check>> {
    let mut checks = view.project.policy().checks.clone();
    if checks.is_empty() {
        return Ok(checks);
    }
    let deltas = diff_trees(source, trunk, tree)?;
    checks.retain(|check| {
        let mut patterns = check.paths.iter().filter_map(|p| Pattern::new(p).ok());
        !deltas.is_empty() && (check.paths.is_empty() || patterns.any(|p| deltas.iter().any(|d| p.covers(&d.path))))
    });
    Ok(checks)
}

/// `source` has both snapshots. The new one need not be stored yet.
pub fn judge(view: &View, source: &dyn Source, trunk: Hash, tree: Hash) -> Result<Verdict> {
    let mut unknown = vec![];
    let mut on_trunk = vec![];
    for check in needed(view, source, trunk, tree)? {
        let here = runs(view, &check, tree)?;
        let Some(last) = here.last() else {
            unknown.push(check);
            continue;
        };
        let base = if trunk == *EMPTY_TREE { vec![] } else { runs(view, &check, trunk)? };
        let passed = here.iter().any(|r| r.passed);
        let Some(measure) = check.measure.as_ref().filter(|_| passed) else {
            if !passed {
                let fails = base.iter().filter(|r| !r.passed).count();
                let trunk_known = trunk == *EMPTY_TREE || fails < base.len() || fails > 1;
                let red = fails > 1 && fails == base.len();
                return Ok(failed(tree, trunk, last.clone(), check, None, red, here.len() > 1, trunk_known));
            }
            continue;
        };
        let good = |number: f64| if measure.more { number >= measure.goal } else { number <= measure.goal };
        let number = best(measure, &here);
        let Some(before) = worst(measure, &base) else {
            // If trunk can't be measured at all, anything is better.
            if !number.is_some_and(good) && trunk != *EMPTY_TREE && base.len() < 2 {
                on_trunk.push(check);
            }
            continue;
        };
        let slack = before.abs() * NOISE;
        let limit = if measure.more { before - slack } else { before + slack };
        let fine = number.is_some_and(|n| good(n) || !good(before) && (if measure.more { n >= limit } else { n <= limit }));
        if !fine {
            // Both once more: maybe the computer was busy with something else.
            let last = here.iter().rfind(|r| r.passed).unwrap_or(last);
            return Ok(failed(tree, trunk, last.clone(), check, Some(before), false, here.len() > 1, base.len() > 1));
        }
    }
    let jobs = [Job { tree, checks: unknown }, Job { tree: trunk, checks: on_trunk }];
    let jobs: Vec<Job> = jobs.into_iter().filter(|job| !job.checks.is_empty()).collect();
    Ok(if jobs.is_empty() { Verdict::Passed } else { Verdict::Open(jobs) })
}

fn failed(tree: Hash, trunk: Hash, run: CheckRun, check: Check, trunk_number: Option<f64>, red: bool, sure: bool, trunk_known: bool) -> Verdict {
    let mut doubts = vec![];
    if !trunk_known {
        doubts.push(Job { tree: trunk, checks: vec![check.clone()] });
    }
    if !sure && !red {
        doubts.push(Job { tree, checks: vec![check.clone()] });
    }
    Verdict::Failed(Box::new(Failure { check, run, trunk_number, red, doubts }))
}

fn best(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::max } else { f64::min })
}

fn worst(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::min } else { f64::max })
}

/// What a check that is new says about trunk itself, before it holds anybody up.
pub fn untested(view: &View, trunk: Hash) -> Result<Option<Job>> {
    let mut checks = vec![];
    for check in &view.project.policy().checks {
        let ever: Option<i64> = view.value("SELECT 1 FROM check_runs WHERE name = ?1 AND run = ?2 LIMIT 1", (&check.name, &check.run))?;
        let here = runs(view, check, trunk)?;
        if ever.is_none() || here.len() == 1 && !here[0].passed {
            checks.push(check.clone());
        }
    }
    Ok((trunk != *EMPTY_TREE && !checks.is_empty()).then_some(Job { tree: trunk, checks }))
}

/// A check that trunk fails for sure.
pub fn red(view: &View, trunk: Hash) -> Result<Option<(Check, CheckRun)>> {
    for check in &view.project.policy().checks {
        let mut here = runs(view, check, trunk)?;
        if here.len() > 1 && here.iter().all(|r| !r.passed) {
            return Ok(here.pop().map(|run| (check.clone(), run)));
        }
    }
    Ok(None)
}

/// What the checks found out about a snapshot, for the change that it becomes.
pub fn results(view: &View, trunk: Hash, tree: Hash) -> Result<Reply> {
    let mut checks = vec![];
    let mut numbers = Reply::default();
    for check in needed(view, view, trunk, tree)? {
        let runs = runs(view, &check, tree)?;
        let Some(run) = runs.iter().rfind(|r| r.passed).or(runs.last()) else { continue };
        checks.push(reply! { "name": &check.name, "seconds": run.ms as f64 / 1000.0, "failed": (!run.passed).then_some(true) });
        numbers.put(&check.name, check.measure.as_ref().and_then(|m| best(m, &runs)));
    }
    Ok(reply! { "checks": checks, "numbers": numbers })
}

// --- Running them ---

/// How often something is tried that couldn't even be started.
const TRIES: u32 = 5;

/// Runs checks on a snapshot, up to the first one that fails, and writes down what came out.
pub fn work_off(project: &Project, slots: &Slots, job: &Job, stop: &Stop) -> Result<()> {
    let mut slot = None;
    for check in &job.checks {
        let mut tries = 0;
        let outcome = loop {
            tries += 1;
            // Also between two checks, so that they don't depend on what the other one wrote.
            let ready = project.read(|view| match &mut slot {
                None => slots.take(view, job.tree, stop).map(|new| slot = Some(new)),
                Some(slot) => slot.fill(view, job.tree),
            });
            let outcome = match (&ready, &slot) {
                (Ok(()), Some(slot)) => run(slot, check, stop),
                (Err(error), _) if error.is("missing_object") => return ready,
                _ => not_run(ready.err()),
            };
            if stop.stopped() || outcome.ended == Ended::Stopped {
                return Ok(());
            }
            if outcome.ended != Ended::NotRun || tries == TRIES {
                break outcome;
            }
            slot = None;
            let until = Instant::now() + Duration::from_secs(1 << tries);
            while Instant::now() < until && !stop.stopped() {
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        if !write_down(project, job.tree, check, &outcome)? {
            return Ok(());
        }
    }
    Ok(())
}

fn not_run(error: Option<Error>) -> Outcome {
    let why = error.map_or_else(String::new, |e| e.message.clone());
    Outcome { ended: Ended::NotRun, seconds: 0.0, detail: format!("The hub could not run it: {why}"), output: String::new(), number: None }
}

fn write_down(project: &Project, tree: Hash, check: &Check, outcome: &Outcome) -> Result<bool> {
    let passed = outcome.passed();
    project.write(|tx| {
        let output = [&*outcome.detail, &*outcome.output].join("\n");
        tx.run(
            "INSERT INTO check_runs (tree, name, run, passed, number, output, ms, forgotten, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
            (tree, &check.name, &check.run, passed, outcome.number, output.trim(), (outcome.seconds * 1000.0) as i64, now()),
        )?;
        tx.ring(Topic::Landing);
        let other: Option<String> = tx.value("SELECT output FROM check_runs WHERE tree = ?1 AND name = ?2 AND run = ?3 AND passed <> ?4 LIMIT 1", (tree, &check.name, &check.run, passed))?;
        match other {
            Some(other) => flaky(tx, check, if passed { &other } else { output.trim() }),
            None => Ok(()),
        }
    })?;
    Ok(passed)
}

/// Tasks that the hub itself adds. It isn't anybody.
fn hub() -> Caller {
    Caller::default()
}

/// It failed and passed on the very same files. Nobody is to blame, but somebody should repair it.
fn flaky(tx: &Tx, check: &Check, output: &str) -> Result<()> {
    let title = format!("The check \"{}\" is flaky", check.name);
    // If the team said that it doesn't matter, it doesn't come up again.
    if tx.value::<i64>("SELECT 1 FROM tasks WHERE made_by = '' AND title = ?1 AND state <> 'done'", (&title,))?.is_none() {
        let spec = format!("`{}` failed and passed on the very same files. Nothing was held up by it, but everybody waits longer. This is how it failed:\n\n{output}", check.run);
        tasks::add_one(tx, &hub(), &title, &spec)?;
    }
    Ok(())
}

/// Trunk itself fails a check, so work can't land until somebody has repaired it. Returns the task
/// for that, or `None` if the team has decided that it stays as it is.
pub fn repair(view: &View, check: &Check) -> Result<Option<(i64, bool)>> {
    view.row(
        "SELECT id, state IN ('open', 'taken') FROM tasks WHERE made_by = '' AND title = ?1
         AND (state IN ('open', 'taken') OR at >= (SELECT at FROM changes ORDER BY id DESC LIMIT 1)) ORDER BY id DESC LIMIT 1",
        (repair_title(check),),
    )
}

pub fn ask_for_repair(tx: &Tx, check: &Check, run: &CheckRun) -> Result<()> {
    let spec = format!("`{}` fails on trunk itself. Work that has to pass it waits until this lands, so it comes first.\n\n{}", check.run, run.output);
    let task = tasks::add_one(tx, &hub(), &repair_title(check), &spec)?;
    tasks::is_urgent(tx, task.id)
}

fn repair_title(check: &Check) -> String {
    format!("Trunk fails the check \"{}\"", check.name)
}

/// The same snapshot is handed in again after it failed: somebody thinks that it wasn't its fault.
pub fn forget(tx: &Tx, tree: Hash) -> Result<()> {
    tx.run("UPDATE check_runs SET forgotten = 1 WHERE tree = ?1", (tree,))?;
    Ok(())
}

/// A failed check as its author needs it.
pub fn explain(failure: &Failure) -> Reply {
    let Failure { check, run, trunk_number, .. } = failure;
    let number = trunk_number.zip(run.number).zip(check.measure.as_ref()).map(|((before, now), m)| {
        let unit = &m.unit;
        format!("{now} {unit}, and trunk has {before} {unit}. The goal is {} {unit} or {}.", m.goal, if m.more { "more" } else { "less" })
    });
    reply! { "check": &check.name, "run": &check.run, "number": number, "output": if run.passed { "" } else { &run.output }, "on_trunk": failure.red.then_some("Trunk fails it too.") }
}
