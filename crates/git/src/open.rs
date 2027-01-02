//! What everybody may clone: a repository that has nothing in it but that, so nobody can ask it for more.
//! Each answer is a file. Whoever asks the same gets the same file, and nobody who reads slowly keeps a
//! program waiting.

use crate::objects::MEMORY;
use crate::program::{bounded, run, run_within};
use knujia_core::{Hash, Result, err, fail};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// An answer that isn't whole yet.
pub const PART: &str = "part";
/// The megabytes that Git may take for an answer.
const MOST: u32 = 256;
/// The name of a commit that nobody has.
const NOBODYS: &str = "0000000000000000000000000000000000000001";
/// Nobody who clones sends a longer line.
const LINE: usize = 1000;
/// Copies what is packed already instead of looking for something smaller, which would keep a processor busy
/// for minutes.
const QUICKLY: [&str; 5] = ["pack.threads=1", "pack.window=0", "core.packedGitLimit=256m", "uploadpack.allowAnySHA1InWant=true", "transfer.hideRefs=refs/knujia"];

/// What a Git wants to know that clones or fetches, without who asks, and in an order of our own: the same
/// question always looks the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// It speaks the second version of the protocol.
    is_new: bool,
    what: What,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// What this server can do, and in the old version also what there is.
    Hello,
    /// What there is.
    Names(BTreeSet<String>),
    Commits(Commits),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Commits {
    /// What the other side can take.
    words: BTreeSet<String>,
    wants: BTreeSet<String>,
    haves: BTreeSet<String>,
    /// Where its own history ends.
    ends: BTreeSet<String>,
    depth: Option<u32>,
    is_done: bool,
    /// In the old version: it has said which commits it has, and waits for what we make of that.
    goes_on: bool,
}

impl Ask {
    /// What a clone begins with.
    pub fn hello(is_new: bool) -> Ask {
        Ask { is_new, what: What::Hello }
    }

    /// Reads what somebody has sent. An error is one for the person in front of that Git.
    pub fn read(is_new: bool, mut data: &[u8]) -> Result<Ask> {
        let damaged = || err!("bad_input", "This isn't what Git says when it clones.");
        let (mut commits, mut names, mut is_names, mut has_end) = (Commits::default(), BTreeSet::new(), false, false);
        while !data.is_empty() {
            let size = data.get(..4).and_then(|size| usize::from_str_radix(std::str::from_utf8(size).ok()?, 16).ok()).ok_or_else(damaged)?;
            let line = match size {
                // The new version has one question at a time.
                0 if is_new => break,
                0..=3 => {
                    commits.goes_on = has_end;
                    has_end = true;
                    data = &data[4..];
                    continue;
                }
                _ => data.get(4..size).filter(|line| line.len() <= LINE).and_then(|line| std::str::from_utf8(line).ok()).ok_or_else(damaged)?,
            };
            data = &data[size..];
            let line = line.trim_end_matches('\n');
            let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
            let commit = || rest.get(..40).filter(|name| name.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))).map(String::from).ok_or_else(damaged);
            match first {
                "want" => {
                    commits.wants.insert(commit()?);
                    let words = rest[40..].split_ascii_whitespace();
                    commits.words.extend(words.filter(|word| OLD_WORDS.contains(word)).map(String::from));
                }
                "have" => _ = commits.haves.insert(commit()?),
                "shallow" => _ = commits.ends.insert(commit()?),
                "deepen" => commits.depth = Some(rest.parse().ok().filter(|depth| (1..=i32::MAX as u32).contains(depth)).ok_or_else(damaged)?),
                "done" => commits.is_done = true,
                "command=ls-refs" => is_names = true,
                "peel" | "symrefs" | "unborn" if line == first => _ = names.insert(line.into()),
                _ if NEW_WORDS.contains(&line) => _ = commits.words.insert(line.into()),
                // Who asks, and which names it would be content with: it may get all.
                "command=fetch" | "ref-prefix" => {}
                _ if line.starts_with("agent=") || line.starts_with("session-id=") || line.starts_with("object-format=sha1") => {}
                _ => fail!("bad_input", "This hub can't do that for a clone. It knows whole ones, and --depth."),
            }
        }
        Ok(Ask { is_new, what: if is_names { What::Names(names) } else { What::Commits(commits) } })
    }

    /// The question as Git wants to hear it.
    fn text(&self) -> String {
        let (end, gap) = ("0000", "0001");
        let line = |text: &str| format!("{:04x}{text}\n", text.len() + 5);
        let each = |start: &str, names: &BTreeSet<String>| names.iter().map(|name| line(&format!("{start}{name}"))).collect::<String>();
        match &self.what {
            What::Hello => String::new(),
            What::Names(names) => [&line("command=ls-refs"), gap, &each("", names), end].concat(),
            What::Commits(ask) => {
                let depth = ask.depth.map(|depth| line(&format!("deepen {depth}"))).unwrap_or_default();
                let (ends, haves) = (each("shallow ", &ask.ends), each("have ", &ask.haves));
                let done = if ask.is_done { "0009done\n" } else { "" };
                if self.is_new {
                    return [&line("command=fetch"), gap, &each("", &ask.words), &each("want ", &ask.wants), &ends, &depth, &haves, done, end].concat();
                }
                let words = ask.words.iter().map(|word| format!(" {word}")).collect::<String>();
                let wants = ask.wants.iter().enumerate().map(|(n, want)| line(&format!("want {want}{}", if n == 0 { &words } else { "" }))).collect::<String>();
                [&*wants, &ends, &depth, end, &haves, if ask.is_done { done } else if ask.goes_on { end } else { "" }].concat()
            }
        }
    }

    fn name(&self) -> String {
        Hash::of(format!("{} {}", if self.is_new { 2 } else { 0 }, self.text()).as_bytes()).to_string()
    }
}

