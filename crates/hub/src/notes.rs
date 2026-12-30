//! What agents write down for those who come after them.

use crate::hub::Ctx;
use crate::project::View;
use knujia_core::commands::Note as Args;
use knujia_core::reply::Reply;
use knujia_core::{Result, fail};

pub fn note(_ctx: &Ctx, _a: &Args) -> Result<Reply> {
    fail!("not_built", "Notes come with one of the next landings.")
}

/// What whoever works on these files should know. The most fitting first.
pub fn about(_view: &View, _paths: &[String]) -> Result<Vec<String>> {
    Ok(vec![])
}
