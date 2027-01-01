//! Who runs the checks of a project: the computers of the people who are in it. The hub only knows what
//! has to be found out, gives each computer its part, and believes what comes back.
//!
//! All of this is only in memory. A computer says what it is at with everything it asks, so a hub that
//! begins again knows it after a second, and an answer that got lost is given once more.

use crate::checking::{self, Standing};
use crate::open::Memory;
use crate::project::Project;
use crate::Topic;
use knujia_core::computer::{Here, Job, News, Trouble, Work};
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::policy::Check;
use knujia_core::reply::some;
use knujia_core::{Hash, Result, err, fail};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Whoever has put the files together that aren't on trunk.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Author {
    pub name: String,
    /// The person whose agent it is, or who it is.
    pub owner: String,
    /// Where it works, as computers are called here.
    pub computer: String,
}

/// Checks that have to run on a snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub tree: Hash,
    pub checks: Vec<Check>,
    /// The only computer that can say it, if it is about that computer.
    pub on: Option<String>,
    /// Whose work is in it that isn't on trunk: agents of one person. It runs on that person's computers, as one of
    /// their directories had all of it already. Of trunk: whose work needs to know.
    pub authors: Vec<Author>,
    /// The same as what was handed in, in the order in which it was put together.
    pub work: Vec<SubmissionId>,
    /// It is what is on trunk, so the owner's computers may run it for everybody.
    pub is_trunk: bool,
}

/// Whoever isn't one of the project's agents: what came by Git, and what is on trunk. Anybody in the project
/// could have put a program there, so it runs where the owner is, who has let them in.
pub const OWNER: Author = Author { name: String::new(), owner: String::new(), computer: String::new() };

impl Wanted {
    pub fn new(tree: Hash, checks: Vec<Check>) -> Wanted {
        Wanted { tree, checks, on: None, authors: vec![OWNER], is_trunk: false, work: vec![] }
    }

    pub fn trunk(tree: Hash, checks: Vec<Check>, on: Option<String>) -> Wanted {
        Wanted { on, is_trunk: true, ..Wanted::new(tree, checks) }
    }

    fn person(&self) -> &str {
        self.authors.first().map_or("", |author| &author.owner)
    }

    /// Whether this computer may run it, and can say it at all.
    fn is_for(&self, computer: &str, c: &Computer) -> bool {
        self.on.as_ref().is_none_or(|on| on == computer) && (c.may_run(self.person()) || self.is_trunk && c.is_owners)
    }
}

#[derive(Default)]
pub struct Computers(Mutex<State>);

#[derive(Default)]
struct State {
    there: BTreeMap<String, Computer>,
    runs: Vec<Run>,
    /// What nobody is going to find out soon.
    waits: Vec<Waits>,
    asked: u64,
    /// The newest change on trunk, if somebody has looked since the hub began.
    trunk: Option<ChangeId>,
}

struct Waits {
    since: Instant,
    check: Check,
    authors: Vec<Author>,
    /// It is only about what one computer can do, so that nobody has to wait for it later.
    is_idle: bool,
    why: Why,
}

enum Why {
    /// No computer is there that may run it.
    Nobody,
    /// Those that may run it, and trunk fails the check there.
    Fails(Vec<String>),
    /// Something is wrong with the one that could, or with all of them.
    Paused(String, Pause),
}

struct Computer {
    /// For people: "ben's Mac".
    name: String,
    person: String,
    /// The project is that person's.
    is_owners: bool,
    places: usize,
    /// Its open request, or when it had one last.
    asks: Result<u64, Instant>,
    pause: Option<Pause>,
}

/// The computer is in the way, so it gets nothing, and tries again after a while.
#[derive(Clone, Copy)]
struct Pause {
    why: Trouble,
    tries: u32,
    until: Instant,
}

struct Run {
    job: Job,
    work: Vec<SubmissionId>,
    computer: String,
    /// A computer said that it is at this, and nobody has seen yet whether that is wanted.
    is_new: bool,
}

/// How long a computer that no longer asks still counts as there. It asks again within milliseconds, or
/// it is closed.
const GRACE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 10 });
const FIRST_PAUSE: u64 = if cfg!(debug_assertions) { 50 } else { 5_000 };
/// What computers say is written down.
pub const FINDING: &str = "finding out";
/// More than this at once is no computer.
const MOST: usize = 64;
/// So many of one person are known. Whoever has more has made up numbers.
const OF_ONE: usize = 20;

