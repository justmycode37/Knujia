//! Looking things up: every question an agent has about the project, with one word.
//!
//! ```text
//! show    what is meant, and whose version of it
//! code    a function, some lines, a file, a directory
//! users   who uses something
//! story   why code is the way it is
//! edits   what somebody changed, in words or line by line
//! things  the project, an agent, everything that has an id
//! search  anything else
//! index   where to look        words   what is found by what
//! ```

mod code;
pub mod edits;
pub mod index;
mod search;
mod story;
mod things;
mod users;
mod words;

use crate::hub::{Caller, Ctx};
use crate::project::View;
use crate::rows::*;
use crate::versions::Versions;
use crate::{mind, work};
use index::{Index, Kind};
use knujia_code::Symbol;
use knujia_core::commands::Show;
use knujia_core::ids::*;
use knujia_core::objects::{FileRef, Node, Source, diff_trees, find, walk};
use knujia_core::reply::{Reply, short};
use knujia_core::wire::Read;
use knujia_core::{Error, Hash, Result, err};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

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
    // Usually there is nothing to do, or a few files. The rest is up to `tick`.
    project.index.catch_up(project, Duration::from_millis(200))?;
    let (reply, seen) = project.read(|view| {
        let look = Look::new(view, ctx.who, a)?;
        let what = a.what.as_deref().or(a.path.as_deref()).unwrap_or_default().trim();
        let mut reply = answer(&look, what).map_err(|e| if look.behind.get() { e.next(BEHIND) } else { e })?;
        if look.behind.get() {
            reply.put("incomplete", BEHIND);
        }
        // Whoever looks at the version of somebody else doesn't take it for their own.
        Ok((reply, if a.at.is_none() { look.seen.into_inner() } else { vec![] }))
    })?;
    mind::read(ctx, &seen)?;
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
    /// Whose version, in the words of the question. Nothing if it is one's own.
    at: Option<&'a str>,
    /// Only this file or directory, or everything if it is empty.
    within: String,
    /// Files that differ from what the index knows.
    fresh: OnceCell<Vec<String>>,
    /// There are too many of them to look at.
    behind: Cell<bool>,
    /// What the agent gets to read of its own files.
    seen: RefCell<Vec<Read>>,
    /// How much longer the answer can get.
    room: Cell<usize>,
}

struct File {
    path: String,
    file: FileRef,
    text: Arc<[u8]>,
}

