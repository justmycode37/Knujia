//! What is known about snapshots. A check runs on what trunk would be, and what came out is kept
//! for exactly that snapshot, so nothing is ever tested twice without a reason.

use crate::care::LONG;
use crate::computers::{Author, OWNER, Wanted};
use crate::hub::Caller;
use crate::project::{Project, Tx, View};
use crate::rows::{CheckRun, Json, Task};
use crate::{Topic, reviews, tasks};
use knujia_checks::guess;
use knujia_core::computer::Found;
use knujia_core::objects::{EMPTY_TREE, Source, diff_trees};
use knujia_core::ids::{SubmissionId, TaskId};
use knujia_core::paths::Pattern;
use knujia_core::policy::{Check, Measure, Policy};
use knujia_core::reply::{Reply, short};
use knujia_core::time::now;
use knujia_core::{Error, Hash, Result, reply};
use rusqlite::params_from_iter;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};

/// A run of work that is still in line, whatever landed since. If it failed, somebody is wrong of those
/// who are left.
pub struct Tried {
    pub id: i64,
    pub passed: bool,
    pub left: Vec<SubmissionId>,
}

/// The latest runs, as far as they say something about anybody's work: what failed on a computer
/// that has never passed the check doesn't, and what failed before trunk was repaired may have been
/// trunk's fault.
const LATELY: &str = "r.id > (SELECT max(id) FROM check_runs) - 200 AND NOT r.forgotten AND (r.passed
    OR EXISTS (SELECT 1 FROM check_runs WHERE (name, run, computer, passed) = (r.name, r.run, r.computer, 1)) AND NOT EXISTS (SELECT 1 FROM settings
    JOIN tasks t ON t.id = value WHERE key = 'repairs ' || r.name AND (t.state IN ('open', 'taken') OR t.updated >= r.at)))";

/// The largest first. If somebody has gone back since, maybe they were to blame, so it says nothing. Whoever has passed
/// the same check since, on whatever trunk, isn't the one who fails it.
pub fn tried(view: &View) -> Result<Vec<Tried>> {
    let sql = format!(
        "SELECT r.id, r.name || ' ' || r.run, r.passed, r.worse, r.at >= (SELECT at FROM changes ORDER BY id DESC LIMIT 1), json_group_array(s.id ORDER BY w.key)
         FROM check_runs r, json_each(r.work) w JOIN submissions s ON s.id = w.value
         WHERE {LATELY} AND s.state <> 'landed' GROUP BY r.id HAVING min(s.state = 'open') ORDER BY r.id DESC"
    );
    let (mut all, mut passed_since) = (vec![], HashMap::<String, HashSet<i64>>::new());
    for (id, check, passed, is_worse, is_now, Json(mut left)) in view.rows::<(i64, String, bool, bool, bool, Json<Vec<i64>>)>(&sql, ())? {
        let fine = passed_since.entry(check).or_default();
        if !passed {
            left.retain(|id| !fine.contains(id));
        } else if !is_worse {
            fine.extend(&left);
            // On an older trunk that is all it says. It can't land as it is, so no look has to merge it again.
            if !is_now {
                continue;
            }
        }
        if !left.is_empty() {
            all.push(Tried { id, passed: passed && !is_worse, left: left.into_iter().map(SubmissionId).collect() });
        }
    }
    all.sort_by_key(|run| Reverse(run.left.len()));
    Ok(all)
}

/// What the checks say about a snapshot that would come after trunk.
#[derive(Debug)]
pub enum Verdict {
    Passed,
    /// Nobody knows yet. These have to run first.
    Open(Vec<Wanted>),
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
    pub doubts: Vec<Wanted>,
}

/// Numbers are never twice the same. Until its goal is reached, a measurement may be worse than
/// trunk by this much.
const NOISE: f64 = 0.05;

/// Looks up runs for one snapshot via `check_runs_tree` so SQLite does not break the
/// two-column tie in favor of `check_runs_name` and scan every historical run of the check.
const RUNS: &str = "INDEXED BY check_runs_tree WHERE tree = ?1 AND name = ?2 AND run = ?3 AND NOT forgotten ORDER BY id";

pub fn runs(view: &View, check: &Check, tree: Hash) -> Result<Vec<CheckRun>> {
    view.all(RUNS, (tree, &check.name, &check.run))
}

/// **A check counts from its first pass on.** Projects come with tests that fail since years, or that
/// need something nobody here has got. That says nothing about anybody's work, so it holds up
/// nobody, and nobody has to repair it first. It gets its chance when nothing else is to be done.
pub fn never_passed(view: &View, check: &Check) -> Result<bool> {
    let (passed, failed) = record(view, check, None)?;
    Ok(!passed && failed > 1)
}

/// The same for one computer: from its first pass there on, a check that fails there says something.
/// `Some(false)` if trunk has failed it there and nothing has ever passed, so it says nothing. `None` if
/// nobody knows yet.
pub fn can(view: &View, check: &Check, computer: &str) -> Result<Option<bool>> {
    let (passed, failed) = record(view, check, Some(computer))?;
    Ok(if passed { Some(true) } else if failed > 1 { Some(false) } else { None })
}

/// Whether a check has ever passed, and if not, how often what was trunk then has failed it, up
/// to twice: the first time may have been a bad moment. What fails elsewhere is somebody's fault.
fn record(view: &View, check: &Check, computer: Option<&str>) -> Result<(bool, i64)> {
    let of: Vec<&str> = [&*check.name, &*check.run].into_iter().chain(computer).collect();
    let runs = format!("SELECT 1 FROM check_runs r WHERE name = ?1 AND run = ?2 {}", if computer.is_some() { "AND computer = ?3" } else { "" });
    if view.value::<i64>(&format!("{runs} AND passed LIMIT 1"), params_from_iter(&of))?.is_some() {
        return Ok((true, 0));
    }
    let on_trunk = format!("SELECT count(*) FROM ({runs} AND tree = (SELECT tree FROM changes WHERE at <= r.at ORDER BY at DESC, id DESC LIMIT 1) LIMIT 2)");
    Ok((false, view.value(&on_trunk, params_from_iter(&of))?.unwrap_or_default()))
}

/// Whether nothing has to be asked any more before this counts.
fn is_sure(view: &View, check: &Check, run: &CheckRun) -> Result<bool> {
    Ok(run.passed || can(view, check, &run.computer)? == Some(true))
}

