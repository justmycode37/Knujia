//! The line in a time of its own: what it decides is real, and only the checks aren't. So hours of a
//! busy team pass in a second, always the same way.
//!
//! cargo test --release -p knujia-hub --lib replay -- --ignored --nocapture

use super::*;
use knujia_checks::{Ended, Outcome};
use knujia_core::objects::{Edits, FileRef, Kind};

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
    given_back: usize,
    /// How long checks were running, all together.
    load: f64,
    runs: usize,
}

/// `by_chance` says which runs fail for no reason. `bad` of a hundred submissions fail every time.
fn replay(seed: u64, arrivals: &[(u32, usize)], by_chance: &dyn Fn(&mut Dice, usize) -> bool, bad: usize, places: usize) -> Told {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open("test", &dir.path().join("test.db"), None).unwrap();
    let check = Check::new("test", "true");
    project.set_policy(project.policy().with(serde_json::json!({ "checks": [&check] }).as_object().unwrap()).unwrap()).unwrap();
    let ends = |tree: Hash, passed: bool| {
        let ended = if passed { Ended::Passed } else { Ended::Failed };
        checking::write_down(&project, tree, &check, &Outcome { ended, seconds: 1.0, detail: String::new(), output: String::new(), number: None, ran: None }).unwrap();
    };
    let with = |tx: &Tx, tree: Hash, name: &str| {
        let mut draft = Draft::new(&**tx);
        let hash = draft.put_blob(name.as_bytes());
        let tree = draft.apply(tree, &Edits::from([(name.to_string(), Some(FileRef { kind: Kind::File, hash }))]))?.tree;
        tx.put(&tx.pack(draft.new)?)?;
        Ok::<_, knujia_core::Error>(tree)
    };
    let first = project.write(|tx| { let tree = with(tx, tx.head()?.tree, "first")?; tx.add_change(Change::new(ChangeKind::Land, tree)) }).unwrap();
    ends(first.tree, true);

    let (mut dice, mut told, runs) = (Dice(seed), Told::default(), Runs::default());
    let (mut time, mut head, mut ended) = (0.0, first, 0);
    let mut coming = arrivals.iter().enumerate().peekable();
    let mut works: HashMap<usize, WorkspaceId> = HashMap::new();
    let mut open: HashMap<SubmissionId, (f64, String)> = HashMap::new();
    let mut left: HashMap<Hash, f64> = HashMap::new();
    let mut there = BTreeSet::from(["first".to_string()]);
    loop {
        // What is stopped makes room, and then the line looks again.
        loop {
            let jobs = advance(&project, &left.keys().copied().collect()).unwrap();
            for (job, _) in runs.choose(jobs, places) {
                left.insert(job.tree, TOOK[dice.roll(TOOK.len())].into());
                told.runs += 1;
            }
            let before = left.len();
            runs.0.lock().retain(|tree, run| !run.stop.stopped() || left.remove(tree).is_none());
            if left.len() == before {
                break;
            }
        }
        // Each one has landed on its own, and trunk is never anything that hasn't passed.
        for change in project.read(|view| view.all::<Change>("WHERE id > ?1 ORDER BY id", (head.id,))).unwrap() {
            let (since, name) = open.remove(&change.submission.unwrap()).unwrap();
            assert!(!name.starts_with("bad"), "seed {seed}: {name} landed");
            there.insert(name);
            assert_eq!(project.read(|view| files(view, change.tree)).unwrap().into_keys().collect::<BTreeSet<_>>(), there, "seed {seed}");
            told.waited.push(time - since);
            head = change;
        }
        assert!(project.read(|view| Ok(checking::runs(view, &check, head.tree)?.iter().any(|run| run.passed))).unwrap(), "seed {seed}: {} was never tested", head.id);
        open.retain(|id, _| {
            let on_its_way = project.read(|view| view.submission(*id)).unwrap().state == Landing::Open;
            told.given_back += usize::from(!on_its_way);
            on_its_way
        });

        let speed = if left.len() > 1 { 1.0 / BESIDE } else { 1.0 };
        let next = [left.values().copied().reduce(f64::min).map(|left| left / speed), coming.peek().map(|(_, (at, _))| f64::from(*at) - time)];
        let Some(next) = next.into_iter().flatten().reduce(f64::min) else { break };
        time += next;
        told.load += next * left.len() as f64;
        left.values_mut().for_each(|left| *left -= next * speed);
        let over: Vec<Hash> = left.iter().filter(|(_, left)| **left < 1e-6).map(|(tree, _)| *tree).collect();
        for tree in over {
            ended += 1;
            left.remove(&tree);
            runs.0.lock().remove(&tree);
            let fails = project.read(|view| files(view, tree)).unwrap().keys().any(|name| name.starts_with("bad")) || by_chance(&mut dice, ended);
            ends(tree, !fails);
        }
        while let Some((i, (_, work))) = coming.next_if(|(_, (at, _))| f64::from(*at) <= time + 1e-6) {
            let name = format!("{}{i}", if dice.roll(100) < bad { "bad" } else { "good" });
            let id = project.write(|tx| {
                let stands = works.get(work).map(|id| last(tx, *id)).transpose()?.flatten().is_some_and(|s| s.state == Landing::Open);
                let mut w = if stands { tx.workspace(works[work])? } else { work::blank(tx, &format!("agent{work}"))? };
                w.tree = with(tx, w.tree, &name)?;
                if stands {
                    tx.run("UPDATE workspaces SET tree = ?2 WHERE id = ?1", (w.id, w.tree))?;
                } else {
                    work::open(tx, &mut w)?;
                }
                works.insert(*work, w.id);
                let words = Words { summary: name.clone(), why: "-".into(), ruled_out: String::new(), people: String::new(), proof: vec![] };
                Ok(hand_in(tx, &w, "", words, true, Map::new())?.id)
            }).unwrap();
            open.insert(id, (time, name));
        }
    }
    assert!(open.is_empty(), "seed {seed}: {open:?} never ended");
    told
}

