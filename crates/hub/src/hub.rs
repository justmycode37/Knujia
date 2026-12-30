//! Every call goes through here: the edits come in, the command does its work, and the directory
//! gets what it should hold.

use crate::project::{Project, Tx, View};
use crate::{Topic, desk, landing, mind, notes, promises, reviews, show, talk, tasks, work};
use knujia_core::commands::{Call, Mark};
use knujia_core::reply::Reply;
use knujia_core::wire::{Blobs, Desk, Move};
use knujia_core::{Hash, Result, err, fail};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Hub {
    dir: PathBuf,
    /// The projects that somebody has used since the hub started. One that is damaged doesn't
    /// bother the others.
    open: Mutex<BTreeMap<String, Arc<Project>>>,
}

/// Who calls. The server knows it from their token.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caller {
    pub name: String,
    pub model: String,
    /// What the program it runs in calls the conversation, or nothing.
    pub session: String,
    pub person: bool,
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
    /// There was nothing yet. Whoever has time calls again when one of these rings.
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
        Ok(Hub { dir, open: Mutex::default() })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.db"))
    }

    pub fn create(&self, name: &str) -> Result<Arc<Project>> {
        let ok = (1..=60).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c)) && name.as_bytes()[0].is_ascii_alphanumeric();
        if !ok {
            fail!("bad_name", "A project's name has up to 60 small letters, digits, dots, dashes and underscores.");
        }
        if self.file(name).exists() {
            return Err(err!("exists", "There is a project \"{name}\" already.").status(409));
        }
        self.load(name)
    }

    pub fn project(&self, name: &str) -> Result<Arc<Project>> {
        if let Some(project) = self.open.lock().get(name) {
            return Ok(project.clone());
        }
        if !self.projects()?.iter().any(|p| p == name) {
            return Err(err!("no_project", "There is no project \"{name}\".").status(404));
        }
        self.load(name)
    }

    fn load(&self, name: &str) -> Result<Arc<Project>> {
        let mut open = self.open.lock();
        if let Some(project) = open.get(name) {
            return Ok(project.clone());
        }
        let project = Arc::new(Project::open(name, &self.file(name))?);
        open.insert(name.into(), project.clone());
        Ok(project)
    }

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
        let ctx = Ctx { project: self, who, id };
        let keeper = matches!(call, Call::Keep(keep) if keep.moment.is_none());
        self.meet(who, !keeper)?;
        let held = desk.map(|desk| desk::take(&ctx, desk, blobs)).transpose()?;
        if keeper && held.as_ref().is_some_and(|held| held.is_news) {
            // Somebody has edited something, so they are there.
            self.meet(who, true)?;
        }
        if let Some(desk) = desk {
            mind::read(&ctx, &desk.read)?;
        }
        let Found { mut reply, until } = ctx.run(call)?;
        let mut answer = Answer { reply: Reply::default(), desk: None, blobs: vec![], until };
        if let Some(held) = held {
            let (to, blobs) = self.read(|view| {
                let to = desk::place(view, &who.name, &held)?;
                let blobs = desk::contents(view, &to)?;
                Ok((to, blobs))
            })?;
            if !command.is(Mark::Internal) {
                reply.put("not_saved", held.left_out.iter().map(|(path, why)| format!("{path}: {why}")).collect::<Vec<_>>());
            }
            reply.put("changed_for_you", mind::outdated(&ctx, held.tree, to.tree)?);
            (answer.desk, answer.blobs) = (Some(to), blobs);
        }
        if !command.is(Mark::Internal) {
            reply.put("news", talk::news(&ctx)?);
        }
        answer.reply = reply;
        Ok(answer)
    }
}

impl Ctx<'_> {
    fn run(&self, call: &Call) -> Result<Found> {
        Ok(match call {
            Call::Start(a) => return work::start(self, a),
            Call::Say(a) => return talk::say(self, a),
            Call::Save(a) => work::save(self, a)?,
            Call::Land(a) => landing::land(self, a)?,
            Call::Undo(a) => work::undo(self, a)?,
            Call::Promise(a) => promises::promise(self, a)?,
            Call::Task(a) => tasks::task(self, a)?,
            Call::Review(a) => reviews::review(self, a)?,
            Call::Show(a) => show::show(self, a)?,
            Call::Note(a) => notes::note(self, a)?,
            Call::Recall(_) => mind::recall(self)?,
            Call::Keep(_) => Reply::default(),
            Call::Policy(_) | Call::BringIn(_) | Call::SendHome(_) | Call::Preview(_) | Call::Import(_) => {
                fail!("not_built", "{} comes with one of the next landings.", call.command().name)
            }
        }
        .into())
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
        self.project.change(work_out, |tx, plan| self.once(tx, |tx| write(tx, plan)))
    }

    fn once(&self, tx: &Tx, f: impl FnOnce(&Tx) -> Result<Option<Reply>>) -> Result<Option<Reply>> {
        if self.id.is_empty() {
            return f(tx);
        }
        let known: Option<String> = tx.value("SELECT reply FROM calls WHERE agent = ?1 AND id = ?2", (&self.who.name, self.id))?;
        if let Some(known) = known {
            return Ok(Some(serde_json::from_str::<Value>(&known)?.into()));
        }
        let reply = f(tx)?;
        if let Some(reply) = &reply {
            let text = serde_json::to_string(reply)?;
            tx.run("INSERT INTO calls (agent, id, reply, at) VALUES (?1, ?2, ?3, ?4)", (&self.who.name, self.id, text, knujia_core::time::now()))?;
        }
        Ok(reply)
    }
}