/// How a computer that waits gets to the project. It doesn't have it in its hands, so nothing keeps a project open
/// that nobody uses.
pub type Opens = Box<dyn Fn() -> Result<Arc<Project>> + Send + Sync>;

/// A request of a computer, until it is answered or hung up.
pub struct Asking {
    memory: Arc<Memory>,
    open: Opens,
    here: Here,
    number: u64,
}

impl Drop for Asking {
    fn drop(&mut self) {
        let mut state = self.memory.computers.0.lock();
        if let Some(computer) = state.there.get_mut(&self.here.computer).filter(|c| c.asks == Ok(self.number)) {
            computer.asks = Err(Instant::now());
        }
    }
}

impl Asking {
    /// What the computer is told now. `None` if there is nothing new for it, and it can wait.
    pub fn has_work(&self, is_last: bool) -> Result<Option<Work>> {
        let here = &self.here;
        let known = self.memory.computers.0.lock().trunk;
        let (trunk, landed) = if known == Some(here.trunk) {
            (here.trunk, vec![])
        } else {
            // Whoever was away for longer than this has nothing left that is worth keeping.
            let new = "SELECT tree FROM changes WHERE id > ?1 ORDER BY id DESC LIMIT 1000";
            (self.open)()?.read(|view| Ok((view.head()?.id, view.column(new, (here.trunk,))?)))?
        };
        let mut state = self.memory.computers.0.lock();
        state.trunk = state.trunk.max(Some(trunk));
        if state.there.get(&here.computer).is_none_or(|c| c.asks != Ok(self.number)) {
            // It has asked again since, so nobody hears this one.
            return Ok(Some(Work { trunk: here.trunk, ..Work::default() }));
        }
        let own = || state.runs.iter().filter(|run| run.computer == here.computer).map(|run| &run.job);
        let begin: Vec<Job> = own().filter(|job| !here.jobs.iter().any(|known| known.id == job.id)).cloned().collect();
        let stop: Vec<u64> = here.jobs.iter().map(|job| job.id).filter(|id| !own().any(|job| job.id == *id)).collect();
        let is_new = trunk != here.trunk || !begin.is_empty() || !stop.is_empty();
        Ok((is_new || is_last).then_some(Work { begin, stop, trunk, landed }))
    }
}

impl Pause {
    fn says(&self, name: &str) -> Option<String> {
        match self.why {
            Trouble::Disk => Some(format!("The disk of {name} is full. Make room, 2 GB are enough, and work goes on by itself.")),
            // These often pass in a moment.
            _ if self.tries < 3 => None,
            Trouble::Memory => Some(format!("Too much is open on {name}. Close something, and work goes on by itself.")),
            Trouble::Other => Some(format!("{name} can't try out anything new at the moment. It keeps trying by itself.")),
        }
    }
}

impl Computer {
    fn is_there(&self) -> bool {
        self.asks.map_or_else(|gone| gone.elapsed() < GRACE, |_| true)
    }

    /// Whether it may run what the agents of this person have done. Without one it is the owner's.
    fn may_run(&self, person: &str) -> bool {
        if person.is_empty() { self.is_owners } else { person == self.person }
    }

    fn may_try(&self) -> bool {
        self.pause.is_none_or(|pause| pause.until <= Instant::now())
    }
}

