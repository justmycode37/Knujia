//! The agents that the hub itself brings in and keeps going, so that a wish is done in the morning.
//!
//! [`look`] compares what should be with what is, every few seconds: who has ended and why, who
//! has something to do and doesn't run, and whether somebody is missing. What it knows is in the
//! table `crew`, so a hub that was killed goes on where it was. The programs never outlive their
//! hub ([`process`]): the next one starts them again, in the conversation they were in.

mod ending;
mod process;
pub mod programs;
mod signin;

use crate::hub::{Caller, Ctx};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::team::PATIENCE;
use crate::view::clock;
use crate::{tasks, work};
use ending::Ending;
pub use knujia_checks::{PASSED_ON, Walls};
use knujia_core::commands::{BringIn, SendHome};
use knujia_core::ids::{Ref, TaskId, parse_ref};
use knujia_core::policy::Policy;
use knujia_core::reply::{Reply, some};
use knujia_core::time::{Millis, now};
use knujia_core::{Result, err, reply};
use parking_lot::Mutex;
use process::Process;
use programs::{Launch, Lobby, Model, PROGRAMS, Program, Readiness};
use signin::{Access, Pass};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the crew needs of the computer it is on, and only the whole program can do.
pub trait Host: Send + Sync {
    /// Lets a new agent in, with a directory of its own in which Knujia knows who it is.
    fn seat(&self, project: &str, program: &str, model: &str) -> Result<(String, PathBuf)>;
    /// Sends the last edits in a directory to the hub.
    fn save(&self, dir: &Path) -> Result<()>;
    /// What has to be in the settings of a program so that it has Knujia's tools and hooks: the texts
    /// of the files that `knujia connect` writes into a project.
    fn settings(&self, program: &str) -> Vec<String>;
    /// The directory that it is in.
    fn bin(&self) -> PathBuf;
    /// The home of the person.
    fn person(&self) -> PathBuf;
    /// Where programs are asked something before they work anywhere. It is cleared when a hub begins.
    fn lobby(&self) -> PathBuf;
    /// What the person has given the hub under this name to sign a program in ([`Program::keys`]).
    fn key(&self, _name: &str) -> Option<&str> {
        None
    }
    /// What every agent has to know about it.
    fn guide(&self) -> &str;
    /// What an agent may touch that works in this directory. The first of `own` is the directory.
    fn walls(&self, dir: &Path) -> Walls;
    /// How long until those who weren't ready are asked again, if a person waits for somebody.
    fn soon(&self) -> Duration {
        Duration::from_secs(45)
    }
    /// How many agents can work here at the same time.
    fn room(&self) -> usize {
        room()
    }
    /// Where a program is, if it is here.
    fn find(&self, program: &str) -> Option<PathBuf> {
        programs::on_path(program)
    }
}

#[derive(Default)]
pub struct Crew {
    host: Option<Arc<dyn Host>>,
    running: Mutex<Running>,
    /// Which programs are here, and whether somebody is signed in to them.
    ready: Arc<Mutex<Ready>>,
}

