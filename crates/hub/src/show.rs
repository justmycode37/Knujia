//! Looking things up: every question an agent has about the project, with one word.
//!
//! ```text
//! show    what is meant, and whose version of it
//! code    a function, some lines, a file, a directory
//! users   who uses something
//! story   why code is the way it is
//! edits   what somebody changed, in words or line by line
//! things  the project, an agent, everything that has an id
//! points  what a message points at
//! search  anything else
//! index   where to look        words   what is found by what
//! address the same for whoever comes by address          sheet   and for a page
//! ```

mod address;
mod code;
pub mod edits;
pub mod index;
pub mod points;
mod search;
pub mod sheet;
mod story;
mod things;
pub mod users;
pub mod words;

// The parts share these: `use super::*`.
use crate::hub::{Caller, Ctx};
use crate::project::View;
use crate::rows::*;
use crate::versions::Versions;
use crate::{chat, landing, mind, names, near, reviews, talk, tasks, work};
pub use address::Visit;
pub use code::is_test;
use edits::call;
use index::{Index, Kind as Rows};
use knujia_code::{Kind, Symbol};
use knujia_core::commands::Show;
use knujia_core::diff::{MAX_TEXT, is_text};
use knujia_core::ids::*;
use knujia_core::objects::{EMPTY_TREE, Kind as FileKind, Node, Source, diff_trees, find};
use knujia_core::reply::{Reply, quoted, render, short, some};
use knujia_core::sealed::shown;
use knujia_core::time::ago;
use knujia_core::wire::Read;
use knujia_core::{Error, Hash, Result, err, reply};
use rayon::prelude::*;
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
pub use things::{change_line, change_lines};

/// The first and the last of some lines. They count from 1.
type Lines = std::ops::RangeInclusive<usize>;

/// Reading more files than this would take longer than anybody wants to wait.
const MOST_FRESH: usize = 1000;
/// The same for what is in them. Unpacking this much takes a few milliseconds.
const MOST_BYTES: u64 = 2 << 20;
/// How long an answer gets, in characters: about 1,500 tokens.
const ROOM: usize = 5200;

/// A project with a hundred thousand files has just been brought in.
const BEHIND: &str = "The hub is still finding out what is in all the files, so something may be missing. It takes a minute or two.";

pub fn show(ctx: &Ctx, a: &Show) -> Result<Reply> {
    let project = ctx.project;
    // Trunk is no agent and has no id, so this can only mean the file as it is there.
    let on_trunk = Show { what: a.path.clone(), at: Some("trunk".into()), path: None };
    let a = if a.path.is_some() && a.what.as_deref() == Some("trunk") { &on_trunk } else { a };
    let what = a.what.as_deref().or(a.path.as_deref()).or(a.at.as_deref()).unwrap_or_default().trim();
    // Glance and `show me` never read the search index.
    if !matches!(what, "" | "." | "/" | "me" | "chat" | "team") {
        // Usually there is nothing to do, or a few files. The rest is up to `tick`.
        project.index.catch_up(project, Duration::from_millis(200))?;
    }
    let (reply, seen, heard) = project.read(|view| {
        let mut look = Look::new(view, ctx.who, a)?;
        let answered = answer(&mut look, what);
        let is_behind = look.is_behind();
        let mut reply = answered.map_err(|e| if is_behind { e.next(BEHIND) } else { e })?;
        if is_behind {
            reply.put("incomplete", BEHIND);
        }
        // Whoever looks at the version of somebody else doesn't take it for their own.
        Ok((reply, if a.at.is_none() { look.seen.into_inner() } else { vec![] }, look.heard.into_inner()))
    })?;
    mind::read(ctx, &seen)?;
    project.saw(&ctx.who.name, &heard)?;
    Ok(reply)
}

/// One version of the project, and who looks at it.
struct Look<'a> {
    view: &'a View<'a>,
    index: &'a Index,
    /// What is in files. Many questions are about the same ones.
    versions: &'a Versions,
    who: &'a Caller,
    tree: Hash,
    /// The newest change that is in it.
    upto: ChangeId,
    /// The same version for another call: ` --at C5`, or nothing.
    at: String,
    /// Only this file or directory, or everything if it is empty.
    within: String,
    /// Only these lines of it.
    lines: Option<Lines>,
    /// They have named a place, if only `.` for everything. Then they want each changed line there,
    /// and nothing else.
    closely: bool,
    /// Files that differ from what the index knows: the edits of whose version this is, and what
    /// landed since. Computed lazily so direct file and web views skip opening the index.
    fresh: OnceCell<Vec<String>>,
    /// The tree of `upto` on trunk, cached lazily when `Look` starts from a workspace or submission.
    trunk: OnceCell<Hash>,
    /// What the agent gets to read of its own files.
    seen: RefCell<Vec<Read>>,
    /// The messages it gets to read.
    heard: RefCell<Vec<MessageId>>,
    /// How much longer the answer can get.
    room: Cell<usize>,
    /// If they come by address.
    visit: Option<Visit<'a>>,
}

