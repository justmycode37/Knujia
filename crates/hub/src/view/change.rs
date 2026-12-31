//! One change with everything that there is to know about it, and the same for work that is in line.

use super::{Face, Faces, Mood, title_and_say};
use crate::counts;
use crate::project::{Project, View};
use crate::rows::Landing;
use knujia_core::ids::*;
use knujia_core::merge::renames;
use knujia_core::objects::{Delta, EMPTY_TREE, diff_trees};
use knujia_core::time::Millis;
use knujia_core::{Hash, Result};
use std::collections::HashMap;

/// Of more files one reads no names.
const NAMED: usize = 200;
/// With more it is somebody else's code that came in, and nobody asks what moved in there.
const MANY: usize = 5_000;

/// How much something is, and who has looked at it.
#[derive(Debug, Default)]
pub struct Size {
    pub files: usize,
    /// Lines, unless nobody has counted them yet.
    pub lines: Option<(i64, i64)>,
    /// The first of its files, by name.
    pub touched: Vec<Touched>,
    pub seen_by: Vec<Face>,
}

#[derive(Debug, PartialEq)]
pub struct Touched {
    pub path: String,
    pub how: How,
}

#[derive(Debug, PartialEq)]
pub enum How {
    Changed,
    New,
    Gone,
    /// From where.
    Moved(String),
}

/// What somebody has handed in.
#[derive(Debug)]
pub struct Handed {
    pub who: Face,
    pub at: Millis,
    pub title: String,
    pub say: String,
    pub why: String,
    pub ruled_out: String,
    pub state: Landing,
    /// What it has become. From then on that is what one looks at.
    pub change: Option<ChangeId>,
    pub size: Size,
}

impl Project {
    pub fn size(&self, id: ChangeId) -> Result<Size> {
        self.read(|view| {
            let change = view.get_change(id)?;
            let before = if id.0 > 1 { view.get_change(ChangeId(id.0 - 1))?.tree } else { *EMPTY_TREE };
            let mut size = size(view, before, change.tree, change.submission)?.0;
            size.lines = change.added.zip(change.removed);
            Ok(size)
        })
    }

    pub fn handed(&self, id: SubmissionId) -> Result<Handed> {
        self.read(|view| {
            let s = view.submission(id)?;
            let (title, say) = title_and_say(if s.people.is_empty() { &s.summary } else { &s.people });
            let (mut size, deltas) = size(view, s.base_tree, s.tree, Some(id))?;
            if deltas.len() <= counts::FEW {
                let counted = counts::count(view, &deltas, 0)?;
                size.lines = Some((counted.added, counted.removed));
            }
            let who = Faces::read(view)?.face(&s.agent, Mood::Waiting);
            Ok(Handed { who, at: s.at, title: title.into(), say, why: s.why, ruled_out: s.ruled_out, state: s.state, change: s.change, size })
        })
    }
}

fn size(view: &View, before: Hash, after: Hash, submission: Option<SubmissionId>) -> Result<(Size, Vec<Delta>)> {
    let deltas = diff_trees(view, before, after)?;
    let moved: HashMap<&str, Option<&str>> =
        if deltas.len() <= MANY { renames(view, &deltas)?.into_iter().flat_map(|(from, to)| [(&*to.path, Some(&*from.path)), (&*from.path, None)]).collect() } else { HashMap::new() };
    let touched = deltas.iter().filter_map(|delta| {
        let how = match (moved.get(&*delta.path), delta.before.is_some(), delta.after.is_some()) {
            // It stands where it is now.
            (Some(None), ..) => return None,
            (Some(Some(from)), ..) => How::Moved((*from).into()),
            (None, false, _) => How::New,
            (None, _, false) => How::Gone,
            _ => How::Changed,
        };
        Some(Touched { path: delta.path.clone(), how })
    });
    let people = Faces::read(view)?;
    let seen_by = match submission {
        // Whoever made it only agreed with what was repaired in it.
        Some(id) => view.column::<String>("SELECT agent FROM reviews WHERE submission = ?1 AND agent <> (SELECT agent FROM submissions WHERE id = ?1) ORDER BY at", (id,))?.iter().map(|name| people.face(name, Mood::Reading)).collect(),
        None => vec![],
    };
    let size = Size { files: deltas.len() - moved.len() / 2, lines: None, touched: touched.take(NAMED).collect(), seen_by };
    Ok((size, deltas))
}