#[derive(Default)]
struct Running {
    /// What a hub that was killed has left behind is gone.
    clean: bool,
    runs: BTreeMap<String, Run>,
    /// The models that a program can't use. The next hub tries them again.
    refused: HashSet<(&'static str, Model)>,
}

impl Crew {
    /// The hub ends, and takes all programs with it.
    pub fn end(&self) {
        if let Some(running) = self.running.try_lock_for(Duration::from_secs(1)) {
            running.runs.values().for_each(|run| programs::lock_out(&run.dir));
        }
    }
}

impl Running {
    /// Before anybody is started, or it would be taken for something left behind.
    fn clean_up(&mut self, project: &Project) -> Result<()> {
        if !self.clean {
            project.read(members)?.iter().for_each(|m| knujia_checks::sweep(m.dir()));
            // Also with those who are home: earlier hubs let them keep it.
            project.read(|view| view.all::<Member>("", ()))?.iter().for_each(|m| programs::lock_out(m.dir()));
            self.clean = true;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Ready {
    known: HashMap<&'static str, Readiness>,
    asking: HashSet<&'static str>,
    asked: Option<Instant>,
}

/// A program at work.
struct Run {
    process: Process,
    dir: PathBuf,
    /// What it was let in with.
    pass: Option<Pass>,
    model: Model,
    /// What the person should know, though it works.
    note: String,
    began: Millis,
    /// What it was woken for, until it has done something.
    takes: String,
    /// When it last printed something.
    heard: Duration,
}

/// What lets a program in lies in its home only while it runs. A key of the person is good for ever.
impl Drop for Run {
    fn drop(&mut self) {
        self.process.stop();
        programs::lock_out(&self.dir);
    }
}

/// One agent of the crew, for whoever shows the team.
#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub agent: String,
    /// The program it is in, as people call it: "Claude".
    pub title: &'static str,
    pub working: bool,
    /// It can't go on before then.
    pub asleep_until: Option<Millis>,
    /// Why it doesn't work, or not as the person has chosen, in words for people. Empty if there
    /// simply is nothing to do.
    pub trouble: String,
}

/// Somebody who could be brought in.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// What `bring_in` takes.
    pub agent: &'static str,
    pub title: &'static str,
    pub ready: bool,
    /// Why it isn't ready, in words for people.
    pub trouble: String,
}

/// It doesn't start before somebody brings it in again. Without any trouble, it was sent home.
const NEVER: Millis = Millis::MAX;
const MINUTE: Millis = 60_000;
/// Whoever sleeps for longer than this gives its work to the others.
const NAP: Millis = 5 * MINUTE;
/// How long to wait after a program has ended without having done anything, once, twice, and so on.
/// After the last it isn't started any more.
const PAUSES: [Millis; 4] = [0, 10_000, MINUTE, 4 * MINUTE];
/// How long the answer to "are you signed in" counts.
const READY: Duration = Duration::from_secs(600);

impl Member {
    /// It isn't part of the crew any more, but would be the same one if it came back.
    fn is_home(&self) -> bool {
        self.until == NEVER && self.trouble.is_empty()
    }

    fn program(&self) -> Result<&'static Program> {
        programs::find(&self.program).ok_or_else(|| err!("damaged", "{} was in the program {}, which nobody knows.", self.agent, self.program).status(500))
    }

    fn dir(&self) -> &Path {
        Path::new(&self.dir)
    }

    fn store(&self, tx: &Tx) -> Result<()> {
        tx.run(
            "INSERT OR REPLACE INTO crew (agent, program, model, dir, session, until, strikes, trouble) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (&self.agent, &self.program, &self.model, &self.dir, &self.session, self.until, self.strikes, &self.trouble),
        )?;
        tx.ring(crate::Topic::Events);
        Ok(())
    }
}

fn members(view: &View) -> Result<Vec<Member>> {
    let mut all: Vec<Member> = view.all("ORDER BY agent", ())?;
    all.retain(|m| !m.is_home());
    Ok(all)
}

/// Whether the hub wakes this agent up when there is something for it.
pub fn is_member(view: &View, agent: &str) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM crew WHERE agent = ?1", (agent,))?.is_some())
}

/// Whether the hub starts this agent as soon as there is something for it.
pub fn can_wake(view: &View, agent: &str) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM crew WHERE agent = ?1 AND until <= ?2", (agent, now()))?.is_some())
}

/// The program that an agent came in with, or nothing.
pub fn program_of(view: &View, agent: &str) -> Result<String> {
    Ok(view.value("SELECT program FROM agents WHERE name = ?1", (agent,))?.unwrap_or_default())
}

