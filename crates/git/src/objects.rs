//! Reads what is in a Git repository: commits, files, and what differs between two commits.

use crate::program::{Running, bounded, spawn};
use knujia_core::objects::{Kind, MAX_FILE};
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Result, err, fail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// When reading has to end. A few bytes can stand for what takes years, so this is asked for every object.
#[derive(Clone)]
pub struct Until {
    at: Instant,
    stop: Arc<AtomicBool>,
}

impl Until {
    pub fn new(limit: Duration, stop: &Arc<AtomicBool>) -> Until {
        Until { at: Instant::now() + limit, stop: stop.clone() }
    }

    pub fn left(&self) -> Duration {
        self.at.saturating_duration_since(Instant::now())
    }

    pub fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            fail!("stopped", "The hub ends right now.");
        }
        if self.left().is_zero() { Err(too_large("reading it takes too long")) } else { Ok(()) }
    }
}

/// One `git cat-file` that answers many questions.
pub struct Reader {
    _child: Running,
    ask: ChildStdin,
    answer: BufReader<ChildStdout>,
    until: Option<Until>,
}

/// Git takes the memory for a content before it knows whether that will ever come. It keeps no larger ones
/// as a difference to another, so whatever is honest stays below.
pub const MEMORY: (&str, &str) = ("GIT_ALLOC_LIMIT", "600m");

/// What is larger is no file here, and no directory or message that anybody has made honestly.
const LARGEST: u64 = if cfg!(test) { 1 << 20 } else { MAX_FILE };
/// The same for a commit. There can be many thousands, and nobody reads that much of one.
const LARGEST_COMMIT: u64 = if cfg!(test) { 100 << 10 } else { 1 << 20 };
/// The megabytes that Git may take to read: for the largest file, one that it is told as a difference to, and what
/// it remembers.
const MOST: u32 = 384;

/// So few names fit into any pipe, and neither side ever waits for the other.
pub const AT_ONCE: usize = 50;

impl Reader {
    pub fn open(repo: &Path, until: Option<Until>) -> Result<Reader> {
        let mut child = spawn(bounded(repo, MOST).args(["cat-file", "--batch-command"]).envs([MEMORY]).stdin(Stdio::piped()).stderr(Stdio::null()))?;
        let (ask, answer) = (child.0.stdin.take().expect("it is piped"), child.0.stdout.take().expect("it is piped"));
        Ok(Reader { _child: child, ask, answer: BufReader::with_capacity(1 << 16, answer), until })
    }

    /// Calls `each` with the content of every object, in this order, or with `None` if it isn't there.
    /// Not at all for what is larger than any file may be here.
    pub fn each(&mut self, names: &[&str], each: impl FnMut(&str, Option<Vec<u8>>) -> Result<()>) -> Result<()> {
        self.up_to(LARGEST, names, each)
    }

