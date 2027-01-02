//! One task: who is on it, and what has come of it.

use super::{Face, Faces, LOOKED_AT, Landed, Mood, known, sentence};
use crate::landing;
use crate::project::Project;
use crate::rows::*;
use knujia_core::ids::*;
use knujia_core::time::Millis;
use knujia_core::{Result, err};

#[derive(Debug)]
pub struct OneTask {
    pub title: String,
    pub state: TaskState,
    /// Who is on it, and since when.
    pub on_it: Option<(Face, Millis)>,
    /// How many changes it took. Only the newest of very many are here.
    pub all: usize,
    pub landed: Vec<Landed>,
}

/// What a person looks at when they are sent an id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Purpose {
    Change(ChangeId),
    Handed(SubmissionId),
    Task(TaskId),
}

impl Project {
    pub fn one_task(&self, id: TaskId) -> Result<OneTask> {
        self.read(|view| {
            let task = view.task(id)?;
            let began = || view.value("SELECT max(at) FROM workspaces WHERE task = ?1 AND state = 'active'", (id,)).map(Option::flatten);
            let on_it = match task.agent.as_ref().filter(|_| task.state == TaskState::Taken) {
                Some(name) => Some((Faces::read(view)?.face(name, Mood::Writing), began()?.unwrap_or(task.updated))),
                None => None,
            };
            let landed: Vec<Change> = view.all("WHERE task = ?1 ORDER BY id DESC LIMIT ?2", (id, LOOKED_AT as i64))?;
            Ok(OneTask {
                title: sentence(&task),
                state: task.state,
                on_it,
                all: view.value::<i64>("SELECT count(*) FROM changes WHERE task = ?1", (id,))?.unwrap_or(0) as usize,
                landed: known(view, &landed)?,
            })
        })
    }

    /// Work is for a task, or else for what was handed in. A save is a moment of some work.
    pub fn is_for(&self, id: &Ref) -> Result<Purpose> {
        self.read(|view| {
            let nothing = || err!("not_found", "{id} is for nothing that has a page.").status(404);
            let w = match *id {
                Ref::Change(id) => return Ok(Purpose::Change(id)),
                Ref::Submission(id) => return Ok(Purpose::Handed(id)),
                Ref::Task(id) => return Ok(Purpose::Task(id)),
                Ref::Message(_) => return Err(nothing()),
                Ref::Checkpoint(id) => view.workspace(view.checkpoint(id)?.workspace)?,
                Ref::Workspace(id) => view.workspace(id)?,
            };
            if let Some(task) = w.task {
                return Ok(Purpose::Task(task));
            }
            let handed_in = w.review.or(landing::last(view, w.id)?.map(|s| s.id));
            handed_in.map(Purpose::Handed).ok_or_else(nothing)
        })
    }
}