/// Whether the crew has worked on this wish, and somebody else is there, or could come, who hasn't.
pub fn has_fresh_eyes(view: &View, goal: TaskId) -> Result<bool> {
    let all = members(view)?;
    let (known, may_come) = (view.project.crew.ready.lock().known.clone(), view.project.policy().agents > 1);
    if !tasks::builders(view, goal)?.iter().any(|agent| all.iter().any(|m| m.agent == agent.name)) {
        return Ok(false);
    }
    for p in PROGRAMS.iter().filter(|p| known.get(p.name) == Some(&Readiness::Ready)) {
        let there: Vec<&Member> = all.iter().filter(|m| m.program == p.name).collect();
        let can = (may_come || !there.is_empty()) && there.iter().all(|m| m.trouble.is_empty());
        if can && tasks::is_fresh(view, &newcomer(p), goal)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Somebody who isn't there yet.
fn newcomer(program: &Program) -> Caller {
    Caller { model: program.name.into(), ..Caller::default() }
}

// --- For the site ---

impl Project {
    pub fn crew(&self) -> Result<Vec<Seat>> {
        let running = self.crew.running.lock();
        let seat = |m: Member| {
            let run = running.runs.get(&m.agent);
            let working = run.is_some();
            Ok(Seat {
                title: m.program()?.title,
                working,
                asleep_until: Some(m.until).filter(|until| !working && (now()..NEVER).contains(until)),
                trouble: run.map_or(m.trouble, |run| run.note.clone()),
                agent: m.agent,
            })
        };
        self.read(members)?.into_iter().map(seat).collect()
    }

    /// The programs on this computer, as soon as they have been asked.
    pub fn candidates(&self) -> Vec<Candidate> {
        let ready = self.crew.ready.lock();
        let candidate = |p: &Program| ready.known.get(p.name).map(|known| Candidate { agent: p.name, title: p.title, ready: *known == Readiness::Ready, trouble: hindrance(p, *known).unwrap_or_default() });
        PROGRAMS.iter().filter_map(candidate).collect()
    }
}

// --- What a person does ---

pub fn bring_in(ctx: &Ctx, a: &BringIn) -> Result<Reply> {
    let project = ctx.project;
    let host = project.crew.host()?;
    let mut running = project.crew.running.lock();
    running.clean_up(project)?;
    if let Some(done) = project.read(|view| ctx.known(view))? {
        return Ok(done);
    }
    let (name, model) = a.agent.trim().split_once(' ').unwrap_or((a.agent.trim(), ""));
    let program = programs::find(name)
        .ok_or_else(|| err!("not_found", "Nobody is called \"{}\".", knujia_core::reply::short(name, 40)).next(format!("Say one of: {}.", some(PROGRAMS.iter().map(|p| p.name), 9))))?;
    let Some(path) = host.find(program.name) else {
        return Err(err!("not_found", "{} is not on this computer.", program.product).status(409).next(format!("Install {}, open it once and sign in.", program.product)));
    };
    // The person may have just signed in. And whoever hasn't been asked yet is asked now.
    let known = project.crew.ready.lock().known.get(program.name).copied();
    if known != Some(Readiness::Ready) {
        let now = readiness(host, program, &path);
        project.crew.ready.lock().known.insert(program.name, now);
        if let Some(why) = hindrance(program, now) {
            return Err(err!("not_ready", "{why}").status(409).next("Bring in somebody else, or try again when that is settled."));
        }
    }
    if running.runs.len() >= host.room() {
        return Err(err!("full", "This computer has no room for another one, until somebody goes home.").status(409).next("Send somebody home first."));
    }
    let m = join(project, host, program, model.trim())?;
    let (takes, reply) = project.write(|tx| {
        let takes = match a.task.as_deref().map(|what| (what, parse_ref(what))) {
            None => String::new(),
            Some((_, Some(Ref::Task(id)))) => tx.task(id)?.id.to_string(),
            Some((what, _)) => tasks::wish(tx, ctx.who, what)?.id.to_string(),
        };
        m.store(tx)?;
        let reply = ctx.once(tx, |_| Ok(Some(reply! { "agent": &m.agent, "task": &takes })))?;
        Ok((takes, reply.unwrap_or_default()))
    })?;
    // The person wants that many, so the hub may keep them at work.
    allow(project, |agents, there| agents.max(there))?;
    let what = if takes.is_empty() { project.read(|view| waiting(view, &caller(view, &m)?, &running))? } else { Some(work::Waiting { what: takes, ..work::Waiting::default() }) };
    if let Some(what) = what {
        begin(project, host, &mut running, m, what)?;
    }
    Ok(reply)
}

/// Whether a program can work here. It is asked in an empty directory, behind the walls it would have.
fn readiness(host: &Arc<dyn Host>, program: &Program, path: &Path) -> Readiness {
    Lobby::new(&**host).map_or(Readiness::Silent, |lobby| program.readiness(path, &**host, &lobby.0))
}

/// Why a program can't be used here, in one sentence for people.
fn hindrance(program: &Program, readiness: Readiness) -> Option<String> {
    match readiness {
        Readiness::Ready => None,
        Readiness::SignedOut => Some(format!("Nobody is signed in to {}: open it on this computer and sign in.", program.product)),
        Readiness::Silent => Some(format!("{} doesn't answer. This computer may be very busy: try again later.", program.product)),
        Readiness::Exposed => Some(format!("{} only works here if it can also read your passwords, so it stays out.", program.title)),
    }
}

pub fn send_home(ctx: &Ctx, a: &SendHome) -> Result<Reply> {
    let project = ctx.project;
    let host = project.crew.host()?;
    let mut running = project.crew.running.lock();
    let found = project.read(members)?.into_iter().find(|m| m.agent == a.agent);
    let Some(mut m) = found else {
        if let Some(done) = project.read(|view| ctx.known(view))? {
            return Ok(done);
        }
        return Err(err!("not_ours", "The hub hasn't started {}.", knujia_core::reply::short(&a.agent, 40)).status(409).next("End it in the program that it runs in."));
    };
    // Dropping it ends it.
    drop(running.runs.remove(&m.agent));
    _ = host.save(m.dir());
    (m.until, m.trouble, m.session) = (NEVER, String::new(), String::new());
    let reply = ctx.commit(|tx| {
        m.store(tx)?;
        let left = work::leave(tx, &m.agent)?;
        tx.event("left", &m.agent, "", "")?;
        Ok(reply! { "home": &m.agent, "back_to_the_team": left })
    })?;
    allow(project, |agents, there| agents.min(there))?;
    Ok(reply)
}

/// Whoever brings somebody in wants more of them at work, and whoever sends one home wants fewer.
fn allow(project: &Project, agents: impl Fn(u32, u32) -> u32) -> Result<()> {
    let there = project.read(members)?.len() as u32;
    let is_so = |policy: &Policy| agents(policy.agents, there) == policy.agents;
    if is_so(&project.policy()) { Ok(()) } else { project.change_policy("", |policy| Ok(Policy { agents: agents(policy.agents, there), ..policy.clone() })) }
}

// --- What goes by itself ---

/// Looks after the crew.
pub fn look(project: &Project) -> Result<()> {
    let Some(host) = &project.crew.host else { return Ok(()) };
    // Whoever has it is bringing somebody in. The next look is soon enough.
    let Some(mut running) = project.crew.running.try_lock() else { return Ok(()) };
    let running = &mut *running;
    project.crew.ask_around(project, host, READY);
    running.clean_up(project)?;
    for m in project.read(members)? {
        if let Some(run) = running.runs.get_mut(&m.agent)
            && let Some(mut ending) = attend(project, &m, run)?
        {
            let (program, began) = (m.program()?, run.began);
            let has_another = match &ending {
                Ending::SignedOut => run.pass.as_ref().is_some_and(|pass| signin::refuse(program, &**host, pass)),
                Ending::NoModel(_) if run.model != Model::default() => {
                    running.refused.insert((program.name, run.model.clone()));
                    true
                }
                _ => false,
            };
            if has_another {
                ending = Ending::Refused;
            }
            running.runs.remove(&m.agent);
            _ = host.save(m.dir());
            ended(project, m, began, ending)?;
        }
    }
    let most = project.read(wanted)?.min(host.room());
    let mut all_can = true;
    // Those who are there already come first.
    for m in project.read(members)? {
        if running.runs.len() < most
            && !running.runs.contains_key(&m.agent)
            && m.until <= now()
            && let Some(what) = project.read(|view| waiting(view, &caller(view, &m)?, running))?
        {
            all_can &= begin(project, host, running, m, what)?;
        }
    }
    // Nobody else is needed for what somebody can take in a moment.
    if all_can && running.runs.len() < most { grow(project, host, running) } else { Ok(()) }
}

/// How many the person wants at work. Whoever has sent everybody home and then wants something again
/// gets somebody for it.
fn wanted(view: &View) -> Result<usize> {
    let again = view.value::<i64>(
        "SELECT 1 FROM (SELECT at FROM tasks WHERE wish <> '' UNION ALL SELECT m.at FROM messages m JOIN agents a ON a.name = m.sender WHERE a.person AND m.state = 'open')
         WHERE at > (SELECT max(at) FROM events WHERE kind = 'left') LIMIT 1",
        (),
    )?;
    Ok(view.project.policy().agents.max(u32::from(again.is_some())) as usize)
}

/// Whether there is a crew that can still get bigger, if work waits for somebody else.
pub fn can_grow(view: &View) -> Result<bool> {
    Ok(view.project.crew.host.is_some() && view.project.policy().agents > 1 && !members(view)?.is_empty())
}

/// Brings somebody in, if a person waits for something that nobody here can take.
fn grow(project: &Project, host: &Arc<dyn Host>, running: &mut Running) -> Result<()> {
    let all = project.read(members)?;
    // Whoever the person has sent home isn't replaced by somebody else, and what only another model
    // may take waits. An account that is used up is a different thing.
    if !all.is_empty() && all.iter().filter(|m| m.until <= now()).count() >= project.read(wanted)? {
        return Ok(());
    }
    // As long as the person has agents of their own at work, those do it.
    let others = project.read(|view| view.value::<i64>("SELECT 1 FROM agents WHERE NOT person AND seen > ?1 AND name NOT IN (SELECT agent FROM crew)", (now() - NAP,)))?;
    let waiting_for = |who: Caller| project.read(|view| Ok(waiting(view, &who, running)?.filter(|what| !all.is_empty() || what.wished && others.is_none())));
    for program in choose(project, &all) {
        if let Some(what) = waiting_for(newcomer(program))? {
            let m = join(project, host, program, "")?;
            project.write(|tx| m.store(tx))?;
            return begin(project, host, running, m, what).map(drop);
        }
    }
    if waiting_for(Caller { model: "anybody".into(), ..Caller::default() })?.is_some() {
        // Somebody may have signed in by now, or was only slow to answer.
        project.crew.ask_around(project, host, host.soon());
    }
    Ok(())
}

/// Who can be brought in, the best first. Different models find each other's mistakes, so that is
/// the one that there is the least of.
fn choose(project: &Project, all: &[Member]) -> Vec<&'static Program> {
    let ready = project.crew.ready.lock();
    let of = |p: &Program| all.iter().filter(|m| m.program == p.name).collect::<Vec<_>>();
    let mut well: Vec<&Program> = PROGRAMS.iter().filter(|p| ready.known.get(p.name) == Some(&Readiness::Ready) && of(p).iter().all(|m| m.strikes == 0 && m.trouble.is_empty())).collect();
    well.sort_by_key(|p| of(p).len());
    well
}

/// Whoever was here in this program before, and would be the same one again. Not from a directory in
/// which it could never look at a page: earlier hubs put it into the project's folder, wherever that is.
pub(crate) fn at_home(view: &View, program: &str, model: &str) -> Result<Option<Member>> {
    let known: Vec<Member> = view.all("WHERE program = ?1 AND model = ?2 AND until = ?3 ORDER BY agent", (program, model, NEVER))?;
    Ok(known.into_iter().find(|m| m.dir().exists() && !knujia_checks::is_blind_in(m.dir())))
}

/// An agent in this program: one that was here before, or a new one.
fn join(project: &Project, host: &Arc<dyn Host>, program: &Program, model: &str) -> Result<Member> {
    if let Some(m) = project.read(|view| at_home(view, program.name, model))? {
        return Ok(Member { until: 0, strikes: 0, ..m });
    }
    let (agent, dir) = host.seat(&project.name, program.name, model)?;
    let dir = dir.to_str().ok_or_else(|| err!("bad_path", "The name of the project's folder can't be read."))?.to_string();
    Ok(Member { agent, program: program.name.into(), model: model.into(), dir, session: String::new(), until: 0, strikes: 0, trouble: String::new() })
}

fn caller(view: &View, m: &Member) -> Result<Caller> {
    let agent = view.agent(&m.agent)?.ok_or_else(|| err!("damaged", "{} is in the crew, but not in the team.", m.agent).status(500))?;
    Ok(Caller { name: agent.name, model: agent.model, session: agent.session, person: false })
}

/// What there is for an agent, besides that for which somebody was woken already, and what those at
/// work will take in a moment: whoever has just landed something, or split a task, calls start next.
fn waiting(view: &View, who: &Caller, running: &Running) -> Result<Option<work::Waiting>> {
    let mut taken: Vec<String> = running.runs.values().map(|run| run.takes.clone()).filter(|takes| !takes.is_empty()).collect();
    for (agent, _) in running.runs.iter().filter(|(agent, run)| run.takes.is_empty() && **agent != who.name) {
        if work::current(view, agent)?.is_none()
            && let Some(m) = view.first::<Member>("WHERE agent = ?1", (agent,))?
            && let Some(next) = work::waiting(view, &caller(view, &m)?, &refs(&taken))?
        {
            taken.push(next.what);
        }
    }
    work::waiting(view, who, &refs(&taken))
}

fn refs(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

/// How many can work at the same time on this computer. The person wants to use it too.
fn room() -> usize {
    // SAFETY: two questions about the computer that touch no memory.
    let memory = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES).max(0) as u64 * libc::sysconf(libc::_SC_PAGESIZE).max(0) as u64 };
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cores / 2).min((memory >> 30) as usize / 3).max(1)
}

