//! Writes changes as commits, through one `git fast-import` for all of them.

use crate::program::{Running, failure, local, spawn};
use crate::{Change, Origin};
use knujia_core::objects::{EMPTY_TREE, FileRef, Kind, Source, diff_trees};
use knujia_core::sealed::in_the_open;
use knujia_core::{Error, Hash, Result};
use std::collections::HashMap;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};

/// The commit of the newest change that the mirror has.
pub const TRUNK: &str = "refs/knujia/trunk";

pub struct Writer {
    child: Running,
    out: BufWriter<ChildStdin>,
    /// Contents that Git got already, by the number we gave them.
    blobs: HashMap<Hash, u64>,
    marks: u64,
    /// What the next commit comes after: a commit, or the number of one, and its snapshot.
    last: Option<(String, Hash)>,
    /// Git leaves a file behind when it fails. If that happens every minute, they fill the disk.
    report: PathBuf,
}

impl Writer {
    /// Goes on after a commit, or begins a history.
    pub fn open(repo: &Path, last: Option<(String, Hash)>) -> Result<Writer> {
        // Only our own name for the end of trunk is ever forced.
        let mut child = spawn(local(repo).args(["fast-import", "--quiet", "--done", "--force", "--date-format=raw"]).stdin(Stdio::piped()))?;
        let out = BufWriter::with_capacity(1 << 18, child.0.stdin.take().expect("it is piped"));
        let report = repo.join(format!("fast_import_crash_{}", child.0.id()));
        Ok(Writer { report, child, out, blobs: HashMap::new(), marks: 0, last })
    }

    /// Adds a commit. With `merge` it brings those commits in.
    pub fn add(&mut self, source: &dyn Source, change: &Change, merge: Option<&Origin>) -> Result<()> {
        let (from, before) = match self.last.take() {
            Some((commit, tree)) => (format!("from {commit}\n"), tree),
            None => (String::new(), *EMPTY_TREE),
        };
        // Where nothing but names and placeholders stands in the open, Git keeps what it had: a file that others fill
        // in, or none.
        let is_empty = |file: FileRef| Ok::<_, Error>(in_the_open(&source.blob(file.hash)?).is_none());
        let mut deltas = vec![];
        for d in diff_trees(source, before, change.tree)? {
            let is_sealed = d.after.is_some_and(|file| file.kind == Kind::Sealed);
            if !is_sealed || !d.after.map_or(Ok(true), is_empty)? || !d.before.map_or(Ok(true), is_empty)? {
                deltas.push(d);
            }
        }
        for file in deltas.iter().filter_map(|d| d.after) {
            if self.blobs.contains_key(&file.hash) {
                continue;
            }
            let mut data = source.blob(file.hash)?;
            if file.kind == Kind::Sealed {
                // Whoever has the repository gets what stands in the open, and no file if that is nothing.
                let Some(open) = in_the_open(&data) else { continue };
                data = open.into();
            }
            self.marks += 1;
            self.blobs.insert(file.hash, self.marks);
            write!(self.out, "blob\nmark :{}\ndata {}\n", self.marks, data.len())?;
            self.out.write_all(&data)?;
            self.out.write_all(b"\n")?;
        }
        self.marks += 1;
        self.last = Some((format!(":{}", self.marks), change.tree));
        let (author, text) = (author(change), message(change));
        let seconds = change.at.div_euclid(1000).max(0);
        write!(self.out, "commit {TRUNK}\nmark :{}\nauthor {author} {seconds} +0000\ncommitter {author} {seconds} +0000\ndata {}\n{text}\n{from}", self.marks, text.len())?;
        if let Some(origin) = merge {
            writeln!(self.out, "merge {}", origin.commit)?;
        }
        let mark = |file: Option<FileRef>| file.and_then(|file| Some((file.kind, self.blobs.get(&file.hash)?)));
        // Deletions first: a file can make room for a directory with its name.
        for d in deltas.iter().filter(|d| mark(d.after).is_none()) {
            writeln!(self.out, "D {}", quote(d.path.as_bytes()))?;
        }
        for d in &deltas {
            if let Some((kind, mark)) = mark(d.after) {
                writeln!(self.out, "M {} :{mark} {}", mode(kind), quote(d.path.as_bytes()))?;
            }
        }
        for (path, object) in merge.iter().flat_map(|origin| &origin.unseen) {
            match object {
                Some((mode, object)) => writeln!(self.out, "M {mode} {object} {path}")?,
                None => writeln!(self.out, "D {path}")?,
            }
        }
        self.out.write_all(b"\n")?;
        Ok(())
    }

