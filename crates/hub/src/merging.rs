//! Merging an agent's work with somebody else's: with names and reasons for both sides, and a list
//! of what is left to settle.

use crate::called;
use crate::project::View;
use crate::rows::{Change, Open, Workspace};
use knujia_core::ids::ChangeId;
use knujia_core::merge::{Conflict, Labels, Merged, Options, has_markers, merge_trees};
use knujia_core::objects::{Draft, FileRef, Kind, Source, diff_trees, find};
use knujia_core::reply::{Reply, short, some};
use knujia_core::sealed::{as_whole, only_in, opened};
use knujia_core::{Hash, Result, err, keys, reply};
use std::collections::{BTreeMap, BTreeSet, HashSet};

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
            last.map_or_else(|| "landed".into(), |c| format!("{} {}, {}", c.id, called::from_git(&c.agent, &c.detail).unwrap_or_else(|| format!("by {}", c.agent)), short(&c.summary, 60)))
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
        if if old.marked { has_both(source, hash)? } else { hash == old.hash || !old.seen } {
            open.insert(old.path.clone(), Open { hash, ..old.clone() });
        }
    }
    for c in new {
        let marked = !c.regions.is_empty();
        let hash = find(source, tree, &c.path)?.map(|f| f.hash);
        open.insert(c.path.clone(), Open { path: c.path.clone(), marked, what: if marked { String::new() } else { c.detail.clone() }, hash, seen: false, told: false });
    }
    Ok(open.into_values().collect())
}

/// What must never be on trunk: two versions of something, or a key that opens something. What
/// people bring along is theirs, and a project begins with whatever lies in its folder. `words` is what its author
/// says about it: nobody loses a value, or gets one, by an accident that nobody has noticed.
pub fn check_settled(view: &View, w: &Workspace, words: &str) -> Result<()> {
    let is_shared = view.project.people()?.len() > 1;
    let by_a_person = view.agent(&w.agent)?.is_some_and(|agent| agent.person);
    let read = |file: Option<FileRef>| file.map(|f| view.blob(f.hash)).transpose().map(Option::unwrap_or_default);
    let deltas = diff_trees(view, w.base_tree, w.tree)?;
    // What has only moved is nothing new, and nobody loses it.
    let gone: HashSet<FileRef> = deltas.iter().filter(|d| d.after.is_none()).filter_map(|d| d.before).collect();
    let new: HashSet<FileRef> = deltas.iter().filter(|d| d.before.is_none()).filter_map(|d| d.after).collect();
    for d in &deltas {
        if [d.before, d.after].iter().flatten().all(|file| gone.contains(file) && new.contains(file)) {
            continue;
        }
        let (before, text) = (read(d.before)?, read(d.after)?);
        if has_markers(&text) && !has_markers(&before) {
            return Err(err!("unsettled", "{} still has both versions in it: settle what stands between the markers.", d.path).status(409).next("Call save: it brings the markers into your files, if they aren't there yet."));
        }
        if [d.before, d.after].iter().flatten().any(|file| file.kind == Kind::Sealed) {
            if is_shared || !by_a_person {
                check_sealed(&d.path, &before, d.after.map(|_| &*text), is_shared, words)?;
            }
            continue;
        }
        if !by_a_person && let Some(key) = keys::added(&d.path, &before, &text) {
            return Err(err!("holds_a_key", "{}:{} holds a key of {}. What lands goes to everybody who gets the project, and stays in its history.", d.path, key.line, key.whose)
                .status(409)
                .next("Read it from the environment, and write its value into .env: that travels sealed, so everybody in the project has it and nobody else can read it.")
                .next("If it opens nothing, write \"fake\" next to it."));
        }
    }
    Ok(())
}

/// A sealed file takes its values away from everybody, or gives them to everybody, as soon as it lands.
fn check_sealed(path: &str, before: &[u8], after: Option<&[u8]>, is_shared: bool, words: &str) -> Result<()> {
    let is_said = |name: &str| words.split(|c: char| !c.is_alphanumeric() && !"_-.".contains(c)).any(|word| word.trim_matches('.') == name.trim_matches('.'));
    let unsaid = |names: Vec<String>| Some(names.into_iter().filter(|name| !is_said(name)).collect::<Vec<_>>()).filter(|names| !names.is_empty()).map(|names| some(names, 9));
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some(after) = after else {
        let Some(_) = unsaid(vec![name.into()]) else { return Ok(()) };
        return Err(err!("takes_a_value", "Without {path}, nobody in the project has its values any more.").status(409).next(format!("If that is meant, say in why that {name} goes. If not, undo {path} brings it back.")));
    };
    // There it has no names.
    if as_whole(before) && before != after && unsaid(vec![name.into()]).is_some() {
        return Err(err!("takes_a_value", "{path} has another content now, and everybody in the project would get that instead of what they have. Nobody can see what is different, because all of it is sealed.").status(409).next(format!("If that is meant, say in why what {name} is now, with its name. If not, undo {path} brings the old one back.")));
    }
    if let Some(names) = unsaid(only_in(before, after)) {
        return Err(err!("takes_a_value", "{path} has no value for {names} any more, and everybody in the project would lose it.").status(409).next(format!("If that is meant, say it in why, with the name. If not, undo {path} brings it back.")));
    }
    if let Some(names) = unsaid(opened(after, before)) {
        return Err(err!("opens_a_value", "{path} has {names} in the open, and until now nobody else could read it.").status(409).next("If everybody may read it, say so in why, with the name. If not, delete the line that says public."));
    }
    if let Some(names) = unsaid(opened(before, after)) {
        return Err(err!("hides_a_value", "{path} has {names} sealed now, and until now GitHub and everybody with a copy of the project could read it.").status(409).next("If something is built from there and needs it, write \"# public: NAME=value\" as a line of its own, with its name and the value itself: that keeps it in the open. If not, say so in why, with the name."));
    }
    if is_shared && let Some(names) = unsaid(only_in(after, before)) {
        return Err(err!("gives_a_value", "{path} is new with {names}, and everybody in the project would get it.").status(409).next("If they are meant to have it, say so in why, with the name. What is only yours belongs into .env.local, which stays on this computer."));
    }
    Ok(())
}

pub fn has_both(source: &dyn Source, file: Option<Hash>) -> Result<bool> {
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
        Ok(format!("{} {}: {}. {why}", c.id, called::author(view, &c.agent, &c.detail)?, short(&c.summary, 110)).trim_end().to_string())
    };
    let more = conflicts.len().saturating_sub(MOST_TOLD);
    let rest = (more > 0).then(|| Ok(reply! { "path": format!("and {more} more files: start lists them all") }));
    conflicts
        .iter()
        .take(MOST_TOLD)
        .map(|c| {
            // Both versions of a file whose name clashed are there, one of them with this ending.
            let theirs = c.path.trim_end_matches(".yours");
            let reasons = view.changes_of(theirs, since, 3)?.into_iter().map(&mut reason).collect::<Result<Vec<_>>>()?;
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