/// What came out on a snapshot, without what says nothing. What failed on a computer that has never
/// passed the check says something only as long as that one can be asked whether trunk does.
fn said(view: &View, check: &Check, runs: Vec<CheckRun>) -> Result<Vec<CheckRun>> {
    let mut all = vec![];
    for run in runs {
        if is_sure(view, check, &run)? || can(view, check, &run.computer)?.is_none() && view.project.memory.computers.is_there(&run.computer) {
            all.push(run);
        }
    }
    Ok(all)
}

/// What the computers that are there can say, for each check.
#[derive(Debug, Default)]
pub struct Standing(HashMap<(String, String, String), bool>);

impl Standing {
    pub fn new(view: &View, wanted: &[Wanted], computers: &[String]) -> Result<Standing> {
        let mut all = HashMap::new();
        for check in wanted.iter().flat_map(|w| &w.checks) {
            for computer in computers {
                let key = (check.name.clone(), check.run.clone(), computer.clone());
                if !all.contains_key(&key)
                    && let Some(can) = can(view, check, computer)?
                {
                    all.insert(key, can);
                }
            }
        }
        Ok(Standing(all))
    }

    #[cfg(test)]
    pub fn for_tests(all: &[(&str, &str, bool)]) -> Standing {
        Standing(all.iter().map(|(name, computer, can)| ((name.to_string(), "true".into(), computer.to_string()), *can)).collect())
    }

    pub fn of(&self, check: &Check, computer: &str) -> Option<bool> {
        self.0.get(&(check.name.clone(), check.run.clone(), computer.into())).copied()
    }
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

/// Who can be asked once more about the work of a person.
struct Askable(Vec<String>, Vec<String>);

impl Askable {
    fn new(view: &View, person: &str) -> Askable {
        let all = |person| view.project.memory.computers.who_may_run(Some(person)).into_iter().map(|(computer, _)| computer).collect();
        Askable(all(person), all(""))
    }

    fn work(&self, tree: Hash, check: &Check, computer: &str) -> Wanted {
        Wanted { on: self.0.iter().find(|known| *known == computer).cloned(), ..Wanted::new(tree, vec![check.clone()]) }
    }

    /// What trunk does on this computer. If it is closed, or may not run such work, another one has to say both.
    fn trunk(&self, trunk: Hash, tree: Hash, check: &Check, computer: &str) -> Wanted {
        let on = self.0.iter().chain(&self.1).find(|known| *known == computer);
        on.map_or_else(|| self.work(tree, check, ""), |on| Wanted::trunk(trunk, vec![check.clone()], Some(on.clone())))
    }
}

/// What one computer says. What another one measures, or how many tests it runs, can't be compared.
fn of(runs: &[CheckRun], computer: &str) -> Vec<CheckRun> {
    runs.iter().filter(|r| r.computer == computer).cloned().collect()
}

/// Twice, as the first time may have been a bad moment.
fn fails_for_sure(runs: &[CheckRun]) -> bool {
    runs.len() > 1 && runs.iter().all(|run| !run.passed)
}

/// `source` has both snapshots. The new one need not be stored yet. Once it fails, what failed on another trunk or
/// together with others counts too, if nobody but this `work` of `person` is left of it.
pub fn judge(view: &View, source: &dyn Source, trunk: Hash, tree: Hash, person: &str, work: &[SubmissionId], tried: &[Tried]) -> Result<Verdict> {
    let ids: Vec<i64> = tried.iter().filter(|run| !run.passed && run.left == work).map(|run| run.id).collect();
    let mut unknown = Wanted::new(tree, vec![]);
    let mut on_trunk = vec![];
    let ask = Askable::new(view, person);
    for check in needed(view, source, trunk, tree)? {
        if never_passed(view, &check)? {
            continue;
        }
        let here = said(view, &check, runs(view, &check, tree)?)?;
        if here.is_empty() {
            unknown.checks.push(check);
            continue;
        }
        let earlier: Vec<CheckRun> = view.all("WHERE id IN (SELECT value FROM json_each(?1)) AND tree <> ?2 AND name = ?3 AND run = ?4 ORDER BY passed DESC, id", (Json(&ids), tree, &check.name, &check.run))?;
        let base = if trunk == *EMPTY_TREE { vec![] } else { said(view, &check, runs(view, &check, trunk)?)? };
        let passes: Vec<&CheckRun> = here.iter().filter(|r| r.passed).collect();
        let Some(last) = passes.last() else {
            return failed(view, &ask, trunk, tree, check, &[earlier, here].concat(), &base);
        };
        let Some(measure) = &check.measure else {
            let says_enough = |run: &&CheckRun| Ok::<_, Error>(match before(view, source, &check, trunk, &run.computer)? {
                Before::Ran(_) => true,
                Before::AtMost(most) => run.ran >= most,
                Before::Unknown => false,
            });
            // Nobody could say whether it runs fewer tests than before.
            if trunk != *EMPTY_TREE && !passes.iter().map(says_enough).collect::<Result<Vec<_>>>()?.contains(&true) {
                on_trunk.push(ask.trunk(trunk, tree, &check, &last.computer));
            }
            continue;
        };
        // One that can be asked goes first, or it would be asked for ever for what nobody compares.
        let last = passes.iter().max_by_key(|run| (ask.0.contains(&run.computer), worst(measure, &of(&base, &run.computer)).is_some(), run.id)).unwrap_or(last);
        let (here, base) = (of(&here, &last.computer), of(&base, &last.computer));
        let good = |number: f64| if measure.more { number >= measure.goal } else { number <= measure.goal };
        let number = best(measure, &here);
        let Some(before) = worst(measure, &base) else {
            // If trunk can't be measured at all, anything is better.
            if !number.is_some_and(good) && trunk != *EMPTY_TREE && base.len() < 2 {
                on_trunk.push(ask.trunk(trunk, tree, &check, &last.computer));
            }
            continue;
        };
        let slack = before.abs() * NOISE;
        let limit = if measure.more { before - slack } else { before + slack };
        let fine = number.is_some_and(|n| good(n) || !good(before) && (if measure.more { n >= limit } else { n <= limit }));
        if !fine {
            // Both once more: maybe the computer was busy with something else.
            let mut doubts = vec![];
            if base.len() + earlier.len() < 2 {
                doubts.push(ask.trunk(trunk, tree, &check, &last.computer));
            }
            if here.len() + earlier.len() < 2 {
                doubts.push(ask.work(tree, &check, &last.computer));
            }
            return Ok(Verdict::Failed(Box::new(Failure { run: (*last).clone(), trunk_number: Some(before), red: false, doubts, check })));
        }
    }
    let jobs: Vec<Wanted> = [unknown].into_iter().chain(on_trunk).filter(|w| !w.checks.is_empty()).collect();
    Ok(if jobs.is_empty() { Verdict::Passed } else { Verdict::Open(jobs) })
}

/// No run of it has passed. `base` is what came out on trunk. Before anybody is blamed, trunk has to have passed on
/// the same computer: what one lacks, or what only breaks there, is trunk's to repair.
fn failed(view: &View, ask: &Askable, trunk: Hash, tree: Hash, check: Check, here: &[CheckRun], base: &[CheckRun]) -> Result<Verdict> {
    let sure = |runs: &[CheckRun]| runs.iter().map(|run| Ok(is_sure(view, &check, run)?.then(|| run.clone()))).filter_map(Result::transpose).collect::<Result<Vec<_>>>();
    let (known, base) = (sure(here)?, sure(base)?);
    let is_known = !known.is_empty();
    let counts = if is_known { &known } else { here };
    let run = counts.iter().rfind(|run| !fails_for_sure(&of(&base, &run.computer))).unwrap_or(&counts[counts.len() - 1]).clone();
    let on_trunk = of(&base, &run.computer);
    let red = is_known && fails_for_sure(&on_trunk);
    let mut doubts = vec![];
    for other in ask.0.iter().filter(|_| red) {
        // Where trunk fails, too, nothing can be said about this, but maybe somewhere else.
        if !counts.iter().any(|run| run.computer == *other) && can(view, &check, other)? != Some(false) {
            doubts.push(ask.work(tree, &check, other));
            return Ok(Verdict::Failed(Box::new(Failure { check, run, trunk_number: None, red: false, doubts })));
        }
    }
    if trunk != *EMPTY_TREE && !red && !(is_known && on_trunk.iter().any(|run| run.passed)) {
        doubts.push(ask.trunk(trunk, tree, &check, &run.computer));
    }
    if counts.len() < 2 && doubts.iter().all(|job| job.is_trunk) {
        doubts.push(ask.work(tree, &check, &run.computer));
    }
    Ok(Verdict::Failed(Box::new(Failure { check, run, trunk_number: None, red, doubts })))
}

/// How many tests a check runs on a computer without the work that is looked at.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Before {
    /// So many, if it passes and says how many.
    Ran(Option<i64>),
    /// Nobody has looked there, but it ran no more than this on any computer, or on that one earlier.
    AtMost(Option<i64>),
    Unknown,
}

