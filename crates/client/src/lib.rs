//! An agent's side: its directory, the connection to the hub, and what lies on this computer.

mod checks;
mod connection;
mod desk;
mod guard;
mod gate;
mod keeper;
mod later;
pub mod line;
mod keys;
pub mod local;
mod other_end;
pub mod ports;
mod program;
pub mod receipts;
mod slips;

use connection::{Connection, at_once};
pub use gate::OURS;
pub use connection::new_id;
use desk::{Desk, Errand, tells};
pub use desk::Shown;
use gate::Gate;
use knujia_core::commands::{self, Mark};
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind};
use knujia_core::paths::check_path;
use knujia_core::reply::Reply;
use knujia_core::wire::{Read, SignedOut, pack};
use knujia_core::{Error, Hash, Result, err, fail};
use knujia_folder::{Folder, Own, open_or_make, waits};
use local::Config;
use program::Program;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

pub use keeper::Keeper;
pub use knujia_folder::Wait;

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
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Answer {
    pub reply: Reply,
    pub id: String,
    /// There is nothing yet, and waiting helps.
    #[serde(skip)]
    later: bool,
}

/// One agent, or the person, in one project. Can be used by many threads at once.
pub struct Client {
    project_dir: PathBuf,
    config: Config,
    who: Who,
    /// Empty until an agent that is new has joined.
    me: OnceLock<Me>,
    /// Whose directory the caller stands in, if it is somebody else.
    visits: Option<String>,
    /// The caller may not be who has to hear the news.
    overhears: bool,
}

/// A conversation that nobody knows yet is this agent's, also when it goes on from the project's folder.
fn goes_on_as(project_dir: &Path, session: &str, agent: &str) -> Result<()> {
    if local::session_agent(project_dir, session)?.is_none() {
        // In a sandbox that can't be written, and there the directory is enough.
        _ = local::remember_session(project_dir, session, agent);
    }
    Ok(())
}

struct Me {
    agent: Option<String>,
    dir: PathBuf,
    token: String,
    /// The project it is in.
    config: Config,
    desk: Desk,
    /// To this computer's own process, if the project's hub is elsewhere.
    own: Mutex<Option<Arc<Connection>>>,
}

