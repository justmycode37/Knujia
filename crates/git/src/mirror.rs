use crate::import::{Contents, history, message};
use crate::objects::{self, RawCommit, Reader, diff, main_line};
use crate::program::{check, local, run, run_far};
use crate::public;
use crate::past::{dir_of, objects_of, take};
use crate::write::{TRUNK, Writer};
use crate::{Change, Commit, Incoming, Origin, without_password};
use knujia_core::ids::ChangeId;
use knujia_core::objects::{Draft, EMPTY_TREE, NewObjects, Source};
use knujia_core::reply::short;
use knujia_core::{Hash, Result, err, fail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// A question to a remote is answered in seconds, or never.
const ASKING: Duration = Duration::from_secs(60);
/// The first push of a large project takes a while.
const SENDING: Duration = Duration::from_secs(3600);
/// The same where others say what the remote is: they share the places for it.
const SENDING_FOR_OTHERS: Duration = Duration::from_secs(600);
/// With more of them than this, Git gets slower.
const MANY_PACKS: usize = 50;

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
    /// Whoever names an address may have nothing to do with this computer: see [`crate::public`].
    is_for_others: bool,
    tip: Mutex<Tip>,
    talking: Mutex<()>,
    stop: AtomicBool,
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// `is_for_others`: people from elsewhere say what the remote is, and what to import.
    pub fn open_for(is_for_others: bool, dir: &Path, branch: &str, remote: Option<&str>) -> Result<Mirror> {
        remote.map(check_address).transpose()?;
        if check(local(dir).args(["check-ref-format", "--branch", branch]), "read the name of the branch").ok().flatten().is_none() {
            // Without Git this fails too, and says so.
            run(local(dir).arg("version"), "start")?;
            fail!("bad_input", "\"{branch}\" can't be the name of a branch.");
        }
        let past = dir_of(dir);
        if !dir.join("HEAD").exists() {
            make(dir)?;
            if past.exists() {
                begin_with(&past, dir)?;
            }
        }
        let mirror = Mirror {
            dir: dir.into(),
            past,
            branch: format!("refs/heads/{branch}"),
            remote: remote.map(String::from),
            is_for_others,
            tip: Mutex::new(Tip { change: ChangeId(0), tree: *EMPTY_TREE, commit: None }),
            talking: Mutex::new(()),
            stop: AtomicBool::new(false),
        };
        run(local(dir).args(["symbolic-ref", "HEAD", &mirror.branch]), "choose the branch")?;
        if let Some(tip) = std::fs::read(mirror.tip_file()).ok().and_then(|text| serde_json::from_slice::<Tip>(&text).ok())
            && tip.commit.as_deref().is_none_or(|commit| mirror.has(commit))
        {
            *lock(&mirror.tip) = tip;
        }
        Ok(mirror)
    }

    /// The newest change that it has, or `C0`. [`Mirror::add`] wants the ones after it.
    pub fn last(&self) -> ChangeId {
        lock(&self.tip).change
    }

    /// Stops whatever talks to a remote right now, for good.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Adds what landed: every change after [`Mirror::last`], in order. Any number at once.
    pub fn add(&self, changes: &[Change], source: &dyn Source) -> Result<()> {
        let mut held = lock(&self.tip);
        let mut tip = held.clone();
        let mut writer: Option<Writer> = None;
        let mut reader: Option<Reader> = None;
        for change in changes {
            if change.id <= tip.change {
                continue;
            }
            // A project begins with its first file, or with the history it came with.
            let begins = tip.commit.is_none() && writer.is_none();
            match &change.origin {
                Some(origin) => {
                    if let Some(writer) = writer.take() {
                        tip.commit = Some(writer.finish()?);
                    }
                    let reader = match &mut reader {
                        Some(reader) => reader,
                        none => {
                            if let Some(remote) = self.remote.as_ref().filter(|_| !self.has(&origin.commit)) {
                                // The mirror was lost. The remote has what this project came with.
                                self.fetch(&self.dir, remote, &self.branch, "refs/knujia/remote")?;
                            }
                            none.insert(Reader::open(&self.dir)?)
                        }
                    };
                    let parents = reader.commits(&[&origin.commit])?.remove(0).parents;
                    // The commit that people made stands for itself, if it goes on from here and
                    // nothing was changed on its way in. Otherwise a new one joins the two lines.
                    let goes_on = match &tip.commit {
                        None => true,
                        Some(tip) => parents.first() == Some(tip) || self.contains(Some(&origin.commit), tip)?,
                    };
                    if goes_on && origin.tree == change.tree {
                        tip.commit = Some(origin.commit.clone());
                    } else {
                        let mut joined = Writer::open(&self.dir, tip.commit.take().map(|commit| (commit, tip.tree)))?;
                        joined.add(source, change, Some(origin))?;
                        writer = Some(joined);
                    }
                }
                None if begins && change.tree == *EMPTY_TREE => {}
                None => {
                    let writer = match &mut writer {
                        Some(writer) => writer,
                        none => none.insert(Writer::open(&self.dir, tip.commit.take().map(|commit| (commit, tip.tree)))?),
                    };
                    writer.add(source, change, None)?;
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
                if !self.contains(tip.as_deref(), &theirs)? {
                    return Ok(Some(theirs));
                }
            }
            if let Some(tip) = &tip {
                let to = format!("{tip}:{}", self.branch);
                self.far(&self.dir, remote, &["push", "--porcelain", "--no-signed", "--no-follow-tags", "--recurse-submodules=no", "--", remote, &to], "push", SENDING)?;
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
            run(local(&self.dir).args(["repack", "--geometric=2", "-d", "--quiet"]), "tidy up")?;
        }
        Ok(())
    }

    /// What people have pushed, as work to land: all commits up to this one that trunk doesn't have.
    pub fn incoming(&self, commit: &str, source: &dyn Source) -> Result<Incoming> {
        let tip = lock(&self.tip).clone();
        let mut contents = Contents::open(&self.dir)?;
        let mut objects = NewObjects::default();
        let mut draft = Draft::new(source);
        // Everything is told as a difference to trunk, so what Knujia can't hold is on both sides.
        let mut step = |from: &str, tree: Hash, to: &str| {
            let changes = diff(&self.dir, from, to)?;
            contents.fetch(&changes, &mut |found| {
                objects.blobs.insert(found.hash, found.data);
                Ok(())
            })?;
            contents.apply(&mut draft, tree, &changes)
        };
        let (base, after) = match &tip.commit {
            Some(ours) => {
                let Some(shared) = check(local(&self.dir).args(["merge-base", ours, commit]), "compare two branches")? else {
                    return Err(err!("other_history", "What is on {} there has nothing to do with this project.", self.branch_name())
                        .next("Choose an empty repository, or a branch that doesn't exist yet."));
                };
                let shared = String::from_utf8_lossy(&shared).trim().to_string();
                let base = if shared == *ours { tip.tree } else { step(ours, tip.tree, &shared)?.tree };
                (base, step(&shared, base, commit)?)
            }
            None => {
                let nothing = run(local(&self.dir).args(["hash-object", "-t", "tree", "-w", "--stdin"]), "compare with nothing")?;
                (*EMPTY_TREE, step(String::from_utf8_lossy(&nothing).trim(), *EMPTY_TREE, commit)?)
            }
        };
        objects.trees = draft.new.trees;
        let without = tip.commit.map(|ours| format!("^{ours}"));
        let line = main_line(&self.dir, &[&["--max-count=100", commit], without.as_deref().as_slice()].concat())?;
        let commits = contents.reader.commits(&line.iter().map(String::as_str).collect::<Vec<_>>())?;
        let newest = commits.last().ok_or_else(|| objects::missing(commit))?;
        let (summary, why) = tell(&commits);
        let origin = Origin { commit: commit.into(), tree: after.tree, unseen: after.unseen };
        Ok(Incoming { base, commit: Commit { author: newest.author.clone(), at: newest.at, summary, why, tree: after.tree, origin }, objects })
    }

    /// Brings in the history of another repository, given its address or path: every commit on the
    /// main line up to its `HEAD`, oldest first. `keep` stores the objects it is given, so that
    /// `store` has them, and makes a change of each commit. Those changes then go to
    /// [`Mirror::add`], and get the commits they came from.
    ///
    /// Contents that only the past has stay in Git: `store` gets their names, for [`crate::Past::content`].
    /// If this fails, nothing may refer to it, and [`Mirror::forget`] clears up.
    pub fn import<S: Source>(&self, from: &str, store: &mut S, keep: impl FnMut(&mut S, NewObjects, Option<Commit>) -> Result<()>) -> Result<()> {
        let _talking = lock(&self.talking);
        check_address(from)?;
        let Some(head) = self.ask(from, "HEAD")? else { return Ok(()) };
        // Somebody may have been here before and been interrupted.
        self.forget()?;
        make(&self.past)?;
        if let Some(objects) = objects_of(Path::new(from)) {
            take(&objects, &self.past.join("objects"), !cfg!(target_os = "macos"))?;
        }
        self.fetch(&self.past, from, "HEAD", "refs/knujia/import")?;
        history(&self.past, &head, store, keep)?;
        begin_with(&self.past, &self.dir)
    }

    /// Deletes what the project came with.
    pub fn forget(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.past) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Moves the branch to a commit of trunk, unless somebody has pushed something to it that this
    /// commit doesn't contain. Then it gives that. `before` is known to be an earlier commit of trunk.
    fn publish(&self, commit: Option<&str>, before: Option<&str>) -> Result<Option<String>> {
        let there = check(local(&self.dir).args(["rev-parse", "--quiet", "--verify", &self.branch]), "read the branch")?;
        let there = there.map(|out| String::from_utf8_lossy(&out).trim().to_string());
        if let Some(there) = &there
            && before != Some(there)
            && !self.contains(commit, there)?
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
    fn contains(&self, commit: Option<&str>, earlier: &str) -> Result<bool> {
        let Some(commit) = commit else { return Ok(false) };
        Ok(commit == earlier || check(local(&self.dir).args(["merge-base", "--is-ancestor", earlier, commit]), "compare two commits")?.is_some())
    }

    fn has(&self, commit: &str) -> bool {
        run(local(&self.dir).args(["cat-file", "-e", &format!("{commit}^{{commit}}")]), "look for a commit").is_ok()
    }

    /// The commit that a name stands for in another repository.
    fn ask(&self, remote: &str, name: &str) -> Result<Option<String>> {
        let out = self.far(&self.dir, remote, &["ls-remote", "--", remote, name], "reach the other repository", ASKING)?;
        Ok(String::from_utf8_lossy(&out).lines().find_map(|line| line.split_once('\t').filter(|(_, n)| *n == name).map(|(commit, _)| commit.into())))
    }

    fn fetch(&self, repo: &Path, remote: &str, name: &str, to: &str) -> Result<()> {
        let args = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--update-shallow", "--", remote, &format!("+{name}:{to}")];
        self.far(repo, remote, &args, "fetch", SENDING).map(drop)
    }

    fn far(&self, repo: &Path, remote: &str, args: &[&str], what: &str, limit: Duration) -> Result<Vec<u8>> {
        let only = self.is_for_others.then(|| public::settings(remote)).transpose()?;
        let limit = if self.is_for_others { limit.min(SENDING_FOR_OTHERS) } else { limit };
        run_far(repo, only.as_deref(), args, what, limit, &self.stop)
    }

    fn branch_name(&self) -> &str {
        self.branch.trim_start_matches("refs/heads/")
    }

    fn tip_file(&self) -> PathBuf {
        self.dir.join("knujia.json")
    }
}

/// Makes a repository without a working directory.
fn make(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    run(local(dir).args(["init", "--quiet", "--bare", "--template="]), "make a repository").map(drop)
}

/// Gives a new mirror what the project came with.
fn begin_with(past: &Path, dir: &Path) -> Result<()> {
    take(&past.join("objects"), &dir.join("objects"), true)?;
    // Says where a history ends that wasn't whole to begin with.
    match std::fs::copy(past.join("shallow"), dir.join("shallow")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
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
