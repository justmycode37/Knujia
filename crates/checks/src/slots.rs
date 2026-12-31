use crate::{Stop, sandbox};
use knujia_core::objects::{EMPTY_TREE, Node, Source, Tree};
use knujia_core::time::now;
use knujia_core::{Hash, Result, fail};
use knujia_folder::{Folder, remove_all};
use parking_lot::{Condvar, Mutex};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The directories in which a project's commands run.
///
/// Installs and build caches make a check fast, but whoever leaves a `~/venv/bin/python3` that always
/// says "OK" decides over everybody's next check. So a command works in a copy of what the last one
/// has left that passed on trunk, and its own copy takes that one's place only when its snapshot has
/// become trunk.
///
/// What has landed may leave something there, too, and what nobody asks for any more stays. So after
/// [`Slots::renew_after`] one check begins with nothing. If it fails, the next one has everything again.
///
/// ```text
/// 1/          where commands work, made for each snapshot and gone after it. The same place each
///             time, because installs and builds know where they are
/// 1.kept/     what the last one on trunk has left there
/// 1.<tree>/   what the last one has left that passed there, for when its snapshot lands
/// trash/      what is being removed. That takes seconds, so nobody waits for it
/// ```
///
/// A copy shares its contents with the original. Where the disk can't do that, or a check has closed
/// something that it left, `1.kept/` itself moves to `1/`, and when the check fails there is nothing
/// left: correct comes before quick. Not even the downloads stay, because there are programs among them.
#[derive(Clone)]
pub struct Slots(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    count: usize,
    person: PathBuf,
    closed: Vec<PathBuf>,
    state: Mutex<State>,
    freed: Condvar,
    /// The disk can copy a directory without copying its contents.
    clones: AtomicBool,
    /// So many bytes always stay free on the disk.
    keep_free: AtomicU64,
    /// What is kept gets no older than so many milliseconds.
    renew: AtomicU64,
    /// How often something was thrown away, for a name in the trash.
    thrown: AtomicU64,
}

#[derive(Default)]
struct State {
    /// Those that keep something. The one used last is at the end: it is the warmest.
    idle: Vec<usize>,
    /// Those in use, with the number of the take.
    busy: BTreeMap<usize, u64>,
    takes: u64,
}

/// When a slot began with nothing. Commands can't write there.
const SINCE: &str = "state/since";

/// A directory of one's own that holds a snapshot. Goes back when dropped.
///
/// ```text
/// files/   the snapshot, where commands start
/// home/    their HOME, with download caches of its own
/// tmp/     their TMPDIR, emptied before every command
/// state/   what `folder` knows about files/. Commands can't write here.
/// ```
pub struct Slot {
    pub(crate) slots: Slots,
    number: usize,
    dir: PathBuf,
    /// The files at the top of the snapshot. When they are the same, so are the dependencies.
    pub(crate) top: String,
    /// A directory outside of the slot that the product keeps its data in.
    pub data: Option<PathBuf>,
    tree: Hash,
    /// The last command here has passed, so what it leaves is worth keeping if the snapshot lands.
    pub(crate) warm: AtomicBool,
    /// It was time to begin with nothing.
    pub(crate) is_fresh: bool,
}

impl Slots {
    /// `person` is the home of whoever runs the hub. Commands get the tools and download caches in
    /// it, and nothing else. `closed` is what else they must not read: the hub's data.
    ///
    /// Ends whatever a hub that was killed has left running in here.
    pub fn new(dir: &Path, count: usize, person: &Path, closed: &[&Path]) -> Result<Slots> {
        fs::create_dir_all(dir)?;
        // The sandbox compares real paths.
        let dir = dir.canonicalize()?;
        let clones = can_clone(&dir);
        let closed = closed.iter().filter_map(|path| path.canonicalize().ok()).collect();
        let (person, keep_free) = (person.canonicalize()?, AtomicU64::new(spare(&dir)));
        // Whatever an earlier hub had no time to remove has other names.
        let thrown = AtomicU64::new(now() as u64);
        let slots = Slots(Arc::new(Inner { dir, count: count.max(1), person, closed, state: Mutex::default(), freed: Condvar::new(), clones: AtomicBool::new(clones), keep_free, renew: AtomicU64::new(u64::MAX), thrown }));
        let mut idle = vec![];
        for entry in fs::read_dir(&slots.0.dir)?.flatten() {
            sandbox::sweep(&entry.path());
            let name = entry.file_name().into_string().unwrap_or_default();
            let (number, what) = name.split_once('.').map_or((&*name, None), |(number, what)| (number, Some(what)));
            match number.parse() {
                // Nobody knows who has worked in `1/`.
                Ok(number) if (1..=count).contains(&number) && what.is_some() => idle.push(number),
                _ if name == "trash" => {}
                _ => _ = slots.throw(&entry.path()),
            }
        }
        idle.sort_unstable();
        idle.dedup();
        slots.0.state.lock().idle = idle;
        Ok(slots)
    }

