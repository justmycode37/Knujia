//! Who belongs to the team, and who is here right now.

use crate::hub::Caller;
use crate::people::name_taken;
use crate::project::{Project, Tx};
use crate::rows::Agent;
use crate::{called, care, landing, mind, talk, work};
use knujia_core::ids::{SubmissionId, WorkspaceId, parse_ref};
use knujia_core::time::{Millis, now, zone};
use knujia_core::{Result, err};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Whoever has been silent for so long has gone, and others go on with what it was on.
pub const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// When each agent was last heard from. A clock that jumps, or a night with the lid closed, must
/// not make everybody look dead, so only the time counts in which the hub was awake. When it starts
/// again, its clock goes on from where somebody was last heard from.
pub struct Presence {
    started: Instant,
    /// What the clock showed then.
    start: OnceLock<Duration>,
    /// Time that only a test says has passed.
    pub(crate) skipped: Mutex<Duration>,
    heard: Mutex<HashMap<String, Heard>>,
    /// How far the clock of whoever has called is ahead of the one in Greenwich.
    zones: Mutex<HashMap<String, Millis>>,
    /// Since when an agent's program is known to have ended, on the same clock.
    ended: Mutex<HashMap<String, Duration>>,
}

/// A program that is asked again right after it has ended goes on with what it was doing.
const COMES_BACK: Duration = Duration::from_secs(10);

struct Heard {
    who: Caller,
    /// On the hub's clock.
    at: Duration,
    /// The database knows it too.
    written: bool,
}

impl Default for Presence {
    fn default() -> Presence {
        Presence { started: Instant::now(), start: OnceLock::new(), skipped: Mutex::default(), heard: Mutex::default(), zones: Mutex::default(), ended: Mutex::default() }
    }
}

impl Presence {
    /// The time in which the hub was awake, as it goes on now.
    pub fn clock(&self) -> Duration {
        self.started.elapsed() + self.start() + *self.skipped.lock()
    }

    fn start(&self) -> Duration {
        self.start.get().copied().unwrap_or_default()
    }

    /// The hub has started again. Its agents couldn't call while it was gone, but who was silent
    /// before that still is. If only the project was closed, all but whose they are is known.
    pub fn goes_on(&self, agents: Vec<Agent>) {
        let time = |heard: Millis| Duration::from_millis(heard.max(0) as u64);
        _ = self.start.set(agents.iter().map(|a| time(a.heard)).max().unwrap_or_default());
        let mut all = self.heard.lock();
        for Agent { name, owner, person, model, computer, session, heard, .. } in agents {
            let known = all.entry(name.clone()).or_insert_with(|| Heard { who: Caller { name, model, computer: computer.clone(), session, person, owner: String::new() }, at: time(heard), written: true });
            (known.who.owner, known.who.computer) = (owner, computer);
        }
    }

    /// Where somebody is, by their clock. If nobody has said it, they are where the hub is.
    pub fn zone(&self, who: &str) -> Millis {
        self.zones.lock().get(who).copied().unwrap_or_else(|| zone(now()))
    }

    pub fn is_in(&self, who: &str, minutes: i64) {
        // From Baker Island to Kiritimati.
        if (-12 * 60..=14 * 60).contains(&minutes) {
            self.zones.lock().insert(who.into(), minutes * 60_000);
        }
    }

    /// The keeper of its directory has seen that an agent's program has ended. `false` if nobody knows that agent.
    pub fn has_ended(&self, who: &Caller) -> bool {
        let is_known = self.heard.lock().contains_key(&who.name);
        if is_known && !who.person {
            self.ended.lock().entry(who.name.clone()).or_insert_with(|| self.clock());
        }
        is_known
    }

    /// When the next of those who are here counts as gone, if nobody says anything more.
    pub fn next_leaves(&self) -> Option<Duration> {
        let (clock, ended) = (self.clock(), self.ended.lock().clone());
        let left = |heard: &Heard| PATIENCE.checked_sub(clock.saturating_sub(heard.at)).filter(|left| !left.is_zero());
        self.heard.lock().iter().filter(|(name, _)| !ended.contains_key(*name)).filter_map(|(_, heard)| left(heard)).min()
    }

