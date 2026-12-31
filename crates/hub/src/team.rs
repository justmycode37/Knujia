//! Who belongs to the team, and who is here right now.

use crate::hub::Caller;
use crate::people::name_taken;
use crate::project::{Project, Tx};
use crate::rows::Agent;
use crate::{ mind, models, talk, work};
use knujia_core::ids::parse_ref;
use knujia_core::time::{Millis, now, zone};
use knujia_core::{Result, err};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Whoever has been silent for so long has gone, and others go on with what it was on.
pub const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// When each agent was last heard from. A clock that jumps, or a night with the lid closed, must
/// not make everybody look dead, so only the time counts in which the hub was awake. When it starts
/// again, its clock goes on from where somebody was last heard from.
pub struct Presence {
    started: Instant,
    /// What the clock showed then.
    start: Mutex<Duration>,
    /// Time that only a test says has passed.
    skipped: Mutex<Duration>,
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
        Presence { started: Instant::now(), start: Mutex::default(), skipped: Mutex::default(), heard: Mutex::default(), zones: Mutex::default(), ended: Mutex::default() }
    }
}

impl Presence {
    /// The time in which the hub was awake, as it goes on now.
    pub fn clock(&self) -> Duration {
        self.started.elapsed() + *self.start.lock() + *self.skipped.lock()
    }

    /// The hub has started again. Its agents couldn't call while it was gone, but who was silent
    /// before that still is.
    pub fn goes_on(&self, agents: Vec<Agent>) {
        let time = |heard: Millis| Duration::from_millis(heard.max(0) as u64);
        *self.start.lock() = agents.iter().map(|a| time(a.heard)).max().unwrap_or_default();
        self.heard.lock().extend(agents.into_iter().map(|Agent { name, owner, person, model, session, heard, .. }| {
            let at = time(heard);
            (name.clone(), Heard { who: Caller { name, owner, model, session, person }, at, written: true })
        }));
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

    /// When an agent was last heard from. Whoever is new gets some time to say something.
    fn last(&self, heard: &HashMap<String, Heard>, agent: &str) -> Duration {
        heard.get(agent).map_or_else(|| *self.start.lock(), |heard| heard.at)
    }
}

/// Somebody who wants in.
#[derive(Clone, Debug, Default)]
pub struct Newcomer {
    /// Whoever doesn't say one gets a name that tells what they are, such as "opus-2".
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
                (None, Some(name)) => good_name(name)?.into(),
                (None, None) => {
                    let stem = nickname(&new.model).or_else(|| nickname(&new.program)).unwrap_or_else(|| "agent".into());
                    let is_free = |name: &String| Ok::<_, knujia_core::Error>(tx.value::<i64>("SELECT 1 FROM agents WHERE lower(name) = ?1", (name,))?.is_none() && !self.is_person(name)?);
                    let mut name = stem.clone();
                    let mut n = 1;
                    while !is_free(&name)? {
                        n += 1;
                        name = format!("{stem}-{n}");
                    }
                    name
                }
            };
            let who = Caller { name, owner: new.owner.clone(), model, session: new.session.clone(), person: new.person };
            tx.meet(&who)?;
            if !new.program.is_empty() {
                tx.run("UPDATE agents SET program = ?1 WHERE name = ?2", (&new.program, &who.name))?;
            }
            tx.event("joined", &who.name, "", &who.model)?;
            Ok(who)
        };
        let who = self.write_then(work, |who| {
            let mut heard = self.presence.heard.lock();
            let at = self.presence.last(&heard, &who.name);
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
            self.presence.ended.lock().remove(&who.name);
        }
        let mut heard = self.presence.heard.lock();
        let mut who = who.clone();
        if let Some(Heard { who: known, .. }) = heard.get(&who.name) {
            for (new, old) in [(&mut who.model, &known.model), (&mut who.owner, &known.owner)] {
                if new.is_empty() {
                    new.clone_from(old);
                }
            }
        }
        match heard.get_mut(&who.name) {
            Some(known) if known.who == who => {
                if in_person {
                    (known.at, known.written) = (self.presence.clock(), false);
                }
            }
            // The first call since the hub started, or it has another model now.
            _ => {
                let at = if in_person { self.presence.clock() } else { self.presence.last(&heard, &who.name) };
                drop(heard);
                self.write_then(|tx| tx.meet(&who), |()| self.presence.heard.lock().insert(who.name.clone(), Heard { who: who.clone(), at, written: !in_person }))?;
                self.up_to_date.forget(&who.name);
            }
        }
        Ok(who)
    }

    /// For how long an agent has been silent.
    pub fn silence(&self, agent: &str) -> Duration {
        // It may have called while we waited for the lock.
        self.presence.clock().saturating_sub(self.presence.last(&self.presence.heard.lock(), agent))
    }

    /// The keeper of its directory has seen that an agent's program has ended.
    pub fn has_ended(&self, who: &Caller) {
        if !who.person {
            self.presence.ended.lock().entry(who.name.clone()).or_insert_with(|| self.presence.clock());
        }
    }

    /// Its program has ended, and it hasn't come back so far.
    pub fn seems_gone(&self, agent: &str) -> bool {
        self.presence.ended.lock().contains_key(agent)
    }

    pub fn is_here(&self, agent: &str) -> bool {
        let is_gone = self.presence.ended.lock().get(agent).is_some_and(|ended| self.presence.clock().saturating_sub(*ended) >= COMES_BACK);
        !is_gone && self.silence(agent) < PATIENCE
    }

    /// As if this much time had passed: no test waits for half an hour.
    pub fn let_pass(&self, time: Duration) {
        *self.presence.skipped.lock() += time;
    }

    /// What has to be looked after all the time. The server calls it every few seconds.
    pub fn tick(&self) -> Result<()> {
        let mut news = vec![];
        let clock = self.presence.clock();
        for (name, heard) in self.presence.heard.lock().iter().filter(|(_, heard)| !heard.written) {
            news.push((name.clone(), now() - clock.saturating_sub(heard.at).as_millis() as Millis, heard.at));
        }
        if !news.is_empty() {
            self.write(|tx| news.iter().try_for_each(|(name, seen, at)| tx.run("UPDATE agents SET seen = ?1, heard = ?2 WHERE name = ?3", (seen, at.as_millis() as Millis, name)).map(drop)))?;
            let mut heard = self.presence.heard.lock();
            // Whoever has called meanwhile is written down the next time.
            news.iter().for_each(|(name, _, at)| _ = heard.get_mut(name).filter(|heard| heard.at == *at).map(|heard| heard.written = true));
        }
        work::sweep(self)?;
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
            "INSERT INTO agents (name, person, model, session, at, seen, heard, owner) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)
             ON CONFLICT (name) DO UPDATE SET model = excluded.model, session = excluded.session, owner = excluded.owner",
            (&who.name, who.person, &who.model, &who.session, now(), self.project.presence.clock().as_millis() as Millis, &who.owner),
        )?;
        if joins && !who.person {
            talk::catch_up(self, &who.name)?;
        }
        models::note(self, who)
    }
}