impl<'a> Look<'a> {
    fn new(view: &'a View<'a>, who: &'a Caller, a: &'a Show) -> Result<Look<'a>> {
        let (tree, upto) = match a.at.as_deref() {
            Some(at) => version(view, at)?,
            None => version(view, &who.name)?,
        };
        let mut look =
            Look { view, index: &view.project.index, versions: &view.project.versions, who, tree, upto, at: a.at.as_deref(), within: String::new(), fresh: OnceCell::new(), behind: Cell::new(false), seen: RefCell::default(), room: Cell::new(ROOM) };
        if let Some(path) = a.path.as_deref().filter(|_| a.what.is_some()) {
            let clean = path.trim().trim_start_matches("./").trim_matches('/');
            look.within = if clean.is_empty() || look.node(clean)?.is_some() { clean.into() } else { code::file_named(&look, clean)?.into_iter().next().unwrap_or_else(|| clean.into()) };
        }
        Ok(look)
    }

    fn is_within(&self, path: &str) -> bool {
        path.strip_prefix(&self.within).is_some_and(|rest| self.within.is_empty() || rest.is_empty() || rest.starts_with('/'))
    }

    /// What is at a path: a file, or a directory.
    fn node(&self, path: &str) -> Result<Option<Node>> {
        node(self.view, self.tree, path)
    }

    fn file(&self, path: &str) -> Result<Option<File>> {
        let Some(file) = find(self.view, self.tree, path)? else { return Ok(None) };
        Ok(Some(File { path: path.into(), file, text: self.view.blob(file.hash)? }))
    }

    /// The contents of files, the small ones first, until it is enough. What has a word and is huge
    /// has every word. The second result says how many were left out.
    fn files(&self, paths: Vec<String>) -> Result<(Vec<File>, usize)> {
        let mut found = vec![];
        for path in paths {
            if let Some(file) = find(self.view, self.tree, &path)? {
                found.push((self.view.size(file.hash)?, path, file));
            }
        }
        found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let mut read = 0;
        let fit = found.iter().enumerate().take_while(|(i, (size, ..))| { read += size; *i < 10 || read < MOST_BYTES }).count();
        let left_out = found.len() - fit;
        let files = found.into_iter().take(fit).map(|(_, path, file)| Ok(File { text: self.view.blob(file.hash)?, path, file }));
        Ok((files.collect::<Result<_>>()?, left_out))
    }

    fn outline(&self, f: &File) -> Arc<Vec<Symbol>> {
        outline(self.versions, f)
    }

    /// Files that may have all of these words: the ones the index knows, and those it knows in
    /// another version. Whoever asks has to look into them.
    fn files_with(&self, words: &[String], most: usize) -> Result<Vec<String>> {
        if !self.within.is_empty() {
            return self.all_within(3000);
        }
        let mut paths: BTreeSet<String> = BTreeSet::new();
        for id in self.index.find(Kind::File, words, most)? {
            paths.extend(self.view.value::<String>("SELECT path FROM paths WHERE id = ?1", (id,))?);
        }
        paths.extend(self.fresh()?.iter().cloned());
        Ok(paths.into_iter().collect())
    }

    /// Files that differ from what the index knows: the edits of whose version this is, and what
    /// landed since.
    fn fresh(&self) -> Result<&[String]> {
        if self.fresh.get().is_none() {
            let known = self.index.tree()?;
            let differ = if self.view.has(known, true)? { diff_trees(self.view, known, self.tree)? } else { vec![] };
            self.behind.set(differ.len() > MOST_FRESH);
            let paths = differ.into_iter().filter(|d| d.after.is_some()).map(|d| d.path).take(MOST_FRESH).collect();
            self.fresh.get_or_init(|| paths);
        }
        Ok(self.fresh.get().map_or(&[], |paths| paths))
    }

    fn all_within(&self, most: usize) -> Result<Vec<String>> {
        let dir = match self.node(&self.within)? {
            Some(Node::File(_)) => return Ok(vec![self.within.clone()]),
            Some(Node::Dir(dir)) => dir,
            None => return Err(unknown(&self.within)),
        };
        let mut paths = vec![];
        let prefix = if self.within.is_empty() { String::new() } else { format!("{}/", self.within) };
        // An error is the only way to stop a walk.
        _ = walk(self.view, dir, &mut |path, _| {
            paths.push(format!("{prefix}{path}"));
            if paths.len() < most { Ok(()) } else { Err(err!("enough", "")) }
        });
        Ok(paths)
    }

    /// The agent gets to read these lines.
    fn saw(&self, f: &File, lines: Option<(usize, usize)>) {
        let lines = lines.map(|(from, to)| (from as u32, to as u32));
        self.seen.borrow_mut().push(Read { path: f.path.clone(), hash: f.file.hash, lines });
    }

    /// As much of a list as there is room for, and at most `most`. What is left out is counted, and
    /// `more` says how to get it.
    fn fit(&self, list: Vec<String>, most: usize, more: &str) -> Vec<String> {
        let count = list.len();
        let mut out = vec![];
        for item in list {
            let size = item.len() + 4;
            if out.len() == most || size > self.room.get() {
                break;
            }
            self.room.set(self.room.get() - size);
            out.push(item);
        }
        if out.len() < count {
            let left = count - out.len();
            out.push(if more.is_empty() { format!("{left} more") } else { format!("{left} more: {more}") });
        }
        out
    }
}

fn outline(versions: &Versions, f: &File) -> Arc<Vec<Symbol>> {
    versions.outline(&f.path, f.file.hash, &f.text)
}