    /// Makes it all permanent and gives the last commit. At least one must have been added.
    pub fn finish(mut self) -> Result<String> {
        let sent = write!(self.out, "get-mark :{}\ndone\n", self.marks).and_then(|()| self.out.flush());
        let Writer { mut child, out, report, .. } = self;
        drop(out);
        let (mut answer, mut said) = (String::new(), vec![]);
        child.0.stdout.take().expect("it is piped").read_to_string(&mut answer)?;
        child.0.stderr.take().expect("it is piped").read_to_end(&mut said)?;
        if !child.0.wait()?.success() || sent.is_err() {
            _ = std::fs::remove_file(report);
            return Err(failure("write commits", &said));
        }
        Ok(answer.trim().into())
    }
}

fn mode(kind: Kind) -> &'static str {
    match kind {
        Kind::File | Kind::Sealed => "100644",
        Kind::Executable => "100755",
        Kind::Link => "120000",
    }
}

/// A path as `fast-import` reads it. Works for every name that Git allows.
pub fn quote(path: &[u8]) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    for c in path {
        match c {
            b'"' | b'\\' => out.extend(['\\', *c as char]),
            b' '..=b'~' => out.push(*c as char),
            _ => out.push_str(&format!("\\{c:03o}")),
        }
    }
    out.push('"');
    out
}

/// A person's own name if they lend it. Otherwise agents have no address, and `.invalid` belongs to
/// nobody, so no stranger can ever be credited.
fn author(change: &Change) -> String {
    change.on_behalf_of.clone().unwrap_or_else(|| itself(change))
}

fn itself(change: &Change) -> String {
    let name: String = change.author.chars().filter(|c| !c.is_control() && !"<>".contains(*c)).collect();
    let name = if name.trim().is_empty() { "unknown" } else { name.trim() };
    let address: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c.to_ascii_lowercase() } else { '-' }).collect();
    let kind = if change.person { "people" } else { "agents" };
    format!("{name} <{address}@{kind}.knujia.invalid>")
}

/// The message of a commit. If this changes, all commits of all mirrors change.
fn message(change: &Change) -> String {
    let mut parts = vec![change.summary.trim().to_string(), change.why.trim().into()];
    if !change.ruled_out.trim().is_empty() {
        parts.push(format!("Ruled out: {}", change.ruled_out.trim()));
    }
    let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut trailers = vec![format!("Knujia-Change: {}", change.id)];
    trailers.extend(change.task.map(|task| format!("Knujia-Task: {task}")));
    if !change.model.trim().is_empty() {
        trailers.push(format!("Knujia-Model: {}", line(&change.model)));
    }
    trailers.extend(change.reviewers.iter().map(|name| format!("Reviewed-by: {}", line(name))));
    if change.on_behalf_of.as_ref().is_some_and(|name| name.split(" <").next() != Some(&change.author)) {
        trailers.push(format!("Co-authored-by: {}", itself(change)));
    }
    parts.push(trailers.join("\n"));
    parts.retain(|part| !part.is_empty());
    // Git ends a message at a zero byte.
    parts.join("\n\n").replace('\0', "") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_name_can_be_quoted() {
        assert_eq!(quote("a b/ä\"\\\n".as_bytes()), r#""a b/\303\244\"\\\012""#);
    }
}
