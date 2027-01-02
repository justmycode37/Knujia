//! Reads what is in a Git repository: commits, files, and what differs between two commits.

use crate::program::{Running, bounded, failure, spawn};
use knujia_core::objects::{Kind, MAX_FILE};
use knujia_core::time::{Millis, now};
use knujia_core::{Error, Result, err, fail};
use std::cmp::Ordering as Cmp;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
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
    // Dropped before `_child` so stdin and stdout close before the child is ended and reaped.
    ask: BufWriter<ChildStdin>,
    answer: BufReader<ChildStdout>,
    _child: Running,
    until: Option<Until>,
    line: String,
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
pub const AT_ONCE: usize = 200;
/// Cap command bytes per batch well below macOS's 16 KiB pipe buffer so writes never block on long names.
const MAX_ASK_BYTES: usize = 12 << 10;

impl Reader {
    pub fn open(repo: &Path, until: Option<Until>) -> Result<Reader> {
        let mut child = spawn(bounded(repo, MOST).args(["cat-file", "--batch-command", "--buffer"]).envs([MEMORY]).stdin(Stdio::piped()).stderr(Stdio::null()))?;
        let (ask, answer) = (child.0.stdin.take().expect("it is piped"), child.0.stdout.take().expect("it is piped"));
        Ok(Reader {
            ask: BufWriter::with_capacity(16 << 10, ask),
            answer: BufReader::with_capacity(1 << 16, answer),
            _child: child,
            until,
            line: String::with_capacity(128),
        })
    }