fn before(view: &View, source: &dyn Source, check: &Check, trunk: Hash, computer: &str) -> Result<Before> {
    let all = runs(view, check, trunk)?;
    let most = |runs: &[CheckRun], on: Option<&str>| runs.iter().filter(|r| r.passed && on.is_none_or(|on| r.computer == on)).map(|r| r.ran).max();
    let then = |last: Hash| Ok::<_, Error>(most(&runs(view, check, last)?, Some(computer)).flatten());
    if all.iter().any(|r| r.computer == computer) {
        // If it fails there, what it runs elsewhere, or ran before, or nobody would see that what repairs it only turns tests off.
        if let Some(ran) = most(&all, Some(computer)).or_else(|| most(&all, None)) {
            return Ok(Before::Ran(ran));
        }
        return Ok(Before::Ran(last_passed(view, check, computer)?.map(then).transpose()?.flatten()));
    }
    let Some(last) = last_passed(view, check, computer)? else { return Ok(most(&all, None).map_or(Before::Unknown, Before::AtMost)) };
    let cares = looks_at(check);
    // What landed since was none of its business, so what it said still holds.
    if !diff_trees(source, last, trunk)?.iter().any(|d| cares(&d.path)) {
        return Ok(Before::Ran(then(last)?));
    }
    Ok(match most(&all, None) {
        Some(most) => Before::AtMost(most.max(then(last)?)),
        None => Before::Unknown,
    })
}

/// Whether this computer has any non-forgotten pass for this check at all.
const HAS_PASSED: &str = "SELECT 1 FROM check_runs INDEXED BY check_runs_computer
    WHERE name = ?1 AND run = ?2 AND computer = ?3 AND passed = 1 AND NOT forgotten LIMIT 1";

/// Fast path when a recent trunk passed: probes at most 200 changes via `check_runs_tree`.
const RECENT_PASSED: &str = "SELECT tree FROM changes c
    WHERE c.id > (SELECT max(id) FROM changes) - 200
      AND EXISTS (SELECT 1 FROM check_runs INDEXED BY check_runs_tree WHERE tree = c.tree AND name = ?1 AND run = ?2 AND computer = ?3 AND passed = 1 AND NOT forgotten)
    ORDER BY c.id DESC LIMIT 1";

/// Fallback when the last pass is older than 200 changes: walks passed runs on this computer and
/// picks each tree's newest trunk entry via `changes_tree` (O(R log C), never quadratic on reverts).
const FALLBACK_PASSED: &str = "SELECT r.tree, max((SELECT id FROM changes INDEXED BY changes_tree WHERE tree = r.tree ORDER BY id DESC LIMIT 1))
    FROM check_runs r INDEXED BY check_runs_computer
    WHERE r.name = ?1 AND r.run = ?2 AND r.computer = ?3 AND r.passed = 1 AND NOT r.forgotten";

/// The newest trunk that passed it on a computer.
fn last_passed(view: &View, check: &Check, computer: &str) -> Result<Option<Hash>> {
    let args = (&check.name, &check.run, computer);
    if view.value::<i64>(HAS_PASSED, args)?.is_none() {
        return Ok(None);
    }
    if let Some(tree) = view.value::<Hash>(RECENT_PASSED, args)? {
        return Ok(Some(tree));
    }
    let row: Option<(Option<Hash>, Option<i64>)> = view.row(FALLBACK_PASSED, args)?;
    Ok(row.and_then(|(tree, id)| id.and(tree)))
}

fn best(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::max } else { f64::min })
}

fn worst(measure: &Measure, runs: &[CheckRun]) -> Option<f64> {
    let numbers = runs.iter().filter(|r| r.passed).filter_map(|r| r.number);
    numbers.reduce(if measure.more { f64::min } else { f64::max })
}

