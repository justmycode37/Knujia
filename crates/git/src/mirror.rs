use crate::import::{Arrived, Contents, history, message};
use crate::objects::{self, MEMORY, RawCommit, Reader, Trees, Until, main_line};
use crate::past::{dir_of, take};
use crate::program::{FAR, bounded, check, check_within, lacks, local, make, no_room, run, run_far, run_with, run_within};
use crate::write::{TRUNK, Writer};
use crate::{Change, Commit, Incoming, Origin, without_password};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, Edits, FileRef, Kind, NewObjects, Source, diff_trees};
use knujia_core::reply::short;
use knujia_core::wire::Blobs;
use knujia_core::{Error, Hash, Result, err, fail, sealed};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// A question to a remote is answered in seconds, or never.
const ASKING: Duration = Duration::from_secs(60);
/// The first push of a large project takes a while.
const SENDING: Duration = Duration::from_secs(3600);
/// What others have sent is compared and tidied up in less.
const COMPARING_FOR_OTHERS: Duration = Duration::from_secs(600);
/// With more of them than this, Git gets slower.
const MANY_PACKS: usize = 50;
/// The megabytes that Git may take to find out what is in a pack.
const INDEXES: u32 = 1024;
/// A hub for others has two gigabytes for everything, so only one history is read there at a time. That takes one of
/// these, or two [`Reader`]s and half a gigabyte of our own. Beside it there are two clones with a quarter of a
/// gigabyte each.
static READS: Mutex<()> = Mutex::new(());

/// Trunk as a Git repository without a working directory. Its branch can be cloned, and pushed to.
///
/// [`Mirror::add`] is quick and works on this computer only. [`Mirror::exchange`] talks to the
/// remote, which can take as long as it wants: nothing else waits for it.
pub struct Mirror {
    dir: PathBuf,
    /// See [`crate::Past`].
    past: PathBuf,
    branch: String,
    remote: Option<String>,
    /// People from elsewhere send what it reads, and what one of them sends must not stop the others.
    is_for_others: bool,
    /// How many bytes may come from a remote at once: see [`Mirror::may_take`].
    room: AtomicU64,
    tip: Mutex<Tip>,
    talking: Mutex<()>,
    /// For what was sent and isn't read yet. Nobody has it while they wait for a network.
    sent: Mutex<()>,
    stop: Arc<AtomicBool>,
}

/// The newest change that the mirror has. Kept in a file next to the commits. If that is older than
/// they are, because of a crash, the same commits are made again.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Tip {
    change: ChangeId,
    tree: Hash,
    /// There is none as long as the project is empty.
    commit: Option<String>,
}