#[derive(Clone)]
struct File {
    path: String,
    hash: Hash,
    sealed: bool,
    text: Arc<[u8]>,
}

impl File {
    fn read(&self, versions: &Versions) -> Arc<knujia_code::File> {
        versions.read(&self.path, self.hash, &self.text)
    }

    /// Nearly everything is good UTF-8, and seeing that is a lot faster than repairing it.
    fn str(&self) -> Cow<'_, str> {
        readable(&self.text)
    }
}

impl<'a> Look<'a> {
    fn new(view: &'a View<'a>, who: &'a Caller, a: &Show) -> Result<Look<'a>> {
        let Version { tree, upto, made_in, .. } = version(view, a.at.as_deref().unwrap_or(&who.name))?;
        let (index, versions) = (&view.project.index, &view.versions);
        let trunk = OnceCell::new();
        if made_in.is_none() {
            let _ = trunk.set(tree);
        }
        let mut look = Look { view, index, versions, who, tree, upto, at: a.at.as_ref().map_or(String::new(), |at| format!(" --at {at}")), within: String::new(), lines: None, closely: false, fresh: OnceCell::new(), trunk, seen: RefCell::default(), heard: RefCell::default(), room: Cell::new(ROOM), visit: None };
        if let Some(path) = a.path.as_deref().filter(|_| a.what.is_some()) {
            let mut clean = path.trim().trim_start_matches("./").trim_matches('/');
            if let Some((path, lines)) = clean.split_once(':').and_then(|(path, which)| Some((path, code::range(which)?))) {
                (clean, look.lines) = (path, Some(lines));
                // They want to read all of it, so it doesn't take ten calls.
                look.room.set(4 * ROOM);
            }
            look.closely = true;
            if clean != "." {
                // It may be there only for somebody else.
                look.within = code::named(&look, clean)?.into_iter().next().unwrap_or_else(|| clean.into());
            }
        }
        Ok(look)
    }

    fn fresh(&self) -> Result<&[String]> {
        if let Some(fresh) = self.fresh.get() {
            return Ok(fresh);
        }
        let known = self.index.tree()?;
        let differ = if self.view.has(known, true)? { diff_trees(self.view, known, self.tree)? } else { vec![] };
        let fresh: Vec<String> = differ.into_iter().filter(|d| d.after.is_some()).map(|d| d.path).take(MOST_FRESH).collect();
        Ok(self.fresh.get_or_init(|| fresh))
    }

    fn is_behind(&self) -> bool {
        self.fresh.get().is_some_and(|fresh| fresh.len() == MOST_FRESH)
    }

    fn trunk(&self) -> Result<Hash> {
        if let Some(&tree) = self.trunk.get() {
            return Ok(tree);
        }
        let tree = self.view.value::<Hash>("SELECT tree FROM changes WHERE id = ?1", (self.upto,))?.ok_or_else(|| err!("not_found", "There is no {} in this project.", self.upto).status(404))?;
        Ok(*self.trunk.get_or_init(|| tree))
    }

    fn is_within(&self, path: &str) -> bool {
        path.strip_prefix(&self.within).is_some_and(|rest| self.within.is_empty() || rest.is_empty() || rest.starts_with('/'))
    }

    /// What is at a path: a file, or a directory.
    fn node(&self, path: &str) -> Result<Option<Node>> {
        self.node_in(self.tree, path)
    }

    fn node_in(&self, tree: Hash, path: &str) -> Result<Option<Node>> {
        let mut at = Node::Dir(tree);
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let Node::Dir(dir) = at else { return Ok(None) };
            let Some(next) = self.view.tree(dir)?.get(part) else { return Ok(None) };
            at = next;
        }
        Ok(Some(at))
    }

    fn file(&self, path: &str) -> Result<Option<File>> {
        self.file_in(self.tree, path)
    }

    fn file_in(&self, tree: Hash, path: &str) -> Result<Option<File>> {
        let Some(file) = find(self.view, tree, path)? else { return Ok(None) };
        Ok(Some(File { path: path.into(), hash: file.hash, sealed: file.kind == FileKind::Sealed, text: shown(self.view, file)? }))
    }

    /// Whether a file is none of those that take a lot of memory. That is known without reading it.
    fn is_small(&self, tree: Hash, path: &str) -> Result<bool> {
        Ok(find(self.view, tree, path)?.map_or(Ok(0), |f| self.view.size(f.hash))? <= MAX_TEXT as u64)
    }

