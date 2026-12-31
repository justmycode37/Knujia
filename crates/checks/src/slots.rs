use crate::{Stop, sandbox};
use knujia_core::objects::{Node, Source, Tree};
use knujia_core::{Hash, Result, fail};
use knujia_folder::Folder;
use parking_lot::{Condvar, Mutex};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The directories in which a project's commands run. They keep what git would ignore, such as
/// installs and build caches, so that only the first run is slow.
#[derive(Clone)]
pub struct Slots(Arc<Inner>);

struct Inner {
    dir: PathBuf,
    count: usize,
    person: PathBuf,
    closed: Vec<PathBuf>,
    state: Mutex<State>,
    freed: Condvar,
    /// The disk can copy a directory without copying its contents, as far as we know.
    clones: AtomicBool,
    /// So many bytes always stay free on the disk.
    keep_free: AtomicU64,
}

#[derive(Default)]
struct State {
    /// The one used last is at the end: it is the warmest.
    idle: Vec<usize>,
    /// Those in use, with the number of the take.
    busy: BTreeMap<usize, u64>,
    takes: u64,
}

/// A directory of one's own that holds a snapshot. Goes back when dropped.
///
/// ```text
/// files/   the snapshot, where commands start
/// home/    their HOME, with download caches of its own
/// tmp/     their TMPDIR, emptied before every use
/// state/   what `folder` knows about files/. Commands can't write here.
/// alive    a file that only commands of this slot may write to, which is how they are found
/// ```
pub struct Slot {
    pub(crate) slots: Slots,
    number: usize,
    dir: PathBuf,
    /// The files at the top of the snapshot. When they are the same, so are the dependencies.
    pub(crate) top: String,
    /// A directory outside of the slot that the product keeps its data in.
    pub data: Option<PathBuf>,
    /// Something has passed in here, so it is worth being copied.
    pub(crate) warm: AtomicBool,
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
        let mut idle = vec![];
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            sandbox::sweep(&entry.path().join("alive"));
            match entry.file_name().to_str().and_then(|name| name.parse().ok()) {
                Some(number) if (1..=count).contains(&number) => idle.push(number),
                _ => remove(&entry.path()),
            }
        }
        let closed = closed.iter().filter_map(|path| path.canonicalize().ok()).collect();
        let person = person.canonicalize()?;
        let keep_free = AtomicU64::new(spare(&dir));
        let state = Mutex::new(State { idle, ..State::default() });
        Ok(Slots(Arc::new(Inner { dir, count: count.max(1), person, closed, state, freed: Condvar::new(), clones: AtomicBool::new(true), keep_free })))
    }

    /// How many bytes always have to stay free, if it isn't [`spare`].
    pub fn keep_free(&self, bytes: u64) {
        self.0.keep_free.store(bytes, Ordering::Relaxed);
    }

    /// Waits for a free slot and puts a snapshot in it. If there is hardly any room on the disk, that
    /// is the error `disk_full`.
    pub fn take(&self, source: &dyn Source, tree: Hash, stop: &Stop) -> Result<Slot> {
        let mut slot = self.wait(stop)?;
        match slot.fill(source, tree) {
            Ok(()) => Ok(slot),
            Err(error) if error.is("missing_object") => Err(error),
            Err(_) => {
                // Whatever is wrong with it, a new one is right.
                remove(&slot.dir);
                slot.fill(source, tree).inspect_err(|_| remove(&slot.dir))?;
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

    /// When the disk is nearly full, the idle slots go. They are only there to save time.
    fn make_space(&self) {
        if self.is_short() {
            // With the lock, so that nobody takes one of them meanwhile.
            let mut state = self.0.state.lock();
            state.idle.drain(..).for_each(|number| remove(&self.0.dir.join(number.to_string())));
        }
    }

    fn wait(&self, stop: &Stop) -> Result<Slot> {
        let mut state = self.0.state.lock();
        while state.busy.len() >= self.0.count {
            if stop.stopped() {
                fail!("stopped", "Nobody needs the result any more.");
            }
            self.0.freed.wait_for(&mut state, Duration::from_millis(250));
        }
        let unused = |state: &State| (1..).find(|n| !state.busy.contains_key(n)).unwrap_or(1);
        let number = state.idle.pop().unwrap_or_else(|| unused(&state));
        state.takes += 1;
        let take = state.takes;
        state.busy.insert(number, take);
        Ok(Slot { slots: self.clone(), number, dir: self.0.dir.join(number.to_string()), top: String::new(), data: None, warm: AtomicBool::new(false) })
    }
}

impl Slot {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// See [`Walls::alive`](crate::Walls::alive).
    pub(crate) fn alive(&self) -> PathBuf {
        self.dir.join("alive")
    }

    /// Where the snapshot is.
    pub fn files(&self) -> PathBuf {
        self.dir.join("files")
    }

    /// Brings it to a snapshot. What an earlier command wrote is taken back, except for what is
    /// ignored. Also between two checks on the same snapshot, so that they don't depend on each other.
    pub fn fill(&mut self, source: &dyn Source, tree: Hash) -> Result<()> {
        let top = source.tree(tree)?;
        if !self.alive().exists() {
            remove(&self.dir);
            fs::create_dir_all(self.dir.join("files"))?;
            furnish(&self.dir.join("home"), self.person(), &top)?;
            fs::write(self.alive(), "")?;
        }
        remove(&self.dir.join("tmp"));
        self.slots.make_space();
        if self.slots.is_short() {
            fail!("disk_full", "There is hardly any room on the disk.");
        }
        for name in ["files", "home", "tmp", "state"] {
            make_dir(&self.dir, name)?;
        }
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

    /// The first slot that something passed in is copied for the others, so they start warm. Only
    /// now is it certain that nobody is writing in it.
    fn multiply(&self) {
        let Slots(all) = &self.slots;
        let mut state = all.state.lock();
        let Some(number) = (1..=all.count).find(|n| !state.busy.contains_key(n) && !state.idle.contains(n)) else { return };
        // It counts as taken until it is there.
        state.busy.insert(number, 0);
        drop(state);
        let (new, dir) = (all.dir.join(format!("new-{number}")), all.dir.join(number.to_string()));
        remove(&dir);
        let done = clone(&self.dir, &new) && fs::rename(&new, &dir).is_ok();
        let mut state = all.state.lock();
        state.busy.remove(&number);
        if done {
            state.idle.insert(0, number);
        } else {
            all.clones.store(false, Ordering::Relaxed);
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if self.warm.load(Ordering::Relaxed) && self.slots.0.clones.load(Ordering::Relaxed) {
            self.multiply();
        }
        let mut state = self.slots.0.state.lock();
        state.busy.remove(&self.number);
        state.idle.push(self.number);
        self.slots.0.freed.notify_all();
        drop(state);
        // Maybe it was this one that has filled the disk.
        self.slots.make_space();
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
    let needed = CACHES.iter().filter(|(_, signs)| signs.iter().any(|sign| project.get(sign).is_some()));
    needed.for_each(|(name, _)| place(home, person, name, clone));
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
            remove(&path);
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
        remove(to);
    }
    done
}

/// Removes a directory, also one with parts that are read-only, such as Go's module cache.
pub(crate) fn remove(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fn open_up(dir: &Path) {
        _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                open_up(&entry.path());
            }
        }
    }
    if fs::symlink_metadata(path).is_ok() && fs::remove_dir_all(path).is_err() {
        open_up(path);
        _ = fs::remove_dir_all(path).or_else(|_| fs::remove_file(path));
    }
}
