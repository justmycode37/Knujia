//! Merging an agent's work with somebody else's: with names and reasons for both sides, and a list
//! of what is left to settle.

use crate::project::View;
use crate::rows::{Open, Workspace};
use knujia_core::ids::ChangeId;
use knujia_core::merge::{Conflict, Labels, Merged, Options, has_markers, merge_trees};
use knujia_core::objects::{Draft, Source, find};
use knujia_core::reply::{Reply, short};
use knujia_core::{Hash, Result, reply};

/// Merges two states that both come from `base`. In the files, `yours` gets the name of the work,
/// and `trunk` that of whoever landed there since its base.
pub fn merge(view: &View, draft: &mut Draft, w: &Workspace, base: Hash, yours: Hash, trunk: Hash) -> Result<(Hash, Merged)> {
    let policy = view.project.policy();
    let task = w.task.and_then(|id| view.task(id).ok());
    let name = task.map_or_else(|| w.agent.clone(), |t| format!("{}, {} {}", w.agent, t.id, short(&t.title, 60)));
    let labels = |path: &str| {
        let last = view.changes_of(path, w.base, 1).unwrap_or_default().pop();
        Labels { yours: name.clone(), trunk: last.map_or_else(|| "landed".into(), |c| format!("{} by {}, {}", c.id, c.agent, short(&c.summary, 60))) }
    };
    // Keeping both sides is a guess, so only if there are checks to catch a wrong one.
    let keep_both = policy.keep_both && !policy.checks.is_empty();
    merge_trees(draft, base, yours, trunk, &Options { keep_both, labels: Some(&labels), syntax: Some(&knujia_code::Meaning) })
}

/// What is left to settle in a snapshot: the collisions of a merge, and the ones from before that
/// nobody has dealt with.
pub fn unsettled(source: &dyn Source, tree: Hash, before: &[Open], new: &[Conflict]) -> Result<Vec<Open>> {
    let mut open = vec![];
    for old in before {
        let hash = find(source, tree, &old.path)?.map(|f| f.hash);
        let left = match hash {
            Some(hash) if old.marked => has_markers(&source.blob(hash)?),
            hash => !old.marked && hash == old.hash,
        };
        if left && !new.iter().any(|c| c.path == old.path) {
            open.push(old.clone());
        }
    }
    for c in new {
        let hash = find(source, tree, &c.path)?.map(|f| f.hash);
        open.push(Open { path: c.path.clone(), marked: !c.regions.is_empty(), hash, told: false });
    }
    Ok(open)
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