impl State {
    /// Gives everything that is wanted to somebody, the most urgent first, and takes back what nobody
    /// needs any more. `standing` says what is known about checks and computers.
    fn share(&mut self, wanted: &[Wanted], standing: &Standing) {
        let State { there, runs, waits, .. } = self;
        runs.retain_mut(|run| {
            let Some(c) = there.get(&run.computer) else { return false };
            // Nobody can say that they are at the work of others, and then what comes out of it.
            let fits = |w: &&Wanted| w.tree == run.job.tree && w.is_for(&run.computer, c);
            let is_wanted = |check: &Check| wanted.iter().filter(fits).any(|w| w.checks.contains(check));
            if std::mem::take(&mut run.is_new) {
                run.job.checks.retain(is_wanted);
                run.work = wanted.iter().find(fits).map_or(vec![], |w| w.work.clone());
            }
            run.job.checks.iter().any(is_wanted)
        });
        let mut stuck = vec![];
        for w in wanted {
            let says = |name: &str, check: &Check| w.on.is_some() || standing.of(check, name) != Some(false);
            let may = there.iter().filter(|(name, c)| w.is_for(name, c));
            // Also if one of them is trying again right now: it is over when that has worked.
            let why = |check: &Check| {
                let able = may.clone().filter(|(name, _)| says(name, check));
                let paused = able.clone().map(|(_, c)| c.pause.map(|pause| (&c.name, pause))).collect::<Option<Vec<_>>>()?;
                match paused.into_iter().max_by_key(|(_, pause)| pause.tries) {
                    Some((name, pause)) => Some(Why::Paused(name.clone(), pause)),
                    None if w.on.is_some() => None,
                    None if may.clone().count() == 0 => Some(Why::Nobody),
                    None => Some(Why::Fails(may.clone().map(|(_, c)| c.name.clone()).collect())),
                }
            };
            if let Some((check, why)) = w.checks.iter().find_map(|check| Some((check, why(check)?))) {
                let since = waits.iter().find(|known| known.check == *check && known.authors == w.authors).map_or_else(Instant::now, |known| known.since);
                stuck.push(Waits { since, check: check.clone(), authors: w.authors.clone(), is_idle: w.on.is_some(), why });
            }
            let mut open: Vec<&Check> = w.checks.iter().filter(|check| !runs.iter().any(|run| run.job.tree == w.tree && run.job.checks.contains(check) && w.on.as_ref().is_none_or(|on| *on == run.computer))).collect();
            loop {
                let can = |name: &String| open.iter().copied().filter(|check| says(name, check)).cloned().collect::<Vec<_>>();
                let load = |name: &str| runs.iter().filter(|run| run.computer == name).count();
                let free = may.clone().filter(|(name, c)| !can(name).is_empty() && c.may_try() && load(name) < c.places && !runs.iter().any(|run| run.computer == **name && run.job.tree == w.tree));
                // Where its author is, as everything is warm there, then where it is known to pass.
                let best = free.max_by_key(|(name, c)| {
                    let can = can(name);
                    (w.authors.iter().any(|author| author.computer == **name), can.iter().filter(|check| standing.of(check, name) == Some(true)).count(), c.places - load(name))
                });
                let Some((name, _)) = best else { break };
                let job = Job { id: random(), tree: w.tree, checks: can(name) };
                open.retain(|check| !job.checks.contains(check));
                runs.push(Run { job, work: w.work.clone(), computer: name.clone(), is_new: false });
                if open.is_empty() {
                    break;
                }
            }
        }
        *waits = stuck;
        if wanted.is_empty() {
            // Nobody waits, so nothing is held up.
            there.values_mut().for_each(|c| c.pause = None);
        }
    }
}

fn random() -> u64 {
    getrandom::u64().expect("the system has random numbers") >> 12
}

impl Computers {
    /// Those that would get something now.
    pub fn there(&self) -> Vec<String> {
        self.0.lock().there.iter().filter(|(_, c)| c.is_there()).map(|(name, _)| name.clone()).collect()
    }

    pub fn is_there(&self, computer: &str) -> bool {
        self.0.lock().there.get(computer).is_some_and(Computer::is_there)
    }

    /// Whose computer it is, if it is there.
    pub fn person_of(&self, computer: &str) -> Option<String> {
        self.0.lock().there.get(computer).filter(|c| c.is_there()).map(|c| c.person.clone())
    }

    /// Those that may run the work of this person, or all, and whether nothing is wrong with them.
    pub fn who_may_run(&self, person: Option<&str>) -> Vec<(String, bool)> {
        self.0.lock().there.iter().filter(|(_, c)| c.is_there() && person.is_none_or(|person| c.may_run(person))).map(|(name, c)| (name.clone(), c.pause.is_none())).collect()
    }

    /// What runs with somebody's work in it, as something that goes on where it is.
    pub fn running(&self) -> Vec<Wanted> {
        let goes_on = |run: &Run| Wanted { on: Some(run.computer.clone()), work: run.work.clone(), ..Wanted::new(run.job.tree, run.job.checks.clone()) };
        self.0.lock().runs.iter().filter(|run| !run.work.is_empty()).map(goes_on).collect()
    }

    /// Whether something runs for this project, so that its hub must not go to sleep now. A computer that
    /// only waits for work is no reason to stay awake.
    pub fn is_busy(&self) -> bool {
        !self.0.lock().runs.is_empty()
    }