const PROMPT: &str = "\
You belong to a team of AI agents who build something for a person who doesn't program. You work on your own: nobody sees what you write here, and nobody can allow or answer anything now. What you may not do, do another way.

Call Knujia's tool start{what}, do what it gives you, land it, and call start again. When it has nothing for you, end your turn: you will be woken as soon as there is something.

- What the person wants is a wish, not a specification. Decide yourself what a good first version is, and get it working from one end to the other before you make it better.
- If others could work side by side on it, split it: task --tasks <the parts>, each in files of its own. Whoever is free takes one by itself, so you needn't tell anybody.
- The person has to be able to try it. The file Procfile, at the top of the project, says how it is started: one line such as \"web: node server.js\", which has to listen on the port in the variable PORT, and before it, if something must be installed, \"release: npm ci\". A page that needs no server is just an index.html. What it has to remember, such as who has signed up, belongs into the directory in the variable DATA: that stays when the product changes.
- Write tests for what must not break, as is usual in its language (for Node: node:test, in files named *.test.js). Then they run by themselves before anything lands.
- Use it as the person would, not only its parts. Look at pictures of it: Chrome takes them here with --headless --no-sandbox, and hangs without. On a Mac it is /Applications/Google Chrome.app/Contents/MacOS/Google Chrome. Once the wish has landed, somebody on another model tries it too, if there is one: you don't have to find reviewers.
- You get no copy of what a .gitignore names as a single file, such as .env, and of no key: that is private. If the product needs one, build it so that it works without until then, and say to the person what you need and what for (say --to person).
- Read AGENTS.md first, if there is one.