/// These mean something else wherever a name can stand.
const NOT_NAMES: &[&str] = &["admin", "agents", "all", "chat", "everyone", "hub", "human", "knujia", "me", "nobody", "owner", "person", "root", "somebody", "system", "team", "trunk", "user", "you"];

pub(crate) fn good_name(name: &str) -> Result<&str> {
    let letters = name.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c));
    if !letters || !(1..=40).contains(&name.len()) || !name.as_bytes()[0].is_ascii_alphanumeric() || parse_ref(name).is_some() || NOT_NAMES.contains(&name.to_lowercase().as_str()) {
        return Err(err!("bad_name", "\"{}\" can't be a name.", knujia_core::reply::short(name, 40)).next("Use letters, digits and dashes, such as opus-2."));
    }
    Ok(name)
}

/// What people call a model: "claude-opus-5-6" is opus, "gpt-6.3-astra" is astra.
fn nickname(model: &str) -> Option<String> {
    let makers = ["anthropic", "claude", "google", "gemini", "openai", "gpt", "models"];
    let model = model.to_lowercase();
    let words = || model.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.starts_with(|c: char| c.is_ascii_alphabetic()) && !w[1..].bytes().all(|c| c.is_ascii_digit()));
    let word = words().find(|w| !makers.contains(w)).or_else(|| words().next_back())?;
    good_name(word).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::commands::Call;
    use serde_json::{Value, json};

    #[test]
    fn models_have_nicknames() {
        for (model, name) in [
            ("claude-opus-5-6", "opus"), ("anthropic/claude-haiku-5-5-20251001", "haiku"), ("gpt-6.3-astra", "astra"), ("gemini-4-neon", "neon"),
            ("gpt-6", "gpt"), ("gemini 4", "gemini"), ("deepseek-v3", "deepseek"), ("Qwen3-Coder", "qwen3"), ("claude", "claude"),
        ] {
            assert_eq!(nickname(model).as_deref(), Some(name), "{model}");
        }
        for model in ["", "5.6", "ünï", "all"] {
            assert_eq!(nickname(model), None, "{model}");
        }
    }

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
        project.has_ended(&ann);
        project.tick().unwrap();
        assert!(project.is_here("ann"), "she may come back");
        let wait = call(&bob, "start", json!({}));
        assert_eq!(wait["nothing"], "Nothing is ready yet.", "whoever goes home now is missed in a moment: {wait}");
        call(&ann, "show", json!({}));
        soon_after();
        assert!(project.is_here("ann"), "she has come back");
        assert_eq!(call(&bob, "start", json!({}))["nothing"], "Nothing is left for you.");
        project.has_ended(&ann);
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