    /// Calls `each` with the content of every object, in this order, or with `None` if it isn't there.
    /// Not at all for what is larger than any file may be here.
    pub fn each<'a>(&mut self, names: &[&'a str], each: impl FnMut(&'a str, Option<Vec<u8>>) -> Result<()>) -> Result<()> {
        self.up_to(LARGEST, names, each)
    }

    fn up_to<'a>(&mut self, most: u64, names: &[&'a str], mut each: impl FnMut(&'a str, Option<Vec<u8>>) -> Result<()>) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let mut fit: Vec<&'a str> = Vec::with_capacity(AT_ONCE);
        let mut pos = 0;
        while pos < names.len() {
            let start = pos;
            let mut bytes = "flush\n".len();
            while pos < names.len() && pos - start < AT_ONCE {
                // Size for the longer `contents <name>\n` line so both passes fit in one non-blocking write.
                let line_len = "contents ".len() + names[pos].len() + 1;
                if pos > start && bytes + line_len > MAX_ASK_BYTES {
                    break;
                }
                bytes += line_len;
                pos += 1;
            }
            let some = &names[start..pos];
            self.until.as_ref().map(Until::check).transpose()?;
            // A few bytes can stand for gigabytes, so it is asked first.
            fit.clear();
            self.ask("info", some)?;
            for &name in some {
                match self.head(name)? {
                    None => each(name, None)?,
                    Some(size) if size as u64 <= most => fit.push(name),
                    Some(_) => {}
                }
            }
            if fit.is_empty() {
                continue;
            }
            self.ask("contents", &fit)?;
            for &name in &fit {
                self.until.as_ref().map(Until::check).transpose()?;
                match self.head(name)? {
                    None => each(name, None)?,
                    Some(size) => {
                        let mut data = vec![0; size];
                        self.answer.read_exact(&mut data)?;
                        // Trailing line break after object contents.
                        let mut nl = [0u8; 1];
                        self.answer.read_exact(&mut nl)?;
                        each(name, Some(data))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn ask(&mut self, what: &str, names: &[&str]) -> Result<()> {
        for name in names {
            self.ask.write_all(what.as_bytes())?;
            self.ask.write_all(b" ")?;
            self.ask.write_all(name.as_bytes())?;
            self.ask.write_all(b"\n")?;
        }
        self.ask.write_all(b"flush\n")?;
        Ok(self.ask.flush()?)
    }

    /// How large the next one is, or `None` if it isn't there.
    fn head(&mut self, name: &str) -> Result<Option<usize>> {
        self.line.clear();
        self.answer.read_line(&mut self.line)?;
        let mut words = self.line.split_ascii_whitespace().skip(1);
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

    /// Returns the first parent of each commit in `names`, batched through `cat-file`.
    pub fn parents(&mut self, names: &[&str]) -> Result<Vec<Option<String>>> {
        let mut out = Vec::with_capacity(names.len());
        self.up_to(LARGEST_COMMIT, names, |name, data| {
            let data = data.ok_or_else(|| missing(name))?;
            out.push(parse_parent(&data));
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

fn parse_parent(data: &[u8]) -> Option<String> {
    for line in data.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if let Some(parent) = line.strip_prefix(b"parent ") {
            return Some(String::from_utf8_lossy(parent).into_owned());
        }
    }
    None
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
/// Each generation holds up to half the cache budget so frontier trees survive rollover.
const HALF_KEPT: usize = MOST_KEPT / 2;

pub fn too_large(what: &str) -> Error {
    err!("git_too_large", "This history is too large: {what}.").next("git clone --depth 1000 <its address> makes a repository with only the newest part of it.")
}

const TREE: &str = "040000";
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Compares commits. Git's own `diff-tree` collects everything before its first word, and nobody could stop
/// it before it has taken all of the memory.
pub struct Trees {
    reader: Reader,
    until: Until,
    /// Two-generation cache of validated raw Git tree bytes. Frontier trees in `cold` are promoted into
    /// `hot` on hit, so eviction never wipes active trees.
    hot: HashMap<String, Arc<[u8]>>,
    cold: HashMap<String, Arc<[u8]>>,
    hot_size: usize,
    cold_size: usize,
    empty: Arc<[u8]>,
    /// How many entries it has found to differ since it was opened, directories too.
    pub looked: usize,
}

impl Trees {
    pub fn open(repo: &Path, until: &Until) -> Result<Trees> {
        Ok(Trees {
            reader: Reader::open(repo, Some(until.clone()))?,
            until: until.clone(),
            hot: HashMap::new(),
            cold: HashMap::new(),
            hot_size: 0,
            cold_size: 0,
            empty: Arc::from(&[][..]),
            looked: 0,
        })
    }

    /// What differs between two trees. `None` is an empty one.
    pub fn compare(&mut self, before: Option<&str>, after: Option<&str>) -> Result<Vec<RawChange>> {
        let mut results = self.compare_many(&[(before, after)], usize::MAX)?;
        Ok(results.pop().unwrap_or_default())
    }

    /// Compares a wave of tree pairs level by level, deduplicating shared trees and filling `AT_ONCE`
    /// batches per `git cat-file` round trip. Stops with `git_too_large` once `looked` exceeds `max_looked`.
    pub fn compare_many(&mut self, pairs: &[(Option<&str>, Option<&str>)], max_looked: usize) -> Result<Vec<Vec<RawChange>>> {
        if pairs.is_empty() {
            return Ok(vec![]);
        }
        if self.hot_size >= HALF_KEPT {
            self.cold = std::mem::take(&mut self.hot);
            self.cold_size = std::mem::replace(&mut self.hot_size, 0);
        }
        let n = pairs.len();
        let mut out: Vec<Vec<RawChange>> = (0..n).map(|_| Vec::new()).collect();
        let mut taken: Vec<usize> = vec![0; n];
        let mut wave_taken = 0usize;
        let mut wave_looked = 0usize;
        let mut loaded_bytes = 0usize;
        let mut level: Vec<(usize, Vec<u8>, Option<String>, Option<String>)> = Vec::with_capacity(n);
        for (idx, &(before, after)) in pairs.iter().enumerate() {
            if before != after {
                level.push((idx, Vec::new(), before.map(String::from), after.map(String::from)));
            }
        }

        while !level.is_empty() {
            self.until.check()?;
            let mut next: Vec<(usize, Vec<u8>, Option<String>, Option<String>)> = Vec::new();
            let mut pos = 0;
            while pos < level.len() {
                self.until.check()?;
                let start = pos;
                let mut to_load: Vec<String> = Vec::new();
                let mut seen: HashSet<&str> = HashSet::new();
                // Pack enough pairs to fill one `AT_ONCE` batch of uncached tree reads.
                while pos < level.len() && pos - start < AT_ONCE * 4 {
                    let (_, _, ref before, ref after) = level[pos];
                    let mut missing_pair = [None; 2];
                    let mut need = 0usize;
                    for opt in [before.as_deref(), after.as_deref()].into_iter().flatten() {
                        if !self.is_hot_or_promote(opt) && !seen.contains(opt) && !missing_pair[..need].contains(&Some(opt)) {
                            missing_pair[need] = Some(opt);
                            need += 1;
                        }
                    }
                    if pos > start && to_load.len() + need > AT_ONCE {
                        break;
                    }
                    for opt in missing_pair.into_iter().take(need).flatten() {
                        seen.insert(opt);
                        to_load.push(opt.to_string());
                    }
                    pos += 1;
                }
                drop(seen);
                if !to_load.is_empty() {
                    loaded_bytes += self.load_oids(&to_load)?;
                }
                for &(idx, ref dir, ref before, ref after) in &level[start..pos] {
                    let old = self.tree(before.as_deref())?;
                    let new = self.tree(after.as_deref())?;
                    if Arc::ptr_eq(&old, &new) {
                        continue;
                    }
                    let mut old_rest = old.as_ref();
                    let mut new_rest = new.as_ref();
                    let mut old_cur = next_entry(&mut old_rest);
                    let mut new_cur = next_entry(&mut new_rest);
                    while old_cur.is_some() || new_cur.is_some() {
                        let (was, is) = match (old_cur, new_cur) {
                            (Some(a), Some(b)) => match git_entry_cmp(&a, &b) {
                                Cmp::Equal => {
                                    old_cur = next_entry(&mut old_rest);
                                    new_cur = next_entry(&mut new_rest);
                                    if a.mode == b.mode && a.oid == b.oid {
                                        continue;
                                    }
                                    (Some(a), Some(b))
                                }
                                Cmp::Less => {
                                    old_cur = next_entry(&mut old_rest);
                                    (Some(a), None)
                                }
                                Cmp::Greater => {
                                    new_cur = next_entry(&mut new_rest);
                                    (None, Some(b))
                                }
                            },
                            (Some(a), None) => {
                                old_cur = next_entry(&mut old_rest);
                                (Some(a), None)
                            }
                            (None, Some(b)) => {
                                new_cur = next_entry(&mut new_rest);
                                (None, Some(b))
                            }
                            (None, None) => break,
                        };
                        let name = was.or(is).expect("at least one side exists").name;
                        let is_dir = was.is_some_and(Entry::is_dir) || is.is_some_and(Entry::is_dir);
                        let cost = dir.len() + name.len() + 200;
                        taken[idx] += cost;
                        wave_taken += cost;
                        wave_looked += 1;
                        if self.looked + wave_looked > max_looked {
                            return Err(too_large("its commits change files millions of times"));
                        }
                        if n == 1 {
                            if taken[0] + loaded_bytes > MOST_COMPARED {
                                return Err(too_large("one of its commits changes about a million files"));
                            }
                        } else {
                            if taken[idx] > MOST_COMPARED {
                                return Err(too_large("one of its commits changes about a million files"));
                            }
                            if wave_taken > MOST_COMPARED {
                                // Wave accumulated too many changes at once; split so memory stays bounded.
                                let mid = n / 2;
                                let mut left = self.compare_many(&pairs[..mid], max_looked)?;
                                let right = self.compare_many(&pairs[mid..], max_looked)?;
                                left.extend(right);
                                return Ok(left);
                            }
                        }
                        if is_dir {
                            let mut sub = Vec::with_capacity(dir.len() + name.len() + 1);
                            sub.extend_from_slice(dir);
                            sub.extend_from_slice(name);
                            sub.push(b'/');
                            next.push((idx, sub, was.map(|e| hex_oid(e.oid)), is.map(|e| hex_oid(e.oid))));
                        } else {
                            let mut path = Vec::with_capacity(dir.len() + name.len());
                            path.extend_from_slice(dir);
                            path.extend_from_slice(name);
                            match is {
                                Some(b) => out[idx].push(RawChange { path, mode: Some(b.mode.to_string()), object: hex_oid(b.oid) }),
                                None => out[idx].push(RawChange { path, mode: None, object: String::new() }),
                            }
                        }
                    }
                }
            }
            level = next;
        }
        self.looked += wave_looked;
        Ok(out)
    }

    fn is_hot_or_promote(&mut self, name: &str) -> bool {
        if self.hot.contains_key(name) {
            return true;
        }
        if let Some((key, val)) = self.cold.remove_entry(name) {
            let cost = entry_bytes(&key, &val);
            self.cold_size = self.cold_size.saturating_sub(cost);
            self.hot_size += cost;
            self.hot.insert(key, val);
            return true;
        }
        false
    }

    fn load_oids(&mut self, names: &[String]) -> Result<usize> {
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut added = 0usize;
        let (hot, cold, hot_size, cold_size) = (&mut self.hot, &mut self.cold, &mut self.hot_size, &mut self.cold_size);
        self.reader.each(&refs, |name, data| {
            let data = data.ok_or_else(|| missing(name))?;
            let bytes = validate_tree(data)?;
            let cost = entry_bytes(name, &bytes);
            *hot_size += cost;
            added += cost;
            if *hot_size + *cold_size > MOST_KEPT + MOST_COMPARED {
                cold.clear();
                *cold_size = 0;
                if *hot_size > MOST_KEPT + MOST_COMPARED {
                    return Err(too_large("its directories take too much memory"));
                }
            }
            hot.insert(name.into(), bytes);
            Ok(())
        })?;
        Ok(added)
    }

    fn tree(&self, name: Option<&str>) -> Result<Arc<[u8]>> {
        let Some(name) = name else { return Ok(self.empty.clone()) };
        self.hot.get(name).or_else(|| self.cold.get(name)).cloned().ok_or_else(|| too_large("one of its directories has more than 64 MB"))
    }
}

fn entry_bytes(name: &str, data: &[u8]) -> usize {
    data.len() + name.len() + 128
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    mode: &'static str,
    name: &'a [u8],
    oid: &'a [u8; 20],
}

impl Entry<'_> {
    fn is_dir(self) -> bool {
        self.mode == TREE
    }
}

/// Old programs have written other octal modes; Git normalizes them to these five.
fn parse_mode(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        b"100644" => Some("100644"),
        b"40000" | b"040000" => Some(TREE),
        b"100755" => Some("100755"),
        b"120000" => Some("120000"),
        b"160000" => Some("160000"),
        _ => {
            if bytes.is_empty() {
                return None;
            }
            let mut mode = 0u32;
            for &b in bytes {
                if !(b'0'..=b'7').contains(&b) {
                    return None;
                }
                mode = mode.checked_mul(8)?.checked_add((b - b'0') as u32)?;
            }
            Some(match mode & 0o170000 {
                0o100000 if mode & 0o100 != 0 => "100755",
                0o100000 => "100644",
                0o120000 => "120000",
                0o040000 => TREE,
                _ => "160000",
            })
        }
    }
}

/// Reads one entry ("100644 a.txt\0<20-byte sha1>") from raw Git tree bytes without allocating.
fn next_entry<'a>(data: &mut &'a [u8]) -> Option<Entry<'a>> {
    if data.is_empty() {
        return None;
    }
    let space = data.iter().position(|&b| b == b' ')?;
    let mode = parse_mode(&data[..space])?;
    let after_space = &data[space + 1..];
    let nul = after_space.iter().position(|&b| b == 0)?;
    let name = &after_space[..nul];
    let rest = &after_space[nul + 1..];
    let (oid_slice, tail) = rest.split_at_checked(20)?;
    let oid: &'a [u8; 20] = oid_slice.try_into().ok()?;
    *data = tail;
    Some(Entry { mode, name, oid })
}

/// Git's tree sort order: directories compare as if followed by `'/'`. Tie-breaks on `is_dir`
/// so the order stays strictly total even on malformed names containing `'/'`.
fn git_entry_cmp(a: &Entry<'_>, b: &Entry<'_>) -> Cmp {
    let min = a.name.len().min(b.name.len());
    match a.name[..min].cmp(&b.name[..min]) {
        Cmp::Equal if a.name.len() == b.name.len() => a.is_dir().cmp(&b.is_dir()),
        Cmp::Equal => {
            let ia = a.name[min..].iter().copied().chain(a.is_dir().then_some(b'/'));
            let ib = b.name[min..].iter().copied().chain(b.is_dir().then_some(b'/'));
            ia.cmp(ib).then_with(|| a.is_dir().cmp(&b.is_dir()))
        }
        ord => ord,
    }
}

fn hex_oid(oid: &[u8; 20]) -> String {
    let mut buf = [0u8; 40];
    for (i, &b) in oid.iter().enumerate() {
        buf[i * 2] = HEX[(b >> 4) as usize];
        buf[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
    String::from_utf8(buf.to_vec()).expect("HEX table is pure ASCII")
}

/// Validates raw Git tree bytes once on load. Valid sorted trees (the normal case) are kept as-is
/// without per-entry allocations; hand-made unsorted trees are canonicalized once so two-pointer diff is exact.
fn validate_tree(data: Vec<u8>) -> Result<Arc<[u8]>> {
    let mut rest = data.as_slice();
    let mut prev: Option<Entry<'_>> = None;
    let mut sorted = true;
    while !rest.is_empty() {
        let Some(entry) = next_entry(&mut rest) else {
            fail!("git_failed", "Git has a directory that can't be read.");
        };
        if let Some(p) = &prev
            && (git_entry_cmp(p, &entry) != Cmp::Less || p.name == entry.name)
        {
            sorted = false;
        }
        prev = Some(entry);
    }
    if sorted {
        return Ok(Arc::from(data));
    }
    let mut by_name: BTreeMap<&[u8], (&'static str, &[u8; 20])> = BTreeMap::new();
    let mut rest = data.as_slice();
    while let Some(entry) = next_entry(&mut rest) {
        by_name.insert(entry.name, (entry.mode, entry.oid));
    }
    let mut entries: Vec<Entry<'_>> = by_name.into_iter().map(|(name, (mode, oid))| Entry { mode, name, oid }).collect();
    entries.sort_by(git_entry_cmp);
    let mut out = Vec::with_capacity(data.len());
    for e in entries {
        out.extend_from_slice(e.mode.as_bytes());
        out.push(b' ');
        out.extend_from_slice(e.name);
        out.push(0);
        out.extend_from_slice(e.oid);
    }
    Ok(Arc::from(out))
}

/// The commits on the main line up to `head` with their trees, oldest first, at most `most` commits.
/// What was merged into it counts as the one commit that merged it. Stops before any commit reachable
/// from `stop`, and honors `<repo>/shallow` automatically.
pub fn main_line(repo: &Path, head: &str, stop: Option<&str>, most: usize, until: &Until) -> Result<Vec<(String, String)>> {
    until.check()?;
    if most == 0 {
        return Ok(vec![]);
    }
    if head.starts_with('-') || stop.is_some_and(|s| s.starts_with('-')) {
        fail!("bad_input", "This isn't the name of a commit.");
    }
    let mut cmd = bounded(repo, MOST);
    let limit = format!("--max-count={most}");
    cmd.args(["rev-list", "--first-parent", &limit, "--format=%H %T", head]);
    if let Some(stop) = stop {
        cmd.args(["--not", stop]);
    }
    cmd.envs([MEMORY]);

    std::thread::scope(|scope| {
        let mut child = spawn(&mut cmd)?;
        let stdout = child.0.stdout.take().expect("it is piped");
        let mut stderr = child.0.stderr.take().expect("it is piped");
        // Drain stderr on a scoped thread so git cannot block on a full pipe; `child` lives inside
        // this scope, so any early `?` kills and reaps git before the thread joins.
        let err = scope.spawn(move || {
            let mut said = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut said);
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            said
        });

        let mut reader = BufReader::with_capacity(1 << 16, stdout);
        let mut raw = String::with_capacity(128);
        let mut line = Vec::new();
        loop {
            raw.clear();
            if reader.read_line(&mut raw)? == 0 {
                break;
            }
            if line.len().is_multiple_of(64) {
                until.check()?;
            }
            let text = raw.trim_end_matches(['\r', '\n']);
            if text.is_empty() || text.starts_with("commit ") {
                continue;
            }
            let Some((commit, tree)) = text.split_once(' ') else {
                fail!("git_failed", "Git could not read the history.");
            };
            if line.len() >= most {
                fail!("git_failed", "Git returned more commits than asked.");
            }
            line.push((commit.to_string(), tree.to_string()));
        }
        until.check()?;
        let status = child.0.wait()?;
        let said = err.join().unwrap_or_default();
        if !status.success() {
            let text = String::from_utf8_lossy(&said);
            if text.contains("bad object") || text.contains("unknown revision") || text.contains("missing") {
                return Err(missing(head));
            }
            return Err(failure("read the history", &said));
        }
        line.reverse();
        Ok(line)
    })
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

    #[test]
    fn random_raw_trees_diff_identically_to_reference_map() {
        let names: &[&[u8]] = &[b"a", b"a-1", b"a.txt", b"a0", b"b", b"foo", b"foo-bar", b"foo.rs", b"foo0", b"z", b"\xff"];
        let modes = [b"100644".as_slice(), b"100755", b"120000", b"40000", b"040000", b"160000", b"100664"];
        let encode = |entries: &[(usize, usize, u8)]| {
            let mut raw = Vec::new();
            for &(ni, mi, oid_byte) in entries {
                raw.extend_from_slice(modes[mi]);
                raw.push(b' ');
                raw.extend_from_slice(names[ni]);
                raw.push(0);
                raw.extend_from_slice(&[oid_byte; 20]);
            }
            raw
        };
        let to_map = |mut data: &[u8]| {
            let mut map: BTreeMap<Vec<u8>, (&'static str, String)> = BTreeMap::new();
            while let Some(e) = next_entry(&mut data) {
                map.insert(e.name.to_vec(), (e.mode, hex_oid(e.oid)));
            }
            map
        };

        for seed in 0..100u64 {
            let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut rand = |n: usize| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s as usize) % n
            };
            let mut gen_tree = || {
                let count = rand(names.len() + 4);
                let entries: Vec<_> = (0..count).map(|_| (rand(names.len()), rand(modes.len()), rand(4) as u8)).collect();
                encode(&entries)
            };
            let raw_a = gen_tree();
            let raw_b = gen_tree();
            let map_a = to_map(&raw_a);
            let map_b = to_map(&raw_b);
            let val_a = validate_tree(raw_a).unwrap();
            let val_b = validate_tree(raw_b).unwrap();

            // Two-pointer diff on validated raw trees.
            let mut got_files: BTreeMap<Vec<u8>, (Option<&'static str>, String)> = BTreeMap::new();
            let mut got_dirs: BTreeMap<Vec<u8>, (Option<String>, Option<String>)> = BTreeMap::new();
            let (mut ra, mut rb) = (val_a.as_ref(), val_b.as_ref());
            let (mut ca, mut cb) = (next_entry(&mut ra), next_entry(&mut rb));
            while ca.is_some() || cb.is_some() {
                let (was, is) = match (ca, cb) {
                    (Some(a), Some(b)) => match git_entry_cmp(&a, &b) {
                        Cmp::Equal => {
                            ca = next_entry(&mut ra);
                            cb = next_entry(&mut rb);
                            if a.mode == b.mode && a.oid == b.oid {
                                continue;
                            }
                            (Some(a), Some(b))
                        }
                        Cmp::Less => {
                            ca = next_entry(&mut ra);
                            (Some(a), None)
                        }
                        Cmp::Greater => {
                            cb = next_entry(&mut rb);
                            (None, Some(b))
                        }
                    },
                    (Some(a), None) => {
                        ca = next_entry(&mut ra);
                        (Some(a), None)
                    }
                    (None, Some(b)) => {
                        cb = next_entry(&mut rb);
                        (None, Some(b))
                    }
                    (None, None) => break,
                };
                let name = was.or(is).unwrap().name.to_vec();
                if was.is_some_and(Entry::is_dir) || is.is_some_and(Entry::is_dir) {
                    got_dirs.insert(name, (was.map(|e| hex_oid(e.oid)), is.map(|e| hex_oid(e.oid))));
                } else {
                    match is {
                        Some(b) => got_files.insert(name, (Some(b.mode), hex_oid(b.oid))),
                        None => got_files.insert(name, (None, String::new())),
                    };
                }
            }

            // Reference BTreeMap diff (exact original algorithm).
            let mut ref_files: BTreeMap<Vec<u8>, (Option<&'static str>, String)> = BTreeMap::new();
            let mut ref_dirs: BTreeMap<Vec<u8>, (Option<String>, Option<String>)> = BTreeMap::new();
            for name in map_a.keys().chain(map_b.keys().filter(|k| !map_a.contains_key(*k))) {
                let (was, is) = (map_a.get(name), map_b.get(name));
                if was == is {
                    continue;
                }
                let [was_dir, is_dir] = [was, is].map(|e| e.filter(|(m, _)| *m == TREE).map(|(_, o)| o.clone()));
                match (was.filter(|_| was_dir.is_none()), is.filter(|_| is_dir.is_none())) {
                    (_, Some((m, o))) => _ = ref_files.insert(name.clone(), (Some(*m), o.clone())),
                    (Some(_), None) => _ = ref_files.insert(name.clone(), (None, String::new())),
                    _ => {}
                }
                if was_dir.is_some() || is_dir.is_some() {
                    ref_dirs.insert(name.clone(), (was_dir, is_dir));
                }
            }
            assert_eq!(got_files, ref_files, "file diff mismatch on seed {seed}");
            assert_eq!(got_dirs, ref_dirs, "dir diff mismatch on seed {seed}");
        }
    }

    /// Reference unbuffered `git cat-file --batch-command` reader (no `--buffer`, one command at a time).
    fn reference_unbuffered_each(repo: &Path, names: &[&str]) -> Vec<(String, Option<Vec<u8>>)> {
        let mut child = std::process::Command::new("git")
            .args(["-c", "gc.auto=0", "--git-dir"])
            .arg(repo)
            .args(["cat-file", "--batch-command"])
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut out = Vec::new();
        let mut line = String::new();
        for &name in names {
            writeln!(stdin, "info {name}").unwrap();
            stdin.flush().unwrap();
            line.clear();
            stdout.read_line(&mut line).unwrap();
            let mut words = line.split_ascii_whitespace().skip(1);
            match (words.next(), words.next().and_then(|s| s.parse::<usize>().ok())) {
                (Some("missing"), _) => out.push((name.to_string(), None)),
                (Some(_), Some(size)) if size as u64 <= LARGEST => {
                    writeln!(stdin, "contents {name}").unwrap();
                    stdin.flush().unwrap();
                    line.clear();
                    stdout.read_line(&mut line).unwrap();
                    let mut data = vec![0u8; size];
                    stdout.read_exact(&mut data).unwrap();
                    let mut nl = [0u8; 1];
                    stdout.read_exact(&mut nl).unwrap();
                    out.push((name.to_string(), Some(data)));
                }
                (Some(_), Some(_)) => {}
                _ => panic!("unexpected line: {line:?}"),
            }
        }
        drop(stdin);
        drop(stdout);
        assert!(child.wait().unwrap().success());
        out
    }

    #[test]
    fn reader_matches_unbuffered_cat_file_across_counts_missing_and_large_blobs() {
        let dir = tempfile::TempDir::new().unwrap();
        let repo = dir.path().join("r.git");
        let run_git = |args: &[&str], input: &[u8]| {
            let mut child = std::process::Command::new("git")
                .args(["-c", "gc.auto=0", "--git-dir"])
                .arg(&repo)
                .args(args)
                .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run_git(&["init", "-q", "--bare", "-b", "main"], b"");

        // Build 500 distinct blobs (including empty, small, and multiple >100 KiB blobs) plus 1 oversized blob.
        let mut stream = Vec::new();
        writeln!(stream, "commit refs/heads/main\ncommitter Ann <a@example.org> 1700000000 +0000\ndata 4\nInit").unwrap();
        for i in 0..500usize {
            let body: Vec<u8> = if i == 0 {
                Vec::new()
            } else if i % 50 == 1 {
                // >100 KiB blob (~150 KiB) to stress stdout pipe buffering and deadlock freedom.
                (0..150_000usize).map(|j| ((i.wrapping_mul(31) + j.wrapping_mul(17)) & 0xff) as u8).collect()
            } else {
                format!("blob-{i:04}-payload-{}\n", "xyz".repeat(i % 20)).into_bytes()
            };
            write!(stream, "M 100644 inline f{i:04}.bin\ndata {}\n", body.len()).unwrap();
            stream.extend_from_slice(&body);
            stream.push(b'\n');
        }
        // Oversized blob (> LARGEST = 1 MiB in tests) should be skipped cleanly.
        let oversized = vec![b'Z'; (LARGEST as usize) + 64];
        write!(stream, "M 100644 inline oversized.bin\ndata {}\n", oversized.len()).unwrap();
        stream.extend_from_slice(&oversized);
        stream.extend_from_slice(b"\n\ndone\n");
        run_git(&["fast-import", "--quiet", "--done"], &stream);

        let ls = run_git(&["ls-tree", "-r", "main"], b"");
        let mut oids: Vec<String> = Vec::new();
        let mut oversized_oid = String::new();
        for line in ls.lines() {
            let (meta, path) = line.split_once('\t').unwrap();
            let oid = meta.split(' ').nth(2).unwrap().to_string();
            if path == "oversized.bin" {
                oversized_oid = oid;
            } else {
                oids.push(oid);
            }
        }
        assert_eq!(oids.len(), 500);
        assert!(!oversized_oid.is_empty());

        let missing_a = "1111111111111111111111111111111111111111";
        let missing_b = "2222222222222222222222222222222222222222";
        let mut reader = Reader::open(&repo, None).unwrap();

        for count in [0usize, 1, 50, 200, 500] {
            // Pure existing batch: exact order and byte-for-byte parity.
            let pure: Vec<&str> = oids[..count].iter().map(String::as_str).collect();
            let mut got_pure = Vec::new();
            reader
                .each(&pure, |name, data| {
                    got_pure.push((name.to_string(), data));
                    Ok(())
                })
                .unwrap();
            let want_pure = reference_unbuffered_each(&repo, &pure);
            assert_eq!(got_pure, want_pure, "pure mismatch for count={count}");

            // Mixed batch with missing and oversized objects: exact present order + exact missing set.
            if count >= 50 {
                let mut mixed = pure;
                mixed.insert(0, missing_a);
                mixed.insert(count / 2, oversized_oid.as_str());
                mixed.push(missing_b);
                let mut got = Vec::new();
                reader
                    .each(&mixed, |name, data| {
                        got.push((name.to_string(), data));
                        Ok(())
                    })
                    .unwrap();
                let want = reference_unbuffered_each(&repo, &mixed);
                let got_some: Vec<_> = got.iter().filter(|(_, d)| d.is_some()).collect();
                let want_some: Vec<_> = want.iter().filter(|(_, d)| d.is_some()).collect();
                assert_eq!(got_some, want_some, "present order mismatch for count={count}");
                let got_map: BTreeMap<_, _> = got.into_iter().collect();
                let want_map: BTreeMap<_, _> = want.into_iter().collect();
                assert_eq!(got_map, want_map, "mixed map mismatch for count={count}");
            }
        }

        // Also test a batch made solely of >100 KiB blobs to verify zero pipe deadlock on heavy output.
        let large_only: Vec<&str> = (0..220).map(|i| oids[(i % 10) * 50 + 1].as_str()).collect();
        let mut large_count = 0usize;
        reader
            .each(&large_only, |_, data| {
                assert_eq!(data.unwrap().len(), 150_000);
                large_count += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(large_count, large_only.len());
    }
}
