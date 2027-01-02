//! What must go can go, such as a password that has landed: the content of a file leaves every version, and the
//! hub's copies of them. Its place stays with a word that something was here, so all that stands on it can still
//! be proven. The hashes of what is gone are kept, or it would come back with the next folder that still has it.

use crate::hub::{Caller, Ctx};
use crate::project::{Project, Tx, View};
use crate::rows::*;
use crate::{care, landing, merging, talk, work};
use knujia_core::commands::Forget;
use knujia_core::ids::{ChangeId, SubmissionId};
use knujia_core::merge::renames;
use knujia_core::objects::{Delta, Draft, EMPTY_TREE, Edits, FileRef, Kind, Node, Source, Tree, diff_trees, find, missing};
use knujia_core::reply::{Reply, short, some};
use knujia_core::sealed::in_the_open;
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Hash, Result, err, reply};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const TREE_CACHE_CAP: usize = 8_192;

/// Per-operation local cache of decoded trees on top of [`View`], avoiding repeated mutex locks
/// and database reads when traversing overlapping snapshots.
struct CachedSource<'a, 'v> {
    view: &'a View<'v>,
    trees: RefCell<HashMap<Hash, Arc<Tree>>>,
}

impl<'a, 'v> CachedSource<'a, 'v> {
    fn new(view: &'a View<'v>) -> Self {
        Self { view, trees: RefCell::new(HashMap::new()) }
    }
}

impl Source for CachedSource<'_, '_> {
    fn tree(&self, hash: Hash) -> Result<Arc<Tree>> {
        if hash == *EMPTY_TREE {
            return Ok(Arc::default());
        }
        if let Some(tree) = self.trees.borrow().get(&hash) {
            return Ok(tree.clone());
        }
        let tree = self.view.tree(hash)?;
        let mut cache = self.trees.borrow_mut();
        if cache.len() >= TREE_CACHE_CAP {
            cache.clear();
        }
        cache.insert(hash, tree.clone());
        Ok(tree)
    }

    fn blob(&self, hash: Hash) -> Result<Arc<[u8]>> {
        self.view.blob(hash)
    }

    fn size(&self, hash: Hash) -> Result<u64> {
        self.view.size(hash)
    }
}

fn forgotten_hashes(view: &View) -> Result<HashSet<Hash>> {
    Ok(view.column("SELECT DISTINCT hash FROM forgotten", ())?.into_iter().collect())
}

fn head_id_tree(view: &View) -> Result<(ChangeId, Hash)> {
    view.row("SELECT id, tree FROM changes ORDER BY id DESC LIMIT 1", ())?
        .ok_or_else(|| err!("damaged", "This project has no beginning.").status(500))
}

fn change_tree(view: &View, cache: &mut HashMap<ChangeId, Hash>, id: ChangeId) -> Result<Hash> {
    if let Some(&tree) = cache.get(&id) {
        return Ok(tree);
    }
    let tree = view.value("SELECT tree FROM changes WHERE id = ?1", (id,))?
        .ok_or_else(|| err!("not_found", "There is no {id} in this project.").status(404))?;
    cache.insert(id, tree);
    Ok(tree)
}

fn is_it_in(lives: &BTreeMap<String, Vec<Life>>, path: &str, at: ChangeId) -> bool {
    lives.get(path).is_some_and(|lives| lives.iter().any(|life| life.from <= at && life.until.is_none_or(|until| at < until)))
}

/// Stands for a content that is gone, in front of the word that everybody gets in its place. Nothing that is stored
/// begins like this and has another length than it says.
pub const GONE: &[u8] = b"forgotten:";

/// Fewer letters are no secret, and many files have them: nothing at all, or `{}`.
const LEAST: usize = 6;

const IN_EDITS: &str = ", in edits that haven't landed";

/// One of the times that a file was there under some name: from when it came until it was deleted or renamed.
struct Life {
    from: ChangeId,
    /// The change that ended it.
    until: Option<ChangeId>,
    contents: Vec<(ChangeId, Hash)>,
}

/// What a file has held, under all its names.
#[derive(Default)]
struct Found {
    lives: BTreeMap<String, Vec<Life>>,
    /// Whatever it has held, and the first and the last change that had it.
    held: BTreeMap<Hash, Option<(ChangeId, ChangeId)>>,
    /// Those of them that only commits have which never became changes, and what Git calls them.
    in_git: BTreeMap<Hash, String>,
    /// Why Git couldn't say that.
    no_git: Option<String>,
    /// Those of them that other files have or had, which one, and since when or where.
    elsewhere: BTreeMap<Hash, (String, String)>,
    /// Those that trunk has now, and where.
    needed: BTreeMap<Hash, String>,
    /// Who edits it in work that is open.
    open: BTreeSet<String>,
    /// Up to when all others were looked at.
    seen: (ChangeId, Millis),
}

impl Found {
    fn contents(&self) -> BTreeSet<Hash> {
        self.held.keys().filter(|hash| !self.elsewhere.contains_key(hash) && !self.needed.contains_key(hash)).copied().collect()
    }

    /// Whether a path in some version is this file.
    fn is_it(&self, path: &str, at: ChangeId) -> bool {
        is_it_in(&self.lives, path, at)
    }

    /// Which of the edits on top of a change are edits of this file, also where it was moved on the way.
    fn among(&self, source: &dyn Source, paths: &[String], at: ChangeId, edits: &[Delta]) -> Result<BTreeSet<String>> {
        let is_own = |edit: &Delta| paths.contains(&edit.path) || self.is_it(&edit.path, at);
        let mut own: BTreeSet<String> = edits.iter().filter(|edit| is_own(edit)).map(|edit| edit.path.clone()).collect();
        if !own.is_empty() && edits.iter().any(|edit| edit.after.is_none() && own.contains(&edit.path)) {
            own.extend(renames(source, edits)?.into_iter().filter(|(from, _)| is_own(from)).map(|(_, to)| to.path.clone()));
        }
        Ok(own)
    }

    fn what(&self) -> String {
        let contents = self.contents();
        let versions = match contents.len() {
            1 => "one content".to_string(),
            n => format!("{n} contents"),
        };
        let landed = contents.iter().filter_map(|hash| self.held[hash]).reduce(|(a, b), (c, d)| (a.min(c), b.max(d)));
        let when = match landed {
            None => "never on trunk".into(),
            Some((first, last)) if first == last => format!("as of {first}"),
            Some((first, last)) => format!("from {first} to {last}"),
        };
        format!("{versions} of {}, {when}", some(self.lives.keys(), 5))
    }

    /// What doesn't go, and why.
    fn stays(&self, view: &View, paths: &[String]) -> Result<Vec<String>> {
        let (_, head) = head_id_tree(view)?;
        let mut now = vec![];
        for path in paths {
            if find(view, head, path)?.is_some() {
                now.push(path);
            }
        }
        let now = (!now.is_empty()).then(|| format!("What {} has now. If that has to go too, change it and land that first.", some(now, 5)));
        let others: BTreeMap<&String, &String> = self.elsewhere.iter().filter(|(hash, _)| !self.needed.contains_key(hash)).map(|(_, (path, since))| (path, since)).collect();
        let named = others.iter().map(|(path, since)| format!("{path}{since}"));
        let others = (!others.is_empty()).then(|| format!("What is the same in {}.", some(named, 5)));
        Ok(self.still_in(paths).into_iter().chain(now).chain(others).chain(self.no_git.as_ref().map(|why| format!("What only branches in its Git have had, if there is anything: {why}"))).collect())
    }

    /// Of what a page shows. Others have another one once somebody has landed something that changes what goes or
    /// what stays. Edits that haven't landed don't count, or whoever types in such a file would keep its owner from it.
    fn mark(&self) -> Result<Hash> {
        let landed = self.held.iter().filter(|(hash, when)| when.is_some() || self.in_git.contains_key(hash)).map(|(hash, _)| hash);
        let each: Vec<_> = landed.map(|hash| (hash, self.needed.get(hash), self.elsewhere.get(hash).filter(|(_, since)| since != IN_EDITS))).collect();
        Ok(Hash::of(&serde_json::to_vec(&(each, self.lives.keys().collect::<Vec<_>>()))?))
    }

    /// Whoever takes a password out of one file has to hear that another one still shows it.
    fn still_in(&self, paths: &[String]) -> Option<String> {
        let others: BTreeSet<&String> = self.needed.values().filter(|path| !paths.contains(path)).collect();
        (!others.is_empty()).then(|| format!("Something that {} held is in {} now, and stays there for everybody to read. If it has to go, change it there too, land that, and forget it then.", some(paths, 5), some(others, 5)))
    }

    fn also(&self) -> String {
        self.elsewhere.iter().filter(|(hash, _)| !self.needed.contains_key(hash)).map(|(_, (path, _))| path).collect::<BTreeSet<_>>().into_iter().take(5).map(|path| format!("--also {}", quoted(path))).collect::<Vec<_>>().join(" ")
    }
}

/// All that a name has stood for, oldest first.
fn lives(view: &View, source: &dyn Source, change_trees: &mut HashMap<ChangeId, Hash>, name: &str) -> Result<Vec<Life>> {
    let mut all: Vec<Life> = vec![];
    let changes: Vec<ChangeId> = view.column("SELECT c.change FROM change_paths c JOIN paths p ON p.id = c.path WHERE p.path = ?1 ORDER BY c.change", (name,))?;
    for change in changes {
        let file = find(source, change_tree(view, change_trees, change)?, name)?;
        let open = all.last_mut().filter(|life| life.until.is_none());
        match (open, file) {
            (Some(life), Some(file)) => life.contents.push((change, file.hash)),
            (Some(life), None) => life.until = Some(change),
            (None, Some(file)) => all.push(Life { from: change, until: None, contents: vec![(change, file.hash)] }),
            (None, None) => {}
        }
    }
    Ok(all)
}

/// Everything that these paths ever were, and what a file was called before it came there and after it went away.
fn all_lives(view: &View, source: &dyn Source, change_trees: &mut HashMap<ChangeId, Hash>, paths: &[String]) -> Result<BTreeMap<String, Vec<Life>>> {
    let mut known = BTreeMap::new();
    let mut wanted: BTreeSet<(String, ChangeId)> = BTreeSet::new();
    let mut todo = vec![];
    for path in paths {
        let lives = lives(view, source, change_trees, path)?;
        todo.extend(lives.iter().map(|life| (path.to_string(), life.from)));
        known.insert(path.to_string(), lives);
    }
    while let Some((name, from)) = todo.pop() {
        if !wanted.insert((name.clone(), from)) {
            continue;
        }
        let life = known[&name].iter().find(|life| life.from == from).map(|life| life.until);
        let before: Option<String> = view.value("SELECT f.path FROM change_paths c JOIN paths p ON p.id = c.path JOIN paths f ON f.id = c.moved_from WHERE p.path = ?1 AND c.change = ?2", (&name, from))?;
        let after: Option<String> = match life.flatten() {
            Some(until) => view.value("SELECT p.path FROM change_paths c JOIN paths p ON p.id = c.path JOIN paths f ON f.id = c.moved_from WHERE f.path = ?1 AND c.change = ?2", (&name, until))?,
            None => None,
        };
        for (other, is_before) in before.map(|name| (name, true)).into_iter().chain(after.map(|name| (name, false))) {
            if !known.contains_key(&other) {
                known.insert(other.clone(), lives(view, source, change_trees, &other)?);
            }
            let at = known[&other].iter().find(|other| if is_before { other.until == Some(from) } else { Some(other.from) == life.flatten() });
            todo.extend(at.map(|life| (other, life.from)));
        }
    }
    for (name, lives) in &mut known {
        lives.retain(|life| wanted.contains(&(name.clone(), life.from)));
    }
    Ok(known)
}

/// All columns with snapshots that may never have landed: the table, the columns, the change that they are on top of, and
/// when that was written. Whoever adds one adds it here, or what it holds stays when it should go.
pub const STATES: [(&str, &[&str], &str, &str); 6] = [
    ("workspaces", &["base_tree", "tree"], "base", "updated"),
    ("checkpoints", &["base_tree", "tree"], "base", "at"),
    ("submissions", &["base_tree", "handed", "tree"], "base", "updated"),
    ("taken", &["base_tree", "tree"], "(SELECT base FROM workspaces WHERE id = work)", "(SELECT updated FROM workspaces WHERE id = work)"),
    ("desks", &["tree"], "(SELECT id FROM changes c WHERE c.at <= desks.at ORDER BY id DESC LIMIT 1)", "at"),
    ("check_runs", &["tree"], "(SELECT id FROM changes c WHERE c.at <= check_runs.at ORDER BY id DESC LIMIT 1)", "at"),
];

/// Every state since some time that hasn't landed as it is, and the change that it is on top of.
#[cfg(test)]
fn states(view: &View, since: Millis) -> Result<Vec<(ChangeId, Hash)>> {
    states_with_trees(view, since, &mut HashMap::new())
}

