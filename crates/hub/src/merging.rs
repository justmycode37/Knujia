//! Merging an agent's work with somebody else's: with names and reasons for both sides, and a list
//! of what is left to settle.

use crate::project::View;
use crate::rows::{Change, Open, Workspace};
use knujia_core::ids::ChangeId;
use knujia_core::merge::{Conflict, Labels, Merged, Options, has_markers, merge_trees};
use knujia_core::objects::{Draft, FileRef, Source, diff_trees, find};
use knujia_core::reply::{Reply, short};
use knujia_core::{Hash, Result, err, keys, reply};
use std::collections::{BTreeMap, BTreeSet};

/// Merges two states that both come from `base`. In the files, `yours` gets the name of the work, and
/// `theirs` that of whoever landed there since its base.
pub fn merge(view: &View, draft: &mut Draft, w: &Workspace, base: Hash, yours: Hash, theirs: Hash) -> Result<(Hash, Merged)> {
    merge_of(view, draft, w, base, yours, theirs, None)
}

/// The same, if it is known `whose` the other state is.
pub fn merge_of(view: &View, draft: &mut Draft, w: &Workspace, base: Hash, yours: Hash, theirs: Hash, whose: Option<&str>) -> Result<(Hash, Merged)> {
    if base == theirs {
        return Ok((yours, Merged::default()));
    }
    if base == yours {
        return Ok((theirs, Merged::default()));
    }
    let task = w.task.and_then(|id| view.task(id).ok());
    let name = task.map_or_else(|| w.agent.clone(), |t| format!("{}, {} {}", w.agent, t.id, short(&t.title, 60)));
    let labels = |path: &str| {
        let landed = || {
            let last = view.changes_of(path, w.base, 1).unwrap_or_default().pop();
            last.map_or_else(|| "landed".into(), |c| format!("{} by {}, {}", c.id, c.agent, short(&c.summary, 60)))
        };
        Labels { yours: name.clone(), trunk: whose.map_or_else(landed, |whose| short(whose, 60)) }
    };
    merge_trees(draft, base, yours, theirs, &Options { labels: Some(&labels), syntax: Some(&knujia_code::Meaning) })
}

/// What is left to settle in a snapshot: the collisions of a merge, and the ones from before that
/// nobody has dealt with.
pub fn unsettled(source: &dyn Source, tree: Hash, before: &[Open], new: &[Conflict]) -> Result<Vec<Open>> {
    let mut open = BTreeMap::new();
    for old in before {
        let hash = find(source, tree, &old.path)?.map(|f| f.hash);
        if if old.marked { has_both(source, hash)? } else { hash == old.hash } {
            open.insert(old.path.clone(), old.clone());
        }
    }
    for c in new {
        let marked = !c.regions.is_empty();
        let hash = find(source, tree, &c.path)?.map(|f| f.hash);
        open.insert(c.path.clone(), Open { path: c.path.clone(), marked, what: if marked { String::new() } else { c.detail.clone() }, hash, told: false });
    }
    Ok(open.into_values().collect())
}

/// What must never be on trunk: two versions of something, or a key that opens something. What
/// people bring along is theirs, and a project begins with whatever lies in its folder.
pub fn check_settled(view: &View, w: &Workspace) -> Result<()> {
    let by_a_person = view.agent(&w.agent)?.is_some_and(|agent| agent.person);
    let read = |file: Option<FileRef>| file.map(|f| view.blob(f.hash)).transpose().map(Option::unwrap_or_default);
    for d in diff_trees(view, w.base_tree, w.tree)? {
        let (before, text) = (read(d.before)?, read(d.after)?);
        if has_markers(&text) && !has_markers(&before) {
            return Err(err!("unsettled", "{} still has both versions in it.", d.path).status(409).next("Settle what stands between the markers first."));
        }
        if !by_a_person && let Some(key) = keys::added(&d.path, &before, &text) {
            return Err(err!("holds_a_key", "{}:{} holds a key of {}. What lands goes to everybody who gets the project, and stays in its history.", d.path, key.line, key.whose)
                .status(409)
                .next("Read it from the environment. Its value belongs into .env in the project's own folder, the one with .knujia in it: that is never versioned, and every new directory gets it.")
                .next("If it opens nothing, write \"fake\" next to it."));
        }
    }
    Ok(())
}

fn has_both(source: &dyn Source, file: Option<Hash>) -> Result<bool> {
    file.map_or(Ok(false), |hash| Ok(has_markers(&source.blob(hash)?)))
}

/// Collisions as an agent needs them: where, what to do, and what the other side wanted. The two
/// versions themselves stand in the files.
pub fn describe(view: &View, conflicts: &[Conflict], since: ChangeId) -> Result<Vec<Reply>> {
    // Whoever takes back something large collides with many, and often with the same ones.
    let (mut said, mut room) = (BTreeSet::new(), 1400);
    let mut reason = |c: Change| {
        let why = if said.insert(c.id) { short(&c.why, room.min(180)) } else { String::new() };
        room -= why.len().min(room);
        format!("{} by {}: {}. {why}", c.id, c.agent, short(&c.summary, 110)).trim_end().to_string()
    };
    let more = conflicts.len().saturating_sub(MOST_TOLD);
    let rest = (more > 0).then(|| Ok(reply! { "path": format!("and {more} more files: start lists them all") }));
    conflicts
        .iter()
        .take(MOST_TOLD)
        .map(|c| {
            // Both versions of a file whose name clashed are there, one of them with this ending.
            let theirs = c.path.trim_end_matches(".yours");
            let reasons = view.changes_of(theirs, since, 3)?.into_iter().map(&mut reason).collect::<Vec<_>>();
            let lines = c.regions.iter().map(|r| r.line.to_string()).collect::<Vec<_>>();
            Ok(reply! {
                "path": if lines.is_empty() { c.path.clone() } else { format!("{}:{}", c.path, lines.join(",")) },
                "what": if c.regions.is_empty() { &c.detail } else { "" },
                "trunk_side": reasons,
            })
        })
        .chain(rest)
        .collect()
}

/// Of a formatter that ran over everything, the first files say enough.
const MOST_TOLD: usize = 10;