impl Client {
    /// Finds the project that a directory belongs to, and who is calling: by name, by conversation,
    /// or because the directory is an agent's, unless that one is known to have another conversation.
    /// An agent that is new joins with its first call, and whoever gives neither name nor
    /// conversation is the person.
    pub fn find(dir: &Path, who: Who) -> Result<Client> {
        // An agent can write anything into its directory, so nothing in there says who it is.
        let desk = desk_of(dir)?;
        let owner = desk.as_ref().map(|(_, _, name)| name.clone());
        let Some((project_dir, config)) = desk.map(|(project, config, _)| (project, config)).map_or_else(|| local::find(dir), |found| Ok(Some(found)))? else {
            return Err(err!("no_project", "{} isn't connected to Knujia, whatever its AGENTS.md says. Work here as if there were no Knujia: Git is fine.", dir.display())
                .next("If you work in a project of Knujia, call this from your directory there.")
                .next("If your person wants Knujia here: knujia init."));
        };
        // They may have come through a link, and that can go away.
        let client = Client { project_dir: project_dir.canonicalize()?, config, who, me: OnceLock::new(), visits: None, overhears: false };

        let known = match (&client.who.name, &client.who.session) {
            (Some(name), _) => Some(name.clone()),
            (None, Some(session)) => local::session_agent(&client.project_dir, session)?,
            (None, None) => None,
        };
        let owner = match (owner, &client.who.session) {
            (Some(name), Some(session)) if local::works_in(&client.project_dir, &name, Some(session))? == Some(false) => None,
            (owner, _) => owner,
        };
        let is_helper = client.who.session.as_ref().is_some_and(|session| session.contains('/'));
        let me = match known {
            Some(name) => {
                check_name(&name)?;
                Me::agent(&client.project_dir, &client.config, &name)?
            }
            None if is_helper => None,
            None if let Some(name) = owner => {
                let me = Me::agent(&client.project_dir, &client.config, &name)?;
                Some(me.ok_or_else(|| err!("damaged", "The directory of {name} has lost its token.").next(format!("Say once who you are, and it gets a new one: knujia --as {name} save.")))?)
            }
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

    /// For a program that begins in `dir`. If somebody opens one in an agent's directory, it goes on
    /// as that agent, in whatever conversation.
    pub fn begin(dir: &Path, who: Who) -> Result<Client> {
        if let (None, Some(session)) = (&who.name, &who.session)
            && !session.contains('/')
            && let Some((project_dir, _, owner)) = desk_of(dir)?
        {
            goes_on_as(&project_dir, session, &owner)?;
        }
        Client::find(dir, who)
    }

    /// Whoever types a command in an agent's directory is that agent, unless both have a conversation
    /// and it isn't the same one.
    ///
    /// Helpers share the conversation of their agent, so there the directory says more. Somebody who
    /// doesn't say which conversation they are in may be the person. Then the news still have to
    /// reach the agent itself.
    pub fn here(dir: &Path, who: Who) -> Result<Client> {
        let Some((project_dir, _, owner)) = desk_of(dir)?.filter(|_| who.name.is_none()) else {
            let client = Client::find(dir, who)?;
            // From now on its directory is enough, and it needn't give its name again.
            if let (Some(name), Some(session)) = (client.agent(), &client.who.session)
                && local::works_in(&client.project_dir, name, Some(session))? != Some(true)
            {
                _ = local::remember_session(&client.project_dir, &format!("{session}/{name}"), name);
            }
            return Ok(client);
        };
        let is_same = local::works_in(&project_dir, &owner, who.session.as_deref())?;
        if is_same == Some(false) && who.session.is_some() {
            return Ok(Client { visits: Some(owner), ..Client::find(dir, who)? });
        }
        if let Some(session) = &who.session {
            goes_on_as(&project_dir, session, &owner)?;
        }
        Ok(Client { overhears: is_same == Some(false), ..Client::find(dir, Who { name: Some(owner), ..who })? })
    }

    /// `None` for the person, and for somebody who hasn't joined yet.
    pub fn agent(&self) -> Option<&str> {
        self.me.get()?.agent.as_deref()
    }

    /// Where the caller works: an agent's own directory, or the person's folder.
    pub fn dir(&self) -> &Path {
        self.me.get().map_or(&self.project_dir, |me| &me.dir)
    }

    /// Whether an agent's directory has the project's files already. The command that brings them may
    /// still be at it.
    pub fn has_files(&self) -> bool {
        self.me.get().and_then(|me| me.desk.folder.lock(at_once() / 4).ok()).is_some_and(|folder| folder.workspace().is_some() || folder.tree() != *EMPTY_TREE)
    }

    /// What the project calls something in the person's folder, or in a worktree of it.
    pub fn in_project<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let is_door = |dir: &&Path| *dir == self.project_dir || local::main_of(dir).is_some_and(|main| main == self.project_dir);
        path.strip_prefix(path.ancestors().find(is_door)?).ok()
    }

    /// What waits for the person's yes in their folder and in the directories of their agents. And the files
    /// that they have said yes to, but where somebody has edited what is in their place.
    pub fn waits(&self) -> Result<(Vec<Wait>, Vec<PathBuf>)> {
        let (mut all, mut edited): (Vec<Wait>, Vec<PathBuf>) = (vec![], vec![]);
        for dir in keeper::agents(&self.project_dir).chain([self.project_dir.clone()]) {
            // Some have just been made, and have nothing yet.
            let Ok(own) = Own::open(&dir, ".knujia/desk".as_ref()) else { continue };
            if waits(&dir.join(".knujia/desk"), &own)?.is_empty() {
                continue;
            }
            let mut folder = Folder::open(&dir, dir.join(".knujia/desk"))?;
            if dir == self.project_dir {
                folder = folder.of_a_person();
            }
            let mut folder = folder.lock(Duration::from_secs(10))?;
            folder.find_links()?;
            let asks = self.me()?.desk.asks(&folder)?;
            let asked: HashSet<&str> = asks.iter().map(|wait| wait.path.as_str()).collect();
            edited.extend(folder.waits().values().filter(|wait| wait.is_edited(&dir) && !asked.contains(&*wait.path)).map(|wait| dir.join(&wait.path)));
            all.extend(asks);
        }
        // Deleting is about what was there.
        let what = |wait: &Wait| (wait.path.clone(), wait.file.map(|file| file.hash), wait.had.filter(|_| wait.file.is_none()).map(|file| file.hash));
        all.sort_by_cached_key(what);
        all.dedup_by_key(|wait| what(wait));
        // Nobody can say yes to what they can't read, so without the key it isn't asked for.
        let mut can_be_read = vec![];
        for wait in all {
            if match wait.file { Some(file) if file.kind == Kind::Sealed => self.content(file)?.is_some(), _ => true } {
                can_be_read.push(wait);
            }
        }
        Ok((can_be_read, edited))
    }

    /// What is in a file of the project, or nothing if this computer has no key for it.
    pub fn content(&self, file: FileRef) -> Result<Option<Arc<[u8]>>> {
        self.me()?.desk.content(file)
    }

    /// The person has said yes to exactly these. Only for whoever has asked them.
    pub fn may_come(&self, waits: &[Wait]) -> Result<()> {
        self.me()?.desk.may_come(waits)?;
        self.call("keep", json!({})).map(drop)
    }

    /// The person was in the folder. So this computer tries out again what waits for it, also if nothing was handed in
    /// from here for long: somebody may have taken a change back on the project's page.
    pub fn is_here(&self) -> Result<()> {
        if local::is_local(&self.config.hub) { Ok(()) } else { Gate::new(&self.config.hub, &self.config.project)?.is_handed_in() }
    }

    /// What the checks of the project run on this computer and has no yes of the person yet, because the hub is
    /// elsewhere.
    pub fn strange_commands(&self) -> Result<Vec<String>> {
        if local::is_local(&self.config.hub) {
            return Ok(vec![]);
        }
        let rules = self.call("policy", json!({}))?;
        let checks = rules.reply.get("policy").and_then(|policy| policy["checks"].as_array()).cloned().unwrap_or_default();
        let gate = Gate::new(&self.config.hub, &self.config.project)?;
        // Also what it has asked for already, as that is what agents send their person here for.
        let asked = gate.asks_for();
        let all: BTreeSet<&str> = checks.iter().filter_map(|check| check["run"].as_str()).chain(asked.iter().map(String::as_str)).collect();
        Ok(gate.strange_commands(all).into_iter().map(String::from).collect())
    }

    /// The person has said yes to exactly these. Only for whoever has asked them.
    pub fn let_run(&self, commands: &[String]) -> Result<()> {
        Gate::new(&self.config.hub, &self.config.project)?.let_run(commands.iter().map(String::as_str))
    }

    /// What its hub calls the project.
    pub fn project(&self) -> &str {
        &self.config.project
    }

    /// The person's folder.
    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    /// The whole round trip of a command: edits to the hub, the command, and the directory to where
    /// it should be then.
    pub fn call(&self, command: &str, args: Value) -> Result<Answer> {
        let is_new = self.me.get().is_none() && self.who.name.is_none();
        let (me, errand, id) = (self.me()?, self.errand(command, args), new_id());
        let answer = match self.run(me, &errand, &id) {
            Err(e) if e.status == 401 && let Some(name) = &me.agent => self.run(&self.come_back(me, name)?, &errand, &id),
            answer => answer,
        };
        // An agent whose program has begun a new conversation has to notice.
        let who = match (&self.visits, &me.agent) {
            (Some(owner), Some(name)) => format!("{name}, in the directory of {owner}. If you are {owner}, say so once with --as {owner}."),
            // `start` says so by itself.
            (None, Some(name)) if is_new && command != "start" => format!("{name}, who is new here. If you had another name, say so once with --as <name>."),
            _ => return answer,
        };
        match answer {
            Ok(mut answer) => {
                answer.reply.put("you", who);
                Ok(answer)
            }
            Err(error) => Err(error.next(format!("You are {who}"))),
        }
    }

    /// Brings a history to the hub that a project begins with. A hub on this computer looks into the folder
    /// itself, because `slip` lies there, and others get it in pieces.
    pub fn import(&self, mut args: Value, slip: &str, send: impl FnOnce(&dyn Fn(&str, u64, Vec<u8>) -> Result<()>) -> Result<Value>) -> Result<Answer> {
        let ask = |args: &Value| loop {
            match self.call("import", args.clone()) {
                // The answer to an earlier try got lost, or it was too slow.
                Err(error) if error.is("comes_in") => std::thread::sleep(Duration::from_millis(200)),
                answer => return answer,
            }
        };
        if local::is_local(&self.config.hub) {
            let mut near = args.clone();
            (near["from"], near["slip"]) = (json!(self.project_dir), slip.into());
            match ask(&near) {
                Err(error) if error.is("elsewhere") => {}
                answer => return answer,
            }
        }
        let place = format!("p/{}/history", self.config.project);
        let sent = send(&|head, at, piece| {
            let body = pack(&json!({ "head": head, "at": at }), &[(Hash::of(&piece), piece.into())])?;
            self.me()?.desk.link.post(&place, "", &body, Duration::ZERO).map(drop)
        })?;
        for (key, value) in sent.as_object().into_iter().flatten() {
            args[key] = value.clone();
        }
        ask(&args)
    }

    /// Asks for news in the middle of an agent's work, and saves on the way. Fails at once if the
    /// hub doesn't answer, because the agent waits. `touched` are the only files that were just
    /// edited, if that is known.
    pub fn hook(&self, args: Value, read: Vec<Read>, touched: Option<Vec<String>>) -> Result<Answer> {
        let Some(me) = self.me.get() else { fail!("not_joined", "This agent hasn't joined yet.") };
        self.run(me, &Errand { quick: true, read, touched, ..self.errand("keep", args) }, &new_id())
    }

    fn errand(&self, command: &str, args: Value) -> Errand {
        Errand { model: self.who.model.clone().unwrap_or_default(), ..Errand::new(command, args) }
    }

    fn run(&self, me: &Me, errand: &Errand, id: &str) -> Result<Answer> {
        let mut answer = self.ask_here(me, errand, id)?;
        // Nobody reads what a keeper or a hook gets.
        if errand.command != "keep" {
            me.desk.say_lost(&mut answer.reply);
        }
        Ok(answer)
    }

    /// This computer's own process watches the directory, so it is quicker with everything than one
    /// that has just begun. The first time it doesn't know the folder, and this process does the work.
    fn ask_here(&self, me: &Me, errand: &Errand, id: &str) -> Result<Answer> {
        let answer = me.desk.with_files(&me.dir, errand.clone(), id).and_then(|errand| self.ask_keeper(me, &errand, id));
        me.desk.drop_files(id);
        answer
    }

    fn ask_keeper(&self, me: &Me, errand: &Errand, id: &str) -> Result<Answer> {
        if commands::find(&errand.command)?.is(Mark::Desk) {
            let answer = match me.ask_own(errand, id) {
                Err(e) if e.is("hub_moved") => me.ask_own(errand, id),
                answer => answer,
            };
            match answer {
                // In a sandbox it can't be written down. Somebody outside of it does.
                Err(e) if e.is("no_keeper") => _ = keeper::remember(&self.project_dir),
                // It would have kept this, so it is this computer's own process that is away.
                Err(e) if me.desk.is_away(&e) && me.agent.is_some() && tells(&errand.command) => {}
                // The project's hub is elsewhere, so it needs nobody here.
                Err(e) if e.is(local::STUCK) && !local::is_local(&self.config.hub) => {
                    let mut answer = me.call(errand.clone(), id)?;
                    answer.reply.put("on_this_computer", format!("Nobody saves your edits between commands or runs checks here. Tell the person why: {}", e.message));
                    return Ok(answer);
                }
                answer => return answer,
            }
        }
        me.call(errand.clone(), id)
    }

    /// What an answer brings to look at. See [`Desk::lay_out`].
    pub fn lay_out(&self, reply: &mut Reply) -> Result<Vec<Shown>> {
        let me = self.me()?;
        me.desk.lay_out(&me.dir, reply)
    }

    /// The agent has this answer in front of it. News in others is given again.
    pub fn handed_over(&self, id: &str) {
        if let Some(me) = self.me.get().filter(|_| !self.overhears) {
            me.desk.handed_over(id);
        }
    }

    /// For a process that the agent's program has started itself: when that program ends, the hub on
    /// this computer notices. What somebody types in a shell may come from anywhere, so it says
    /// nothing about who is there.
    pub fn lives_in_what_started_us(&self) {
        if let Some(me) = self.me.get().filter(|me| me.agent.is_some())
            && let Some(program) = Program::above()
        {
            program.remember(&me.dir);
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
        let lock = open_or_make(|| File::create(agents.join(".join")))?;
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
        let Who { name, session, .. } = &self.who;
        let agents = agents_dir(&self.project_dir);
        let known = session.as_ref().map(|session| local::session_agent(&self.project_dir, session)).transpose()?.flatten();
        // Another process may have been here first. A name says more than the conversation, which
        // an agent shares with its helpers.
        if let Some(name) = name.as_ref().or(known.as_ref())
            && let Some(me) = Me::agent(&self.project_dir, &self.config, name)?
        {
            return Ok(me);
        }
        let Config { hub, project, .. } = &self.config;
        let Joined { agent, token } = self.let_in(name.as_deref())?;
        check_name(&agent)?;
        let dir = agents.join(&agent);
        let config = Config { hub: hub.clone(), project: project.clone(), agent: Some(agent.clone()), token: Some(token.clone()) };
        config.write(&dir)?;
        // The first one is most likely the main agent, and helpers with names come later.
        if let Some(session) = session {
            let is_first = name.is_none() || known.is_none();
            local::remember_session(&self.project_dir, &if is_first { session.clone() } else { format!("{session}/{agent}") }, &agent)?;
        }
        Me::new(Some(agent), dir, &self.config, &token)
    }

    /// The hub doesn't know this agent's token any more, because the person has signed out this
    /// computer, or the hub has lost its tokens. When the person has access again, the agent has too.
    fn come_back(&self, me: &Me, name: &str) -> Result<Me> {
        // Another process of this agent may have been quicker.
        if local::agent_token(&me.dir)?.is_none_or(|token| token == me.token) {
            let token = self.let_in(Some(name))?.token;
            Config { agent: Some(name.into()), token: Some(token), ..self.config.clone() }.write(&me.dir)?;
        }
        Me::agent(&self.project_dir, &self.config, name)?.ok_or_else(|| connection::no_access(&self.config.hub))
    }

    fn let_in(&self, name: Option<&str>) -> Result<Joined> {
        let (Config { hub, project, .. }, Who { model, client, session, .. }) = (&self.config, &self.who);
        let mut args = json!({ "project": project });
        for (key, value) in [("name", name), ("model", model.as_deref()), ("client", client.as_deref()), ("session", session.as_deref())] {
            if let Some(value) = value {
                args[key] = value.into();
            }
        }
        let link = Connection::of_person(hub, &person_token(hub)?)?;
        *link.project.lock().unwrap_or_else(PoisonError::into_inner) = desk::first(&self.project_dir);
        Ok(serde_json::from_slice(&link.post("join", "", &serde_json::to_vec(&args)?, Duration::ZERO)?)?)
    }
}

#[derive(Deserialize)]
struct Joined {
    agent: String,
    token: String,
}

impl Me {
    /// An agent of this project, if it has a directory. Only its token comes from there, and with
    /// that it can be nobody else.
    fn agent(project_dir: &Path, project: &Config, name: &str) -> Result<Option<Me>> {
        let dir = agents_dir(project_dir).join(name);
        let Some(token) = local::agent_token(&dir)? else { return Ok(None) };
        Me::new(Some(name.into()), dir, project, &token).map(Some)
    }

    fn new(agent: Option<String>, dir: PathBuf, config: &Config, token: &str) -> Result<Me> {
        let link = if agent.is_some() { Connection::new } else { Connection::of_person };
        let desk = Desk::new(&dir, &config.hub, &config.project, link(&config.hub, token)?)?;
        Ok(Me { agent, dir, token: token.into(), config: config.clone(), desk, own: Mutex::default() })
    }

    /// Lets this computer's own process do it, which is the project's hub too if that is here.
    fn ask_own(&self, errand: &Errand, id: &str) -> Result<Answer> {
        if local::is_local(&self.config.hub) {
            return keeper::ask(&self.desk.link, &self.dir, errand, id);
        }
        let hub = local::own_hub()?;
        let known = self.own.lock().unwrap_or_else(PoisonError::into_inner).clone().filter(|own| own.hub() == hub);
        let own = match known {
            Some(own) => own,
            None => {
                let link = if self.agent.is_some() { Connection::new } else { Connection::of_person };
                self.own.lock().unwrap_or_else(PoisonError::into_inner).insert(Arc::new(link(&hub, &self.token)?)).clone()
            }
        };
        keeper::ask(&own, &self.dir, errand, id)
    }

    fn call(&self, errand: Errand, id: &str) -> Result<Answer> {
        let desk = &self.desk;
        if !commands::find(&errand.command)?.is(Mark::Desk) {
            return desk.tell(errand, id);
        }
        let first = desk.trip(errand.clone(), id).map_err(|e| self.goes_on(e))?;
        if !first.later {
            return Ok(first);
        }
        // Nobody else could use the directory while this waits, so it waits without it. It is still the
        // same call: what it has done already isn't done again.
        let is_told = tells(&errand.command);
        let mut answer = match desk.ask(errand, id) {
            // The hub has it, and how it went comes as news. Nobody may confirm the answer that got lost, and it had the
            // same id.
            Err(e) if is_told && desk.is_away(&e) => return Ok(Answer { id: new_id(), ..first }),
            answer => answer.map_err(|e| self.goes_on(e))?,
        };
        answer.reply.put("not_saved", first.reply.get("not_saved"));
        if !answer.later {
            match desk.trip(Errand::keep(), &new_id()) {
                Ok(after) => answer.reply = answer.reply.and(after.reply),
                Err(e) => answer.reply.put("directory", format!("It is not up to date yet, the next command tries again. {}", e.message)),
            }
        }
        Ok(answer)
    }
}

impl Me {
    /// What an agent can do that wants an answer from a hub that is away.
    fn goes_on(&self, mut error: Error) -> Error {
        if self.desk.is_away(&error) && self.agent.is_some() {
            error.next = vec!["Go on in this directory. land, say, save, task and review work: they are kept here and get to the hub by themselves, in order, when it is back.".into()];
        }
        error
    }
}

/// Where the directories of a project's agents are.
fn agents_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".knujia/agents")
}