/// Same as [`states`], keeping every table in [`STATES`] scanned once, filtering trunk trees in memory,
/// resolving `desks`/`check_runs` via a prefix-max binary search over `changes_at`, and populating
/// `change_trees` when `changes` is scanned.
fn states_with_trees(view: &View, since: Millis, change_trees: &mut HashMap<ChangeId, Hash>) -> Result<Vec<(ChangeId, Hash)>> {
    let mut direct: Vec<(ChangeId, Hash)> = vec![];
    for (base, base_tree, tree) in view.rows::<(ChangeId, Hash, Hash)>("SELECT base, base_tree, tree FROM workspaces WHERE updated >= ?1", (since,))? {
        direct.push((base, base_tree));
        if tree != base_tree {
            direct.push((base, tree));
        }
    }
    for (base, base_tree, tree) in view.rows::<(ChangeId, Hash, Hash)>("SELECT base, base_tree, tree FROM checkpoints WHERE at >= ?1", (since,))? {
        direct.push((base, base_tree));
        if tree != base_tree {
            direct.push((base, tree));
        }
    }
    for (base, base_tree, handed, tree) in view.rows::<(ChangeId, Hash, Hash, Hash)>("SELECT base, base_tree, handed, tree FROM submissions WHERE updated >= ?1", (since,))? {
        direct.push((base, base_tree));
        if handed != base_tree {
            direct.push((base, handed));
        }
        if tree != base_tree && tree != handed {
            direct.push((base, tree));
        }
    }
    for (base, base_tree, tree) in view.rows::<(ChangeId, Hash, Hash)>(
        "SELECT w.base, t.base_tree, t.tree FROM taken t JOIN workspaces w ON w.id = t.work WHERE w.updated >= ?1",
        (since,),
    )? {
        direct.push((base, base_tree));
        if tree != base_tree {
            direct.push((base, tree));
        }
    }
    let mut timed: Vec<(Millis, Hash)> = view.rows("SELECT at, tree FROM desks WHERE at >= ?1", (since,))?;
    timed.extend(view.rows::<(Millis, Hash)>("SELECT at, tree FROM check_runs WHERE at >= ?1", (since,))?);

    if direct.is_empty() && timed.is_empty() {
        return Ok(vec![]);
    }

    let mut trunk_trees = HashSet::new();
    view.each("SELECT id, tree FROM changes", |row| {
        let id = ChangeId(row.get(0)?);
        let tree: Hash = row.get(1)?;
        change_trees.insert(id, tree);
        trunk_trees.insert(tree);
        Ok(())
    })?;

    let mut out: Vec<(ChangeId, Hash)> = direct.into_iter().filter(|(_, tree)| !trunk_trees.contains(tree)).collect();
    timed.retain(|(_, tree)| !trunk_trees.contains(tree));

    if !timed.is_empty() {
        // Prefix-max over `(at, id)` from the `changes_at` covering index gives the exact
        // `max { id | c.at <= target }` in O(log C) even when timestamps are non-monotonic.
        let mut timeline: Vec<(Millis, ChangeId)> = vec![];
        let mut max_id: Option<ChangeId> = None;
        view.each("SELECT at, id FROM changes ORDER BY at, id", |row| {
            let at: Millis = row.get(0)?;
            let id = ChangeId(row.get(1)?);
            let best = max_id.map_or(id, |prev| prev.max(id));
            max_id = Some(best);
            match timeline.last_mut() {
                Some(last) if last.0 == at => last.1 = best,
                _ => timeline.push((at, best)),
            }
            Ok(())
        })?;
        for (at, tree) in timed {
            let pos = timeline.partition_point(|&(c_at, _)| c_at <= at);
            let base = if pos == 0 { ChangeId(1) } else { timeline[pos - 1].1 };
            out.push((base, tree));
        }
    }

    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// Walks `tree` without allocating paths for non-matching files, recording the lexicographically
/// last path for each hash in `held` (matching `files(...).into_iter()...collect()`).
fn find_needed(
    source: &dyn Source,
    tree: Hash,
    held: &BTreeMap<Hash, Option<(ChangeId, ChangeId)>>,
    clean_dirs: &mut HashSet<Hash>,
    path: &mut String,
    out: &mut BTreeMap<Hash, String>,
) -> Result<bool> {
    if clean_dirs.contains(&tree) {
        return Ok(false);
    }
    let mut matched = false;
    let len = path.len();
    for entry in source.tree(tree)?.entries() {
        path.push_str(&entry.name);
        match entry.node {
            Node::File(file) => {
                if held.contains_key(&file.hash) {
                    matched = true;
                    match out.entry(file.hash) {
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            slot.insert(path.clone());
                        }
                        std::collections::btree_map::Entry::Occupied(mut slot) => {
                            if path.as_str() > slot.get().as_str() {
                                slot.insert(path.clone());
                            }
                        }
                    }
                }
            }
            Node::Dir(dir) => {
                path.push('/');
                matched |= find_needed(source, dir, held, clean_dirs, path, out)?;
            }
        }
        path.truncate(len);
    }
    if !matched {
        clean_dirs.insert(tree);
    }
    Ok(matched)
}

/// Finds files in `to` that differ from `from` and whose hash is in `targets`, pruning any
/// subtree of `to` that cannot contain a target hash.
fn diff_for_others(
    source: &dyn Source,
    from: Option<Hash>,
    to: Option<Hash>,
    targets: &HashSet<Hash>,
    has_target: &mut HashMap<Hash, bool>,
    path: &mut String,
    hits: &mut Vec<(String, Hash)>,
) -> Result<()> {
    let Some(to_hash) = to else { return Ok(()) };
    if from == to || !has_gone(source, to_hash, targets, has_target)? {
        return Ok(());
    }
    let a = from.map(|h| source.tree(h)).transpose()?.unwrap_or_default();
    let b = source.tree(to_hash)?;
    let (mut a, mut b) = (a.entries().iter().peekable(), b.entries().iter().peekable());
    let len = path.len();
    loop {
        let (x, y) = match (a.peek(), b.peek()) {
            (_, None) => return Ok(()),
            (None, Some(_)) => (None, b.next()),
            (Some(x), Some(y)) => match x.name.cmp(&y.name) {
                std::cmp::Ordering::Less => {
                    a.next();
                    continue;
                }
                std::cmp::Ordering::Greater => (None, b.next()),
                std::cmp::Ordering::Equal => (a.next(), b.next()),
            },
        };
        let (x_node, y_node) = (x.map(|e| e.node), y.map(|e| e.node));
        if x_node == y_node {
            continue;
        }
        let Some(y_entry) = y else { continue };
        path.push_str(&y_entry.name);
        match y_entry.node {
            Node::File(file) => {
                if targets.contains(&file.hash) {
                    hits.push((path.clone(), file.hash));
                }
            }
            Node::Dir(y_dir) => {
                let x_dir = match x_node {
                    Some(Node::Dir(h)) => Some(h),
                    _ => None,
                };
                path.push('/');
                diff_for_others(source, x_dir, Some(y_dir), targets, has_target, path, hits)?;
            }
        }
        path.truncate(len);
    }
}

/// Looks at everything that there is, or only at what has come in since this was `found`.
fn look(view: &View, paths: &[String], mut found: Found) -> Result<Found> {
    let (since, at) = (found.seen, now());
    let cached = CachedSource::new(view);
    let mut change_trees = HashMap::new();
    found.lives = all_lives(view, &cached, &mut change_trees, paths)?;
    for (change, hash) in found.lives.values().flatten().flat_map(|life| &life.contents) {
        let about = found.held.entry(*hash).or_default();
        *about = Some(about.map_or((*change, *change), |(first, last)| (first.min(*change), last.max(*change))));
    }
    // Boundaries where `found.is_it(_, base)` can change; two bases in the same interval yield identical `among`.
    let mut boundaries: Vec<ChangeId> = found
        .lives
        .values()
        .flatten()
        .flat_map(|life| std::iter::once(life.from).chain(life.until))
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();
    // Every path that `found.among` can match before rename detection is already in `found.lives` (which includes `paths`).
    // Pass 1 over `states`: check only own paths via `find`, falling back to `diff_trees` + `renames`
    // only when an own path was deleted in that state.
    let mut unique_states: Vec<(Hash, Hash, Option<BTreeSet<String>>)> = vec![];
    let mut seen_diffs: HashSet<(Hash, Hash, usize)> = HashSet::new();
    for (base, tree) in states_with_trees(view, since.1, &mut change_trees)? {
        let base_tree = change_tree(view, &mut change_trees, base)?;
        if base_tree == tree {
            continue;
        }
        let epoch = boundaries.partition_point(|&c| c <= base);
        if !seen_diffs.insert((base_tree, tree, epoch)) {
            continue;
        }
        let mut own_deleted = false;
        for p in found.lives.keys() {
            if !(paths.iter().any(|x| x == p) || is_it_in(&found.lives, p, base)) {
                continue;
            }
            let before = find(&cached, base_tree, p)?;
            let after = find(&cached, tree, p)?;
            if before != after {
                match after {
                    Some(file) => {
                        found.held.entry(file.hash).or_default();
                    }
                    None => own_deleted = true,
                }
            }
        }
        let renamed_own = if own_deleted {
            let edits = diff_trees(&cached, base_tree, tree)?;
            let own = found.among(&cached, paths, base, &edits)?;
            for edit in edits {
                if let Some(FileRef { hash, .. }) = edit.after
                    && own.contains(&edit.path)
                {
                    found.held.entry(hash).or_default();
                }
            }
            Some(own)
        } else {
            None
        };
        unique_states.push((base_tree, tree, renamed_own));
    }
    // What was shown in the chat, or pointed at, from whatever state of a directory.
    for path in found.lives.keys() {
        for hash in view.column::<Hash>("SELECT DISTINCT file FROM points WHERE path = ?1", (path,))? {
            found.held.entry(hash).or_default();
        }
    }
    let is_little = |data: &[u8]| data.iter().filter(|c| !c.is_ascii_whitespace()).take(LEAST).count() < LEAST;
    if since.0 == ChangeId(0) {
        let git_dir = crate::mirror::place(&view.project.dir, &view.project.file);
        if git_dir.exists() || git_dir.with_extension("past").exists() {
            // What Git has of them in branches that were merged or given up is in no change.
            let known: BTreeSet<Hash> = found.held.iter().filter(|(_, when)| when.is_some()).filter_map(|(hash, _)| view.blob(*hash).ok()).flat_map(|data| [Some(Hash::of(&data)), in_the_open(&data).map(|open| Hash::of(&open))]).flatten().collect();
            let in_git = view.project.mirror().and_then(|mirror| mirror.past_of(&found.lives.keys().cloned().collect(), &|data| !is_little(data) && !known.contains(&Hash::of(data))));
            // What everybody can read goes all the same.
            found.no_git = in_git.as_ref().err().map(|e| e.message.clone());
            for old in in_git.unwrap_or_default() {
                found.held.entry(old.content).or_default();
                if let Some(path) = old.also {
                    found.elsewhere.insert(old.content, (path, ", in its Git".into()));
                }
                found.in_git.insert(old.content, old.name);
            }
        }
    }
    if !found.held.is_empty() {
        let gone = forgotten_hashes(view)?;
        let remove: Vec<Hash> = found
            .held
            .keys()
            .copied()
            .filter(|hash| gone.contains(hash) || view.blob(*hash).is_ok_and(|data| is_little(&data)))
            .collect();
        for hash in remove {
            found.held.remove(&hash);
        }
    }

    let (head_id, head_tree) = head_id_tree(view)?;
    found.needed.clear();
    if !found.held.is_empty() {
        find_needed(&cached, head_tree, &found.held, &mut HashSet::new(), &mut String::new(), &mut found.needed)?;
    }
    let mut wanted: HashSet<Hash> = found
        .held
        .keys()
        .copied()
        .filter(|hash| found.elsewhere.get(hash).is_none_or(|(_, since)| since == IN_EDITS))
        .collect();
    if !wanted.is_empty() {
        let mut tree = (ChangeId(0), head_tree);
        let mut finished = false;
        let scan = view.each(
            &format!("SELECT c.change, p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change > {} ORDER BY c.change", since.0.0),
            |row| {
                let change = ChangeId(row.get(0)?);
                let path = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                if found.is_it(path, change) {
                    return Ok(());
                }
                if tree.0 != change {
                    tree = (change, change_tree(view, &mut change_trees, change)?);
                }
                if let Some(file) = find(&cached, tree.1, path)?
                    && wanted.remove(&file.hash)
                {
                    found.elsewhere.insert(file.hash, (path.to_string(), format!(" since {change}")));
                    if wanted.is_empty() {
                        finished = true;
                        return Err(Error::new("done", ""));
                    }
                }
                Ok(())
            },
        );
        if let Err(e) = scan && !finished {
            return Err(e);
        }
    }
    // Pass 2 over `states`: only check hashes still unresolved in `found.elsewhere`, pruning every
    // directory subtree in `tree` that contains none of them.
    let mut need_in_edits: HashSet<Hash> = found.held.keys().copied().filter(|hash| !found.elsewhere.contains_key(hash)).collect();
    if !need_in_edits.is_empty() && !unique_states.is_empty() {
        let mut has_target: HashMap<Hash, bool> = HashMap::new();
        let mut path_buf = String::new();
        let mut hits = vec![];
        for (base_tree, tree, renamed_own) in unique_states {
            if !has_gone(&cached, tree, &need_in_edits, &mut has_target)? {
                continue;
            }
            hits.clear();
            path_buf.clear();
            diff_for_others(&cached, Some(base_tree), Some(tree), &need_in_edits, &mut has_target, &mut path_buf, &mut hits)?;
            if hits.is_empty() {
                continue;
            }
            hits.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            for (path, hash) in hits.drain(..) {
                if !found.lives.contains_key(&path)
                    && renamed_own.as_ref().is_none_or(|own| !own.contains(&path))
                    && need_in_edits.remove(&hash)
                {
                    found.elsewhere.insert(hash, (path, IN_EDITS.into()));
                    if need_in_edits.is_empty() {
                        break;
                    }
                }
            }
            if need_in_edits.is_empty() {
                break;
            }
        }
    }
    found.seen = (head_id, at);
    found.open.clear();
    for (agent, base, tree) in view.rows::<(String, ChangeId, Hash)>("SELECT agent, base, tree FROM workspaces WHERE state IN ('active', 'lost')", ())? {
        if found.open.contains(&agent) {
            continue;
        }
        let base_tree = change_tree(view, &mut change_trees, base)?;
        if base_tree == tree {
            continue;
        }
        let mut edited = false;
        let mut own_deleted = false;
        for p in found.lives.keys() {
            if !(paths.iter().any(|x| x == p) || is_it_in(&found.lives, p, base)) {
                continue;
            }
            let before = find(&cached, base_tree, p)?;
            let after = find(&cached, tree, p)?;
            if before != after {
                if after.is_some() {
                    edited = true;
                    break;
                }
                own_deleted = true;
            }
        }
        if edited {
            found.open.insert(agent);
        } else if own_deleted {
            let edits = diff_trees(&cached, base_tree, tree)?;
            let own = found.among(&cached, paths, base, &edits)?;
            if edits.iter().any(|edit| edit.after.is_some() && own.contains(&edit.path)) {
                found.open.insert(agent);
            }
        }
    }
    Ok(found)
}