/// What checks say about trunk itself that are new, or have never passed on a computer.
pub fn untested(view: &View, trunk: Hash) -> Result<Vec<Wanted>> {
    let mut wanted = vec![];
    if trunk == *EMPTY_TREE {
        return Ok(wanted);
    }
    // That is where somebody may run it whom nobody has asked. On others it runs when the work of their own people
    // needs it.
    let computers = view.project.memory.computers.who_may_run(Some(""));
    for check in &view.project.policy().checks {
        let here = runs(view, check, trunk)?;
        if let [run] = &here[..]
            && !run.passed
            && can(view, check, &run.computer)? == Some(true)
        {
            wanted.push(Wanted::new(trunk, vec![check.clone()]));
        }
        for (computer, _) in computers.iter().filter(|(_, is_well)| *is_well) {
            let (passed, failed) = record(view, check, Some(computer))?;
            if !passed && (failed < 2 || !here.iter().any(|run| run.computer == *computer)) {
                wanted.push(Wanted::trunk(trunk, vec![check.clone()], Some(computer.clone())));
            }
        }
        // Whoever it failed for says whether it is repaired.
        if let Some((_, true)) = repair(view, check)?
            && let Some(on) = repairs_on(view, check)?
            && let Some(owner) = view.project.memory.computers.person_of(&on)
            && !here.iter().any(|run| run.computer == on && run.passed)
            && !fails_for_sure(&of(&here, &on))
        {
            let authors = vec![Author { owner, computer: on.clone(), ..OWNER }];
            wanted.push(Wanted { authors, ..Wanted::trunk(trunk, vec![check.clone()], Some(on)) });
        }
    }
    Ok(wanted)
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

/// A check that trunk fails for sure, if only on one of the computers that have passed it before.
pub fn red(view: &View, trunk: Hash) -> Result<Option<(Check, CheckRun)>> {
    for check in &view.project.policy().checks {
        let mut here = runs(view, check, trunk)?;
        for at in (0..here.len()).rev() {
            if !is_sure(view, check, &here[at])? {
                here.remove(at);
            }
        }
        let everywhere = fails_for_sure(&here);
        if let Some(run) = here.iter().rfind(|run| everywhere || fails_for_sure(&of(&here, &run.computer)))
            && !never_passed(view, check)?
        {
            return Ok(Some((check.clone(), run.clone())));
        }
    }
    Ok(None)
}

/// Whether trunk passes it on a computer of this person, whatever it does for others.
pub fn passes_for(view: &View, check: &Check, trunk: Hash, person: &str) -> Result<bool> {
    let theirs = view.project.memory.computers.who_may_run(Some(person));
    Ok(runs(view, check, trunk)?.iter().any(|run| run.passed && theirs.iter().any(|(computer, _)| *computer == run.computer)))
}

/// What the checks found out about a snapshot, for the change that it becomes.
pub fn results(view: &View, source: &dyn Source, trunk: Hash, tree: Hash) -> Result<Reply> {
    let mut checks = vec![];
    let mut numbers = Reply::default();
    let mut computers = BTreeSet::new();
    for check in needed(view, source, trunk, tree)? {
        let runs = runs(view, &check, tree)?;
        let Some(run) = runs.iter().rfind(|r| r.passed).or(runs.last()) else { continue };
        checks.push(reply! { "name": &check.name, "seconds": run.ms as f64 / 1000.0, "failed": (!run.passed).then_some(true) });
        numbers.put(&check.name, check.measure.as_ref().and_then(|m| best(m, &runs)));
        computers.extend(view.value::<String>("SELECT name FROM computers WHERE id = ?1", (&run.computer,))?);
    }
    let computers: Vec<String> = computers.into_iter().collect();
    Ok(reply! { "checks": checks, "numbers": numbers, "checked_on": computers.join(", ") })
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
        // On the same computer, because on another system it may have others. Without that, as many as it may have been.
        let (mut both, mut at_most) = (None, None);
        let here = runs(view, &check, tree)?;
        for run in here.iter().rev().filter(|r| r.passed) {
            let ran = here.iter().filter(|r| r.passed && r.computer == run.computer).filter_map(|r| r.ran).max().unwrap_or(0);
            match before(view, source, &check, trunk, &run.computer)? {
                Before::Ran(Some(before)) if both.is_none() => both = Some((ran, before)),
                Before::AtMost(Some(before)) if at_most.is_none() && !not_landed.contains(&check) => at_most = Some((ran, before)),
                _ => {}
            }
        }
        let Some((here, before)) = both.or(at_most) else { continue };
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

// --- What came out ---

impl Project {
    /// What is wrong with a computer, for the person it belongs to. Nobody else can help.
    pub fn trouble(&self) -> Option<String> {
        self.is_damaged().then(|| "The data of this project are damaged. Its page has a button that goes back to the last good copy.".into()).or_else(|| self.no_checks(None)).or_else(|| self.not_mirrored()).or_else(|| self.failing(LONG))
    }

    /// The same, if nothing can land because of it, or nothing of `about`.
    pub fn no_checks(&self, about: Option<&str>) -> Option<String> {
        self.is_full().then(|| "The disk of the hub is full. Make room, 2 GB are enough, and work goes on by itself.".into()).or_else(|| self.memory.computers.trouble(about))
    }
}

/// Says also on which computer it was. What the hub knows already from the same job changes nothing: counted twice, one
/// failure would be a second try.
pub fn write_down(project: &Project, computer: &str, job: u64, check: &Check, work: &[SubmissionId], found: &Found) -> Result<()> {
    let ids: Vec<i64> = work.iter().map(|id| id.0).collect();
    let Found { tree, passed, .. } = *found;
    let output = short(&found.output, OUTPUT);
    project.write(|tx| {
        let is_new = tx.run(
            "INSERT INTO check_runs (tree, name, run, passed, number, output, ms, forgotten, at, ran, computer, job, work) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (job, name, run) WHERE job IS NOT NULL DO NOTHING",
            (tree, &check.name, &check.run, passed, found.number, &output, (found.seconds * 1000.0).max(0.0) as i64, now(), found.ran, computer, job as i64, Json(ids)),
        )? > 0;
        if !is_new {
            return Ok(());
        }
        tx.ring(Topic::Landing);
        let other: Option<String> = tx.value("SELECT output FROM check_runs WHERE tree = ?1 AND name = ?2 AND run = ?3 AND passed <> ?4 LIMIT 1", (tree, &check.name, &check.run, passed))?;
        match other {
            Some(other) => flaky(tx, check, if passed { &other } else { &output }),
            None => Ok(()),
        }
    })
}

/// A computer sends 40 lines at most. That is about as much as this.
const OUTPUT: usize = 16 << 10;

/// Tasks that the hub itself adds. It isn't anybody.
fn hub() -> Caller {
    Caller::default()
}

/// It fails by chance. Nobody is to blame, but somebody should repair it.
fn flaky(tx: &Tx, check: &Check, output: &str) -> Result<()> {
    let title = is_flaky(check);
    // If the team said that it doesn't matter, it doesn't come up again.
    if tx.value::<i64>("SELECT 1 FROM tasks WHERE made_by = '' AND title = ?1 AND state <> 'done'", (&title,))?.is_none() {
        let spec = format!("`{}` failed, and passed with the very same work in it. Nothing was held up by it, but everybody waits longer. This is how it failed:\n\n{output}", check.run);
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
    let name = |run: &CheckRun| tx.value::<String>("SELECT name FROM computers WHERE id = ?1", (&run.computer,));
    let passes = runs(tx, check, tx.head()?.tree)?.iter().filter(|run| run.passed).find_map(|run| name(run).transpose()).transpose()?;
    let only = name(run)?.zip(passes).map_or(String::new(), |(fails, passes)| format!(" on {fails}, and passes on {passes}"));
    let spec = format!("`{}` fails on trunk itself{only}. Work that has to pass it there waits until this lands, so it comes first.\n\n{}", check.run, run.output);
    let task = tasks::add_one(tx, &hub(), &format!("Trunk fails the check \"{}\"", check.name), &spec)?;
    for (key, value) in [(repairs(check), task.id.0.to_string()), (format!("{ON}{}", check.name), run.computer.clone())] {
        tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)", (key, value))?;
    }
    tasks::is_urgent(tx, task.id)
}

/// On which computer trunk failed a check, in the settings.
const ON: &str = "repairs on ";

fn repairs_on(view: &View, check: &Check) -> Result<Option<String>> {
    view.value("SELECT value FROM settings WHERE key = ?1", (format!("{ON}{}", check.name),))
}

/// The task to repair trunk, if it is still there although trunk passes. The computer where it failed has to say so, as
/// long as it is there.
pub fn is_repaired(view: &View, trunk: Hash) -> Result<Option<i64>> {
    for check in &view.project.policy().checks {
        let Some((task, true)) = repair(view, check)? else { continue };
        let on = repairs_on(view, check)?.filter(|on| view.project.memory.computers.is_there(on));
        if runs(view, check, trunk)?.iter().any(|r| r.passed && on.as_ref().is_none_or(|on| *on == r.computer)) {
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
    if let Some(trouble) = view.project.no_checks(Some(who)) {
        return Ok(Some(trouble));
    }
    let trunk = view.head()?.tree;
    let person: String = view.value("SELECT owner FROM agents WHERE name = ?1", (who,))?.unwrap_or_default();
    let red = red(view, trunk)?;
    for check in &view.project.policy().checks {
        let Some((task, true)) = repair(view, check)? else { continue };
        // Once somebody else has landed, it counts on until the computer where it failed says otherwise.
        let on = repairs_on(view, check)?.and_then(|on| view.project.memory.computers.person_of(&on));
        if on.as_ref() != Some(&person) && red.as_ref().is_none_or(|(red, _)| red.name != check.name) || passes_for(view, check, trunk, &person)? {
            continue;
        }
        let task = view.task(TaskId(task))?;
        let on_it = task.agent.as_deref().unwrap_or("nobody");
        return Ok((on_it != who).then(|| format!("Trunk fails the check \"{}\": {on_it} is on {}.", check.name, task.id)));
    }
    Ok(None)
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
    use crate::rows::{Change, ChangeKind};
    use knujia_core::objects::{Draft, Edits, FileRef, Kind};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn open_project() -> (tempfile::TempDir, Arc<Project>) {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        (dir, project)
    }

    fn tree_hash(id: i64) -> Hash {
        Hash::of(&id.to_le_bytes())
    }

    fn insert_change(tx: &Tx, id: i64, tree: Hash) {
        tx.run(
            "INSERT INTO changes (id, hash, tree, kind, agent, model, summary, why, ruled_out, people, detail, at)
             VALUES (?1, ?2, ?3, 'land', 'ann', '', '', '', '', '', '{}', ?1)",
            (id, tree_hash(id + 1_000_000), tree),
        )
        .unwrap();
    }

    fn insert_run(tx: &Tx, tree: Hash, check: &Check, computer: &str, passed: bool, forgotten: bool, ran: Option<i64>) {
        tx.run(
            "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, ran, computer, work)
             VALUES (?1, ?2, ?3, ?4, '', 1, ?5, 1, ?6, ?7, '[]')",
            (tree, &check.name, &check.run, passed, forgotten, ran, computer),
        )
        .unwrap();
    }

    /// Reference O(C × R) implementation of `last_passed` for equivalence testing.
    fn reference_last_passed(view: &View, check: &Check, computer: &str) -> Result<Option<Hash>> {
        let changes: Vec<(i64, Hash)> = view.rows("SELECT id, tree FROM changes ORDER BY id DESC", ())?;
        let passed: HashSet<Hash> = view
            .column(
                "SELECT tree FROM check_runs WHERE name = ?1 AND run = ?2 AND computer = ?3 AND passed AND NOT forgotten",
                (&check.name, &check.run, computer),
            )?
            .into_iter()
            .collect();
        Ok(changes.into_iter().find_map(|(_, tree)| passed.contains(&tree).then_some(tree)))
    }

    fn commit_file(project: &Project, base: Hash, path: &str, body: &[u8]) -> Hash {
        let data: Arc<[u8]> = body.to_vec().into();
        let hash = Hash::of(&data);
        project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                draft.new.blobs.insert(hash, data.clone());
                let tree = draft.apply(base, &Edits::from([(path.to_string(), Some(FileRef { kind: Kind::File, hash }))]))?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                tx.add_change(Change { summary: format!("edit {path}"), ..Change::new(ChangeKind::Land, tree) })?;
                Ok(tree)
            })
            .unwrap()
    }

    #[test]
    fn last_passed_handles_empty_short_window_boundary_reverts_and_forgotten() {
        let (_dir, project) = open_project();
        let check = Check::new("test", "cargo test");
        let other_name = Check::new("lint", "cargo test");
        let other_run = Check::new("test", "cargo nextest");

        // Empty changes table returns None.
        project.write(|tx| tx.run("DELETE FROM changes", ()).map(drop)).unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), None);

        // Fewer than 200 changes: unlanded, failed, forgotten, wrong check/run/computer are ignored.
        project
            .write(|tx| {
                for id in 1..=50 {
                    insert_change(tx, id, tree_hash(id));
                }
                insert_run(tx, tree_hash(999_999), &check, "c1", true, false, Some(10));
                insert_run(tx, tree_hash(45), &check, "c1", false, false, Some(10));
                insert_run(tx, tree_hash(46), &check, "c1", true, true, Some(10));
                insert_run(tx, tree_hash(47), &other_name, "c1", true, false, Some(10));
                insert_run(tx, tree_hash(48), &other_run, "c1", true, false, Some(10));
                insert_run(tx, tree_hash(49), &check, "c2", true, false, Some(10));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), None);

        // A pass inside < 200 changes is found, including when the same tree also has a forgotten pass.
        project
            .write(|tx| {
                insert_run(tx, tree_hash(20), &check, "c1", true, true, Some(5));
                insert_run(tx, tree_hash(20), &check, "c1", true, false, Some(5));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(20)));

        // Grow past 600 changes to exercise both sides of the 200-change recent window.
        project
            .write(|tx| {
                for id in 51..=600 {
                    insert_change(tx, id, tree_hash(id));
                }
                Ok(())
            })
            .unwrap();
        // 580 changes ago -> well outside the 200-change window.
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(20)));
        // Never-passed computer still returns None.
        assert_eq!(project.read(|v| last_passed(v, &check, "c3")).unwrap(), None);

        // Exact-tree revert outside the 200-change window: tree 10 passed earlier (smaller check_runs.id)
        // than tree 20, yet change 350 reverted to tree 10 -> change 350 is the newest passing trunk.
        project
            .write(|tx| {
                insert_run(tx, tree_hash(10), &check, "c1", true, false, Some(1));
                tx.run("UPDATE changes SET tree = ?1 WHERE id = 350", (tree_hash(10),)).unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(10)));

        // Right at the boundary (id = max - 200 = 400): outside id > 400, caught by fallback.
        project
            .write(|tx| {
                insert_run(tx, tree_hash(400), &check, "c1", true, false, Some(4));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(400)));

        // Just inside the boundary (id = 401): caught by recent window.
        project
            .write(|tx| {
                insert_run(tx, tree_hash(401), &check, "c1", true, false, Some(4));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(401)));

        // Exact-tree revert inside the recent window (change 599 reverts to tree 10):
        // must pick tree 10 over tree 401, even when change 600 has a forgotten pass.
        project
            .write(|tx| {
                tx.run("UPDATE changes SET tree = ?1 WHERE id = 599", (tree_hash(10),)).unwrap();
                insert_run(tx, tree_hash(600), &check, "c1", true, true, Some(9));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(10)));

        // Pass on HEAD itself (1 change ago / current trunk).
        project
            .write(|tx| {
                insert_run(tx, tree_hash(600), &check, "c1", true, false, Some(9));
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(600)));
    }

    #[test]
    fn checking_queries_use_expected_indexes_without_table_scans() {
        let (_dir, project) = open_project();
        let check = Check::new("test", "cargo test");
        let explain = |view: &View, sql: &str, params: (&str, &str, &str)| -> Vec<String> {
            let rows: Vec<(i64, i64, i64, String)> = view.rows(&format!("EXPLAIN QUERY PLAN {sql}"), params).unwrap();
            rows.into_iter().map(|(_, _, _, detail)| detail).collect()
        };
        project
            .read(|v| {
                let runs_sql = crate::project::select::<CheckRun>(RUNS);
                let runs_rows: Vec<(i64, i64, i64, String)> =
                    v.rows(&format!("EXPLAIN QUERY PLAN {runs_sql}"), (*EMPTY_TREE, &check.name, &check.run)).unwrap();
                let p0 = runs_rows.into_iter().map(|(_, _, _, detail)| detail).collect::<Vec<_>>().join(" | ");
                let p1 = explain(v, HAS_PASSED, (&check.name, &check.run, "c1")).join(" | ");
                let p2 = explain(v, RECENT_PASSED, (&check.name, &check.run, "c1")).join(" | ");
                let p3 = explain(v, FALLBACK_PASSED, (&check.name, &check.run, "c1")).join(" | ");
                assert!(p0.contains("USING INDEX check_runs_tree (tree=? AND name=?)"), "RUNS plan: {p0}");
                assert!(!p0.contains("SCAN ") && !p0.contains("TEMP B-TREE"), "RUNS must not scan or sort: {p0}");
                assert!(p1.contains("USING INDEX check_runs_computer (name=? AND run=? AND computer=? AND passed=?)"), "HAS_PASSED plan: {p1}");
                assert!(!p1.contains("SCAN "), "HAS_PASSED must not scan: {p1}");
                assert!(p2.contains("USING INTEGER PRIMARY KEY (rowid>?)"), "RECENT_PASSED outer plan: {p2}");
                assert!(p2.contains("USING INDEX check_runs_tree (tree=? AND name=?)"), "RECENT_PASSED inner plan: {p2}");
                assert!(!p2.contains("SCAN "), "RECENT_PASSED must not scan: {p2}");
                assert!(p3.contains("USING INDEX check_runs_computer (name=? AND run=? AND computer=? AND passed=?)"), "FALLBACK_PASSED outer plan: {p3}");
                assert!(p3.contains("USING COVERING INDEX changes_tree (tree=?)"), "FALLBACK_PASSED inner plan: {p3}");
                assert!(!p3.contains("SCAN ") && !p3.contains("TEMP B-TREE"), "FALLBACK_PASSED must not scan or sort: {p3}");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn fallback_passed_handles_nulls_orderings_and_repeated_reverts() {
        let (_dir, project) = open_project();
        let check = Check::new("test", "cargo test");
        let run_fallback = || {
            project
                .read(|v| {
                    let row: Option<(Option<Hash>, Option<i64>)> = v.row(FALLBACK_PASSED, (&check.name, &check.run, "c1"))?;
                    Ok(row.and_then(|(tree, id)| id.and(tree)))
                })
                .unwrap()
        };

        let cases: &[(&str, &[(i64, i64)], &[i64], Option<i64>)] = &[
            ("empty", &[], &[], None),
            ("all unlanded", &[(1, 1)], &[99, 100, 101], None),
            ("max first then smaller and null", &[(10, 1), (50, 2), (100, 3)], &[3, 2, 99, 1], Some(3)),
            ("null then smaller then max then null", &[(10, 1), (50, 2), (100, 3)], &[98, 1, 3, 2, 99], Some(3)),
            ("max last", &[(10, 1), (50, 2), (100, 3)], &[98, 1, 2, 3], Some(3)),
            ("revert makes older run win", &[(10, 1), (50, 2), (200, 1)], &[1, 2], Some(1)),
            ("duplicate runs on winning tree", &[(10, 1), (100, 3)], &[3, 98, 1, 3, 99], Some(3)),
        ];
        for &(label, changes_rows, run_trees, expected) in cases {
            project
                .write(|tx| {
                    tx.run("DELETE FROM check_runs", ())?;
                    tx.run("DELETE FROM changes", ())?;
                    for &(id, tree_id) in changes_rows {
                        insert_change(tx, id, tree_hash(tree_id));
                    }
                    for &tree_id in run_trees {
                        insert_run(tx, tree_hash(tree_id), &check, "c1", true, false, Some(1));
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(run_fallback(), expected.map(tree_hash), "case: {label}");
        }

        // Adversarial revert loop: 2,000 changes alternating between two trees and 2,000 passing runs
        // on tree 1 (plus a newer unlanded suffix of 250 changes so last_passed enters FALLBACK_PASSED).
        project
            .write(|tx| {
                tx.run("DELETE FROM check_runs", ())?;
                tx.run("DELETE FROM changes", ())?;
                for id in 1..=2_000_i64 {
                    insert_change(tx, id, tree_hash(if id % 2 == 0 { 1 } else { 2 }));
                }
                for id in 2_001..=2_250_i64 {
                    insert_change(tx, id, tree_hash(id));
                }
                for _ in 0..2_000 {
                    insert_run(tx, tree_hash(1), &check, "c1", true, false, Some(1));
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| last_passed(v, &check, "c1")).unwrap(), Some(tree_hash(1)));
        assert_eq!(run_fallback(), Some(tree_hash(1)));
    }

    #[test]
    fn last_passed_matches_reference_scan_on_random_histories() {
        let seed: u64 = 0x5eed_c0de_7777;
        let mut state = seed;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let (_dir, project) = open_project();
        let checks = [Check::new("a", "cmd1"), Check::new("a", "cmd2"), Check::new("b", "cmd1")];
        let computers = ["c1", "c2", "c3", "c4"];

        project
            .write(|tx| {
                tx.run("DELETE FROM changes", ()).unwrap();
                let mut trees = Vec::new();
                for id in 1..=350_i64 {
                    // 15% chance of an exact-tree revert to an earlier tree.
                    let tree = if !trees.is_empty() && next() % 20 < 3 {
                        trees[(next() as usize) % trees.len()]
                    } else {
                        tree_hash(id)
                    };
                    trees.push(tree);
                    insert_change(tx, id, tree);
                }
                for i in 0..800_i64 {
                    let tree = if next() % 10 == 0 {
                        // Unlanded submission tree.
                        tree_hash(100_000 + i)
                    } else {
                        trees[(next() as usize) % trees.len()]
                    };
                    let check = &checks[(next() as usize) % checks.len()];
                    let computer = computers[(next() as usize) % computers.len()];
                    let passed = next() % 5 == 0;
                    let forgotten = next() % 4 == 0;
                    insert_run(tx, tree, check, computer, passed, forgotten, Some(i % 50));
                }
                Ok(())
            })
            .unwrap();

        project
            .read(|v| {
                for check in &checks {
                    for computer in computers {
                        let actual = last_passed(v, check, computer)?;
                        let fallback: Option<(Option<Hash>, Option<i64>)> = v.row(FALLBACK_PASSED, (&check.name, &check.run, computer))?;
                        let fallback = fallback.and_then(|(tree, id)| id.and(tree));
                        let expected = reference_last_passed(v, check, computer)?;
                        assert_eq!(actual, expected, "last_passed mismatch for seed={seed:#x} check={check:?} computer={computer}");
                        assert_eq!(fallback, expected, "fallback mismatch for seed={seed:#x} check={check:?} computer={computer}");
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn before_preserves_every_branch_and_option_nesting() {
        let (_dir, project) = open_project();
        let mut check = Check::new("rust", "cargo test");
        check.paths = vec!["src".into()];

        let t0 = *EMPTY_TREE;
        let t1 = commit_file(&project, t0, "src/lib.rs", b"pub fn a() {}\n");
        let t2 = commit_file(&project, t1, "README.md", b"docs only\n");
        let t3 = commit_file(&project, t2, "src/lib.rs", b"pub fn a() { 1; }\n");

        // 1. Computer has not run on trunk, no prior pass, no other computer -> Unknown.
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Unknown);

        // 2. Computer has not run on trunk, no prior pass, other computer passed with None -> AtMost(None).
        project.write(|tx| { insert_run(tx, t3, &check, "c2", true, false, None); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::AtMost(None));

        // 3. Other computer passed with Some(30) -> AtMost(Some(30)).
        project.write(|tx| { insert_run(tx, t3, &check, "c2", true, false, Some(30)); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::AtMost(Some(30)));

        // 4. c1 passed on t1 with ran = Some(50).
        project.write(|tx| { insert_run(tx, t1, &check, "c1", true, false, Some(50)); Ok(()) }).unwrap();

        // 4a. On t2 (only README.md changed, outside check.paths), c1 hasn't run on t2:
        // diff_trees(t1, t2) doesn't touch src -> Before::Ran(Some(50)).
        assert_eq!(project.read(|v| before(v, v, &check, t2, "c1")).unwrap(), Before::Ran(Some(50)));

        // 4b. On t3 (src/lib.rs changed), c1 hasn't run on t3, c2 passed with Some(30):
        // max(Some(30), Some(50)) -> Before::AtMost(Some(50)).
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::AtMost(Some(50)));

        // 4c. On t3, if c2 passed with Some(80): max(Some(80), Some(50)) -> Before::AtMost(Some(80)).
        project.write(|tx| { insert_run(tx, t3, &check, "c2", true, false, Some(80)); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::AtMost(Some(80)));

        // 4d. On t3, if c2 passed with ran = None while c1 had ran = Some(50) on t1:
        // None.max(Some(50)) -> Before::AtMost(Some(50)).
        project
            .write(|tx| {
                tx.run("DELETE FROM check_runs WHERE tree = ?1", (t3,))?;
                insert_run(tx, t3, &check, "c2", true, false, None);
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::AtMost(Some(50)));

        // 4e. On t3, if NO other computer passed on t3 (delete c2 runs), c1 hasn't run on t3, src changed -> Unknown.
        project.write(|tx| tx.run("DELETE FROM check_runs WHERE tree = ?1", (t3,)).map(drop)).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Unknown);

        // 5. c1 FAILED on t3, no other computer passed on t3 -> falls back to `then` (Some(50)) -> Ran(Some(50)).
        // Also verify c3 (never passed before) failing on t3 falls back to Ran(None).
        project
            .write(|tx| {
                insert_run(tx, t3, &check, "c1", false, false, None);
                insert_run(tx, t3, &check, "c3", false, false, None);
                Ok(())
            })
            .unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Ran(Some(50)));
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c3")).unwrap(), Before::Ran(None));

        // 6. c1 FAILED on t3, c2 PASSED on t3 with ran = None -> subtle Option<Option<i64>>:
        // most(&all, Some("c1")) is None; most(&all, None) is Some(None); unwrap_or(then) is None (NOT Some(50))!
        project.write(|tx| { insert_run(tx, t3, &check, "c2", true, false, None); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Ran(None));

        // 7. c1 FAILED on t3, c2 PASSED on t3 with ran = Some(25) -> uses c2's Some(25), NOT then (50).
        project.write(|tx| { insert_run(tx, t3, &check, "c2", true, false, Some(25)); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Ran(Some(25)));

        // 8. c1 PASSED on t3 with ran = None, while c2 passed on t3 with Some(25) and c1 passed on t1 with Some(50):
        // subtle Option<Option<i64>>: most(&all, Some("c1")) is Some(None), so it MUST return Ran(None),
        // NOT Some(25) and NOT Some(50)!
        project.write(|tx| { insert_run(tx, t3, &check, "c1", true, false, None); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Ran(None));

        // 9. c1 PASSED on t3 with ran = Some(42) -> common path returns Ran(Some(42)).
        project.write(|tx| { insert_run(tx, t3, &check, "c1", true, false, Some(42)); Ok(()) }).unwrap();
        assert_eq!(project.read(|v| before(v, v, &check, t3, "c1")).unwrap(), Before::Ran(Some(42)));
    }

    fn median_us(mut f: impl FnMut()) -> f64 {
        let warmup = Instant::now();
        f();
        let reps = if warmup.elapsed() < Duration::from_millis(10) { 200 } else { 1 };
        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..reps {
                f();
            }
            samples.push(start.elapsed().as_secs_f64() * 1e6 / reps as f64);
        }
        samples.sort_by(f64::total_cmp);
        samples[2]
    }

    /// Reproducible `--release` benchmark on 50,000 changes and 5,000 passing `check_runs`:
    /// `cargo test -p knujia-hub --release --lib checking::tests::bench_last_passed_and_before -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_last_passed_and_before() {
        let (_dir, project) = open_project();
        let check = Check::new("tests", "cargo test");

        // Seed 50,000 changes (id 1..=50_000) and 5,000 passing check_runs on c1 (every 9th change up to 45,000).
        project
            .write(|tx| {
                tx.run("DELETE FROM changes", ()).unwrap();
                for id in 1..=50_000_i64 {
                    insert_change(tx, id, tree_hash(id));
                }
                for n in 1..=5_000_i64 {
                    insert_run(tx, tree_hash(n * 9), &check, "c1", true, false, Some(42));
                }
                Ok(())
            })
            .unwrap();

        let trunk = tree_hash(50_000);

        let ago_5000 = project
            .read(|v| {
                Ok(median_us(|| {
                    assert_eq!(last_passed(v, &check, "c1").unwrap(), Some(tree_hash(45_000)));
                }))
            })
            .unwrap();

        let new_computer = project
            .read(|v| {
                Ok(median_us(|| {
                    assert_eq!(last_passed(v, &check, "c2").unwrap(), None);
                }))
            })
            .unwrap();

        // Trunk failed on c1, last pass was 5,000 changes ago.
        project.write(|tx| { insert_run(tx, trunk, &check, "c1", false, false, None); Ok(()) }).unwrap();
        let before_failed_5000 = project
            .read(|v| {
                Ok(median_us(|| {
                    assert_eq!(before(v, v, &check, trunk, "c1").unwrap(), Before::Ran(Some(42)));
                }))
            })
            .unwrap();

        // Pass 10 changes ago (id = 49,990).
        project.write(|tx| { insert_run(tx, tree_hash(49_990), &check, "c1", true, false, Some(43)); Ok(()) }).unwrap();
        let ago_10 = project
            .read(|v| {
                Ok(median_us(|| {
                    assert_eq!(last_passed(v, &check, "c1").unwrap(), Some(tree_hash(49_990)));
                }))
            })
            .unwrap();

        // Common path: trunk already passed on c1.
        project.write(|tx| { insert_run(tx, trunk, &check, "c1", true, false, Some(44)); Ok(()) }).unwrap();
        let before_common = project
            .read(|v| {
                Ok(median_us(|| {
                    assert_eq!(before(v, v, &check, trunk, "c1").unwrap(), Before::Ran(Some(44)));
                }))
            })
            .unwrap();

        eprintln!("BENCH last_passed (5,000 changes ago):           {ago_5000:10.2} us");
        eprintln!("BENCH last_passed (10 changes ago):              {ago_10:10.2} us");
        eprintln!("BENCH last_passed (new computer c2, 0 passes):   {new_computer:10.2} us");
        eprintln!("BENCH before() common path (trunk passed on c1): {before_common:10.2} us");
        eprintln!("BENCH before() trunk failed on c1 (5k ago):      {before_failed_5000:10.2} us");
    }
}