impl Default for Tip {
    fn default() -> Tip {
        Tip { change: ChangeId(0), tree: *EMPTY_TREE, commit: None }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something that a file has held in some commit.
#[derive(Debug)]
pub struct Old {
    /// What Git calls it.
    pub name: String,
    pub content: Hash,
    /// Another file that has or had the same.
    pub also: Option<String>,
}

/// Where a history is that a project begins with.
pub enum Came<'a> {
    /// In a repository on this computer.
    Folder(&'a Path),
    /// In the pack that [`Mirror::receive`] got, see [`crate::Packed`].
    Sent { head: &'a str, shallow: &'a [String] },
}

impl Mirror {
    /// Opens the mirror in `dir`, or makes an empty one. `remote` is an address or a path, and only
    /// ever what a person has set. Nothing goes there before [`Mirror::exchange`].
    ///
    /// Whoever takes trunk back to an older state, such as a backup, removes the directory first. It
    /// grows back, and what the remote had more comes in as news.
    pub fn open(dir: &Path, branch: &str, remote: Option<&str>) -> Result<Mirror> {
        Mirror::open_for(false, dir, branch, remote)
    }

    /// `is_for_others`: people from elsewhere send what is to be imported.
    pub fn open_for(is_for_others: bool, dir: &Path, branch: &str, remote: Option<&str>) -> Result<Mirror> {
        remote.map(check_address).transpose()?;
        if check(local(dir).args(["check-ref-format", "--branch", branch]), "read the name of the branch").ok().flatten().is_none() {
            // Without Git this fails too, and says so.
            run(local(dir).arg("version"), "start")?;
            fail!("bad_input", "\"{branch}\" can't be the name of a branch.");
        }
        let mirror = Mirror {
            dir: dir.into(),
            past: dir_of(dir),
            branch: format!("refs/heads/{branch}"),
            remote: remote.map(String::from),
            is_for_others,
            room: AtomicU64::new(u64::MAX),
            tip: Mutex::default(),
            talking: Mutex::default(),
            sent: Mutex::default(),
            stop: Arc::default(),
        };
        mirror.begin()?;
        if let Some(tip) = std::fs::read(mirror.tip_file()).ok().and_then(|text| serde_json::from_slice::<Tip>(&text).ok())
            && tip.commit.as_deref().is_none_or(|commit| mirror.has(commit))
        {
            *lock(&mirror.tip) = tip;
        }
        Ok(mirror)
    }

    /// Makes the repository if there is none, with what the project came with.
    fn begin(&self) -> Result<()> {
        if !self.dir.join("HEAD").exists() {
            make(&self.dir)?;
            if self.past.exists() {
                take(&self.past.join("objects"), &self.dir.join("objects"), true)?;
                // Says where a history ends that wasn't whole to begin with.
                match std::fs::copy(self.past.join("shallow"), self.dir.join("shallow")) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        run(local(&self.dir).args(["symbolic-ref", "HEAD", &self.branch]), "choose the branch").map(drop)
    }

    /// The newest change that it has, or `C0`. [`Mirror::add`] wants the ones after it.
    pub fn last(&self) -> ChangeId {
        lock(&self.tip).change
    }

    /// What it has the files of.
    pub fn tree(&self) -> Hash {
        lock(&self.tip).tree
    }

    /// Whoever names a remote can name one that never ends, so on a hub for others this is said before anything comes.
    pub fn may_take(&self, bytes: u64) {
        self.room.store(bytes, Ordering::Relaxed);
    }

    /// Stops whatever talks to a remote right now, for good.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Adds what landed: every change after [`Mirror::last`], in order. Any number at once.
    pub fn add(&self, changes: &[Change], source: &dyn Source) -> Result<()> {
        let mut held = lock(&self.tip);
        let mut tip = held.clone();
        let mut pending: Vec<&Change> = Vec::new();
        let mut seen_id = tip.change;
        for change in changes {
            if change.id > seen_id {
                pending.push(change);
                seen_id = change.id;
            }
        }
        let parents = self.origin_parents(&pending)?;

        let mut writer: Option<Writer> = None;
        // Once true, `writer`'s uncommitted tip has an ancestor that no remaining candidate `origin`
        // descends from, so subsequent `origin` changes can append straight to the open `fast-import`
        // stream without closing it or running `git merge-base`.
        let mut writer_isolated = false;

        for (idx, &change) in pending.iter().enumerate() {
            // A project begins with its first file, or with the history it came with.
            let begins = tip.commit.is_none() && writer.is_none();
            match &change.origin {
                Some(origin) => {
                    if origin.tree != change.tree || (writer.is_some() && writer_isolated) {
                        let w = match &mut writer {
                            Some(w) => w,
                            none => none.insert(Writer::open(&self.dir, tip.commit.take().map(|commit| (commit, tip.tree)))?),
                        };
                        w.add(source, change, Some(origin))?;
                    } else {
                        if let Some(w) = writer.take() {
                            tip.commit = Some(w.finish()?);
                            writer_isolated = false;
                        }
                        let parent = parents.get(origin.commit.as_str()).and_then(Option::as_deref);
                        // The commit that people made stands for itself, if it goes on from here and
                        // nothing was changed on its way in. Otherwise a new one joins the two lines.
                        let goes_on = match &tip.commit {
                            None => true,
                            Some(current) if parent == Some(current.as_str()) => true,
                            Some(current) => {
                                let remaining: Vec<&str> = pending[idx..]
                                    .iter()
                                    .filter_map(|c| c.origin.as_ref().filter(|o| o.tree == c.tree).map(|o| o.commit.as_str()))
                                    .collect();
                                if remaining.len() <= 1 {
                                    self.contains(Some(&origin.commit), current, &self.until())?
                                } else if !self.any_descends_from(current, &remaining)? {
                                    writer_isolated = true;
                                    false
                                } else {
                                    self.contains(Some(&origin.commit), current, &self.until())?
                                }
                            }
                        };
                        if goes_on {
                            tip.commit = Some(origin.commit.clone());
                        } else {
                            let mut joined = Writer::open(&self.dir, tip.commit.take().map(|commit| (commit, tip.tree)))?;
                            joined.add(source, change, Some(origin))?;
                            writer = Some(joined);
                        }
                    }
                }
                None if begins && change.tree == *EMPTY_TREE => {}
                None => {
                    let w = match &mut writer {
                        Some(w) => w,
                        none => none.insert(Writer::open(&self.dir, tip.commit.take().map(|commit| (commit, tip.tree)))?),
                    };
                    w.add(source, change, None)?;
                }
            }
            (tip.change, tip.tree) = (change.id, change.tree);
        }
        if let Some(writer) = writer {
            tip.commit = Some(writer.finish()?);
        } else if let Some(commit) = &tip.commit {
            run(local(&self.dir).args(["update-ref", TRUNK, commit]), "keep a commit")?;
        }
        let file = self.tip_file();
        let new = file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(&tip)?)?;
        std::fs::rename(new, file)?;
        let before = std::mem::replace(&mut *held, tip).commit;
        // Whatever people pushed here stays until it is on trunk. If something goes wrong with that,
        // it is no fault of what landed, and `exchange` will say so.
        _ = self.publish(held.commit.as_deref(), before.as_deref());
        Ok(())
    }

    /// Batch-reads the first parent of every `origin` commit in `changes`. Fetches once from `remote`
    /// if the mirror was rebuilt and is missing any of them.
    fn origin_parents<'a>(&self, changes: &[&'a Change]) -> Result<HashMap<&'a str, Option<String>>> {
        let mut oids: Vec<&'a str> = Vec::new();
        let mut seen: HashSet<&'a str> = HashSet::new();
        for c in changes {
            if let Some(origin) = &c.origin
                && seen.insert(origin.commit.as_str())
            {
                oids.push(origin.commit.as_str());
            }
        }
        if oids.is_empty() {
            return Ok(HashMap::new());
        }
        let read = || Reader::open(&self.dir, None)?.parents(&oids);
        let list = match read() {
            Err(error) if error.is("git_history_missing") && self.remote.is_some() => {
                // The mirror was lost. The remote has what this project came with.
                let remote = self.remote.as_ref().expect("checked is_some");
                self.fetch(&self.dir, remote, &self.branch, "refs/knujia/remote")?;
                read()?
            }
            res => res?,
        };
        Ok(oids.into_iter().zip(list).collect())
    }