    /// The contents of files, until it is enough, and whether some were left out. What is huge has
    /// every word, so it is only looked into if somebody asks for it alone.
    fn files(&self, paths: Vec<String>) -> Result<(Vec<File>, bool)> {
        let (mut files, mut left, mut left_out) = (vec![], MOST_BYTES, false);
        for path in &paths {
            let Some(file) = find(self.view, self.tree, path)? else { continue };
            let size = self.view.size(file.hash)?;
            if paths.len() > 1 && size > left.min(MOST_BYTES / 4) {
                left_out = true;
                continue;
            }
            left = left.saturating_sub(size);
            files.push(File { path: path.clone(), hash: file.hash, sealed: file.kind == FileKind::Sealed, text: shown(self.view, file)? });
        }
        Ok((files, left_out))
    }

    /// Files that may have all of these words. Whoever asks has to look into them.
    fn files_with(&self, words: &[String], most: usize) -> Result<Vec<String>> {
        self.paths(self.index.find(Rows::File, &[words, &self.place()].concat(), most)?)
    }

    /// The paths of files from the index, and before them those that it doesn't know as they are.
    fn paths(&self, ids: Vec<i64>) -> Result<Vec<String>> {
        let mut paths = self.fresh()?.to_vec();
        for id in ids {
            paths.extend(self.view.value::<String>("SELECT path FROM paths WHERE id = ?1", (id,))?);
        }
        let mut seen = HashSet::new();
        paths.retain(|path| self.is_within(path) && seen.insert(path.clone()));
        Ok(paths)
    }

    /// Where to look, as a word of the index.
    fn place(&self) -> Vec<String> {
        if self.within.is_empty() { vec![] } else { vec![words::path(&self.within)] }
    }

    /// The agent gets to read these lines.
    fn saw(&self, f: &File, lines: (usize, usize)) {
        self.seen.borrow_mut().push(Read { path: f.path.clone(), hash: f.hash, lines: Some((lines.0 as u32, lines.1 as u32)) });
    }

    /// As much of a list as there is room for, and at most `most`. What is left out is counted, and
    /// `more` says how to get it.
    fn fit(&self, list: impl IntoIterator<Item = String>, most: usize, more: &str) -> Vec<String> {
        let (mut out, left) = self.portion(list, most);
        if left > 0 {
            out.push(if more.is_empty() { format!("{left} more") } else { format!("{left} more: {more}") });
        }
        out
    }

    /// The same, and how many are left out.
    fn portion(&self, list: impl IntoIterator<Item = String>, most: usize) -> (Vec<String>, usize) {
        let (mut out, mut left) = (vec![], 0);
        for item in list {
            let size = item.len() + 4;
            if left > 0 || out.len() == most || size > self.room.get() {
                left += 1;
                continue;
            }
            self.room.set(self.room.get() - size);
            out.push(item);
        }
        (out, left)
    }
}

pub struct Version {
    pub tree: Hash,
    /// The newest change in it.
    pub upto: ChangeId,
    /// What it was made from, if it is somebody's work.
    pub since: Option<Hash>,
    pub work: Option<WorkspaceId>,
    /// In which work it was made, also if it is only a state of it.
    pub made_in: Option<WorkspaceId>,
    /// What it has of the edits of people.
    pub taken: Vec<i64>,
}

/// The snapshot that somebody has, or that something is about.
pub fn version(view: &View, what: &str) -> Result<Version> {
    let what = what.trim();
    // What it was made from may never have been on trunk, such as the step before it.
    if let Some(work) = what.strip_prefix("before:").filter(|work| parse_ref(work).is_some())
        && let Version { since: Some(tree), upto, made_in, .. } = version(view, work)?
    {
        return Ok(Version { tree, upto, since: None, work: None, made_in, taken: vec![] });
    }
    let work = things::agent_named(view, what)?.map(|agent| work::current(view, &agent.name)).transpose()?;
    let of_work = |w: Workspace| Version { tree: w.tree, upto: w.base, since: Some(w.base_tree), work: Some(w.id), made_in: Some(w.id), taken: w.taken.0 };
    Ok(match (parse_ref(what), work) {
        (_, Some(Some(w))) => of_work(w),
        (Some(Ref::Submission(id)), _) => view.submission(id).map(|s| Version { tree: s.tree, upto: s.base, since: Some(s.base_tree), work: Some(s.workspace), made_in: Some(s.workspace), taken: s.taken.0 })?,
        (Some(Ref::Workspace(id)), _) => of_work(view.workspace(id)?),
        (Some(Ref::Checkpoint(id)), _) => view.checkpoint(id).map(|k| Version { tree: k.tree, upto: k.base, since: None, work: None, made_in: Some(k.workspace), taken: k.taken.0 })?,
        (found, work) => {
            let change = match found {
                Some(Ref::Change(id)) => view.get_change(id)?,
                _ if work.is_some() || what.eq_ignore_ascii_case("trunk") => view.head()?,
                _ => things::from_commit(view, what)?.ok_or_else(|| {
                    err!("not_found", "\"{}\" is no version of the project.", short(what, 60)).status(404)
                        .next("at takes the name of an agent, trunk, a commit, or an id such as C6, S5 or K12.")
                        .next(format!("If it is a release, show \"{}\" finds the change that made it.", short(what, 60)))
                })?,
            };
            // Somebody without work has edited nothing.
            Version { tree: change.tree, upto: change.id, since: work.is_some().then_some(change.tree), work: None, made_in: None, taken: vec![] }
        }
    })
}

