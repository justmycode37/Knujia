//! Every call goes through here: the edits come in, the command does its work, and the directory
//! gets what it should hold.

use crate::kiwi::Kiwi;
use crate::open::{Memory, Open, QUIET};
use crate::people::{Need, People, Place, Role, no_project, stranger};
use crate::project::{Project, Tx, View};
use crate::{Topic, back, care, checking, db, desk, forget, landing, mind, mirror, near, reviews, rules, running, show, taken, talk, tasks, work};
use knujia_core::commands::{Call, Mark, Moment};
use knujia_core::policy::Policy;
use knujia_core::reply::{Reply, render, short, some};
use knujia_core::time::Millis;
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err, reply};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many projects somebody can have on a hub for others.
pub const MOST_PROJECTS: usize = 50;
/// How much room they have there for all of them together, with every state of everybody's work.
pub const MOST_ROOM: u64 = if cfg!(test) { 100 << 20 } else { 1 << 30 };

/// What is smaller than this can still come in when all of it is taken.
const SMALL: usize = 64 << 10;
/// What came in once lies there up to four times: as data, in the search, in Git, and in the copy for everybody.
const COPIES: u64 = 4;

/// Many together could fill the disk all the same, so everybody's part shrinks with what is free. Whoever has little
/// can always go on.
fn most_room(free: u64) -> u64 {
    MOST_ROOM.min(free / 4)
}

/// Whether something of this size comes in for somebody who has used so much. Others can fill the disk, and our own
/// copies grow after a landing. So whoever is over their part can still say something, take something out and land
/// that, until the disk is as good as full.
fn fits(used: u64, size: usize, free: u64) -> bool {
    used + size as u64 <= most_room(free) || size < SMALL && used < COPIES * MOST_ROOM && free > db::SPARE / 4
}

pub struct Hub {
    pub(crate) dir: PathBuf,
    pub people: Arc<People>,
    /// The projects that somebody uses. One that is damaged doesn't bother the others.
    pub(crate) open: Open,
    /// Whoever deletes projects has it meanwhile.
    pub(crate) deletes: Mutex<()>,
    goes_back: AtomicBool,
    pub kiwi: Kiwi,
}

/// Who calls. The server knows it from their token, except for the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caller {
    pub name: String,
    /// The username of whoever it belongs to. A person belongs to themselves.
    pub owner: String,
    /// In a call: only if it has named one. After [`Project::meet`]: the last one that it has named.
    pub model: String,
    /// The number of the computer it works on. Known like the model.
    pub computer: String,
    /// What the program it runs in calls the conversation, or nothing.
    pub session: String,
    pub person: bool,
}

impl Caller {
    /// Somebody themselves.
    pub fn person(name: &str) -> Caller {
        Caller { owner: name.into(), person: true, ..Caller::named(name) }
    }

    pub fn named(name: &str) -> Caller {
        Caller { name: name.into(), ..Caller::default() }
    }
}

/// One call of a command.
pub struct Ctx<'a> {
    pub project: &'a Project,
    pub who: &'a Caller,
    /// The client's name for this call, or nothing. The same one again gets the same answer.
    pub id: &'a str,
    /// It was made while the hub was away, and nobody waits for the answer.
    pub late: bool,
}

/// Whether an error says something about the call. Otherwise the hub is in trouble, or whoever calls has to come in
/// first, and the same call may work another time.
fn is_answer(error: &Error) -> bool {
    (400..500).contains(&error.status) && ![401, 408, 429].contains(&error.status) && !error.is("unsure")
}

/// What a command found.
pub struct Found {
    pub reply: Reply,
    /// There is nothing yet. Whoever has time calls again when one of these rings.
    pub until: Vec<Topic>,
}

impl From<Reply> for Found {
    fn from(reply: Reply) -> Found {
        Found { reply, until: vec![] }
    }
}

pub struct Answer {
    pub reply: Reply,
    pub desk: Option<Move>,
    /// Contents of the files in `desk`, up to a certain size.
    pub blobs: Vec<(Hash, Arc<[u8]>)>,
    pub until: Vec<Topic>,
}