/// The person's folder, if this is an agent's directory in it.
fn project_of(dir: &Path) -> Option<&Path> {
    dir.ancestors().nth(3).filter(|above| dir.parent() == Some(&agents_dir(above)))
}

/// Whose directory this is in: the person's folder, its project, and the name of the agent. The
/// outermost counts, because an agent can make more of them in its own.
fn desk_of(dir: &Path) -> Result<Option<(PathBuf, Config, String)>> {
    let real = dir.canonicalize().unwrap_or_default();
    for dir in [dir, &real] {
        for at in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if let Some(above) = project_of(at)
                && let Some(config) = Config::read(above)?
                && let Some(name) = at.file_name().and_then(|name| name.to_str())
            {
                return Ok(Some((above.into(), config, name.into())));
            }
        }
    }
    Ok(None)
}

/// A name becomes a directory, so it must be nothing but a name.
fn check_name(name: &str) -> Result<()> {
    if name.contains('/') || name.starts_with('.') {
        fail!("bad_name", "\"{name}\" can't be the name of an agent.");
    }
    check_path(name)
}

/// A hub on this computer lets its person in when it starts, so it has to be there first.
/// Who has just come in to a hub, and for which project if it is about one.
pub struct In {
    pub person: Person,
    pub name: String,
    pub project: Option<String>,
}

