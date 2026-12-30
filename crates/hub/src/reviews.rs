//! A review is work like any other: the reviewer gets the result in its directory, and what it
//! repairs there goes along.

use crate::hub::{Caller, Ctx};
use crate::project::{Tx, View};
use crate::rows::Workspace;
use knujia_core::commands::Review;
use knujia_core::ids::SubmissionId;
use knujia_core::reply::Reply;
use knujia_core::{Result, fail};

pub fn review(_ctx: &Ctx, _a: &Review) -> Result<Reply> {
    fail!("not_built", "Reviews come with one of the next landings.")
}

/// A submission that waits for a review which this agent may give.
pub fn next(_view: &View, _who: &Caller) -> Result<Option<SubmissionId>> {
    Ok(None)
}

/// Gives an agent a workspace that holds the result of a submission.
pub fn open(_tx: &Tx, _who: &Caller, _id: SubmissionId) -> Result<Workspace> {
    fail!("not_built", "Reviews come with one of the next landings.")
}

/// What a reviewer needs to know about the submission it is on.
pub fn describe(_view: &View, _w: &Workspace, _id: SubmissionId) -> Result<Reply> {
    Ok(Reply::default())
}
