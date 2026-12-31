//! Reads what is in a Git repository: commits, files, and what differs between two commits.

use crate::program::{Running, failure, local, run, spawn};
use knujia_core::objects::Kind;
use knujia_core::time::Millis;
use knujia_core::{Result, err, fail};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout, Stdio};

/// One `git cat-file` that answers many questions.
pub struct Reader {
    _child: Running,
    ask: ChildStdin,
    answer: BufReader<ChildStdout>,
}

/// So few names fit into any pipe, and neither side ever waits for the other.
pub const AT_ONCE: usize = 50;

impl Reader {
    pub fn open(repo: &Path) -> Result<Reader> {
        let mut child = spawn(local(repo).args(["cat-file", "--batch"]).stdin(Stdio::piped()).stderr(Stdio::null()))?;
        let (ask, answer) = (child.0.stdin.take().expect("it is piped"), child.0.stdout.take().expect("it is piped"));
        Ok(Reader { _child: child, ask, answer: BufReader::with_capacity(1 << 16, answer) })
    }

    /// Calls `each` with the content of every object, in this order, or with `None` if it isn't there.
    pub fn each(&mut self, names: &[&str], mut each: impl FnMut(&str, Option<Vec<u8>>) -> Result<()>) -> Result<()> {
        for some in names.chunks(AT_ONCE) {
            self.ask.write_all(some.iter().flat_map(|name| [name, "\n"]).collect::<String>().as_bytes())?;
            for name in some {
                let mut head = String::new();
                self.answer.read_line(&mut head)?;
                let mut words = head.split_ascii_whitespace().skip(1);
                match (words.next(), words.next().and_then(|size| size.parse::<usize>().ok())) {
                    (Some("missing"), _) => each(name, None)?,
                    (Some(_), Some(size)) => {
                        // With the line break that follows.
                        let mut data = vec![0; size + 1];
                        self.answer.read_exact(&mut data)?;
                        data.truncate(size);
                        each(name, Some(data))?;
                    }
                    _ => fail!("git_failed", "Git could not read {name}."),
                }
            }
        }
        Ok(())
    }

    pub fn commits(&mut self, names: &[&str]) -> Result<Vec<RawCommit>> {
        let mut out = Vec::with_capacity(names.len());
        self.each(names, |name, data| {
            let data = data.ok_or_else(|| missing(name))?;
            out.push(parse_commit(&data));
            Ok(())
        })?;
        Ok(out)
    }
}

pub fn missing(commit: &str) -> knujia_core::Error {
    err!("git_history_missing", "The commit {} that this project came with is not here any more.", &commit[..commit.len().min(12)])
        .next("Bring it in once more from the repository that has it: a clone, or its address.")
}

#[derive(Debug)]
pub struct RawCommit {
    pub parents: Vec<String>,
    pub author: String,
    pub at: Millis,
    pub message: String,
}

fn parse_commit(data: &[u8]) -> RawCommit {
    let text = String::from_utf8_lossy(data);
    let (head, message) = text.split_once("\n\n").unwrap_or((&text, ""));
    let mut commit = RawCommit { parents: vec![], author: String::new(), at: 0, message: message.into() };
    for line in head.lines() {
        match line.split_once(' ') {
            Some(("parent", parent)) => commit.parents.push(parent.into()),
            // "Ann <ann@example.org> 1700000000 +0100". Names can contain anything.
            Some(("author", author)) => {
                let (who, when) = author.rsplit_once('>').unwrap_or((author, ""));
                let (name, address) = who.split_once('<').unwrap_or((who, ""));
                commit.author = [name.trim(), address.trim(), "unknown"].into_iter().find(|n| !n.is_empty()).unwrap_or_default().into();
                commit.at = when.split_ascii_whitespace().next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0).saturating_mul(1000);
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

const DIFF: [&str; 6] = ["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-abbrev"];

pub fn diff(repo: &Path, from: &str, to: &str) -> Result<Vec<RawChange>> {
    let out = run(local(repo).args(DIFF).args([from, to]), "compare two commits")?;
    let mut changes = vec![];
    let mut fields = out.split(|c| *c == 0);
    while let Some(info) = fields.next().filter(|f| !f.is_empty()) {
        changes.push(raw_change(info, fields.next().unwrap_or_default())?);
    }
    Ok(changes)
}

/// ":100644 100755 <object before> <object after> M"
fn raw_change(info: &[u8], path: &[u8]) -> Result<RawChange> {
    let info = String::from_utf8_lossy(info);
    let words: Vec<&str> = info.split(' ').collect();
    let [_, mode, _, object, _] = words[..] else { fail!("git_failed", "Git answered a comparison with \"{info}\".") };
    Ok(RawChange { path: path.into(), mode: (mode != "000000").then(|| mode.into()), object: object.into() })
}

/// The names of all contents in a commit.
pub fn files_of(repo: &Path, commit: &str) -> Result<HashSet<String>> {
    let out = run(local(repo).args(["ls-tree", "-r", "-z", "--format=%(objectname)", commit]), "list the files")?;
    Ok(String::from_utf8_lossy(&out).split_terminator('\0').map(String::from).collect())
}

/// The commits on the main line up to `head`, oldest first. What was merged into it counts as the
/// one commit that merged it.
pub fn main_line(repo: &Path, args: &[&str]) -> Result<Vec<String>> {
    let out = run(local(repo).args(["rev-list", "--first-parent", "--reverse"]).args(args), "list the commits")?;
    Ok(String::from_utf8_lossy(&out).lines().map(String::from).collect())
}

/// Calls `each` for every commit with what it changed compared to the one before.
pub fn each_step(repo: &Path, line: &[String], mut each: impl FnMut(&str, Vec<RawChange>) -> Result<()>) -> Result<()> {
    let mut child = spawn(local(repo).args(DIFF).args(["--stdin", "--root", "--always"]).stdin(Stdio::piped()))?;
    let (mut ask, answer, mut said) = (child.0.stdin.take().expect("it is piped"), child.0.stdout.take().expect("it is piped"), child.0.stderr.take().expect("it is piped"));
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            // A commit, and which parent to compare it with.
            for (i, commit) in line.iter().enumerate() {
                let before = if i == 0 { "" } else { line[i - 1].as_str() };
                if ask.write_all(format!("{commit} {before}").trim_end().as_bytes()).and_then(|()| ask.write_all(b"\n")).is_err() {
                    return;
                }
            }
        });
        let mut fields = BufReader::with_capacity(1 << 16, answer).split(0).peekable();
        for commit in line {
            match fields.next().transpose()? {
                Some(head) if head == commit.as_bytes() => {}
                _ => fail!("git_failed", "Git stopped in the middle of the history."),
            }
            let mut changes = vec![];
            while fields.peek().is_some_and(|f| f.as_ref().is_ok_and(|f| f.first() == Some(&b':'))) {
                let info = fields.next().transpose()?.unwrap_or_default();
                changes.push(raw_change(&info, &fields.next().transpose()?.unwrap_or_default())?);
            }
            each(commit, changes)?;
        }
        Ok(())
    });
    drop(child);
    result.map_err(|error| {
        let mut text = vec![];
        _ = said.read_to_end(&mut text);
        if error.is("git_failed") && !text.is_empty() { failure("read the history", &text) } else { error }
    })
}