";

/// Starts the program of an agent for something. `false` if it has to wait until its sign-in is
/// renewed. The next look tries again.
fn begin(project: &Project, host: &Arc<dyn Host>, running: &mut Running, mut m: Member, what: work::Waiting) -> Result<bool> {
    let program = m.program()?;
    let began = now();
    let Some(path) = host.find(program.name) else {
        return ended(project, m, began, Ending::Broken(format!("{} is gone.", program.product))).map(|()| true);
    };
    let pass = match signin::access(program, &path, host) {
        Access::Now(pass) => pass,
        Access::Soon => return Ok(false),
        Access::Not(ending) => return ended(project, m, began, ending).map(|()| true),
    };
    if !what.mine {
        // Something new begins with an empty head, which is cheaper, and clearer.
        m.session.clear();
    }
    let prompt = if m.session.is_empty() {
        let take = if what.mine || what.what.is_empty() { String::new() } else { format!(" {}", what.what) };
        PROMPT.replace("{what}", &take) + host.guide()
    } else {
        "You ended before your work was done. Call Knujia's tool start: it says where you are. Go on from there.".into()
    };
    let mut model = if m.model.is_empty() { program.chosen(&**host) } else { Model { name: m.model.clone(), ..Model::default() } };
    let mut note = String::new();
    if running.refused.contains(&(program.name, model.clone())) {
        note = format!("{} can't use the model chosen for it ({}), so it works with its usual one.", program.title, format!("{} {}", model.name, model.effort).trim());
        model = Model::default();
    }
    let launch = Launch { model: &model, session: &m.session, prompt: &prompt, settings: &host.settings(program.name) };
    // Before it can call: whoever is in the crew is behind walls.
    project.write(|tx| m.store(tx))?;
    match program.start(&path, &launch, &**host, m.dir(), pass.as_ref()).and_then(|command| Process::start(command, m.dir())) {
        Ok(process) => {
            let dir = m.dir().into();
            running.runs.insert(m.agent, Run { process, dir, pass, model, note, began, takes: what.what, heard: project.presence.clock() });
            Ok(true)
        }
        Err(error) => {
            programs::lock_out(m.dir());
            ended(project, m, began, Ending::Broken(error.message.clone())).map(|()| true)
        }
    }
}

