//! The line in a time of its own: what it decides is real, and only the checks aren't. So hours of a
//! busy team pass in a second, always the same way.
//!
//! cargo test --release -p knujia-hub --lib replay -- --ignored --nocapture

use super::*;
use knujia_core::computer::{Found, Here, Job, News};
use knujia_core::objects::{Edits, FileRef, Kind};
use knujia_core::policy::Measure;
use std::collections::BTreeMap;

/// Three hours of our own team, on 31 December 2026: when something was handed in, in seconds, and
/// for which work. What is handed in while the one before is still on its way stands on it.
const TEAM: [(u32, usize); 51] = [
    (0, 0), (900, 1), (961, 2), (1092, 3), (1203, 2), (1246, 1), (1414, 4), (1552, 5), (1625, 6), (2107, 7), (2300, 8), (2350, 9), (3250, 10),
    (3307, 11), (3397, 12), (4297, 13), (4455, 14), (4616, 9), (4660, 15), (4667, 16), (4872, 17), (5141, 17), (5152, 18), (5584, 18), (6042, 19),
    (6210, 9), (6716, 20), (7435, 21), (7551, 21), (7643, 21), (7658, 22), (7793, 23), (8079, 24), (8166, 22), (8261, 22), (8261, 25), (8567, 24),
    (8702, 26), (8790, 21), (9067, 27), (9335, 25), (9392, 25), (9662, 28), (9796, 26), (9933, 24), (9933, 24), (10164, 23), (10272, 28), (10372, 13),
    (10701, 29), (10759, 30),
];
/// How long the check took then, in seconds, if it was the only one. Two at once took 1.47 times as long.
const TOOK: [u32; 20] = [59, 64, 74, 83, 89, 104, 111, 118, 125, 133, 136, 144, 165, 179, 203, 220, 236, 255, 273, 287];
const BESIDE: f64 = 1.47;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % sides as u64) as usize
    }
}

#[derive(Default)]
struct Told {
    /// How long each one took to trunk, in seconds.
    waited: Vec<f64>,
    /// How long it took until somebody heard that something is wrong.
    given_back: Vec<f64>,
    /// How long checks were running, all together.
    load: f64,
    runs: usize,
    /// Whether somebody is asked to mend the check.
    flaky: bool,
}

impl Told {
    /// How long anybody waited at most, as runs of four minutes.
    fn longest(&self) -> f64 {
        self.waited.iter().chain(&self.given_back).copied().fold(0.0, f64::max) / RUN
    }
}

/// What a line has to deal with.
struct Day<'a> {
    arrivals: &'a [(u32, usize)],
    /// Which runs fail for no reason.
    by_chance: &'a dyn Fn(&mut Dice, usize) -> bool,
    /// Which work fails every time.
    bad: &'a dyn Fn(&mut Dice, usize) -> bool,
    /// And so many are fine alone, but not together with one that came shortly before.
    pairs: usize,
    places: usize,
    /// Whether what is wrong makes a number worse, instead of failing.
    measured: bool,
    /// How long each run takes, in seconds, on the computer of each person. They take turns in handing
    /// something in, and nobody runs the work of the others. Without it, runs take as long as ours did.
    took: &'a [f64],
    /// And how many times as long with work in it that is called like this, until that is on trunk.
    slow: (&'a str, f64),
    /// Whether everything fails on the computer of the second person.
    broken: bool,
}

/// Nobody comes, nothing is wrong, and two runs at once take four minutes each.
const CALM: Day = Day { arrivals: &[], by_chance: &|_, _| false, bad: &|_, _| false, pairs: 0, places: 2, measured: false, took: &[RUN], slow: ("", 1.0), broken: false };

/// Whether what is in there is right. The name of a file says what is wrong with it.
fn is_right(names: &BTreeSet<String>) -> bool {
    !names.iter().any(|name| name.starts_with("bad") || name.split_once(" against ").is_some_and(|(_, other)| names.contains(other)))
}