    /// Whether `commit` is equal to or an ancestor of any commit in `targets`.
    fn any_descends_from(&self, commit: &str, targets: &[&str]) -> Result<bool> {
        if targets.contains(&commit) {
            return Ok(true);
        }
        let mut input = String::with_capacity((targets.len() + 1) * 42);
        input.push('^');
        input.push_str(commit);
        input.push('\n');
        let mut seen = HashSet::with_capacity(targets.len());
        for &target in targets {
            if seen.insert(target) {
                input.push_str(target);
                input.push('\n');
            }
        }
        let out = run_with(bounded(&self.dir, FAR).args(["rev-list", "--ancestry-path", "--max-count=1", "--stdin"]), input.as_bytes(), "compare commits")?;
        Ok(!out.is_empty())
    }

    /// Brings the branch and the remote up to date. Gives the commit that people have pushed, here
    /// or there, if trunk doesn't have it yet: see [`Mirror::incoming`]. Nothing is overwritten.
    ///
    /// If this fails, try again later. The error is one for people.
    pub fn exchange(&self) -> Result<Option<String>> {
        let _talking = lock(&self.talking);
        let tip = lock(&self.tip).commit.clone();
        let news = self.publish(tip.as_deref(), None)?;
        if news.is_some() {
            return Ok(news);
        }
        if let Some(remote) = &self.remote {
            let theirs = self.ask(remote, &self.branch)?;
            if theirs == tip {
                return Ok(None);
            }
            if let Some(theirs) = theirs {
                if !self.has(&theirs) {
                    self.fetch(&self.dir, remote, &self.branch, "refs/knujia/remote")?;
                }
                if !self.contains(tip.as_deref(), &theirs, &self.until())? {
                    return Ok(Some(theirs));
                }
            }
            if let Some(tip) = &tip {
                let to = format!("{tip}:{}", self.branch);
                self.far(&self.dir, &["push", "--porcelain", "--no-signed", "--no-follow-tags", "--recurse-submodules=no", "--", remote, &to], "push", SENDING)?;
            }
        }
        self.tidy()?;
        Ok(None)
    }

    /// Every landing leaves a small pack behind. This joins small ones into larger ones, so a large
    /// history isn't written again and again.
    fn tidy(&self) -> Result<()> {
        let packs = std::fs::read_dir(self.dir.join("objects/pack"))?.filter(|f| f.as_ref().is_ok_and(|f| f.path().extension().is_some_and(|e| e == "pack")));
        if packs.count() > MANY_PACKS {
            run_within(local(&self.dir).args(["repack", "--geometric=2", "-d", "--quiet"]), "tidy up", self.until().left(), &self.stop)?;
        }
        Ok(())
    }

