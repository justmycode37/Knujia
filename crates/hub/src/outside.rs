//! A change as whoever is outside of a public project gets it: on a page, in a text, and in a clone.

use crate::landing::{BRINGS, TAKES};
use crate::project::View;
use crate::rows::{Change, ChangeKind};
use knujia_core::Result;
use knujia_core::ids::ChangeId;

/// `begins` is the change with which the project became public, or 0 if all of its past is. That change stands for
/// everything that was there by then, whichever one is asked for, and nobody hears who made it, when, or how much it
/// was. Whoever takes back something older does that in public, but in words about what only the team has read.
pub fn outside(view: &View, c: Change, begins: ChangeId) -> Result<Change> {
    if begins.0 == 0 {
        return Ok(c);
    }
    if c.id <= begins {
        let first = view.get_change(begins)?;
        return Ok(Change { id: begins, hash: first.hash, at: 0, summary: "The project as it was when it became public".into(), ..Change::new(ChangeKind::Land, first.tree) });
    }
    if c.kind != ChangeKind::Undo {
        return Ok(c);
    }
    let undone: Option<ChangeId> = view.value("SELECT undoes FROM submissions WHERE id = ?1", (c.submission,))?.flatten();
    // What takes back a taking back has the words of the first one, whichever that was.
    if undone.map(|id| view.get_change(id)).transpose()?.is_some_and(|undone| undone.id > begins && undone.kind != ChangeKind::Undo) {
        return Ok(c);
    }
    let does = if c.summary.starts_with(BRINGS) { BRINGS } else { TAKES };
    let [people, why, ruled_out] = [const { String::new() }; 3];
    Ok(Change { summary: format!("{does}an earlier change"), people, why, ruled_out, ..c })
}