fn edits_one_of(source: &dyn Source, base_tree: Hash, tree: Hash, contents: &BTreeSet<Hash>) -> Result<bool> {
    Ok(base_tree != tree && diff_trees(source, base_tree, tree)?.iter().any(|d| d.after.is_some_and(|file| contents.contains(&file.hash))))
}

pub fn is_gone(view: &View, hash: Hash) -> Result<bool> {
    Ok(view.value::<i64>("SELECT 1 FROM forgotten WHERE hash = ?1", (hash,))?.is_some())
}

/// A content for somebody who compares it with its hash, so not the word that stands in its place.
pub fn content(view: &View, hash: Hash) -> Result<Arc<[u8]>> {
    if is_gone(view, hash)? { Err(missing("File content", hash)) } else { view.blob(hash) }
}

/// When something was forgotten last. A computer that knows an older time throws its receipts away (see back.rs).
pub fn last(view: &View) -> Result<Millis> {
    Ok(view.value::<Option<Millis>>("SELECT max(at) FROM forgotten", ())?.flatten().unwrap_or(0))
}

/// Something that was forgotten, as the computers keep it too: the hub may go back to before.
#[derive(Serialize, Deserialize)]
pub struct Gone {
    hash: Hash,
    path: String,
    by: String,
    pub at: Millis,
}

pub fn all(view: &View) -> Result<Vec<Gone>> {
    Ok(view.rows("SELECT hash, path, by, at FROM forgotten", ())?.into_iter().map(|(hash, path, by, at)| Gone { hash, path, by, at }).collect())
}

pub fn unknown<'a>(view: &View, gone: &'a [Gone]) -> Result<Vec<&'a Gone>> {
    gone.iter().map(|one| Ok(view.value::<i64>("SELECT 1 FROM forgotten WHERE hash = ?1 AND path = ?2", (one.hash, &one.path))?.is_none().then_some(one))).filter_map(Result::transpose).collect()
}

fn named(a: &Forget) -> Vec<String> {
    std::iter::once(&a.path).chain(&a.also).map(|path| path.trim_start_matches("./").to_string()).collect()
}

fn out_of_reach(project: &Project) -> Vec<String> {
    let elsewhere = project.policy().mirror.as_ref().map(|mirror| format!("{}: its history there is not ours to change", knujia_git::place(&mirror.remote)));
    elsewhere.into_iter().chain(["copies that somebody has made elsewhere, such as a clone".to_string(), "computers that are away, until they are in touch again".into(), "what was written about it in the chat, in tasks and in changes".into(), "what checks have built from it, for up to a day".into()]).collect()
}

const SECRET: &str = "If it was a password or a key, make it invalid where it is from. Whoever has seen it still has it.";

const THEIRS: &str = "Nobody can tell a password from their own lines, so those stay in their work, on top of what trunk has. They hear of it, and look at them before they land.";

/// The command, as somebody types it.
pub fn command(a: &Forget) -> String {
    format!("knujia forget {}{}", quoted(&a.path), a.also.iter().map(|path| format!(" --also {}", quoted(path))).collect::<String>())
}

/// `knujia forget <file>`: says what would be gone, and what can't be reached. With `for_good` it is.
pub fn forget(ctx: &Ctx, a: &Forget) -> Result<Reply> {
    if a.for_good { for_good(ctx, a, |_| true) } else { Ok(ahead(ctx.project, a)?.0) }
}

/// What would be gone, and the mark of it.
pub fn ahead(project: &Project, a: &Forget) -> Result<(Reply, Hash)> {
    let paths = named(a);
    project.read(|view| {
        let found = look(view, &paths, Found::default())?;
        is_something(view, &found, &paths)?;
        let reply = reply! { "would_be_gone": found.what(), "files": Some(found.lives.keys().collect::<Vec<_>>()).filter(|all| all.len() > 5), "somebody_edits_it": Some(some(&found.open, 10)).filter(|who| !who.is_empty()).map(|who| format!("{who}. {THEIRS}")), "stays": found.stays(view, &paths)?, "to_take_that_too": Some(found.also()).filter(|also| !also.is_empty()), "out_of_reach": out_of_reach(project), "first": SECRET, "next": format!("{} --for_good. Nothing brings it back then.", command(a)) };
        Ok((reply, found.mark()?))
    })
}

fn for_good(ctx: &Ctx, a: &Forget, is_seen: impl Fn(Hash) -> bool) -> Result<Reply> {
    let (paths, out_of_reach) = (named(a), out_of_reach(ctx.project));
    let mut reply = ctx.settle(|view| look(view, &paths, Found::default()), |tx, before| {
        // Others may have brought something meanwhile. To look only at that is quick.
        let known = before.held.len();
        let found = look(tx, &paths, before)?;
        if found.held.len() > known {
            return Ok(None);
        }
        if !is_seen(found.mark()?) {
            return Err(err!("moved", "Something has landed since you opened this page, and now something else would go.").status(409).next("Load the page again, then decide."));
        }
        is_something(tx, &found, &paths)?;
        // Later than the last time in any case, also if the clock was ahead then: see `last`.
        let (stays, at) = (found.stays(tx, &paths)?, now().max(last(tx)? + 1));
        let gone: Vec<Gone> = found.contents().into_iter().flat_map(|hash| found.lives.keys().map(move |path| Gone { hash, path: path.clone(), by: ctx.who.name.clone(), at })).collect();
        let theirs = take_out(tx, &gone.iter().collect::<Vec<_>>(), &found.in_git)?;
        Ok(Some(reply! { "gone": found.what(), "stays": stays, "still_in_edits_of": Some(some(&theirs, 10)).filter(|who| !who.is_empty()).map(|who| format!("{who}. {THEIRS}")), "out_of_reach": &out_of_reach, "next": SECRET }))
    })?;
    if let Err(e) = ctx.project.clean_up() {
        reply.put("not_yet", format!("Nobody can read it any more, but it is still in files on the hub's own disk. They are written anew within a quarter of an hour: {}", e.message));
    }
    Ok(reply)
}

fn is_something(view: &View, found: &Found, paths: &[String]) -> Result<()> {
    if !found.contents().is_empty() {
        return Ok(());
    }
    let path = short(&paths[0], 200);
    if found.elsewhere.keys().any(|hash| !found.needed.contains_key(hash)) {
        let next = format!("If it has to go there too: knujia forget {} {}", quoted(&paths[0]), found.also());
        return Err(err!("also_elsewhere", "All that {path} has held is in other files too: {}", found.stays(view, paths)?.join(" ")).status(409).next(next));
    }
    if let Some(still_in) = found.still_in(paths) {
        return Err(err!("still_there", "Nothing was taken out. {still_in}").status(409).next("Take it out there and land that. Then forget it."));
    }
    Err(if !found.needed.is_empty() || find(view, head_id_tree(view)?.1, &paths[0])?.is_some() {
        err!("still_there", "{path} has only held what trunk has now, and that is needed, or a few letters that any file may have.").status(409).next("Take out what has to go, or delete the file, and land that. Then forget it.")
    } else {
        err!("not_found", "Nothing is known that {path} has held, or it is forgotten already.").status(404).next("Give the path as it was in the project, such as config/keys.json: knujia show C3 says what a change had.")
    })
}

/// A path as somebody types it.
fn quoted(path: &str) -> String {
    if path.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c)) { path.into() } else { format!("'{}'", path.replace('\'', "'\\''")) }
}

/// What a content is called in Git.
fn git_name(data: &[u8]) -> String {
    let mut name = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
    name.update(format!("blob {}\0", data.len()).as_bytes());
    name.update(data);
    name.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// For nobody any more, from this moment on. What is left on the disk goes in [`Project::clean_up`]. Says in whose open work
/// edits of it stay.
fn take_out(tx: &Tx, gone: &[&Gone], in_git: &BTreeMap<Hash, String>) -> Result<BTreeSet<String>> {
    let already = forgotten_hashes(tx)?;
    let mut new: BTreeMap<Hash, &str> = BTreeMap::new();
    for one in gone {
        if !already.contains(&one.hash) {
            new.insert(one.hash, &one.by);
        }
    }
    let names: BTreeSet<&String> = gone.iter().map(|one| &one.path).collect();
    for one in gone {
        tx.run("INSERT OR IGNORE INTO forgotten (hash, path, by, at) VALUES (?1, ?2, ?3, ?4)", (one.hash, &one.path, &one.by, one.at))?;
    }
    let contents: BTreeSet<Hash> = new.keys().copied().collect();
    let by = gone.first().map_or("", |one| &one.by);
    let about = some(&names, 3);
    let cached = CachedSource::new(tx);
    let mut change_trees = HashMap::new();
    for s in tx.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        // It may be out with the one before it.
        let is_open = tx.submission(s.id)?.state == Landing::Open;
        if is_open {
            let base_tree = change_tree(tx, &mut change_trees, s.base)?;
            if edits_one_of(&cached, base_tree, s.handed, &contents)? || edits_one_of(&cached, base_tree, s.tree, &contents)? {
                let next = landing::leave_line(tx, &s)?.1.task.map_or_else(|| "land it again".into(), |task| format!("land it again, and if you are on something else by now, start {task} first"));
                talk::tell(tx, std::slice::from_ref(&s.agent), &format!("{by} has taken out for good what {about} held. {} \"{}\" had it, so that isn't in line any more. Its other edits are as they were: {next}.", s.id, short(&s.summary, 80)), None)?;
            }
        }
    }
    // Work that still has it goes on without. This comes before the contents go, so that edits can be put on top of what trunk has.
    let mut theirs = BTreeSet::new();
    for mut w in tx.all::<Workspace>("WHERE state IN ('active', 'lost')", ())? {
        let before = w.clone();
        if let Some(edits) = clean(tx, &mut w)? {
            theirs.extend((!edits.is_empty()).then(|| format!("{} ({})", w.agent, some(edits, 3))));
            work::store(tx, Some(&before), &mut w, "", false)?;
        }
    }
    let mut to_clean: BTreeSet<String> = tx.value::<String>(TO_CLEAN, ())?.and_then(|names| serde_json::from_str(&names).ok()).unwrap_or_default();
    for (hash, by) in &new {
        to_clean.extend(in_git.get(hash).cloned());
        // A hub that has gone back in time may not have it, and must not take it in either.
        if let Ok(data) = tx.blob(*hash) {
            to_clean.extend([Some(data.to_vec()), in_the_open(&data)].into_iter().flatten().map(|data| git_name(&data)));
        }
        let word = format!("{by} has taken out for good what was here.\n");
        let sql = "INSERT INTO objects (hash, is_tree, size, data) VALUES (?1, 0, ?2, ?3) ON CONFLICT (hash, is_tree) DO UPDATE SET size = excluded.size, data = excluded.data";
        tx.run(sql, (hash, word.len() as i64, [GONE, word.as_bytes()].concat()))?;
    }
    // Git has of a sealed file what stands in the open, and the one that trunk has now may have the same.
    if !to_clean.is_empty() {
        let (_, head_tree) = head_id_tree(tx)?;
        unmark_sealed(&cached, head_tree, &mut to_clean, &mut HashSet::new())?;
    }
    tx.run("INSERT OR REPLACE INTO settings (key, value) VALUES ('to_clean', ?1)", (Json(to_clean),))?;
    // Whoever hasn't got an answer yet gets it once more from here, and it may have the content in it.
    let word = reply! { "done": "It is done, but what you would read here is gone: something was just taken out of the project for good. knujia start says where you are." };
    tx.run("UPDATE calls SET reply = ?1", (serde_json::to_string(&word)?,))?;
    unprint(tx)?;
    tx.event("forgot", by, "", &some(&names, 5))?;
    // A day's copy that isn't there is due, so the housekeeping looks after the rest if this hub ends now.
    remove(&care::backup(&tx.project.dir, &tx.project.file))?;
    Ok(theirs)
}