    /// Gets what these pull requests are about from another repository, and gives the newest commit of each. Nothing
    /// refers to them here afterwards: they are only there to be read with [`Mirror::incoming`].
    pub fn pulls(&self, from: &str, numbers: &[u32]) -> Result<Vec<(u32, String)>> {
        check_address(from)?;
        if numbers.is_empty() {
            return Ok(vec![]);
        }
        let _talking = lock(&self.talking);
        let mut seen = HashSet::with_capacity(numbers.len());
        let unique: Vec<u32> = numbers.iter().copied().filter(|n| seen.insert(*n)).collect();
        let get = |batch: &[u32]| {
            let refs: Vec<String> = batch.iter().map(|n| format!("+refs/pull/{n}/head:refs/knujia/pull/{n}")).collect();
            let args = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--", from];
            self.far(&self.dir, &args.into_iter().chain(refs.iter().map(String::as_str)).collect::<Vec<_>>(), "fetch", SENDING)
        };
        // If only one of them is gone, Git gets none; ask once which exist and fetch those in one batch.
        match get(&unique) {
            Err(error) if error.message.contains("find remote ref") => {
                let wanted: Vec<String> = unique.iter().map(|n| format!("refs/pull/{n}/head")).collect();
                let ls_args: Vec<&str> = ["ls-remote", "--", from].into_iter().chain(wanted.iter().map(String::as_str)).collect();
                if let Ok(out) = self.far(&self.dir, &ls_args, "reach the other repository", ASKING) {
                    let present: HashSet<u32> = String::from_utf8_lossy(&out)
                        .lines()
                        .filter_map(|line| {
                            let (_, r) = line.split_once('\t')?;
                            r.strip_prefix("refs/pull/")?.strip_suffix("/head")?.parse().ok()
                        })
                        .collect();
                    let existing: Vec<u32> = unique.iter().copied().filter(|n| present.contains(n)).collect();
                    if !existing.is_empty()
                        && let Err(error) = get(&existing)
                        && error.message.contains("find remote ref")
                    {
                        existing.iter().for_each(|n| _ = get(&[*n]));
                    }
                }
            }
            done => _ = done?,
        }
        let listed = run(local(&self.dir).args(["for-each-ref", "--format=%(refname) %(objectname)", "refs/knujia/pull/"]), "read a name")?;
        let mut refs: HashMap<u32, String> = HashMap::new();
        for line in String::from_utf8_lossy(&listed).lines() {
            if let Some((refname, oid)) = line.split_once(' ')
                && let Some(n) = refname.strip_prefix("refs/knujia/pull/").and_then(|s| s.parse().ok())
            {
                refs.insert(n, oid.to_string());
            }
        }
        let mut found = Vec::with_capacity(refs.len().min(numbers.len()));
        let mut deletes = String::new();
        use std::fmt::Write as _;
        for &n in numbers {
            if let Some(oid) = refs.remove(&n) {
                found.push((n, oid));
                _ = writeln!(deletes, "delete refs/knujia/pull/{n}");
            }
        }
        if !deletes.is_empty() {
            run_with(local(&self.dir).args(["update-ref", "--stdin"]), deletes.as_bytes(), "forget a name")?;
        }
        Ok(found)
    }

    /// What people have pushed, as work to land: all commits up to this one that trunk doesn't have.
    pub fn incoming(&self, commit: &str, source: &dyn Source) -> Result<Incoming> {
        let tip = lock(&self.tip).clone();
        let until = self.until();
        let mut contents = Contents::open(&self.dir, &until, self.is_for_others)?;
        let mut trees = Trees::open(&self.dir, &until)?;
        let mut objects = NewObjects::default();
        let mut draft = Draft::new(source);
        // All of it is in memory at once. A small pack can become large.
        let mut left = self.room.load(Ordering::Relaxed);
        // Everything is told as a difference to trunk, so what Knujia can't hold is on both sides.
        let mut step = |from: Option<&str>, tree: Hash, to: &str| {
            let tree_of = |commit: &str| format!("{commit}^{{tree}}");
            let changes = trees.compare(from.map(tree_of).as_deref(), Some(&tree_of(to)))?;
            contents.fetch(&changes, &mut |found| {
                left = left.checked_sub(found.data.len() as u64).ok_or_else(no_room)?;
                objects.blobs.insert(found.hash, found.data);
                Ok(())
            })?;
            let mut step = contents.apply(&mut draft, tree, &changes, true)?;
            step.tree = give_back(&mut draft, &objects.blobs, tree, step.tree)?;
            Ok::<_, Error>(step)
        };
        let (base, after) = match &tip.commit {
            Some(ours) => {
                let Some(shared) = self.compare(&["merge-base", ours, commit], &until)? else {
                    return Err(err!("other_history", "What is on {} there has nothing to do with this project.", self.branch_name())
                        .next("Choose an empty repository, or a branch that doesn't exist yet."));
                };
                let shared = String::from_utf8_lossy(&shared).trim().to_string();
                let base = if shared == *ours { tip.tree } else { step(Some(ours), tip.tree, &shared)?.tree };
                (base, step(Some(&shared), base, commit)?)
            }
            None => (*EMPTY_TREE, step(None, *EMPTY_TREE, commit)?),
        };
        objects.trees = draft.new.trees;
        objects.blobs.extend(draft.new.blobs);
        let line = main_line(&self.dir, commit, tip.commit.as_deref(), 100, &until)?;
        let names: Vec<&str> = if line.is_empty() { vec![commit] } else { line.iter().map(|(name, _)| name.as_str()).collect() };
        let commits = contents.reader.commits(&names)?;
        let newest = commits.last().ok_or_else(|| objects::missing(commit))?;
        let (summary, why) = tell(&commits);
        let origin = Origin { commit: commit.into(), tree: after.tree, unseen: after.unseen };
        Ok(Incoming { base, commit: Commit { author: newest.author.clone(), at: newest.at, zone: newest.zone, address: newest.address.clone(), summary, why, tree: after.tree, origin }, objects })
    }