    /// When an agent was last heard from. Whoever is new gets some time to say something.
    fn last(&self, heard: &HashMap<String, Heard>, agent: &str) -> Duration {
        heard.get(agent).map_or_else(|| self.start(), |heard| heard.at)
    }
}

/// Somebody who wants in.
#[derive(Clone, Debug, Default)]
pub struct Newcomer {
    /// Whoever doesn't say one gets a thing to eat.
    pub name: Option<String>,
    pub model: String,
    /// The program it runs in, such as "claude".
    pub program: String,
    pub session: String,
    /// Whose agent it is.
    pub owner: String,
    pub person: bool,
}

impl Project {
    /// Lets somebody in. Whoever comes back is who they were: by their name, or by the conversation
    /// they are in.
    pub fn join(&self, new: &Newcomer) -> Result<Caller> {
        let work = |tx: &Tx| {
            let known: Option<Agent> = match &new.name {
                Some(name) => tx.first("WHERE lower(name) = lower(?1)", (name,))?,
                None if new.session.is_empty() => None,
                None => tx.first("WHERE session = ?1 AND owner IN ('', ?2) ORDER BY id DESC LIMIT 1", (&new.session, &new.owner))?,
            };
            if let Some(agent) = &known
                && agent.person != new.person
            {
                return Err(err!("name_taken", "{} is {}.", agent.name, if agent.person { "a person" } else { "an agent" }).status(409).next("Choose another name."));
            }
            if let Some(agent) = known.as_ref().filter(|agent| !agent.owner.is_empty() && agent.owner != new.owner) {
                return Err(name_taken(&agent.name));
            }
            // Whoever doesn't say what it runs on may have said it before.
            let model = known.as_ref().filter(|_| new.model.is_empty()).map_or(&new.model, |agent| &agent.model).clone();
            // An agent keeps such a name only until its conversation is over.
            if let (Some(agent), false) = (&known, new.person)
                && agent.session != new.session
            {
                good_name(&agent.name)?;
            }
            let name = match (known, &new.name) {
                (Some(agent), _) => agent.name,
                (None, Some(name)) if !new.person && self.is_person(name)? => return Err(name_taken(name)),
                // Whoever has it keeps it.
                (None, Some(name)) if !new.person && name.eq_ignore_ascii_case("kiwi") => return Err(err!("name_taken", "Kiwi is who answers people on the home page.").status(409).next("Choose another name, such as Basil.")),
                (None, Some(name)) => good_name(name)?.into(),
                (None, None) => {
                    let others: i64 = tx.value("SELECT count(*) FROM agents WHERE NOT person", ())?.unwrap_or_default();
                    called::new_name(others as usize, |name| Ok(tx.value::<i64>("SELECT 1 FROM agents WHERE name = ?1 COLLATE NOCASE", (name,))?.is_none() && !self.is_person(name)?))?
                }
            };
            let who = Caller { name, owner: new.owner.clone(), model, session: new.session.clone(), person: new.person, ..Caller::default() };
            tx.meet(&who)?;
            if !new.program.is_empty() {
                tx.run("UPDATE agents SET program = ?1 WHERE name = ?2", (&new.program, &who.name))?;
            }
            tx.event("joined", &who.name, "", &who.model)?;
            Ok(who)
        };
        let who = self.write_then(work, |who| {
            let mut heard = self.memory.presence.heard.lock();
            let at = self.memory.presence.last(&heard, &who.name);
            heard.insert(who.name.clone(), Heard { who: who.clone(), at, written: true });
            who
        })?;
        self.up_to_date.forget(&who.name);
        Ok(who)
    }