    /// Whether nothing happens before somebody does something: nothing runs, and no computer tries again by itself.
    pub fn is_idle(&self) -> bool {
        let state = self.0.lock();
        state.runs.is_empty() && state.there.values().all(|c| c.pause.is_none())
    }

    /// Shares out what has to be found out, and says when to look again, if nothing happens before.
    pub fn share(&self, trunk: ChangeId, wanted: &[Wanted], standing: &Standing) -> Duration {
        let mut state = self.0.lock();
        state.trunk = state.trunk.max(Some(trunk));
        state.there.retain(|_, c| c.is_there());
        state.share(wanted, standing);
        let next = state.there.values().filter_map(|c| {
            let gone = c.asks.err().map(|at| GRACE.saturating_sub(at.elapsed()));
            let tries = c.pause.map(|pause| pause.until.saturating_duration_since(Instant::now())).filter(|wait| !wait.is_zero() && !wanted.is_empty());
            gone.into_iter().chain(tries).min()
        });
        // Nobody rings when somebody closes their computer.
        next.min().unwrap_or(GRACE).min(if wanted.is_empty() { Duration::from_secs(60) } else { GRACE }) + Duration::from_millis(1)
    }

    /// Why nothing can be found out, if nobody but a person can change that. `about` is who wants to know,
    /// if it isn't everybody's matter.
    pub fn trouble(&self, about: Option<&str>) -> Option<String> {
        let state = self.0.lock();
        let concerns = |waits: &&Waits| about.is_none_or(|name| waits.authors.iter().any(|author| author.name == name || author.name.is_empty() && !waits.is_idle));
        let waiting = state.waits.iter().filter(concerns).find_map(|waits| {
            let (check, is_new) = (&waits.check.name, waits.since.elapsed() < GRACE);
            match &waits.why {
                Why::Nobody | Why::Fails(_) if is_new => None,
                Why::Nobody => {
                    let person = waits.authors.iter().map(|author| &*author.owner).find(|person| !person.is_empty()).unwrap_or("whoever owns the project");
                    Some(format!("The check \"{check}\" waits for a computer of {person}. It goes on by itself when one is there. If the hub isn't on that computer, its person has to say yes first to what the check runs: they type knujia in the project's folder."))
                }
                Why::Fails(computers) => Some(format!("On {} trunk fails the check \"{check}\", too, so it says nothing there about new work. Whoever works on that computer can find out what it lacks.", some(computers, 3))),
                Why::Paused(name, pause) => pause.says(name),
            }
        });
        // That holds up also what was handed in just now. As long as one of them works, the others are only their own
        // person's matter.
        waiting.or_else(|| {
            let all: Vec<_> = state.there.values().map(|c| Some((&c.name, c.pause?))).collect::<Option<_>>()?;
            let (name, pause) = all.into_iter().max_by_key(|(_, pause)| pause.tries)?;
            pause.says(name)
        })
    }
}

impl Memory {
    /// A computer asks what to do. `person` is whose it is. One that asks again needs nothing of the project.
    pub fn asks_for_work(self: &Arc<Self>, person: &str, mut here: Here, open: Opens) -> Result<Asking> {
        if here.computer.is_empty() || here.computer.len() > 40 || here.system.len() > 40 || here.jobs.len() > MOST {
            fail!("bad_input", "That is no computer.");
        }
        // Nobody speaks for the computer of somebody else.
        here.computer = format!("{person} {}", here.computer);
        // Others read this, so nobody chooses the words.
        let name = format!("{person}'s {}", Some(&*here.system).filter(|system| ["Mac", "Linux"].contains(system)).unwrap_or("computer"));
        let same = self.computers.0.lock().there.get(&here.computer).filter(|c| c.name == name).map(|c| c.is_owners);
        let is_owners = match same {
            Some(known) => known,
            None => {
                let project = open()?;
                project.knows(person, &here.computer, &name)?;
                // Whoever made the project is the first of its people.
                project.people()?.first().is_some_and(|owner| owner == person)
            }
        };
        let mut state = self.computers.0.lock();
        let State { there, runs, asked, .. } = &mut *state;
        *asked += 1;
        let number = *asked;
        let places = here.places.clamp(1, MOST);
        let before = there.get(&here.computer);
        let is_unknown = before.is_none();
        let pause = before.and_then(|c| c.pause);
        let is_new = before.is_none_or(|c| !c.is_there() || c.places != places);
        let mut others: Vec<_> = there.iter().filter(|(id, c)| c.person == person && **id != here.computer).map(|(id, c)| (c.asks.is_ok(), c.asks.unwrap_or(0), c.asks.err(), id.clone())).collect();
        if others.len() >= OF_ONE {
            others.sort_unstable();
            others[..=others.len() - OF_ONE].iter().for_each(|(.., oldest)| _ = there.remove(oldest));
        }
        if is_unknown {
            // What it is at, it goes on with, until somebody says that nobody needs it.
            runs.extend(here.jobs.iter().map(|job| Run { job: job.clone(), work: vec![], computer: here.computer.clone(), is_new: true }));
        }
        there.insert(here.computer.clone(), Computer { name, person: person.into(), is_owners, places, asks: Ok(number), pause });
        drop(state);
        let asking = Asking { memory: self.clone(), open, here, number };
        if is_new {
            // Something may have waited for it, and nobody looks after a project that is closed.
            (asking.open)()?;
            self.bell.ring([Topic::Landing]);
        }
        Ok(asking)
    }
}

