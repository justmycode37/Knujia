//! Code that will exist, so that others can build on it now.

use crate::hub::Ctx;
use crate::project::View;
use crate::rows::Task;
use knujia_core::commands::Promise as Args;
use knujia_core::ids::PromiseId;
use knujia_core::reply::Reply;
use knujia_core::{Result, fail};

pub fn promise(_ctx: &Ctx, _a: &Args) -> Result<Reply> {
    fail!("not_built", "Promises come with one of the next landings.")
}

pub fn withdraw(_ctx: &Ctx, _id: PromiseId, _why: &str) -> Result<Reply> {
    fail!("not_built", "Promises come with one of the next landings.")
}

/// Open promises of others that matter for a task and these files.
pub fn about(_view: &View, _who: &str, _task: &Task, _paths: &[String]) -> Result<Vec<String>> {
    Ok(vec![])
}
