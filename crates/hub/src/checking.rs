//! What is known about snapshots. A check runs on what trunk would be, and what came out is kept
//! for exactly that snapshot, so nothing is ever tested twice without a reason.

use crate::care::LONG;
use crate::hub::Caller;
use crate::project::{Project, Tx, View};
use crate::rows::{CheckRun, Task};
use crate::{Topic, reviews, tasks};
use knujia_checks::{Ended, Outcome, Slots, Stop, guess, run};
use knujia_core::objects::{EMPTY_TREE, Source, diff_trees};
use knujia_core::ids::TaskId;
use knujia_core::paths::Pattern;
use knujia_core::policy::{Check, Measure, Policy};
use knujia_core::reply::Reply;
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, err, reply};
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

/// **A check counts from its first pass on.** Projects come with tests that fail since years, or that
/// need something this computer hasn't got. That says nothing about anybody's work, so it holds up
/// nobody, and nobody has to repair it first. It gets its chance when nothing else is to be done.
pub fn never_passed(view: &View, check: &Check) -> Result<bool> {
    let (passed, failed) = record(view, check)?;
    Ok(!passed && failed > 1)
}

/// Whether a check has ever passed here, and if not, how often what was trunk then has failed it, up
/// to twice: the first time may have been a bad moment. What fails elsewhere is somebody's fault.
fn record(view: &View, check: &Check) -> Result<(bool, i64)> {
    let of = (&check.name, &check.run);
    if view.value::<i64>("SELECT 1 FROM check_runs WHERE name = ?1 AND run = ?2 AND passed LIMIT 1", of)?.is_some() {
        return Ok((true, 0));
    }
    let on_trunk = "SELECT count(*) FROM (SELECT 1 FROM check_runs r WHERE name = ?1 AND run = ?2
        AND tree = (SELECT tree FROM changes WHERE at <= r.at ORDER BY id DESC LIMIT 1) LIMIT 2)";
    Ok((false, view.value(on_trunk, of)?.unwrap_or_default()))
}

/// Whether a check cares about a path.
fn looks_at(check: &Check) -> impl Fn(&str) -> bool {
    let patterns: Vec<Pattern> = check.paths.iter().filter_map(|p| Pattern::new(p).ok()).collect();
    let everywhere = check.paths.is_empty();
    move |path| everywhere || patterns.iter().any(|p| p.covers(path))
}

/// The checks that a snapshot has to pass after another one: those that care about what differs.
pub fn needed(view: &View, source: &dyn Source, trunk: Hash, tree: Hash) -> Result<Vec<Check>> {
    let mut checks = view.project.policy().checks.clone();
    if checks.is_empty() {
        return Ok(checks);
    }
    let deltas = diff_trees(source, trunk, tree)?;
    checks.retain(|check| {
        let cares = looks_at(check);
        deltas.iter().any(|d| cares(&d.path))
    });
    Ok(checks)
}

/// `source` has both snapshots. The new one need not be stored yet.
pub fn judge(view: &View, source: &dyn Source, trunk: Hash, tree: Hash) -> Result<Verdict> {
    let mut unknown = vec![];
    let mut on_trunk = vec![];
    for check in needed(view, source, trunk, tree)? {
        if never_passed(view, &check)? {
            continue;
        }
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
            // Nobody could say whether it runs fewer tests than before.
            if base.is_empty() && trunk != *EMPTY_TREE && last_passed(view, &check)?.is_none() {
                on_trunk.push(check);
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
    if !sure {
        doubts.push(Job { tree, checks: vec![check.clone()] });
    }
    Verdict::Failed(Box::new(Failure { check, run, trunk_number, red, doubts }))
}

/// The newest trunk that passed it. What landed since was none of its business, so what it said there
/// still holds.
fn last_passed(view: &View, check: &Check) -> Result<Option<Hash>> {
    let has_passed = "SELECT 1 FROM check_runs WHERE tree = c.tree AND name = ?1 AND run = ?2 AND passed AND NOT forgotten";
    view.value(&format!("SELECT tree FROM changes c WHERE EXISTS ({has_passed}) ORDER BY id DESC LIMIT 1"), (&check.name, &check.run))
}

fn best(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::max } else { f64::min })
}

fn worst(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::min } else { f64::max })
}

/// What a check that is new, or has never passed, says about trunk itself.
pub fn untested(view: &View, trunk: Hash) -> Result<Option<Job>> {
    let mut checks = vec![];
    for check in &view.project.policy().checks {
        let (passed, failed) = record(view, check)?;
        let here = runs(view, check, trunk)?;
        if !passed && (here.is_empty() || failed < 2) || here.len() == 1 && !here[0].passed && passed {
            checks.push(check.clone());
        }
    }
    Ok((trunk != *EMPTY_TREE && !checks.is_empty()).then_some(Job { tree: trunk, checks }))
}

