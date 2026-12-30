//! An agent's side: its directory, the connection to the hub, and what lies on this computer.

mod connection;
mod desk;
mod keeper;
pub mod local;
mod slips;

use connection::Connection;
use desk::{Desk, Pace};
use knujia_core::commands::{self, Mark};
use knujia_core::paths::check_path;
use knujia_core::reply::Reply;
use knujia_core::wire::Read;
use knujia_core::{Result, err, fail};
use local::Config;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub use keeper::Keeper;

/// Who is calling, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Who {
    pub name: Option<String>,
    pub model: Option<String>,
    /// The program the agent runs in, such as "claude".
    pub client: Option<String>,
    /// What that program calls the conversation. A resumed conversation is the same agent, and
    /// "abc/helper" is a helper of whoever has the conversation "abc".
    pub session: Option<String>,
}

/// A reply, and the id under which the hub knows whether the agent got it.
#[derive(Debug, Default)]
pub struct Answer {
    pub reply: Reply,
    pub id: String,
}

/// One agent, or the person, in one project. Can be used by many threads at once.
pub struct Client {
    project_dir: PathBuf,
    config: Config,
    who: Who,
    /// Empty until an agent that is new has joined.
    me: OnceLock<Me>,
}

struct Me {
    agent: Option<String>,
    dir: PathBuf,
    desk: Desk,
}

impl Client {
    /// Finds the project that a directory belongs to, and who is calling: by name, by conversation,
    /// or because the directory is an agent's. An agent that is new joins with its first call, and
    /// whoever gives neither name nor conversation is the person.
    pub fn find(dir: &Path, who: Who) -> Result<Client> {
        let Some((found, config)) = local::find(dir)? else {
            return Err(err!("no_project", "{} is not part of a Knujia project.", dir.display()).next("knujia init makes it one."));
        };
        let above = config.agent.as_ref().and_then(|_| found.ancestors().nth(3)).filter(|above| found.parent() == Some(&agents_dir(above)));
        let main = above.and_then(|above| Some((above.to_path_buf(), Config::read(above).ok()??)));
        // On another computer, an agent's directory may stand alone.
        let (project_dir, main) = main.unwrap_or_else(|| (found.clone(), config.clone()));
        let client = Client { project_dir, config: main, who, me: OnceLock::new() };

        let known = match (&client.who.name, &client.who.session) {
            (Some(name), _) => Some(name.clone()),
            (None, Some(session)) => local::session_agent(&client.project_dir, session)?,
            (None, None) => None,
        };
        let is_helper = client.who.session.as_ref().is_some_and(|session| session.contains('/'));
        let me = match known {
            Some(name) => {
                check_name(&name)?;
                let dir = agents_dir(&client.project_dir).join(&name);
                Config::read(&dir)?.map(|config| Me::agent(dir, config)).transpose()?
            }
            None if is_helper => None,
            None if config.agent.is_some() => Some(Me::agent(found, config)?),
            None if client.who.session.is_none() => {
                let token = person_token(&client.config.hub)?;
                Some(Me::new(None, client.project_dir.clone(), &client.config, &token)?)
            }
            None => None,
        };
        if let Some(me) = me {
            _ = client.me.set(me);
        }
        Ok(client)
    }

    /// `None` for the person, and for somebody who hasn't joined yet.
    pub fn agent(&self) -> Option<&str> {
        self.me.get()?.agent.as_deref()
    }

    /// Where the caller works: an agent's own directory, or the person's folder.
    pub fn dir(&self) -> &Path {
        self.me.get().map_or(&self.project_dir, |me| &me.dir)
    }

    /// The person's folder.
    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    /// The whole round trip of a command: edits to the hub, the command, and the directory to where
    /// it should be then.
    pub fn call(&self, command: &str, args: Value) -> Result<Answer> {
        let desk = &self.me()?.desk;
        let wait = Duration::from_secs(args.get("wait_s").and_then(Value::as_u64).unwrap_or_default().min(3600));
        if !commands::find(command)?.is(Mark::Desk) {
            return desk.ask(command, args, wait);
        }
        if wait.is_zero() {
            return desk.trip(command, args, Pace::Patient);
        }
        // Nobody else could use the directory while this waits, so it waits without it.
        desk.trip("keep", json!({}), Pace::Patient)?;
        let mut answer = desk.ask(command, args, wait)?;
        match desk.trip("keep", json!({}), Pace::Patient) {
            Ok(after) => answer.reply = answer.reply.and(after.reply),
            Err(e) => answer.reply.put("directory", format!("It is not up to date yet, the next command tries again. {}", e.message)),
        }
        Ok(answer)
    }