/// Looks at a program at work. Says how it ended, if it has.
fn attend(project: &Project, m: &Member, run: &mut Run) -> Result<Option<Ending>> {
    let went_well = run.process.ended();
    if went_well.is_some() {
        // Also what it has started. Then everything it said is there.
        run.process.stop();
    }
    let said = run.process.said();
    if said.printed {
        run.heard = project.presence.clock();
    }
    if let Some(session) = said.session.as_ref().filter(|session| **session != m.session) {
        project.write(|tx| tx.run("UPDATE crew SET session = ?1 WHERE agent = ?2", (session, &m.agent)))?;
    }
    if let Some(went_well) = went_well {
        return Ok(Some(said.ending(went_well)));
    }
    if !run.takes.is_empty() && project.read(|view| has_done(view, &m.agent, run.began))? {
        run.takes.clear();
    }
    // Some print something only at the end, but then their hooks are heard.
    let silence = project.presence.clock().saturating_sub(run.heard).min(project.silence(&m.agent));
    Ok((silence >= PATIENCE).then(|| Ending::Broken("It hung.".into())))
}

/// Whether an agent has got anywhere since then.
fn has_done(view: &View, agent: &str, since: Millis) -> Result<bool> {
    let done = view.value::<i64>(
        "SELECT 1 FROM events WHERE id > coalesce((SELECT max(id) FROM events WHERE at < ?2), 0) AND agent = ?1 AND kind NOT IN ('joined', 'lost')
         UNION SELECT 1 FROM checkpoints k JOIN workspaces w ON w.id = k.workspace WHERE w.agent = ?1 AND w.updated >= ?2 AND k.at >= ?2",
        (agent, since),
    )?;
    Ok(done.is_some())
}

