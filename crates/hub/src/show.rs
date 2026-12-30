//! Looking things up.

use crate::hub::Ctx;
use knujia_core::commands::Show;
use knujia_core::reply::Reply;
use knujia_core::{Result, fail};

pub fn show(_ctx: &Ctx, _a: &Show) -> Result<Reply> {
    fail!("not_built", "Looking things up comes with one of the next landings.")
}
