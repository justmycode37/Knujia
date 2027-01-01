//! A project's life in Git: where it came from, and a repository that always has the newest trunk,
//! here and wherever the person wants it. Leaving Knujia is `git clone`.

use crate::hub::Ctx;
use crate::{landing, tasks, work};
use crate::project::{Project, Tx, View};
use crate::rows::{Change, ChangeKind, Json, Landing, Submission, TaskState, WorkState, Workspace};
use knujia_core::commands::{Import, OpenThere, TakeOver};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, Edits, NewObjects, Source, Tree, diff_trees, files};
use knujia_core::paths::{fold_name, is_secret, leading, runs_by_itself, tells_agents};
use knujia_core::reply::{Reply, some};
use knujia_core::wire::Desk;
use knujia_core::time::day;
use knujia_core::{Error, Hash, Result, err, fail, reply};
use knujia_git::{Arrived, Came, Commit, Incoming, Mirror, Origin, no_room};
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// So many changes go to Git at once.
const STEP: u32 = 200;
/// Under this name a change remembers the commit it came from.
pub const ORIGIN: &str = "origin";

/// Where a project's repository is, in the hub's data.
pub fn place(dir: &Path, project: &str) -> PathBuf {
    dir.join("git").join(format!("{project}.git"))
}

impl Project {
    /// What only a person can settle, so they hear it at once: what goes out is refused, or this
    /// computer isn't known there any more. A network that is gone comes back by itself.
    pub fn not_mirrored(&self) -> Option<String> {
        let code = self.memory.failing.lock().get("Git")?.1.code.clone();
        let place = knujia_git::place(&self.policy().mirror.as_ref()?.remote);
        Some(match &*code {
            "git_protected" => format!("{place} doesn't take anything new, because a rule there forbids it. Allow yourself to pass it in the settings there, and it goes on by itself."),
            "git_secret" => format!("{place} doesn't take anything new, because it has found a password or a key in it. Make that one invalid where it is from. Then {place} lets you say that it may pass."),
            "git_large" => format!("{place} doesn't take anything new, because a file is larger than it allows. That doesn't go away by itself, not even if the file is taken out. Ask one of your agents for help."),
            "git_workflow" => format!("{place} doesn't take anything new, because this computer may not change what runs there by itself. Sign in to {place} on it once more, with the right to do that, and it goes on by itself."),
            "git_refused" => format!("{place} doesn't take anything new. Ask one of your agents why: they can read its reason."),
            "git_sign_in" => format!("Nothing new gets to {place}: this computer isn't signed in there. Sign in, and it goes on by itself."),
            "other_history" => format!("Nothing goes to {place}: what is there is a different project."),
            _ => return None,
        })
    }

    /// The same in the words of whoever refuses it, for agents.
    pub fn refusal(&self) -> Option<String> {
        self.not_mirrored().and_then(|_| Some(self.memory.failing.lock().get("Git")?.1.message.clone()))
    }

    /// The project's repository, as its rules want it now.
    pub fn mirror(&self) -> Result<Arc<Mirror>> {
        // A project that comes from somebody's own hub may still have one.
        let rule = self.policy().mirror.clone().filter(|_| !self.is_for_others());
        let mut open = self.mirror.lock();
        if let Some((known, mirror)) = &*open
            && *known == rule
        {
            return Ok(mirror.clone());
        }
        let dir = place(&self.dir, &self.file);
        let mirror = Arc::new(Mirror::open_for(self.is_for_others(), &dir, rule.as_ref().map_or("main", |r| &r.branch), rule.as_ref().map(|r| &*r.remote))?);
        *open = Some((rule, mirror.clone()));
        Ok(mirror)
    }

    /// How much more may come from another repository: see [`crate::Hub::has_room`].
    fn room(&self) -> u64 {
        self.memory.left.lock().unwrap_or(u64::MAX)
    }

    /// Gives Git what has landed, and takes what people have pushed. Talks to the network if the
    /// project has a copy somewhere else, so it may take long.
    pub fn reflect(&self) -> Result<()> {
        let mirror = self.mirror()?;
        mirror.may_take(self.room());
        self.grow(&mirror)?;
        if let Some(commit) = mirror.exchange()? {
            self.take_in(&mirror, &commit)?;
        }
        Ok(())
    }

