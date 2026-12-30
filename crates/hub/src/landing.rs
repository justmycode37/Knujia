//! Bringing work onto trunk. For now it lands at once, without checks and reviews.

use crate::hub::Ctx;
use crate::project::{NewChange, Tx, View};
use crate::rows::*;
use crate::{merging, tasks, work};
use knujia_core::commands::Land;
use knujia_core::ids::*;
use knujia_core::objects::Draft;
use knujia_core::reply::{Reply, short};
use knujia_core::time::now;
use knujia_core::{Result, err, fail, reply};

pub fn land(ctx: &Ctx, a: &Land) -> Result<Reply> {
    ctx.commit(|tx| {
        let mut w = work::current(tx, &ctx.who.name)?.filter(Workspace::has_edits).ok_or_else(|| err!("nothing_to_land", "There are no edits to land.").status(409))?;
        if let Some(open) = w.conflicts.iter().find(|c| c.marked) {
            fail!("unsettled", "{} still has both versions in it.", open.path);
        }
        if w.is_loose() {
            let task = tasks::add_one(tx, ctx.who, &short(&a.summary, 80), "")?;
            work::adopt(tx, &mut w, &task)?;
        }
        let head = tx.head()?;
        let mut draft = Draft::new(&**tx);
        let (tree, merged) = merging::merge(tx, &mut draft, &w, w.base_tree, w.tree, head.tree)?;
        if !merged.conflicts.is_empty() {
            let collides = merging::describe(tx, &merged.conflicts, w.base)?;
            return Err(err!("collides", "Trunk and you changed the same places.").status(409).with("collides", collides).next("Call save with merge=true, settle it, and land again."));
        }
        tx.put(&tx.pack(draft.new)?)?;
        let proof = Json(a.proof.iter().map(|p| p.clone().into()).collect::<Vec<serde_json::Value>>());
        let id = SubmissionId(tx.insert(
            "INSERT INTO submissions (workspace, agent, model, task, base, base_tree, tree, summary, why, ruled_out, people, proof, more, state, detail, at, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'open', '{}', ?14, ?14)",
            rusqlite::params![w.id, w.agent, ctx.who.model, w.task, w.base, w.base_tree, w.tree, a.summary, a.why, a.ruled_out.as_deref().unwrap_or_default(), a.people.as_deref().unwrap_or_default(), proof, a.more, now()],
        )?);
        let s = tx.submission(id)?;
        let change = tx.add_change(NewChange {
            tree,
            agent: s.agent.clone(),
            model: s.model.clone(),
            task: s.task,
            submission: Some(s.id),
            summary: s.summary.clone(),
            why: s.why.clone(),
            ruled_out: s.ruled_out.clone(),
            people: s.people.clone(),
            ..NewChange::default()
        })?;
        tx.run("UPDATE submissions SET state = 'landed', change = ?1, updated = ?2 WHERE id = ?3", (change.id, now(), s.id))?;
        work::landed(tx, &s, &change)?;
        if let Some(task) = s.task.filter(|_| !s.more) {
            tasks::finish(tx, task, &s.agent, &format!("{}: {}", change.id, change.summary))?;
        }
        tx.event("landed", &s.agent, change.id, &change.summary)?;
        Ok(reply! { "landed": change.id })
    })
}

/// Takes a change back out of trunk, and keeps what came after it.
pub fn take_back(_ctx: &Ctx, _id: ChangeId, _why: &str) -> Result<Reply> {
    fail!("not_built", "Taking back changes comes with one of the next landings.")
}

/// The work is over, so what was handed in of it doesn't count any more.
pub fn withdraw(tx: &Tx, w: WorkspaceId) -> Result<()> {
    tx.run("UPDATE submissions SET state = 'withdrawn', updated = ?1 WHERE workspace = ?2 AND state = 'open'", (now(), w))?;
    Ok(())
}

/// How the last landing of some work went, if it didn't land.
pub fn outcome(_view: &View, _w: WorkspaceId) -> Result<Option<Reply>> {
    Ok(None)
}