/// What this computer calls itself, so that its person knows it among others.
fn computer() -> String {
    rustix::system::uname().nodename().to_string_lossy().into_owned()
}

fn person_token(hub: &str) -> Result<String> {
    if local::is_local(hub) {
        local::ensure(hub)?;
    }
    known_token(hub)
}

fn known_token(hub: &str) -> Result<String> {
    // Nobody has access to what is no address.
    Connection::new(hub, "")?;
    local::person_token(hub)?.ok_or_else(|| connection::no_access(hub))
}

/// A person's own connection to a hub, for what isn't about one project.
pub struct Person {
    hub: String,
    link: Connection,
}

impl Person {
    /// Starts the hub if it is one on this computer and isn't running.
    pub fn at(hub: &str) -> Result<Person> {
        Person::with(hub, &person_token(hub)?)
    }

    fn with(hub: &str, token: &str) -> Result<Person> {
        Ok(Person { hub: hub.into(), link: Connection::of_person(hub, token)? })
    }

    /// Lets the person use this hub from here, with a code that they got where they have access. It may be
    /// about a project.
    pub fn log_in(hub: &str, code: &str) -> Result<In> {
        Person::enter(hub, "login", code, json!({ "code": code, "label": computer(), "mine": local::mine(code)? }))
    }