/// What follows from the end of a program.
fn ended(project: &Project, mut m: Member, began: Millis, ending: Ending) -> Result<()> {
    let program = m.program()?;
    let (done, next) = project.read(|view| {
        // What it has told while it ran is newer than what was read before.
        m.session = view.value("SELECT session FROM crew WHERE agent = ?1", (&m.agent,))?.unwrap_or_default();
        Ok((has_done(view, &m.agent, began)?, work::waiting(view, &caller(view, &m)?, &[])?))
    })?;
    // Whoever goes on with something may still need them.
    if !next.as_ref().is_some_and(|next| next.mine) {
        programs::tidy_up(m.dir());
    }
    // An account that is used up every evening, or a night without a net, isn't its fault.
    let own_fault = !matches!(ending, Ending::UsedUp(_) | Ending::SignedOut | Ending::Refused | Ending::Unreachable);
    if done || next.is_none() && ending == Ending::Fine {
        m.strikes = 0;
    } else if own_fault {
        m.strikes += 1;
    }
    let again = !m.trouble.is_empty();
    let pause = PAUSES.get(m.strikes as usize).map_or(NEVER, |pause| now() + pause);
    let mut detail = String::new();
    let stops = || format!("{} stops as soon as it starts. An update of {} may help.", program.title, program.product);
    (m.until, m.trouble) = match ending {
        Ending::Fine => (pause, if pause == NEVER { stops() } else { String::new() }),
        Ending::UsedUp(Some(until)) => {
            let (hour, minute) = clock(until);
            (until, format!("{}’s account is used up until {hour}:{minute:02}. Then it goes on by itself.", program.title))
        }
        Ending::UsedUp(None) => (now() + 30 * MINUTE, format!("{}’s account is used up for now. It goes on by itself.", program.title)),
        Ending::SignedOut => {
            project.crew.ready.lock().known.insert(program.name, Readiness::SignedOut);
            (now() + 10 * MINUTE, hindrance(program, Readiness::SignedOut).unwrap_or_default())
        }
        Ending::Refused => (0, String::new()),
        // The net comes back some time, also at four in the morning.
        Ending::Unreachable => (now() + MINUTE, format!("{} can't be reached. Is this computer online?", program.title)),
        Ending::Forgot => {
            m.session.clear();
            (pause, if pause == NEVER { stops() } else { String::new() })
        }
        Ending::Broken(words) | Ending::NoModel(words) => {
            detail = words;
            (pause, stops())
        }
    };
    if !detail.is_empty() {
        eprintln!("{}: the program of {} ended: {detail}", project.name, m.agent);
    }
    project.write(|tx| {
        m.store(tx)?;
        // Others may be able to go on where it couldn't twice.
        if m.until > now() + NAP || m.strikes >= 2 || again && !m.trouble.is_empty() {
            work::leave(tx, &m.agent)?;
        }
        Ok(())
    })
}