#[test]
fn trunk_is_never_red_and_each_step_lands_on_its_own_whatever_fails() {
    for seed in 0..8 {
        let mut dice = Dice(seed);
        let mut at = 0;
        let arrivals: Vec<(u32, usize)> = (0..14).map(|_| { at += dice.roll(200) as u32; (at, dice.roll(6)) }).collect();
        let told = replay(seed, &arrivals, &|dice, _| dice.roll(100) < 20, 15, 1 + seed as usize % 2);
        assert_eq!(told.waited.len() + told.given_back, arrivals.len(), "seed {seed}");
    }
}

#[test]
fn a_run_that_fails_by_chance_costs_nobody_more_than_one_more() {
    // All at once, and one after the other.
    for arrivals in [[(0, 0), (0, 1), (0, 2)], [(0, 0), (1, 1), (2, 2)]] {
        for seed in 0..6 {
            let told = replay(seed, &arrivals, &|_, ended| ended == 1, 0, 2);
            assert_eq!(told.waited.len(), 3);
            assert!(told.runs <= 4, "seed {seed}: {} runs for {arrivals:?}", told.runs);
        }
    }
}

#[test]
#[ignore = "It measures, and says how long landings of our own team would have taken."]
fn three_hours_of_our_own_team() {
    for (what, chance) in [("as it was", 14), ("no chance failures", 0)] {
        let all: Vec<Told> = (0..40).map(|seed| replay(seed, &TEAM, &|dice, _| dice.roll(100) < chance, 3, 2)).collect();
        let mut waited: Vec<f64> = all.iter().flat_map(|told| told.waited.clone()).collect();
        waited.sort_by(f64::total_cmp);
        let of = |share: usize| waited[waited.len() * share / 100];
        let mean = waited.iter().sum::<f64>() / waited.len() as f64;
        let load = all.iter().map(|told| told.load).sum::<f64>() / all.len() as f64 / 60.0;
        println!("{what}: from handing in to trunk {mean:.0} s on average, median {:.0}, one in ten over {:.0}. Checks ran {load:.0} minutes.", of(50), of(90));
    }
}