    /// Somebody calls, or their keeper does, which goes on when they are long gone. A model that is
    /// named with a call counts from then on, and whoever names none still has the last one.
    pub fn meet(&self, who: &Caller, in_person: bool) -> Result<Caller> {
        if in_person {
            self.memory.presence.ended.lock().remove(&who.name);
        }
        let mut heard = self.memory.presence.heard.lock();
        let mut who = who.clone();
        if let Some(Heard { who: known, .. }) = heard.get(&who.name) {
            for (new, old) in [(&mut who.model, &known.model), (&mut who.owner, &known.owner), (&mut who.computer, &known.computer)] {
                if new.is_empty() {
                    new.clone_from(old);
                }
            }
        }
        match heard.get_mut(&who.name) {
            Some(known) if known.who == who => {
                if in_person {
                    (known.at, known.written) = (self.memory.presence.clock(), false);
                }
            }
            // The first call since the hub started, or it has another model now.
            _ => {
                let at = if in_person { self.memory.presence.clock() } else { self.memory.presence.last(&heard, &who.name) };
                drop(heard);
                self.write_then(|tx| tx.meet(&who), |()| self.memory.presence.heard.lock().insert(who.name.clone(), Heard { who: who.clone(), at, written: !in_person }))?;
                self.up_to_date.forget(&who.name);
            }
        }
        Ok(who)
    }

    /// For how long an agent has been silent.
    pub fn silence(&self, agent: &str) -> Duration {
        // It may have called while we waited for the lock.
        self.memory.presence.clock().saturating_sub(self.memory.presence.last(&self.memory.presence.heard.lock(), agent))
    }

    /// Somebody isn't in the project any more. What they have in line stays off trunk, and what they were
    /// on is for others.
    pub(crate) fn let_go(&self, person: &str) -> Result<()> {
        let theirs: Vec<Agent> = self.write(|tx| {
            let works: Vec<WorkspaceId> = tx.column("SELECT DISTINCT workspace FROM submissions WHERE state = 'open' AND agent IN (SELECT name FROM agents WHERE owner = ?1)", (person,))?;
            works.into_iter().try_for_each(|w| landing::withdraw(tx, w, SubmissionId(0)).map(drop))?;
            tx.all("WHERE owner = ?1", (person,))
        })?;
        theirs.into_iter().for_each(|Agent { name, person, .. }| _ = self.memory.presence.has_ended(&Caller { name, person, ..Caller::default() }));
        Ok(())
    }

    /// Its program has ended, and it hasn't come back so far.
    pub fn seems_gone(&self, agent: &str) -> bool {
        self.memory.presence.ended.lock().contains_key(agent)
    }

    pub fn is_here(&self, agent: &str) -> bool {
        let is_gone = self.memory.presence.ended.lock().get(agent).is_some_and(|ended| self.memory.presence.clock().saturating_sub(*ended) >= COMES_BACK);
        !is_gone && self.silence(agent) < PATIENCE
    }

    /// As if this much time had passed: no test waits for half an hour.
    pub fn let_pass(&self, time: Duration) {
        *self.memory.presence.skipped.lock() += time;
    }

    /// What has to be looked after all the time. The server calls it every few seconds.
    pub fn tick(&self) -> Result<()> {
        let mut news = vec![];
        let clock = self.memory.presence.clock();
        for (name, heard) in self.memory.presence.heard.lock().iter().filter(|(_, heard)| !heard.written) {
            news.push((name.clone(), now() - clock.saturating_sub(heard.at).as_millis() as Millis, heard.at));
        }
        if !news.is_empty() {
            self.write(|tx| news.iter().try_for_each(|(name, seen, at)| tx.run("UPDATE agents SET seen = ?1, heard = ?2 WHERE name = ?3", (seen, at.as_millis() as Millis, name)).map(drop)))?;
            let mut heard = self.memory.presence.heard.lock();
            // Whoever has called meanwhile is written down the next time.
            news.iter().for_each(|(name, _, at)| _ = heard.get_mut(name).filter(|heard| heard.at == *at).map(|heard| heard.written = true));
        }
        work::sweep(self)?;
        if self.is_for_others() {
            self.memory.bytes.store(care::weight(&self.dir, &self.file), Ordering::Relaxed);
        }
        self.index.catch_up(self, Duration::from_secs(2))
    }
}