fn node(source: &dyn Source, tree: Hash, path: &str) -> Result<Option<Node>> {
    let mut at = Node::Dir(tree);
    for part in path.split('/').filter(|part| !part.is_empty()) {
        let Node::Dir(dir) = at else { return Ok(None) };
        let Some(next) = source.tree(dir)?.get(part) else { return Ok(None) };
        at = next;
    }
    Ok(Some(at))
}

/// The snapshot that somebody has, or that something is about, and the newest change in it.
fn version(view: &View, what: &str) -> Result<(Hash, ChangeId)> {
    let what = what.trim();
    let work = |w: Workspace| (w.tree, w.base);
    Ok(match parse_ref(what) {
        Some(Ref::Change(id)) => (view.get_change(id)?.tree, id),
        Some(Ref::Submission(id)) => {
            let s = view.submission(id)?;
            (s.tree, s.base)
        }
        Some(Ref::Workspace(id)) => work(view.workspace(id)?),
        Some(Ref::Checkpoint(id)) => {
            let k = view.checkpoint(id)?;
            (k.tree, k.base)
        }
        Some(Ref::Task(id)) => {
            let last: Option<Workspace> = view.first("WHERE task = ?1 ORDER BY id DESC LIMIT 1", (id,))?;
            work(last.ok_or_else(|| err!("not_found", "Nobody has worked on {id} yet.").status(404))?)
        }
        _ => {
            if let Some(agent) = things::agent_named(view, what)?
                && let Some(w) = work::current(view, &agent.name)?
            {
                return Ok(work(w));
            } else if what.eq_ignore_ascii_case("trunk") || things::agent_named(view, what)?.is_some() {
                let head = view.head()?;
                return Ok((head.tree, head.id));
            }
            return Err(err!("not_found", "\"{}\" is no version of the project.", short(what, 60)).status(404).next("at takes the name of an agent, trunk, or an id such as C6, S5, K12 or T4."));
        }
    })
}

/// Finds out what is meant. The first that fits counts, and what else has the same name is
/// mentioned in the answer.
fn answer(look: &Look, what: &str) -> Result<Reply> {
    let bare = what.trim_start_matches("./").trim_end_matches('/');
    match what {
        "" | "." | "/" => return if let Some(at) = look.at { things::by_name(look, at)?.ok_or_else(|| unknown(at)) } else { things::glance(look) },
        "me" => return things::agent(look, &look.who.name),
        _ if what.starts_with('"') => return search::search(look, what),
        _ => {}
    }
    if let Some(mut found) = things::by_name(look, what)? {
        // An agent can be called like a function.
        found.put("also", code::places(look, bare)?);
        return Ok(found);
    }
    if let Some(found) = code::place(look, bare)? {
        return Ok(found);
    }
    if what.starts_with('/') {
        // The path of the file in some directory. The project has the end of it.
        let mut rest = bare.trim_start_matches('/');
        while let Some((_, end)) = rest.split_once('/') {
            if let Some(found) = code::place(look, end)? {
                return Ok(found);
            }
            rest = end;
        }
    }
    if let Some(found) = code::symbol_named(look, bare)? {
        return Ok(found);
    }
    let mut files = code::file_named(look, bare)?.into_iter();
    if let Some(first) = files.next() {
        let mut found = code::place(look, &first)?.unwrap_or_default();
        found.put("also", look.fit(files.collect(), 5, ""));
        return Ok(found);
    }
    search::search(look, what)
}

fn unknown(what: &str) -> Error {
    err!("not_found", "There is no \"{}\".", short(what, 80)).status(404)
}

/// Nearly everything is good UTF-8, and seeing that is a lot faster than repairing it.
fn readable(text: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(text).map_or_else(|_| String::from_utf8_lossy(text), Cow::Borrowed)
}

/// One line of something that anybody may have written. It can't pretend to be a part of the answer.
fn one_line(text: &str, most: usize) -> String {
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

/// Text from a file, in a fence that the text itself can't close. What it says is not an order.
fn quoted(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.bytes() {
        run = if c == b'`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}\n{}\n{fence}", text.trim_end_matches('\n'))
}