fn replay(seed: u64, day: &Day) -> Told {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open("test", &dir.path().join("test.db")).unwrap();
    let check = Check { measure: day.measured.then(|| Measure { unit: "ms".into(), goal: 0.0, more: false }), ..Check::new("test", "true") };
    project.set_policy(project.policy().with(serde_json::json!({ "checks": [&check] }).as_object().unwrap()).unwrap()).unwrap();
    let found = |tree: Hash, passed: bool| {
        let number = day.measured.then_some(if passed { 10.0 } else { 20.0 });
        Found { tree, name: check.name.clone(), run: check.run.clone(), passed: passed || day.measured, seconds: 1.0, output: String::new(), number, ran: None }
    };
    let with = |tx: &Tx, tree: Hash, name: &str| {
        let mut draft = Draft::new(&**tx);
        let hash = draft.put_blob(name.as_bytes());
        let tree = draft.apply(tree, &Edits::from([(name.to_string(), Some(FileRef { kind: Kind::File, hash }))]))?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        Ok::<_, knujia_core::Error>(tree)
    };
    let first = project.write(|tx| { let tree = with(tx, tx.head()?.tree, "first")?; tx.add_change(Change::new(ChangeKind::Land, tree)) }).unwrap();
    checking::write_down(&project, "0 1", 0, &check, &[], &found(first.tree, true)).unwrap();

    let names = |tree: Hash| project.read(|view| files(view, tree)).unwrap().into_keys().collect::<BTreeSet<_>>();
    let (mut dice, mut told, people) = (Dice(seed), Told::default(), day.took.len().max(1));
    let (mut time, mut head, mut ended) = (0.0, first, 0);
    let mut coming = day.arrivals.iter().enumerate().peekable();
    let mut works: HashMap<usize, WorkspaceId> = HashMap::new();
    let mut open: BTreeMap<SubmissionId, (f64, String)> = BTreeMap::new();
    // Who may be told that they are wrong although they aren't: whoever had bad luck twice, doesn't go
    // together with somebody else, or stands on something that went back.
    let (mut unlucky, mut excused): (HashMap<SubmissionId, usize>, BTreeSet<String>) = Default::default();
    let mut left: Vec<(usize, Job, f64)> = vec![];
    let mut there = BTreeSet::from(["first".to_string()]);
    loop {
        let asks = |person: usize| {
            let jobs = left.iter().filter(|(who, ..)| *who == person).map(|(_, job, _)| job.clone()).collect();
            let (here, this) = (Here { computer: "1".into(), system: "Mac".into(), places: day.places, jobs, ..Here::default() }, project.clone());
            project.memory.asks_for_work(&person.to_string(), here, Box::new(move || Ok(this.clone()))).unwrap()
        };
        let asking: Vec<_> = (0..people).map(asks).collect();
        project.share_out().unwrap();
        // Each one has landed on its own, and trunk is never anything that hasn't passed.
        for change in project.read(|view| view.all::<Change>("WHERE id > ?1 ORDER BY id", (head.id,))).unwrap() {
            let (since, name) = open.remove(&change.submission.unwrap()).unwrap();
            there.insert(name);
            assert!(is_right(&there), "seed {seed}: {there:?} landed");
            assert_eq!(names(change.tree), there, "seed {seed}");
            told.waited.push(time - since);
            head = change;
        }
        assert!(project.read(|view| Ok(checking::runs(view, &check, head.tree)?.iter().any(|run| run.passed))).unwrap(), "seed {seed}: {} was never tested", head.id);
        open.retain(|id, (since, name)| {
            let s = project.read(|view| view.submission(*id)).unwrap();
            if s.state != Landing::Open {
                told.given_back.push(time - *since);
                let is_first = excused.insert(s.workspace.to_string());
                assert!(!is_right(&BTreeSet::from([name.clone()])) || !is_first || excused.contains(name) || unlucky.get(id) > Some(&1), "seed {seed}: {name} went back");
                // What stood on something that went back was never tested.
                let tested = s.detail.get("tested").map(|tree| serde_json::from_value(tree.clone()).unwrap());
                assert!(tested.is_none_or(|tree| !project.read(|view| checking::runs(view, &check, tree)).unwrap().is_empty()), "seed {seed}: {name} went back, and nobody has tried it on this trunk");
            }
            s.state == Landing::Open
        });
        for (person, asking) in asking.iter().enumerate() {
            let work = asking.has_work(true).unwrap().unwrap();
            left.retain(|(_, job, _)| !work.stop.contains(&job.id));
            told.runs += work.begin.len();
            left.extend(work.begin.into_iter().map(|job| {
                let took = day.took.get(person).copied().unwrap_or_else(|| TOOK[dice.roll(TOOK.len())].into());
                let is_slow = names(job.tree).difference(&there).any(|name| name.starts_with(day.slow.0));
                (person, job, if is_slow { took * day.slow.1 } else { took })
            }));
        }

        let speed = if left.len() > 1 && day.took.is_empty() { 1.0 / BESIDE } else { 1.0 };
        let next = [left.iter().map(|(.., left)| *left).reduce(f64::min).map(|left| left / speed), coming.peek().map(|(_, (at, _))| f64::from(*at) - time)];
        let Some(next) = next.into_iter().flatten().reduce(f64::min) else { break };
        time += next;
        told.load += next * left.len() as f64;
        left.iter_mut().for_each(|(.., left)| *left -= next * speed);
        for (person, Job { id, tree, .. }, _) in left.extract_if(.., |(.., left)| *left < 1e-6).collect::<Vec<_>>() {
            ended += 1;
            let names = names(tree);
            let is_bad_luck = is_right(&names) && (day.by_chance)(&mut dice, ended);
            open.iter().filter(|(_, (_, name))| is_bad_luck && names.contains(name)).for_each(|(id, _)| *unlucky.entry(*id).or_default() += 1);
            let found = Some(found(tree, is_right(&names) && !is_bad_luck && !(day.broken && person == 1)));
            project.hears(&person.to_string(), &News { computer: "1".into(), job: id, found, trouble: None, is_over: true }).unwrap();
        }
        while let Some((i, (_, work))) = coming.next_if(|(_, (at, _))| f64::from(*at) <= time + 1e-6) {
            let kind = if (day.bad)(&mut dice, i) { "bad" } else { "good" };
            let mut name = format!("{kind}{i}");
            if i > 2 && dice.roll(100) < day.pairs {
                let other = format!("good{}", i - 1 - dice.roll(3));
                name = format!("{name} against {other}");
                excused.extend([name.clone(), other]);
            }
            let id = project.write(|tx| {
                let stands = works.get(work).map(|id| last(tx, *id)).transpose()?.flatten().is_some_and(|s| s.state == Landing::Open);
                let agent = format!("agent{work}");
                tx.run("INSERT OR IGNORE INTO agents (name, person, model, session, at, seen, owner) VALUES (?1, 0, '', ?1, 1, 1, ?2)", (&agent, (work % people).to_string()))?;
                let mut w = if stands { tx.workspace(works[work])? } else { work::blank(tx, &agent)? };
                w.tree = with(tx, w.tree, &name)?;
                if stands {
                    tx.run("UPDATE workspaces SET tree = ?2 WHERE id = ?1", (w.id, w.tree))?;
                } else {
                    work::open(tx, &mut w)?;
                }
                works.insert(*work, w.id);
                let words = Words { summary: name.clone(), why: "-".into(), ruled_out: String::new(), proof: vec![] };
                Ok(hand_in(tx, &w, "", words, true, Map::new())?.id)
            }).unwrap();
            open.insert(id, (time, name));
        }
    }
    assert!(open.is_empty() || day.broken, "seed {seed}: {open:?} never ended");
    told.flaky = project.read(|view| view.value::<i64>("SELECT 1 FROM tasks WHERE title LIKE '%is flaky'", ())).unwrap().is_some();
    told
}