impl Crew {
    pub fn new(host: Option<Arc<dyn Host>>) -> Crew {
        Crew { host, ..Crew::default() }
    }

    fn host(&self) -> Result<&Arc<dyn Host>> {
        self.host.as_ref().ok_or_else(|| err!("no_crew", "This hub can't start agents.").status(409))
    }

    /// Finds out who could be brought in. Programs take their time to answer, so nobody waits for it.
    fn ask_around(&self, project: &Project, host: &Arc<dyn Host>, again: Duration) {
        let mut ready = self.ready.lock();
        if ready.asked.is_some_and(|at| at.elapsed() < again) {
            return;
        }
        ready.asked = Some(Instant::now());
        // Those who were ready show it when they are started.
        let known = ready.known.clone();
        for program in PROGRAMS.iter().filter(|p| again == READY || known.get(p.name) != Some(&Readiness::Ready)) {
            let Some(path) = host.find(program.name) else {
                ready.known.remove(program.name);
                continue;
            };
            if !ready.asking.insert(program.name) {
                continue;
            }
            let (host, ready, bell) = (host.clone(), self.ready.clone(), project.bell.clone());
            std::thread::spawn(move || {
                let status = readiness(&host, program, &path);
                let mut ready = ready.lock();
                ready.asking.remove(program.name);
                let prev = ready.known.insert(program.name, status);
                drop(ready);
                if prev != Some(status) {
                    bell.ring([crate::Topic::Tasks]);
                }
            });
        }
    }
}