/// What stands before the first answer in the old version, so that nobody takes a page for it.
const HELLO: &[u8] = b"001e# service=git-upload-pack\n0000";
/// What a Git can say that it can take, in the old version and in the new one. What else it says, we never
/// offered.
const OLD_WORDS: [&str; 10] = ["multi_ack", "multi_ack_detailed", "no-done", "thin-pack", "side-band", "side-band-64k", "ofs-delta", "no-progress", "include-tag", "deepen-relative"];
const NEW_WORDS: [&str; 6] = ["thin-pack", "no-progress", "include-tag", "ofs-delta", "deepen-relative", "wait-for-done"];

/// An error as Git shows it to its person.
pub fn refusal(text: &str) -> String {
    format!("{:04x}ERR {text}\n", text.len() + 9)
}

/// A repository that everybody may have all of, and its answers. A new state of it has a directory of its own for them.
pub struct Open {
    repo: PathBuf,
    pub answers: PathBuf,
    /// Its commits, each with how many there are after it. It is one line.
    commits: HashMap<u128, usize>,
}

impl Open {
    pub fn new(repo: &Path, answers: PathBuf) -> Result<Open> {
        let all = run(bounded(repo, MOST).args(["rev-list", "--all"]), "list the commits")?;
        let commits = String::from_utf8_lossy(&all).lines().filter_map(number).zip(0..).collect();
        Ok(Open { repo: repo.into(), answers, commits })
    }

    /// The answer, if somebody has asked the same before. No program runs for that, nor for a question without an answer.
    pub fn known(&self, ask: &Ask) -> Result<Option<File>> {
        Ok(File::open(self.answers.join(self.plainly(ask)?.name())).ok())
    }

    /// Works it out and keeps it. One at a time: whoever calls makes sure of that, and that nothing else happens to the
    /// repository meanwhile.
    pub fn answer(&self, ask: &Ask, limit: Duration, stop: &AtomicBool) -> Result<File> {
        if let Some(known) = self.known(ask)? {
            return Ok(known);
        }
        let ask = &self.plainly(ask)?;
        std::fs::create_dir_all(&self.answers)?;
        let (to, part) = (self.answers.join(ask.name()), self.answers.join(PART));
        let mut out = File::create(&part)?;
        let mut git = bounded(&self.repo, MOST);
        QUICKLY.iter().for_each(|setting| _ = git.args(["-c", setting]));
        git.args(["upload-pack", "--strict", "--stateless-rpc"]);
        if ask.what == What::Hello {
            git.arg("--advertise-refs");
            if !ask.is_new {
                out.write_all(HELLO)?;
            }
        }
        if ask.is_new {
            git.env("GIT_PROTOCOL", "version=2");
        }
        git.arg(&self.repo).envs([MEMORY]).stdin(self.said(&ask.text())?).stdout(out);
        run_within(&mut git, "put together what a clone needs", limit, stop)?;
        std::fs::rename(part, &to)?;
        Ok(File::open(to)?)
    }

    /// The same question without what makes no difference, so that there are few: of all the commits that somebody has,
    /// the newest one that is ours has the others in it. And whoever asks for the last three gets the last four, for a
    /// Git takes what the answer says about where it ends.
    fn plainly(&self, ask: &Ask) -> Result<Ask> {
        let What::Commits(commits) = &ask.what else { return Ok(ask.clone()) };
        if commits.wants.is_empty() {
            fail!("bad_input", "This Git doesn't say what it wants.");
        }
        let after = |name: &String| self.commits.get(&number(name)?);
        if let Some(want) = commits.wants.iter().find(|want| after(want).is_none()) {
            fail!("bad_input", "There is no commit {want} here.");
        }
        let ends = commits.ends.iter().filter(|name| after(name).is_some()).cloned().collect();
        // Whoever only has commits of their own wants to hear that none of them is ours.
        let none = || commits.haves.first().map(|_| NOBODYS.to_string());
        let newest = commits.haves.iter().filter_map(|name| Some((after(name)?, name))).min();
        let haves = newest.map(|(_, name)| name.clone()).or_else(none).into_iter().collect();
        // With exactly as many as there are, the first one would count as cut off.
        let all = self.commits.len() as u32;
        let depth = commits.depth.map(|depth| Some(depth.next_power_of_two()).filter(|depth| *depth < all).unwrap_or((all + 1).next_power_of_two()));
        Ok(Ask { is_new: ask.is_new, what: What::Commits(Commits { haves, ends, depth, ..commits.clone() }) })
    }

    /// A text for a program to read. It has no name, so nobody has to remove it.
    fn said(&self, text: &str) -> Result<Stdio> {
        std::fs::create_dir_all(&self.answers)?;
        let path = self.answers.join("said");
        let mut file = File::options().read(true).write(true).create(true).truncate(true).open(&path)?;
        std::fs::remove_file(path)?;
        file.write_all(text.as_bytes())?;
        file.rewind()?;
        Ok(file.into())
    }
}

/// The name of a commit, as short as it can be without two having the same.
fn number(name: &str) -> Option<u128> {
    u128::from_str_radix(name.get(..32)?, 16).ok()
}