/// Removes Git object names of sealed files still on trunk from `to_clean`, without allocating path strings.
fn unmark_sealed(source: &dyn Source, tree: Hash, to_clean: &mut BTreeSet<String>, visited: &mut HashSet<Hash>) -> Result<()> {
    if !visited.insert(tree) || to_clean.is_empty() {
        return Ok(());
    }
    for entry in source.tree(tree)?.entries() {
        match entry.node {
            Node::File(file) if file.kind == Kind::Sealed => {
                to_clean.remove(&git_name(&in_the_open(&source.blob(file.hash)?).unwrap_or_default()));
                if to_clean.is_empty() {
                    return Ok(());
                }
            }
            Node::File(_) => {}
            Node::Dir(below) => unmark_sealed(source, below, to_clean, visited)?,
        }
    }
    Ok(())
}

/// Whether something in a snapshot was forgotten. Most of them share nearly all of their directories, so each is read once.
fn has_gone(source: &dyn Source, tree: Hash, forgotten: &HashSet<Hash>, known: &mut HashMap<Hash, bool>) -> Result<bool> {
    if let Some(&has) = known.get(&tree) {
        return Ok(has);
    }
    for entry in source.tree(tree)?.entries() {
        let found = match entry.node {
            Node::Dir(below) => has_gone(source, below, forgotten, known)?,
            Node::File(file) => forgotten.contains(&file.hash),
        };
        if found {
            known.insert(tree, true);
            return Ok(true);
        }
    }
    known.insert(tree, false);
    Ok(false)
}

/// What a check prints may have it too, and so has whatever says how that went.
fn unprint(tx: &Tx) -> Result<()> {
    const WORD: &str = "What was printed here is gone: something in those files was taken out for good.";
    debug_assert!(!WORD.contains('\''));
    let forgotten = forgotten_hashes(tx)?;
    if forgotten.is_empty() {
        return Ok(());
    }
    let cached = CachedSource::new(tx);
    let mut known = HashMap::new();
    // Nobody knows any more what was in a snapshot that isn't there.
    let mut had_it = |tree: Hash| match has_gone(&cached, tree, &forgotten, &mut known) {
        Ok(has) => has,
        Err(_) => {
            known.insert(tree, true);
            true
        }
    };
    // It was checked together with what others have landed, so what is said about work isn't only from its own files.
    let mut about = HashSet::new();
    let mut outputs: Vec<String> = vec![];
    let mut seen_outputs: HashSet<String> = HashSet::new();
    let mut scrub_runs: Vec<i64> = vec![];
    tx.each(&format!("SELECT id, tree, output, work FROM check_runs WHERE output <> '' AND output <> '{WORD}'"), |row| {
        let tree: Hash = row.get(1)?;
        if had_it(tree) {
            let id: i64 = row.get(0)?;
            let output = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            let Json(work): Json<Vec<i64>> = row.get(3)?;
            about.extend(work.into_iter().map(SubmissionId));
            scrub_runs.push(id);
            if !seen_outputs.contains(output) {
                let owned = output.to_string();
                seen_outputs.insert(owned.clone());
                outputs.push(owned);
            }
        }
        Ok(())
    })?;
    for id in scrub_runs {
        tx.run("UPDATE check_runs SET output = ?2 WHERE id = ?1", (id, WORD))?;
    }
    if !outputs.is_empty() {
        let min_len = outputs.iter().map(String::len).min().unwrap_or(0);
        let mut updates: Vec<(i64, String)> = vec![];
        tx.each("SELECT id, spec FROM tasks WHERE spec <> ''", |row| {
            let spec = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
            if spec.len() < min_len {
                return Ok(());
            }
            let mut current: Option<String> = None;
            for out in &outputs {
                let text = current.as_deref().unwrap_or(spec);
                if text.len() >= out.len() && text.contains(out.as_str()) {
                    current = Some(text.replace(out.as_str(), WORD));
                }
            }
            if let Some(updated) = current {
                updates.push((row.get(0)?, updated));
            }
            Ok(())
        })?;
        for (id, spec) in updates {
            tx.run("UPDATE tasks SET spec = ?2 WHERE id = ?1", (id, &spec))?;
        }
    }
    let mut scrub_subs: Vec<SubmissionId> = vec![];
    tx.each(
        &format!("SELECT id, tree, handed FROM submissions WHERE json_extract(detail, '$.output') IS NOT NULL AND json_extract(detail, '$.output') <> '{WORD}'"),
        |row| {
            let id: SubmissionId = row.get(0)?;
            let tree: Hash = row.get(1)?;
            let handed: Hash = row.get(2)?;
            if about.contains(&id) || had_it(tree) || had_it(handed) {
                scrub_subs.push(id);
            }
            Ok(())
        },
    )?;
    if !scrub_subs.is_empty() {
        let mut targets: HashSet<String> = HashSet::with_capacity(scrub_subs.len());
        for &id in &scrub_subs {
            tx.run("UPDATE submissions SET detail = json_set(detail, '$.output', ?2) WHERE id = ?1", (id, WORD))?;
            targets.insert(id.to_string());
        }
        let mut msg_ids: Vec<i64> = vec![];
        tx.each("SELECT id, target FROM messages WHERE sender = '' AND target <> '' AND instr(text, char(10))", |row| {
            let target = row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
            if targets.contains(target) {
                msg_ids.push(row.get(0)?);
            }
            Ok(())
        })?;
        for id in msg_ids {
            tx.run("UPDATE messages SET text = substr(text, 1, instr(text, char(10))) || ?2 WHERE id = ?1", (id, WORD))?;
        }
    }
    Ok(())
}

/// The hub had gone back to before this. Nobody gets to see it in between.
pub fn once_more(project: &Project, gone: &[Gone]) -> Result<()> {
    if project.read(|view| Ok(unknown(view, gone)?.is_empty()))? {
        return Ok(());
    }
    let (names, contents): (BTreeSet<String>, BTreeSet<Hash>) = gone.iter().map(|one| (one.path.clone(), one.hash)).unzip();
    let in_git = project.mirror().and_then(|mirror| mirror.past_of(&names, &|data| contents.contains(&Hash::of(data)))).unwrap_or_default().into_iter().map(|old| (old.content, old.name)).collect();
    project.write(|tx| {
        let gone = unknown(tx, gone)?;
        let Some(one) = gone.first() else { return Ok(()) };
        take_out(tx, &gone, &in_git)?;
        let names: BTreeSet<&String> = gone.iter().map(|one| &one.path).collect();
        talk::tell(tx, std::slice::from_ref(&one.by), &format!("The hub had gone back to before you took out for good what {} held. That is taken out again.", some(names, 5)), None)
    })?;
    project.went("housekeeping", &project.clean_up());
    Ok(())
}

/// A snapshot with nothing in its edits since `base`, and under these `names`, that was forgotten: trunk has the say there.
/// Also gives what each file with something has now.
pub fn without(view: &View, draft: &mut Draft, base: Hash, tree: Hash, names: Vec<String>) -> Result<(Hash, Edits)> {
    let mut better = Edits::new();
    if base == tree && names.is_empty() {
        return Ok((tree, better));
    }
    let gone = forgotten_hashes(view)?;
    if gone.is_empty() {
        return Ok((tree, better));
    }
    let edits = diff_trees(draft, base, tree)?;
    let edited = edits.iter().map(|d| d.path.clone());
    let mut head: Option<Hash> = None;
    for path in names.into_iter().chain(edited).collect::<BTreeSet<_>>() {
        if let Some(file) = find(draft, tree, &path)?
            && gone.contains(&file.hash)
        {
            let head_tree = match head {
                Some(h) => h,
                None => {
                    let h = head_id_tree(view)?.1;
                    head = Some(h);
                    h
                }
            };
            better.insert(path.clone(), find(draft, head_tree, &path)?);
        }
    }
    // If it was moved to where it is gone now, it is back at its old place, or trunk would lose the file.
    if edits.iter().any(|d| d.before.is_none() && better.contains_key(&d.path)) {
        let head_tree = match head {
            Some(h) => h,
            None => head_id_tree(view)?.1,
        };
        let names: HashSet<String> = view.column("SELECT DISTINCT path FROM forgotten", ())?.into_iter().collect();
        for d in edits.iter().filter(|d| d.after.is_none() && names.contains(&d.path)) {
            better.insert(d.path.clone(), find(draft, head_tree, &d.path)?);
        }
    }
    Ok((if better.is_empty() { tree } else { draft.apply(tree, &better)?.tree }, better))
}

/// Takes that out of work, wherever it comes from. As long as the contents are still there, edits of such a file go on
/// top of what trunk has, and only those that don't fit go with it. If there was something, its agent hears of it, and the
/// answer is in which of these files they still have edits.
pub fn clean(tx: &Tx, w: &mut Workspace) -> Result<Option<Vec<String>>> {
    let mut draft = Draft::new(&**tx);
    let names = tx.column("SELECT DISTINCT path FROM forgotten", ())?;
    let (tree, better) = without(tx, &mut draft, w.base_tree, w.tree, names)?;
    if better.is_empty() {
        return Ok(None);
    }
    // Nobody can merge with what is gone, so from here on it is as on trunk there.
    let base = draft.apply(w.base_tree, &better)?.tree;
    let is_there = |tree: Hash, path: &str| Ok::<_, Error>(find(&draft, tree, path)?.is_none_or(|file| draft.blob(file.hash).is_ok_and(|data| Hash::of(&data) == file.hash)));
    let mut are_there = true;
    for path in better.keys() {
        are_there &= is_there(w.base_tree, path)? && is_there(w.tree, path)?;
    }
    let merged = if are_there { Some(merging::merge(tx, &mut draft, w, w.base_tree, w.tree, base)?) } else { None };
    w.tree = match merged {
        None => tree,
        Some((merged, how)) => {
            let fits = |path: &str| Ok::<_, Error>(how.conflicts.iter().all(|c| c.path != path) && find(&draft, merged, path)?.is_none_or(|file| !is_gone(tx, file.hash).unwrap_or(true)));
            let lost: Edits = better.iter().filter_map(|(path, file)| fits(path).map(|fits| (!fits).then(|| (path.clone(), *file))).transpose()).collect::<Result<_>>()?;
            draft.apply(merged, &lost)?.tree
        }
    };
    w.base_tree = base;
    tx.put(&tx.pack(draft.new)?)?;
    tell(tx, &w.agent, &better)?;
    let view: &View = tx;
    let mut edited = vec![];
    for (path, on_trunk) in &better {
        if let Some(file) = find(view, w.tree, path)? && Some(file) != *on_trunk {
            edited.push(path.clone());
        }
    }
    Ok(Some(edited))
}

/// No merge can tell a password from an edit. So whoever edits a file that something was taken out of looks at their own
/// lines once before these land.
pub fn look_first(tx: &Tx, w: &Workspace) -> Result<Option<Reply>> {
    if last(tx)? == 0 {
        return Ok(None);
    }
    // Under each name that it has got since, too.
    let names: HashMap<String, (i64, Millis, String)> = tx.rows::<(String, i64, Millis, String)>(
        "WITH RECURSIVE names (path, at, by) AS (
           SELECT p.id, f.at, f.by FROM forgotten f JOIN paths p ON p.path = f.path
           UNION SELECT c.path, n.at, n.by FROM names n JOIN change_paths c ON c.moved_from = n.path)
         SELECT p.path, p.id, max(n.at), n.by FROM names n JOIN paths p ON p.id = n.path GROUP BY p.id",
        (),
    )?.into_iter().map(|(path, id, at, by)| (path, (id, at, by))).collect();
    let mut new: BTreeMap<String, String> = BTreeMap::new();
    for edit in diff_trees(&**tx, w.base_tree, w.tree)? {
        let Some((id, at, by)) = names.get(&edit.path) else { continue };
        // Once for each time that something was.
        let sql = "INSERT INTO looked (agent, path, at) VALUES (?1, ?2, ?3) ON CONFLICT (agent, path) DO UPDATE SET at = excluded.at WHERE at < excluded.at";
        if tx.run(sql, (&w.agent, id, at))? > 0 {
            new.insert(edit.path, by.clone());
        }
    }
    let Some(by) = new.values().next() else { return Ok(None) };
    Ok(Some(reply! {
        "not_landed": format!("{by} has taken something out of {} for good, such as a password, and you edit that file.", some(new.keys(), 5)),
        "next": "Look at your own lines of it, also where you have moved it to: what lands is there for everybody again. Then land again.",
    }))
}