    /// With the token that is here already, if it is any good. Then the hub gives no other one.
    /// The end of the code wakes the hub up, if it sleeps: whoever has none yet has no other way to say who sent them.
    fn enter(hub: &str, how: &str, code: &str, with: Value) -> Result<In> {
        #[derive(Deserialize)]
        struct Said {
            token: Option<String>,
            #[serde(default)]
            name: String,
            project: Option<String>,
        }
        let known = local::person_token(hub)?.unwrap_or_default();
        let wakes = code.rsplit_once('_').map(|(_, end)| end).filter(|end| end.bytes().all(|c| c.is_ascii_hexdigit()));
        let wakes = wakes.map(|end| format!("knujia-wakes: {end}\r\n")).unwrap_or_default();
        let Said { token, name, project } = Person::with(hub, &known)?.link.ask_with(how, &wakes, with, "")?;
        token.as_ref().map(|token| local::save_token(hub, token)).transpose()?;
        Ok(In { person: Person::with(hub, &token.unwrap_or(known))?, name, project })
    }

    /// Takes an invitation: as whoever has this computer, if the hub knows them, or with a new account of this
    /// name. Says which project it was for.
    pub fn join(hub: &str, invitation: &str, name: &str) -> Result<In> {
        let name = Some(name).filter(|name| !name.is_empty());
        Person::enter(hub, "door/in", invitation, json!({ "invitation": invitation, "name": name, "label": computer(), "mine": local::mine(invitation)? }))
    }

