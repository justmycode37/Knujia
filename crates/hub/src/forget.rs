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
use knujia_core::objects::{Delta, Draft, Edits, FileRef, Kind, Node, Source, diff_trees, files, find, missing};
use knujia_core::reply::{Reply, short, some};
use knujia_core::sealed::in_the_open;
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Hash, Result, err, reply};
use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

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
        self.lives.get(path).is_some_and(|lives| lives.iter().any(|life| life.from <= at && life.until.is_none_or(|until| at < until)))
    }

    /// Which of the edits on top of a change are edits of this file, also where it was moved on the way.
    fn among(&self, view: &View, paths: &[String], at: ChangeId, edits: &[Delta]) -> Result<BTreeSet<String>> {
        let is_own = |edit: &Delta| paths.contains(&edit.path) || self.is_it(&edit.path, at);
        let mut own: BTreeSet<String> = edits.iter().filter(|edit| is_own(edit)).map(|edit| edit.path.clone()).collect();
        if edits.iter().any(|edit| edit.after.is_none() && own.contains(&edit.path)) {
            own.extend(renames(view, edits)?.into_iter().filter(|(from, _)| is_own(from)).map(|(_, to)| to.path.clone()));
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
        let head = view.head()?.tree;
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
fn lives(view: &View, name: &str) -> Result<Vec<Life>> {
    let mut all: Vec<Life> = vec![];
    let changes: Vec<ChangeId> = view.column("SELECT c.change FROM change_paths c JOIN paths p ON p.id = c.path WHERE p.path = ?1 ORDER BY c.change", (name,))?;
    for change in changes {
        let file = find(view, view.get_change(change)?.tree, name)?;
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
fn all_lives(view: &View, paths: &[String]) -> Result<BTreeMap<String, Vec<Life>>> {
    let mut known = BTreeMap::new();
    let mut wanted: BTreeSet<(String, ChangeId)> = BTreeSet::new();
    let mut todo = vec![];
    for path in paths {
        let lives = lives(view, path)?;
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
                known.insert(other.clone(), lives(view, &other)?);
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
fn states(view: &View, since: Millis) -> Result<Vec<(ChangeId, Hash)>> {
    let each = STATES.iter().flat_map(|(table, columns, base, at)| columns.iter().map(move |tree| format!("SELECT ifnull({base}, 1), {tree} FROM {table} WHERE {at} >= ?1 AND {tree} NOT IN (SELECT tree FROM changes)")));
    view.rows(&each.collect::<Vec<_>>().join(" UNION "), (since,))
}

/// Looks at everything that there is, or only at what has come in since this was `found`.
fn look(view: &View, paths: &[String], mut found: Found) -> Result<Found> {
    let (since, at) = (found.seen, now());
    found.lives = all_lives(view, paths)?;
    for (change, hash) in found.lives.values().flatten().flat_map(|life| &life.contents) {
        let about = found.held.entry(*hash).or_default();
        *about = Some(about.map_or((*change, *change), |(first, last)| (first.min(*change), last.max(*change))));
    }
    let mut others = vec![];
    for (base, tree) in states(view, since.1)? {
        let edits = diff_trees(view, view.get_change(base)?.tree, tree)?;
        let own = found.among(view, paths, base, &edits)?;
        for edit in edits {
            let Some(FileRef { hash, .. }) = edit.after else { continue };
            if own.contains(&edit.path) {
                found.held.entry(hash).or_default();
            } else if !found.lives.contains_key(&edit.path) {
                others.push((edit.path, hash));
            }
        }
    }
    // What was shown in the chat, or pointed at, from whatever state of a directory.
    for path in found.lives.keys() {
        for hash in view.column::<Hash>("SELECT DISTINCT file FROM points WHERE path = ?1", (path,))? {
            found.held.entry(hash).or_default();
        }
    }
    let is_little = |data: &[u8]| data.iter().filter(|c| !c.is_ascii_whitespace()).take(LEAST).count() < LEAST;
    if since.0 == ChangeId(0) {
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
    for hash in found.held.keys().copied().collect::<Vec<_>>() {
        if is_gone(view, hash)? || view.blob(hash).is_ok_and(|data| is_little(&data)) {
            found.held.remove(&hash);
        }
    }

    let head = view.head()?;
    found.needed = files(view, head.tree)?.into_iter().filter(|(_, file)| found.held.contains_key(&file.hash)).map(|(path, file)| (file.hash, path)).collect();
    for (path, hash) in others {
        if found.held.contains_key(&hash) {
            found.elsewhere.entry(hash).or_insert_with(|| (path, IN_EDITS.into()));
        }
    }
    let all: Vec<(ChangeId, String)> = if found.held.is_empty() { vec![] } else { view.rows("SELECT c.change, p.path FROM change_paths c JOIN paths p ON p.id = c.path WHERE c.change > ?1 ORDER BY c.change", (since.0,))? };
    let mut tree = (ChangeId(0), head.tree);
    for (change, path) in all {
        if tree.0 != change {
            tree = (change, view.get_change(change)?.tree);
        }
        if let Some(file) = find(view, tree.1, &path)?
            && found.held.contains_key(&file.hash)
            && !found.is_it(&path, change)
            && found.elsewhere.get(&file.hash).is_none_or(|(_, since)| since == IN_EDITS)
        {
            found.elsewhere.insert(file.hash, (path, format!(" since {change}")));
        }
    }
    found.seen = (head.id, at);
    found.open.clear();
    for w in view.all::<Workspace>("WHERE state IN ('active', 'lost')", ())? {
        let edits = diff_trees(view, view.get_change(w.base)?.tree, w.tree)?;
        let own = found.among(view, paths, w.base, &edits)?;
        if edits.iter().any(|edit| edit.after.is_some() && own.contains(&edit.path)) {
            found.open.insert(w.agent);
        }
    }
    Ok(found)
}

fn edits_one_of(view: &View, base: ChangeId, tree: Hash, contents: &BTreeSet<Hash>) -> Result<bool> {
    Ok(diff_trees(view, view.get_change(base)?.tree, tree)?.iter().any(|d| d.after.is_some_and(|file| contents.contains(&file.hash))))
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
    Err(if !found.needed.is_empty() || find(view, view.head()?.tree, &paths[0])?.is_some() {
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
    let mut new: BTreeMap<Hash, &str> = BTreeMap::new();
    for one in gone {
        if !is_gone(tx, one.hash)? {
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
    for s in tx.all::<Submission>("WHERE state = 'open' ORDER BY id", ())? {
        // It may be out with the one before it.
        let is_open = tx.submission(s.id)?.state == Landing::Open;
        if is_open && (edits_one_of(tx, s.base, s.handed, &contents)? || edits_one_of(tx, s.base, s.tree, &contents)?) {
            let next = landing::leave_line(tx, &s)?.1.task.map_or_else(|| "land it again".into(), |task| format!("land it again, and if you are on something else by now, start {task} first"));
            talk::tell(tx, std::slice::from_ref(&s.agent), &format!("{by} has taken out for good what {about} held. {} \"{}\" had it, so that isn't in line any more. Its other edits are as they were: {next}.", s.id, short(&s.summary, 80)), None)?;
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
    for file in files(&**tx, tx.head()?.tree)?.into_values().filter(|file| file.kind == Kind::Sealed) {
        to_clean.remove(&git_name(&in_the_open(&tx.blob(file.hash)?).unwrap_or_default()));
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

/// Whether something in a snapshot was forgotten. Most of them share nearly all of their directories, so each is read once.
fn has_gone(tx: &Tx, tree: Hash, known: &mut HashMap<Hash, bool>) -> Result<bool> {
    if let Some(known) = known.get(&tree) {
        return Ok(*known);
    }
    let mut has = false;
    for entry in tx.tree(tree)?.entries() {
        has |= match entry.node {
            Node::Dir(below) => has_gone(tx, below, known)?,
            Node::File(file) => is_gone(tx, file.hash)?,
        };
    }
    known.insert(tree, has);
    Ok(has)
}

/// What a check prints may have it too, and so has whatever says how that went.
fn unprint(tx: &Tx) -> Result<()> {
    const WORD: &str = "What was printed here is gone: something in those files was taken out for good.";
    let mut known = HashMap::new();
    // Nobody knows any more what was in a snapshot that isn't there.
    let mut had_it = |tree: Hash| has_gone(tx, tree, &mut known).unwrap_or(true);
    // It was checked together with what others have landed, so what is said about work isn't only from its own files.
    let mut about = BTreeSet::new();
    for (id, tree, output, Json(work)) in tx.rows::<(i64, Hash, String, Json<Vec<i64>>)>("SELECT id, tree, output, work FROM check_runs WHERE output <> ''", ())? {
        if had_it(tree) {
            about.extend(work.into_iter().map(SubmissionId));
            tx.run("UPDATE check_runs SET output = ?2 WHERE id = ?1", (id, WORD))?;
            tx.run("UPDATE tasks SET spec = replace(spec, ?1, ?2) WHERE instr(spec, ?1)", (output, WORD))?;
        }
    }
    for s in tx.all::<Submission>("WHERE json_extract(detail, '$.output') IS NOT NULL", ())? {
        if about.contains(&s.id) || had_it(s.tree) || had_it(s.handed) {
            tx.run("UPDATE submissions SET detail = json_set(detail, '$.output', ?2) WHERE id = ?1", (s.id, WORD))?;
            tx.run("UPDATE messages SET text = substr(text, 1, instr(text, char(10))) || ?2 WHERE sender = '' AND target = ?1 AND instr(text, char(10))", (s.id.to_string(), WORD))?;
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
    if last(view)? == 0 {
        return Ok((tree, better));
    }
    let edits = diff_trees(draft, base, tree)?;
    let edited = edits.iter().map(|d| d.path.clone());
    let head = view.head()?.tree;
    for path in names.into_iter().chain(edited).collect::<BTreeSet<_>>() {
        if let Some(file) = find(draft, tree, &path)?
            && is_gone(view, file.hash)?
        {
            better.insert(path.clone(), find(draft, head, &path)?);
        }
    }
    // If it was moved to where it is gone now, it is back at its old place, or trunk would lose the file.
    if edits.iter().any(|d| d.before.is_none() && better.contains_key(&d.path)) {
        let names: HashSet<String> = view.column("SELECT DISTINCT path FROM forgotten", ())?.into_iter().collect();
        for d in edits.iter().filter(|d| d.after.is_none() && names.contains(&d.path)) {
            better.insert(d.path.clone(), find(draft, head, &d.path)?);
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
        self.mirror()?.without(&serde_json::from_str::<HashSet<String>>(&names).unwrap_or_default())?;
        self.past.renew();
        let aside = std::fs::read_dir(self.dir.join("damaged")).into_iter().flatten().flatten();
        for old in aside.filter(|old| old.file_name().to_str().and_then(|name| name.rsplit_once('-')).is_some_and(|(name, at)| name == self.file && at.bytes().all(|c| c.is_ascii_digit()))) {
            std::fs::remove_dir_all(old.path())?;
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