    fn grow(&self, mirror: &Mirror) -> Result<()> {
        loop {
            let added = self.read(|view| {
                let changes: Vec<Change> = view.all("WHERE id > ?1 ORDER BY id LIMIT ?2", (mirror.last(), STEP))?;
                let names = names(view)?;
                mirror.add(&changes.iter().map(|c| told(view, c, &names)).collect::<Result<Vec<_>>>()?, view)?;
                Ok(changes.len())
            })?;
            if added < STEP as usize {
                return Ok(());
            }
        }
    }

    /// What people have pushed goes the way of all work. One push after the other, because the
    /// next one builds on this one.
    fn take_in(&self, mirror: &Mirror, commit: &str) -> Result<()> {
        let mut given_up = None;
        let of_git = "json_extract(detail, '$.origin') IS NOT NULL";
        let last: Option<Submission> = self.read(|view| view.first(&format!("WHERE {of_git} ORDER BY id DESC LIMIT 1"), ()))?;
        if let Some(last) = last.filter(|s| s.state != Landing::Landed) {
            let done = self.read(|view| view.value::<i64>(&format!("SELECT 1 FROM changes WHERE task = ?1 AND {of_git}"), (last.task,)))?.is_some();
            let task = self.read(|view| last.task.map(|id| view.task(id)).transpose())?.filter(|_| !done);
            let is_newer = last.detail.get(ORIGIN).and_then(|origin| origin["commit"].as_str()) != Some(commit);
            match task {
                _ if last.state == Landing::Open => return Ok(()),
                // It didn't get through, and they have pushed something on top of it, maybe to repair it.
                Some(task) if task.state == TaskState::Open && is_newer => given_up = Some(task),
                Some(task) if matches!(task.state, TaskState::Open | TaskState::Taken) => return Ok(()),
                _ => {}
            }
            if !done && given_up.is_none() {
                // Somebody has decided against it. Git has to hear that trunk knows it, or it would
                // come again and again.
                let detail = [(ORIGIN.to_string(), last.detail.get(ORIGIN).cloned().unwrap_or_default())].into_iter().collect();
                let why = "It was decided not to take it over.";
                return self.write(|tx| landing::import(tx, &last.agent, tx.head()?.tree, tx.head()?.tree, &last.summary, why, detail)).map(drop);
            }
        }
        let Incoming { base, commit, objects } = self.read(|view| mirror.incoming(commit, view))?;
        self.change(
            |view| view.pack(objects.clone()),
            |tx, packed| {
                let detail = [(ORIGIN.to_string(), serde_json::to_value(&commit.origin)?)].into_iter().collect();
                if !tx.put(&packed)? {
                    return Ok(None);
                }
                if let Some(task) = &given_up {
                    tasks::cancel(tx, "", task, "Whoever pushed this has pushed something newer.")?;
                }
                landing::import(tx, &commit.author, base, commit.tree, &commit.summary, &commit.why, detail).map(Some)
            },
        )?;
        Ok(())
    }
}

/// In whose name changes go out, from which on, and which person here that is: the newest last.
type Names = Vec<(ChangeId, Option<String>, String)>;

fn names(view: &View) -> Result<Names> {
    let known: Option<Json<Names>> = view.value("SELECT value FROM settings WHERE key = 'names'", ())?;
    // Whoever has never changed it has had the same from the beginning.
    Ok(known.map_or_else(|| vec![(ChangeId(0), view.project.policy().mirror.as_ref().and_then(|mirror| mirror.person.clone()), String::new())], |known| known.0))
}

/// A name counts for what lands from now on. What is there has the name that it went out with, or a
/// mirror that was lost would grow back with other commits, and fit its remote no longer.
pub fn go_out_as(tx: &Tx, name: Option<&str>, by: &str) -> Result<()> {
    let mut names = names(tx)?;
    if names.last().is_none_or(|(_, now, _)| now.as_deref() != name) {
        names.push((ChangeId(tx.head()?.id.0 + 1), name.map(String::from), by.into()));
        tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('names', ?1)", (Json(&names),))?;
    }
    Ok(())
}