impl Hub {
    pub fn open(home: &Path) -> Result<Hub> {
        let dir = home.join("hub/projects");
        std::fs::create_dir_all(&dir)?;
        care::change_places(&home.join("hub"))?;
        // From the beginning, or a copy from before the first receipt wouldn't know the seal of what comes back.
        back::key(&home.join("hub"))?;
        let people = Arc::new(People::open_or_mend(&home.join("hub/hub.db"), &home.join("hub/backups/hub.db"))?);
        Ok(Hub { dir, kiwi: Kiwi::new(home, people.clone()), people, open: Open::default(), deletes: Mutex::default(), goes_back: AtomicBool::new(false) })
    }

    /// Where people and programs find a hub that is for others, such as `https://knujia.com`. One on somebody's own
    /// computer has none.
    pub fn origin(&self) -> Option<&str> {
        self.people.origin.get().map(String::as_str)
    }

    pub fn set_origin(&self, origin: &str) {
        _ = self.people.origin.set(origin.into());
    }

    /// What the person of this computer types to start this program. Nobody has put it into the PATH for them.
    pub fn program(&self) -> &'static str {
        let is_usual = std::env::home_dir().map(|home| home.join(".knujia")).is_some_and(|home| self.dir.starts_with(&home) && home.join("bin/knujia").is_file());
        if is_usual { "~/.knujia/bin/knujia" } else { "knujia" }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.db"))
    }

    /// A new project of whoever has this computer.
    pub fn create(&self, name: &str) -> Result<Arc<Project>> {
        self.begin(&self.people.home("")?, name)
    }

    pub fn begin(&self, owner: &str, name: &str) -> Result<Arc<Project>> {
        self.delete_old()?;
        let place = self.people.begin(owner, name, |file| self.file(file).exists())?;
        let project = self.load(&place)?;
        project.memory.is_asked();
        Ok(project)
    }

    /// Opens a project for somebody who has found it. What they may do in it is for [`Place::allow`].
    pub fn enter(&self, place: &Place) -> Result<Arc<Project>> {
        let project = self.reach(place)?;
        project.memory.is_asked();
        Ok(project)
    }

    /// The same for what goes on by itself, and for whoever only listens: it doesn't stay open for them.
    pub fn reach(&self, place: &Place) -> Result<Arc<Project>> {
        self.people.is_there(place.id).map_err(|e| if place.role == Role::Outside { no_project(&place.name) } else { e })?;
        if let Some(project) = self.is_open(&place.file) {
            return Ok(project);
        }
        // Without its file, an empty one would take its place.
        if !self.file(&place.file).exists() {
            return Err(no_project(&place.name));
        }
        self.load(place)
    }

    /// Whether something of this size can come into a project. On a hub for others the room belongs to whoever has the
    /// project, so that nobody fills the disk of all.
    pub fn has_room(&self, place: &Place, size: usize) -> Result<()> {
        if self.origin().is_none() {
            return Ok(());
        }
        let free = db::free(&self.dir)?;
        let most = most_room(free);
        // One that was taken off needs its room until nothing of it is left.
        let own: Vec<String> = self.people.read(|db| Ok(db.prepare_cached("SELECT file FROM projects WHERE owner = ?1")?.query_map((&place.owner,), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?))?;
        let used: u64 = own.iter().map(|file| self.weight(file)).sum();
        let memory = self.memory(place);
        *memory.left.lock() = Some(most.saturating_sub(used));
        if fits(used, size, free) {
            memory.bytes.fetch_add(size as u64, Ordering::Relaxed);
            return Ok(());
        }
        Err(err!("no_room", "The projects of {} take {} MB, and at most {} are possible right now.", place.owner, used >> 20, most >> 20)
            .status(507)
            .next("Nothing that is there is lost, but nothing large comes in. Deleting files and landing that still works. Keep large files out of the project: what no work needs any more goes after two weeks."))
    }

    /// Whether a computer runs something for a project here, and will soon say how it went.
    pub(crate) fn is_busy(&self) -> bool {
        self.open.is_busy()
    }

    fn weight(&self, file: &str) -> u64 {
        let bytes = &self.open.memory(file).bytes;
        if bytes.load(Ordering::Relaxed) == 0 {
            bytes.store(self.dir.parent().map_or(0, |dir| care::weight(dir, file)), Ordering::Relaxed);
        }
        bytes.load(Ordering::Relaxed)
    }

    /// What stays of a project while nobody has it open.
    pub fn memory(&self, place: &Place) -> Arc<Memory> {
        self.open.memory(&place.file)
    }

    /// Closes the projects that nobody has asked for in this time. On somebody's own computer one that is also elsewhere
    /// stays open, because what others push there has to arrive without anybody asking.
    pub fn close(&self, quiet: Duration) {
        self.open.close(quiet, |project| !self.stays(project) && project.busy.load(Ordering::Relaxed) == 0);
    }

    fn stays(&self, project: &Project) -> bool {
        self.origin().is_none() && !project.memory.off.load(Ordering::Relaxed) && project.policy().mirror.is_some()
    }

    /// Whether it is only open until what goes on by itself is done.
    pub(crate) fn will_close(&self, name: &str) -> bool {
        self.is_open(name).is_some_and(|project| project.memory.is_quiet(QUIET) && !self.stays(&project))
    }

    /// Whether a project needs a new copy, something has failed that is to be tried again, or somebody is gone for
    /// whom something waits. Never while its history comes in: all of that would wait for it, and with it every
    /// other project.
    pub(crate) fn is_due(&self, name: &str) -> bool {
        let memory = self.open.memory(name);
        let is_time = memory.look_again.lock().is_some_and(|at| at <= Instant::now());
        let needs_care = || is_time || self.dir.parent().is_some_and(|dir| care::is_due(dir, name)) || !memory.failing.lock().is_empty();
        memory.is_ready().is_ok() && needs_care()
    }

    pub fn project(&self, name: &str) -> Result<Arc<Project>> {
        let project = self.reach_file(name)?;
        project.memory.is_asked();
        Ok(project)
    }

    /// [`Hub::reach`] for whoever only knows what the data are called.
    pub fn reach_file(&self, name: &str) -> Result<Arc<Project>> {
        if let Some(project) = self.is_open(name) {
            return Ok(project);
        }
        if !self.projects()?.iter().any(|p| p == name) {
            return Err(no_project(name));
        }
        self.load(&self.people.of_file(name)?)
    }

    /// The project, if it is open. Doesn't touch the disk.
    pub fn is_open(&self, name: &str) -> Option<Arc<Project>> {
        self.open.there(name)
    }

    /// Takes somebody out of a project: its owner whomever they want, everybody else only themselves.
    /// Their agents are out that second, what they were on is free, and what has landed stays.
    pub fn send_away(&self, place: &Place, by: &Caller, person: &str) -> Result<()> {
        if person != by.name {
            place.allow(Need::Own)?;
        }
        let project = self.enter(place)?;
        if person != place.owner {
            // First, and also if they are out already: if something is in the way, they can still ask again, also
            // whoever leaves by themselves. Outside nobody could.
            project.let_go(person)?;
        }
        self.people.send_away(place, person)?;
        // And what came in between. Nothing comes after it: see `Ctx::once`.
        project.let_go(person)
    }

    /// The hub has gone back in time, and the owner says who may still be in a project: see [`People::went_back`].
    pub fn looked(&self, place: &Place, by: &Caller, stay: &BTreeSet<String>, is_open: bool) -> Result<()> {
        // Somebody may have a page from before open.
        if !place.unsure {
            return Ok(());
        }
        while !self.people.looked(place, stay, is_open)? {
            for person in self.people.team(place.id)?.iter().filter(|person| **person != place.owner && !stay.contains(*person)) {
                self.send_away(place, by, person)?;
            }
        }
        Ok(())
    }

    /// Whatever is talking to other computers right now stops, and so does what Git works out for a clone.
    pub fn stop(&self) {
        for project in self.open.all() {
            project.clones.stop.store(true, Ordering::Relaxed);
            if let Some((_, mirror)) = &*project.mirror.lock() {
                mirror.stop();
            }
        }
    }

    /// Whether an error comes from damaged data. A page may be the first that comes across them, so
    /// the project knows it from then on.
    pub fn is_damage(&self, place: &Place, error: &Error) -> bool {
        let is_damaged = db::is_damaged(error);
        if is_damaged && let Some(project) = self.is_open(&place.file) {
            project.went("reading", &Err(error.clone()));
        }
        is_damaged
    }

    /// When the last good copy of a project was made.
    pub fn copied(&self, place: &Place) -> Option<Millis> {
        care::copied(self.dir.parent()?, &place.file)
    }

    /// A person wants the last good copy of a damaged project, and the hub begins again for it.
    pub fn go_back(&self, place: &Place) -> Result<()> {
        match self.enter(place) {
            Ok(project) if !project.is_damaged() => return Err(err!("not_damaged", "This project is well.").status(409)),
            Err(e) if !db::is_damaged(&e) => return Err(e),
            _ => care::go_back(self.dir.parent().unwrap_or(&self.dir), &place.file)?,
        }
        self.goes_back.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn goes_back(&self) -> bool {
        self.goes_back.load(Ordering::Relaxed)
    }

    fn load(&self, place: &Place) -> Result<Arc<Project>> {
        if self.is_open(&place.file).is_none() {
            self.close(QUIET);
        }
        self.open.reach(&place.file, |memory| {
            // Once more, now that nobody can delete it in this moment: an empty one would take its place.
            self.people.is_there(place.id)?;
            let project = Project::open_with(memory, &place.name, &self.file(&place.file))?;
            project.list(&self.people, place.id, &place.owner)?;
            Ok(project)
        })
    }

    /// Data that are there without a word about whose they are belong to whoever has this computer.
    pub fn adopt(&self) -> Result<()> {
        self.projects()?.iter().try_for_each(|file| self.people.of_file(file).map(drop))
    }

    /// The same, first those whose copy is oldest. A hub that sleeps a lot never gets through all of them at once.
    pub(crate) fn by_age(&self) -> Result<Vec<String>> {
        let mut names = self.projects()?;
        names.sort_by_cached_key(|name| self.dir.parent().and_then(|dir| care::copied(dir, name)));
        Ok(names)
    }

    /// What the data of all projects are called that are on the hub.
    pub fn projects(&self) -> Result<Vec<String>> {
        let mut names = vec![];
        for entry in std::fs::read_dir(&self.dir)? {
            names.extend(entry?.file_name().to_str().and_then(|name| name.strip_suffix(".db")).map(String::from));
        }
        names.sort_unstable();
        let gone: BTreeSet<String> = self.people.read(|db| Ok(db.prepare_cached("SELECT file FROM projects WHERE gone IS NOT NULL")?.query_map((), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?))?;
        names.retain(|name| !gone.contains(name));
        Ok(names)
    }
}

impl Project {
    /// Everything that HTTP does, without HTTP. It never waits: if there is nothing yet, `until` in
    /// the answer says when to ask again.
    pub fn call(&self, who: &Caller, id: &str, call: &Call, desk: Option<&Desk>, blobs: &Blobs) -> Result<Answer> {
        self.answer(who, id, call, desk, blobs, false)
    }

    /// The same for a call that was made while the hub was away. Whoever made it may be gone, so what comes of it
    /// is news, and it only fails if it can work another time.
    pub fn call_late(&self, who: &Caller, id: &str, call: &Call, desk: Option<&Desk>, blobs: &Blobs) -> Result<Answer> {
        self.answer(who, id, call, desk, blobs, true)
    }

    fn answer(&self, who: &Caller, id: &str, call: &Call, desk: Option<&Desk>, blobs: &Blobs, late: bool) -> Result<Answer> {
        let command = call.command();
        if command.is(Mark::Person) && !who.person {
            return Err(err!("only_people", "Only people can use {}.", command.name).status(403));
        }
        let keeper = matches!(call, Call::Keep(keep) if keep.moment.is_none());
        let who = &self.meet(who, !keeper)?;
        let ctx = Ctx { project: self, who, id, late };
        let (held, refused) = match desk.map(|desk| desk::take(&ctx, desk, blobs)).transpose() {
            // Without the files, or with what is missing, it comes again.
            Err(e) if late && is_answer(&e) && !["unknown_snapshot", "missing_object", "overtaken"].iter().any(|code| e.is(code)) => (None, Some(e)),
            held => (held?, None),
        };
        if keeper && held.as_ref().is_some_and(|held| held.is_news()) {
            // Somebody has edited something, so they are there.
            self.memory.is_asked();
            self.meet(who, true)?;
        }
        if keeper && who.person {
            taken::follow(&ctx)?;
        }
        if let Some(desk) = desk {
            mind::read(&ctx, &desk.read)?;
        }
        let base = self.read(|view| Ok(work::current(view, &who.name)?.map(|w| w.base)))?;
        let found = match desk {
            _ if let Some(e) = refused => Err(e),
            // What somebody said gets there also without the lines that it points at.
            None if late && command.is(Mark::Desk) && !matches!(call, Call::Say(_)) => Err(err!("unknown_snapshot", "The hub doesn't know any more what the files were made from.").status(409).next("They are as they were in your directory: ask again.")),
            _ => ctx.run(call, desk),
        };
        let found = found.map_err(|error| match &held {
            // Whoever hears that there is nothing to land has to know what was left out.
            Some(held) if !held.left_out.is_empty() && error.is("nothing_to_land") => error.first(format!("The hub can't take these from your directory, so see to that first: {}.", some(not_saved(held), 5))),
            _ => error,
        });
        let Found { mut reply, until } = if late { ctx.tell_late(call, found)?.into() } else { found? };
        // The command is done. Whatever goes wrong with telling others must not take its answer away.
        // A save may have brought in what they no longer merge with.
        if (held.as_ref().is_some_and(|held| held.is_news()) || matches!(call, Call::Save(_))) && reply.get("landed").is_none() {
            _ = near::watch(&ctx).and_then(|()| show::points::remind(&ctx));
        }
        let mut answer = Answer { reply: Reply::default(), desk: None, blobs: vec![], until };
        if let (Some(held), Some(desk)) = (held, desk) {
            let (to, blobs) = self.read(|view| {
                let to = desk::place(view, &who.name, &held, desk)?;
                let blobs = desk::contents(view, &to)?;
                Ok((to, blobs))
            })?;
            // Nobody reads what a hook gets, but `init` says what the import had to leave out.
            if !matches!(call, Call::Keep(_)) {
                reply.put("not_saved", not_saved(&held));
            }
            _ = running::hints(&ctx, &held, &to);
            (answer.desk, answer.blobs) = (Some(to), blobs);
        }
        // A keeper has no head, and nobody reads what it is told.
        if !keeper {
            _ = mind::outdated(&ctx, base);
            let wants_news = match call {
                Call::Keep(keep) => keep.moment != Some(Moment::End) || !reply.is_empty(),
                _ => !late,
            };
            if wants_news {
                // Whoever waits is only woken by news, and then the waiting is over.
                let news = talk::news(&ctx, (!answer.until.is_empty()).then_some(call))?;
                if !news.is_empty() {
                    answer.until.clear();
                }
                reply.put("news", news);
                let is_team = |view: &View| Ok(talk::here(view)?.iter().any(|name| *name != who.name));
                // The same call once more, because its answer got lost, gets the same.
                let is_new = self.memory.team_told.lock().get(&who.name).is_none_or(|told| !id.is_empty() && told == id);
                if is_new && answer.until.is_empty() && !who.person && self.read(is_team)? {
                    self.memory.team_told.lock().insert(who.name.clone(), id.into());
                    reply.put("team_rules", work::TEAM_RULES);
                }
            }
        }
        answer.reply = reply;
        Ok(answer)
    }

    /// Somebody has waited as long as they can, and it isn't known yet how it went. What was held back
    /// so that it doesn't end the waiting comes now.
    pub fn waited(&self, who: &Caller, id: &str, answer: &mut Answer) -> Result<()> {
        if !answer.until.is_empty() {
            answer.reply.put("news", talk::news(&Ctx { project: self, who, id, late: false }, None)?);
        }
        Ok(())
    }

    /// The rules with some of them changed, if this hub can keep them.
    pub fn rules_with(&self, rules: &Policy, set: &Map<String, Value>) -> Result<Policy> {
        let rules = rules.with(set)?;
        // Whoever breaks into it has nowhere to go: it reaches nothing but its own address.
        if self.is_for_others() && rules.mirror.is_some() && set.contains_key("mirror") {
            return Err(err!("not_here", "This hub sends nothing to other places.").next("Whoever wants the project on GitHub too does that from their own computer: it can be cloned with git if it is public, and pushed from there."));
        }
        Ok(rules)
    }

    /// The rules as a person reads them, with the checks that the project came with.
    pub fn rules(&self) -> Result<Arc<Policy>> {
        checking::find(self)?;
        Ok(self.policy())
    }

    /// Changes them for somebody who has read all of it on the site: `seen` is the [`mark`] of the ones it showed.
    pub fn change_rules(&self, who: &Caller, set: &Map<String, Value>, seen: Option<Hash>) -> Result<()> {
        let who = self.meet(who, true)?;
        self.change_policy(&who.name, |now| {
            if seen != Some(mark(now)) {
                return Err(err!("moved", "The rules have changed since you opened this page.").status(409).next("Load the page again, then decide."));
            }
            self.rules_with(now, set)
        })
    }

    /// What a person does on the website. Nobody reads the reply there, so their
    /// news waits for a call that is read.
    pub fn on_the_site(&self, who: &Caller, call: &Call) -> Result<Reply> {
        let who = &self.meet(who, true)?;
        let ctx = Ctx { project: self, who, id: "", late: false };
        match call {
            Call::Say(a) => talk::send(&ctx, a),
            _ => Ok(ctx.run(call, None)?.reply),
        }
    }
}

/// Others have another one.
pub fn mark(rules: &Policy) -> Hash {
    Hash::of(&serde_json::to_vec(rules).unwrap_or_default())
}

fn not_saved(held: &desk::Held) -> Vec<String> {
    let mut paths: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    held.left_out.iter().for_each(|(path, why)| paths.entry(why).or_default().push(short(path, 300)));
    paths.into_iter().map(|(why, paths)| format!("{}: {why}", some(paths, 5))).collect()
}

impl Ctx<'_> {
    fn run(&self, call: &Call, desk: Option<&Desk>) -> Result<Found> {
        Ok(match call {
            Call::Start(a) => return work::start(self, a),
            Call::Say(a) => talk::send(self, a)?,
            Call::Land(a) => return landing::land(self, a),
            Call::Undo(a) => return work::undo(self, a),
            Call::Save(a) => work::save(self, a)?,
            Call::Task(a) => tasks::task(self, a)?,
            Call::Review(a) => reviews::review(self, a)?,
            Call::Show(a) => {
                // Asked before, or what lands between the two ends the waiting with the old answer.
                let until = landing::asked_again(self, a)?;
                return Ok(Found { reply: show::show(self, a)?, until });
            }
            Call::Recall(_) => mind::recall(self)?,
            Call::Import(a) => mirror::import(self, a, desk)?,
            Call::TakeOver(a) => mirror::take_over(self, a)?,
            Call::Forget(a) => forget::forget(self, a)?,
            Call::Keep(a) => mind::moment(self, a)?,
            Call::Policy(a) => {
                checking::find(self.project)?;
                if let Some(set) = &a.set {
                    self.project.change_policy(&self.who.name, |policy| self.project.rules_with(policy, set))?;
                }
                let mut policy = Policy::clone(&self.project.policy());
                if let Some(mirror) = &mut policy.mirror {
                    mirror.remote = knujia_git::without_password(&mirror.remote);
                }
                let own: Vec<String> = self.project.read(rules::all)?.iter().map(|rule| format!("{} ({})", rule.text, rule.by)).collect();
                reply! { "policy": serde_json::to_value(policy)?, "rules": own, "trouble": self.project.not_mirrored(), "reason": self.project.refusal() }
            }
        }
        .into())
    }

    /// What came of a call that nobody waits for: only what its agent, or whoever goes on with its work, has to know.
    fn tell_late(&self, call: &Call, found: Result<Found>) -> Result<Reply> {
        let what = match call {
            Call::Land(a) => format!("land \"{}\"", short(&a.summary, 80)),
            Call::Say(a) => format!("say \"{}\"", short(&a.text, 80)),
            Call::Task(a) => format!("task \"{}\"", short(&a.title.clone().or(a.task.map(|id| id.to_string())).unwrap_or_default(), 80)),
            _ => call.command().name.into(),
        };
        let mut about = "";
        let (reply, came) = match found {
            // What is missing may still be there, and comes with the next try.
            Err(e) if !is_answer(&e) || e.is("missing_object") => return Err(e),
            Err(e) => (Reply::default(), Some(format!("{} {}", e.message, e.next.join(" ")))),
            Ok(Found { reply, .. }) => {
                let landed = reply.get("landed").and_then(Value::as_str).map(|id| format!("it is on trunk as {id}."));
                // How it goes with what is in line comes by itself.
                // A save brings trunk in only when somebody is there. So this is one whose answer got lost.
                if ["not_landed", "collides", "new_on_trunk", "to_settle"].iter().any(|key| reply.get(key).is_some()) {
                    about = landing::LATE;
                }
                let is_open = !about.is_empty() || reply.get("not_given").is_some() || matches!(call, Call::Task(_));
                let came = landed.or_else(|| is_open.then(|| render(&reply.clone().into())));
                (reply, came)
            }
        };
        if let Some(came) = came {
            let task = self.project.read(|view| Ok(work::current(view, &self.who.name)?.and_then(|w| w.task)))?;
            let text = format!("From when the hub was away, {what}: {}", came.trim());
            self.step("told", |ctx| ctx.commit(|tx| talk::tell_about(tx, &[&self.who.name], about.into(), &text, task).map(|()| Reply::default())))?;
        }
        Ok(reply)
    }

    /// Something else that the same call does, and also only once.
    pub fn step<T>(&self, name: &str, f: impl FnOnce(&Ctx) -> Result<T>) -> Result<T> {
        let id = if self.id.is_empty() { String::new() } else { format!("{}, {name}", self.id) };
        f(&Ctx { id: &id, ..*self })
    }

    /// The transaction that does what a command is for. If the same call did it before and only its
    /// answer got lost, that answer comes again, and nothing happens twice.
    pub fn commit(&self, f: impl FnOnce(&Tx) -> Result<Reply>) -> Result<Reply> {
        let done = self.try_commit(|tx| f(tx).map(Some))?;
        done.ok_or_else(|| err!("internal", "A command did nothing.").status(500))
    }

    /// The same for something that may not be possible yet.
    pub fn try_commit(&self, f: impl FnOnce(&Tx) -> Result<Option<Reply>>) -> Result<Option<Reply>> {
        self.project.write(|tx| self.once(tx, f))
    }

    /// The same for something that is worked out before, as in [`Project::change`].
    pub fn settle<P>(&self, work_out: impl Fn(&View) -> Result<P>, write: impl Fn(&Tx, P) -> Result<Option<Reply>>) -> Result<Reply> {
        // After the first time there may be nothing left to work out.
        if let Some(known) = self.project.read(|view| self.known(view))? {
            return Ok(known);
        }
        self.project.change(work_out, |tx, plan| self.once(tx, |tx| write(tx, plan)))
    }

    /// What the same call was answered before.
    pub fn known(&self, view: &View) -> Result<Option<Reply>> {
        if self.id.is_empty() {
            return Ok(None);
        }
        let known: Option<String> = view.value("SELECT reply FROM calls WHERE agent = ?1 AND id = ?2", (&self.who.name, self.id))?;
        known.map(|known| Ok(serde_json::from_str::<Value>(&known)?.into())).transpose()
    }

    /// Every command writes in here. It may have waited for that while somebody was sent away, and since then others
    /// have what was theirs.
    pub fn once(&self, tx: &Tx, f: impl FnOnce(&Tx) -> Result<Option<Reply>>) -> Result<Option<Reply>> {
        if !self.project.has_in_it(&self.who.owner)? {
            return Err(stranger());
        }
        if let Some(known) = self.known(tx)? {
            return Ok(Some(known));
        }
        let reply = f(tx)?;
        if let Some(reply) = reply.as_ref().filter(|_| !self.id.is_empty()) {
            let text = serde_json::to_string(reply)?;
            tx.run("INSERT INTO calls (agent, id, reply, at) VALUES (?1, ?2, ?3, ?4)", (&self.who.name, self.id, text, knujia_core::time::now()))?;
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn however_many_fill_their_room_the_last_of_the_disk_is_never_taken() {
        let mut free = 12 * MOST_ROOM;
        for _ in 0..100 {
            free -= most_room(free);
        }
        assert!(free > 0 && most_room(free) < 1 << 20);
        let mut free = 12 * MOST_ROOM;
        (0..12).for_each(|_| free -= most_room(free));
        assert!(most_room(free) > MOST_ROOM / 10, "the thirteenth still gets {} MB", most_room(free) >> 20);
    }

    #[test]
    fn nobody_is_locked_out_because_others_fill_the_disk() {
        let (used, free) = (MOST_ROOM / 10 * 9, 3 * MOST_ROOM);
        assert!(used > most_room(free) / 10 * 11);
        assert!(fits(used, 1000, free) && fits(MOST_ROOM * 2, 1000, free) && !fits(used, SMALL, free), "what is small still comes in");
        assert!(!fits(COPIES * MOST_ROOM, 1000, u64::MAX), "but not for ever");
        assert!(!fits(used, 1000, db::SPARE / 40) && fits(1000, 1000, db::SPARE / 40), "the last of it is for those who have little");
        assert!(!fits(MOST_ROOM - 1, SMALL, u64::MAX), "one large call doesn't jump over the edge");
    }
}