    /// Asks for news in the middle of an agent's work, and saves on the way. Fails at once if the
    /// hub doesn't answer, because the agent waits.
    pub fn hook(&self, args: Value) -> Result<Answer> {
        match self.me.get() {
            Some(me) => me.desk.trip("keep", args, Pace::Quick),
            None => fail!("not_joined", "This agent hasn't joined yet."),
        }
    }

    /// The agent has this answer in front of it. News in others is given again.
    pub fn handed_over(&self, id: &str) {
        if let Some(me) = self.me.get() {
            me.desk.handed_over(id);
        }
    }

    /// The agent has seen these files. The hub hears of it with the next command.
    pub fn has_read(&self, read: &[Read]) {
        if let Some(me) = self.me.get() {
            me.desk.has_read(read);
        }
    }

    fn me(&self) -> Result<&Me> {
        if let Some(me) = self.me.get() {
            return Ok(me);
        }
        // The first calls of a conversation may come at the same time, from several processes.
        let agents = agents_dir(&self.project_dir);
        std::fs::create_dir_all(&agents)?;
        let lock = File::create(agents.join(".join"))?;
        lock.lock()?;
        if let Some(me) = self.me.get() {
            return Ok(me);
        }
        let me = self.join()?;
        drop(lock);
        Ok(self.me.get_or_init(|| me))
    }

    /// Lets a new agent in: a name, a token, and a directory.
    fn join(&self) -> Result<Me> {
        let Who { name, model, client, session } = &self.who;
        let agents = agents_dir(&self.project_dir);
        if let Some(session) = session
            && let Some(name) = local::session_agent(&self.project_dir, session)?
            && let Some(config) = Config::read(&agents.join(&name))?
        {
            return Me::agent(agents.join(name), config);
        }
        #[derive(Deserialize)]
        struct Joined {
            agent: String,
            token: String,
        }
        let Config { hub, project, .. } = &self.config;
        let mut args = json!({ "project": project });
        for (key, value) in [("name", name), ("model", model), ("client", client), ("session", session)] {
            if let Some(value) = value {
                args[key] = value.as_str().into();
            }
        }
        let link = Connection::new(hub, &person_token(hub)?)?;
        let Joined { agent, token } = serde_json::from_slice(&link.post("join", "", &serde_json::to_vec(&args)?, Duration::ZERO)?)?;
        check_name(&agent)?;
        let dir = agents.join(&agent);
        let config = Config { hub: hub.clone(), project: project.clone(), agent: Some(agent.clone()), token: Some(token) };
        config.write(&dir)?;
        if let Some(session) = session {
            local::remember_session(&self.project_dir, session, &agent)?;
        }
        keeper::remember(&self.project_dir, hub)?;
        Me::agent(dir, config)
    }
}

impl Me {
    fn agent(dir: PathBuf, config: Config) -> Result<Me> {
        let token = config.token.clone().ok_or_else(|| err!("damaged", "{} has no token.", dir.join(".knujia/config.json").display()))?;
        Me::new(config.agent.clone(), dir, &config, &token)
    }

    fn new(agent: Option<String>, dir: PathBuf, config: &Config, token: &str) -> Result<Me> {
        let desk = Desk::new(&dir, &config.project, Connection::new(&config.hub, token)?)?;
        Ok(Me { agent, dir, desk })
    }
}

/// Where the directories of a project's agents are.
fn agents_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".knujia/agents")
}

/// A name becomes a directory, so it must be nothing but a name.
fn check_name(name: &str) -> Result<()> {
    if name.contains('/') || name.starts_with('.') {
        fail!("bad_name", "\"{name}\" can't be the name of an agent.");
    }
    check_path(name)
}

fn person_token(hub: &str) -> Result<String> {
    local::person_token(hub)?.ok_or_else(|| err!("no_access", "You have no access to {hub}.").status(401).next("Ask the person to run knujia login <hub> <token>. knujia token prints theirs, where they have access."))
}

/// A person's own connection to a hub, for what isn't about one project.
pub struct Person {
    hub: String,
    link: Connection,
}

impl Person {
    /// Starts the hub if it is one on this computer and isn't running.
    pub fn at(hub: &str) -> Result<Person> {
        if local::is_local(hub) {
            // The first time, this also makes the person's token.
            local::ensure(hub)?;
        }
        Ok(Person { hub: hub.into(), link: Connection::new(hub, &person_token(hub)?)? })
    }

    /// Makes a project and writes `.knujia/config.json` into the directory.
    pub fn create_project(&self, name: &str, dir: &Path) -> Result<()> {
        self.link.post("projects", "", &serde_json::to_vec(&json!({ "create": name }))?, Duration::ZERO)?;
        Config { hub: self.hub.clone(), project: name.into(), agent: None, token: None }.write(dir)?;
        keeper::remember(dir, &self.hub)
    }
}
