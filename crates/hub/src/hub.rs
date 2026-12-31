//! Every call goes through here: the edits come in, the command does its work, and the directory
//! gets what it should hold.

use crate::people::{People, Place, no_project};
use crate::project::{Project, Tx, View};
use crate::{Topic, care, checking, db, desk, landing, mind, mirror, near, reviews, show, taken, talk, tasks, work};
use knujia_core::commands::{Call, Mark, Moment};
use knujia_core::policy::Policy;
use knujia_core::reply::{Reply, short, some};
use knujia_core::time::Millis;
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Error, Hash, Result, err, reply};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

pub struct Hub {
    dir: PathBuf,
    pub people: Arc<People>,
    /// The projects that somebody has used since the hub started. One that is damaged doesn't
    /// bother the others.
    open: Mutex<BTreeMap<String, Arc<Project>>>,
    goes_back: AtomicBool,
    origin: OnceLock<String>,
}

/// Who calls. The server knows it from their token, except for the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caller {
    pub name: String,
    /// The username of whoever it belongs to. A person belongs to themselves.
    pub owner: String,
    /// In a call: only if it has named one. After [`Project::meet`]: the last one that it has named.
    pub model: String,
    /// What the program it runs in calls the conversation, or nothing.
    pub session: String,
    pub person: bool,
}

impl Caller {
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
        let people = Arc::new(People::open_or_mend(&home.join("hub/hub.db"), &home.join("hub/backups/hub.db"))?);
        Ok(Hub { dir, people, open: Mutex::default(), goes_back: AtomicBool::new(false), origin: OnceLock::new() })
    }

    /// Where people and programs find a hub that is for others, such as `https://knujia.com`. One on somebody's own
    /// computer has none.
    pub fn origin(&self) -> Option<&str> {
        self.origin.get().map(String::as_str)
    }

    pub(crate) fn set_origin(&self, origin: &str) {
        _ = self.origin.set(origin.into());
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.db"))
    }

    /// A new project of whoever has this computer.
    pub fn create(&self, name: &str) -> Result<Arc<Project>> {
        self.begin(&self.people.home("")?, name)
    }

    pub fn begin(&self, owner: &str, name: &str) -> Result<Arc<Project>> {
        let place = self.people.begin(owner, name, |file| self.file(file).exists())?;
        self.load(&place)
    }

    /// Opens a project for somebody who has found it. What they may do in it is for [`Place::allow`].
    pub fn enter(&self, place: &Place) -> Result<Arc<Project>> {
        if let Some(project) = self.is_open(&place.file) {
            return Ok(project);
        }
        // Without its file, an empty one would take its place.
        if !self.file(&place.file).exists() {
            return Err(no_project(&place.name));
        }
        self.load(place)
    }

    pub fn project(&self, name: &str) -> Result<Arc<Project>> {
        if let Some(project) = self.open.lock().get(name) {
            return Ok(project.clone());
        }
        if !self.projects()?.iter().any(|p| p == name) {
            return Err(no_project(name));
        }
        self.load(&self.people.of_file(name)?)
    }

    /// The project, if somebody has used it since the hub started. Doesn't touch the disk.
    pub fn is_open(&self, name: &str) -> Option<Arc<Project>> {
        self.open.lock().get(name).cloned()
    }

    /// Whatever is talking to other computers right now stops.
    pub fn stop(&self) {
        let open: Vec<_> = self.open.lock().values().cloned().collect();
        open.iter().filter_map(|project| project.mirror.lock().clone()).for_each(|(_, mirror)| mirror.stop());
    }

    /// Whether an error comes from damaged data. A page may be the first that comes across them, so
    /// the project knows it from then on.
    pub fn is_damage(&self, name: &str, error: &Error) -> bool {
        let is_damaged = db::is_damaged(error);
        if is_damaged && let Some(project) = self.is_open(name) {
            project.went("reading", &Err(error.clone()));
        }
        is_damaged
    }

    /// When the last good copy of a project was made.
    pub fn copied(&self, name: &str) -> Option<Millis> {
        care::copied(self.dir.parent()?, name)
    }

    /// A person wants the last good copy of a damaged project, and the hub begins again for it.
    pub fn go_back(&self, name: &str) -> Result<()> {
        match self.project(name) {
            Ok(project) if !project.is_damaged() => return Err(err!("not_damaged", "This project is well.").status(409)),
            Err(e) if !db::is_damaged(&e) => return Err(e),
            _ => care::go_back(self.dir.parent().unwrap_or(&self.dir), name)?,
        }
        self.goes_back.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn goes_back(&self) -> bool {
        self.goes_back.load(Ordering::Relaxed)
    }

    fn load(&self, place: &Place) -> Result<Arc<Project>> {
        let mut open = self.open.lock();
        if let Some(project) = open.get(&place.file) {
            return Ok(project.clone());
        }
        let project = Project::open(&place.name, &self.file(&place.file))?;
        project.list(&self.people, place.id, &place.owner)?;
        open.insert(place.file.clone(), project.clone());
        Ok(project)
    }

    /// What the data of all projects are called.
    pub fn projects(&self) -> Result<Vec<String>> {
        let mut names = vec![];
        for entry in std::fs::read_dir(&self.dir)? {
            names.extend(entry?.file_name().to_str().and_then(|name| name.strip_suffix(".db")).map(String::from));
        }
        names.sort_unstable();
        Ok(names)
    }
}