/// Finds out what is meant. The first that fits counts, and what else has the same name is
/// mentioned in the answer.
fn answer(look: &mut Look, what: &str) -> Result<Reply> {
    let bare = names::in_project(&look.who.name, what);
    match what {
        "" | "." | "/" => return things::glance(look),
        "team" => return things::team(look),
        "me" => return things::agent(look, &look.who.name),
        "chat" => return things::chat(look, None),
        _ if let Some(before) = what.strip_prefix("chat:").and_then(|id| id.parse().ok()) => return things::chat(look, Some(before)),
        _ if what.starts_with('"') => return search::search(look, what),
        _ => {}
    }
    if let Some(found) = things::by_name(look, what)? {
        return Ok(found);
    }
    if look.node(bare)?.is_some() {
        return code::place(look, bare, vec![]);
    }
    // `src/a.rs:40-60`, and `src/a.rs:land`, which is `land` in that file.
    if let Some((path, rest)) = bare.split_once(':').filter(|(_, rest)| !rest.starts_with(':'))
        && let Some(path) = code::named(look, path)?.into_iter().next()
    {
        if let Some(lines) = code::range(rest) {
            return code::lines(look, &path, lines);
        }
        look.within = path;
        return code::called(look, rest)?.map_or_else(|| search::search(look, rest), Ok);
    }
    match code::called(look, bare)? {
        Some(found) => Ok(found),
        None if let Some(change) = things::from_commit(look.view, bare)? => things::change(look, change.id),
        None if let Some(gone) = search::gone_path(look, bare)? => Ok(gone),
        None if parse_ref(what).is_some() => Err(unknown(what)),
        None => search::search(look, what),
    }
}

fn unknown(what: &str) -> Error {
    err!("not_found", "There is no \"{}\".", short(what, 80)).status(404)
}

fn readable(text: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(text).map_or_else(|_| String::from_utf8_lossy(text), Cow::Borrowed)
}

/// One line of something that anybody may have written. It can't pretend to be a part of the answer.
pub fn one_line(text: &str, most: usize) -> String {
    let mut out = String::new();
    // Nobody needs to look at all of a line that is five megabytes long.
    for word in text[..text.floor_char_boundary(most * 8)].split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    short(&out, most)
}

#[cfg(test)]
mod lazy_fresh_tests {
    use super::*;
    use crate::project::Project;
    use knujia_core::objects::{Draft, Edits, FileRef};

    #[test]
    fn direct_file_and_web_views_do_not_compute_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open("p", &dir.path().join("p.db")).unwrap();
        project
            .write(|tx| {
                let mut draft = Draft::new(&**tx);
                let mut edits = Edits::new();
                edits.insert("src/a.rs".into(), Some(FileRef { kind: FileKind::File, hash: draft.put_blob(b"pub fn a() {}\n".as_slice()) }));
                let tree = draft.apply(tx.head()?.tree, &edits)?.tree;
                tx.put(&tx.pack(draft.new)?)?;
                tx.add_change(Change { agent: "ann".into(), summary: "add".into(), ..Change::new(ChangeKind::Land, tree) })?;
                Ok(())
            })
            .unwrap();
        let who = Caller::named("ann");
        let visit = Visit { who: &who, base: "/p/p", since: None };
        project
            .read(|view| {
                let mut look = Look::by(view, &visit, "src/a.rs", None)?;
                assert!(look.fresh.get().is_none(), "Look::by should not compute fresh eagerly");
                assert!(look.trunk.get().is_some(), "Look::by on trunk should know trunk tree without SQL");
                let _ = answer(&mut look, "src/a.rs")?;
                assert!(look.fresh.get().is_none(), "direct file answer should not touch fresh");
                let _ = answer(&mut look, "src/a.rs:1-1")?;
                assert!(look.fresh.get().is_none(), "direct line range answer should not touch fresh");
                // Searching / calling paths initializes fresh lazily.
                let fresh = look.fresh()?;
                assert_eq!(fresh, ["src/a.rs"]);
                assert!(look.fresh.get().is_some());
                Ok(())
            })
            .unwrap();
    }
}