/// A change as Git gets to see it.
fn told(view: &View, c: &Change, names: &Names) -> Result<knujia_git::Change> {
    let origin: Option<Origin> = c.detail.get(ORIGIN).map(|origin| serde_json::from_value(origin.clone())).transpose()?;
    let reviewers = view.column("SELECT agent FROM reviews WHERE submission = ?1 AND verdict = 'approve' ORDER BY at", (c.submission,))?;
    let lent = names.iter().rfind(|(from, ..)| *from <= c.id).and_then(|(_, name, by)| Some((name.as_deref()?, by)));
    Ok(knujia_git::Change {
        id: c.id,
        tree: c.tree,
        // Whoever lends their name is the one who has it.
        author: lent.filter(|(_, by)| **by == c.agent).and_then(|(name, _)| name.split(" <").next()).unwrap_or(&c.agent).into(),
        person: view.agent(&c.agent)?.is_none_or(|agent| agent.person),
        on_behalf_of: lent.map(|(name, _)| name.into()),
        model: c.model.clone(),
        at: c.at,
        summary: c.summary.clone(),
        why: c.why.clone(),
        ruled_out: c.ruled_out.clone(),
        task: c.task,
        reviewers,
        origin,
    })
}

/// The project as it is in the middle of the import.
struct Inside<'a>(&'a Tx<'a>);

impl Source for Inside<'_> {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        self.0.tree(hash)
    }
    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        self.0.blob(hash)
    }
    fn size(&self, hash: Hash) -> Result<u64> {
        self.0.size(hash)
    }
}

/// How large the pack can be that a history is sent in.
const MOST_SENT: u64 = 4 << 30;

impl Project {
    /// Keeps a piece of a history until all of it is here, see [`import`].
    pub fn receive(&self, head: &str, at: u64, piece: &[u8]) -> Result<()> {
        if self.read(|view| view.head())?.id != ChangeId(1) {
            return Err(not_empty());
        }
        if at.saturating_add(piece.len() as u64) > MOST_SENT {
            return Err(err!("git_too_large", "This history is too large: it has more than {} GB.", MOST_SENT >> 30).status(413));
        }
        self.mirror()?.receive(head, at, piece)
    }
}

fn not_empty() -> Error {
    err!("not_empty", "This project has a history already.").status(409).next("Make a new project for it.")
}

/// A folder of whoever calls, on this computer. A hub reads what its person may read, so somebody else could
/// ask for a folder that isn't theirs. But they can't write into it, and nothing in theirs may lead to another.
fn folder<'a>(path: &'a str, slip: Option<&str>) -> Result<&'a Path> {
    let path = Path::new(path);
    let there = path.join(".knujia/slip");
    let is_ours = || std::fs::symlink_metadata(&there).is_ok_and(|file| file.is_file() && file.len() < 1000 && file.uid() == rustix::process::getuid().as_raw());
    let is_theirs = path.is_absolute() && slip.is_some_and(|slip| slip.len() > 20 && is_ours() && std::fs::read_to_string(&there).is_ok_and(|text| text == slip));
    if is_theirs && knujia_git::is_all_in(path) { Ok(path) } else { Err(err!("elsewhere", "The hub can't look into this folder.").status(404).next("Send its history instead: knujia init does.")) }
}

