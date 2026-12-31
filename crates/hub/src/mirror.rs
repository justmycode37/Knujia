//! A project's life in Git: where it came from, and a repository that always has the newest trunk,
//! here and wherever the person wants it. Leaving Knujia is `git clone`.

use crate::hub::Ctx;
use crate::{landing, tasks, work};
use crate::project::{NewChange, Project, Tx, View};
use crate::rows::{Change, ChangeKind, Landing, Submission, TaskState, Workspace};
use knujia_core::commands::Import;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, NewObjects, Source, Tree, files};
use knujia_core::reply::{Reply, some};
use knujia_core::time::{Millis, span};
use knujia_core::{Hash, Result, err, reply};
use knujia_git::{Commit, Incoming, Mirror, Origin};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// So many changes go to Git at once.
const STEP: u32 = 200;
/// How long Git may fail before people hear of it.
const LONG: Duration = Duration::from_secs(3600);
/// Under this name a change remembers the commit it came from.
const ORIGIN: &str = "origin";

impl Project {
    /// The project's repository, as its rules want it now.
    pub fn mirror(&self) -> Result<Arc<Mirror>> {
        let rule = self.policy().mirror.clone();
        let mut open = self.mirror.lock();
        if let Some((known, mirror)) = &*open
            && *known == rule
        {
            return Ok(mirror.clone());
        }
        let dir = self.dir.join("git").join(format!("{}.git", self.name));
        let mirror = Arc::new(Mirror::open(&dir, rule.as_ref().map_or("main", |r| &r.branch), rule.as_ref().map(|r| &*r.remote))?);
        *open = Some((rule, mirror.clone()));
        Ok(mirror)
    }

    /// Gives Git what has landed, and takes what people have pushed. Talks to the network if the
    /// project has a copy somewhere else, so it may take long.
    pub fn reflect(&self) -> Result<()> {
        let mirror = self.mirror()?;
        loop {
            let added = self.read(|view| {
                let changes: Vec<Change> = view.all("WHERE id > ?1 ORDER BY id LIMIT ?2", (mirror.last(), STEP))?;
                mirror.add(&changes.iter().map(|c| told(view, c)).collect::<Result<Vec<_>>>()?, view)?;
                Ok(changes.len())
            })?;
            if added < STEP as usize {
                break;
            }
        }
        if let Some(commit) = mirror.exchange()? {
            self.take_in(&mirror, &commit)?;
        }
        Ok(())
    }

    /// [`Project::reflect`], and remembers since when it fails.
    pub fn keep_in_step(&self) -> Result<()> {
        let result = self.reflect();
        let mut behind = self.behind.lock();
        *behind = result.as_ref().err().map(|e| (behind.take().map_or_else(Instant::now, |(since, _)| since), e.message.clone()));
        result
    }

    /// What people should know about their copy in Git, if it has been behind for long. A computer in
    /// a train is nothing to talk about.
    pub fn behind(&self) -> Option<String> {
        let behind = self.behind.lock();
        let (since, why) = behind.as_ref().filter(|(since, _)| since.elapsed() >= LONG)?;
        let remote = self.policy().mirror.as_ref().map_or("the copy in Git".into(), |rule| rule.remote.clone());
        Some(format!("For {} nothing has reached {remote}: {why} Everything here goes on, only that copy is behind.", span(since.elapsed().as_millis() as Millis)))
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

/// A change as Git gets to see it.
fn told(view: &View, c: &Change) -> Result<knujia_git::Change> {
    let origin: Option<Origin> = c.detail.get(ORIGIN).map(|origin| serde_json::from_value(origin.clone())).transpose()?;
    let reviewers = view.column("SELECT agent FROM reviews WHERE submission = ?1 AND verdict = 'approve' ORDER BY at", (c.submission,))?;
    Ok(knujia_git::Change {
        id: c.id,
        tree: c.tree,
        author: c.agent.clone(),
        person: view.agent(&c.agent)?.is_none_or(|agent| agent.person),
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

/// The history of a Git repository becomes the beginning of a project: all of it, or nothing.
pub fn import(ctx: &Ctx, a: &Import) -> Result<Reply> {
    let mirror = ctx.project.mirror()?;
    ctx.commit(|tx| {
        if tx.head()?.id != ChangeId(1) {
            return Err(err!("not_empty", "This project has a history already.").status(409).next("Make a new project for it."));
        }
        let keep = |inside: &mut Inside, new: NewObjects, commit: Option<Commit>| {
            let tx = inside.0;
            tx.put(&tx.pack(new)?)?;
            if let Some(Commit { author, at, summary, why, tree, origin }) = commit {
                let detail = [(ORIGIN.to_string(), serde_json::to_value(origin)?)].into_iter().collect();
                tx.add_change(NewChange { kind: ChangeKind::Import, tree, agent: author, summary, why, detail, at: Some(at), ..NewChange::default() })?;
            }
            Ok(())
        };
        let left_out = mirror.import(&a.from, &mut Inside(tx), keep)?;
        go_on_from(tx, &ctx.who.name)?;
        let head = tx.head()?;
        tx.event("imported", &ctx.who.name, head.id, "")?;
        tx.ring(crate::Topic::Landing);
        Ok(reply! { "changes": head.id.0 - 1, "newest": head.summary, "left_out": some(left_out, 20) })
    })
}

/// What lies in the folder is this history with whatever wasn't committed yet. Seen as something
/// that began empty, every edited file would collide with its own past.
fn go_on_from(tx: &Tx, who: &str) -> Result<()> {
    let Some(before) = work::current(tx, who)? else { return Ok(()) };
    let (view, head): (&View, _) = (tx, tx.head()?);
    let held = files(view, before.tree)?.into_iter().map(|(path, file)| (path, Some(file))).collect();
    let mut draft = Draft::new(view);
    let on_top = draft.apply(head.tree, &held)?;
    // A file where a directory was is for the person to settle.
    if on_top.collisions.is_empty() {
        tx.put(&view.pack(draft.new)?)?;
        let mut w = Workspace { base: head.id, base_tree: head.tree, tree: on_top.tree, ..before.clone() };
        work::store(tx, Some(&before), &mut w, "", false)?;
    }
    Ok(())
}