impl Project {
    /// Everything that HTTP does, without HTTP. It never waits: if there is nothing yet, `until` in
    /// the answer says when to ask again.
    pub fn call(&self, who: &Caller, id: &str, call: &Call, desk: Option<&Desk>, blobs: &Blobs) -> Result<Answer> {
        let command = call.command();
        if command.is(Mark::Person) && !who.person {
            return Err(err!("only_people", "Only people can use {}.", command.name).status(403));
        }
        let keeper = matches!(call, Call::Keep(keep) if keep.moment.is_none());
        let who = &self.meet(who, !keeper)?;
        let ctx = Ctx { project: self, who, id };
        let held = desk.map(|desk| desk::take(&ctx, desk, blobs)).transpose()?;
        if keeper && held.as_ref().is_some_and(|held| held.is_news) {
            // Somebody has edited something, so they are there.
            self.meet(who, true)?;
        }
        if keeper && who.person {
            taken::follow(&ctx)?;
        }
        if let Some(desk) = desk {
            mind::read(&ctx, &desk.read)?;
        }
        let base = self.read(|view| Ok(work::current(view, &who.name)?.map(|w| w.base)))?;
        let Found { mut reply, until } = ctx.run(call, desk).map_err(|error| match &held {
            // Whoever hears that there is nothing to land has to know what was left out.
            Some(held) if !held.left_out.is_empty() && error.is("nothing_to_land") => error.first(format!("The hub can't take these from your directory, so see to that first: {}.", some(not_saved(held), 5))),
            _ => error,
        })?;
        // The command is done. Whatever goes wrong with telling others must not take its answer away.
        // A save may have brought in what they no longer merge with.
        if (held.as_ref().is_some_and(|held| held.is_news) || matches!(call, Call::Save(_))) && reply.get("landed").is_none() {
            _ = near::watch(&ctx);
        }
        let mut answer = Answer { reply: Reply::default(), desk: None, blobs: vec![], until };
        if let (Some(held), Some(desk)) = (held, desk) {
            let (to, blobs) = self.read(|view| {
                let to = desk::place(view, &who.name, &held, desk)?;
                let blobs = desk::contents(view, &to)?;
                Ok((to, blobs))
            })?;
            if !command.is(Mark::Internal) {
                reply.put("not_saved", not_saved(&held));
            }
            (answer.desk, answer.blobs) = (Some(to), blobs);
        }
        // A keeper has no head, and nobody reads what it is told.
        if !keeper {
            _ = mind::outdated(&ctx, base);
            let wants_news = match call {
                Call::Keep(keep) => keep.moment != Some(Moment::End) || !reply.is_empty(),
                _ => true,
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
                let is_new = self.team_told.lock().get(&who.name).is_none_or(|told| !id.is_empty() && told == id);
                if is_new && answer.until.is_empty() && !who.person && self.read(is_team)? {
                    self.team_told.lock().insert(who.name.clone(), id.into());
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
            answer.reply.put("news", talk::news(&Ctx { project: self, who, id }, None)?);
        }
        Ok(())
    }

    /// What a person does on the website. Nobody reads the reply there, so their
    /// news waits for a call that is read.
    pub fn on_the_site(&self, who: &Caller, call: &Call) -> Result<Reply> {
        let who = &self.meet(who, true)?;
        let ctx = Ctx { project: self, who, id: "" };
        match call {
            Call::Say(a) => talk::send(&ctx, a),
            _ => Ok(ctx.run(call, None)?.reply),
        }
    }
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
            Call::Keep(a) => mind::moment(self, a)?,
            Call::Policy(a) => {
                checking::find(self.project)?;
                if let Some(set) = &a.set {
                    self.project.change_policy(&self.who.name, |policy| policy.with(set))?;
                }
                let mut policy = Policy::clone(&self.project.policy());
                if let Some(mirror) = &mut policy.mirror {
                    mirror.remote = knujia_git::without_password(&mirror.remote);
                }
                reply! { "policy": serde_json::to_value(policy)?, "trouble": self.project.not_mirrored(), "reason": self.project.refusal() }
            }
        }
        .into())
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

    pub fn once(&self, tx: &Tx, f: impl FnOnce(&Tx) -> Result<Option<Reply>>) -> Result<Option<Reply>> {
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
