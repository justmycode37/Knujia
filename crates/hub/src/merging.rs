//! Merging an agent's work with somebody else's: with names and reasons for both sides, and a list
//! of what is left to settle.

use crate::project::View;
use crate::rows::{Open, Workspace};
use knujia_core::ids::ChangeId;
use knujia_core::merge::{Conflict, Labels, Merged, Options, has_markers, merge_trees};
use knujia_core::objects::{Draft, FileRef, Source, diff_trees, find};
use knujia_core::reply::{Reply, short};
use knujia_core::{Hash, Result, err, keys, reply};
use std::collections::BTreeMap;

/// Merges two states that both come from `base`. In the files, `yours` gets the name of the work,
/// and `trunk` that of whoever landed there since its base.
pub fn merge(view: &View, draft: &mut Draft, w: &Workspace, base: Hash, yours: Hash, trunk: Hash) -> Result<(Hash, Merged)> {
    if base == trunk {
        return Ok((yours, Merged::default()));
    }
    if base == yours {
        return Ok((trunk, Merged::default()));
    }
    let task = w.task.and_then(|id| view.task(id).ok());
    let name = task.map_or_else(|| w.agent.clone(), |t| format!("{}, {} {}", w.agent, t.id, short(&t.title, 60)));
    let labels = |path: &str| {
        let last = view.changes_of(path, w.base, 1).unwrap_or_default().pop();
        Labels { yours: name.clone(), trunk: last.map_or_else(|| "landed".into(), |c| format!("{} by {}, {}", c.id, c.agent, short(&c.summary, 60))) }
    };
    merge_trees(draft, base, yours, trunk, &Options { labels: Some(&labels), syntax: Some(&knujia_code::Meaning) })
}

/// What is left to settle in a snapshot: the collisions of a merge, and the ones from before that
/// nobody has dealt with.
pub fn unsettled(source: &dyn Source, base: Hash, tree: Hash, before: &[Open], new: &[Conflict]) -> Result<Vec<Open>> {
    let mut open = BTreeMap::new();
    let mut is_gone = false;
    for old in before {
        let hash = find(source, tree, &old.path)?.map(|f| f.hash);
        is_gone |= old.marked && hash.is_none();
        if if old.marked { has_both(source, hash)? } else { hash == old.hash } {
            open.insert(old.path.clone(), old.clone());
        }
    }
    if is_gone {
        // It may have another name now.
        open.extend(marked(source, base, tree)?.into_iter().map(|(path, hash)| (path.clone(), Open { path, marked: true, what: String::new(), hash: Some(hash), told: false })));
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

/// Edited files that have two versions in them, between markers that weren't there before.
fn marked(source: &dyn Source, base: Hash, tree: Hash) -> Result<Vec<(String, Hash)>> {
    let mut found = vec![];
    for d in diff_trees(source, base, tree)? {
        let (old, new) = (d.before.map(|f| f.hash), d.after.map(|f| f.hash));
        if let Some(hash) = new.filter(|hash| Some(*hash) != old)
            && has_both(source, new)?
            && !has_both(source, old)?
        {
            found.push((d.path, hash));
        }
    }
    Ok(found)
}

fn has_both(source: &dyn Source, file: Option<Hash>) -> Result<bool> {
    file.map_or(Ok(false), |hash| Ok(has_markers(&source.blob(hash)?)))
}

/// Collisions as an agent needs them: where, what to do, and what the other side wanted. The two
/// versions themselves stand in the files.
pub fn describe(view: &View, conflicts: &[Conflict], since: ChangeId) -> Result<Vec<Reply>> {
    conflicts
        .iter()
        .map(|c| {
            // Both versions of a file whose name clashed are there, one of them with this ending.
            let theirs = c.path.trim_end_matches(".yours");
            let reasons = view.changes_of(theirs, since, 3)?.iter().map(|c| format!("{} by {}: {}. {}", c.id, c.agent, c.summary, short(&c.why, 400))).collect::<Vec<_>>();
            let lines = c.regions.iter().map(|r| r.line.to_string()).collect::<Vec<_>>();
            Ok(reply! {
                "path": if lines.is_empty() { c.path.clone() } else { format!("{}:{}", c.path, lines.join(",")) },
                "what": if c.regions.is_empty() { &c.detail } else { "" },
                "trunk_side": reasons,
            })
        })
        .collect()
}