    /// Brings in the history of another repository, given its address or path: every commit on the
    /// main line up to its `HEAD`, oldest first. `keep` stores the objects it is given, so that
    /// `store` has them, and makes a change of each commit. Those changes then go to
    /// [`Mirror::add`], and get the commits they came from.
    ///
    /// Contents that only the past has stay in Git: `store` gets their names, for [`crate::Past::content`].
    /// If this fails, nothing may refer to it, and [`Mirror::forget`] clears up.
    pub fn import<S: Source>(&self, from: Came, limit: Duration, store: &mut S, keep: impl FnMut(&mut S, NewObjects, Option<Commit>) -> Result<()>) -> Result<Arrived> {
        let _talking = lock(&self.talking);
        let _reads = self.is_for_others.then(|| lock(&READS));
        let until = Until::new(limit, &self.stop);
        // Somebody may have been here before and been interrupted.
        let empty = || {
            remove(&self.past)?;
            make(&self.past)
        };
        let head = match from {
            Came::Folder(dir) => {
                let from = dir.to_str().filter(|_| dir.is_absolute()).ok_or_else(|| err!("bad_input", "This can't be the path of a repository."))?;
                let Some(head) = self.ask(from, "HEAD")? else { return Ok(Arrived::default()) };
                empty()?;
                // Only what its commits have. What lies there beside them, such as a commit that was made better, has to
                // do with nobody, and nobody would find it here.
                self.fetch(&self.past, from, "HEAD", "refs/knujia/import").map_err(|error| lacks(dir, error))?;
                head
            }
            Came::Sent { head, shallow } => {
                if !shallow.iter().map(String::as_str).chain([head]).all(is_name) {
                    fail!("bad_input", "These aren't the names of commits.");
                }
                empty()?;
                if !shallow.is_empty() {
                    std::fs::write(self.past.join("shallow"), shallow.join("\n") + "\n")?;
                }
                let pack = self.past.join(format!("objects/pack/pack-{head}.pack"));
                let sent = lock(&self.sent);
                std::fs::rename(self.sent().join(head), &pack).map_err(|_| err!("bad_input", "The history isn't here yet."))?;
                drop(sent);
                // Git checks each object, and finds out what it is called.
                let mut index = bounded(&self.past, INDEXES);
                run_within(index.args(["index-pack", "--threads=1"]).arg(&pack).envs([MEMORY]), "read the history", until.left(), &self.stop)?;
                File::create(pack.with_extension("keep"))?;
                head.into()
            }
        };
        let arrived = history(&self.past, &head, &until, self.is_for_others, store, keep)?;
        // There may be something in it from a try that failed later on.
        let mut tip = lock(&self.tip);
        remove(&self.dir)?;
        *tip = Tip::default();
        self.begin()?;
        Ok(arrived)
    }

    /// Deletes what the project came with.
    pub fn forget(&self) -> Result<()> {
        remove(&self.past)
    }

    /// What these files have held in any commit, if `is_wanted`: also on a branch that was merged or given up, which never
    /// became a change. Nobody waits for it, as a long history takes a minute.
    pub fn past_of(&self, paths: &BTreeSet<String>, is_wanted: &dyn Fn(&[u8]) -> bool) -> Result<Vec<Old>> {
        let mut found: BTreeMap<String, Old> = BTreeMap::new();
        for dir in [&self.past, &self.dir].into_iter().filter(|dir| dir.join("HEAD").exists()) {
            let all = run(local(dir).args(["cat-file", "--batch-all-objects", "--batch-check=%(objecttype) %(objectname)"]), "read the names of all commits")?;
            let commits: String = String::from_utf8_lossy(&all).lines().filter_map(|line| line.strip_prefix("commit ")).flat_map(|name| [name, "\n"]).collect();
            // Which files have these contents, in any commit.
            let look = |which: &[String]| {
                let mut git = local(dir);
                git.args(["--literal-pathspecs", "diff-tree", "--stdin", "-r", "-m", "--root", "--raw", "--no-abbrev", "--no-renames", "--no-commit-id", "-z"]).args(which);
                let out = run_with(&mut git, commits.as_bytes(), "read what a file has held")?;
                let out = String::from_utf8_lossy(&out).into_owned();
                let mut parts = out.split('\0');
                let mut all = vec![];
                while let Some(part) = parts.next() {
                    // `:100644 100644 <before> <after> M`, and then the path.
                    let Some(about) = part.strip_prefix(':') else { continue };
                    let (words, path) = (about.split(' ').collect::<Vec<_>>(), parts.next().unwrap_or_default());
                    for (mode, name) in [0, 1].into_iter().filter_map(|i| Some((*words.get(i)?, *words.get(i + 2)?))) {
                        if mode.starts_with("10") || mode == "120000" {
                            all.push((name.to_string(), path.to_string()));
                        }
                    }
                }
                Ok::<_, Error>(all)
            };
            let own = look(&["--".to_string()].into_iter().chain(paths.iter().cloned()).collect::<Vec<_>>())?;
            let own: BTreeSet<String> = own.into_iter().filter(|(name, path)| paths.contains(path) && !found.contains_key(name)).map(|(name, _)| name).collect();
            let mut new: BTreeMap<String, Old> = BTreeMap::new();
            Reader::open(dir, None)?.each(&own.iter().map(String::as_str).collect::<Vec<_>>(), |name, data| {
                if let Some(data) = data.filter(|data| is_wanted(data)) {
                    new.insert(name.into(), Old { name: name.into(), content: Hash::of(&data), also: None });
                }
                Ok(())
            })?;
            for some in new.keys().cloned().collect::<Vec<_>>().chunks(1000) {
                for (name, path) in look(&some.iter().map(|name| format!("--find-object={name}")).collect::<Vec<_>>())? {
                    if let Some(old) = new.get_mut(&name).filter(|_| !paths.contains(&path)) {
                        old.also.get_or_insert(path);
                    }
                }
            }
            found.extend(new);
        }
        Ok(found.into_values().collect())
    }