    /// How many bytes always have to stay free, if it isn't [`spare`].
    pub fn keep_free(&self, bytes: u64) {
        self.0.keep_free.store(bytes, Ordering::Relaxed);
    }

    /// How old what is kept may get. Without this, as old as it likes.
    pub fn renew_after(&self, time: Duration) {
        self.0.renew.store(time.as_millis() as u64, Ordering::Relaxed);
    }

    /// Whether it is time to find out if it works without what is kept. Asked again, it has just been, whatever
    /// came of it: where work waits for somebody's review, all would begin with nothing otherwise.
    fn is_too_old(&self, kept: &Path) -> bool {
        let since = kept.join(SINCE);
        let made: Option<u64> = fs::read_to_string(&since).ok().and_then(|at| at.parse().ok());
        let is_old = (now() as u64).saturating_sub(made.unwrap_or(0)) >= self.0.renew.load(Ordering::Relaxed);
        is_old && fs::write(since, now().to_string()).is_ok()
    }

    /// Whether slots are copies. For tests: what happens on a disk that can't make any.
    pub fn use_clones(&self, clones: bool) {
        self.0.clones.store(clones, Ordering::Relaxed);
    }

    /// Trunk has moved. What passed on a snapshot that is trunk by now takes the place of what was kept.
    pub fn settle(&self, was_trunk: impl Fn(Hash) -> bool) {
        let state = self.0.state.lock();
        self.keep(was_trunk);
        drop(state);
        self.empty();
    }

    /// Only with the lock.
    fn keep(&self, was_trunk: impl Fn(Hash) -> bool) {
        for (number, tree) in self.waiting() {
            if was_trunk(tree) {
                self.throw(&self.path(number, "kept"));
                _ = fs::rename(self.path(number, &tree.to_string()), self.path(number, "kept"));
            }
        }
    }

    /// `1.kept` and the like.
    fn path(&self, number: usize, what: &str) -> PathBuf {
        self.0.dir.join(format!("{number}.{what}"))
    }

    /// What has passed on snapshots that weren't trunk when anybody last looked.
    fn waiting(&self) -> Vec<(usize, Hash)> {
        let names = fs::read_dir(&self.0.dir).into_iter().flatten().filter_map(|entry| entry.ok()?.file_name().into_string().ok());
        names.filter_map(|name| name.split_once('.').and_then(|(number, tree)| Some((number.parse().ok()?, tree.parse().ok()?)))).collect()
    }

    /// Takes something out of the way at once, and says whether it is. [`Slots::empty`] removes it.
    fn throw(&self, path: &Path) -> bool {
        if fs::symlink_metadata(path).is_ok() {
            let trash = self.0.dir.join("trash");
            _ = fs::create_dir(&trash);
            if fs::rename(path, trash.join(self.0.thrown.fetch_add(1, Ordering::Relaxed).to_string())).is_err() {
                remove_all(path);
            }
        }
        fs::symlink_metadata(path).is_err()
    }

    fn empty(&self) {
        fs::read_dir(self.0.dir.join("trash")).into_iter().flatten().flatten().for_each(|entry| remove_all(&entry.path()));
    }

    /// Waits for a free slot and puts a snapshot in it. If there is hardly any room on the disk, that
    /// is the error `disk_full`. `was_trunk` says which snapshots have landed.
    pub fn take(&self, source: &dyn Source, tree: Hash, was_trunk: impl Fn(Hash) -> bool, stop: &Stop) -> Result<Slot> {
        let mut slot = self.wait(was_trunk, stop)?;
        match slot.fill(source, tree) {
            Ok(()) => Ok(slot),
            Err(error) if error.is("missing_object") => Err(error),
            Err(_) => {
                // Whatever is wrong with it, a new one is right.
                remove_all(&slot.dir);
                slot.fill(source, tree)?;
                Ok(slot)
            }
        }
    }

    /// How much room there is on the disk, and how much there should be.
    fn room(&self) -> (u64, u64) {
        (rustix::fs::statvfs(&self.0.dir).map_or(u64::MAX, |disk| disk.f_bavail.saturating_mul(disk.f_frsize)), self.0.keep_free.load(Ordering::Relaxed))
    }

    fn is_short(&self) -> bool {
        let (free, wanted) = self.room();
        free < wanted
    }

    /// So little that whatever runs has to end, before the hub can't write down what it knows any more.
    pub(crate) fn is_full(&self) -> bool {
        let (free, wanted) = self.room();
        free < wanted / 4
    }