pub fn tell(tx: &Tx, agent: &str, better: &Edits) -> Result<()> {
    let text = format!("What {} held was taken out of the project for good. In your work it holds what trunk has now, with your edits on top as far as they fit: if they have a password in them, take that out too. The rest is as it was.", some(better.keys(), 3));
    talk::tell(tx, &[agent], &text, None)
}

/// The names that Git has for what is still on the disk.
const TO_CLEAN: &str = "SELECT value FROM settings WHERE key = 'to_clean'";

impl Project {
    /// For somebody who has read on the site what goes: `seen` is the mark of that.
    pub fn forget_for_good(&self, who: &Caller, a: &Forget, seen: Option<Hash>) -> Result<()> {
        let who = &self.meet(who, true)?;
        for_good(&Ctx { project: self, who, id: "", late: false }, a, |mark| seen == Some(mark)).map(drop)
    }

    /// Nothing of it is left on the hub's disk. If something is in the way, the housekeeping tries again.
    pub fn clean_up(&self) -> Result<()> {
        let Some(names) = self.read(|view| view.value::<String>(TO_CLEAN, ()))? else { return Ok(()) };
        // First, as then nobody reads any more what was there before, and nothing more is made from it. If it doesn't get
        // that far now, all else is cleaned all the same, and once more with it.
        let is_rewritten = self.db.rewrite();
        // What everybody is answered from comes before Git, which can fail.
        self.forget_versions();
        self.index.renew()?;
        let copy = care::backup(&self.dir, &self.file);
        remove(&copy)?;
        remove(&copy.with_extension("new"))?;
        let git_dir = crate::mirror::place(&self.dir, &self.file);
        if git_dir.exists() || git_dir.with_extension("past").exists() {
            self.mirror()?.without(&serde_json::from_str::<HashSet<String>>(&names).unwrap_or_default())?;
        }
        self.past.renew();
        for old in care::set_aside(&self.dir, &self.file) {
            std::fs::remove_dir_all(self.dir.join("damaged").join(old))?;
        }
        if !self.remove_clones()? {
            return Err(err!("busy", "Somebody is just taking a copy of it with Git.").status(503));
        }
        is_rewritten?;
        // Something else may have been taken out meanwhile.
        self.write(|tx| tx.run("DELETE FROM settings WHERE key = 'to_clean' AND value = ?1", (names,)).map(drop))
    }
}