/// How long it took the last time, on whatever it was. `None` if it never ran.
pub fn took(view: &View, check: &Check) -> Result<Option<i64>> {
    view.value("SELECT ms FROM check_runs WHERE name = ?1 AND run = ?2 ORDER BY id DESC LIMIT 1", (&check.name, &check.run))
}

/// The first trunk that shows how it is tested decides what has to pass from then on. Afterwards
/// that is up to people, also if they want no checks.
pub fn find(project: &Project) -> Result<()> {
    let found = project.read(|view| {
        if view.value::<i64>("SELECT 1 FROM settings WHERE key = 'guessed'", ())?.is_some() {
            return Ok(None);
        }
        if !project.policy().checks.is_empty() {
            return Ok(Some(vec![]));
        }
        let trunk = view.head()?.tree;
        let checks = guess::checks(&|path| view.text(trunk, path), &|dir| view.names(trunk, dir));
        Ok(Some(checks).filter(|checks| !checks.is_empty()))
    })?;
    let Some(checks) = found else { return Ok(()) };
    // Somebody may have said meanwhile what has to pass.
    project.change_policy("", |now| Ok(if now.checks.is_empty() { Policy { checks, ..now.clone() } } else { now.clone() }))?;
    project.write(|tx| tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('guessed', '1')", ()).map(drop))
}

/// A check that trunk fails for sure.
pub fn red(view: &View, trunk: Hash) -> Result<Option<(Check, CheckRun)>> {
    for check in &view.project.policy().checks {
        let mut here = runs(view, check, trunk)?;
        if here.len() > 1 && !never_passed(view, check)? && here.iter().all(|r| !r.passed) {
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

/// The checks that ran fewer tests than on trunk, although the tests still stand in their files.
/// However somebody turns a test off, with a word in front of it, by the settings of its runner or
/// by a script that ends too soon: it shows here, in any language.
/// If this is the work of `several`, new tests of one may stand for what another one turned off. So
/// there have to be as many more as were written where the check looks.
pub fn fewer(view: &View, source: &dyn Source, trunk: Hash, tree: Hash, several: bool) -> Result<Vec<String>> {
    let mut found = vec![];
    // Work that this stands on and that hasn't landed: its own count comes when it is tested.
    let not_landed = needed(view, source, view.head()?.tree, trunk)?;
    for check in needed(view, source, trunk, tree)? {
        let most = |tree| Ok::<_, Error>(runs(view, &check, tree)?.iter().filter(|r| r.passed).map(|r| r.ran).max());
        let before = match most(trunk)? {
            None if !not_landed.contains(&check) => last_passed(view, &check)?.map(most).transpose()?.flatten(),
            known => known,
        };
        let (Some(here), Some(Some(before))) = (most(tree)?, before) else { continue };
        let here = here.unwrap_or(0);
        if here >= before && !several {
            continue;
        }
        let changed: Vec<String> = diff_trees(source, trunk, tree)?.into_iter().map(|d| d.path).collect();
        let cares = looks_at(&check);
        let (there, elsewhere): (Vec<&str>, Vec<&str>) = changed.iter().map(|p| &**p).partition(|path| cares(path));
        let less = |paths: &[&str]| {
            let read = |tree| move |path: &str| reviews::read(source, tree, path);
            knujia_code::tests_less(paths, &read(trunk), &read(tree))
        };
        let (there, elsewhere) = (less(&there)?, less(&elsewhere)?);
        // What went with its text is told by its text. What is new elsewhere can't show in the count, but
        // it may be what has moved away from here.
        if before - here > (there + elsewhere).max(there.min(0)) {
            found.push(format!("The check {} ran {here} tests. Without this work it runs {before}", check.name));
        }
    }
    Ok(found)
}

// --- Running them ---

/// How often something is tried on a snapshot that can't be run, on a computer that can run trunk.
const TRIES: u32 = 3;

/// Why nothing can be found out right now. It is about the computer, and never about any work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    Disk,
    Memory,
    /// The hub is for others, and runs nobody's checks.
    Others,
    Other,
}

impl Trouble {
    /// What kept the hub from running or writing something.
    pub fn of(error: &Error) -> Trouble {
        if error.is("disk_full") || ["disk is full", "No space left"].iter().any(|sign| error.message.contains(sign)) { Trouble::Disk } else { Trouble::Other }
    }
}

/// Runs checks on a snapshot, up to the first one that fails, and writes down what came out: only
/// what says something about the snapshot. If the computer is in the way, it says why.
pub fn work_off(project: &Project, slots: &Slots, job: &Job, stop: &Stop) -> Result<(), Trouble> {
    let mut slot = None;
    let trouble = |error: Error| {
        eprintln!("{}: a check could not run: {error}", project.name);
        Trouble::of(&error)
    };
    for check in &job.checks {
        let mut tries = 0;
        let outcome = loop {
            tries += 1;
            // Also between two checks, so that they don't depend on what the other one wrote.
            let ready = project.read(|view| match &mut slot {
                None => slots.take(view, job.tree, |tree| view.was_trunk(tree), stop).map(|new| slot = Some(new)),
                Some(slot) => slot.fill(view, job.tree),
            });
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
                    can_run(project, slots, stop).map_err(trouble)?;
                    if tries == TRIES {
                        break outcome;
                    }
                }
                Ended::Passed | Ended::Failed | Ended::TimedOut | Ended::Stopped => break outcome,
            }
        };
        let passed = write_down(project, job.tree, check, &outcome).map_err(trouble)?;
        project.pause.lock().take();
        if !passed {
            return Ok(());
        }
    }
    Ok(())
}

/// Whether this computer can run anything at all: nothing, on trunk.
fn can_run(project: &Project, slots: &Slots, stop: &Stop) -> Result<()> {
    let nothing = Check { timeout_s: 60, ..Check::new("", "true") };
    let slot = project.read(|view| slots.take(view, view.head()?.tree, |tree| view.was_trunk(tree), stop))?;
    let outcome = run(&slot, &nothing, stop);
    if outcome.passed() || stop.stopped() { Ok(()) } else { Err(err!("internal", "{} {}", outcome.detail, outcome.output)) }
}

fn not_run(error: Option<Error>) -> Outcome {
    let why = error.map_or_else(String::new, |e| e.message.clone());
    Outcome { ended: Ended::NotRun, seconds: 0.0, detail: format!("The hub could not run it: {why}"), output: String::new(), number: None, ran: None }
}

/// The computer is in the way, so checks wait, and try again after a while.
#[derive(Clone, Copy, Debug)]
pub struct Pause {
    why: Trouble,
    tries: u32,
    until: Instant,
}

impl Project {
    /// Waits longer each time, but never much longer than a person who has just made room.
    pub fn pause_for(&self, why: Trouble) {
        let mut pause = self.pause.lock();
        let tries = match *pause {
            // Several checks met the same trouble at the same time.
            Some(now) if now.why == why && now.until > Instant::now() => return,
            Some(now) => now.tries + 1,
            None => 1,
        };
        let wait = Duration::from_millis(FIRST_PAUSE << tries.min(6)).min(Duration::from_secs(60));
        *pause = Some(Pause { why, tries, until: Instant::now() + wait });
    }

    /// How long checks still have to wait. Zero means that they may try if it works again.
    pub fn paused(&self) -> Option<Duration> {
        self.pause.lock().map(|pause| pause.until.saturating_duration_since(Instant::now()))
    }

    /// What is wrong with this computer, for the person it belongs to. Nobody else can help.
    pub fn trouble(&self) -> Option<String> {
        self.is_damaged().then(|| "The data of this project are damaged. Its page has a button that goes back to the last good copy.".into()).or_else(|| self.no_checks()).or_else(|| self.not_mirrored()).or_else(|| self.failing(LONG))
    }

    /// The same, if nothing can land because of it.
    pub fn no_checks(&self) -> Option<String> {
        let pause = (*self.pause.lock())?;
        let says = match pause.why {
            Trouble::Disk => "Your disk is full. Make room, 2 GB are enough, and work goes on by itself.",
            Trouble::Others => "This hub runs no checks, because they are programs of whoever wrote them. What needs one waits.",
            // These often pass in a moment.
            _ if pause.tries < 3 => return None,
            Trouble::Memory => "Too much is open on your computer. Close something, and work goes on by itself.",
            Trouble::Other => "Your computer can't try out anything new at the moment. It keeps trying by itself.",
        };
        Some(says.into())
    }
}

const FIRST_PAUSE: u64 = if cfg!(debug_assertions) { 50 } else { 5_000 };

pub fn write_down(project: &Project, tree: Hash, check: &Check, outcome: &Outcome) -> Result<bool> {
    let passed = outcome.passed();
    project.write(|tx| {
        let output = [&*outcome.detail, &*outcome.output].join("\n");
        tx.run(
            "INSERT INTO check_runs (tree, name, run, passed, number, output, ms, forgotten, at, ran) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)",
            (tree, &check.name, &check.run, passed, outcome.number, output.trim(), (outcome.seconds * 1000.0) as i64, now(), outcome.ran),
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
    let title = is_flaky(check);
    // If the team said that it doesn't matter, it doesn't come up again.
    if tx.value::<i64>("SELECT 1 FROM tasks WHERE made_by = '' AND title = ?1 AND state <> 'done'", (&title,))?.is_none() {
        let spec = format!("`{}` failed and passed on the very same files. Nothing was held up by it, but everybody waits longer. This is how it failed:\n\n{output}", check.run);
        tasks::add_one(tx, &hub(), &title, &spec)?;
    }
    Ok(())
}

/// Trunk itself fails a check, so work can't land until somebody has repaired it. Returns the task
/// for that, and whether it is still to be done. `None` if there is none yet. It is known by its
/// number, because anybody can give any task any title.
pub fn repair(view: &View, check: &Check) -> Result<Option<(i64, bool)>> {
    view.row(
        "SELECT id, state IN ('open', 'taken') FROM tasks WHERE id = (SELECT CAST(value AS INTEGER) FROM settings WHERE key = ?1)
         AND (state IN ('open', 'taken') OR at >= (SELECT at FROM changes ORDER BY id DESC LIMIT 1))",
        (repairs(check),),
    )
}

pub fn ask_for_repair(tx: &Tx, check: &Check, run: &CheckRun) -> Result<()> {
    let spec = format!("`{}` fails on trunk itself. Work that has to pass it waits until this lands, so it comes first.\n\n{}", check.run, run.output);
    let task = tasks::add_one(tx, &hub(), &format!("Trunk fails the check \"{}\"", check.name), &spec)?;
    tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)", (repairs(check), task.id.0.to_string()))?;
    tasks::is_urgent(tx, task.id)
}

/// The task to repair trunk, if it is still there although trunk passes.
pub fn is_repaired(view: &View, trunk: Hash) -> Result<Option<i64>> {
    for check in &view.project.policy().checks {
        if let Some((task, true)) = repair(view, check)?
            && runs(view, check, trunk)?.iter().any(|r| r.passed)
        {
            return Ok(Some(task));
        }
    }
    Ok(None)
}

fn is_flaky(check: &Check) -> String {
    format!("The check \"{}\" is flaky", check.name)
}

fn repairs(check: &Check) -> String {
    format!("repairs {}", check.name)
}

/// The same snapshot is handed in again after it failed: somebody thinks that it wasn't its fault.
pub fn forget(tx: &Tx, tree: Hash) -> Result<()> {
    tx.run("UPDATE check_runs SET forgotten = 1 WHERE tree = ?1", (tree,))?;
    Ok(())
}

/// Who else is mending a check that trunk fails, or that is flaky. Two are one too many.
fn on_it(view: &View, check: &Check, but: &str) -> Result<Option<String>> {
    let task: Option<Task> = view.first(
        "WHERE state = 'taken' AND made_by = '' AND agent <> ?3 AND (title = ?1 OR id = (SELECT CAST(value AS INTEGER) FROM settings WHERE key = ?2)) ORDER BY id DESC LIMIT 1",
        (is_flaky(check), repairs(check), but),
    )?;
    Ok(task.and_then(|t| Some(format!("{} {}: {} is on it already.", t.id, t.title, t.agent?))))
}

/// Why nothing lands at the moment, for somebody who can't do anything about it.
pub fn held_up(view: &View, who: &str) -> Result<Option<String>> {
    if let Some(trouble) = view.project.no_checks() {
        return Ok(Some(trouble));
    }
    let Some((check, _)) = red(view, view.head()?.tree)? else { return Ok(None) };
    let Some((task, true)) = repair(view, &check)? else { return Ok(None) };
    let task = view.task(TaskId(task))?;
    let on_it = task.agent.as_deref().unwrap_or("nobody");
    Ok((on_it != who).then(|| format!("Trunk fails the check \"{}\": {on_it} is on {}.", check.name, task.id)))
}

/// A failed check as its author needs it.
pub fn explain(view: &View, failure: &Failure, author: &str) -> Result<Reply> {
    let Failure { check, run, trunk_number, .. } = failure;
    let number = trunk_number.zip(run.number).zip(check.measure.as_ref()).map(|((before, now), m)| {
        let unit = &m.unit;
        format!("{now} {unit}, and trunk has {before} {unit}. The goal is {} {unit} or {}.", m.goal, if m.more { "more" } else { "less" })
    });
    Ok(reply! {
        "check": &check.name,
        "run": &check.run,
        "number": number,
        "output": if run.passed { "" } else { &run.output },
        "on_trunk": failure.red.then_some("Trunk fails it too."),
        "repair": on_it(view, check, author)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_hears_of_trouble_that_stays() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("test", &dir.path().join("test.db")).unwrap();
        // Four checks at once meet the same trouble. That is one try.
        (0..4).for_each(|_| project.pause_for(Trouble::Memory));
        assert_eq!(project.trouble(), None);
        for _ in 0..2 {
            std::thread::sleep(project.paused().unwrap());
            project.pause_for(Trouble::Memory);
        }
        assert!(project.trouble().unwrap().contains("Too much is open"));
        // Nothing passes by itself on a full disk.
        project.pause_for(Trouble::Disk);
        assert!(project.trouble().unwrap().contains("disk"));
    }
}