/// The history of a Git repository becomes the beginning of a project: all of it, or nothing. `desk` is the
/// folder it is made of.
pub fn import(ctx: &Ctx, a: &Import, desk: Option<&Desk>) -> Result<Reply> {
    let mirror = ctx.project.mirror()?;
    let room = ctx.project.room();
    let came = match (&a.from, &a.head) {
        (Some(from), _) => Came::Folder(folder(from, a.slip.as_deref().filter(|_| !ctx.project.is_for_others()))?),
        (None, Some(head)) => Came::Sent { head, shallow: &a.shallow },
        _ => fail!("bad_input", "It needs to know where the history is."),
    };
    let mut until = None;
    // Others wait for it.
    let limit = Duration::from_secs(if ctx.project.is_for_others() { 600 } else { 3600 });
    let done = ctx.commit(|tx| {
        until = Some(ComesIn::new(ctx.project));
        if tx.head()?.id != ChangeId(1) {
            return Err(not_empty());
        }
        let keep = |inside: &mut Inside, new: NewObjects, commit: Option<Commit>| {
            let tx = inside.0;
            tx.put(&tx.pack(new)?)?;
            // A small pack can become large.
            if tx.bytes()? > room {
                return Err(no_room());
            }
            if let Some(Commit { author, at, zone, address, summary, why, tree, origin }) = commit {
                let detail = [(ORIGIN.to_string(), serde_json::to_value(origin)?)].into_iter().collect();
                let person = a.addresses.contains(&address).then(|| ctx.who.owner.clone()).filter(|owner| !owner.is_empty());
                tx.add_change(Change { agent: author, person, day: Some(day(at, zone)), summary, why, detail: Json(detail), at, ..Change::new(ChangeKind::Import, tree) })?;
            }
            Ok(())
        };
        let Arrived { same, others } = mirror.import(came, limit, &mut Inside(tx), keep)?;
        go_on_from(tx, &ctx.who.name, &a.other_ends)?;
        let head = tx.head()?;
        if let Some(desk) = desk {
            tx.run("INSERT INTO settings (key, value) VALUES ('made_of', ?1)", (Json((desk.stamp, head.id)),))?;
        }
        tx.event("imported", &ctx.who.name, head.id, "")?;
        tx.ring(crate::Topic::Landing);
        Ok(reply! { "changes": head.id.0 - 1, "newest": head.summary, "same": same, "others": others.into_iter().take(100).collect::<Vec<_>>() })
    });
    drop(until);
    if done.is_err() {
        // In a transaction, as somebody else may be at it already.
        _ = ctx.project.write(|tx| if tx.head()?.id == ChangeId(1) { mirror.forget() } else { Ok(()) });
    }
    // All of it went through the log, which would stay as large as that.
    _ = ctx.project.db.settle();
    done
}

/// See the command of this name. An issue is only words, and so is a pull request on a hub that talks to nobody.
pub fn take_over(ctx: &Ctx, a: &TakeOver) -> Result<Reply> {
    let project = ctx.project;
    let is_new = |view: &View, it: &OpenThere| Ok::<_, Error>(view.value::<i64>("SELECT 1 FROM tasks WHERE instr(spec, ?1) LIMIT 1", (format!("{}\n", it.link),))?.is_none());
    let new = project.read(|view| a.open.iter().filter_map(|it| is_new(view, it).map(|new| new.then_some(it)).transpose()).collect::<Result<Vec<_>>>())?;
    let mut work = HashMap::new();
    let pulls: Vec<u32> = new.iter().filter_map(|it| it.pull.as_ref()?.parse().ok()).collect();
    if let Some(from) = a.from.as_ref().filter(|_| !project.is_for_others() && !pulls.is_empty()) {
        let mirror = project.mirror()?;
        mirror.may_take(project.room());
        project.grow(&mirror)?;
        // Without it there is still the task, and its link.
        for (pull, commit) in mirror.pulls(from, &pulls).unwrap_or_default() {
            if let Ok(incoming) = project.read(|view| mirror.incoming(&commit, view)) {
                work.insert(pull.to_string(), incoming);
            }
        }
    }
    ctx.commit(|tx| {
        let (mut tasks, mut with_work) = (0, 0);
        for it in new {
            if !is_new(tx, it)? {
                continue;
            }
            tasks += 1;
            let done = it.pull.as_ref().and_then(|pull| work.remove(pull));
            let left = done.map(|Incoming { base, commit, objects }| {
                tx.put(&tx.pack(objects)?)?;
                let (tree, out) = without_orders(tx, base, commit.tree)?;
                Ok::<_, Error>((commit.author, base, tree, out))
            });
            let left = left.transpose()?;
            let mut spec = it.spec.clone();
            if let Some((.., out)) = left.as_ref().filter(|(.., out)| !out.is_empty()) {
                spec += &format!("\n\nLeft out of its edits, as programs or agents would follow it by themselves, or as it may be a secret: {}", some(out.iter().map(|path| leading(path)), 9));
            }
            let id = tasks::add_from_elsewhere(tx, ctx.who, &it.title, &spec)?;
            if let Some((author, base, tree, _)) = left.filter(|(_, base, tree, _)| base != tree) {
                with_work += 1;
                let w = landing::from_git(tx, &author, base, tree, Some(id))?;
                work::close(tx, &w, WorkState::Closed)?;
            }
        }
        tx.ring(crate::Topic::Tasks);
        Ok(reply! { "tasks": tasks, "with_work": with_work })
    })
}