    /// Takes contents out of all commits, by the names that Git has for them. The commits stay as they are, and Git goes on with them as with a history that
    /// it has only a part of. So what others have still fits, and nothing has to be pushed over anything.
    pub fn without(&self, names: &HashSet<String>) -> Result<()> {
        let (_talking, _tip) = (lock(&self.talking), lock(&self.tip));
        for dir in [&self.past, &self.dir].into_iter().filter(|dir| dir.join("HEAD").exists()) {
            // First, so that whatever somebody pushes meanwhile isn't in here.
            let objects = dir.join("objects");
            let old: Vec<PathBuf> = std::fs::read_dir(&objects)?
                .map(|entry| Ok(entry?.path()))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .filter(|dir| dir.file_name().is_some_and(|name| name == "pack" || name.len() == 2))
                .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
                .map(|entry| entry.path())
                .collect();
            let all = run(local(dir).args(["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]), "read the names of all files")?;
            let all = String::from_utf8_lossy(&all);
            let stay: Vec<&str> = all.lines().filter(|name| !names.contains(*name)).collect();
            if stay.len() == all.lines().count() {
                continue;
            }
            let new = run_with(local(dir).args(["pack-objects", "--quiet"]).arg(objects.join("pack/pack")), (stay.join("\n") + "\n").as_bytes(), "pack what stays")?;
            // If this ended in the middle the last time, the same pack is there already, and the only one that has all.
            let new: HashSet<String> = String::from_utf8_lossy(&new).lines().map(|name| format!("pack-{name}")).collect();
            if new.is_empty() {
                fail!("git_failed", "Git hasn't said how it packed what stays, so nothing was taken out.");
            }
            old.iter().filter(|file| !file.file_stem().is_some_and(|name| new.contains(&*name.to_string_lossy()))).try_for_each(std::fs::remove_file)?;
        }
        Ok(())
    }

    /// Writes down a piece of the pack that a history comes in, which begins at this byte. The same piece
    /// can come again, if nobody has heard that it arrived. Two computers may be at it, so each `head` has a pack.
    pub fn receive(&self, head: &str, at: u64, piece: &[u8]) -> Result<()> {
        if !is_name(head) {
            fail!("bad_input", "This isn't the name of a commit.");
        }
        let _sent = lock(&self.sent);
        let pack = self.sent().join(head);
        if std::fs::metadata(&pack).map_or(0, |file| file.len()) < at {
            fail!("bad_input", "What comes before this piece isn't here.");
        }
        std::fs::create_dir_all(self.sent())?;
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(pack)?;
        file.set_len(at)?;
        Ok(file.write_all_at(piece, at)?)
    }

    /// Deletes what was sent and never became a project.
    pub fn forget_sent(&self) {
        let _sent = lock(&self.sent);
        let is_old = |file: std::fs::Metadata| file.modified().is_ok_and(|at| at.elapsed().is_ok_and(|age| age > SENDING));
        for pack in std::fs::read_dir(self.sent()).into_iter().flatten().flatten().filter(|pack| pack.metadata().is_ok_and(is_old)) {
            _ = std::fs::remove_file(pack.path());
        }
        // Only if nothing is in it any more.
        _ = std::fs::remove_dir(self.sent());
    }

    /// Where packs are until they have been read.
    fn sent(&self) -> PathBuf {
        self.past.with_extension("sent")
    }

    /// Moves the branch to a commit of trunk, unless somebody has pushed something to it that this
    /// commit doesn't contain. Then it gives that. `before` is known to be an earlier commit of trunk.
    fn publish(&self, commit: Option<&str>, before: Option<&str>) -> Result<Option<String>> {
        let there = check(local(&self.dir).args(["rev-parse", "--quiet", "--verify", &self.branch]), "read the branch")?;
        let there = there.map(|out| String::from_utf8_lossy(&out).trim().to_string());
        if let Some(there) = &there
            && before != Some(there)
            && !self.contains(commit, there, &self.until())?
        {
            return Ok(Some(there.clone()));
        }
        if let Some(commit) = commit.filter(|commit| there.as_deref() != Some(commit)) {
            // Only if it is still where we saw it: somebody may be pushing this moment.
            let nothing = "0".repeat(commit.len());
            run(local(&self.dir).args(["update-ref", &self.branch, commit, there.as_ref().unwrap_or(&nothing)]), "move the branch")?;
        }
        Ok(None)
    }

    /// Whether one commit comes after another, or is the same.
    fn contains(&self, commit: Option<&str>, earlier: &str, until: &Until) -> Result<bool> {
        let Some(commit) = commit else { return Ok(false) };
        Ok(commit == earlier || self.compare(&["merge-base", "--is-ancestor", earlier, commit], until)?.is_some())
    }

    /// Goes through as many commits as somebody elsewhere has made.
    fn compare(&self, args: &[&str], until: &Until) -> Result<Option<Vec<u8>>> {
        check_within(bounded(&self.dir, FAR).args(args), "compare two commits", until.left(), &self.stop)
    }

    /// So long something may take from now on that depends on what others have made.
    fn until(&self) -> Until {
        Until::new(if self.is_for_others { COMPARING_FOR_OTHERS } else { SENDING }, &self.stop)
    }

    fn has(&self, commit: &str) -> bool {
        run(local(&self.dir).args(["cat-file", "-e", &format!("{commit}^{{commit}}")]), "look for a commit").is_ok()
    }

    /// The commit that a name stands for in another repository.
    fn ask(&self, remote: &str, name: &str) -> Result<Option<String>> {
        let out = self.far(&self.dir, &["ls-remote", "--", remote, name], "reach the other repository", ASKING)?;
        Ok(String::from_utf8_lossy(&out).lines().find_map(|line| line.split_once('\t').filter(|(_, n)| *n == name).map(|(commit, _)| commit.into())))
    }

    fn fetch(&self, repo: &Path, remote: &str, name: &str, to: &str) -> Result<()> {
        let args = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--update-shallow", "--", remote, &format!("+{name}:{to}")];
        let done = self.far(repo, &args, "fetch", SENDING);
        if done.is_err() {
            // Git leaves what it had begun.
            for file in std::fs::read_dir(repo.join("objects/pack")).into_iter().flatten().flatten().filter(|file| file.file_name().to_string_lossy().starts_with("tmp_")) {
                _ = std::fs::remove_file(file.path());
            }
        }
        done.map(drop)
    }

    fn far(&self, repo: &Path, args: &[&str], what: &str, limit: Duration) -> Result<Vec<u8>> {
        run_far(repo, args, what, limit, self.room.load(Ordering::Relaxed), &self.stop)
    }

    fn branch_name(&self) -> &str {
        self.branch.trim_start_matches("refs/heads/")
    }

    fn tip_file(&self) -> PathBuf {
        self.dir.join("knujia.json")
    }
}

fn remove(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Whether this is the whole name of a commit.
fn is_name(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Git has only what stands in the open of a sealed file, so what somebody changes there is changed in that. The
/// rest of it stays, and so does all of it if it can't be told what they mean.
fn give_back(draft: &mut Draft, new: &Blobs, before: Hash, after: Hash) -> Result<Hash> {
    let mut edits = Edits::new();
    for d in diff_trees(draft, before, after)? {
        let Some(was) = d.before.filter(|file| file.kind == Kind::Sealed) else { continue };
        let was = draft.blob(was.hash)?;
        let theirs = d.after.map(|file| new.get(&file.hash).cloned().map_or_else(|| draft.blob(file.hash), Ok)).transpose()?.unwrap_or_default();
        let text = sealed::merge(&sealed::in_the_open(&was).unwrap_or_default(), &theirs, &was).unwrap_or_else(|| was.to_vec());
        edits.insert(d.path, Some(FileRef { kind: Kind::Sealed, hash: draft.put_blob(text) }));
    }
    Ok(draft.apply(after, &edits)?.tree)
}

/// Addresses come from people, and Git would take one that begins with a dash for an option.
fn check_address(address: &str) -> Result<()> {
    if address.trim().is_empty() || address.starts_with('-') || address.contains(char::is_control) {
        fail!("bad_address", "\"{}\" is not the address of a Git repository.", short(&without_password(address), 200));
    }
    Ok(())
}

/// What several commits that were pushed together are about.
fn tell(commits: &[RawCommit]) -> (String, String) {
    let merges_only = |text: &str| text.starts_with("Merge branch ") || text.starts_with("Merge remote-tracking branch ");
    let mut all: Vec<_> = commits.iter().map(|c| message(&c.message)).collect();
    if !all.iter().all(|(summary, _)| merges_only(summary)) {
        all.retain(|(summary, _)| !merges_only(summary));
    }
    match all.as_slice() {
        [one] => one.clone(),
        many => {
            let newest = many.last().map(|(summary, _)| summary.as_str()).unwrap_or_default();
            let why = many.iter().map(|(summary, why)| format!("{summary}\n{why}").trim_end().to_string()).collect::<Vec<_>>().join("\n\n");
            let more = many.len() - 1;
            (format!("{newest}, and {more} more commit{}", if more == 1 { "" } else { "s" }), short(&why, 4000))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knujia_core::objects::MemoryStore;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    fn git_out(dir: &Path, args: &[&str], input: &[u8]) -> String {
        let mut child = Command::new("git")
            .args(["-c", "gc.auto=0", "-c", "core.ignoreCase=false"])
            .arg("--git-dir")
            .arg(dir)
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
    }

    fn make_pr_remote(dir: &Path, pr_numbers: &[u32]) -> HashMap<u32, String> {
        git_out(dir, &["init", "-q", "--bare", "-b", "main"], b"");
        let mut stream = String::from(
            "commit refs/heads/main\nmark :1\ncommitter Ann <a@example.org> 1700000000 +0000\ndata 4\nBase\nM 100644 inline base.txt\ndata 5\nbase\n\n\n",
        );
        for (idx, &n) in pr_numbers.iter().enumerate() {
            let msg = format!("PR {n}");
            let body = format!("content for pr {n}\n");
            stream.push_str(&format!(
                "commit refs/pull/{n}/head\ncommitter Ann <a@example.org> {} +0000\ndata {}\n{msg}\nfrom :1\nM 100644 inline pr_{n}.txt\ndata {}\n{body}\n\n",
                1_700_000_001 + idx,
                msg.len(),
                body.len(),
            ));
        }
        stream.push_str("done\n");
        git_out(dir, &["fast-import", "--quiet", "--done"], stream.as_bytes());
        pr_numbers.iter().map(|&n| (n, git_out(dir, &["rev-parse", &format!("refs/pull/{n}/head")], b""))).collect()
    }

    #[test]
    fn pulls_preserves_exact_order_and_deletes_local_refs() {
        let dir = TempDir::new().unwrap();
        let remote = dir.path().join("remote.git");
        let expected = make_pr_remote(&remote, &[1, 2, 5, 7, 10]);
        let mirror_dir = dir.path().join("mirror.git");
        let mirror = Mirror::open(&mirror_dir, "main", None).unwrap();
        let from = remote.to_str().unwrap();

        let order = [7, 2, 10, 1, 5];
        let got = mirror.pulls(from, &order).unwrap();
        let want: Vec<(u32, String)> = order.iter().map(|&n| (n, expected[&n].clone())).collect();
        assert_eq!(got, want);
        assert_eq!(git_out(&mirror_dir, &["for-each-ref", "refs/knujia/pull"], b""), "");

        // Objects were fetched and can be read via `incoming` even after refs are deleted.
        let inc = mirror.incoming(&got[0].1, &MemoryStore::default()).unwrap();
        assert_eq!(inc.commit.summary, "PR 7, and 1 more commit");
    }

    #[test]
    fn pulls_handles_missing_refs_duplicates_empty_and_preserves_unrelated_refs() {
        let dir = TempDir::new().unwrap();
        let remote = dir.path().join("remote.git");
        let expected = make_pr_remote(&remote, &[1, 2, 3]);
        let mirror_dir = dir.path().join("mirror.git");
        let mirror = Mirror::open(&mirror_dir, "main", None).unwrap();
        let from = remote.to_str().unwrap();

        // Seed an unrelated ref under `refs/knujia/pull/` to verify only requested refs are removed.
        let main_oid = git_out(&remote, &["rev-parse", "refs/heads/main"], b"");
        git_out(&mirror_dir, &["fetch", "-q", from, "+refs/heads/main:refs/knujia/pull/888"], b"");

        // Mixed existing + missing + duplicate PR numbers (triggers fallback path).
        let mixed = mirror.pulls(from, &[99, 3, 101, 1, 3, 55, 2]).unwrap();
        assert_eq!(mixed, vec![(3, expected[&3].clone()), (1, expected[&1].clone()), (2, expected[&2].clone())]);
        assert_eq!(git_out(&mirror_dir, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/knujia/pull"], b""), format!("refs/knujia/pull/888 {main_oid}"));

        // Duplicate PR numbers when all requested PRs exist.
        let dups = mirror.pulls(from, &[2, 1, 2]).unwrap();
        assert_eq!(dups, vec![(2, expected[&2].clone()), (1, expected[&1].clone())]);
        assert_eq!(git_out(&mirror_dir, &["for-each-ref", "--format=%(refname)", "refs/knujia/pull"], b""), "refs/knujia/pull/888");

        // All non-existent PR numbers.
        assert_eq!(mirror.pulls(from, &[500, 501, 502]).unwrap(), vec![]);
        assert_eq!(git_out(&mirror_dir, &["for-each-ref", "--format=%(refname)", "refs/knujia/pull"], b""), "refs/knujia/pull/888");

        // Empty numbers list.
        assert_eq!(mirror.pulls(from, &[]).unwrap(), vec![]);
        assert_eq!(git_out(&mirror_dir, &["for-each-ref", "--format=%(refname)", "refs/knujia/pull"], b""), "refs/knujia/pull/888");

        // Invalid address is still rejected even when `numbers` is empty.
        assert!(mirror.pulls("-bad", &[]).unwrap_err().is("bad_address"));
        assert!(mirror.pulls("", &[]).unwrap_err().is("bad_address"));
    }
}
