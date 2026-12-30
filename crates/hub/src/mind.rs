//! What each agent has in its head, so that it only hears what is news to it.

use crate::hub::Ctx;
use knujia_core::reply::Reply;
use knujia_core::wire::Read;
use knujia_core::{Hash, Result};

/// The agent has read these parts of files.
pub fn read(_ctx: &Ctx, _read: &[Read]) -> Result<()> {
    Ok(())
}

/// The directory goes from one snapshot to another. What of it does the agent believe wrongly now?
/// Function by function, in as few words as possible.
pub fn outdated(_ctx: &Ctx, _from: Hash, _to: Hash) -> Result<Vec<String>> {
    Ok(vec![])
}

/// The agent has forgotten everything, so it gets to know again where it is.
pub fn recall(ctx: &Ctx) -> Result<Reply> {
    ctx.project.read(|view| match crate::work::current(view, &ctx.who.name)? {
        Some(w) => crate::work::describe(view, &w, true),
        None => Ok(Reply::default()),
    })
}