/// What a stranger has made, without the files that programs run and agents obey before anybody has read them. It
/// comes into the directory of somebody's own agent, where nobody asks whose it is.
fn without_orders(tx: &Tx, base: Hash, tree: Hash) -> Result<(Hash, Vec<String>)> {
    let view: &View = tx;
    let orders: Edits = diff_trees(view, base, tree)?.into_iter().filter(|d| runs_by_itself(&d.path) || tells_agents(&d.path) || is_secret(&d.path)).map(|d| (d.path, d.before)).collect();
    let mut draft = Draft::new(view);
    let tree = draft.apply(tree, &orders)?.tree;
    tx.put(&tx.pack(draft.new)?)?;
    Ok((tree, orders.into_keys().collect()))
}

/// As long as this is there, a history comes in. Only whoever has the one place to write gets it, so all who wait for
/// that place hear that it takes longer: see [`crate::db::Db::write_then`].
struct ComesIn<'a>(&'a Project);

impl ComesIn<'_> {
    fn new(project: &Project) -> ComesIn<'_> {
        project.memory.comes_in.store(true, Ordering::Relaxed);
        ComesIn(project)
    }
}

impl Drop for ComesIn<'_> {
    fn drop(&mut self) {
        self.0.memory.comes_in.store(false, Ordering::Relaxed);
    }
}

/// A text with "\n" wherever it had "\r\n".
fn with_short_ends(text: &[u8]) -> Vec<u8> {
    (0..text.len()).filter(|i| text[*i] != b'\r' || text.get(i + 1) != Some(&b'\n')).map(|i| text[i]).collect()
}

/// What lies in the folder is this history with whatever wasn't committed yet. Seen as something
/// that began empty, every edited file would collide with its own past.
fn go_on_from(tx: &Tx, who: &str, other_ends: &[String]) -> Result<()> {
    let Some(before) = work::current(tx, who)? else { return Ok(()) };
    let (view, head): (&View, _) = (tx, tx.head()?);
    let mut held: Edits = files(view, before.tree)?.into_iter().map(|(path, file)| (path, Some(file))).collect();
    // A name can only be one file or one directory, however it is spelled. So what Git has instead of
    // something in the folder is gone from there.
    fn parts(path: &str) -> impl Iterator<Item = (&str, bool)> {
        path.match_indices('/').map(|(end, _)| (&path[..end], false)).chain([(path, true)])
    }
    let there: HashMap<_, _> = held.keys().flat_map(|path| parts(path)).map(|part| (fold_name(part.0).into_owned(), (part.0.to_string(), part.1))).collect();
    for (path, _) in files(view, head.tree)? {
        if parts(&path).any(|(part, is_file)| there.get(&*fold_name(part)).is_some_and(|there| (&*there.0, there.1) != (part, is_file))) {
            held.insert(path, None);
        }
    }
    let mut draft = Draft::new(view);
    for path in other_ends {
        // Otherwise all of their lines would be new, here and for everybody who gets them from Git.
        if let Some(Some(file)) = held.get_mut(path) {
            file.hash = draft.put_blob(with_short_ends(&view.blob(file.hash)?));
        }
    }
    let on_top = draft.apply(head.tree, &held)?;
    tx.put(&view.pack(draft.new)?)?;
    let mut w = Workspace { base: head.id, base_tree: head.tree, tree: on_top.tree, ..before.clone() };
    work::store(tx, Some(&before), &mut w, "", false)
}