impl crate::project::Tx<'_> {
    fn meet(&self, who: &Caller) -> Result<()> {
        let session: Option<String> = self.value("SELECT session FROM agents WHERE name = ?1", (&who.name,))?;
        let joins = session.as_ref() != Some(&who.session);
        if joins && session.is_some() {
            // Another conversation, so nothing of what it has read is in its head any more.
            mind::forget(self, &who.name)?;
        }
        self.run(
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner, computer) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7, ?8)
             ON CONFLICT (name) DO UPDATE SET model = excluded.model, session = excluded.session, owner = excluded.owner, computer = excluded.computer",
            (&who.name, who.person, &who.model, &who.session, now(), self.project.memory.presence.clock().as_millis() as Millis, &who.owner, &who.computer),
        )?;
        if joins && !who.person {
            talk::catch_up(self, &who.name)?;
        }
        Ok(())
    }
}

/// These mean something else wherever a name can stand.
const NOT_NAMES: &[&str] = &["admin", "agents", "all", "chat", "everyone", "hub", "human", "knujia", "me", "nobody", "owner", "person", "root", "somebody", "system", "team", "trunk", "user", "you"];

pub(crate) fn good_name(name: &str) -> Result<&str> {
    let letters = name.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c));
    if !letters || !(1..=40).contains(&name.len()) || !name.as_bytes()[0].is_ascii_alphanumeric() || parse_ref(name).is_some() || NOT_NAMES.contains(&name.to_lowercase().as_str()) {
        return Err(err!("bad_name", "\"{}\" can't be a name.", knujia_core::reply::short(name, 40)).next("Use letters, digits and dashes, such as Basil."));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::commands::Call;
    use serde_json::{Value, json};

    #[test]
    fn an_agent_whose_program_has_ended_is_gone_unless_it_comes_right_back() {
        let home = tempfile::tempdir().unwrap();
        let project = crate::Hub::open(home.path()).unwrap().create("p").unwrap();
        let call = |who: &Caller, command, args| Value::from(project.call(who, "", &Call::read(command, args).unwrap(), None, &Default::default()).unwrap().reply);
        let join = |name: &str| project.join(&Newcomer { name: Some(name.into()), ..Newcomer::default() }).unwrap();
        let (ann, bob) = (join("ann"), join("bob"));
        call(&ann, "start", json!({ "what": "One" }));
        let soon_after = || {
            project.let_pass(COMES_BACK);
            project.tick().unwrap();
        };
        project.memory.presence.has_ended(&ann);
        project.tick().unwrap();
        assert!(project.is_here("ann"), "she may come back");
        let wait = call(&bob, "start", json!({}));
        assert_eq!(wait["nothing"], "Nothing is ready yet.", "whoever goes home now is missed in a moment: {wait}");
        call(&ann, "show", json!({}));
        soon_after();
        assert!(project.is_here("ann"), "she has come back");
        assert_eq!(call(&bob, "start", json!({}))["nothing"], "Nothing is left for you.");
        project.memory.presence.has_ended(&ann);
        soon_after();
        assert!(!project.is_here("ann") && project.is_here("bob"));
        let next = call(&bob, "start", json!({}));
        assert!(next["task"].as_str().unwrap().contains("One"), "{next}");
    }

    #[test]
    fn names_that_mean_something_else_are_refused() {
        for name in ["", "T4", "all", "Person", "user", "Human", "Admin", "system", "you", "team", "agents", "a/b", "-a", "a b", &"a".repeat(41)] {
            assert!(good_name(name).unwrap_err().is("bad_name"), "{name}");
        }
        assert!(good_name("opus-2.b_c").is_ok());
    }
}
