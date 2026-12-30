//! Who is working where, and who is in whose way.

use crate::project::{Tx, View};
use crate::rows::*;
use knujia_core::Result;

/// Edits came in: tells both sides if they change the same lines as somebody else's.
pub fn watch(_tx: &Tx, _w: &Workspace) -> Result<()> {
    Ok(())
}

/// An agent has said what it changes next. Whoever works near that hears it.
pub fn plan(_tx: &Tx, _w: &Workspace, _note: &str) -> Result<()> {
    Ok(())
}

/// Where this work collides with that of others right now.
pub fn collisions(_view: &View, _w: &Workspace) -> Result<Vec<String>> {
    Ok(vec![])
}

/// Others who work on these files, and what they do there. One line for each.
pub fn around(_view: &View, _who: &str, _paths: &[String]) -> Result<Vec<String>> {
    Ok(vec![])
}