pub(crate) fn remove(file: &Path) -> Result<()> {
    std::fs::remove_file(file).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e.into()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::chain;
    use knujia_core::ids::{CheckpointId, WorkspaceId};
    use knujia_core::objects::{EMPTY_TREE, Entry, Tree, files};
    use serde_json::{Map, Value, json};
    use std::time::{Duration, Instant};

    fn open_project(dir: &Path, name: &str) -> Arc<Project> {
        let path = dir.join("hub/projects").join(format!("{name}.db"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        Project::open(name, &path).unwrap()
    }

    fn put_change(tx: &Tx, tree: Hash, at: Millis) -> ChangeId {
        tx.add_change(Change { at, ..Change::new(ChangeKind::Land, tree) }).unwrap().id
    }

    fn make_tree(tx: &Tx, base: Hash, entries: &[(&str, Option<&[u8]>)]) -> Hash {
        let mut draft = Draft::new(&**tx);
        let mut edits = Edits::new();
        for (path, data) in entries {
            let file = data.map(|bytes| FileRef { kind: Kind::File, hash: draft.put_blob(bytes.to_vec()) });
            edits.insert((*path).to_string(), file);
        }
        let tree = draft.apply(base, &edits).unwrap().tree;
        let packed = tx.pack(draft.new).unwrap();
        assert!(tx.put(&packed).unwrap());
        tree
    }

    /// Reference SQL implementation of `states()` directly from `STATES`.
    fn reference_states(view: &View, since: Millis) -> Vec<(ChangeId, Hash)> {
        let each = STATES.iter().flat_map(|(table, columns, base, at)| {
            columns.iter().map(move |tree| format!("SELECT ifnull({base}, 1), {tree} FROM {table} WHERE {at} >= ?1 AND {tree} NOT IN (SELECT tree FROM changes)"))
        });
        let mut rows: Vec<(ChangeId, Hash)> = view.rows(&each.collect::<Vec<_>>().join(" UNION "), (since,)).unwrap();
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    #[test]
    fn states_matches_sql_with_non_monotonic_change_timestamps() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "nonmono");
        let (t_desk_early, t_desk_mid, t_desk_tie, t_desk_late, t_run_a, t_run_b, t_trunk, t_ws, t_cp, t_sub_h, t_sub_t, t_taken) = project
            .write(|tx| {
                // C1 is the initial Start change; set its timestamp explicitly so ordering is deterministic.
                tx.run("UPDATE changes SET at = 1000 WHERE id = 1", ())?;
                let mut prev = *EMPTY_TREE;
                let mut add = |name: &str, text: &[u8], at: Millis| -> Hash {
                    let tree = make_tree(tx, prev, &[(name, Some(text))]);
                    put_change(tx, tree, at);
                    prev = tree;
                    tree
                };
                // Non-monotonic timestamps: C1=1000, C2=5000, C3=3000, C4=3000, C5=2000, C6=6000.
                let _c2 = add("f2.txt", b"content two", 5000);
                let _c3 = add("f3.txt", b"content three", 3000);
                let _c4 = add("f4.txt", b"content four", 3000);
                let c5 = add("f5.txt", b"content five", 2000);
                let _c6 = add("f6.txt", b"content six", 6000);

                let t_desk_early = make_tree(tx, *EMPTY_TREE, &[("d1.txt", Some(b"desk early"))]);
                let t_desk_mid = make_tree(tx, *EMPTY_TREE, &[("d2.txt", Some(b"desk mid"))]);
                let t_desk_tie = make_tree(tx, *EMPTY_TREE, &[("d3.txt", Some(b"desk tie"))]);
                let t_desk_late = make_tree(tx, *EMPTY_TREE, &[("d4.txt", Some(b"desk late"))]);
                let t_run_a = make_tree(tx, *EMPTY_TREE, &[("r1.txt", Some(b"run a"))]);
                let t_run_b = make_tree(tx, *EMPTY_TREE, &[("r2.txt", Some(b"run b"))]);
                let t_ws = make_tree(tx, *EMPTY_TREE, &[("w1.txt", Some(b"ws edit"))]);
                let t_cp = make_tree(tx, *EMPTY_TREE, &[("cp1.txt", Some(b"cp edit"))]);
                let t_sub_h = make_tree(tx, *EMPTY_TREE, &[("sh.txt", Some(b"sub handed"))]);
                let t_sub_t = make_tree(tx, *EMPTY_TREE, &[("st.txt", Some(b"sub tree"))]);
                let t_taken = make_tree(tx, *EMPTY_TREE, &[("tk.txt", Some(b"taken tree"))]);

                // Desks across all timestamp boundaries + one pointing to a trunk tree (must be excluded).
                for (stamp, tree, at) in [
                    (1i64, t_desk_early, 500i64),  // before all changes -> ifnull(..., 1) = C1
                    (2, t_desk_mid, 2500),         // <= 2500 are {C1(1000), C5(2000)} -> max id = C5
                    (3, t_desk_tie, 3000),         // <= 3000 are {C1, C3, C4, C5} -> max id = C5
                    (4, t_desk_late, 6500),        // <= 6500 -> max id = C6
                    (5, c5, 4000),                 // trunk tree -> excluded
                ] {
                    tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', ?1, 1, ?2, ?3)", (stamp, tree, at))?;
                }
                // Check runs across boundaries + duplicate tree + trunk tree.
                for (tree, at) in [(t_run_a, 1500i64), (t_run_b, 4999), (t_run_b, 5000), (c5, 5500)] {
                    tx.run(
                        "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work) VALUES (?1, 't', 'true', 0, 'out', 1, 0, ?2, '[]')",
                        (tree, at),
                    )?;
                }
                // Workspaces, checkpoints, submissions, taken.
                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'ann', 'active', 2, ?1, ?2, '', '[]', 2000, 4200)",
                    (c5, t_ws),
                )?;
                tx.run(
                    "INSERT INTO checkpoints (id, workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (1, 1, 3, ?1, ?2, '[]', '', 1, 3100)",
                    (c5, t_cp),
                )?;
                tx.run(
                    "INSERT INTO submissions (id, workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                     VALUES (1, 1, 'ann', '', ?1, 4, ?2, ?3, 's', 'w', '', '[]', 0, 'failed', '{}', 2000, 5200)",
                    (t_sub_h, c5, t_sub_t),
                )?;
                tx.run("INSERT INTO taken (id, work, base_tree, tree) VALUES (1, 1, ?1, ?2)", (c5, t_taken))?;
                Ok((t_desk_early, t_desk_mid, t_desk_tie, t_desk_late, t_run_a, t_run_b, c5, t_ws, t_cp, t_sub_h, t_sub_t, t_taken))
            })
            .unwrap();

        project
            .read(|view| {
                for since in [0, 1000, 2500, 3500, 5000, 7000] {
                    let mut got = states(view, since)?;
                    got.sort_unstable();
                    got.dedup();
                    let expected = reference_states(view, since);
                    assert_eq!(got, expected, "mismatch at since={since}");
                }
                let all = states(view, 0)?;
                assert!(all.contains(&(ChangeId(1), t_desk_early)));
                assert!(all.contains(&(ChangeId(5), t_desk_mid)));
                assert!(all.contains(&(ChangeId(5), t_desk_tie)));
                assert!(all.contains(&(ChangeId(6), t_desk_late)));
                assert!(all.contains(&(ChangeId(1), t_run_a)));
                assert!(all.contains(&(ChangeId(5), t_run_b)));
                assert!(all.contains(&(ChangeId(2), t_ws)));
                assert!(all.contains(&(ChangeId(3), t_cp)));
                assert!(all.contains(&(ChangeId(4), t_sub_h)));
                assert!(all.contains(&(ChangeId(4), t_sub_t)));
                assert!(all.contains(&(ChangeId(2), t_taken)));
                assert!(!all.iter().any(|(_, t)| *t == t_trunk), "trunk trees must be excluded");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn needed_preserves_lexicographical_last_path_for_duplicate_hashes() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "tiebreak");
        let shared_a = b"shared_secret_alpha_123456";
        let shared_b = b"shared_secret_beta_789012";
        project
            .write(|tx| {
                // First put both secrets in target.txt, then replace target.txt while keeping copies in paths
                // where directory walk order ("a" < "a-b.txt") differs from path order ("a-b.txt" < "a/z.txt")
                // and across identical subdirectories ("dir1/sub/f.txt" vs "dir2/sub/f.txt").
                let t2 = make_tree(tx, *EMPTY_TREE, &[("target.txt", Some(shared_a))]);
                put_change(tx, t2, 100);
                let t3 = make_tree(tx, t2, &[("target.txt", Some(shared_b))]);
                put_change(tx, t3, 200);
                let t4 = make_tree(
                    tx,
                    t3,
                    &[
                        ("target.txt", Some(b"cleaned_out_now")),
                        ("a-b.txt", Some(shared_a)),
                        ("a/z.txt", Some(shared_a)),
                        ("dir1/sub/f.txt", Some(shared_b)),
                        ("dir2/sub/f.txt", Some(shared_b)),
                        ("clean1/x.txt", Some(b"clean shared dir")),
                        ("clean2/x.txt", Some(b"clean shared dir")),
                    ],
                );
                put_change(tx, t4, 300);
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let found = look(view, &["target.txt".into()], Found::default())?;
                let head = view.head()?;
                let expected: BTreeMap<Hash, String> = files(view, head.tree)?
                    .into_iter()
                    .filter(|(_, file)| found.held.contains_key(&file.hash))
                    .map(|(path, file)| (file.hash, path))
                    .collect();
                assert_eq!(found.needed, expected);
                // Specifically assert "a/z.txt" wins over "a-b.txt" ('/' = 0x2F > '-' = 0x2D)
                // and "dir2/sub/f.txt" wins over "dir1/sub/f.txt".
                assert_eq!(found.needed.get(&Hash::of(shared_a)).map(String::as_str), Some("a/z.txt"));
                assert_eq!(found.needed.get(&Hash::of(shared_b)).map(String::as_str), Some("dir2/sub/f.txt"));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn has_gone_memoizes_clean_and_dirty_shared_subtrees_accurately() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "hasgone");
        let secret = b"top_secret_value_0001";
        let (clean_root, dirty_root_early, dirty_after_clean, clean_only_sibling, missing_tree) = project
            .write(|tx| {
                let clean_root = make_tree(tx, *EMPTY_TREE, &[("a/f1.txt", Some(b"clean one")), ("b/f2.txt", Some(b"clean two"))]);
                // Dirty file in `a/` followed by clean dir `z/` (tests short-circuiting doesn't poison `z/`).
                let dirty_root_early = make_tree(tx, *EMPTY_TREE, &[("a/secret.txt", Some(secret)), ("z/ok.txt", Some(b"clean sibling"))]);
                // Clean dir `a/` followed by dirty dir `z/`.
                let dirty_after_clean = make_tree(tx, *EMPTY_TREE, &[("a/f1.txt", Some(b"clean one")), ("z/secret.txt", Some(secret))]);
                // Only the `z/ok.txt` subtree (must remain clean even after dirty_root_early short-circuited!).
                let clean_only_sibling = make_tree(tx, *EMPTY_TREE, &[("z/ok.txt", Some(b"clean sibling"))]);
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'a/secret.txt', 'eva', 100)", (Hash::of(secret),))?;
                Ok((clean_root, dirty_root_early, dirty_after_clean, clean_only_sibling, Hash::of(b"not_in_store")))
            })
            .unwrap();

        project
            .write(|tx| {
                let forgotten = forgotten_hashes(tx)?;
                let cached = CachedSource::new(tx);
                let mut known = HashMap::new();
                assert!(!has_gone(&cached, clean_root, &forgotten, &mut known)?);
                assert!(has_gone(&cached, dirty_root_early, &forgotten, &mut known)?);
                assert!(!has_gone(&cached, clean_only_sibling, &forgotten, &mut known)?);
                assert!(has_gone(&cached, dirty_after_clean, &forgotten, &mut known)?);
                // Re-querying memoized results must stay identical.
                assert!(!has_gone(&cached, clean_root, &forgotten, &mut known)?);
                assert!(has_gone(&cached, dirty_root_early, &forgotten, &mut known)?);
                assert!(!has_gone(&cached, clean_only_sibling, &forgotten, &mut known)?);
                assert!(has_gone(&cached, dirty_after_clean, &forgotten, &mut known)?);
                assert!(has_gone(&cached, missing_tree, &forgotten, &mut known).is_err());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn unprint_deduplicates_outputs_skips_scrubbed_and_scrubs_tasks_submissions_and_messages() {
        const WORD: &str = "What was printed here is gone: something in those files was taken out for good.";
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "unprint_edge");
        let secret = b"secret_in_check_run_987654";

        project
            .write(|tx| {
                let clean_tree = make_tree(tx, *EMPTY_TREE, &[("ok.txt", Some(b"just fine"))]);
                let dirty_tree = make_tree(tx, *EMPTY_TREE, &[("secret.txt", Some(secret)), ("ok.txt", Some(b"just fine"))]);
                let c2 = put_change(tx, clean_tree, 100);
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'secret.txt', 'eva', 200)", (Hash::of(secret),))?;

                // Workspace for submissions.
                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'ann', 'closed', ?1, ?2, ?2, '', '[]', 100, 100)",
                    (c2, clean_tree),
                )?;

                // Check runs:
                // 1-3: dirty, repeated identical output "line: leaked_token_xyz"
                // 4: dirty, shorter substring output "leaked_token_xyz" (order matters!)
                // 5: dirty, already scrubbed WORD
                // 6: clean, distinct output "keep_this_clean_output"
                // 7: dirty, work=[1] (so S1 gets scrubbed even though S1's own trees are clean!)
                let runs = [
                    (dirty_tree, "line: leaked_token_xyz", "[]"),
                    (dirty_tree, "line: leaked_token_xyz", "[]"),
                    (dirty_tree, "line: leaked_token_xyz", "[]"),
                    (dirty_tree, "leaked_token_xyz", "[]"),
                    (dirty_tree, WORD, "[]"),
                    (clean_tree, "keep_this_clean_output", "[]"),
                    (dirty_tree, "other_secret_out", "[1]"),
                ];
                for (i, (tree, output, work)) in runs.iter().enumerate() {
                    tx.run(
                        "INSERT INTO check_runs (id, tree, name, run, passed, output, ms, forgotten, at, work) VALUES (?1, ?2, 'test', 'cmd', 0, ?3, 1, 0, 150, ?4)",
                        ((i + 1) as i64, *tree, *output, *work),
                    )?;
                }

                // Tasks:
                // T1: matches both longer output and shorter output (longer runs first -> single WORD for "line: leaked_token_xyz", then WORD for bare "leaked_token_xyz")
                // T2: matches other_secret_out
                // T3: matches only clean check output (must stay untouched)
                // T4: empty spec
                let tasks = [
                    (1i64, "See line: leaked_token_xyz and also leaked_token_xyz here."),
                    (2, "Failure: other_secret_out"),
                    (3, "Clean: keep_this_clean_output"),
                    (4, ""),
                ];
                for (id, spec) in tasks {
                    tx.run(
                        "INSERT INTO tasks (id, title, spec, priority, state, made_by, result, at, updated) VALUES (?1, 't', ?2, 1, 'open', 'eva', '', 100, 100)",
                        (id, spec),
                    )?;
                }

                // Submissions:
                // S1: clean trees, but referenced by dirty check run 7 (`work=[1]`) -> scrubbed
                // S2: dirty tree -> scrubbed
                // S3: dirty handed -> scrubbed
                // S4: clean trees, not in `about` -> untouched
                // S5: no `$.output` in detail -> untouched
                let subs = [
                    (1i64, clean_tree, clean_tree, json!({ "output": "other_secret_out" }).to_string()),
                    (2, dirty_tree, clean_tree, json!({ "output": "bad tree out" }).to_string()),
                    (3, clean_tree, dirty_tree, json!({ "output": "bad handed out" }).to_string()),
                    (4, clean_tree, clean_tree, json!({ "output": "keep_this_clean_output" }).to_string()),
                    (5, dirty_tree, dirty_tree, json!({ "other": "val" }).to_string()),
                ];
                for (id, tree, handed, detail) in subs {
                    tx.run(
                        "INSERT INTO submissions (id, workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                         VALUES (?1, 1, 'ann', '', ?2, ?3, ?4, ?5, 's', 'w', '', '[]', 0, 'failed', ?6, 100, 100)",
                        (id, handed, c2, clean_tree, tree, detail),
                    )?;
                }

                // Messages:
                // M1..M4: hub messages for S1..S4 with newline
                // M5: hub message for S1 without newline (untouched)
                // M6: non-hub message for S1 with newline (untouched)
                let msgs = [
                    (1i64, "", "S1", "S1 failed\nother_secret_out"),
                    (2, "", "S2", "S2 failed\nbad tree out"),
                    (3, "", "S3", "S3 failed\nbad handed out"),
                    (4, "", "S4", "S4 failed\nkeep_this_clean_output"),
                    (5, "", "S1", "S1 single line no newline"),
                    (6, "ann", "S1", "Agent msg\nkeep me"),
                ];
                for (id, sender, target, text) in msgs {
                    tx.run(
                        "INSERT INTO messages (id, sender, target, text, state, at) VALUES (?1, ?2, ?3, ?4, 'said', 100)",
                        (id, sender, target, text),
                    )?;
                }

                unprint(tx)?;
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let run_out = |id: i64| view.value::<String>("SELECT output FROM check_runs WHERE id = ?1", (id,)).unwrap().unwrap();
                for id in [1, 2, 3, 4, 5, 7] {
                    assert_eq!(run_out(id), WORD, "check_run {id}");
                }
                assert_eq!(run_out(6), "keep_this_clean_output");

                let task_spec = |id: i64| view.value::<String>("SELECT spec FROM tasks WHERE id = ?1", (id,)).unwrap().unwrap();
                assert_eq!(task_spec(1), format!("See {WORD} and also {WORD} here."));
                assert_eq!(task_spec(2), format!("Failure: {WORD}"));
                assert_eq!(task_spec(3), "Clean: keep_this_clean_output");
                assert_eq!(task_spec(4), "");

                let sub_out = |id: i64| view.value::<Option<String>>("SELECT json_extract(detail, '$.output') FROM submissions WHERE id = ?1", (id,)).unwrap().flatten();
                for id in [1, 2, 3] {
                    assert_eq!(sub_out(id).as_deref(), Some(WORD), "submission {id}");
                }
                assert_eq!(sub_out(4).as_deref(), Some("keep_this_clean_output"));
                assert_eq!(sub_out(5), None);

                let msg_text = |id: i64| view.value::<String>("SELECT text FROM messages WHERE id = ?1", (id,)).unwrap().unwrap();
                assert_eq!(msg_text(1), format!("S1 failed\n{WORD}"));
                assert_eq!(msg_text(2), format!("S2 failed\n{WORD}"));
                assert_eq!(msg_text(3), format!("S3 failed\n{WORD}"));
                assert_eq!(msg_text(4), "S4 failed\nkeep_this_clean_output");
                assert_eq!(msg_text(5), "S1 single line no newline");
                assert_eq!(msg_text(6), "Agent msg\nkeep me");
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn unprint_returns_early_when_forgotten_is_empty_and_deduplicates_word_substring_outputs() {
        const WORD: &str = "What was printed here is gone: something in those files was taken out for good.";
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "unprint_word_sub");
        let secret = b"secret_for_word_substring_check_0001";

        project
            .write(|tx| {
                let dirty = make_tree(tx, *EMPTY_TREE, &[("s.txt", Some(secret))]);
                put_change(tx, dirty, 100);
                // Three dirty runs sharing an output ("gone") that is a substring of WORD.
                for id in 1..=3i64 {
                    tx.run(
                        "INSERT INTO check_runs (id, tree, name, run, passed, output, ms, forgotten, at, work) VALUES (?1, ?2, 't', 'c', 0, 'gone', 1, 0, 100, '[]')",
                        (id, dirty),
                    )?;
                }
                tx.run(
                    "INSERT INTO tasks (id, title, spec, priority, state, made_by, result, at, updated) VALUES (1, 't', 'status: gone', 1, 'open', 'eva', '', 100, 100)",
                    (),
                )?;
                // With empty `forgotten`, unprint is a complete no-op.
                unprint(tx)?;
                assert_eq!(tx.value::<String>("SELECT output FROM check_runs WHERE id = 1", ())?.as_deref(), Some("gone"));
                assert_eq!(tx.value::<String>("SELECT spec FROM tasks WHERE id = 1", ())?.as_deref(), Some("status: gone"));

                // Once forgotten, deduplication replaces 'gone' once rather than repeatedly inside WORD.
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 's.txt', 'eva', 200)", (Hash::of(secret),))?;
                unprint(tx)?;
                for id in 1..=3i64 {
                    assert_eq!(tx.value::<String>("SELECT output FROM check_runs WHERE id = ?1", (id,))?.as_deref(), Some(WORD));
                }
                assert_eq!(tx.value::<String>("SELECT spec FROM tasks WHERE id = 1", ())?.as_deref(), Some(format!("status: {WORD}").as_str()));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn incremental_look_without_and_clean_preserve_semantics() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "incr");
        let secret1 = b"first_secret_payload_11111_long_enough_for_rename_detection\n";
        let secret2 = b"second_secret_payload_22222_long_enough_for_rename_detection\n";

        let (c2, c3, t_trunk) = project
            .write(|tx| {
                let t2 = make_tree(tx, *EMPTY_TREE, &[("secret.txt", Some(secret1)), ("keep.txt", Some(b"keep line\n"))]);
                let c2 = put_change(tx, t2, 100);
                let t3 = make_tree(tx, t2, &[("secret.txt", Some(b"clean now\n"))]);
                let c3 = put_change(tx, t3, 200);
                // Active workspace holding an edit with secret1 moved to moved.txt.
                let w_tree = make_tree(tx, t2, &[("secret.txt", None), ("moved.txt", Some(secret1)), ("keep.txt", Some(b"keep line\nmore\n"))]);
                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'ann', 'active', ?1, ?2, ?3, '', '[]', 150, 150)",
                    (c2, t2, w_tree),
                )?;
                Ok((c2, c3, t3))
            })
            .unwrap();

        let before = project.read(|view| look(view, &["secret.txt".into()], Found::default())).unwrap();
        assert!(before.held.contains_key(&Hash::of(secret1)));
        assert!(before.open.contains("ann"));

        // Now land a new change putting secret1 in another file `copy.txt` AND secret2 in `secret.txt`.
        let t_trunk2 = project
            .write(|tx| {
                let t4 = make_tree(tx, t_trunk, &[("copy.txt", Some(secret1)), ("secret.txt", Some(secret2))]);
                put_change(tx, t4, 300);
                let t5 = make_tree(tx, t4, &[("copy.txt", Some(b"gone from copy\n")), ("secret.txt", Some(b"clean again\n"))]);
                put_change(tx, t5, 400);
                Ok(t5)
            })
            .unwrap();

        let after = project.read(|view| look(view, &["secret.txt".into()], before)).unwrap();
        assert!(after.held.contains_key(&Hash::of(secret1)));
        assert!(after.held.contains_key(&Hash::of(secret2)));
        assert_eq!(after.elsewhere.get(&Hash::of(secret1)).map(|(p, s)| (p.as_str(), s.as_str())), Some(("copy.txt", " since C4")));
        assert!(!after.elsewhere.contains_key(&Hash::of(secret2)));

        // Test `without` when secret1 is forgotten and moved in workspace edits.
        project
            .write(|tx| {
                tx.run("INSERT INTO forgotten (hash, path, by, at) VALUES (?1, 'secret.txt', 'eva', 500)", (Hash::of(secret1),))?;
                let w = tx.workspace(WorkspaceId(1))?;
                let mut draft = Draft::new(&**tx);
                let (cleaned_tree, better) = without(tx, &mut draft, w.base_tree, w.tree, vec!["secret.txt".into()])?;
                // Both moved.txt (which held secret1) and secret.txt (the moved-from path) must be replaced from trunk.
                assert!(better.contains_key("moved.txt"));
                assert!(better.contains_key("secret.txt"));
                assert_eq!(find(&draft, cleaned_tree, "moved.txt")?, None);
                assert_eq!(find(&draft, cleaned_tree, "secret.txt")?, find(&draft, t_trunk2, "secret.txt")?);
                // Unrelated edit in keep.txt is preserved.
                assert_eq!(find(&draft, cleaned_tree, "keep.txt")?.map(|f| f.hash), Some(Hash::of(b"keep line\nmore\n")));
                let _ = (c2, c3, CheckpointId(1));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn history_scan_exits_early_at_earliest_match_and_respects_life_epochs_on_reverted_trees() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "epochs");
        let secret = b"secret_in_reverted_tree_and_early_copy_0001\n";
        let unlanded = b"unlanded_edit_only_in_old_life_epoch_0002\n";

        project
            .write(|tx| {
                // C2: old.txt has secret; copy1.txt also has secret (early match!).
                let t2 = make_tree(tx, *EMPTY_TREE, &[("old.txt", Some(secret)), ("copy1.txt", Some(secret))]);
                let c2 = put_change(tx, t2, 100);
                // C3: old.txt renamed to new.txt, copy1.txt cleaned.
                let t3 = make_tree(tx, t2, &[("old.txt", None), ("new.txt", Some(secret)), ("copy1.txt", Some(b"cleaned"))]);
                let pid_new = tx.path_id("new.txt")?;
                let pid_old = tx.path_id("old.txt")?;
                let c3 = put_change(tx, t3, 200);
                tx.run("UPDATE change_paths SET moved_from = ?1 WHERE path = ?2 AND change = ?3", (pid_old, pid_new, c3))?;
                // C4: new.txt cleaned and deleted, old.txt recreated with the exact same tree as t2 (reverted base_tree!).
                let t4 = make_tree(tx, t3, &[("new.txt", None), ("old.txt", Some(secret)), ("copy1.txt", Some(secret))]);
                assert_eq!(t4, t2);
                let c4 = put_change(tx, t4, 300);
                // C5: clean trunk + a later copy2.txt with secret (must NOT overwrite copy1.txt since C2).
                let t5 = make_tree(tx, t4, &[("old.txt", Some(b"clean")), ("copy1.txt", Some(b"clean")), ("copy2.txt", Some(secret))]);
                put_change(tx, t5, 400);
                let t6 = make_tree(tx, t5, &[("copy2.txt", Some(b"clean"))]);
                put_change(tx, t6, 500);

                // Two checkpoints with the SAME (base_tree=t2, tree=edited) but DIFFERENT bases:
                // - base=C4 (epoch where old.txt is NOT new.txt's life!)
                // - base=C2 (epoch where old.txt IS new.txt's life!)
                let edited = make_tree(tx, t2, &[("old.txt", Some(unlanded))]);
                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'ann', 'closed', ?1, ?2, ?2, '', '[]', 100, 100)",
                    (c2, t2),
                )?;
                tx.run(
                    "INSERT INTO checkpoints (id, workspace, base, base_tree, tree, conflicts, note, by_hand, at) VALUES (1, 1, ?1, ?2, ?3, '[]', '', 1, 350), (2, 1, ?4, ?2, ?3, '[]', '', 1, 150)",
                    (c4, t2, edited, c2),
                )?;
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let found = look(view, &["new.txt".into()], Found::default())?;
                // `unlanded` MUST be in `found.held` because checkpoint 2 (base=C2) is in old.txt's life epoch!
                assert!(found.held.contains_key(&Hash::of(unlanded)), "must not skip (base_tree, tree) across different life epochs");
                // `secret` must point to the earliest other file (`copy1.txt since C2`, NOT `copy2.txt since C5`).
                assert_eq!(found.elsewhere.get(&Hash::of(secret)).map(|(p, s)| (p.as_str(), s.as_str())), Some(("copy1.txt", " since C2")));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn unlanded_copies_in_states_detect_nested_and_file_dir_replacements_and_tiebreak_lexicographically() {
        let home = tempfile::tempdir().unwrap();
        let project = open_project(home.path(), "in_edits");
        let secret1 = b"secret_one_copied_into_nested_dir_and_tiebroken_1111\n";
        let secret2 = b"secret_two_copied_via_dir_to_file_replacement_2222\n";
        let secret3 = b"secret_three_renamed_from_own_file_must_not_be_other\n";

        project
            .write(|tx| {
                // C2: target.txt holds secret1, other/file holds a placeholder, sub/x.txt is a dir entry.
                let t2 = make_tree(tx, *EMPTY_TREE, &[("target.txt", Some(secret1)), ("node", Some(b"was a file")), ("dir_to_file/inner.txt", Some(b"was a dir"))]);
                put_change(tx, t2, 100);
                let t3 = make_tree(tx, t2, &[("target.txt", Some(secret2))]);
                put_change(tx, t3, 200);
                let t4 = make_tree(tx, t3, &[("target.txt", Some(secret3))]);
                let c4 = put_change(tx, t4, 300);
                let t5 = make_tree(tx, t4, &[("target.txt", Some(b"clean trunk now\n"))]);
                let c5 = put_change(tx, t5, 400);

                // Desk 1 (base=C5):
                // - replaces file `node` with dir `node/a.txt` holding secret1 AND also adds `z.txt` holding secret1
                //   -> lexicographically smallest path (`node/a.txt`) wins.
                // - replaces dir `dir_to_file/` with file `dir_to_file` holding secret2.
                let desk1 = make_tree(
                    tx,
                    t5,
                    &[
                        ("node", None),
                        ("node/a.txt", Some(secret1)),
                        ("z.txt", Some(secret1)),
                        ("dir_to_file/inner.txt", None),
                        ("dir_to_file", Some(secret2)),
                    ],
                );
                // Desk 2 (base=C4): renames target.txt -> moved_target.txt (still own, must NOT mark secret3 as elsewhere!).
                let desk2 = make_tree(tx, t4, &[("target.txt", None), ("moved_target.txt", Some(secret3))]);

                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated)
                     VALUES (1, 'ann', 'closed', ?1, ?2, ?3, '', '[]', 450, 450), (2, 'ben', 'active', ?4, ?5, ?6, '', '[]', 350, 350)",
                    (c5, t5, desk1, c4, t4, desk2),
                )?;
                Ok(())
            })
            .unwrap();

        project
            .read(|view| {
                let found = look(view, &["target.txt".into()], Found::default())?;
                assert_eq!(found.elsewhere.get(&Hash::of(secret1)).map(|(p, s)| (p.as_str(), s.as_str())), Some(("node/a.txt", IN_EDITS)));
                assert_eq!(found.elsewhere.get(&Hash::of(secret2)).map(|(p, s)| (p.as_str(), s.as_str())), Some(("dir_to_file", IN_EDITS)));
                assert!(!found.elsewhere.contains_key(&Hash::of(secret3)), "renamed own file must not be marked elsewhere");
                assert!(found.open.contains("ben"), "workspace renaming own file must appear in found.open");
                Ok(())
            })
            .unwrap();
    }

    /// Builds a large project fixture for benchmarking `ahead` and `for_good`:
    /// - 2,000 files in trunk (20 dirs x 100 files)
    /// - 3,000 changes touching files (with a secret edited & renamed across history)
    /// - 500 `check_runs` (sharing 5 distinct outputs, mix of trunk and non-trunk trees, some with secret)
    /// - 50 `desks` (non-trunk trees across timestamps)
    /// - 100 `tasks` (20 referencing check outputs)
    /// - 50 `submissions` (with `detail.output` and hub messages)
    fn build_bench_db(db_path: &Path) {
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let project = Project::open("bench", db_path).unwrap();
        let secret_v1 = b"BENCH_SECRET_ALPHA_9f8e7d6c5b4a3210_do_not_leak\n";
        let secret_v2 = b"BENCH_SECRET_BETA_1234567890abcdef_do_not_leak\n";

        project
            .write(|tx| {
                tx.run(
                    "INSERT INTO agents (name, owner, person, model, session, at, seen, heard) VALUES ('eva', 'eva', 1, '', 's', 1, 1, 1), ('ann', 'eva', 0, '', 'a', 1, 1, 1)",
                    (),
                )?;
                tx.run("UPDATE changes SET at = 1000 WHERE id = 1", ())?;

                // Build initial 2,000-file tree directly via Tree::new (fast!).
                let mut draft = Draft::new(&**tx);
                let mut dir_entries = Vec::with_capacity(20);
                for d in 0..20usize {
                    let mut entries = Vec::with_capacity(100);
                    for f in 0..100usize {
                        let name = format!("f{f:03}.txt");
                        let data = format!("dir {d:02} file {f:03} initial payload content\n").into_bytes();
                        let file = FileRef { kind: Kind::File, hash: draft.put_blob(data) };
                        entries.push(Entry { name: name.as_str().into(), node: Node::File(file) });
                    }
                    let dir_hash = draft.put_tree(Tree::new(entries));
                    dir_entries.push(Entry { name: format!("dir{d:02}").into(), node: Node::Dir(dir_hash) });
                }
                let base_2k = draft.put_tree(Tree::new(dir_entries));
                let packed = tx.pack(draft.new)?;
                assert!(tx.put(&packed)?);

                // Helper to insert a change directly with change_paths (avoids per-change diff_trees overhead while staying 100% schema-valid).
                let mut last_id = 1i64;
                let mut last_hash: Hash = tx.value("SELECT hash FROM changes WHERE id = 1", ())?.unwrap();
                let mut path_ids: HashMap<String, i64> = HashMap::new();
                let mut get_path_id = |tx: &Tx, path: &str| -> Result<i64> {
                    if let Some(&id) = path_ids.get(path) {
                        return Ok(id);
                    }
                    let id = tx.path_id(path)?;
                    path_ids.insert(path.to_string(), id);
                    Ok(id)
                };
                let mut insert_change = |tx: &Tx, tree: Hash, at: Millis, touched: &[(&str, Option<&str>)]| -> Result<ChangeId> {
                    last_id += 1;
                    let mut c = Change { id: ChangeId(last_id), at, ..Change::new(ChangeKind::Land, tree) };
                    c.hash = chain(Some(last_hash), &c)?;
                    last_hash = c.hash;
                    tx.run(
                        "INSERT INTO changes (id, hash, tree, kind, agent, model, task, submission, summary, why, ruled_out, people, detail, at, person, day, files, added, removed)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                        rusqlite::params![c.id, c.hash, c.tree, c.kind, c.agent, c.model, c.task, c.submission, c.summary, c.why, c.ruled_out, c.people, c.detail, c.at, c.person, c.day, c.files, c.added, c.removed],
                    )?;
                    for (path, moved_from) in touched {
                        let pid = get_path_id(tx, path)?;
                        let mid = moved_from.map(|from| get_path_id(tx, from)).transpose()?;
                        tx.run("INSERT INTO change_paths (path, change, moved_from) VALUES (?1, ?2, ?3)", (pid, c.id, mid))?;
                    }
                    Ok(c.id)
                };

                // C2: initial 2,000 files.
                let mut all_initial_paths: Vec<String> = Vec::with_capacity(2000);
                for d in 0..20usize {
                    for f in 0..100usize {
                        all_initial_paths.push(format!("dir{d:02}/f{f:03}.txt"));
                    }
                }
                let initial_refs: Vec<(&str, Option<&str>)> = all_initial_paths.iter().map(|p| (p.as_str(), None)).collect();
                insert_change(tx, base_2k, 2_000, &initial_refs)?;

                // C3: add config/old_secret.txt = secret_v1
                // C4: edit config/old_secret.txt = secret_v2
                // C5: rename config/old_secret.txt -> config/new_secret.txt (secret_v2)
                // C6: replace config/new_secret.txt = clean
                let t3 = make_tree(tx, base_2k, &[("config/old_secret.txt", Some(secret_v1))]);
                insert_change(tx, t3, 3_000, &[("config/old_secret.txt", None)])?;
                let t4 = make_tree(tx, t3, &[("config/old_secret.txt", Some(secret_v2))]);
                insert_change(tx, t4, 4_000, &[("config/old_secret.txt", None)])?;
                let t5 = make_tree(tx, t4, &[("config/old_secret.txt", None), ("config/new_secret.txt", Some(secret_v2))]);
                insert_change(tx, t5, 5_000, &[("config/old_secret.txt", None), ("config/new_secret.txt", Some("config/old_secret.txt"))])?;
                let t6 = make_tree(tx, t5, &[("config/new_secret.txt", Some(b"REDACTED_CLEAN_CONFIG_VALUE\n"))]);
                insert_change(tx, t6, 6_000, &[("config/new_secret.txt", None)])?;

                // C7..C3001: 2,995 changes, each updating 1 file, packed in batches for fast setup.
                let mut cur_tree = t6;
                let mut trunk_trees: Vec<(ChangeId, Hash, Millis)> = vec![(ChangeId(3), t3, 3_000), (ChangeId(4), t4, 4_000), (ChangeId(5), t5, 5_000), (ChangeId(6), t6, 6_000)];
                let mut draft = Draft::new(&**tx);
                for i in 0..2_995usize {
                    let d = i % 20;
                    let f = (i / 20) % 100;
                    let path = format!("dir{d:02}/f{f:03}.txt");
                    let data = format!("dir {d:02} file {f:03} revision {i}\n").into_bytes();
                    let file = FileRef { kind: Kind::File, hash: draft.put_blob(data) };
                    let mut edits = Edits::new();
                    edits.insert(path.clone(), Some(file));
                    cur_tree = draft.apply(cur_tree, &edits)?.tree;
                    let at = 7_000 + (i as i64) * 1_000;
                    let cid = insert_change(tx, cur_tree, at, &[(&path, None)])?;
                    if i % 60 == 0 {
                        trunk_trees.push((cid, cur_tree, at));
                    }
                    if i % 500 == 499 {
                        let packed = tx.pack(std::mem::take(&mut draft.new))?;
                        assert!(tx.put(&packed)?);
                    }
                }
                if !draft.new.trees.is_empty() || !draft.new.blobs.is_empty() {
                    let packed = tx.pack(std::mem::take(&mut draft.new))?;
                    assert!(tx.put(&packed)?);
                }

                // Create 100 distinct non-trunk snapshot trees (50 based on dirty t5 + edit, 50 based on clean trunk + edit).
                let mut dirty_snaps = Vec::with_capacity(50);
                let mut clean_snaps = Vec::with_capacity(50);
                let mut snap_draft = Draft::new(&**tx);
                for i in 0..50usize {
                    let mut edits = Edits::new();
                    let blob_d = snap_draft.put_blob(format!("dirty pr branch edit #{i}\n").into_bytes());
                    edits.insert(format!("dir00/f{:03}.txt", i % 100), Some(FileRef { kind: Kind::File, hash: blob_d }));
                    dirty_snaps.push(snap_draft.apply(t5, &edits)?.tree);

                    let (_, base_clean, _) = trunk_trees[4 + (i % (trunk_trees.len() - 4))];
                    let mut edits_c = Edits::new();
                    let blob_c = snap_draft.put_blob(format!("clean pr branch edit #{i}\n").into_bytes());
                    edits_c.insert(format!("dir01/f{:03}.txt", i % 100), Some(FileRef { kind: Kind::File, hash: blob_c }));
                    clean_snaps.push(snap_draft.apply(base_clean, &edits_c)?.tree);
                }
                let packed = tx.pack(snap_draft.new)?;
                assert!(tx.put(&packed)?);

                // 50 desks spread across timestamps (non-trunk trees).
                for (i, &tree) in clean_snaps.iter().enumerate() {
                    let at = 10_000 + (i as i64) * 55_000;
                    tx.run("INSERT INTO desks (agent, stamp, turn, tree, at) VALUES ('ann', ?1, 1, ?2, ?3)", ((i + 1) as i64, tree, at))?;
                }

                // 5 distinct check outputs.
                let outputs = [
                    "FAIL test_auth: leaked BENCH_SECRET_ALPHA_9f8e7d6c5b4a3210_do_not_leak in stderr",
                    "FAIL test_cfg: leaked BENCH_SECRET_BETA_1234567890abcdef_do_not_leak in stderr",
                    "FAIL test_parse: unexpected token near line 42",
                    "FAIL test_io: timeout waiting for socket",
                    "FAIL test_lint: unused import in module",
                ];

                // 500 check_runs: 250 dirty non-trunk, 150 clean non-trunk, 100 clean trunk; sharing the 5 outputs.
                for i in 0..500usize {
                    let (tree, at, work) = if i < 250 {
                        let sub_id = (i % 25) + 1;
                        (dirty_snaps[i % 50], 5_500 + (i as i64) * 1_000, format!("[{sub_id}]"))
                    } else if i < 400 {
                        let sub_id = 26 + (i % 25);
                        (clean_snaps[i % 50], 1_000_000 + (i as i64) * 3_000, format!("[{sub_id}]"))
                    } else {
                        let (_, t, t_at) = trunk_trees[4 + (i % (trunk_trees.len() - 4))];
                        (t, t_at + 100, "[]".to_string())
                    };
                    let out = if i < 250 { outputs[i % 2] } else { outputs[2 + (i % 3)] };
                    tx.run(
                        "INSERT INTO check_runs (tree, name, run, passed, output, ms, forgotten, at, work) VALUES (?1, 'check', 'cargo test', 0, ?2, 10, 0, ?3, ?4)",
                        (tree, out, at, work),
                    )?;
                }

                // 100 tasks (20 mentioning check outputs).
                for i in 0..100usize {
                    let spec = if i < 20 {
                        format!("Investigate failure:\n{}\nPlease repair.", outputs[i % 5])
                    } else {
                        format!("Regular task #{i} specification with details about dir{:02}.", i % 20)
                    };
                    tx.run(
                        "INSERT INTO tasks (id, title, spec, priority, state, made_by, result, at, updated) VALUES (?1, ?2, ?3, 1, 'open', 'eva', '', 1000, 1000)",
                        ((i + 1) as i64, format!("Task {i}"), spec),
                    )?;
                }

                // 1 closed workspace + 50 submissions (25 dirty, 25 clean) with detail.output and hub messages + 200 regular chat messages.
                tx.run(
                    "INSERT INTO workspaces (id, agent, state, base, base_tree, tree, note, conflicts, at, updated) VALUES (1, 'ann', 'closed', 6, ?1, ?1, '', '[]', 6000, 6000)",
                    (t6,),
                )?;
                for i in 0..50usize {
                    let id = (i + 1) as i64;
                    let (tree, out) = if i < 25 { (dirty_snaps[i], outputs[i % 2]) } else { (clean_snaps[i - 25], outputs[2 + (i % 3)]) };
                    let mut detail = Map::new();
                    detail.insert("output".into(), Value::String(out.into()));
                    tx.run(
                        "INSERT INTO submissions (id, workspace, agent, model, handed, base, base_tree, tree, summary, why, ruled_out, proof, more, state, detail, at, updated)
                         VALUES (?1, 1, 'ann', '', ?2, 6, ?3, ?2, 'sub', 'why', '', '[]', 0, 'failed', ?4, 6000, 6000)",
                        (id, tree, t6, serde_json::to_string(&detail)?),
                    )?;
                    tx.run(
                        "INSERT INTO messages (sender, target, text, state, at) VALUES ('', ?1, ?2, 'said', 6000)",
                        (format!("S{id}"), format!("S{id} failed check\n{out}")),
                    )?;
                }
                for i in 0..200usize {
                    tx.run(
                        "INSERT INTO messages (sender, target, text, state, at) VALUES ('ann', 'all', ?1, 'said', 7000)",
                        (format!("Regular chat message #{i}\nsecond line"),),
                    )?;
                }
                Ok(())
            })
            .unwrap();
    }

    fn median_ms(samples: &mut [Duration]) -> f64 {
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1000.0
    }

    #[test]
    #[ignore]
    fn bench_forget_ahead_and_for_good() {
        let template_dir = tempfile::tempdir().unwrap();
        let template_db = template_dir.path().join("hub/projects/bench.db");
        let t_build = Instant::now();
        build_bench_db(&template_db);
        eprintln!("fixture built in {:.1} ms", t_build.elapsed().as_secs_f64() * 1000.0);

        let cmd = Forget { path: "config/new_secret.txt".into(), also: vec![], for_good: false };
        let cmd_purge = Forget { path: "config/new_secret.txt".into(), also: vec![], for_good: true };

        // 1. Benchmark `ahead` (cold project open, 5 runs).
        let mut ahead_cold = Vec::with_capacity(5);
        for _ in 0..5 {
            let project = Project::open("bench", &template_db).unwrap();
            let t0 = Instant::now();
            let (reply, _mark) = ahead(&project, &cmd).unwrap();
            ahead_cold.push(t0.elapsed());
            let val = Value::from(reply);
            assert!(val.to_string().contains("2 contents"), "{val}");
        }

        // 2. Benchmark `ahead` (warm tree cache, 5 runs).
        let warm_project = Project::open("bench", &template_db).unwrap();
        let _ = ahead(&warm_project, &cmd).unwrap();
        let mut ahead_warm = Vec::with_capacity(5);
        for _ in 0..5 {
            let t0 = Instant::now();
            let (reply, _mark) = ahead(&warm_project, &cmd).unwrap();
            ahead_warm.push(t0.elapsed());
            let val = Value::from(reply);
            assert!(val.to_string().contains("2 contents"), "{val}");
        }
        drop(warm_project);

        // 3. Benchmark `take_out` + `unprint` (fresh DB copy per run, 5 runs).
        let mut take_out_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let run_dir = tempfile::tempdir().unwrap();
            let run_db = run_dir.path().join("hub/projects/bench.db");
            std::fs::create_dir_all(run_db.parent().unwrap()).unwrap();
            std::fs::copy(&template_db, &run_db).unwrap();
            let project = Project::open("bench", &run_db).unwrap();
            let paths = named(&cmd_purge);
            let found = project.read(|view| look(view, &paths, Found::default())).unwrap();
            let at = now();
            let gone: Vec<Gone> = found.contents().into_iter().flat_map(|hash| found.lives.keys().map(move |path| Gone { hash, path: path.clone(), by: "eva".into(), at })).collect();
            let refs: Vec<&Gone> = gone.iter().collect();
            let t0 = Instant::now();
            project.write(|tx| take_out(tx, &refs, &found.in_git)).unwrap();
            take_out_times.push(t0.elapsed());
            assert_eq!(project.read(|view| view.value::<i64>("SELECT count(*) FROM forgotten", ())).unwrap(), Some(4));
        }

        // 4. Benchmark full `for_good` (fresh DB copy per run, 5 runs).
        let mut for_good_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let run_dir = tempfile::tempdir().unwrap();
            let run_db = run_dir.path().join("hub/projects/bench.db");
            std::fs::create_dir_all(run_db.parent().unwrap()).unwrap();
            std::fs::copy(&template_db, &run_db).unwrap();
            let project = Project::open("bench", &run_db).unwrap();
            let eva = Caller::person("eva");
            let ctx = Ctx { project: &project, who: &eva, id: "", late: false };
            let t0 = Instant::now();
            let reply = for_good(&ctx, &cmd_purge, |_| true).unwrap();
            for_good_times.push(t0.elapsed());
            let val = Value::from(reply);
            assert!(val.to_string().contains("2 contents"), "{val}");
        }

        let fmt = |v: &[Duration]| v.iter().map(|d| format!("{:.2}", d.as_secs_f64() * 1000.0)).collect::<Vec<_>>().join(", ");
        eprintln!("ahead_cold  (ms): [{}] -> median {:.2} ms", fmt(&ahead_cold), median_ms(&mut ahead_cold));
        eprintln!("ahead_warm  (ms): [{}] -> median {:.2} ms", fmt(&ahead_warm), median_ms(&mut ahead_warm));
        eprintln!("take_out    (ms): [{}] -> median {:.2} ms", fmt(&take_out_times), median_ms(&mut take_out_times));
        eprintln!("for_good    (ms): [{}] -> median {:.2} ms", fmt(&for_good_times), median_ms(&mut for_good_times));
    }
}
