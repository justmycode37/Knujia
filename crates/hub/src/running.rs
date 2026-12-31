//! What an agent has to do so that its directory still runs, and what a program has left in it.

use crate::hub::Ctx;
use crate::project::View;
use crate::{desk, talk};
use knujia_checks::guess;
use knujia_core::ids::ChangeId;
use knujia_core::objects::{EMPTY_TREE, Source, diff_trees, find};
use knujia_core::wire::Move;
use knujia_core::{Error, Hash, Result};
use std::collections::{BTreeMap, HashSet};

/// As many files hardly anybody writes by hand.
const MANY: usize = 200;

/// Said in the answer that changes the directory, or if a keeper does that, in the next one.
pub fn hints(ctx: &Ctx, held: &desk::Held, to: &Move) -> Result<()> {
    if ctx.who.person || held.tree == *EMPTY_TREE {
        return Ok(());
    }
    let hints = ctx.project.read(|view| {
        let mut hints = installs(view, to)?;
        if held.is_news() {
            hints.extend(large(view, held.since, held.tree)?);
        }
        Ok(hints)
    })?;
    if hints.is_empty() {
        return Ok(());
    }
    // What was said about the same path before is old now.
    ctx.project.write(|tx| hints.iter().try_for_each(|(path, text)| talk::update(tx, &[&ctx.who.name], path, text, None)))
}

/// The packages in the directory are those of the lock file that it had.
fn installs(view: &View, to: &Move) -> Result<Vec<(String, String)>> {
    let mut hints = vec![];
    let trunk = view.head()?.tree;
    for (path, file) in &to.files {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let Some((file, run)) = file.zip(guess::install(name)) else { continue };
        let is_landed = find(view, trunk, path)? == Some(file);
        let change = if is_landed { view.changes_of(path, ChangeId(0), 1)?.pop() } else { None };
        let by = change.map_or("There is another".into(), |c| format!("{} by {} brings another", c.id, c.agent));
        let at = if dir.is_empty() { String::new() } else { format!(" in {dir}") };
        hints.push((path.clone(), format!("{by} {path}: run {run}{at} before you build or test.")));
    }
    Ok(hints)
}

/// New directories that have so many files since the last time that a program must have made them.
fn large(view: &View, since: Hash, tree: Hash) -> Result<Vec<(String, String)>> {
    let now = new_dirs(view, tree)?;
    if now.is_empty() {
        return Ok(vec![]);
    }
    let before = new_dirs(view, since)?;
    let new = now.into_iter().filter(|(dir, _)| !before.contains_key(dir));
    new.map(|(dir, files)| {
        let size = files.iter().try_fold(0u64, |sum, hash| Ok::<_, Error>(sum + view.size(*hash)?))?;
        let text = format!(
            "{dir}/ is new in your directory, and its {} files ({} MB) would land with your work. If a program makes them, write {dir}/ into .gitignore, then undo {dir}/ takes them out.",
            files.len(),
            size.div_ceil(1 << 20),
        );
        Ok((dir, text))
    })
    .collect()
}

/// The topmost directories that trunk doesn't have, if there are many files in them that weren't just moved.
fn new_dirs(view: &View, tree: Hash) -> Result<BTreeMap<String, Vec<Hash>>> {
    let trunk = view.head()?.tree;
    let deltas = diff_trees(view, trunk, tree)?;
    let moved: HashSet<Hash> = deltas.iter().filter(|d| d.after.is_none()).filter_map(|d| Some(d.before?.hash)).collect();
    let mut dirs: BTreeMap<String, Vec<Hash>> = BTreeMap::new();
    for d in &deltas {
        let (None, Some(file)) = (d.before, d.after) else { continue };
        if moved.contains(&file.hash) {
            continue;
        }
        // The topmost directory above it that isn't there.
        let mut above = d.path.match_indices('/').map(|(end, _)| &d.path[..end]);
        if let Some(dir) = above.find(|dir| !view.has_dir(trunk, dir)) {
            dirs.entry(dir.into()).or_default().push(file.hash);
        }
    }
    dirs.retain(|_, files| files.len() >= MANY);
    Ok(dirs)
}