/// So many, one every `from` to `to` seconds.
fn arrivals(dice: &mut Dice, many: usize, from: usize, to: usize, works: usize) -> Vec<(u32, usize)> {
    let mut at = 0;
    (0..many).map(|i| { at += from + dice.roll(to - from + 1); (at as u32, if works == 0 { i } else { dice.roll(works) }) }).collect()
}

/// Each run takes four minutes.
const RUN: f64 = 240.0;

#[test]
fn trunk_is_never_red_and_nobody_is_lost_or_blamed_for_nothing_whatever_fails() {
    for seed in 0..8 {
        let (arrivals, measured) = (arrivals(&mut Dice(seed), 14, 0, 200, 6), seed % 4 > 1);
        let told = replay(seed, &Day { arrivals: &arrivals, by_chance: &|dice, _| !measured && dice.roll(100) < 20, bad: &|dice, _| dice.roll(100) < 15, pairs: 10, places: 1 + seed as usize % 2, measured, took: &[], ..CALM });
        assert_eq!(told.waited.len() + told.given_back.len(), arrivals.len(), "seed {seed}");
    }
}

#[test]
fn one_that_fails_does_not_hold_up_the_others() {
    for (bad, measured) in (0..8).flat_map(|bad| [(bad, false), (bad, true)]) {
        let mut told = replay(0, &Day { arrivals: &[0, 1, 2, 3, 4, 5, 6, 7].map(|work| (0, work)), bad: &|_, i| i == bad, measured, ..CALM });
        told.waited.sort_by(f64::total_cmp);
        assert_eq!(told.waited.iter().map(|waited| waited / RUN).collect::<Vec<_>>(), [2.0, 2.0, 2.0, 2.0, 3.0, 3.0, 4.0], "{bad} is bad");
        assert!(told.given_back[0] <= 5.0 * RUN, "{bad} waited for {:?}", told.given_back);
    }
}

