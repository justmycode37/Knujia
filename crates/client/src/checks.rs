//! The checks of the projects that have a folder on this computer run here, whatever hub they belong to.
//!
//! Whoever has a hub elsewhere chooses what it asks for, and could lie about whose work it is. So each command waits
//! for one yes of this computer's person, and nothing runs unless something was handed in or reviewed from here, or the
//! person was here.

use crate::connection::{Connection, QUIET, new_id};
use crate::gate::Gate;
use crate::guard::leaks;
use crate::keeper::SLEEPS;
use crate::known_token;
use crate::local::{self, Config};
use knujia_checks::{Hub, Origin, Runner, Slots};
use knujia_core::commands::PATIENCE;
use knujia_core::computer::{Here, Job, News, Work};
use knujia_core::time::now;
use knujia_core::objects::Edits;
use knujia_core::wire::{Blobs, unpack};
use knujia_core::{Hash, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// What is kept of earlier checks gets no older than this.
const DAY: Duration = Duration::from_secs(24 * 3600);
/// How long an answer may take, on top of what we want to wait.
const THINK: Duration = Duration::from_secs(15);

/// Nothing that was handed in waits for longer. Whoever still wants it hands it in again.
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);

/// What the gate of a project elsewhere has to do with its checks.
impl Gate {
    /// Something was handed in from here, or the person was here, so this computer may soon have to try something out.
    pub fn is_handed_in(&self) -> Result<()> {
        local::write_private(&self.beside("handed"), &now())
    }

    fn may_run(&self) -> HashSet<Hash> {
        local::read(&self.beside("checks")).ok().flatten().unwrap_or_default()
    }

    /// Those of these commands that have no yes, which counts word by word.
    pub fn strange_commands<'a>(&self, commands: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        let known = self.may_run();
        commands.into_iter().filter(|run| !known.contains(&Hash::of(run.as_bytes()))).collect()
    }

    /// From now on these may run here.
    pub fn let_run<'a>(&self, commands: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let new = self.strange_commands(commands).into_iter().map(|run| Hash::of(run.as_bytes()));
        local::write_private(&self.beside("checks"), &self.may_run().into_iter().chain(new).collect::<HashSet<_>>())
    }

    /// The commands that the hub has asked for and that have no yes yet.
    pub fn asks_for(&self) -> Vec<String> {
        let asked: Vec<String> = local::read(&self.beside("asked")).ok().flatten().unwrap_or_default();
        self.strange_commands(asked.iter().map(String::as_str)).into_iter().map(String::from).collect()
    }

    /// When something was last handed in, if that is not too long ago, and when the person has last said yes.
    fn news(&self) -> Option<Marks> {
        let changed = |path: &Path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
        let handed = changed(&self.beside("handed")).filter(|at| at.elapsed().is_ok_and(|time| time < WEEK))?;
        Some((handed, changed(&self.beside("checks"))))
    }
}

type Marks = (SystemTime, Option<SystemTime>);

/// What has changed here since a hub elsewhere was asked last. Otherwise nobody asks it: it may sleep.
#[derive(Default)]
struct Wake(Mutex<Option<Marks>>, Condvar);

impl Wake {
    fn now(&self) -> Option<Marks> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, news: Marks) {
        if self.now() != Some(news) {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(news);
            self.1.notify_all();
        }
    }

    fn wait(&self, since: Option<Marks>) {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.1.wait_timeout_while(state, SLEEPS, |now| *now == since));
    }
}

/// One for each project.
#[derive(Default)]
pub struct Checks(HashMap<(String, String), (Runner, Arc<Wake>)>);

impl Checks {
    /// Begins with projects that are new here, and ends with those whose folder is gone. One elsewhere is only there
    /// while something may wait that was handed in from here.
    pub fn follow(&mut self, home: &Path, folders: &[(PathBuf, Config)]) {
        let mut wanted = HashMap::new();
        for (_, config) in folders {
            let gate = if local::is_local(&config.hub) { None } else { Gate::new(&config.hub, &config.project).ok() };
            let news = gate.as_ref().and_then(Gate::news);
            if gate.is_some() == news.is_some() && (gate.is_some() || local::is_local(&config.hub)) {
                wanted.insert((config.hub.clone(), config.project.clone()), (config, gate, news));
            }
        }
        self.0.retain(|key, (runner, _)| wanted.contains_key(key) || { runner.end(); false });
        for (key, (config, gate, news)) in wanted {
            if !self.0.contains_key(&key) {
                let wake = Arc::<Wake>::default();
                // Whatever is in the way of this, such as a full disk, the next look tries again.
                let Ok(runner) = begin(home, config, gate, wake.clone()) else { continue };
                let this = runner.clone();
                std::thread::spawn(move || this.run());
                self.0.insert(key.clone(), (runner, wake));
            }
            if let Some(news) = news {
                self.0[&key].1.set(news);
            }
        }
    }
}

impl Drop for Checks {
    /// Checks are programs, and none may go on when this one is gone.
    fn drop(&mut self) {
        self.0.values().for_each(|(runner, _)| runner.end());
    }
}

