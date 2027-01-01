//! The runner and a hub that wants too much.

use super::*;
use knujia_checks::{Hub, Origin, Runner};
use knujia_core::computer::{Here, Job, News, Work};
use knujia_core::ids::ChangeId;
use knujia_core::objects::Edits;
use knujia_core::wire::Blobs;
use knujia_core::Result;
use std::sync::{Arc, Mutex};

/// A hub that wants these jobs until it hears that they are over.
#[derive(Clone)]
struct Pretend(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    store: MemoryStore,
    jobs: Vec<Job>,
    /// What the computer was at, each time it asked.
    at: Vec<Vec<u64>>,
    news: Vec<News>,
}

impl Origin for Pretend {
    fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)> {
        self.0.lock().unwrap().store.between(from, to)
    }

    fn contents(&self, wanted: &[Hash]) -> Result<Blobs> {
        self.0.lock().unwrap().store.contents(wanted)
    }
}

impl Hub for Pretend {
    fn here(&self, here: &Here) -> Result<Work> {
        std::thread::sleep(Duration::from_millis(2));
        let mut state = self.0.lock().unwrap();
        state.at.push(here.jobs.iter().map(|job| job.id).collect());
        let begin = state.jobs.iter().filter(|job| !here.jobs.iter().any(|known| known.id == job.id)).cloned().collect();
        Ok(Work { begin, trunk: ChangeId(1), landed: state.jobs.iter().map(|job| job.tree).collect(), ..Work::default() })
    }

    fn news(&self, news: &News) -> Result<()> {
        let mut state = self.0.lock().unwrap();
        if news.is_over {
            state.jobs.retain(|job| job.id != news.job);
        }
        state.news.push(news.clone());
        Ok(())
    }
}

impl Pretend {
    /// What it hears of these until they are over.
    fn hears(&self, jobs: Vec<Job>, over: usize) -> Vec<News> {
        self.0.lock().unwrap().jobs = jobs;
        wait_for("the jobs", || (self.0.lock().unwrap().news.iter().filter(|news| news.is_over).count() >= over).then_some(true));
        std::mem::take(&mut self.0.lock().unwrap().news)
    }
}

fn with_runner(count: usize, test: impl FnOnce(&Pretend, Hash)) {
    let mut world = World::new(count);
    let tree = world.tree(&[(".gitignore", "cache/\n"), ("a", "1")]);
    let hub = Pretend(Arc::new(Mutex::new(State { store: std::mem::take(&mut world.store), ..State::default() })));
    let runner = Runner::new(Box::new(hub.clone()), world.slots.clone(), "1");
    let this = runner.clone();
    let thread = std::thread::spawn(move || this.run());
    test(&hub, tree);
    runner.end();
    thread.join().unwrap();
}

/// It may be one that somebody has taken over.
#[test]
fn no_hub_makes_a_computer_do_more_than_it_has_room_for() {
    with_runner(2, |hub, tree| {
        let job = |id: u64, count: usize, run: &str| Job { id, tree, checks: vec![check(run); count] };
        // Some have no checks, and nobody would ever say that they are over.
        let mut jobs: Vec<Job> = (100..1000).map(|id| job(id, 0, "true")).collect();
        jobs.extend((0..12).map(|id| job(id, 1, "true")));
        hub.hears(jobs, 12);
        let at = std::mem::take(&mut hub.0.lock().unwrap().at);
        assert!(at.iter().all(|jobs| jobs.len() <= 2 && jobs.iter().all(|id| *id < 100)), "{at:?}");
    });
}