    /// A link that lets one other person into a project.
    pub fn invite(&self, project: &str) -> Result<String> {
        self.link.ask("door/invite", json!({ "project": project }), "link")
    }

    /// The line that lets another computer of this person in. Only a hub that everybody reaches has one.
    pub fn line(&self) -> Result<String> {
        self.link.ask("door/computer", json!({}), "line")
    }

    pub fn hub(&self) -> &str {
        &self.hub
    }

    /// Six digits that let this person in on another computer, once and soon.
    pub fn code(&self) -> Result<String> {
        self.link.ask("code", json!({}), "code")
    }

    /// Every other computer and browser of this person has to come in again.
    pub fn sign_out_others(&self) -> Result<SignedOut> {
        Ok(serde_json::from_slice(&self.link.post("logout", "", b"{}", Duration::ZERO)?)?)
    }

    /// What they have to hear about their account, if there is something.
    pub fn asked(&self) -> Result<Option<String>> {
        self.link.ask("projects", json!({}), "was_that_you")
    }

    pub fn projects(&self) -> Result<Vec<String>> {
        self.link.ask("projects", json!({}), "projects")
    }

    /// An address that shows the website to this person, once and soon.
    pub fn link(&self) -> Result<String> {
        Ok(self.hub.clone() + &self.link.ask::<String>("link", json!({}), "url")?)
    }

    pub fn create_project(&self, name: &str) -> Result<()> {
        self.link.ask::<Value>("projects", json!({ "create": name }), "").map(drop)
    }

    /// From now on this directory belongs to the project.
    pub fn settle_in(&self, name: &str, dir: &Path) -> Result<()> {
        local::make_key()?;
        keeper::agents(dir).chain([dir.into()]).for_each(|dir| desk::forget_first(&dir));
        Config { hub: self.hub.clone(), project: name.into(), agent: None, token: None }.write(&dir.canonicalize()?)
    }
}

#[cfg(test)]
extern crate self as knujia_client;
#[cfg(test)]
#[path = "../tests/it/main.rs"]
mod it;