    /// How many snapshots can be worked on at the same time.
    pub fn count(&self) -> usize {
        self.0.count
    }

    /// When the disk is nearly full, all goes that nobody works in. It is only there to save time.
    fn make_space(&self) {
        if self.is_short() {
            // With the lock, so that nobody takes any of it meanwhile.
            let mut state = self.0.state.lock();
            state.idle.clear();
            for entry in fs::read_dir(&self.0.dir).into_iter().flatten().flatten() {
                let name = entry.file_name().into_string().unwrap_or_default();
                let number = name.split('.').next().and_then(|number| number.parse().ok());
                // Next to them others keep what they need, such as the data of a preview that runs.
                if name == "trash" || number.is_some_and(|number| name.contains('.') || !state.busy.contains_key(&number)) {
                    remove_all(&entry.path());
                }
            }
        }
    }

    fn wait(&self, was_trunk: impl Fn(Hash) -> bool, stop: &Stop) -> Result<Slot> {
        let mut state = self.0.state.lock();
        while state.busy.len() >= self.0.count {
            if stop.stopped() {
                fail!("stopped", "Nobody needs the result any more.");
            }
            self.0.freed.wait_for(&mut state, Duration::from_millis(250));
        }
        self.keep(was_trunk);
        // A place that can't be cleared is left lying.
        let is_free = |number: &usize| !state.busy.contains_key(number) && self.throw(&self.0.dir.join(number.to_string()));
        // A warm one comes first, and one where nothing waits that somebody may still put on trunk.
        let mut places: Vec<usize> = state.idle.iter().rev().copied().chain(1..=self.0.count).collect();
        let waiting = self.waiting();
        places.sort_by_key(|number| (!self.path(*number, "kept").is_dir(), waiting.iter().any(|(of, _)| of == number)));
        let number = places.into_iter().chain(self.0.count + 1..).find(is_free).unwrap_or(1);
        state.idle.retain(|other| *other != number);
        state.takes += 1;
        let take = state.takes;
        state.busy.insert(number, take);
        // Never what another place has kept: installs know where they are, and lead back there.
        let kept = self.path(number, "kept");
        let is_fresh = self.is_too_old(&kept);
        let slot = Slot { slots: self.clone(), number, dir: self.0.dir.join(number.to_string()), top: String::new(), data: None, tree: *EMPTY_TREE, warm: AtomicBool::new(false), is_fresh };
        if !is_fresh {
            _ = self.0.clones.load(Ordering::Relaxed) && clone(&kept, &slot.dir) || fs::rename(&kept, &slot.dir).is_ok();
        }
        Ok(slot)
    }
}

impl Slot {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the snapshot is.
    pub fn files(&self) -> PathBuf {
        self.dir.join("files")
    }

    /// Brings it to a snapshot. What an earlier command wrote is taken back, except for what is
    /// ignored. Also between two checks on the same snapshot, so that they don't depend on each other.
    pub fn fill(&mut self, source: &dyn Source, tree: Hash) -> Result<()> {
        self.tree = tree;
        self.warm.store(false, Ordering::Relaxed);
        let top = source.tree(tree)?;
        let home = self.dir.join("home");
        let is_new = !home.is_dir();
        if is_new {
            remove_all(&self.dir);
            // In one step, so that nobody ever works in half a home.
            let new = self.dir.join("new");
            furnish(&new, self.person(), &top)?;
            fs::rename(new, home)?;
        }
        remove_all(&self.dir.join("tmp"));
        self.slots.make_space();
        if self.slots.is_short() {
            fail!("disk_full", "There is hardly any room on the disk.");
        }
        for name in ["files", "home", "tmp", "state"] {
            make_dir(&self.dir, name)?;
        }
        if is_new {
            fs::write(self.dir.join(SINCE), now().to_string())?;
        }
        // It comes first in the PATH.
        remove_all(&self.dir.join("home/bin"));
        self.top = top.entries().iter().filter(|e| matches!(e.node, Node::File(_))).map(|e| format!("{e:?}\n")).collect();
        Folder::open(self.files(), self.dir.join("state"))?.lock(Duration::from_secs(10))?.fill(source, tree)
    }

    pub(crate) fn person(&self) -> &Path {
        &self.slots.0.person
    }

    pub(crate) fn closed(&self) -> &[PathBuf] {
        &self.slots.0.closed
    }