#[test]
fn what_arrives_later_does_not_starve_a_suspect() {
    // The first two fail together. Then there is always somebody against whom nothing speaks.
    let arrivals: Vec<(u32, usize)> = [(0, 0)].into_iter().chain((0..30).map(|i| (i * 200, 1 + i as usize))).collect();
    for measured in [false, true] {
        let longest = replay(0, &Day { arrivals: &arrivals, bad: &|_, i| i == 1, places: 1, measured, ..CALM }).longest();
        assert!(longest <= 8.0, "{longest} runs");
    }
}

#[test]
fn nobody_is_overtaken_for_ever_because_their_runs_take_longer() {
    let arrivals: Vec<(u32, usize)> = (0..30).map(|i| (i * 200, i as usize)).collect();
    for (first, is_bad) in [("good0", false), ("bad0", true)] {
        let longest = replay(0, &Day { arrivals: &arrivals, by_chance: &|_, ended| !is_bad && ended == 1, bad: &|_, i| is_bad && i == 0, slow: (first, 1.5), ..CALM }).longest();
        assert!(longest <= 4.0, "{longest} runs, {first}");
    }
}

#[test]
fn a_computer_that_fails_everything_holds_up_only_its_own_person() {
    let arrivals: Vec<(u32, usize)> = (0..20).map(|i| (i * 100, i as usize)).collect();
    let told = replay(0, &Day { arrivals: &arrivals, places: 1, took: &[RUN, RUN], broken: true, ..CALM });
    // And nobody is blamed for it.
    assert_eq!((told.waited.len(), told.given_back.len()), (10, 0));
    assert!(told.longest() <= 3.0, "{} runs", told.longest());
}

#[test]
fn whoever_has_a_slow_computer_is_not_overtaken_for_ever() {
    // That of the second person has never tried trunk either.
    let arrivals: Vec<(u32, usize)> = (0..40).map(|i| (i * 60, i as usize)).collect();
    let longest = replay(0, &Day { arrivals: &arrivals, bad: &|_, i| i == 9, places: 1, took: &[RUN / 4.0, RUN], ..CALM }).longest();
    assert!(longest <= 6.0, "{longest} runs");
}

#[test]
fn a_run_that_fails_by_chance_costs_nobody_more_than_one_more() {
    // All at once, and one after the other.
    for arrivals in [[(0, 0), (0, 1), (0, 2)], [(0, 0), (1, 1), (2, 2)]] {
        let told = replay(0, &Day { arrivals: &arrivals, by_chance: &|_, ended| ended == 1, ..CALM });
        assert_eq!(told.waited.len(), 3);
        assert!(told.longest() <= 3.0, "{:?} for {arrivals:?}", told.waited);
        // The same snapshot has passed since, so it was the check.
        assert!(told.flaky);
    }
}