impl Project {
    /// What people call a computer, for the changes that were checked on it.
    fn knows(&self, person: &str, computer: &str, name: &str) -> Result<()> {
        if self.read(|view| view.value::<String>("SELECT name FROM computers WHERE id = ?1", (computer,)))?.as_deref() != Some(name) {
            // Without it a change doesn't say where it was checked, and that is all.
            _ = self.write(|tx| {
                tx.run("INSERT OR REPLACE INTO computers (id, name) VALUES (?1, ?2)", (computer, name))?;
                let theirs = format!("{person} ");
                tx.run("DELETE FROM computers WHERE rowid IN (SELECT rowid FROM computers WHERE substr(id, 1, length(?1)) = ?1 ORDER BY rowid DESC LIMIT -1 OFFSET ?2)", (theirs, OF_ONE as i64))
            });
        }
        Ok(())
    }

    /// What a computer has found out. Only a person's computer is believed, so this is for nobody else.
    pub fn hears(&self, person: &str, news: &News) -> Result<()> {
        let computer = format!("{person} {}", news.computer);
        if let Some(found) = &news.found {
            let check = {
                let state = self.memory.computers.0.lock();
                let run = state.runs.iter().find(|run| run.job.id == news.job && run.computer == computer);
                if !state.there.contains_key(&computer) || run.is_some_and(|run| run.is_new) {
                    // This hub has just begun, and doesn't know yet what it wants.
                    return Err(err!("busy", "The hub has to know first what this computer is at.").status(503).next("Ask for work, then say it again."));
                }
                // Nobody is believed who wasn't asked, and that includes whoever was silent for too long.
                run.filter(|run| run.job.tree == found.tree).and_then(|run| Some((run.job.checks.iter().find(|check| check.name == found.name && check.run == found.run)?.clone(), run.work.clone())))
            };
            if let Some((check, work)) = check {
                // The computer says it again until it is written down.
                let written = checking::write_down(self, &computer, news.job, &check, &work, found);
                self.went(FINDING, &written);
                written?;
            }
        }
        let mut state = self.memory.computers.0.lock();
        if let Some(c) = state.there.get_mut(&computer) {
            c.pause = match (news.trouble, c.pause) {
                // Several checks met the same trouble at the same time.
                (Some(why), Some(now)) if now.why == why && now.until > Instant::now() => Some(now),
                (Some(why), before) => {
                    // Longer each time, but never much longer than a person who has just made room.
                    let tries = before.map_or(1, |pause| pause.tries + 1);
                    Some(Pause { why, tries, until: Instant::now() + Duration::from_millis(FIRST_PAUSE << tries.min(6)).min(Duration::from_secs(60)) })
                }
                (None, _) if news.found.is_some() => None,
                (None, before) => before,
            };
        }
        if news.is_over {
            state.runs.retain(|run| run.job.id != news.job || run.computer != computer);
            drop(state);
            self.memory.bell.ring([Topic::Landing]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Computers of these people, each called like its person.
    fn there(people: &[&str]) -> BTreeMap<String, Computer> {
        people.iter().map(|person| (person.to_string(), Computer { name: "a Mac".into(), person: person.to_string(), is_owners: *person == "ann", places: 4, asks: Ok(1), pause: None })).collect()
    }

    /// The agents of these people, who work on their computers.
    fn all(people: &[&str]) -> Vec<Author> {
        people.iter().map(|person| Author { name: format!("{person}'s"), owner: person.to_string(), computer: person.to_string() }).collect()
    }

    fn wanted(tree: u8, checks: &[&str]) -> Wanted {
        Wanted::new(Hash::of(&[tree]), checks.iter().map(|name| Check::new(name, "true")).collect())
    }

    /// Who runs what, in the order in which it began.
    fn runs(state: &State) -> Vec<(&str, u8, String)> {
        let tree = |hash: Hash| (0..10).find(|n| Hash::of(&[*n]) == hash).unwrap();
        state.runs.iter().map(|run| (&*run.computer, tree(run.job.tree), run.job.checks.iter().map(|check| &*check.name).collect::<Vec<_>>().join(" "))).collect()
    }

    #[test]
    fn the_most_urgent_begins_and_what_nobody_needs_ends() {
        let mut state = State { there: there(&["ann"]), ..State::default() };
        state.there.values_mut().for_each(|c| c.places = 2);
        let mut share = |wanted: &[Wanted]| {
            state.share(wanted, &Standing::default());
            runs(&state).into_iter().map(|(_, tree, _)| tree).collect::<Vec<_>>()
        };
        let one = |tree| wanted(tree, &["test"]);
        assert_eq!(share(&[one(1), one(2), one(3)]), [1, 2]);
        // What runs goes on, also if it is no longer the first.
        assert_eq!(share(&[one(3), one(2)]), [2, 3]);
        assert!(share(&[]).is_empty());
    }

    #[test]
    fn whoever_can_say_it_is_asked_and_then_the_computer_of_the_author() {
        let mut state = State { there: there(&["ann", "ben"]), ..State::default() };
        // Both are of one person.
        state.there.values_mut().for_each(|c| c.person = "ben".into());
        let by = |tree, author: &str, checks: &[&str]| Wanted { authors: vec![Author { owner: "ben".into(), ..all(&[author]).remove(0) }], ..wanted(tree, checks) };
        let standing = Standing::for_tests(&[("mac", "ann", true), ("mac", "ben", false), ("linux", "ann", false)]);
        state.share(&[by(1, "ann", &["any"]), by(2, "ben", &["any"]), by(3, "ben", &["mac"]), by(4, "ann", &["mac", "linux"])], &standing);
        assert_eq!(runs(&state), [("ann", 1, "any".into()), ("ben", 2, "any".into()), ("ann", 3, "mac".into()), ("ann", 4, "mac".into()), ("ben", 4, "linux".into())]);
        // One of them goes, and the other one takes over what it can.
        state.there.remove("ben");
        let left = [by(2, "ben", &["any"]), by(4, "ann", &["linux"])];
        state.share(&left, &standing);
        assert_eq!(runs(&state), [("ann", 2, "any".into())]);
        assert_eq!(state.waits[0].check.name, "linux");
    }

    #[test]
    fn of_the_computers_of_a_person_the_one_where_the_agent_works_goes_first() {
        let mut state = State { there: there(&["ann", "ben"]), ..State::default() };
        // Both are of one person, and the check is only known to pass on the other one.
        state.there.values_mut().for_each(|c| c.person = "ben".into());
        state.share(&[Wanted { authors: all(&["ben"]), ..wanted(1, &["any"]) }], &Standing::for_tests(&[("any", "ann", true)]));
        assert_eq!(runs(&state), [("ben", 1, "any".into())]);
    }

    #[test]
    fn nobody_runs_the_work_of_others() {
        let mut state = State { there: there(&["ann", "ben"]), ..State::default() };
        let by = |tree, author: &str| Wanted { authors: all(&[author]), ..wanted(tree, &["any"]) };
        state.share(&[by(1, "ann"), by(2, "ben"), by(3, "eva"), wanted(4, &["any"])], &Standing::default());
        // What came by Git, and what is on trunk, runs where the owner is.
        assert_eq!(runs(&state).into_iter().map(|(who, tree, _)| (who, tree)).collect::<Vec<_>>(), [("ann", 1), ("ben", 2), ("ann", 4)]);
        assert_eq!(state.waits[0].authors, all(&["eva"]));
    }
}