fn begin(home: &Path, config: &Config, gate: Option<Gate>, wake: Arc<Wake>) -> Result<Runner> {
    // Two hubs can each have a project with the same name, and one far away could choose any.
    let name = if local::is_local(&config.hub) { config.project.replace('/', "@") } else { Hash::of(format!("{}\n{}", config.hub, config.project).as_bytes()).to_string()[..16].into() };
    let person = std::env::home_dir().unwrap_or_else(|| home.into());
    let slots = Slots::new(&home.join("hub/slots").join(name), at_once(), &person, &[home])?;
    slots.renew_after(DAY);
    let hub = Far { link: Mutex::new(connect(&config.hub)?), config: config.clone(), gate, wake };
    Ok(Runner::new(Box::new(hub), slots, &have_number(home)?))
}

/// How many checks of a project run at the same time. Most of them keep more than one core busy.
fn at_once() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get() / 4).clamp(1, 8)
}

/// By this number every hub knows this computer, if it has one yet.
pub fn number(home: &Path) -> Option<String> {
    let known = std::fs::read(home.join("computer")).ok()?;
    serde_json::from_slice(&known).ok().filter(|known: &String| crate::connection::is_id(known))
}

/// Only the keeper gives it one, so that there are never two.
pub fn have_number(home: &Path) -> Result<String> {
    if let Some(known) = number(home) {
        return Ok(known);
    }
    let new = new_id();
    local::write_private(&home.join("computer"), &new)?;
    Ok(new)
}

fn connect(hub: &str) -> Result<Arc<Connection>> {
    Ok(Arc::new(Connection::of_person(hub, &known_token(hub)?)?))
}

/// A project's hub, seen from here.
struct Far {
    link: Mutex<Arc<Connection>>,
    config: Config,
    /// Only for a hub elsewhere.
    gate: Option<Gate>,
    wake: Arc<Wake>,
}

impl Far {
    /// Asks once: whoever runs checks goes on asking anyway.
    fn ask(&self, what: &str, headers: &str, body: &Value, wait: Duration) -> Result<Vec<u8>> {
        let link = self.link.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let answer = link.once(&format!("p/{}/{what}", self.config.project), headers, &serde_json::to_vec(body)?, wait + THINK);
        // The person may have come in again, with another token.
        if answer.as_ref().is_err_and(|e| e.status == 401) {
            *self.link.lock().unwrap_or_else(PoisonError::into_inner) = connect(&self.config.hub)?;
        }
        answer
    }

    fn get<T: DeserializeOwned>(&self, what: &str, body: &Value) -> Result<(T, Blobs)> {
        unpack(&self.ask(what, "", body, THINK * 4)?)
    }
}

impl Origin for Far {
    fn between(&self, from: Hash, to: Hash) -> Result<(Edits, Blobs)> {
        #[derive(Deserialize)]
        struct Answer {
            files: Edits,
        }
        let (Answer { files }, blobs) = self.get("between", &json!({ "from": from, "to": to }))?;
        files.keys().try_for_each(|path| knujia_core::paths::check_path(path))?;
        Ok((files, blobs))
    }

    fn contents(&self, wanted: &[Hash]) -> Result<Blobs> {
        Ok(self.get::<Value>("fetch", &json!({ "blobs": next(wanted) }))?.1)
    }
}

/// So many of the files that somebody needs that an answer can have them all if they are small.
pub fn next(wanted: &[Hash]) -> Vec<Hash> {
    let mut seen = std::collections::HashSet::new();
    wanted.iter().copied().filter(|hash| seen.insert(*hash)).take(1000).collect()
}

impl Hub for Far {
    fn here(&self, here: &Here) -> Result<Work> {
        let Some(gate) = &self.gate else { return Ok(serde_json::from_slice(&self.ask("checks", "", &json!(here), PATIENCE)?)?) };
        let since = self.wake.now();
        let answer = self.ask("checks", QUIET, &json!(here), PATIENCE);
        // It isn't woken up for that, and each question costs it something.
        if answer.as_ref().is_err_and(|e| e.is("asleep") || (400..500).contains(&e.status)) {
            self.wake.wait(since);
        }
        let mut work: Work = serde_json::from_slice(&answer?)?;
        let runs = |job: &Job| job.checks.iter().map(|check| check.run.clone()).collect::<Vec<_>>();
        let all: Vec<String> = work.begin.iter().flat_map(runs).collect();
        let strange: HashSet<&str> = gate.strange_commands(all.iter().map(String::as_str)).into_iter().collect();
        // The rules may have changed since, and then nobody is asked for the old ones any more. An answer that only tells
        // news says nothing about that.
        let says_all = !work.begin.is_empty() || work.stop.is_empty() && work.landed.is_empty();
        let mut asked: Vec<&str> = strange.iter().copied().collect();
        asked.sort_unstable();
        if says_all && local::read::<Vec<String>>(&gate.beside("asked")).ok().flatten().unwrap_or_default() != asked {
            // Its agents tell the person.
            local::write_private(&gate.beside("asked"), &asked)?;
        }
        if !strange.is_empty() {
            work.begin.retain(|job| job.checks.iter().all(|check| !strange.contains(&*check.run)));
            // The hub gives it to another computer of the same person, as soon as this one is silent.
            if here.jobs.is_empty() && work.begin.is_empty() { self.wake.wait(since) } else { std::thread::sleep(Duration::from_secs(1)) }
        }
        Ok(work)
    }

    fn news(&self, news: &News) -> Result<()> {
        // Checks get no `.env`, but nobody knows where else a program looks.
        let news = serde_json::from_slice(&leaks(None)?.cover(&serde_json::to_vec(news)?))?;
        self.ask("news", "", &news, THINK).map(drop)
    }
}