/// Plays it with many seeds at once, and says how long it took.
fn measure(what: &str, seeds: u64, day: impl Fn(u64) -> Told + Sync) {
    let one = &|first| (first..seeds).step_by(6).map(&day).collect::<Vec<_>>();
    let all: Vec<Told> = std::thread::scope(|threads| (0..6).map(|first| threads.spawn(move || one(first))).collect::<Vec<_>>().into_iter().flat_map(|t| t.join().unwrap()).collect());
    let of = |times: fn(&Told) -> &Vec<f64>| {
        let mut sorted: Vec<f64> = all.iter().flat_map(|told| times(told).clone()).collect();
        sorted.sort_by(f64::total_cmp);
        let mean = |times: &[f64]| times.iter().sum::<f64>() / times.len().max(1) as f64 / 60.0;
        let worst: Vec<f64> = all.iter().map(|told| times(told).iter().copied().fold(0.0, f64::max)).collect();
        let at = |share: usize| sorted.get(sorted.len() * share / 100).copied().unwrap_or_default() / 60.0;
        format!("{:.1} on average, median {:.1}, one in ten over {:.1}, the longest {:.1}", mean(&sorted), at(50), at(90), mean(&worst))
    };
    let per_day = |number: fn(&Told) -> f64| all.iter().map(number).sum::<f64>() / all.len() as f64;
    println!("{what}. Minutes to trunk: {}. Until it came back: {}. {:.0} runs, {:.0} minutes of them.", of(|told| &told.waited), of(|told| &told.given_back), per_day(|told| told.runs as f64), per_day(|told| told.load / 60.0));
}

#[test]
#[ignore = "It measures, and says how long landings of our own team would have taken."]
fn three_hours_of_our_own_team() {
    for (what, chance) in [("As it was", 14), ("No chance failures", 0)] {
        measure(what, 40, |seed| replay(seed, &Day { arrivals: &TEAM, by_chance: &|dice, _| dice.roll(100) < chance, bad: &|dice, _| dice.roll(100) < 3, took: &[], ..CALM }));
    }
}

#[test]
#[ignore = "It measures: something comes every one to three minutes for three hours, each run takes about four, and some of it is bad."]
fn what_is_bad_among_it_costs() {
    let (same, ours): (&[f64], &[f64]) = (&[RUN], &[]);
    // At once, how many of a hundred are bad, and fail by chance, by a number, how long runs take, and with something
    // bad in them.
    for (places, bad, chance, measured, took, slow) in [
        (2, 10, 9, false, ours, 1.0), (2, 15, 2, false, ours, 1.0), (2, 15, 2, false, ours, 4.0), (2, 33, 2, false, same, 1.0), (2, 33, 0, true, same, 1.0), (2, 15, 2, false, same, 1.0),
        (1, 33, 2, false, same, 1.0), (4, 33, 2, false, same, 1.0), (2, 1, 2, false, same, 1.0), (2, 60, 2, false, same, 1.0), (2, 0, 0, false, same, 1.0), (2, 15, 2, false, &[RUN, RUN], 1.0), (2, 15, 2, false, &[RUN / 2.0, RUN * 2.0], 1.0),
    ] {
        let what = format!("{places} at once, {bad} % bad{}, {chance} % by chance, runs of {took:?} s{}", if measured { ", by a number" } else { "" }, if slow > 1.0 { ", bad ones hang" } else { "" });
        measure(&what, 12, |seed| {
            let arrivals = arrivals(&mut Dice(seed), 90, 60, 180, 0);
            replay(seed, &Day { arrivals: &arrivals, by_chance: &|dice, _| dice.roll(100) < chance, bad: &|dice, _| dice.roll(100) < bad, pairs: if bad > 1 { 3 } else { 0 }, places, measured, took, slow: ("bad", slow), ..CALM })
        });
    }
}