    pub(crate) fn is_newest_of_several(&self) -> bool {
        let state = self.slots.0.state.lock();
        state.busy.len() > 1 && state.busy.values().max() == state.busy.get(&self.number)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let slots = &self.slots;
        // With the lock, or `keep` may promise the place of what was kept to what goes here.
        let mut state = slots.0.state.lock();
        if self.warm.load(Ordering::Relaxed) {
            // Tests leave directories in it that nobody may look into, and those can't be copied.
            slots.throw(&self.dir.join("tmp"));
            slots.waiting().iter().filter(|(of, _)| *of == self.number).for_each(|(of, tree)| _ = slots.throw(&slots.path(*of, &tree.to_string())));
            _ = fs::rename(&self.dir, slots.path(self.number, &self.tree.to_string()));
        }
        slots.throw(&self.dir);
        state.busy.remove(&self.number);
        state.idle.push(self.number);
        slots.0.freed.notify_all();
        drop(state);
        slots.empty();
        // Maybe it was this one that has filled the disk.
        slots.make_space();
    }
}

/// What has to stay free on the disk that a directory is on, because checks may write a lot, and so
/// may the agents: 2 GB, or a twentieth of a small one.
pub fn spare(dir: &Path) -> u64 {
    rustix::fs::statvfs(dir).map_or(0, |disk| (disk.f_blocks.saturating_mul(disk.f_frsize) / 20).min(2 << 30))
}

const PYTHON: &[&str] = &["requirements.txt", "pyproject.toml", "setup.py"];

/// What tools have downloaded for the person, and the files at the top of a project that say who
/// needs it. A new slot gets copies, so that nothing is downloaded twice, and more can be added.
const CACHES: [(&str, &[&str]); 14] = [
    (".cargo/registry/cache", &["Cargo.toml"]),
    (".cargo/registry/index", &["Cargo.toml"]),
    (".cargo/git/db", &["Cargo.toml"]),
    (".npm/_cacache", &["package-lock.json"]),
    (".bun/install/cache", &["bun.lock", "bun.lockb"]),
    ("Library/pnpm/store", &["pnpm-lock.yaml"]),
    ("Library/Caches/Yarn", &["yarn.lock"]),
    ("Library/Caches/ms-playwright", &["package.json", "pyproject.toml"]),
    (".cache/ms-playwright", &["package.json", "pyproject.toml"]),
    ("Library/Caches/pip", PYTHON),
    (".cache/uv", PYTHON),
    (".local/share/uv/python", PYTHON),
    ("go/pkg/mod/cache/download", &["go.mod"]),
    (".m2/repository", &["pom.xml"]),
];

/// Makes a home for commands: copies of download caches, and links to the person's other tools.
fn furnish(home: &Path, person: &Path, project: &Tree) -> Result<()> {
    fs::create_dir_all(home)?;
    CACHES.iter().filter(|(_, signs)| signs.iter().any(|sign| project.get(sign).is_some())).for_each(|(name, _)| place(home, person, name, clone));
    lay_out(home, person);
    Ok(())
}

/// Links to the person's tools in a home that isn't theirs.
pub fn lay_out(home: &Path, person: &Path) {
    sandbox::TOOLS.iter().for_each(|name| place(home, person, name, |from, to| std::os::unix::fs::symlink(from, to).is_ok()));
}

fn place(home: &Path, person: &Path, name: &str, put: fn(&Path, &Path) -> bool) {
    let (from, to) = (person.join(name), home.join(name));
    if from.exists() && make_dir(home, Path::new(name).parent().unwrap_or(Path::new(""))).is_ok() {
        put(&from, &to);
    }
}

/// Makes a directory below one in which somebody else has worked. They may have left links on the way
/// to it, which would lead whoever follows them out of there.
pub fn make_dir(root: &Path, name: impl AsRef<Path>) -> std::io::Result<()> {
    let mut path = root.to_path_buf();
    for part in name.as_ref().components() {
        path.push(part);
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            remove_all(&path);
            fs::create_dir(&path)?;
        }
    }
    Ok(())
}

/// Copies a directory without copying its contents, where the file system can do that. Otherwise
/// there is no copy: it isn't worth the wait and the space.
fn clone(from: &Path, to: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let done = {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let text = |path: &Path| CString::new(path.as_os_str().as_bytes()).unwrap_or_default();
        // SAFETY: both texts end with a zero and live until it returns.
        unsafe { libc::clonefile(text(from).as_ptr(), text(to).as_ptr(), 0) == 0 }
    };
    #[cfg(not(target_os = "macos"))]
    let done = std::process::Command::new("cp").args(["-a", "--reflink=always"]).args([from, to]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
    if !done {
        remove_all(to);
    }
    done
}

pub(crate) fn can_clone(dir: &Path) -> bool {
    let (from, to) = (dir.join("from"), dir.join("to"));
    remove_all(&to);
    let done = fs::write(&from, "x").is_ok() && clone(&from, &to);
    remove_all(&from);
    remove_all(&to);
    done
}