    fn up_to(&mut self, most: u64, names: &[&str], mut each: impl FnMut(&str, Option<Vec<u8>>) -> Result<()>) -> Result<()> {
        for some in names.chunks(AT_ONCE) {
            // A few bytes can stand for gigabytes, so it is asked first.
            let mut fit = vec![];
            self.ask("info", some)?;
            for name in some {
                match self.head(name)? {
                    None => each(name, None)?,
                    Some(size) if size as u64 <= most => fit.push(*name),
                    Some(_) => {}
                }
            }
            self.ask("contents", &fit)?;
            for name in fit {
                self.until.as_ref().map(Until::check).transpose()?;
                match self.head(name)? {
                    None => each(name, None)?,
                    Some(size) => {
                        // With the line break that follows.
                        let mut data = vec![0; size + 1];
                        self.answer.read_exact(&mut data)?;
                        data.truncate(size);
                        each(name, Some(data))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn ask(&mut self, what: &str, names: &[&str]) -> Result<()> {
        Ok(self.ask.write_all(names.iter().flat_map(|name| [what, " ", name, "\n"]).collect::<String>().as_bytes())?)
    }

    /// How large the next one is, or `None` if it isn't there.
    fn head(&mut self, name: &str) -> Result<Option<usize>> {
        let mut line = String::new();
        self.answer.read_line(&mut line)?;
        let mut words = line.split_ascii_whitespace().skip(1);
        match (words.next(), words.next().and_then(|size| size.parse().ok())) {
            (Some("missing"), _) => Ok(None),
            (Some(_), Some(size)) => Ok(Some(size)),
            _ => fail!("git_failed", "Git could not read {name}."),
        }
    }

    pub fn commits(&mut self, names: &[&str]) -> Result<Vec<RawCommit>> {
        let mut out = Vec::with_capacity(names.len());
        self.up_to(LARGEST_COMMIT, names, |name, data| {
            let data = data.ok_or_else(|| missing(name))?;
            out.push(parse_commit(&data));
            Ok(())
        })?;
        if out.len() == names.len() { Ok(out) } else { Err(too_large("the message of a commit has more than a megabyte")) }
    }
}

pub fn missing(commit: &str) -> Error {
    err!("git_history_missing", "The commit {} that this project came with is not here any more.", &commit[..commit.len().min(12)])
        .next("Bring it in once more from the repository that has it: a clone, or its address.")
}

#[derive(Debug)]
pub struct RawCommit {
    pub tree: String,
    /// The first one, which this commit goes on from.
    pub parent: Option<String>,
    pub author: String,
    pub address: String,
    pub at: Millis,
    pub zone: Millis,
    pub message: String,
}

/// Nobody reads more than this of a message.
const MESSAGE: usize = 20_000;

fn parse_commit(data: &[u8]) -> RawCommit {
    let text = String::from_utf8_lossy(data);
    let (head, message) = text.split_once("\n\n").unwrap_or((&text, ""));
    let mut commit = RawCommit { tree: String::new(), parent: None, author: String::new(), address: String::new(), at: 0, zone: 0, message: message[..message.floor_char_boundary(MESSAGE)].into() };
    for line in head.lines() {
        match line.split_once(' ') {
            Some(("tree", tree)) => commit.tree = tree.into(),
            Some(("parent", parent)) if commit.parent.is_none() => commit.parent = Some(parent.into()),
            // "Ann <ann@example.org> 1700000000 +0100". Names can contain anything.
            Some(("author", author)) => {
                let (who, when) = author.rsplit_once('>').unwrap_or((author, ""));
                let (name, address) = who.split_once('<').unwrap_or((who, ""));
                commit.author = crate::import::author(if name.trim().is_empty() { address } else { name });
                commit.address = address.trim().to_lowercase();
                let mut when = when.split_ascii_whitespace().map(|word| word.parse::<i64>().unwrap_or(0));
                // One that says nothing sensible is from before everything else.
                commit.at = when.next().unwrap_or(0).saturating_mul(1000).clamp(0, now());
                let zone = when.next().unwrap_or(0);
                commit.zone = (zone / 100 * 60 + zone % 100).clamp(-840, 840) * 60_000;
            }
            _ => {}
        }
    }
    commit
}

/// A path that differs between two commits.
#[derive(Debug)]
pub struct RawChange {
    /// Git allows any bytes but zero.
    pub path: Vec<u8>,
    /// Six digits, or `None` if the path is gone.
    pub mode: Option<String>,
    pub object: String,
}

impl RawChange {
    /// `None` if it is gone, or something that Knujia doesn't hold: a submodule.
    pub fn kind(&self) -> Option<Kind> {
        match self.mode.as_deref()? {
            "100755" => Some(Kind::Executable),
            "120000" => Some(Kind::Link),
            mode if mode.starts_with("100") => Some(Kind::File),
            _ => None,
        }
    }
}

/// How much memory the comparison of two commits may take. Trees can hold each other many times over, so a
/// kilobyte can stand for ten billion files. This is enough for a million.
const MOST_COMPARED: usize = if cfg!(test) { 4 << 20 } else { 256 << 20 };
/// Trees that are kept for the next comparison.
const MOST_KEPT: usize = 32 << 20;

pub fn too_large(what: &str) -> Error {
    err!("git_too_large", "This history is too large: {what}.").next("git clone --depth 1000 <its address> makes a repository with only the newest part of it.")
}

/// What a directory holds: six digits and a name for each.
type Tree = BTreeMap<Vec<u8>, (&'static str, String)>;
const TREE: &str = "040000";

/// Compares commits. Git's own `diff-tree` collects everything before its first word, and nobody could stop
/// it before it has taken all of the memory.
pub struct Trees {
    reader: Reader,
    kept: HashMap<String, Arc<Tree>>,
    size: usize,
    /// How many entries it has found to differ since it was opened, directories too.
    pub looked: usize,
}

impl Trees {
    pub fn open(repo: &Path, until: &Until) -> Result<Trees> {
        Ok(Trees { reader: Reader::open(repo, Some(until.clone()))?, kept: HashMap::new(), size: 0, looked: 0 })
    }

    /// What differs between two trees. `None` is an empty one.
    pub fn compare(&mut self, before: Option<&str>, after: Option<&str>) -> Result<Vec<RawChange>> {
        if self.size > MOST_KEPT {
            self.kept.clear();
            self.size = 0;
        }
        let begun = self.size;
        let mut changes = vec![];
        let mut taken = 0;
        let mut level = vec![(vec![], before.map(String::from), after.map(String::from))];
        while !level.is_empty() {
            let mut next = vec![];
            for some in level.chunks(AT_ONCE) {
                self.load(some.iter().flat_map(|(_, before, after)| [before, after]).flatten())?;
                for (dir, before, after) in some {
                    let [old, new] = [before, after].map(|name| self.tree(name.as_deref()));
                    let (old, new) = (old?, new?);
                    for name in old.keys().chain(new.keys().filter(|name| !old.contains_key(*name))) {
                        let (was, is) = (old.get(name), new.get(name));
                        if was == is {
                            continue;
                        }
                        let mut path = [dir.as_slice(), name].concat();
                        taken += path.len() + 200;
                        self.looked += 1;
                        if taken + self.size.saturating_sub(begun) > MOST_COMPARED {
                            return Err(too_large("one of its commits changes about a million files"));
                        }
                        let [was_dir, is_dir] = [was, is].map(|entry| entry.filter(|(mode, _)| *mode == TREE).map(|(_, name)| name.clone()));
                        match (was.filter(|_| was_dir.is_none()), is.filter(|_| is_dir.is_none())) {
                            (_, Some((mode, object))) => changes.push(RawChange { path: path.clone(), mode: Some(mode.to_string()), object: object.clone() }),
                            (Some(_), None) => changes.push(RawChange { path: path.clone(), mode: None, object: String::new() }),
                            _ => {}
                        }
                        if was_dir.is_some() || is_dir.is_some() {
                            path.push(b'/');
                            next.push((path, was_dir, is_dir));
                        }
                    }
                }
            }
            level = next;
        }
        Ok(changes)
    }

    fn load<'a>(&mut self, names: impl Iterator<Item = &'a String>) -> Result<()> {
        let new: HashSet<&str> = names.map(String::as_str).filter(|name| !self.kept.contains_key(*name)).collect();
        let (kept, size) = (&mut self.kept, &mut self.size);
        self.reader.each(&new.into_iter().collect::<Vec<_>>(), |name, data| {
            let data = data.ok_or_else(|| missing(name))?;
            *size += data.len() * 4;
            if *size > MOST_KEPT + MOST_COMPARED {
                return Err(too_large("its directories take too much memory"));
            }
            kept.insert(name.into(), Arc::new(parse_tree(&data)?));
            Ok(())
        })
    }

    fn tree(&self, name: Option<&str>) -> Result<Arc<Tree>> {
        let Some(name) = name else { return Ok(Arc::default()) };
        self.kept.get(name).cloned().ok_or_else(|| too_large("one of its directories has more than 64 MB"))
    }
}

/// "100644 a.txt", a zero, and twenty bytes, for every entry.
fn parse_tree(mut data: &[u8]) -> Result<Tree> {
    let mut all = Tree::new();
    while !data.is_empty() {
        let parts = || {
            let end = data.iter().position(|c| *c == 0)?;
            let (head, rest) = (&data[..end], &data[end + 1..]);
            let space = head.iter().position(|c| *c == b' ')?;
            let mode = u32::from_str_radix(std::str::from_utf8(&head[..space]).ok()?, 8).ok()?;
            Some((mode, &head[space + 1..], rest.split_at_checked(20)?))
        };
        let Some((mode, name, (object, rest))) = parts() else { fail!("git_failed", "Git has a directory that can't be read.") };
        // Old programs have written others, and Git takes them for these.
        let mode = match mode & 0o170000 {
            0o100000 if mode & 0o100 != 0 => "100755",
            0o100000 => "100644",
            0o120000 => "120000",
            0o040000 => TREE,
            _ => "160000",
        };
        all.insert(name.into(), (mode, object.iter().map(|byte| format!("{byte:02x}")).collect()));
        data = rest;
    }
    Ok(all)
}

/// The commits on the main line up to `head` with their trees, oldest first, at most so many. What was merged
/// into it counts as the one commit that merged it. `goes_on` gets a commit and the one before it.
pub fn main_line(reader: &mut Reader, head: &str, most: usize, goes_on: impl Fn(&str, &str) -> Result<bool>) -> Result<Vec<(String, String)>> {
    let mut line = vec![];
    let mut next = Some(head.to_string());
    while let Some(name) = next.filter(|_| line.len() < most) {
        let commit = reader.commits(&[&name])?.remove(0);
        next = commit.parent.map(|parent| Ok::<_, Error>(goes_on(&name, &parent)?.then_some(parent))).transpose()?.flatten();
        line.push((name, commit.tree));
    }
    line.reverse();
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_never_in_the_future_and_never_before_all_others() {
        let at = |when: &str| {
            let commit = parse_commit(format!("author Ann <Ann@X> {when}\n\nx").as_bytes());
            assert_eq!(commit.address, "ann@x");
            (commit.at, commit.zone / 60_000)
        };
        assert_eq!(at("1700000000 +0530"), (1_700_000_000_000, 330));
        assert_eq!(at("1700000000 -1100"), (1_700_000_000_000, -660));
        assert_eq!([at("-5 +0000"), at("x y"), at("")], [(0, 0); 3]);
        assert_eq!(at("0 +999999999999"), (0, 840));
        let latest = at("99999999999999999 -9999").0;
        assert!((1..=now()).contains(&latest));
    }
}
